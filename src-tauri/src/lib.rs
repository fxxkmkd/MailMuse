//! MailMuse — Tauri v2 application root.
//!
//! Everything that was the Axum server now lives behind Tauri commands (see
//! `api`). The preserved business modules (`mail`, `ai`, `store`, …) are
//! untouched. This file wires the app together: state, command registration,
//! the system tray, single-instance guarding, IDLE watchers, and a forwarder
//! that bridges the internal event bus onto `AppHandle::emit`.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod ai;
mod api;
mod auth;
mod blob;
mod error;
mod mail;
mod model;
mod proxy;
mod query;
mod settings;
mod state;
mod store;
mod threads;
mod trace;
mod translate;
mod util;

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::Value;
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, WindowEvent,
};

use crate::state::AppState;

/// Resolve where the mailbox database lives.
///
/// `portable.txt` next to the exe keeps everything on the same stick. An
/// installed copy uses `%APPDATA%\MailMuse` so upgrading never deletes mail.
/// In a source tree (`cargo run`) data/ in the working directory is used.
fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

fn roaming_dir() -> Option<PathBuf> {
    if let Some(dir) = env_path("APPDATA") {
        return Some(dir);
    }
    if let Some(dir) = env_path("XDG_DATA_HOME") {
        return Some(dir);
    }
    env_path("HOME").map(|home| home.join(".local").join("share"))
}

fn pick_data_dir(exe_dir: Option<&std::path::Path>, roaming: Option<&std::path::Path>) -> PathBuf {
    if let Some(dir) = exe_dir {
        if dir.join("portable.txt").is_file() {
            return dir.join("data");
        }
    }
    if let Some(roaming) = roaming {
        return roaming.join("MailMuse");
    }
    PathBuf::from("data")
}

fn resolve_data_dir() -> PathBuf {
    if let Some(dir) = env_path("MAILMUSE_DATA_DIR") {
        return dir;
    }
    pick_data_dir(exe_dir().as_deref(), roaming_dir().as_deref())
}

/// Tray menu item identifiers.
const TRAY_SHOW: &str = "tray_show";
const TRAY_SYNC: &str = "tray_sync";
const TRAY_QUIT: &str = "tray_quit";

// Pull Tauri's compiled Windows resources into the lib's **unit-test**
// executable.
//
// Tauri links `libresource.a` / `resource.lib` (application manifest with
// the Common Controls v6 dependency, icon, version info) into *binaries* only.
// The lib's unit-test harness is not a binary, and cargo offers no link-arg
// that targets it specifically (`rustc-link-arg` would duplicate the resource
// in the shipped exe). `cfg(test)` is set only while building this crate's own
// test harness, so this static dependency reaches exactly that one link and
// never the rlib or the release binary. Without it Windows binds the test exe
// to the legacy comctl32 v5 and the process dies at load time with
// STATUS_ENTRYPOINT_NOT_FOUND (`TaskDialogIndirect` does not exist there).
// The search path comes from `build.rs` (`rustc-link-search`).
#[cfg(all(test, windows))]
#[link(name = "resource", kind = "static")]
extern "C" {}

/// Append panics to `crash.log` beside the mailbox data.
///
/// The shipped binary uses the `windows` subsystem, so it has no console to
/// print to: a panic during `setup` makes the process disappear with exit code
/// 101 and nothing on screen, and Windows logs no Application Error either
/// (the process exits instead of faulting). That is exactly how a
/// "double-click, nothing happens" report looks, so keep a file trail.
fn install_panic_log() {
    let dir = resolve_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    std::panic::set_hook(Box::new(move |info| {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        let mut text = format!("[{since}] {info}\n");
        if let Some(location) = info.location() {
            text.push_str(&format!(
                "  at {}:{}:{}\n",
                location.file(),
                location.line(),
                location.column()
            ));
        }
        // The default hook's backtrace hint is useless without a console.
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("crash.log"))
            .and_then(|mut file| std::io::Write::write_all(&mut file, text.as_bytes()));
        eprintln!("{text}");
    }));
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    install_panic_log();
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            // A second launch: surface the running window instead of starting
            // a second process.
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let data_dir = resolve_data_dir();
            let state = Arc::new(AppState::new(data_dir)?);
            app.manage(state.clone());

            // NOTE: MAPI 探测刻意不在启动时执行——没有 Outlook 配置文件的机器上，
            // `MAPILogon` 会弹出「没有关联的电子邮件程序」系统警告框。改为仅在
            // 用户手动测试 / 添加 MAPI 账号时惰性探测（见 mapi::ensure_probed）。

            // Hold an IDLE connection per IMAP account so new mail arrives on
            // its own; poll POP3/EWS accounts on the adaptive schedule.
            crate::mail::idle::ensure(&state);
            crate::mail::poll::ensure(&state);

            // Deliver anything queued with "定时发送", including messages that
            // were scheduled before the last restart.
            crate::mail::scheduler::spawn(state.clone());

            // Bridge the internal broadcast bus (IDLE/sync publishers) onto
            // Tauri events so the webview can listen for `mail:event`, and
            // fire a native desktop notification when new mail lands.
            let app_handle = app.handle().clone();
            let mut rx = state.events.subscribe();
            tauri::async_runtime::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(value) => {
                            forward_event(&app_handle, &value);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            build_tray(app.handle())?;

            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing the window hides it to the tray so background IDLE keeps
            // pulling mail. The tray's "退出" item is the real exit path.
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
            // Focus drives the adaptive poll cadence (20 s vs 45 s), and
            // regaining focus is the "user is back / network may have
            // recovered" trigger: sync every account concurrently right now.
            if let WindowEvent::Focused(focused) = event {
                if window.label() == "main" {
                    let state = window.app_handle().state::<std::sync::Arc<AppState>>();
                    state
                        .foreground
                        .store(*focused, std::sync::atomic::Ordering::Relaxed);
                    if *focused {
                        let state = state.inner().clone();
                        tauri::async_runtime::spawn(async move {
                            crate::mail::poll::sync_all(state).await;
                        });
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            api::health,
            api::bootstrap,
            api::set_window_theme,
            api::oauth_start,
            api::oauth_complete_manual,
            api::list_accounts,
            api::create_account,
            api::patch_account,
            api::delete_account,
            api::test_account,
            api::sync_account_cmd,
            api::folders,
            api::list_threads,
            api::get_thread,
            api::set_flags,
            api::move_message,
            api::send_mail,
            api::schedule_mail,
            api::discover_mail_config,
            api::get_attachment,
            api::save_attachment,
            api::open_attachment,
            api::download_raw,
            api::save_raw,
            api::list_drafts,
            api::save_draft,
            api::get_settings,
            api::put_settings,
            api::ai_summary,
            api::ai_tasks,
            api::ai_draft,
            api::ai_search,
            api::ai_compose,
            api::ai_test,
            api::ai_models,
            api::translate_text,
            api::stats
        ])
        .run(tauri::generate_context!())
        .expect("error while running MailMuse");
}

/// Re-emit an internal event to the webview and, when it carries new mail,
/// raise a native desktop notification and refresh the tray tooltip.
fn forward_event(app: &AppHandle, value: &Value) {
    let _ = app.emit("mail:event", value.clone());

    // A sync that produced new messages → desktop notification + tray badge.
    if value.get("type").and_then(|v| v.as_str()) == Some("sync") {
        if let Some(new) = value.get("newMessages").and_then(|v| v.as_u64()) {
            if new > 0 {
                use tauri_plugin_notification::NotificationExt;
                let account = value
                    .get("accountEmail")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .or_else(|| value.get("accountId").and_then(|v| v.as_str()))
                    .unwrap_or("账号");
                let mailbox = value
                    .get("mailbox")
                    .and_then(|v| v.as_str())
                    .unwrap_or("收件箱");
                let title = format!("{account} · {mailbox}");
                let body = format!("收到 {new} 封新邮件");
                let _ = app.notification().builder().title(title).body(body).show();
            }
        }
        update_tray_tooltip(app);
    }
}

/// Recompute the tray tooltip as "MailMuse（N 封未读）".
///
/// The count is a plain scan of the local store on the blocking pool — the
/// store is a few thousand rows at worst and the recomputation runs once per
/// sync, not per keystroke. A live count beats a counter that drifts (unread
/// mail is marked read in several places, and each would have to remember to
/// decrement).
fn update_tray_tooltip(app: &AppHandle) {
    let Some(tray) = app.tray_by_id("main-tray") else {
        return;
    };
    let state = app.state::<std::sync::Arc<AppState>>().inner().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let unread = state
            .store
            .messages
            .all()
            .iter()
            .filter(|m| !m.flags.seen && m.folder_role == "inbox")
            .count();
        let tooltip = if unread > 0 {
            format!("MailMuse（{unread} 封未读）")
        } else {
            "MailMuse".to_string()
        };
        let _ = tray.set_tooltip(Some(&tooltip));
    });
}

/// Build the system tray with its right-click menu.
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, TRAY_SHOW, "显示主窗口", true, None::<&str>)?;
    let sync = MenuItem::with_id(app, TRAY_SYNC, "立即同步", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, TRAY_QUIT, "退出 MailMuse", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &sync, &quit])?;

    let icon = Image::from_bytes(include_bytes!("../assets/mailmuse-256.png"))
        .expect("embedded tray icon must be a valid PNG");

    TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .tooltip("MailMuse")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            TRAY_SHOW => {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            TRAY_SYNC => {
                let state = app.state::<std::sync::Arc<AppState>>();
                let state = state.inner().clone();
                tauri::async_runtime::spawn(async move {
                    for account in state.store.accounts.all() {
                        let _ =
                            crate::mail::sync::sync_account(state.clone(), &account.id, None).await;
                    }
                });
            }
            TRAY_QUIT => {
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // A single left click shows the window — the common "click the
            // tray to bring the app back" gesture.
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                let app = tray.app_handle();
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
        })
        .build(app)?;

    Ok(())
}
