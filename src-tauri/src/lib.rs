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
mod classifier;
mod contacts;
mod error;
mod extract;
mod mail;
mod model;
mod move_queue;
mod paths;
mod proxy;
mod query;
mod secret;
mod settings;
mod startup;
mod state;
mod store;
mod threads;
mod trace;
mod translate;
mod util;
mod vault;

use std::sync::Arc;

use serde_json::Value;
use tauri::{
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, DragDropEvent, Emitter, Manager, WindowEvent,
};

use crate::state::AppState;

/// Tray menu item identifiers.
const TRAY_SHOW: &str = "tray_show";
const TRAY_SYNC: &str = "tray_sync";
const TRAY_QUIT: &str = "tray_quit";

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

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
    let dir = crate::paths::resolve_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    std::panic::set_hook(Box::new(move |info| {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or_default();
        // Panic payloads can contain addresses, message excerpts, or request
        // values. Keep only the source location in this local crash marker.
        let mut text = format!("[{since}] panic captured\n");
        if let Some(location) = info.location() {
            text.push_str(&format!(
                "  at {}:{}:{}\n",
                location.file(),
                location.line(),
                location.column()
            ));
        }
        // The default hook's backtrace hint is useless without a console.
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let _ = options.open(dir.join("crash.log")).and_then(|mut file| {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
            std::io::Write::write_all(&mut file, text.as_bytes())
        });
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
            show_main_window(app);
        }))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            use tauri_plugin_notification::NotificationExt;

            let notification_app = app.handle().clone();
            app.notification().on_action(move |action| {
                if action.action_id() == "tap" {
                    show_main_window(&notification_app);
                }
            })?;

            let data_dir = crate::paths::resolve_data_dir();
            let state = Arc::new(AppState::new(data_dir)?);
            app.manage(state.clone());
            build_tray(app.handle())?;
            let mut rx = state.events.subscribe();

            // Retry cloud folder changes that were still pending when the app
            // last exited or lost its network connection.
            // NOTE: MAPI 探测刻意不在启动时执行——没有 Outlook 配置文件的机器上，
            // `MAPILogon` 会弹出「没有关联的电子邮件程序」系统警告框。改为仅在
            // 用户手动测试 / 添加 MAPI 账号时惰性探测（见 mapi::ensure_probed）。

            // Hold an IDLE connection per IMAP account and a streaming
            // subscription per EWS account so new mail arrives on its own;
            // poll POP3/EWS accounts on the adaptive schedule (a slow safety
            // tick for EWS while its stream is up).
            if state.vault.is_unlocked() && state.vault_migration_error().is_none() {
                crate::move_queue::MoveQueue::restore(&state);
                crate::mail::imap_body_queue::ensure(&state);
                crate::mail::idle::ensure(&state);
                crate::mail::ews_push::ensure(&state);
                crate::mail::poll::ensure(&state);
                // Deliver queued mail only after the protected store is open.
                crate::mail::scheduler::spawn(state.clone());
            }

            // Strict mode clears cached rows, settings, and the data key after
            // five idle minutes. The UI receives a lock event and returns to
            // the password gate.
            let vault_state = state.clone();
            let vault_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                    if vault_state.vault.strict_idle_expired() {
                        vault_state.lock_vault();
                        let _ = vault_app.emit("vault:locked", vault_state.vault.public_view());
                    }
                }
            });

            // Forward internal events to the webview and the system tray.
            let app_handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                update_tray_tooltip(&app_handle).await;
                loop {
                    match rx.recv().await {
                        Ok(value) => {
                            forward_event(&app_handle, &value).await;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            update_tray_tooltip(&app_handle).await;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::DragDrop(DragDropEvent::Drop { paths, .. }) = event {
                let state = window.app_handle().state::<Arc<AppState>>();
                state.register_dropped_files(paths);
            }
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
            api::vault_setup,
            api::vault_unlock,
            api::vault_change_level,
            api::vault_lock,
            api::vault_touch,
            api::set_window_theme,
            api::set_ui_language,
            api::oauth_start,
            api::oauth_complete_manual,
            api::list_accounts,
            api::create_account,
            api::patch_account,
            api::delete_account,
            api::test_account,
            api::sync_account_cmd,
            api::folders,
            api::backfill_folder,
            api::list_threads,
            api::get_thread,
            api::set_flags,
            api::move_messages,
            api::delete_messages,
            api::send_mail,
            api::schedule_mail,
            api::list_scheduled,
            api::cancel_scheduled,
            api::discover_mail_config,
            api::get_attachment,
            api::save_attachment,
            api::open_attachment,
            api::download_raw,
            api::save_raw,
            api::list_drafts,
            api::save_draft,
            api::delete_draft,
            api::save_remote_draft,
            api::delete_remote_draft,
            api::get_settings,
            api::read_dropped_files,
            api::put_settings,
            api::ai_summary,
            api::ai_tasks,
            api::ai_draft,
            api::ai_search,
            api::ai_compose,
            api::ai_test,
            api::ai_models,
            api::translate_text,
            api::stats,
            api::list_contacts,
            api::upsert_contact,
            api::delete_contact,
            api::get_contact_by_email,
            api::suggest_recipients,
            api::list_all_attachments,
            api::export_contacts_vcf,
            api::import_contacts_vcf,
            api::update_message_priority
        ])
        .run(tauri::generate_context!())
        .expect("error while running MailMuse");
}

/// Re-emit mail events and keep the native tray in step with the local store.
async fn forward_event(app: &AppHandle, value: &Value) {
    let kind = value.get("type").and_then(Value::as_str);
    if kind == Some("sync") {
        if let Some(account_id) = value.get("accountId").and_then(Value::as_str) {
            let state = app.state::<std::sync::Arc<AppState>>();
            if state.account_is_removing(account_id)
                || state.store.accounts.get(account_id).is_none()
            {
                return;
            }
        }
    }
    let _ = app.emit("mail:event", value.clone());

    if kind == Some("sync") {
        if let Some(new) = value.get("newMessages").and_then(|v| v.as_u64()) {
            if new > 0 {
                use tauri_plugin_notification::NotificationExt;
                let app_state = app.state::<std::sync::Arc<AppState>>();
                let language = app_state.ui_language();
                let account = value
                    .get("accountEmail")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .or_else(|| value.get("accountId").and_then(|v| v.as_str()))
                    .unwrap_or(match language {
                        "zh-TW" => "帳號",
                        "en" => "Account",
                        "ja" => "アカウント",
                        "ko" => "계정",
                        "fr" => "Compte",
                        "de" => "Konto",
                        "es" => "Cuenta",
                        _ => "账号",
                    });
                let mailbox =
                    value
                        .get("mailbox")
                        .and_then(|v| v.as_str())
                        .unwrap_or(match language {
                            "zh-TW" => "收件匣",
                            "en" => "Inbox",
                            "ja" => "受信トレイ",
                            "ko" => "받은편지함",
                            "fr" => "Boîte de réception",
                            "de" => "Posteingang",
                            "es" => "Bandeja de entrada",
                            _ => "收件箱",
                        });
                let title = format!("{account} · {mailbox}");
                let read = value
                    .get("newReadMessages")
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                let mut body = match language {
                    "zh-TW" => format!("收到 {new} 封新郵件"),
                    "en" => format!("Received {new} new emails"),
                    "ja" => format!("新着メールを {new} 件受信しました"),
                    "ko" => format!("새 이메일 {new}개를 받았습니다"),
                    "fr" => format!("{new} nouveaux e-mails reçus"),
                    "de" => format!("{new} neue E-Mails erhalten"),
                    "es" => format!("Se recibieron {new} correos nuevos"),
                    _ => format!("收到 {new} 封新邮件"),
                };
                if read > 0 {
                    body.push_str(&match language {
                        "zh-TW" => format!("（同步時已讀 {read} 封）"),
                        "en" => format!(" ({read} already read during sync)"),
                        "ja" => format!("（同期中に既読になったメール: {read} 件）"),
                        "ko" => format!("(동기화 중 읽음 처리된 이메일 {read}개)"),
                        "fr" => format!(" ({read} déjà lus pendant la synchronisation)"),
                        "de" => format!(" ({read} beim Synchronisieren bereits gelesen)"),
                        "es" => format!(" ({read} ya leídos durante la sincronización)"),
                        _ => format!("（同步时已读 {read} 封）"),
                    });
                }
                let notification = app.notification().builder().title(title).body(body);
                // The Windows backend emits a silent toast unless a sound is supplied.
                #[cfg(target_os = "windows")]
                let notification = {
                    let state = app.state::<std::sync::Arc<AppState>>();
                    let enabled = state
                        .settings
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .get()
                        .sync
                        .new_mail_sound;
                    if enabled {
                        notification.sound("Mail")
                    } else {
                        notification
                    }
                };
                let _ = notification.show();
            }
        }
    }
    if affects_tray_unread(kind, value) {
        update_tray_tooltip(app).await;
    }
}

fn affects_tray_unread(kind: Option<&str>, event: &Value) -> bool {
    matches!(kind, Some("sync" | "move" | "inbox_changed"))
        || (kind == Some("flags") && event.get("seen").and_then(Value::as_bool).is_some())
}

/// Recompute the tray tooltip as "MailMuse（N 封未读）".
/// The event loop awaits each refresh so an older count cannot overwrite a newer one.
async fn update_tray_tooltip(app: &AppHandle) {
    let Some(tray) = app.tray_by_id("main-tray") else {
        return;
    };
    let state = app.state::<std::sync::Arc<AppState>>().inner().clone();
    let language = state.ui_language().to_string();
    let Ok(unread) = tauri::async_runtime::spawn_blocking(move || {
        let mut unread = 0;
        state.store.messages.for_each(|message| {
            if !message.flags.seen && message.folder_role.eq_ignore_ascii_case("inbox") {
                unread += 1;
            }
        });
        unread
    })
    .await
    else {
        return;
    };
    let tooltip = if unread > 0 {
        match language.as_str() {
            "zh-TW" => format!("MailMuse（未讀 {unread} 封）"),
            "en" => format!("MailMuse ({unread} unread)"),
            "ja" => format!("MailMuse（未読 {unread} 件）"),
            "ko" => format!("MailMuse (읽지 않은 메일 {unread}개)"),
            "fr" => format!("MailMuse ({unread} non lus)"),
            "de" => format!("MailMuse ({unread} ungelesen)"),
            "es" => format!("MailMuse ({unread} sin leer)"),
            _ => format!("MailMuse（{unread} 封未读）"),
        }
    } else {
        "MailMuse".to_string()
    };
    let _ = tray.set_tooltip(Some(&tooltip));
}

fn notify_tray_sync(app: &AppHandle, title: &str, body: &str) {
    use tauri_plugin_notification::NotificationExt;

    let _ = app.notification().builder().title(title).body(body).show();
}

fn tray_menu_labels(language: &str) -> (&'static str, &'static str, &'static str) {
    match language {
        "zh-TW" => ("顯示主視窗", "立即同步", "結束 MailMuse"),
        "en" => ("Show main window", "Sync now", "Quit MailMuse"),
        "ja" => ("メインウィンドウを表示", "今すぐ同期", "MailMuse を終了"),
        "ko" => ("기본 창 표시", "지금 동기화", "MailMuse 종료"),
        "fr" => (
            "Afficher la fenêtre principale",
            "Synchroniser maintenant",
            "Quitter MailMuse",
        ),
        "de" => (
            "Hauptfenster anzeigen",
            "Jetzt synchronisieren",
            "MailMuse beenden",
        ),
        "es" => (
            "Mostrar ventana principal",
            "Sincronizar ahora",
            "Salir de MailMuse",
        ),
        _ => ("显示主窗口", "立即同步", "退出 MailMuse"),
    }
}

fn localized_tray_menu(app: &AppHandle, language: &str) -> tauri::Result<Menu<tauri::Wry>> {
    let (show_text, sync_text, quit_text) = tray_menu_labels(language);
    let show = MenuItem::with_id(app, TRAY_SHOW, show_text, true, None::<&str>)?;
    let sync = MenuItem::with_id(app, TRAY_SYNC, sync_text, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, TRAY_QUIT, quit_text, true, None::<&str>)?;
    Menu::with_items(app, &[&show, &sync, &quit])
}

pub(crate) async fn refresh_tray_language(app: &AppHandle, language: &str) -> tauri::Result<()> {
    if let Some(tray) = app.tray_by_id("main-tray") {
        let menu = localized_tray_menu(app, language)?;
        tray.set_menu(Some(menu))?;
        update_tray_tooltip(app).await;
    }
    Ok(())
}

async fn sync_from_tray(app: AppHandle, state: Arc<AppState>) {
    let language = state.ui_language();
    if !state.vault.is_unlocked() || state.vault_migration_error().is_some() {
        show_main_window(&app);
        let (title, body) = match language {
            "zh-TW" => ("無法同步郵件", "本機保險庫已鎖定或尚未完成遷移，請開啟 MailMuse 檢查。"),
            "en" => ("Unable to sync mail", "The local vault is locked or migration is incomplete. Open MailMuse to check."),
            "ja" => ("メールを同期できません", "ローカル保管庫がロックされているか、移行が完了していません。MailMuse を開いて確認してください。"),
            "ko" => ("메일을 동기화할 수 없습니다", "로컬 보관소가 잠겨 있거나 마이그레이션이 완료되지 않았습니다. MailMuse를 열어 확인하세요."),
            "fr" => ("Synchronisation impossible", "Le coffre-fort local est verrouillé ou la migration est incomplète. Ouvrez MailMuse pour vérifier."),
            "de" => ("Synchronisierung nicht möglich", "Der lokale Tresor ist gesperrt oder die Migration ist nicht abgeschlossen. Öffnen Sie MailMuse zur Prüfung."),
            "es" => ("No se puede sincronizar", "El almacén local está bloqueado o la migración no ha terminado. Abre MailMuse para comprobarlo."),
            _ => ("无法同步邮件", "本地保险库已锁定或尚未完成迁移，请打开 MailMuse 检查。"),
        };
        notify_tray_sync(&app, title, body);
        return;
    }

    let accounts = state.store.accounts.all();
    if accounts.is_empty() {
        show_main_window(&app);
        let (title, body) = match language {
            "zh-TW" => ("無法同步郵件", "尚未新增電子郵件帳號。請開啟 MailMuse 新增帳號後再試。"),
            "en" => ("Unable to sync mail", "No email accounts have been added. Add an account in MailMuse and try again."),
            "ja" => ("メールを同期できません", "メールアカウントがありません。MailMuse を開いてアカウントを追加し、もう一度お試しください。"),
            "ko" => ("메일을 동기화할 수 없습니다", "추가된 이메일 계정이 없습니다. MailMuse를 열어 계정을 추가한 뒤 다시 시도하세요."),
            "fr" => ("Synchronisation impossible", "Aucun compte de messagerie n’a été ajouté. Ouvrez MailMuse pour en ajouter un, puis réessayez."),
            "de" => ("Synchronisierung nicht möglich", "Es wurden keine E-Mail-Konten hinzugefügt. Fügen Sie in MailMuse ein Konto hinzu und versuchen Sie es erneut."),
            "es" => ("No se puede sincronizar", "No se han añadido cuentas de correo. Abre MailMuse, añade una cuenta e inténtalo de nuevo."),
            _ => ("无法同步邮件", "尚未添加邮箱账号。打开 MailMuse 添加账号后再试。"),
        };
        notify_tray_sync(&app, title, body);
        return;
    }

    if let Some(tray) = app.tray_by_id("main-tray") {
        let tooltip = match language {
            "zh-TW" => "MailMuse（正在同步…）",
            "en" => "MailMuse (syncing…)",
            "ja" => "MailMuse（同期中…）",
            "ko" => "MailMuse (동기화 중…)",
            "fr" => "MailMuse (synchronisation…)",
            "de" => "MailMuse (Synchronisierung…)",
            "es" => "MailMuse (sincronizando…)",
            _ => "MailMuse（正在同步…）",
        };
        let _ = tray.set_tooltip(Some(tooltip));
    }

    let total = accounts.len();
    let (title, body) = match language {
        "zh-TW" => ("正在同步郵件", format!("正在檢查 {total} 個電子郵件帳號。")),
        "en" => (
            "Syncing mail",
            format!("Checking {total} email account(s)."),
        ),
        "ja" => (
            "メールを同期中",
            format!("メールアカウント {total} 件を確認しています。"),
        ),
        "ko" => (
            "메일 동기화 중",
            format!("이메일 계정 {total}개를 확인하고 있습니다."),
        ),
        "fr" => (
            "Synchronisation des e-mails",
            format!("Vérification de {total} comptes de messagerie."),
        ),
        "de" => (
            "E-Mails werden synchronisiert",
            format!("{total} E-Mail-Konten werden überprüft."),
        ),
        "es" => (
            "Sincronizando correo",
            format!("Comprobando {total} cuentas de correo."),
        ),
        _ => ("正在同步邮件", format!("正在检查 {total} 个邮箱账号。")),
    };
    notify_tray_sync(&app, title, &body);
    let permits = Arc::new(tokio::sync::Semaphore::new(
        crate::mail::poll::MAX_CONCURRENT_SYNCS,
    ));
    let mut tasks = tokio::task::JoinSet::new();
    for account in accounts {
        let state = state.clone();
        let permits = permits.clone();
        tasks.spawn(async move {
            let _permit = permits.acquire_owned().await.ok();
            let result = crate::mail::sync::sync_account(state.clone(), &account.id, None).await;
            (account, result)
        });
    }

    let mut succeeded = 0;
    let mut new_messages = 0;
    let mut failures = Vec::new();
    while let Some(result) = tasks.join_next().await {
        match result {
            Ok((_account, Ok(report))) => {
                succeeded += 1;
                new_messages += report.new_messages();
                crate::mail::sync::emit_sync(&state, &report);
            }
            Ok((account, Err(error))) => {
                crate::trace::log(&format!("tray sync | {}: {}", account.id, error.message));
                let detail: String = error.message.chars().take(120).collect();
                let separator = if language == "en" { ": " } else { "：" };
                failures.push(format!("{}{separator}{}", account.email, detail));
            }
            Err(error) => failures.push(match language {
                "en" => format!("Sync task error: {error}"),
                "ja" => format!("同期タスクエラー: {error}"),
                "ko" => format!("동기화 작업 오류: {error}"),
                "fr" => format!("Erreur de tâche de synchronisation : {error}"),
                "de" => format!("Synchronisierungsaufgabe fehlgeschlagen: {error}"),
                "es" => format!("Error en la tarea de sincronización: {error}"),
                _ => format!("同步任务异常：{error}"),
            }),
        }
    }

    update_tray_tooltip(&app).await;
    if failures.is_empty() {
        if new_messages == 0 {
            let (title, body) = match language {
                "zh-TW" => (
                    "同步完成",
                    format!("已檢查 {succeeded} 個電子郵件帳號，沒有新郵件。"),
                ),
                "en" => (
                    "Sync complete",
                    format!("Checked {succeeded} email account(s); no new messages."),
                ),
                "ja" => (
                    "同期完了",
                    format!(
                        "メールアカウント {succeeded} 件を確認しました。新着メールはありません。"
                    ),
                ),
                "ko" => (
                    "동기화 완료",
                    format!("이메일 계정 {succeeded}개를 확인했습니다. 새 메일이 없습니다."),
                ),
                "fr" => (
                    "Synchronisation terminée",
                    format!("{succeeded} comptes vérifiés ; aucun nouvel e-mail."),
                ),
                "de" => (
                    "Synchronisierung abgeschlossen",
                    format!("{succeeded} E-Mail-Konten geprüft; keine neuen Nachrichten."),
                ),
                "es" => (
                    "Sincronización completada",
                    format!("Se comprobaron {succeeded} cuentas; no hay mensajes nuevos."),
                ),
                _ => (
                    "同步完成",
                    format!("已检查 {succeeded} 个邮箱账号，没有新邮件。"),
                ),
            };
            notify_tray_sync(&app, title, &body);
        }
    } else {
        let shown: Vec<_> = failures.iter().take(3).cloned().collect();
        let remainder = failures.len().saturating_sub(shown.len());
        let suffix = match (language, remainder) {
            (_, 0) => String::new(),
            ("zh-TW", _) => format!("；另有 {remainder} 個帳號同步失敗"),
            ("en", _) => format!("; {remainder} more account(s) failed"),
            ("ja", _) => format!("。ほかに {remainder} 件のアカウントで同期に失敗しました"),
            ("ko", _) => format!("; 그 외 계정 {remainder}개 동기화 실패"),
            ("fr", _) => format!(" ; échec de {remainder} autres comptes"),
            ("de", _) => format!("; {remainder} weitere Konten fehlgeschlagen"),
            ("es", _) => format!("; fallaron {remainder} cuentas más"),
            _ => format!("；另有 {remainder} 个账号同步失败"),
        };
        let separator = if matches!(language, "ja" | "ko") {
            "、"
        } else {
            "; "
        };
        let details = shown.join(separator);
        let body = match language {
            "zh-TW" => format!("成功同步 {succeeded}/{total} 個帳號。{details}{suffix}"),
            "en" => format!("{succeeded}/{total} accounts succeeded. {details}{suffix}"),
            "ja" => {
                format!("{succeeded}/{total} 件のアカウントで同期に成功しました。{details}{suffix}")
            }
            "ko" => format!("{total}개 계정 중 {succeeded}개 동기화 성공. {details}{suffix}"),
            "fr" => format!("{succeeded}/{total} comptes synchronisés. {details}{suffix}"),
            "de" => format!("{succeeded}/{total} Konten synchronisiert. {details}{suffix}"),
            "es" => format!("{succeeded}/{total} cuentas sincronizadas. {details}{suffix}"),
            _ => format!("成功 {succeeded}/{total} 个账号。{details}{suffix}"),
        };
        let title = match (language, succeeded == 0) {
            ("zh-TW", true) => "同步失敗",
            ("zh-TW", false) => "部分同步完成",
            ("en", true) => "Sync failed",
            ("en", false) => "Sync partially complete",
            ("ja", true) => "同期に失敗しました",
            ("ja", false) => "一部の同期が完了しました",
            ("ko", true) => "동기화 실패",
            ("ko", false) => "일부 동기화 완료",
            ("fr", true) => "Échec de la synchronisation",
            ("fr", false) => "Synchronisation partielle",
            ("de", true) => "Synchronisierung fehlgeschlagen",
            ("de", false) => "Teilweise synchronisiert",
            ("es", true) => "Error de sincronización",
            ("es", false) => "Sincronización parcial",
            (_, true) => "同步失败",
            (_, false) => "同步部分失败",
        };
        notify_tray_sync(&app, title, &body);
    }
}

/// Build the system tray with its right-click menu.
fn build_tray(app: &AppHandle) -> tauri::Result<()> {
    let language = app.state::<Arc<AppState>>().ui_language();
    let menu = localized_tray_menu(app, language)?;

    let icon = Image::from_bytes(include_bytes!("../assets/mailmuse-256.png"))
        .expect("embedded tray icon must be a valid PNG");

    TrayIconBuilder::with_id("main-tray")
        .icon(icon)
        .tooltip("MailMuse")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            TRAY_SHOW => {
                show_main_window(app);
            }
            TRAY_SYNC => {
                let app = app.clone();
                let state = app.state::<std::sync::Arc<AppState>>();
                let state = state.inner().clone();
                tauri::async_runtime::spawn(sync_from_tray(app, state));
            }
            TRAY_QUIT => {
                // Release every EWS subscription before the process goes away.
                // Closing the window only hides to the tray, so this is the one
                // deliberate shutdown path a user can trigger.
                let state = app.state::<std::sync::Arc<AppState>>();
                crate::mail::ews_push::stop_all(state.inner());
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            // A single left click shows the window — the common "click the
            // tray to bring the app back" gesture.
            let should_show = matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            );
            if should_show {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{affects_tray_unread, tray_menu_labels};
    use serde_json::{json, Value};

    #[test]
    fn tray_refreshes_after_read_state_and_inbox_changes() {
        for event in [
            json!({ "type": "flags", "seen": true }),
            json!({ "type": "flags", "seen": false }),
            json!({ "type": "move", "folder": "trash" }),
            json!({ "type": "inbox_changed" }),
            json!({ "type": "sync", "newMessages": 0 }),
        ] {
            assert!(affects_tray_unread(event["type"].as_str(), &event));
        }
        let star_only = json!({ "type": "flags", "seen": Value::Null, "flagged": true });
        assert!(!affects_tray_unread(star_only["type"].as_str(), &star_only));
    }

    #[test]
    fn tray_menu_has_a_translation_for_every_supported_language() {
        let expected = [
            ("zh-CN", "显示主窗口"),
            ("zh-TW", "顯示主視窗"),
            ("en", "Show main window"),
            ("ja", "メインウィンドウを表示"),
            ("ko", "기본 창 표시"),
            ("fr", "Afficher la fenêtre principale"),
            ("de", "Hauptfenster anzeigen"),
            ("es", "Mostrar ventana principal"),
        ];
        for (language, show_label) in expected {
            let labels = tray_menu_labels(language);
            assert_eq!(labels.0, show_label, "{language}");
            assert!(!labels.1.is_empty(), "{language}");
            assert!(!labels.2.is_empty(), "{language}");
        }
    }
}
