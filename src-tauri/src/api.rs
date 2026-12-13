//! Tauri command layer. Thin handlers: parse input → call a domain module →
//! return JSON.
//!
//! Every former Axum route became a `#[tauri::command]`. The shapes of the
//! request structs (camelCase serde) and response JSON are unchanged, so the
//! frontend only needs to swap `fetch('/api/…')` for
//! `invoke('…')`. Real-time push moved from an SSE stream to
//! `AppHandle::emit`; the one-shot OAuth callback now binds a throwaway
//! loopback listener instead of a long-lived HTTP server route.

use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::Emitter;

use crate::ai::{assist, providers as ai_providers};
use crate::auth;
use crate::error::{ApiError, ApiResult};
use crate::mail::{accounts, ews, imap, mime, providers, smtp, sync};
use crate::model::{Account, Address, Message, Thread};
use crate::move_queue::{MoveJob, MoveQueue};
use crate::query::SearchQuery;
use crate::state::{AppState, PendingOauth, SignInPath};
use crate::threads;
use crate::translate;
use crate::util::{new_id, now_iso};

/// Re-exported by `lib.rs` so `version()` stays a single source of truth.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/* --------------------------------------------------------------- bootstrap */

#[tauri::command]
pub async fn health(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    Ok(json!({
        "ok": true,
        "version": version(),
        "uptimeSecs": state.started_at.elapsed().as_secs(),
        "dataDir": state.data_dir,
        "accounts": state.store.accounts.count(),
        "messages": state.store.messages.count(),
        "vault": state.vault.public_view(),
        "mode": if std::env::var("MAILMUSE_DEMO").is_ok() { "demo" } else { "live" },
    }))
}

#[tauri::command]
pub async fn bootstrap(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    let vault = state.vault.public_view();
    if !state.vault.is_unlocked() {
        return Ok(json!({ "version": version(), "vault": vault }));
    }
    let settings = state
        .settings
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .public_view();
    let load_error_count = state.store.data_load_error_count();
    Ok(json!({
        "version": version(),
        "vault": vault,
        "accounts": accounts::list(&state),
        "accountLoadWarning": if state.store.account_load_errors().is_empty() {
            Value::Null
        } else {
            Value::String(format!(
                "有 {} 个邮箱账号记录无法解密或读取；原数据已保留，请查看日志。",
                state.store.account_load_errors().len()
            ))
        },
        "dataLoadWarning": if load_error_count == 0 {
            Value::Null
        } else {
            Value::String(format!(
                "有 {load_error_count} 条本地数据记录无法解密或读取；原文件已保留，请查看日志。"
            ))
        },
        "vaultMigrationWarning": state.vault_migration_error(),
        "settings": settings,
        "providers": providers::all().iter().map(|p| p.to_value()).collect::<Vec<_>>(),
        "aiProviders": ai_providers::providers_json(),
        "translators": translate::providers_json(),
        "oauth": accounts::oauth_state_summary(&state),
        "capabilities": {
            "imap": true,
            "pop3": true,
            "smtp": true,
            "ews": true,
            "mapi": crate::mail::mapi::available(),
            "mapiChecked": crate::mail::mapi::checked(),
            "oauthGoogle": auth::configured("google"),
            "oauthMicrosoft": auth::configured("microsoft"),
            "ai": true,
            "translation": true,
            "voice": true,
            "mapiNote": crate::mail::mapi::CAPABILITY_NOTE,
        },
        "redirectUri": accounts::OAUTH_REDIRECT_PATTERN,
        "redirectUriDynamic": true,
    }))
}

#[tauri::command]
pub async fn vault_setup(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    level: String,
    password: Option<String>,
) -> ApiResult<Value> {
    let initializing = state.vault.status() == crate::vault::VaultStatus::SetupRequired;
    if !initializing && !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已经设置或无法初始化。"));
    }
    if initializing {
        state
            .store
            .validate_vault_migration()
            .map_err(ApiError::bad)?;
        {
            let settings = state.settings.read().unwrap_or_else(|e| e.into_inner());
            if settings.public_view()["loadError"].as_str().is_some() {
                return Err(ApiError::bad(
                    "设置文件无法安全读取；已停止初始化以保护原数据。请查看日志。",
                ));
            }
        }
        state
            .vault
            .setup(&level, password.as_deref())
            .map_err(ApiError::bad)?;
    }
    state.migrate_unlocked_data().map_err(ApiError::bad)?;
    {
        let settings = state.settings.read().unwrap_or_else(|e| e.into_inner());
        crate::auth::apply_settings(&settings.get().oauth);
    }
    state.reload_http();
    crate::move_queue::MoveQueue::restore(&state);
    crate::mail::imap_body_queue::ensure(&state);
    crate::mail::idle::ensure(&state);
    crate::mail::ews_push::ensure(&state);
    crate::mail::poll::ensure(&state);
    crate::mail::scheduler::spawn(state.inner().clone());
    let _ = app.emit("vault:unlocked", state.vault.public_view());
    Ok(state.vault.public_view())
}

#[tauri::command]
pub async fn vault_unlock(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    password: Option<String>,
) -> ApiResult<Value> {
    state
        .unlock_vault(password.as_deref())
        .map_err(ApiError::bad)?;
    crate::move_queue::MoveQueue::restore(&state);
    crate::mail::imap_body_queue::ensure(&state);
    crate::mail::idle::ensure(&state);
    crate::mail::ews_push::ensure(&state);
    crate::mail::poll::ensure(&state);
    crate::mail::scheduler::spawn(state.inner().clone());
    let _ = app.emit("vault:unlocked", state.vault.public_view());
    Ok(state.vault.public_view())
}

#[tauri::command]
pub async fn vault_change_level(
    state: tauri::State<'_, Arc<AppState>>,
    level: String,
    password: Option<String>,
) -> ApiResult<Value> {
    state
        .vault
        .change_level(&level, password.as_deref())
        .map_err(ApiError::bad)?;
    Ok(state.vault.public_view())
}

#[tauri::command]
pub async fn vault_lock(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> ApiResult<Value> {
    state.lock_vault();
    let view = state.vault.public_view();
    let _ = app.emit("vault:locked", view.clone());
    Ok(view)
}

#[tauri::command]
pub async fn vault_touch(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    state.vault.touch();
    Ok(json!({ "ok": true }))
}

/* --------------------------------------------------------------- ui / shell */

/// Mirror the web theme onto the OS window decoration.
///
/// The argument is a bare `String` rather than a request struct: Tauri looks
/// each parameter up by name in the argument object, so the payload stays the
/// flat `{"theme":"dark"}` that `web/js/api.js` sends.
#[tauri::command]
pub async fn set_window_theme(window: tauri::Window, theme: String) -> ApiResult<Value> {
    let target = match theme.as_str() {
        "system" => None,
        "dark" => Some(tauri::Theme::Dark),
        "light" => Some(tauri::Theme::Light),
        _ => return Err(ApiError::bad("无效的窗口主题")),
    };
    window
        .set_theme(target)
        .map_err(|e| ApiError::internal(format!("设置窗口主题失败: {e}")))?;
    let resolved = window
        .theme()
        .map_err(|e| ApiError::internal(e.to_string()))?;
    Ok(
        json!({ "ok": true, "theme": if resolved == tauri::Theme::Dark { "dark" } else { "light" } }),
    )
}

/// Keep native notifications and the system-tray menu in step with the web UI.
#[tauri::command]
pub async fn set_ui_language(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    language: String,
) -> ApiResult<Value> {
    const SUPPORTED: &[&str] = &["zh-CN", "zh-TW", "en", "ja", "ko", "fr", "de", "es"];
    if !SUPPORTED.contains(&language.as_str()) {
        return Err(ApiError::bad("不支持的界面语言"));
    }
    state.set_ui_language(&language);
    if let Err(error) = crate::refresh_tray_language(&app, &language).await {
        crate::trace::log(&format!("更新托盘语言失败: {error}"));
    }
    Ok(json!({ "ok": true }))
}

/* ------------------------------------------------------------------ oauth */

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OauthStart {
    pub provider: String,
    #[serde(default)]
    pub login_hint: Option<String>,
}

/// The path each provider's registration pins, which is *not* the same for the
/// two built-in clients.
///
/// Microsoft's Thunderbird client is registered with a bare `http://localhost`.
/// Entra ID compares the whole URI and rejects anything that merely shares the
/// prefix — a `/callback` suffix comes back as
/// `invalid_request: The provided value for the input parameter 'redirect_uri'
/// is not valid`, before the user ever sees a consent screen. Google's desktop
/// client is registered with `/callback`, so it keeps the suffix.
///
/// One function decides this, because the authorize request, the token
/// exchange and the listener's route check must agree byte for byte; three
/// copies of the rule is exactly how the two sides drift apart.
fn redirect_path(provider: &str) -> &'static str {
    if provider == "microsoft" {
        "/"
    } else {
        "/callback"
    }
}

/// The prefix a mangled-callback recovery must re-attach to a bare code body.
///
/// Google's authorization codes are `4/<body>`; a proxy that rebuilds the
/// origin-form by cutting at the last `/` of the absolute-form request line
/// slices exactly at that slash, so recovery sees the body only. Microsoft's
/// codes contain no slash and its redirect lands on `/`, so nothing was cut
/// and the prefix is empty. If Google ever changes the prefix the recovery
/// produces a code the token endpoint rejects — a loud `invalid_grant`, never
/// silent data loss.
fn code_prefix(provider: &str) -> &'static str {
    if provider == "microsoft" {
        ""
    } else {
        "4/"
    }
}

/// The loopback redirect to advertise and to exchange for `provider` on `port`.
///
/// `localhost`, not `127.0.0.1`: both registrations use that host, and RFC 8252
/// §7.3 lets the port vary while the host has to match exactly. A root-path
/// redirect carries no trailing slash on purpose — it is what Microsoft has on
/// file, and `http://localhost:1234/` would be a different string there.
fn redirect_url(provider: &str, port: u16) -> String {
    match redirect_path(provider) {
        "/" => format!("http://localhost:{port}"),
        path => format!("http://localhost:{port}{path}"),
    }
}

/// Begin an OAuth sign-in. A one-shot loopback listener is bound on a random
/// port only for the duration of this handshake; the moment the provider
/// redirects back with a code, the listener is dropped and the port is
/// released. No port is held while the user is not signing in.
///
/// No client id has to exist beforehand: `auth::credentials` falls back to the
/// built-in Thunderbird client, so the button works on a fresh install.
///
/// The browser is opened **from Rust**: the webview's `window.open` is not
/// reliable under WebView2, and a failed `openUrl` IPC call used to disappear
/// without a trace. `opened` tells the frontend whether it still has to try.
#[tauri::command]
pub async fn oauth_start(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    body: OauthStart,
) -> ApiResult<Value> {
    if auth::client_for(&body.provider).is_none() {
        return Err(ApiError::bad(format!(
            "不支持的 OAuth 提供方: {}",
            body.provider
        )));
    }

    // Capture the selected policy as soon as this sign-in command begins. A
    // settings change while binding the port or using the browser applies only
    // to a later sign-in.
    let strict_state_validation = state
        .settings
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get()
        .oauth
        .strict_state_validation;

    // Bind first so the real port can go into the redirect URI, which then has
    // to be byte-identical in three places: the authorize request, the token
    // exchange and the listener's own route check. Any drift is
    // `redirect_uri_mismatch` at the exchange step — or, for Microsoft, an
    // `invalid_request` that kills the sign-in before it starts.
    let (loopback, port) = Loopback::bind()
        .await
        .map_err(|e| ApiError::internal(format!("无法绑定本地回调端口: {e}")))?;

    let redirect = redirect_url(&body.provider, port);

    let request = auth::build_auth_request(&body.provider, &redirect, body.login_hint.as_deref())
        .map_err(ApiError::bad)?;

    // This sign-in's `state`, PKCE verifier and redirect URI are registered as
    // one unit. The loopback task needs them, and so does the paste box, which
    // has no other route to the verifier once the browser is the one holding
    // the code. A second click replaces the entry instead of adding to it, so a
    // stale sign-in can never answer for the live one.
    let pending = Arc::new(PendingOauth::new(
        body.provider.clone(),
        request.state.clone(),
        request.verifier.clone(),
        redirect.clone(),
        strict_state_validation,
    ));
    state.begin_oauth(pending.clone());
    let state_arc = state.inner().clone();
    let app_for_callback = app.clone();
    tokio::spawn(async move {
        run_oauth_callback(app_for_callback, state_arc, loopback, pending).await;
    });

    // Open the system browser from the backend. `opener` goes through
    // ShellExecute on Windows, which is what actually launches the default
    // browser; ShellExecute can block, so keep it off the async workers.
    let url = request.url.clone();
    let opened = tokio::task::spawn_blocking(move || {
        use tauri_plugin_opener::OpenerExt;
        app.opener().open_url(url, None::<&str>).is_ok()
    })
    .await
    .unwrap_or(false);

    crate::trace::log(&format!(
        "start | provider={} port={} opened={} authorize_url_prepared",
        body.provider, port, opened,
    ));
    Ok(json!({ "url": request.url, "opened": opened, "redirectUri": redirect }))
}

/// How long a sign-in may wait for the browser before the port is released.
const CALLBACK_TIMEOUT: Duration = Duration::from_secs(180);

fn oauth_state_matches(
    got_state: Option<&str>,
    expected_state: &str,
    has_code: bool,
    has_error: bool,
    strict: bool,
) -> bool {
    if got_state == Some(expected_state) {
        return true;
    }
    // Standard mode favors browser compatibility when a proxy strips or rewrites
    // state. The authorization code still has to match this request's PKCE
    // verifier, and the provider's ID token must carry this request's nonce.
    !strict && has_code && !has_error
}

/// Finish a sign-in from a callback URL the user copied out of the browser.
///
/// The loopback redirect is the normal path, but it is also the fragile one: a
/// local firewall can drop the connection, a browser (or an extension, or a
/// proxy that rewrites `localhost`) can refuse to follow the redirect, and the
/// user is then left staring at a `localhost` tab while the app waits out its
/// three minutes and gives up. Everything needed is already visible in that tab,
/// so this command trades the pasted URL for a token along exactly the same code
/// path the listener uses, and shuts the listener down instead of letting it
/// expire.
///
/// The callback is bound to the live sign-in. Standard mode permits a manually
/// pasted callback to omit or rewrite `state`, but the code must still satisfy
/// this sign-in's PKCE verifier and the ID token's nonce; strict mode requires
/// an exact state match. The paste box cannot inject a usable code from another
/// session.
#[tauri::command]
pub async fn oauth_complete_manual(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    callback_url: String,
) -> ApiResult<Value> {
    let pending = state.current_oauth().ok_or_else(|| {
        ApiError::bad(
            "当前没有进行中的登录。请先点一次「使用 Google / Microsoft 登录」，\
             等浏览器地址栏变成 http://localhost:… 开头后，再把整条链接粘贴到这里。",
        )
    })?;

    if pending.expired(CALLBACK_TIMEOUT) {
        // The port is already released and the code's own lifetime is nearly
        // spent: pretending to retry would only fail one layer deeper.
        state.end_oauth(&pending);
        pending.complete_elsewhere();
        return Err(ApiError::bad(
            "这次登录已经超过 3 分钟，授权码通常已失效。请回到应用重新点一次登录，再把新链接粘贴过来。",
        ));
    }

    let normalized = manual_request_target(&callback_url);
    let mut callback = parse_request_target(&normalized);
    let route = redirect_path(&pending.provider);
    // The address bar shows the *same* mangled URL a proxy delivered to the
    // listener, so the paste box must accept what the listener would have.
    if !callback.route_matches(route) && !callback.carries_result() {
        if let Some(recovered) =
            recover_mangled_callback(&normalized, code_prefix(&pending.provider))
        {
            crate::trace::log("manual | mangled absolute-form callback recovered");
            callback = recovered;
        }
    }
    if !callback.route_matches(route) && !callback.recovered {
        let expected = if route == "/" {
            "根路径（http://localhost:端口/…）".to_string()
        } else {
            format!("{route} 路径")
        };
        return Err(ApiError::bad(format!(
            "这条链接不像是这次登录的回调地址，它的路径应为{expected}。\
             请确认复制的是授权完成后浏览器地址栏里那条 http://localhost:… 开头的链接。"
        )));
    }

    let Callback {
        code,
        state: got_state,
        error,
        error_description,
        ..
    } = callback;

    let state_ok = oauth_state_matches(
        got_state.as_deref(),
        &pending.state,
        code.is_some(),
        error.is_some(),
        pending.strict_state_validation,
    );
    if !state_ok {
        return Err(ApiError::bad(
            "链接里的 state 与当前这次登录不一致：多半是复制了更早一次登录的地址，或中间又点过一次登录。\
             请重新点一次登录，再粘贴它给出的那条链接。",
        ));
    }
    if got_state.as_deref() != Some(pending.state.as_str()) {
        crate::trace::log(
            "manual | state missing or rewritten; proceeding with PKCE and ID-token nonce checks",
        );
    }

    if let Some(err) = error {
        let detail = match error_description {
            Some(description) if !description.is_empty() => format!("{err}：{description}"),
            _ => err,
        };
        // The provider refused this attempt: nothing can complete it, so stop
        // the listener rather than letting the UI wait out the budget. The
        // command's own error is where the user is looking, so no event here.
        state.end_oauth(&pending);
        pending.complete_elsewhere();
        return Err(ApiError::bad(detail));
    }

    let Some(code) = code else {
        return Err(ApiError::bad(
            "这条链接里既没有 code 也没有 error，不像授权服务器给出的回调地址。请重新点一次登录。",
        ));
    };

    if !pending.claim(SignInPath::Manual) {
        return Err(ApiError::bad(
            "这次登录已经由浏览器的自动回调完成了，不需要再粘贴。账号列表随即会自动刷新。",
        ));
    }
    crate::trace::log("manual | paste box claimed the sign-in, exchanging the code");

    match finish_sign_in(
        &state,
        &pending.provider,
        &code,
        &pending.verifier,
        &pending.redirect_uri,
        &pending.state,
    )
    .await
    {
        Ok(email) => {
            state.end_oauth(&pending);
            // Release the port now: the abandoned browser tab then gets
            // "connection refused", which is the honest answer for a link that
            // has already been used.
            pending.complete_elsewhere();
            crate::mail::idle::ensure(&state);
            focus_main_window(&app);
            let _ = app.emit(
                "oauth:complete",
                json!({ "ok": true, "email": email, "provider": pending.provider }),
            );
            Ok(json!({ "ok": true, "email": email }))
        }
        Err(err) => {
            // Same shape as the listener's failure: the sign-in is over, and the
            // paste box is what shows the reason.
            state.end_oauth(&pending);
            pending.complete_elsewhere();
            Err(ApiError::bad(err))
        }
    }
}

/// Reduce a pasted callback URL to the origin-form target a listener would have
/// seen.
///
/// Users paste what the browser shows — `http://localhost:52341/callback?…` for
/// Google, `http://localhost:52341/?…` for Microsoft — and often retype it
/// without the scheme or without the slash before the query, because that is
/// how the registration itself reads. Only path and query carry meaning here,
/// so the authority is dropped rather than re-parsed: the port of that sign-in
/// is already gone by the time anyone resorts to pasting.
fn manual_request_target(url: &str) -> String {
    let trimmed = url.trim().trim_matches('"').trim_matches('\'').trim();
    if trimmed.is_empty() {
        return "/".to_string();
    }

    let had_scheme = trimmed.contains("://");
    let after_scheme = trimmed.split_once("://").map_or(trimmed, |(_, rest)| rest);
    let (authority, tail) = match after_scheme.find(['/', '?', '#']) {
        Some(index) => (&after_scheme[..index], &after_scheme[index..]),
        None => (after_scheme, ""),
    };

    // `localhost`, `127.0.0.1`, `[::1]:52341`, `host:port` — all of these are an
    // authority. A path such as `/callback?…` has neither a colon nor a dot, so
    // it stays part of the path.
    let authority_is_host = had_scheme
        || authority.eq_ignore_ascii_case("localhost")
        || authority.contains(':')
        || authority.contains('.');
    if !authority_is_host {
        return if trimmed.starts_with('/') {
            trimmed.to_string()
        } else {
            format!("/{trimmed}")
        };
    }

    let tail = tail.split('#').next().unwrap_or("");
    match tail.strip_prefix('?') {
        Some(query) => format!("/?{query}"),
        None if tail.is_empty() => "/".to_string(),
        None => tail.to_string(),
    }
}

/// The loopback listeners one sign-in waits on.
///
/// `localhost` is resolved by the *browser*, not by us, and Windows hands back
/// `::1` before `127.0.0.1` for it. Binding only IPv4 therefore failed the
/// redirect with `ERR_CONNECTION_REFUSED` on any machine whose v6 lookup won,
/// while the authorize request itself looked perfectly valid. Both families are
/// bound to the same port so either answer lands on a listener.
struct Loopback {
    v4: Option<tokio::net::TcpListener>,
    v6: Option<tokio::net::TcpListener>,
}

impl Loopback {
    /// Bind `127.0.0.1:0` first, then claim the *same* port on `[::1]`.
    ///
    /// The port comes from the kernel, so the second bind has to match it — but
    /// the kernel can hand out a port that IPv6 already holds, which used to
    /// leave the sign-in with an IPv4-only listener and
    /// `ERR_CONNECTION_REFUSED` for every browser that preferred `::1`. Such a
    /// port is discarded and another one is tried, so "both families, one port"
    /// is the normal outcome instead of a lucky one. Only a machine with no
    /// IPv6 loopback at all falls back to a single listener.
    async fn bind() -> std::io::Result<(Self, u16)> {
        /// Enough to dodge a port that is taken on v6; far short of a stall.
        const ATTEMPTS: usize = 8;

        let mut last_v4 = None;
        for _ in 0..ATTEMPTS {
            let v4 = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let port = v4.local_addr()?.port();
            match tokio::net::TcpListener::bind(("::1", port)).await {
                Ok(v6) => {
                    return Ok((
                        Self {
                            v4: Some(v4),
                            v6: Some(v6),
                        },
                        port,
                    ))
                }
                // The kernel picked a port that is already in use on v6: pick
                // another instead of silently serving one family only.
                Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                    last_v4 = Some((v4, port));
                }
                // No IPv6 loopback on this machine: IPv4 is all there is.
                Err(_) => {
                    return Ok((
                        Self {
                            v4: Some(v4),
                            v6: None,
                        },
                        port,
                    ))
                }
            }
        }
        match last_v4 {
            Some((v4, port)) => Ok((
                Self {
                    v4: Some(v4),
                    v6: None,
                },
                port,
            )),
            None => Err(std::io::Error::new(
                std::io::ErrorKind::AddrNotAvailable,
                "no loopback listener could be bound",
            )),
        }
    }

    /// Accept from whichever family the browser picked.
    ///
    /// One loop over both sockets is the whole point: the redirect may arrive
    /// on `::1` while the favicon probe arrives on `127.0.0.1` (or the other
    /// way round), and both have to be served by the same handshake. `accept`
    /// is cancel-safe, so dropping the losing future each round loses nothing.
    async fn accept(&self) -> std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)> {
        loop {
            let accepted = match (&self.v4, &self.v6) {
                (Some(v4), Some(v6)) => {
                    tokio::select! {
                        result = v4.accept() => result,
                        result = v6.accept() => result,
                    }
                }
                (Some(v4), None) => v4.accept().await,
                (None, Some(v6)) => v6.accept().await,
                (None, None) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::AddrNotAvailable,
                        "no loopback listener",
                    ))
                }
            };
            match accepted {
                Ok(conn) => return Ok(conn),
                // A browser that opens a socket and drops it before sending the
                // request is normal on loopback and must not end the sign-in.
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::ConnectionAborted
                            | std::io::ErrorKind::ConnectionReset
                            | std::io::ErrorKind::Interrupted
                    ) => {}
                Err(err) => return Err(err),
            }
        }
    }
}

/// Serve the loopback callback until the real redirect arrives — or until the
/// user finishes the same sign-in by pasting the URL.
///
/// A browser does not send exactly one request to a loopback URL: alongside the
/// redirect it fires `/favicon.ico`, sometimes an empty preconnect, and — for
/// Microsoft, whose registration is the bare origin — requests on `/` itself.
/// The loop therefore distinguishes *route* from *payload*: a request on the
/// other path is answered `204` and ignored, while anything that lands on the
/// registered path is always answered with a readable HTML document, because a
/// `204` on the redirect makes Chrome sit on the consent page forever (a 204
/// means "keep the current document", not "go here").
async fn run_oauth_callback(
    app: tauri::AppHandle,
    state: Arc<AppState>,
    listener: Loopback,
    pending: Arc<PendingOauth>,
) {
    let deadline = tokio::time::Instant::now() + CALLBACK_TIMEOUT;
    // Microsoft answers on `/`, Google on `/callback`: the route check is part
    // of the handshake, not a generic "any path with a code" rule.
    let expected_path = redirect_path(&pending.provider);
    // Set when the paste box finished the sign-in: the port is dead weight from
    // that moment, and no timeout message must follow a success.
    let mut finished_elsewhere = false;

    // Spawned per-connection handlers send `Outcome::Done` here; a preconnect
    // or idle dual-stack socket can never block the real redirect behind it.
    let (done_tx, mut done_rx) = tokio::sync::mpsc::channel::<Result<String, String>>(1);

    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if left.is_zero() {
            break;
        }
        // Three ways out of the wait: a paste that already completed the
        // exchange, a finished handler, or a new loopback connection. `biased`
        // keeps completion checks ahead of accepting late browser probes.
        enum Next {
            FinishedElsewhere,
            Done(Result<String, String>),
            Accepted(std::io::Result<(tokio::net::TcpStream, std::net::SocketAddr)>),
            TimedOut,
        }
        let next = tokio::select! {
            biased;
            () = pending.finished() => Next::FinishedElsewhere,
            Some(result) = done_rx.recv() => Next::Done(result),
            result = tokio::time::timeout(left, listener.accept()) => match result {
                Ok(conn) => Next::Accepted(conn),
                Err(_) => Next::TimedOut,
            },
        };
        match next {
            Next::FinishedElsewhere => {
                finished_elsewhere = true;
                break;
            }
            Next::TimedOut => break,
            Next::Accepted(Err(_)) => break,
            Next::Accepted(Ok((stream, peer))) => {
                crate::trace::log(&format!("listen | connection from {peer}"));
                let app_for_conn = app.clone();
                let state_for_conn = state.clone();
                let pending_for_conn = pending.clone();
                let tx = done_tx.clone();
                let provider = pending.provider.clone();
                let expected_state = pending.state.clone();
                tokio::spawn(async move {
                    let expected = ExpectedCallback {
                        path: expected_path,
                        code_prefix: code_prefix(&provider),
                        state: &expected_state,
                        strict_state: pending_for_conn.strict_state_validation,
                    };
                    let outcome = handle_callback_connection(
                        stream,
                        &expected,
                        Some(&app_for_conn),
                        |code| {
                            let state = state_for_conn.clone();
                            let pending = pending_for_conn.clone();
                            async move {
                                // A paste may have won the race between `accept` and this call.
                                if !pending.claim(SignInPath::Loopback) {
                                    crate::trace::log("exchange | skipped: the paste box claimed this sign-in first");
                                    return Err("这次登录已经完成，账号列表随即会刷新。".to_string());
                                }
                                finish_sign_in(
                                    &state,
                                    &provider,
                                    &code,
                                    &pending.verifier,
                                    &pending.redirect_uri,
                                    &pending.state,
                                )
                                .await
                            }
                        },
                    )
                    .await;
                    if let Outcome::Done(result) = outcome {
                        let _ = tx.send(result).await;
                    }
                });
            }
            Next::Done(result) => {
                // Whoever claimed the exchange reports it. When the paste box
                // claimed first it has already emitted, and a second event would
                // turn a success into an error toast a moment later.
                crate::trace::log(&format!(
                    "listen | handshake done via {} → {}",
                    match pending.owner() {
                        Some(SignInPath::Manual) => "paste box",
                        _ => "loopback",
                    },
                    match &result {
                        Ok(_) => "ok".to_string(),
                        Err(_) => "failed".to_string(),
                    }
                ));
                if pending.owner() != Some(SignInPath::Manual) {
                    match result {
                        Ok(email) => {
                            let _ = app.emit(
                                "oauth:complete",
                                json!({ "ok": true, "email": email, "provider": pending.provider }),
                            );
                            // New account: pick up IDLE immediately instead of next launch.
                            crate::mail::idle::ensure(&state);
                            crate::mail::poll::ensure(&state);
                        }
                        Err(error) => {
                            let _ = app.emit(
                                "oauth:complete",
                                json!({ "ok": false, "provider": pending.provider, "error": error }),
                            );
                        }
                    }
                }
                state.end_oauth(&pending);
                return;
            }
        }
    }

    state.end_oauth(&pending);
    if finished_elsewhere {
        return;
    }
    // A paste may have finished the sign-in between the last accept and the
    // deadline; its own message already went out, so the timeout must not
    // arrive after the success and call it a failure.
    if pending.owner() == Some(SignInPath::Manual) {
        return;
    }
    crate::trace::log("listen | TIMED OUT with no usable callback");

    // Nothing arrived: say why, instead of leaving the UI spinning forever.
    let label = auth::client_for(&pending.provider).map_or("OAuth", |client| client.label);
    let _ = app.emit(
        "oauth:complete",
        json!({
            "ok": false,
            "provider": pending.provider,
            "error": format!(
                "{label} 授权超时：3 分钟内没有收到浏览器回调。请确认浏览器没有拦截跳转；\
                 若地址栏已经变成 http://localhost:… 开头，把整条链接粘贴到「浏览器卡住未自动返回」里也能完成登录。"
            ),
        }),
    );
}

/// What one loopback connection turned out to be.
#[derive(Debug)]
enum Outcome {
    /// Browser noise, a stale sign-in, or an unparseable request: the loop keeps
    /// listening.
    KeepWaiting,
    /// The handshake is over. The browser already has its page; the payload is
    /// the connected mailbox or the reason it failed.
    Done(Result<String, String>),
}

/// What this one sign-in expects to see come back.
struct ExpectedCallback<'a> {
    /// The registered redirect path: `/callback` for Google, `/` for Microsoft.
    path: &'static str,
    /// What a mangled-callback recovery must re-attach to a bare code body:
    /// `4/` for Google, empty for Microsoft (see [`code_prefix`]).
    code_prefix: &'static str,
    /// The `state` minted for this authorize request — and only this one.
    state: &'a str,
    /// Whether this flow requires an exact `state` match.
    strict_state: bool,
}

/// One parsed request line from the loopback listener.
#[derive(Debug, Default, PartialEq, Eq)]
struct Callback {
    /// The decoded request path, query string removed.
    path: String,
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    /// True when the callback was rebuilt by [`recover_mangled_callback`].
    ///
    /// A recovered callback carries no `state` — the mangler cut `?state=…&code=`
    /// off together with the path — so it can only pass the standard-mode
    /// compatibility check when it also carries a successful authorization code.
    recovered: bool,
}

impl Callback {
    /// Whether this request landed on the *registered* redirect path.
    ///
    /// This is the route test only — deliberately not "and carries a code".
    /// Mixing the two is what produced the stuck tab: a request on the right
    /// path whose payload had not been read in full used to be classed as noise
    /// and got a `204`, which the browser treats as "keep the current page".
    fn route_matches(&self, expected_path: &str) -> bool {
        normalize_path(&self.path) == normalize_path(expected_path)
    }

    /// Whether there is anything here to act on.
    fn carries_result(&self) -> bool {
        self.code.is_some() || self.error.is_some()
    }
}

/// Compare paths the way a browser hands them back.
///
/// `localhost:1234` and `localhost:1234/` are the same resource (Microsoft's
/// registration is the former), and a provider that re-cases or re-slashes the
/// redirect must not silently drop the callback — the failure mode is a tab
/// that spins and a handshake that times out with no explanation.
fn normalize_path(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    let bounded = if trimmed.is_empty() { "/" } else { trimmed };
    bounded.to_ascii_lowercase()
}

/// The longest request line the listener will buffer.
///
/// Microsoft's authorization `code` alone runs past 700 characters, so the whole
/// redirect URL is comfortably over 800 bytes — larger than a small fixed buffer
/// and larger than one TCP segment on a slow link. 16 KiB clears anything a real
/// provider emits while still bounding what one connection can make us allocate.
const MAX_REQUEST_LINE: usize = 16 * 1024;

/// How long to wait for each read while collecting the request line.
///
/// A browser opens speculative preconnects to a loopback URL and may never send
/// a byte on them; waiting the full sign-in budget on one of those would leave
/// the real redirect, already queued in the accept backlog, unserved. 500 ms is
/// below every browser's own connect timeout and far above the time a redirect
/// needs on loopback.
const REQUEST_LINE_TIMEOUT: Duration = Duration::from_millis(500);

/// Read the HTTP request line — all of it.
///
/// A single `read()` into a fixed buffer is not a request line reader: TCP is a
/// byte stream, so one read can return half a line, and a 1 KiB array silently
/// truncates a long `code`/`scope`. Either failure leaves a request that *is*
/// the callback looking like a request with no `code`, which the old code then
/// answered with `204` — and a 204 keeps Chrome on the consent page. This loops
/// over the buffered reader until the terminating `\n`, with a per-read timeout
/// so a preconnect cannot park the listener.
async fn read_request_line<R>(reader: &mut R) -> Option<String>
where
    R: tokio::io::AsyncBufRead + tokio::io::AsyncRead + Unpin,
{
    use tokio::io::{AsyncBufReadExt, AsyncReadExt};

    let mut line: Vec<u8> = Vec::with_capacity(512);
    loop {
        // `take` bounds what one round can append, so a peer that never sends
        // `\n` cannot grow the buffer without limit.
        let room = MAX_REQUEST_LINE.saturating_sub(line.len()) as u64;
        let read = tokio::time::timeout(
            REQUEST_LINE_TIMEOUT,
            (&mut *reader).take(room).read_until(b'\n', &mut line),
        )
        .await;
        match read {
            // EOF (or the limit) before a newline: this is not a request line.
            Ok(Ok(0)) => return None,
            Ok(Ok(_)) => {
                if line.last() == Some(&b'\n') {
                    break;
                }
                if line.len() >= MAX_REQUEST_LINE {
                    return None;
                }
                // A partial line: keep reading, the rest is on its way.
            }
            // Timed out mid-line (or a read error): nothing usable arrived.
            _ => return None,
        }
    }

    // `\r\n` is the norm; a bare `\n` still ends the line.
    while matches!(line.last(), Some(&b'\r') | Some(&b'\n')) {
        line.pop();
    }
    Some(String::from_utf8_lossy(&line).trim().to_string())
}

/// Read and discard the rest of the HTTP request head.
///
/// Chrome sends the whole redirect — request line plus headers — in one burst,
/// so by the time the request line has been read the remainder is already
/// sitting in the socket's receive buffer (or in the shared `BufReader`).
/// Closing a socket with unread data makes Winsock answer with a RST rather than
/// a FIN, and a RST arriving right after the response can make Chrome discard
/// the document it just received and stay on the consent page — the exact shape
/// of "the tab only moves once the app gives up". Draining first is what makes
/// the FIN land cleanly.
///
/// It reads through the *same* buffered reader as the request line: a private
/// reader would already have swallowed those bytes, and the drain would then sit
/// out its timeout on every request.
///
/// Bounded in both directions: at most 16 KiB total, and at most 100 ms per
/// read, so a browser that dribbles headers (or opens a preconnect and says
/// nothing) cannot hold the handshake.
async fn drain_request_headers<R>(reader: &mut R)
where
    R: tokio::io::AsyncBufRead + tokio::io::AsyncRead + Unpin,
{
    /// A request head larger than this is not something a browser produces for
    /// a loopback redirect; stop reading rather than buffering it.
    const MAX_HEADER_BYTES: usize = 16 * 1024;
    /// Long enough for a header block that is already in flight, short enough
    /// that a silent keeps-alive socket does not delay the response.
    const READ_TIMEOUT: Duration = Duration::from_millis(100);

    use tokio::io::AsyncReadExt;

    let mut seen: Vec<u8> = Vec::with_capacity(256);
    let mut buf = [0u8; 1024];
    while seen.len() < MAX_HEADER_BYTES {
        match tokio::time::timeout(READ_TIMEOUT, reader.read(&mut buf)).await {
            // Peer closed, idle, or a read error: nothing more is coming.
            Ok(Ok(0)) | Ok(Err(_)) | Err(_) => return,
            Ok(Ok(n)) => {
                seen.extend_from_slice(&buf[..n]);
                if headers_are_complete(&seen) {
                    return;
                }
            }
        }
    }
}

/// Whether `head` already contains the blank line that ends the header section.
///
/// The request line was consumed together with its own CRLF, so an empty header
/// section arrives as a bare `\r\n` — checking only for `\r\n\r\n` would then
/// wait out the timeout on every header-less request.
fn headers_are_complete(head: &[u8]) -> bool {
    let contains = |needle: &[u8]| head.windows(needle.len()).any(|window| window == needle);
    head.starts_with(b"\r\n")
        || head.starts_with(b"\n")
        || contains(b"\r\n\r\n")
        || contains(b"\n\n")
}

/// Parse a request target the way RFC 9112 §3.2 splits it: path, then query.
///
/// `split_once('?')` first, so an `&`-heavy or `=`-heavy `code` cannot be
/// mistaken for structure, and every parameter is then read through a real
/// form-urlencoded decoder — `%2B`, `+`, and repeated keys included. Parameter
/// *order* is never assumed: Google returns `state` → `iss` → `code`, Microsoft
/// `code` → `state`, and a client that depended on either would be broken by the
/// next provider revision.
///
/// Kept pure so the route/decoding rules are testable without a socket.
fn parse_request_target(target: &str) -> Callback {
    // A fragment never reaches a server, but do not let one leak into the query.
    let head = target.split('#').next().unwrap_or("");
    // Absolute-form (`GET http://localhost:1234/callback?… HTTP/1.1`) is legal
    // for a proxy front end; reduce it to origin-form before splitting.
    let origin_form = match head.split_once("://") {
        Some((_, rest)) => match rest.find('/') {
            Some(idx) => &rest[idx..],
            None => "/",
        },
        None => head,
    };
    let (raw_path, query) = match origin_form.split_once('?') {
        Some((path, query)) => (path, query),
        None => (origin_form, ""),
    };

    let mut out = Callback {
        path: percent_decode_path(raw_path),
        ..Default::default()
    };
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "code" => out.code = Some(value.into_owned()),
            "state" => out.state = Some(value.into_owned()),
            "error" => out.error = Some(value.into_owned()),
            "error_description" => out.error_description = Some(value.into_owned()),
            _ => {}
        }
    }
    out
}

/// Percent-decode a path segment without treating `+` as a space (that rule is
/// query-only), and normalise an empty target to `/`.
fn percent_decode_path(path: &str) -> String {
    let decoded = percent_encoding::percent_decode_str(path).decode_utf8_lossy();
    if decoded.is_empty() {
        "/".to_string()
    } else {
        decoded.into_owned()
    }
}

/// Rebuild a callback whose request target was mangled in transit.
///
/// Chrome hands a system proxy an absolute-form request line —
/// `GET http://localhost:57279/callback?state=…&code=4/0AUn6…&scope=… HTTP/1.1` —
/// and a proxy that rebuilds it by cutting at the *last* `/` of the URL
/// (instead of the one after the host) keeps everything from the slash
/// *inside the authorization code*: the request arrives as
/// `…/0AUn6…&scope=email%20profile%20…&authuser=0&prompt=consent`, with no
/// `/callback`, no `?`, no `state` and no `code=` key. The mangled form can be
/// delivered either way — origin-form (`GET /0AUn6…`) or absolute-form kept
/// intact (`GET http://localhost:57279/0AUn6…`) — so the absolute prefix is
/// reduced first, exactly like [`parse_request_target`] does. The whole
/// handshake then looks like an off-route probe, the listener answers `204`,
/// and Chrome sits on the consent page until the deadline. Microsoft never
/// trips this because "cut at the last slash" happens to equal "cut at the
/// host boundary" for a root redirect with a slash-free code.
///
/// The recovery is deliberately narrow: an intact query (`?`) belongs to the
/// normal parse; the tail must parse as form parameters; and when no explicit
/// `code` survived (the observed mangle removes the `code=` key with the head),
/// the body must be long and URL-safe to stand in for one. The cut
/// `?state=…&code=` head cannot be reconstructed — `code_prefix` re-attaches
/// the provider's fixed prefix and the PKCE-bound, one-shot exchange on a
/// random 3-minute port is the judge. The route check has already failed for
/// this target, so `path` is inert.
fn recover_mangled_callback(target: &str, code_prefix: &str) -> Option<Callback> {
    // The mangle is delivered in either request form; reduce absolute-form to
    // origin-form first, exactly as the strict parse does, so the body slice
    // below sees the same thing in both cases.
    let head = target.split('#').next().unwrap_or(target);
    let reduced = match head.split_once("://") {
        Some((_, rest)) => match rest.find('/') {
            Some(idx) => &rest[idx..],
            None => "/",
        },
        None => head,
    };
    if reduced.contains('?') {
        return None;
    }
    let rest = reduced.strip_prefix('/').unwrap_or(reduced);
    // The first `&` ends the code body: a code itself never contains one.
    let amp = rest.find('&')?;
    let (body, params) = (&rest[..amp], &rest[amp + 1..]);
    if !params.contains('=') {
        return None;
    }

    let mut out = Callback {
        recovered: true,
        ..Default::default()
    };
    for (key, value) in url::form_urlencoded::parse(params.as_bytes()) {
        match key.as_ref() {
            "code" => out.code = Some(value.into_owned()),
            "state" => out.state = Some(value.into_owned()),
            "error" => out.error = Some(value.into_owned()),
            "error_description" => out.error_description = Some(value.into_owned()),
            _ => {}
        }
    }
    // A milder mangle that kept `code=`/`state=`/`error=` in the tail needs no
    // body at all; the headless shape is the one where the body *is* the code.
    if out.code.is_none() && out.error.is_none() {
        if body.len() < 16
            || !body
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
        {
            return None;
        }
        out.code = Some(format!("{code_prefix}{body}"));
    }
    Some(out)
}

/// Serve one connection on the loopback port.
///
/// `finish` performs the code exchange. It is a parameter rather than a direct
/// call so the socket-level behaviour (what ends the handshake, what does not)
/// can be tested without `AppState`; `wake` is `None` in those tests for the same
/// reason.
async fn handle_callback_connection<F, Fut>(
    mut stream: tokio::net::TcpStream,
    expected: &ExpectedCallback<'_>,
    wake: Option<&tauri::AppHandle>,
    finish: F,
) -> Outcome
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    // One buffered reader for both steps: the request line and the headers
    // arrive together, and a second reader would lose whatever the first one
    // had already pulled in — leaving nothing to drain and a timeout to pay.
    let request_line = {
        let mut reader = tokio::io::BufReader::new(&mut stream);
        let line = read_request_line(&mut reader).await;
        if line.is_some() {
            // Empty the receive buffer before answering: a close with unread
            // data is a RST on Windows, and a RST can make Chrome throw away the
            // very page that was supposed to take it off the consent screen.
            drain_request_headers(&mut reader).await;
        }
        line
    };
    let Some(request_line) = request_line else {
        crate::trace::log("conn | no request line (preconnect or dropped socket)");
        return Outcome::KeepWaiting; // preconnect, or a socket that died early
    };

    // "GET /callback?code=… HTTP/1.1"
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let target = parts.next().unwrap_or_default();
    if method.eq_ignore_ascii_case("OPTIONS") {
        respond(&mut stream, 204, "").await;
        return Outcome::KeepWaiting;
    }
    if target.is_empty() {
        let body = page(
            400,
            "无法解析的回调",
            "浏览器发来的请求行不是合法的 HTTP 报文，请回到 MailMuse 重新点一次登录。",
        );
        respond(&mut stream, 400, &body).await;
        return Outcome::KeepWaiting;
    }

    let mut callback = parse_request_target(target);
    crate::trace::log(&format!(
        "conn | {} {} callback_received={}",
        method,
        callback.path,
        callback.carries_result(),
    ));

    // `/favicon.ico`, the other provider's path, `GET / HTTP/1.1` on Google's
    // listener: a request the browser makes on its own. Acknowledge it (nothing
    // to render) and keep the handshake open. This is the *only* branch allowed
    // to answer 204.
    if !callback.route_matches(expected.path) && !callback.carries_result() {
        // A system proxy in front of the browser can mangle the absolute-form
        // request line into a path that *is* the callback, headless. Recovery
        // only fires when the strict parse found nothing to act on.
        if let Some(recovered) = recover_mangled_callback(target, expected.code_prefix) {
            crate::trace::log(
                "conn | mangled absolute-form callback recovered (a proxy cut the request line inside the code)",
            );
            callback = recovered;
        } else {
            crate::trace::log(&format!(
                "conn | off-route (expected {}), answering 204 and waiting; request target length={}",
                expected.path,
                target.len()
            ));
            respond(&mut stream, 204, "").await;
            return Outcome::KeepWaiting;
        }
    }

    // On the registered path but with nothing to act on — a typed URL, a probe.
    // It still gets a document: a 204 here would leave the tab blank or stuck,
    // and ending the handshake would kill the sign-in before the real redirect
    // (which is already in flight) arrives.
    if !callback.carries_result() {
        let body = page(
            200,
            "正在等待授权",
            "MailMuse 正在等待浏览器的授权结果。\n\
             如果这页是你手动打开的，请回到应用重新点一次登录。",
        );
        respond(&mut stream, 200, &body).await;
        return Outcome::KeepWaiting;
    }

    let Callback {
        code,
        state: got_state,
        error,
        error_description,
        recovered,
        ..
    } = callback;

    let state_ok = oauth_state_matches(
        got_state.as_deref(),
        expected.state,
        code.is_some(),
        error.is_some(),
        expected.strict_state,
    );
    if !state_ok {
        // Keep listening: this belongs to another (probably older) sign-in, and
        // the redirect we are waiting for may still be on its way.
        crate::trace::log("conn | state MISMATCH, keeping the listener open");
        let message = if recovered && got_state.is_none() {
            "代理改写了浏览器回调，无法安全验证 state。请回到 MailMuse，使用「浏览器卡住未自动返回」粘贴地址栏中的完整 localhost 链接。\n\
             A proxy changed the callback, so its state could not be verified. Return to MailMuse and paste the full localhost URL using “Browser did not return”."
        } else {
            "这次回调的 state 与当前登录请求不一致。请回到 MailMuse 重新点一次登录。\n\
             This callback state does not match the current sign-in. Return to MailMuse and start sign-in again."
        };
        let body = page(
            400,
            "无法验证授权回调 / Callback could not be verified",
            message,
        );
        respond(&mut stream, 400, &body).await;
        return Outcome::KeepWaiting;
    }

    if got_state.as_deref() != Some(expected.state) {
        crate::trace::log(
            "conn | state missing or rewritten in standard mode; proceeding with PKCE and ID-token nonce checks",
        );
    }

    if let Some(err) = error {
        let detail = match error_description {
            Some(description) if !description.is_empty() => format!("{err}：{description}"),
            _ => err,
        };
        let body = page(
            400,
            "授权被拒绝",
            &format!("{detail}\n\n可以回到 MailMuse 重试，或改用 IMAP / POP3 授权码登录。"),
        );
        respond(&mut stream, 400, &body).await;
        return Outcome::Done(Err(detail));
    }

    // The route matched, the state is ours and there is a code: this is the
    // redirect. Answer the browser *first* — the document is what makes it leave
    // the consent page — then exchange. The page cannot report the exchange
    // result any more, so it promises exactly what it knows: the browser part is
    // done and the app owns the rest (a failed exchange still surfaces there as
    // an `oauth:complete` error).
    let Some(code) = code else {
        let message = "授权服务器既没有返回 code，也没有说明原因。请重新登录。".to_string();
        respond(&mut stream, 400, &page(400, "连接失败", &message)).await;
        return Outcome::Done(Err(message));
    };

    let body = page(
        200,
        "授权成功",
        "授权成功，请返回 MailMuse。\n正在连接邮箱，结果会显示在应用窗口里。",
    );
    respond(&mut stream, 200, &body).await; // writes, flushes, then closes

    // The browser is in front at this exact moment: pull the app back so the
    // user lands on the new account instead of an orphan tab. Both outcomes
    // surface in the app, so both deserve the window.
    if let Some(app) = wake {
        focus_main_window(app);
    }

    Outcome::Done(finish(code).await)
}

/// The page the browser shows. `status` only picks the accent colour and the
/// icon, so a success and a failure look like different outcomes at a glance.
fn page(status: u16, title: &str, text: &str) -> String {
    let ok = (200..300).contains(&status);
    let color = if ok { "#0b57d0" } else { "#b3261e" };
    let mark = if ok { "✓" } else { "!" };
    format!(
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>MailMuse 授权</title>
<style>
body{{font-family:system-ui,-apple-system,"Segoe UI",sans-serif;background:#f6f8fc;display:grid;place-items:center;min-height:100vh;margin:0;padding:24px}}
.card{{background:#fff;padding:32px 40px;border-radius:20px;box-shadow:0 12px 32px rgba(60,64,67,.16);max-width:460px;text-align:center}}
.mark{{width:48px;height:48px;border-radius:50%;background:{color}1a;color:{color};font-size:24px;font-weight:600;display:grid;place-items:center;margin:0 auto 14px}}
h1{{font-size:18px;margin:0 0 12px;color:{color}}}
p{{margin:0;color:#444746;line-height:1.7;font-size:14px;white-space:pre-wrap;word-break:break-word}}
</style></head><body><div class="card"><div class="mark">{mark}</div><h1>{}</h1><p>{}</p></div></body></html>"#,
        escape_html(title),
        escape_html(text)
    )
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Write one complete response and close the connection.
///
/// `flush` before `shutdown` matters: the success page is the only thing that
/// makes the browser leave the consent page, so the bytes must be on the wire
/// before the socket goes away — and `Connection: close` tells the browser not
/// to wait for a keep-alive request it will never send.
///
/// `shutdown` half-closes (FIN) rather than aborting, and the short read that
/// follows waits for the browser to close its end. Without that wait the socket
/// can be torn down while the peer still has bytes in flight, and Windows
/// reports that to the browser as `ECONNRESET` — which Chrome surfaces as a
/// navigation error, discarding the 200 OK it had already received.
async fn respond(stream: &mut tokio::net::TcpStream, status: u16, body: &str) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let reason = match status {
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        _ => "OK",
    };
    let response = if body.is_empty() {
        format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    } else {
        format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nContent-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    };
    let _ = stream.write_all(response.as_bytes()).await;
    // Best-effort: the response is already complete, so a failing peer must not
    // change the outcome of the handshake.
    let _ = stream.flush().await;
    // FIN, not RST.
    let _ = stream.shutdown().await;
    // Let the browser finish reading and close its side; capped so a client that
    // never closes costs 150 ms, not the rest of the sign-in.
    let mut sink = [0u8; 64];
    let _ = tokio::time::timeout(LINGER_TIMEOUT, stream.read(&mut sink)).await;
}

/// How long `respond` waits for the peer to close after the response is sent.
const LINGER_TIMEOUT: Duration = Duration::from_millis(150);

/// Bring the main window back to the foreground after the browser hands the
/// code back.
///
/// Every step is best-effort: a sign-in that succeeded must never be reported
/// as a failure because Windows refused a focus change (it does, for a process
/// that is not in the foreground — the taskbar entry then just flashes).
fn focus_main_window(app: &tauri::AppHandle) {
    use tauri::Manager;
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.unminimize();
    let _ = window.set_focus();
}

/// Exchange the code and store the account. Same code path for the first
/// sign-in and for re-authorising an existing account.
async fn finish_sign_in(
    state: &AppState,
    provider: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
    nonce: &str,
) -> Result<String, String> {
    crate::trace::log(&format!("exchange | provider={} started", provider));
    let (tokens, profile) = match auth::exchange_code(
        &state.http_sensitive(),
        provider,
        code,
        verifier,
        redirect_uri,
        nonce,
    )
    .await
    {
        Ok(result) => {
            crate::trace::log(&format!(
                "exchange | ok scope={} refresh_token={}",
                tokens_scope_hint(&result.0),
                result
                    .0
                    .refresh_token
                    .as_deref()
                    .map_or("none", |_| "present")
            ));
            result
        }
        Err(err) => {
            crate::trace::log("exchange | failed");
            return Err(err);
        }
    };
    ensure_mail_scope(provider, &tokens)?;
    let account = accounts::upsert_oauth_account(state, provider, tokens, profile, None)
        .await
        .map_err(|e| {
            crate::trace::log("account | OAuth account storage failed");
            e.message
        })?;
    crate::trace::log("account | OAuth account stored");
    Ok(account.email)
}

/// The scopes the provider granted, for the trace only.
fn tokens_scope_hint(tokens: &crate::model::OauthTokens) -> String {
    if tokens.scope.is_empty() {
        "none reported".to_string()
    } else {
        tokens.scope.clone()
    }
}

/// Refuse an account whose token cannot read mail.
///
/// Google reports the scopes it actually granted on both the redirect and the
/// token response, and it *can* silently drop a requested restricted scope
/// (the field report behind the request-shape change: `prompt=consent` on the
/// v2 endpoint made it grant only the userinfo scopes). An account built on
/// such a token signs in fine and then dies on the first IMAP login with an
/// opaque `AUTHENTICATIONFAILED`, so the failure is surfaced here, where the
/// granted scopes are still in hand.
fn ensure_mail_scope(provider: &str, tokens: &crate::model::OauthTokens) -> Result<(), String> {
    if provider != "google" || tokens.scope.is_empty() {
        return Ok(());
    }
    if tokens
        .scope
        .split(' ')
        .any(|s| s == "https://mail.google.com/")
    {
        return Ok(());
    }
    let msg = format!(
        "Google 只授予了「{}」，没有授予 Gmail 邮箱访问权限（https://mail.google.com/），\
         这个账号登录成功也无法收发邮件，因此没有保存。请：① 删除账号列表里的同名账号（如有）；\
         ② 重新点「使用 Google 登录」，在 Google 同意页勾选「读取、撰写、发送和永久删除您的所有电子邮件」并继续；\
         ③ 如果同意页里根本没有这一项，说明该 Google 账号的组织策略或应用验证状态阻止了授权，只能换用应用专用密码或其他客户端。",
        tokens.scope
    );
    crate::trace::log(&format!(
        "exchange | scope LACKS mail.google.com, refusing account: {}",
        tokens.scope
    ));
    Err(msg)
}

/* --------------------------------------------------------------- accounts */

/// Plain account list (same shape as `bootstrap.accounts`). `bootstrap` is the
/// usual way to get it in one round trip; this command exists so the
/// `/accounts` collection has a read endpoint like every other resource.
#[tauri::command]
pub async fn list_accounts(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    Ok(json!(accounts::list(&state)))
}

#[tauri::command]
pub async fn create_account(
    state: tauri::State<'_, Arc<AppState>>,
    body: accounts::NewAccount,
) -> ApiResult<Value> {
    let account = accounts::prepare(body)?;
    check_account_connection(&state, &account).await?;
    let account = accounts::save_verified(&state, account).await?;
    // New account: pick up IDLE / EWS streaming / polling immediately instead of
    // on the next restart.
    crate::mail::idle::ensure(state.inner());
    if account.usable_transport() == "ews" {
        crate::mail::ews_push::restart(state.inner(), &account.id);
    }
    crate::mail::poll::ensure(state.inner());
    Ok(account.to_public())
}

#[tauri::command]
pub async fn patch_account(
    state: tauri::State<'_, Arc<AppState>>,
    id: String,
    body: Value,
) -> ApiResult<Value> {
    // Settings are based on the persisted row, so serialize the read-modify-
    // write with syncs and OAuth refresh persistence to avoid restoring an old
    // token or account snapshot.
    let sync_lock = state.sync_lock(&id);
    let _sync_guard = sync_lock.lock().await;
    let write_lock = state.account_write_lock(&id);
    let _write_guard = write_lock.lock().await;
    let account = accounts::update(&state, &id, body)?;
    // The URL, password or transport may have changed; an existing streaming
    // watcher is authenticated against the old settings and would keep failing
    // until the process restarts.
    crate::mail::ews_push::restart(state.inner(), &account.id);
    Ok(account.to_public())
}

#[tauri::command]
pub async fn delete_account(
    state: tauri::State<'_, Arc<AppState>>,
    id: String,
) -> ApiResult<Value> {
    state.begin_account_removal(&id);
    // The IMAP watcher blocks in a socket read while it is idle. Signal it
    // before waiting for any in-flight sync so account deletion is immediate.
    crate::mail::idle::stop(state.inner(), &id);
    // A sync can be inside a streaming IMAP FETCH, where a per-read socket
    // timeout does not bound total command time. Close that account's active
    // command socket so it releases the sync lock promptly and cannot reconnect
    // while removal is pending.
    crate::mail::imap::cancel_account_sessions(&id);
    crate::mail::pop3::cancel_account_sessions(&id);
    crate::mail::ews_push::stop(state.inner(), &id);
    crate::mail::poll::stop(state.inner(), &id);
    // Serialize deletion with in-flight syncs. Otherwise a sync that captured
    // the account before this command can finish later and put the stale
    // account row back after remove() has tombstoned it.
    let sync_lock = state.sync_lock(&id);
    let _sync_guard = sync_lock.lock().await;
    let write_lock = state.account_write_lock(&id);
    let _write_guard = write_lock.lock().await;
    // Stop the watcher first: it holds a credential and would otherwise keep
    // its subscription (and its socket) alive for up to 30 minutes after the
    // account is gone.
    // Pending folder writes for this account have no mailbox to land in.
    state.moves.clear(&id);
    let removal = accounts::remove(&state, &id);
    state.finish_account_removal(&id);
    crate::mail::imap::finish_account_session_cancellation(&id);
    crate::mail::pop3::finish_account_session_cancellation(&id);
    removal?;
    let _ = state.events.send(json!({ "type": "inbox_changed" }));
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn test_account(state: tauri::State<'_, Arc<AppState>>, id: String) -> ApiResult<Value> {
    let _guard = sync::acquire_sync_guard(state.inner(), &id).await?;
    let account = accounts::get(&state, &id)?;
    let transport = account.usable_transport();
    let outcome = if matches!(transport, "ews" | "mapi") {
        sync::cancel_on_account_removal(&state, &id, async {
            Ok(check_account_connection(&state, &account).await)
        })
        .await?
    } else {
        check_account_connection(&state, &account).await
    };
    sync::ensure_account_active(&state, &id)?;
    let write_lock = state.account_write_lock(&id);
    let _write_guard = write_lock.lock().await;
    let mut updated = accounts::get(&state, &id)?;
    match &outcome {
        Ok(_) => {
            updated.status = "ok".into();
            updated.status_message.clear();
        }
        Err(err) => {
            updated.status = "error".into();
            updated.status_message = err.message.clone();
        }
    }
    let _ = state.store.accounts.put(updated);
    let folders = outcome?;
    Ok(json!({ "ok": true, "folders": folders, "transport": transport }))
}

async fn check_account_connection(state: &AppState, account: &Account) -> ApiResult<Vec<String>> {
    let transport = account.usable_transport();
    let label_error = |err: ApiError| {
        ApiError::new(
            err.status,
            format!("{}: {err}", transport.to_ascii_uppercase()),
        )
    };
    let cred = if transport == "mapi" {
        crate::mail::imap::Credential::Password(String::new())
    } else if state.store.accounts.get(&account.id).is_none() && account.auth != "oauth2" {
        // Account setup verifies credentials before the row is committed. For
        // every persisted account, `credential` re-reads the current row and
        // rejects an account deleted while an operation was in flight.
        if account.password.is_empty() {
            return Err(ApiError::unauthorized("该账号没有保存密码，请重新填写"));
        }
        crate::mail::imap::Credential::Password(account.password.clone())
    } else {
        accounts::credential(state, account)
            .await
            .map_err(label_error)?
    };

    let outcome = match transport {
        "mapi" => tokio::task::spawn_blocking(crate::mail::mapi::test)
            .await
            .map_err(|e| ApiError::upstream(e.to_string()))?
            .map(|line| vec![line]),
        "ews" => ews::test(&state.http_ews(), account, &cred)
            .await
            .map(|_| vec!["EWS: Inbox".to_string()]),
        "pop3" => {
            let acc = account.clone();
            tokio::task::spawn_blocking(move || crate::mail::pop3::test(&acc, &cred))
                .await
                .map_err(|e| ApiError::upstream(e.to_string()))?
                .map(|_| vec!["POP3: INBOX".to_string()])
        }
        _ => {
            let acc = account.clone();
            tokio::task::spawn_blocking(move || imap::test(&acc, &cred))
                .await
                .map_err(|e| ApiError::upstream(e.to_string()))?
        }
    };
    outcome.map_err(|err| label_error(ApiError::upstream(err)))
}

#[tauri::command]
pub async fn sync_account_cmd(
    state: tauri::State<'_, Arc<AppState>>,
    id: String,
) -> ApiResult<Value> {
    let report = sync::sync_account(state.inner().clone(), &id, None).await?;
    // Manual syncs share the notification/badge path: mail that arrived since
    // the last poll pops the same toast and updates the tray tooltip.
    sync::emit_sync(state.inner(), &report);

    // Backfill the system folders the background pipeline never touches, so a
    // manual 同步 also fills 垃圾邮件 / 已发送 / … for a profile that has never
    // opened them. Only roles with nothing indexed yet are pulled: re-pulling
    // hundreds of full bodies on every click would cost more than it is worth,
    // and the folders refresh on demand when opened anyway.
    let inner = state.inner().clone();
    tauri::async_runtime::spawn(async move {
        let indexed: std::collections::HashSet<String> = inner
            .store
            .messages_for_account(&id)
            .into_iter()
            .map(|m| m.folder_role.to_ascii_lowercase())
            .collect();
        for role in ["sent", "drafts", "spam", "trash", "archive"] {
            // 垃圾邮件 is refreshed on every manual sync even when it is already
            // indexed: a spam filing that happened on the server after the last
            // pull is exactly the mail the user is looking for.
            if role != "spam" && indexed.contains(role) {
                continue;
            }
            if let Err(err) = crate::mail::sync::sync_folder(inner.clone(), &id, role).await {
                crate::trace::log(&format!("sync | 补充拉取 {role} 失败: {}", err.message));
            }
        }
    });

    Ok(serde_json::to_value(report).unwrap_or(Value::Null))
}

#[tauri::command]
pub async fn folders(state: tauri::State<'_, Arc<AppState>>, id: String) -> ApiResult<Value> {
    let list = sync::folders(&state, &id).await?;
    Ok(Value::Array(list))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderRef {
    pub account_id: String,
    #[serde(default)]
    pub folder: String,
}

/// Pull the next window of older mail in a folder into the local store.
///
/// The list is paged from local data, so without this the user could never
/// scroll past whatever the initial sync happened to fetch.
#[tauri::command]
pub async fn backfill_folder(
    state: tauri::State<'_, Arc<AppState>>,
    params: FolderRef,
) -> ApiResult<Value> {
    let folder = if params.folder.is_empty() {
        "inbox".to_string()
    } else {
        params.folder
    };
    let fetched =
        crate::mail::sync::backfill(state.inner().clone(), &params.account_id, &folder).await?;
    Ok(json!({ "fetched": fetched, "hasMore": fetched > 0 }))
}

/* -------------------------------------------------------------------- mail */

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadQuery {
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default)]
    pub q: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
    #[serde(default)]
    pub unread: Option<bool>,
    #[serde(default)]
    pub starred: Option<bool>,
    /// `0` 低优 / `1` 普通 / `2` 重点. Absent means "全部".
    #[serde(default)]
    pub priority: Option<i64>,
}

fn collect_threads(state: &AppState, account_id: Option<&str>) -> Vec<Thread> {
    match account_id {
        Some(id) => threads::group(
            state
                .store
                .messages_for_account(id)
                .into_iter()
                .filter(|m| !m.flags.deleted)
                .collect(),
        ),
        None => {
            let mut all: Vec<Thread> = Vec::new();
            for account in state.store.accounts.all() {
                all.extend(threads::group(
                    state
                        .store
                        .messages_for_account(&account.id)
                        .into_iter()
                        .filter(|m| !m.flags.deleted)
                        .collect(),
                ));
            }
            all.sort_by(|a, b| b.last_date.cmp(&a.last_date));
            all
        }
    }
}

fn in_folder(thread: &Thread, folder: &str) -> bool {
    if folder.eq_ignore_ascii_case("inbox") {
        return thread.messages.iter().any(message_in_inbox);
    }
    let wanted = folder.to_ascii_lowercase();
    thread.messages.iter().any(|m| {
        m.folder_role.eq_ignore_ascii_case(&wanted)
            || m.mailbox.eq_ignore_ascii_case(folder)
            // A folder synced on demand persists the server's *wire* name
            // (`[Gmail]/&V4NXPpCuTvY-`) because that is what SELECT expects,
            // while the tree sends the decoded label (垃圾邮件): compare both.
            || crate::mail::providers::decode_modified_utf7(&m.mailbox).eq_ignore_ascii_case(folder)
            || m.labels.iter().any(|l| l.eq_ignore_ascii_case(folder))
    })
}

fn message_in_inbox(message: &Message) -> bool {
    message.folder_role.eq_ignore_ascii_case("inbox")
        || (message.folder_role.is_empty() && message.mailbox.eq_ignore_ascii_case("inbox"))
}

fn counts_as_inbox_unread(thread: &Thread) -> bool {
    thread
        .messages
        .iter()
        .any(|m| !m.flags.seen && message_in_inbox(m))
}

/// Is mail in this folder role something the user counts as incoming mail?
///
/// Junk, deleted and draft mail is mail the user already ignored, and sent /
/// outbox copies are never unread for them. Those were the "ghost unread"
/// threads that no list row could explain.
fn role_counts_as_mail(role: &str) -> bool {
    !matches!(
        role.to_ascii_lowercase().as_str(),
        "spam" | "junk" | "trash" | "drafts" | "draft" | "sent" | "outbox"
    )
}

/// Does this thread's unread state belong in the「未读」view and the sidebar
/// badge?
///
/// The same message must be unread and belong to a counted folder.
/// The 未读 view and per-account badges share this predicate.
fn counts_as_unread(thread: &Thread) -> bool {
    thread
        .messages
        .iter()
        .any(|m| !m.flags.seen && role_counts_as_mail(&m.folder_role))
}

/// Does this thread belong in the「重要」view?
///
/// Two things make mail important: a star the user put there, and a level the
/// classifier promoted to 重点 (`priority == 2`). The view used to read
/// `Thread.starred` alone, so every auto-detected important message — the ones
/// wearing the `!` badge in the inbox — was missing from it, which is the one
/// place a user goes to look for exactly that.
///
/// Folder roles are checked per message, like `counts_as_unread`: a starred
/// message the user already threw into trash or junk is dealt with, not
/// important, and it must not drag the whole thread into the view.
fn counts_as_important(thread: &Thread) -> bool {
    thread.messages.iter().any(|m| {
        let role = if m.folder_role.is_empty() {
            "inbox"
        } else {
            m.folder_role.as_str()
        };
        role_counts_as_mail(role) && (m.flags.flagged || m.priority >= crate::classifier::HIGH)
    })
}

/// Folder / unread / priority filtering shared by `list_threads`.
///
/// The virtual views (未读 / 重要) send `unread` / `starred` and must never be
/// emptied by a physical-folder exact match — an unsynced mailbox name or a
/// stale `folder` marker filters nothing when one of those flags is set.
fn apply_list_filters(
    list: Vec<Thread>,
    folder: Option<&str>,
    unread: Option<bool>,
    starred: Option<bool>,
    priority: Option<i64>,
) -> Vec<Thread> {
    let mut list = list;
    let virtual_view = unread == Some(true) || starred == Some(true);
    if let Some(folder) = folder
        .filter(|f| !f.is_empty() && *f != "all")
        .filter(|_| !virtual_view)
    {
        list.retain(|t| in_folder(t, folder));
    }
    if let Some(true) = unread {
        list.retain(counts_as_unread);
    }
    if let Some(true) = starred {
        // `starred` is the wire name for the「重要」view, which is a union of
        // manual stars and auto-promoted mail — not a raw flag test.
        list.retain(counts_as_important);
    }
    if let Some(level) = priority {
        // Thread-level priority is the loudest child, so "重点" surfaces a
        // conversation with one important reply and "通知/低优" only mail where
        // nothing at all is normal or important.
        list.retain(|t| t.priority() == level);
    }
    list
}

#[tauri::command]
pub async fn list_threads(
    state: tauri::State<'_, Arc<AppState>>,
    params: ThreadQuery,
) -> ApiResult<Value> {
    if let Some(account) = &params.account_id {
        if state.store.accounts.get(account).is_none() {
            return Err(ApiError::not_found("账号不存在"));
        }
    }

    // Opening a folder the background pipeline never touches (垃圾邮件 / 已发送 /
    // 草稿 / 已删除 / 归档, plus custom labels) pulls it first — otherwise the
    // row stays a permanently empty view even though the provider has mail in
    // it. `sync_folder` throttles per account+folder, so repeated list queries
    // (search keystrokes, badge refreshes) cost one IMAP round-trip per window.
    if let (Some(account_id), Some(folder)) =
        (params.account_id.as_deref(), params.folder.as_deref())
    {
        let virtual_view = params.unread == Some(true) || params.starred == Some(true);
        if !virtual_view && !folder.is_empty() && folder != "all" {
            let role = crate::mail::providers::role_for_folder(folder);
            if role != "inbox" {
                if let Err(err) =
                    crate::mail::sync::sync_folder(state.inner().clone(), account_id, folder).await
                {
                    crate::trace::log(&format!(
                        "list_threads | 拉取 {folder} 失败: {}",
                        err.message
                    ));
                }
            }
        }
    }

    let started = std::time::Instant::now();
    let mut list = apply_list_filters(
        collect_threads(&state, params.account_id.as_deref()),
        params.folder.as_deref(),
        params.unread,
        params.starred,
        params.priority,
    );
    let snapshot: Vec<Thread> = list.clone();

    let mut mode = "folder";
    let mut answer = String::new();
    if let Some(raw) = params.q.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
        let query = SearchQuery::parse(raw);
        let mut matched: Vec<Thread> = Vec::new();
        for thread in list.iter() {
            if thread.messages.iter().any(|m| query.matches(m)) {
                matched.push(thread.clone());
            }
        }
        mode = "local";
        list = matched;

        if list.is_empty() {
            let semantic_enabled = {
                let guard = state.settings.read().unwrap_or_else(|e| e.into_inner());
                guard.get().ai.features.semantic_search
            };
            if semantic_enabled && has_ai_mail_content_consent(&state) {
                let candidates: Vec<Message> = snapshot
                    .iter()
                    .take(80)
                    .filter_map(|t| t.messages.last().cloned())
                    .collect();
                if let Ok(result) = assist::semantic_search(state.inner(), raw, &candidates).await {
                    let ids: Vec<String> = result
                        .get("ids")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    answer = result
                        .get("answer")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !ids.is_empty() {
                        list = snapshot
                            .iter()
                            .filter(|t| t.messages.iter().any(|m| ids.contains(&m.id)))
                            .cloned()
                            .collect();
                        mode = "semantic";
                    }
                }
            }
        }
    }

    let total = list.len();
    let offset = params.offset.unwrap_or(0);
    // Paged, not capped: the front-end asks for the next page as the user
    // scrolls, and 200 was low enough to hide mail in a busy mailbox.
    let limit = params.limit.unwrap_or(100).clamp(1, 500);
    let page: Vec<Value> = list
        .iter()
        .skip(offset)
        .take(limit)
        .map(|t| {
            if params.unread == Some(true) {
                t.summary_with_unread(|m| role_counts_as_mail(&m.folder_role))
            } else if params.starred != Some(true)
                && params
                    .folder
                    .as_deref()
                    .is_some_and(|f| f.eq_ignore_ascii_case("inbox"))
            {
                t.summary_with_unread(message_in_inbox)
            } else {
                t.summary()
            }
        })
        .collect();

    // Same predicate as the 未读 view above. The per-account census asks with
    // an empty folder on purpose, so `snapshot` is the whole account and the
    // badge counts every visible unread thread the 未读 list would show.
    let unread_total = snapshot.iter().filter(|t| counts_as_unread(t)).count();
    let inbox_unread = snapshot
        .iter()
        .filter(|t| counts_as_inbox_unread(t))
        .count();

    Ok(json!({
        "threads": page,
        "total": total,
        "unread": unread_total,
        "inboxUnread": inbox_unread,
        "mode": mode,
        "answer": answer,
        "aiConsentRequired": !has_ai_mail_content_consent(&state),
        "elapsedMs": started.elapsed().as_millis(),
    }))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadRef {
    #[serde(default)]
    pub account_id: Option<String>,
    pub id: String,
}

#[tauri::command]
pub async fn get_thread(
    state: tauri::State<'_, Arc<AppState>>,
    params: ThreadRef,
) -> ApiResult<Value> {
    let list = collect_threads(&state, params.account_id.as_deref());
    let thread = list
        .into_iter()
        .find(|t| t.id == params.id)
        .ok_or_else(|| ApiError::not_found("找不到该会话"))?;
    let mut value = thread.detail();
    value["ai"] = json!({
        "autoSummary": state.settings.read().unwrap_or_else(|e| e.into_inner()).get().ai.features.auto_summary,
        "consentRequired": !has_ai_mail_content_consent(&state),
    });
    Ok(value)
}

fn find_message(state: &AppState, id: &str) -> ApiResult<Message> {
    state
        .store
        .messages
        .get(id)
        .ok_or_else(|| ApiError::not_found("找不到该邮件"))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlagsPatch {
    /// Single-message form, still used by callers that only hold one id.
    #[serde(default)]
    pub id: String,
    /// Batch form: every unread child of a thread, or a whole row selection.
    /// `id` and `ids` are merged (and de-duplicated) by the handler.
    #[serde(default)]
    pub ids: Vec<String>,
    #[serde(default)]
    pub seen: Option<bool>,
    #[serde(default)]
    pub flagged: Option<bool>,
}

#[tauri::command]
pub async fn set_flags(
    state: tauri::State<'_, Arc<AppState>>,
    body: FlagsPatch,
) -> ApiResult<Value> {
    let mut ids: Vec<String> = Vec::new();
    for id in body.ids.iter().chain(std::iter::once(&body.id)) {
        let id = id.trim();
        if !id.is_empty() && !ids.iter().any(|existing| existing.as_str() == id) {
            ids.push(id.to_string());
        }
    }
    if ids.is_empty() {
        return Err(ApiError::bad("缺少邮件 id"));
    }
    if body.seen.is_none() && body.flagged.is_none() {
        return Err(ApiError::bad("没有要修改的标记"));
    }

    // Resolve every target before touching anything: a stale id must not leave
    // half a thread marked read.
    let mut targets: Vec<Message> = Vec::with_capacity(ids.len());
    for id in &ids {
        targets.push(find_message(&state, id)?);
    }

    // Group per account: the remote write, the local persist and the event all
    // happen under the same per-account lock the sync pipeline uses. Without it
    // a poll that fetched the pre-read snapshot could persist it right after
    // this handler writes `seen: true`, which is the badge bouncing back.
    let mut by_account: std::collections::BTreeMap<String, Vec<Message>> =
        std::collections::BTreeMap::new();
    for message in targets {
        by_account
            .entry(message.account_id.clone())
            .or_default()
            .push(message);
    }

    let mut updated: Vec<Message> = Vec::new();
    for (account_id, mut messages) in by_account {
        let _account = accounts::get(&state, &account_id)?;
        let _guard = sync::acquire_sync_guard(&state, &account_id).await?;

        for message in messages.iter_mut() {
            if let Some(seen) = body.seen {
                message.flags.seen = seen;
            }
            if let Some(flagged) = body.flagged {
                message.flags.flagged = flagged;
            }
        }

        let guard_at = crate::util::now_ms();
        for message in messages.iter_mut() {
            if body.seen.is_some() {
                message.flags_updated_at = Some(guard_at);
            }
            if body.flagged.is_some() {
                message.flagged_updated_at = Some(guard_at);
            }
        }

        state
            .store
            .messages
            .put_many(messages.clone())
            .map_err(ApiError::from)?;

        let message_ids: Vec<String> = messages.iter().map(|m| m.id.clone()).collect();
        updated.extend(messages);
        drop(_guard);

        // Provider confirmation runs after the local commit and never delays
        // this command's response to the UI.
        let background_state = state.inner().clone();
        let background_account = account_id.clone();
        let background_ids = message_ids.clone();
        let seen = body.seen;
        let flagged = body.flagged;
        tauri::async_runtime::spawn(async move {
            write_flags_remote(
                background_state,
                background_account,
                background_ids,
                seen,
                flagged,
                guard_at,
            )
            .await;
        });

        // Tell the webview: the sidebar census, the list and any open reader
        // react to this instead of each click having to guess what changed.
        let _ = state.events.send(json!({
            "type": "flags",
            "accountId": account_id,
            "messageIds": message_ids,
            "seen": body.seen,
            "flagged": body.flagged,
            "at": now_iso(),
        }));
    }

    if updated.len() == 1 {
        Ok(updated[0].to_value())
    } else {
        Ok(json!({ "ok": true, "updated": updated.len() }))
    }
}

/// Confirm a local-first flag change with the provider. The timestamp and
/// requested values identify this exact action, so an older background task
/// cannot overwrite a newer click.
async fn write_flags_remote(
    state: Arc<AppState>,
    account_id: String,
    ids: Vec<String>,
    seen: Option<bool>,
    flagged: Option<bool>,
    guard_at: i64,
) {
    let Ok(_guard) = sync::acquire_sync_guard(&state, &account_id).await else {
        return;
    };
    let Ok(account) = accounts::get(&state, &account_id) else {
        return;
    };
    let mut messages: Vec<Message> = ids
        .iter()
        .filter_map(|id| state.store.messages.get(id))
        .filter(|message| {
            seen.map_or(true, |value| message.flags.seen == value)
                && flagged.map_or(true, |value| message.flags.flagged == value)
                && seen.map_or(true, |_| message.flags_updated_at == Some(guard_at))
                && flagged.map_or(true, |_| message.flagged_updated_at == Some(guard_at))
        })
        .collect();
    if messages.is_empty() {
        return;
    }

    let mut add = Vec::new();
    let mut remove = Vec::new();
    if let Some(value) = seen {
        add_or_remove(value, "Seen", &mut add, &mut remove);
    }
    if let Some(value) = flagged {
        add_or_remove(value, "Flagged", &mut add, &mut remove);
    }

    let remote_ok = match account.usable_transport() {
        "imap" => {
            let Ok(cred) = accounts::credential(&state, &account).await else {
                return; // Keep the guard; a later sync can reconcile it.
            };
            let mut by_mailbox: std::collections::BTreeMap<String, Vec<u32>> =
                std::collections::BTreeMap::new();
            let mut all_ok = true;
            for message in &messages {
                if message.uid == 0 {
                    all_ok = false;
                } else {
                    by_mailbox
                        .entry(message.mailbox.clone())
                        .or_default()
                        .push(message.uid);
                }
            }
            for (mailbox, uids) in by_mailbox {
                let acc = account.clone();
                let credential = cred.clone();
                let add_flags = add.clone();
                let remove_flags = remove.clone();
                match tokio::task::spawn_blocking(move || {
                    imap::store_flags_many(
                        &acc,
                        &credential,
                        &mailbox,
                        &uids,
                        &add_flags,
                        &remove_flags,
                    )
                })
                .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        all_ok = false;
                        crate::trace::log(&format!("flags | IMAP 回写失败: {error}"));
                    }
                    Err(error) => {
                        all_ok = false;
                        crate::trace::log(&format!("flags | IMAP 回写任务失败: {error}"));
                    }
                }
            }
            all_ok
        }
        "ews" => write_ews_flags(&state, &account, &mut messages, seen, flagged).await,
        _ => false, // POP3/MAPI have no writable remote read flag.
    };
    if remote_ok {
        for message in &mut messages {
            if seen.is_some() && message.flags_updated_at == Some(guard_at) {
                message.flags_updated_at = None;
            }
            if flagged.is_some() && message.flagged_updated_at == Some(guard_at) {
                message.flagged_updated_at = None;
            }
        }
    }
    // Even a partial EWS result can rotate ChangeKeys for successful items;
    // persist those while retaining guards on every unconfirmed local flag.
    if let Err(error) = state.store.messages.put_many(messages) {
        crate::trace::log(&format!("flags | 确认远端状态后保存失败: {error}"));
    }
}

fn add_or_remove(
    on: bool,
    flag: &'static str,
    add: &mut Vec<&'static str>,
    remove: &mut Vec<&'static str>,
) {
    if on {
        add.push(flag);
    } else {
        remove.push(flag);
    }
}

/// `UpdateItem` accepts far more, but a batch this size keeps a single failed
/// request from being an all-or-nothing event for a huge selection.
const EWS_FLAG_BATCH: usize = 100;

/// Write `seen` / `flagged` back to Exchange and refresh the stored
/// `ChangeKey` for every item the server accepted.
///
/// The key is the whole point: `UpdateItem` is a compare-and-swap, so the key
/// that comes back from one write must be the key the next write sends.
/// Otherwise starring a message and then reading it fails with
/// `ErrorIrresolvableConflict` — the second write is rejected as stale.
///
/// Returns `true` only when every writable message landed. A `false` keeps the
/// local value under a guard so the next sync cannot undo the click, which is
/// the same contract the IMAP path has.
async fn write_ews_flags(
    state: &Arc<AppState>,
    account: &Account,
    messages: &mut [Message],
    seen: Option<bool>,
    flagged: Option<bool>,
) -> bool {
    let cred = match accounts::credential(state, account).await {
        Ok(cred) => cred,
        Err(err) => {
            eprintln!("[flags] EWS 凭据不可用（本地已更新）: {}", err.message);
            return false;
        }
    };
    let http = state.http_ews();
    let mut all_ok = true;

    // Rows stored before `remote_id` existed cannot be addressed by id. The
    // next sync fills it in (see `persist`), so the click is local-only today
    // and write-through from tomorrow — better than guessing an id.
    let writable: Vec<usize> = (0..messages.len())
        .filter(|index| messages[*index].has_remote_ref())
        .collect();
    if writable.len() < messages.len() {
        all_ok = false;
        crate::trace::log(&format!(
            "[flags] {} 封邮件缺少 EWS ItemId，本次仅本地生效（下次同步后自动补齐）",
            messages.len() - writable.len()
        ));
    }

    for batch in writable.chunks(EWS_FLAG_BATCH) {
        let mut pending: Vec<usize> = batch.to_vec();
        // Two attempts: the second one runs only for items whose key had
        // rotated underneath us, and starts from a key re-read off the server.
        for attempt in 0..2 {
            if pending.is_empty() {
                break;
            }
            let updates: Vec<ews::FlagUpdate> = pending
                .iter()
                .map(|index| ews::FlagUpdate {
                    item_id: messages[*index].remote_id.clone(),
                    change_key: messages[*index].change_key.clone(),
                    seen,
                    flagged,
                })
                .collect();
            let results = match ews::update_items(&http, account, &cred, &updates).await {
                Ok(results) => results,
                Err(err) => {
                    all_ok = false;
                    eprintln!("[flags] EWS 回写失败（本地已更新）: {err}");
                    break;
                }
            };

            let mut retry: Vec<usize> = Vec::new();
            for (slot, result) in pending.iter().copied().zip(results) {
                if result.ok() {
                    let row = &mut messages[slot];
                    if !result.item_id.is_empty() {
                        row.remote_id = result.item_id;
                    }
                    if !result.change_key.is_empty() {
                        row.change_key = result.change_key;
                    }
                } else if attempt == 0 && result.conflict() {
                    // The item changed elsewhere (Outlook, OWA, a rule). Retrying
                    // with the key we already know is stale would fail again.
                    retry.push(slot);
                } else {
                    all_ok = false;
                    eprintln!("[flags] EWS 回写失败（本地已更新）: {}", result.error);
                }
            }

            if attempt == 0 && !retry.is_empty() {
                let mut fresh = Vec::with_capacity(retry.len());
                for slot in retry {
                    match ews::get_item_ref(&http, account, &cred, &messages[slot].remote_id).await
                    {
                        Ok((id, key)) => {
                            messages[slot].remote_id = id;
                            messages[slot].change_key = key;
                            fresh.push(slot);
                        }
                        Err(err) => {
                            all_ok = false;
                            eprintln!("[flags] 无法刷新 EWS ChangeKey（本地已更新）: {err}");
                        }
                    }
                }
                pending = fresh;
                continue;
            }
            break;
        }
    }

    all_ok
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveBatch {
    /// Store ids of every message to re-file. A thread action sends one entry
    /// per child (the list summary carries `messageIds`), so a conversation
    /// cannot leave half its replies behind.
    #[serde(default)]
    pub ids: Vec<String>,
    /// Target role: `trash` / `archive` / `spam` / `inbox` / a folder name.
    pub folder: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteBatch {
    #[serde(default)]
    pub ids: Vec<String>,
    /// `true` = 彻底删除 (gone from the server too). `false` = move to 回收站,
    /// which is what the 删除 button means everywhere else.
    #[serde(default)]
    pub permanent: bool,
}

/// Canonical role for a destination the UI named.
fn canonical_role(folder: &str) -> String {
    let lowered = folder.trim().to_ascii_lowercase();
    match lowered.as_str() {
        "" | "inbox" => "inbox".to_string(),
        "trash" | "deleted" | "deleteditems" | "已删除" => "trash".to_string(),
        "junk" | "spam" | "junkemail" => "spam".to_string(),
        "archive" | "archives" | "all" | "allmail" => "archive".to_string(),
        _ => folder.trim().to_string(),
    }
}

/// Re-file messages locally, then queue the cloud write.
///
/// This is the one place a folder change is committed. The store is written
/// before anything touches the network, so `list_threads`, the reader and the
/// sidebar badges all see the new folder in the same tick as the click — the
/// move is *done* from the user's point of view the moment this returns. The
/// IMAP/EWS half happens in [`crate::move_queue`], and a failure there never
/// rolls the local move back: the message really is where the UI says it is,
/// the server just has not been told yet.
///
/// A missing id counts as "already handled" rather than an error. A rapid
/// second click used to produce 「找不到该邮件」 because the first click had
/// already deleted the row (IMAP path) — now the row stays put, so the second
/// click finds it and is idempotent.
async fn lock_message_accounts(
    state: &Arc<AppState>,
    ids: &[String],
) -> ApiResult<Vec<tokio::sync::OwnedMutexGuard<()>>> {
    let account_ids = ids
        .iter()
        .filter_map(|id| {
            state
                .store
                .messages
                .get(id)
                .map(|message| message.account_id)
                .or_else(|| id.split("::").next().map(str::to_string))
        })
        .collect::<std::collections::BTreeSet<_>>();
    let mut guards = Vec::with_capacity(account_ids.len());
    for account_id in account_ids {
        guards.push(sync::acquire_sync_guard(state, &account_id).await?);
    }
    Ok(guards)
}

async fn commit_move(
    state: &Arc<AppState>,
    ids: &[String],
    role: &str,
) -> ApiResult<(usize, usize)> {
    // Acquire account locks in sorted order: multi-account selections cannot
    // deadlock, and a sync cannot later restore the pre-move folder snapshot.
    let _sync_guards = lock_message_accounts(state, ids).await?;
    let now = crate::util::now_ms();
    let junk = role.eq_ignore_ascii_case("spam");
    let mut moved: Vec<Message> = Vec::with_capacity(ids.len());
    let mut missing = 0usize;
    for id in ids {
        let Some(mut message) = state.store.messages.get(id) else {
            missing += 1;
            continue;
        };
        if message.folder_role.eq_ignore_ascii_case(role) && message.local_move_at.is_none() {
            // Already there and already confirmed by the server — nothing to do.
            continue;
        }
        message.folder_role = role.to_string();
        // Tells the next sync to trust this role even though the server still
        // shows the message in its old folder (see `sync::folder_after_sync`).
        message.local_move_at = Some(now);
        if junk {
            // Junk is read by definition; a bold row in 垃圾邮件 would keep the
            // badge lit for mail the user just dismissed.
            message.flags.seen = true;
        }
        state
            .store
            .messages
            .put(message.clone())
            .map_err(ApiError::from)?;
        MoveQueue::enqueue(state, MoveJob::file(&message, role));
        moved.push(message);
    }
    if !moved.is_empty() {
        let message_ids: Vec<&str> = moved.iter().map(|m| m.id.as_str()).collect();
        let _ = state.events.send(json!({
            "type": "move",
            "accountId": moved[0].account_id,
            "messageIds": message_ids,
            "folder": role,
            "at": now_iso(),
        }));
    }
    Ok((moved.len(), missing))
}

#[tauri::command]
pub async fn move_messages(
    state: tauri::State<'_, Arc<AppState>>,
    body: MoveBatch,
) -> ApiResult<Value> {
    let role = canonical_role(&body.folder);
    if role.is_empty() {
        return Err(ApiError::bad("没有指定目标文件夹"));
    }
    let (updated, missing) = commit_move(state.inner(), &body.ids, &role).await?;
    Ok(json!({
        "ok": true,
        "updated": updated,
        "missing": missing,
        "folder": role,
        "movedTo": role,
    }))
}

/// 删除 / 彻底删除.
///
/// Deleting is a *move to 回收站* — the same local-first path as any other
/// folder change — unless `permanent` is set, in which case the row leaves the
/// local store at once and the server is told to drop it in the background.
#[tauri::command]
pub async fn delete_messages(
    state: tauri::State<'_, Arc<AppState>>,
    body: DeleteBatch,
) -> ApiResult<Value> {
    if !body.permanent {
        let (updated, missing) = commit_move(state.inner(), &body.ids, "trash").await?;
        return Ok(json!({
            "ok": true,
            "updated": updated,
            "missing": missing,
            "folder": "trash",
        }));
    }

    let _sync_guards = lock_message_accounts(state.inner(), &body.ids).await?;

    // Treat the UI as untrusted input. A conversation may contain messages in
    // several folders, and checking only its last message would allow a
    // crafted request (or stale mixed-folder selection) to permanently remove
    // inbox mail. Validate the entire batch before deleting anything.
    for id in &body.ids {
        if let Some(message) = state.store.messages.get(id) {
            if !message.folder_role.eq_ignore_ascii_case("trash") {
                return Err(ApiError::bad(
                    "只能彻底删除已在回收站中的邮件；请先将整封邮件移入回收站",
                ));
            }
        }
    }

    let mut removed = 0usize;
    let mut queued: Vec<&str> = Vec::new();
    let mut removed_messages = Vec::new();
    let mut account_id = String::new();
    for id in &body.ids {
        let Some(message) = state.store.messages.get(id) else {
            continue;
        };
        if let Err(err) = state.store.messages.delete(id) {
            crate::trace::log(&format!("purge | 本地删除失败 {id}: {err}"));
            continue;
        }
        MoveQueue::enqueue(state.inner(), MoveJob::purge(&message));
        if account_id.is_empty() {
            account_id = message.account_id.clone();
        }
        removed += 1;
        queued.push(id);
        removed_messages.push(message);
    }
    if !queued.is_empty() {
        let live_messages = state.store.messages.all();
        crate::blob::remove_messages(&state.data_dir, &removed_messages, &live_messages);
    }
    if !queued.is_empty() {
        let _ = state.events.send(json!({
            "type": "move",
            "accountId": account_id,
            "messageIds": queued,
            "folder": "purged",
            "at": now_iso(),
        }));
    }
    Ok(json!({ "ok": true, "purged": removed }))
}

/* ---------------------------------------------------- contacts & priority */

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactInput {
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub is_vip: Option<bool>,
}

/// Address-book rows plus the per-group counts the filter capsules show.
#[tauri::command]
pub async fn list_contacts(
    state: tauri::State<'_, Arc<AppState>>,
    query: Option<String>,
    group: Option<String>,
) -> ApiResult<Value> {
    let rows = crate::contacts::list(&state.store, query.as_deref(), group.as_deref());
    let all = state.store.contacts.all();
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    counts.insert("全部".into(), all.len());
    for row in &all {
        *counts.entry(row.group_name.clone()).or_insert(0) += 1;
    }
    Ok(json!({
        "contacts": rows.iter().map(|c| c.to_value()).collect::<Vec<_>>(),
        "total": rows.len(),
        "counts": counts,
        "groups": crate::model::CONTACT_GROUPS,
    }))
}

#[tauri::command]
pub async fn upsert_contact(
    state: tauri::State<'_, Arc<AppState>>,
    body: ContactInput,
) -> ApiResult<Value> {
    let row = crate::contacts::upsert(
        &state.store,
        &body.email,
        &body.display_name,
        body.group.as_deref(),
        body.note.as_deref(),
        body.is_vip,
    )
    .map_err(ApiError::bad)?;
    Ok(json!({ "ok": true, "contact": row.to_value() }))
}

#[tauri::command]
pub async fn delete_contact(
    state: tauri::State<'_, Arc<AppState>>,
    id: String,
) -> ApiResult<Value> {
    let removed = crate::contacts::remove(&state.store, &id).map_err(ApiError::bad)?;
    Ok(json!({ "ok": true, "removed": removed }))
}

#[tauri::command]
pub async fn get_contact_by_email(
    state: tauri::State<'_, Arc<AppState>>,
    email: String,
) -> ApiResult<Value> {
    let found = state.store.contact_by_email(&email);
    Ok(json!({ "contact": found.map(|c| c.to_value()) }))
}

/// One entry per address, already ordered best-first.
///
/// The compose window asks this on every (debounced) keystroke, so the caller
/// gets a small, pre-ranked list instead of the whole book to filter itself.
/// `query` is whatever is in the input — commas and all; only the fragment
/// being typed is matched.
#[tauri::command]
pub async fn suggest_recipients(
    state: tauri::State<'_, Arc<AppState>>,
    query: String,
    limit: Option<usize>,
) -> ApiResult<Value> {
    let limit = limit.unwrap_or(crate::contacts::SUGGEST_LIMIT);
    let rows = crate::contacts::suggest(&state.store, &query, limit);
    Ok(json!({
        "suggestions": rows.iter().map(|s| s.to_value()).collect::<Vec<_>>(),
        "total": rows.len(),
    }))
}

/// Whole address book as vCard 3.0 text. The webview turns it into a download;
/// nothing is written to disk here.
#[tauri::command]
pub async fn export_contacts_vcf(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    let rows = crate::contacts::list(&state.store, None, None);
    if rows.is_empty() {
        return Err(ApiError::bad("联系人还是空的，没有可导出的内容"));
    }
    let content = crate::contacts::export_vcf(&rows);
    Ok(json!({
        "filename": format!("MailMuse-contacts-{}.vcf", now_iso().get(..10).unwrap_or("export")),
        "count": rows.len(),
        "content": content,
    }))
}

#[tauri::command]
pub async fn import_contacts_vcf(
    state: tauri::State<'_, Arc<AppState>>,
    content: String,
) -> ApiResult<Value> {
    let (created, updated, skipped) =
        crate::contacts::import_vcf(&state.store, &content).map_err(ApiError::bad)?;
    Ok(json!({ "ok": true, "created": created, "updated": updated, "skipped": skipped }))
}

/// Every attachment the local store knows about, newest mail first.
///
/// The list is built from the message index (no blob reads): filename, size,
/// MIME and the parent message's subject / sender / date are all already on
/// the row. Inline parts are skipped — a `Content-ID` payload is a signature
/// logo or a tracking pixel, not something the user wants to download.
#[tauri::command]
pub async fn list_all_attachments(
    state: tauri::State<'_, Arc<AppState>>,
    query: Option<String>,
    limit: Option<usize>,
) -> ApiResult<Value> {
    let needle = query.unwrap_or_default().trim().to_lowercase();
    let limit = limit.unwrap_or(200).clamp(1, 2000);

    let mut rows: Vec<(String, Value)> = Vec::new();
    state.store.messages.for_each(|m| {
        if m.attachments.is_empty() {
            return;
        }
        let role = m.folder_role.to_ascii_lowercase();
        if matches!(
            role.as_str(),
            "trash" | "spam" | "junk" | "drafts" | "outbox"
        ) {
            return;
        }
        for (index, att) in m.attachments.iter().enumerate() {
            if att
                .content_id
                .as_deref()
                .map(|id| !id.trim().is_empty())
                .unwrap_or(false)
            {
                continue;
            }
            if !needle.is_empty() && !att.filename.to_lowercase().contains(&needle) {
                continue;
            }
            rows.push((
                m.date.clone(),
                json!({
                    "messageId": m.id,
                    "index": index,
                    "filename": att.filename,
                    "size": att.size,
                    "mime": att.mime,
                    "subject": m.subject,
                    "from": m.from.to_value(),
                    "date": m.date,
                    "accountId": m.account_id,
                    "folderRole": m.folder_role,
                }),
            ));
        }
    });
    // Newest first, then by name so equal timestamps do not shuffle between
    // renders. Sorting the collected tuples keeps the message walk linear.
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    let total = rows.len();
    let items: Vec<Value> = rows.into_iter().take(limit).map(|(_, v)| v).collect();
    Ok(json!({ "attachments": items, "total": total }))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PriorityPatch {
    pub id: String,
    /// `0` 垃圾 / `2` 重要. `1` is accepted for completeness (and un-learns
    /// nothing) but the UI never sends it.
    pub priority: i64,
}

/// Manual priority feedback: persist the verdict, teach the model, and move the
/// message between the inbox and the server's junk folder.
///
/// The move half goes through [`commit_move`], so it is instant locally and the
/// server write happens behind the click. That matters here more than anywhere
/// else: 标为垃圾 is the button people hit twice when the list does not react.
#[tauri::command]
pub async fn update_message_priority(
    state: tauri::State<'_, Arc<AppState>>,
    body: PriorityPatch,
) -> ApiResult<Value> {
    let level = body
        .priority
        .clamp(crate::classifier::LOW, crate::classifier::HIGH);
    let mut message = find_message(&state, &body.id)?;
    let account = accounts::get(&state, &message.account_id)?;

    let in_junk = crate::classifier::is_junk_folder(&message.folder_role, &message.mailbox);
    message.priority = level;
    message.priority_source = "manual".into();
    if level == crate::classifier::LOW {
        // Junk is read by definition; leaving it bold would keep the badge lit
        // for mail the user just dismissed.
        message.flags.seen = true;
    }

    // Train on exactly the features ingest scored, so the next stranger with
    // the same vocabulary lands on the same verdict.
    let features = crate::classifier::features_for_message(&message);
    let spam = level == crate::classifier::LOW;
    if let Err(err) = crate::classifier::train(&state.store, &features, spam) {
        crate::trace::log(&format!("priority | 训练失败（不影响本次标记）: {err}"));
    }

    // The verdict itself first: it is what the list renders, and it must land
    // even when the message is already in the right folder.
    state
        .store
        .messages
        .put(message.clone())
        .map_err(ApiError::from)?;

    // Then the folder, when the verdict implies one.
    let target = if spam && !in_junk {
        Some("spam")
    } else if level == crate::classifier::HIGH && in_junk {
        Some("inbox")
    } else {
        None
    };
    let mut moved = String::new();
    if let Some(role) = target {
        commit_move(state.inner(), std::slice::from_ref(&message.id), role).await?;
        moved = role.to_string();
    } else if spam {
        push_seen(state.inner(), &account, &message).await;
    }

    Ok(json!({
        "ok": true,
        "priority": level,
        "prioritySource": "manual",
        "movedTo": moved,
    }))
}

/// Mark one message read on the server, best effort. Local state is already
/// written by the caller; a failure here is logged, not surfaced.
async fn push_seen(state: &Arc<AppState>, account: &crate::model::Account, message: &Message) {
    let cred = match accounts::credential(state, account).await {
        Ok(cred) => cred,
        Err(err) => {
            crate::trace::log(&format!("priority | 取凭据失败: {}", err.message));
            return;
        }
    };
    match account.usable_transport() {
        "imap" => {
            let acc = account.clone();
            let mailbox = message.mailbox.clone();
            let uid = message.uid;
            let result = tokio::task::spawn_blocking(move || {
                imap::store_flags_many(&acc, &cred, &mailbox, &[uid], &["Seen"], &[])
            })
            .await;
            if let Ok(Err(err)) = result {
                crate::trace::log(&format!("priority | IMAP 标已读失败: {err}"));
            }
        }
        "ews" if message.has_remote_ref() => {
            let update = ews::FlagUpdate {
                item_id: message.remote_id.clone(),
                change_key: message.change_key.clone(),
                seen: Some(true),
                flagged: None,
            };
            match ews::update_items(&state.http_ews(), account, &cred, &[update]).await {
                Ok(results) => {
                    for result in results {
                        if !result.ok() {
                            crate::trace::log(&format!(
                                "priority | EWS 标已读失败: {}",
                                result.error
                            ));
                        }
                    }
                }
                Err(err) => crate::trace::log(&format!("priority | EWS 标已读失败: {err}")),
            }
        }
        _ => {}
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SendRequest {
    pub account_id: String,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    pub subject: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub html: Option<String>,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references: Vec<String>,
    #[serde(default)]
    pub attachments: Vec<UploadedAttachment>,
    /// Send as one of the account's aliases instead of its primary address.
    /// Ignored (with the primary kept) unless it is on `account.aliases`:
    /// letting the webview name any From is how a signature ends up spoofing
    /// somebody else's domain.
    #[serde(default)]
    pub from: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedAttachment {
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub mime: String,
    #[serde(default)]
    pub data: String,
}

const MAX_ATTACHMENT_TOTAL: usize = 50 * 1024 * 1024;
const MAX_SINGLE_ATTACHMENT: usize = crate::blob::MAX_BLOB;

#[tauri::command]
pub async fn send_mail(
    state: tauri::State<'_, Arc<AppState>>,
    body: SendRequest,
) -> ApiResult<Value> {
    deliver(state.inner(), body).await
}

/// Send one message. Shared by the `send_mail` command and the "send later"
/// scheduler, which has no `tauri::State` of its own to hand over.
pub async fn deliver(state: &Arc<AppState>, body: SendRequest) -> ApiResult<Value> {
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法发送邮件"));
    }
    let account = accounts::get(state, &body.account_id)?;
    if body.to.is_empty() && body.cc.is_empty() && body.bcc.is_empty() {
        return Err(ApiError::bad("至少需要一个收件人"));
    }
    let encoded_total = body
        .attachments
        .iter()
        .fold(0usize, |sum, file| sum.saturating_add(file.data.len()));
    if encoded_total > MAX_ATTACHMENT_TOTAL.saturating_mul(2) {
        return Err(ApiError::bad("附件总大小超过 50 MB，请改用网盘链接"));
    }
    let max_encoded_single = MAX_SINGLE_ATTACHMENT.saturating_add(2) / 3 * 4;
    if body
        .attachments
        .iter()
        .any(|file| file.data.len() > max_encoded_single)
    {
        return Err(ApiError::bad("单个附件超过 48 MiB 上限"));
    }
    let mut attachments: Vec<mime::OutAttachment> = Vec::new();
    let mut total_bytes = 0usize;
    for file in &body.attachments {
        let data = crate::util::unb64(&file.data)
            .map_err(|e| ApiError::bad(format!("附件「{}」{e}", file.filename)))?;
        if data.len() > MAX_SINGLE_ATTACHMENT {
            return Err(ApiError::bad("单个附件超过 48 MiB 上限"));
        }
        total_bytes = total_bytes.saturating_add(data.len());
        if total_bytes > MAX_ATTACHMENT_TOTAL {
            return Err(ApiError::bad("附件总大小超过 50 MB，请改用网盘链接"));
        }
        attachments.push(mime::OutAttachment {
            filename: if file.filename.trim().is_empty() {
                "attachment".into()
            } else {
                file.filename.clone()
            },
            mime: if file.mime.trim().is_empty() {
                "application/octet-stream".into()
            } else {
                file.mime.clone()
            },
            data,
        });
    }

    let to = body
        .to
        .iter()
        .map(|a| crate::util::parse_address(a))
        .filter(|a| !a.email.is_empty())
        .collect::<Vec<_>>();
    let cc = body
        .cc
        .iter()
        .map(|a| crate::util::parse_address(a))
        .filter(|a| !a.email.is_empty())
        .collect::<Vec<_>>();
    let bcc = body
        .bcc
        .iter()
        .map(|a| crate::util::parse_address(a))
        .filter(|a| !a.email.is_empty())
        .collect::<Vec<_>>();
    if to.is_empty() && cc.is_empty() && bcc.is_empty() {
        return Err(ApiError::bad("至少需要一个有效收件人地址"));
    }

    // An alias is only honoured when the account actually owns it; anything
    // else falls back to the primary address silently rather than failing a
    // send the user already confirmed.
    let requested = body
        .from
        .as_deref()
        .map(crate::contacts::normalize_email)
        .unwrap_or_default();
    let alias = account
        .aliases
        .iter()
        .map(|a| crate::contacts::normalize_email(a))
        .find(|a| !a.is_empty() && *a == requested);
    let from_email = alias.unwrap_or_else(|| account.email.clone());
    let mut outgoing = mime::Outgoing {
        from: Address {
            name: if account.display_name.is_empty() {
                from_email.clone()
            } else {
                account.display_name.clone()
            },
            email: from_email,
        },
        to: to.clone(),
        cc: cc.clone(),
        bcc: bcc.clone(),
        subject: body.subject.clone(),
        text: body.body.clone(),
        html: body.html.clone().filter(|h| !h.trim().is_empty()),
        in_reply_to: body.in_reply_to.clone(),
        references: body.references.clone(),
        attachments: attachments.clone(),
        message_id: None,
    };
    crate::mail::smtp::validate_address(&outgoing.from.email, "发件人").map_err(ApiError::bad)?;
    for recipient in outgoing.to.iter().chain(&outgoing.cc).chain(&outgoing.bcc) {
        crate::mail::smtp::validate_address(&recipient.email, "收件人").map_err(ApiError::bad)?;
    }
    let sent_message_id = mime::new_message_id(&outgoing.from.email);
    outgoing.message_id = Some(sent_message_id.clone());

    let transport = account.usable_transport().to_string();
    let cred = if transport == "mapi" {
        crate::mail::imap::Credential::Password(String::new())
    } else {
        accounts::credential(state, &account).await?
    };
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("发送期间本地保险库已锁定；邮件未提交"));
    }

    // Exchange accounts send through `CreateItem` by default: the server files
    // its own copy and the item keeps a real `ItemId`, so the Sent row can be
    // starred/read back later. Legacy accounts can have an auto-discovered
    // SMTP server saved alongside EWS, which requires different credentials.
    let mut sent_ref: Option<ews::SentRef> = None;

    let outcome: Result<String, String> = if transport == "mapi" {
        let acc = account.clone();
        let mail = outgoing.clone();
        tokio::task::spawn_blocking(move || crate::mail::mapi::send(&acc, &mail))
            .await
            .map_err(|e| ApiError::upstream(e.to_string()))?
    } else if transport == "ews" {
        match ews::send(&state.http_send(), &account, &cred, &outgoing).await {
            Ok(reference) => {
                sent_ref = Some(reference);
                Ok("EWS: 已通过 CreateItem 提交并保存到「已发送」".to_string())
            }
            Err(err) => Err(err),
        }
    } else {
        let acc = account.clone();
        let mail = outgoing.clone();
        tokio::task::spawn_blocking(move || smtp::send(&acc, &cred, &mail))
            .await
            .map_err(|e| ApiError::upstream(e.to_string()))?
    };
    let response = outcome.map_err(ApiError::upstream)?;

    // Replies tend to come in a burst right after a send: put the poller on
    // its fast cadence for the next three minutes.
    *state.last_send_at.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());

    // Whoever you just wrote to is now somebody you know: unknown addresses are
    // filed into 默认 silently, known ones get their interaction count bumped.
    // Best-effort — a full disk must not turn a delivered mail into an error —
    // and done before `to`/`cc` move into the stored Sent row.
    let mut recipients = to.clone();
    recipients.extend(cc.iter().cloned());
    crate::contacts::remember_recipients(&state.store, &recipients);

    let sent_id = format!("{}::Sent::{}", account.id, new_id("s"));
    // Keep the exact RFC 822 payload locally so locally-created Sent rows can
    // still download or forward their attachments after a restart.
    let raw_sent = mime::render(&outgoing);
    let _ = crate::blob::save(&state.data_dir, &sent_id, &raw_sent);
    for (index, attachment) in attachments.iter().enumerate() {
        let _ = crate::blob::save_attachment(&state.data_dir, &sent_id, index, &attachment.data);
    }
    let sent = Message {
        id: sent_id,
        account_id: account.id.clone(),
        mailbox: "Sent".into(),
        // This is a synthetic local row, not a server UID. Zero is invalid in
        // IMAP and prevents later flag/move commands from targeting an
        // unrelated message that happens to have a colliding numeric UID.
        uid: 0,
        message_id: sent_message_id,
        in_reply_to: body.in_reply_to.clone(),
        references: body.references.clone(),
        from: outgoing.from.clone(),
        to,
        cc,
        bcc,
        reply_to: None,
        subject: body.subject.clone(),
        date: now_iso(),
        snippet: String::new(),
        text: body.body.clone(),
        html: body.html.clone(),
        flags: crate::model::Flags {
            seen: true,
            answered: true,
            ..Default::default()
        },
        size: body.body.len() as u64 + total_bytes as u64,
        attachments: attachments
            .iter()
            .map(|a| crate::model::Attachment {
                filename: a.filename.clone(),
                mime: a.mime.clone(),
                size: a.data.len() as u64,
                content_id: None,
            })
            .collect(),
        labels: vec![],
        snooze_until: None,
        folder_role: "sent".into(),
        local_move_at: None,
        flags_updated_at: None,
        flagged_updated_at: None,
        // EWS returns the id of the copy it filed into Sent Items. Keeping it
        // (plus the change key) means starring or re-reading that row from the
        // UI writes back to the real item instead of falling back to local-only.
        remote_id: sent_ref
            .as_ref()
            .map(|r| r.item_id.clone())
            .unwrap_or_default(),
        change_key: sent_ref
            .as_ref()
            .map(|r| r.change_key.clone())
            .unwrap_or_default(),
        ews_body_pending: false,
        imap_body_pending: false,
        // Sent mail is normal by definition: it never goes through the
        // classifier, there is nobody to protect the user from.
        priority: crate::classifier::NORMAL,
        priority_source: "auto".into(),
        bulk_hint: false,
        otp: String::new(),
        list_unsubscribe: String::new(),
        list_unsubscribe_post: false,
    };
    let _ = state.store.messages.put(sent);

    Ok(json!({ "ok": true, "server": response }))
}

/* -------------------------------------------------------- send later / discovery */

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleRequest {
    /// RFC 3339 instant the user picked (`datetime-local` converted by the webview).
    pub send_at: String,
    /// The same payload `send_mail` takes, flattened so the frontend can send
    /// one object instead of nesting it under `mail`.
    #[serde(flatten)]
    pub mail: SendRequest,
}

/// Queue a message for later. Delivery happens in `mail::scheduler`, which
/// survives a restart because the queue is on disk.
#[tauri::command]
pub async fn schedule_mail(
    state: tauri::State<'_, Arc<AppState>>,
    body: ScheduleRequest,
) -> ApiResult<Value> {
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法安排定时邮件"));
    }
    let when = time::OffsetDateTime::parse(
        &body.send_at,
        &time::format_description::well_known::Rfc3339,
    )
    .map_err(|_| ApiError::bad("定时发送的时间格式不正确"))?
    .to_offset(time::UtcOffset::UTC);
    let now = time::OffsetDateTime::now_utc();
    if when <= now + time::Duration::seconds(30) {
        return Err(ApiError::bad("定时发送的时间要晚于当前时间 30 秒以上"));
    }
    if body.mail.to.is_empty() && body.mail.cc.is_empty() && body.mail.bcc.is_empty() {
        return Err(ApiError::bad("至少需要一个收件人"));
    }
    // Verify the account exists now, not fifteen minutes from now on a timer
    // nobody is watching.
    accounts::get(&state, &body.mail.account_id)?;

    let encoded_total = body
        .mail
        .attachments
        .iter()
        .fold(0usize, |sum, attachment| {
            sum.saturating_add(attachment.data.len())
        });
    if encoded_total > MAX_ATTACHMENT_TOTAL * 2 {
        return Err(ApiError::bad("待发附件总大小超过 50 MB，请改用网盘链接"));
    }
    let mut total = 0usize;
    for attachment in &body.mail.attachments {
        let decoded = crate::util::unb64(&attachment.data)
            .map_err(|error| ApiError::bad(format!("附件「{}」{error}", attachment.filename)))?;
        if decoded.len() > MAX_SINGLE_ATTACHMENT {
            return Err(ApiError::bad("单个待发附件超过 48 MiB 上限"));
        }
        total = total.saturating_add(decoded.len());
        if total > MAX_ATTACHMENT_TOTAL {
            return Err(ApiError::bad("待发附件总大小超过 50 MB，请改用网盘链接"));
        }
    }

    let job = crate::model::ScheduledMail {
        id: new_id("sch_"),
        account_id: body.mail.account_id.clone(),
        send_at: crate::util::format_utc(when),
        payload: serde_json::to_value(&body.mail).map_err(ApiError::from)?,
        created_at: now_iso(),
        status: "pending".into(),
        last_error: String::new(),
    };
    state
        .store
        .scheduled
        .put(job.clone())
        .map_err(ApiError::from)?;

    Ok(json!({ "scheduled": true, "id": job.id, "sendAt": job.send_at }))
}

#[tauri::command]
pub async fn list_scheduled(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    let mut jobs = state.store.scheduled.all();
    jobs.sort_by(|a, b| a.send_at.cmp(&b.send_at));
    Ok(Value::Array(
        jobs.into_iter()
            .map(|job| {
                json!({
                    "id": job.id,
                    "accountId": job.account_id,
                    "sendAt": job.send_at,
                    "subject": job.payload.get("subject").and_then(Value::as_str).unwrap_or(""),
                    "to": job.payload.get("to").cloned().unwrap_or_else(|| json!([])),
                    "status": job.status,
                    "lastError": job.last_error,
                })
            })
            .collect(),
    ))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelScheduledRequest {
    pub id: String,
}

#[tauri::command]
pub async fn cancel_scheduled(
    state: tauri::State<'_, Arc<AppState>>,
    body: CancelScheduledRequest,
) -> ApiResult<Value> {
    let _guard = state.scheduled_lock.lock().await;
    let Some(job) = state.store.scheduled.get(&body.id) else {
        return Ok(json!({ "ok": true, "cancelled": false }));
    };
    if job.status == "sending" {
        return Err(ApiError::bad("邮件正在提交服务器，暂时无法取消"));
    }
    let deleted = state
        .store
        .scheduled
        .delete(&body.id)
        .map_err(ApiError::from)?;
    if deleted {
        state.store.scheduled.compact_now();
    }
    Ok(json!({ "ok": true, "cancelled": deleted }))
}

/// Probe a domain for its mail servers (autoconfig → SRV → Exchange → guesses).
///
/// The module owns its own HTTP client: discovery needs a 3 s connect timeout
/// that the shared 120 s client cannot express, and reusing one client across
/// clicks keeps the DoH TLS sessions warm.
#[tauri::command]
pub async fn discover_mail_config(
    _state: tauri::State<'_, Arc<AppState>>,
    email: String,
) -> ApiResult<Value> {
    crate::mail::autodiscover::discover(&email)
        .await
        .map_err(ApiError::bad)
}

/* ------------------------------------------------------------- attachments */

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentQuery {
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub index: usize,
    /// Kept so the webview's existing `inline` query field deserialises; under
    /// Tauri the attachment always comes back as base64 and the frontend
    /// decides whether to render inline, so this flag is no longer consulted
    /// server-side.
    #[serde(default)]
    #[allow(dead_code)]
    pub inline: Option<bool>,
}

/// Return an attachment as base64 so the webview can build a blob URL. The
/// former Axum route streamed bytes straight to the browser; under Tauri the
/// webview fetches through an `invoke` instead, so we hand back a JSON envelope.
#[tauri::command]
pub async fn get_attachment(
    state: tauri::State<'_, Arc<AppState>>,
    query: AttachmentQuery,
) -> ApiResult<Value> {
    let (filename, mime_type, part_bytes) =
        attachment_bytes(&state, &query.message_id, query.index)?;
    let data = base64::engine::general_purpose::STANDARD.encode(&part_bytes);
    Ok(json!({
        "filename": filename,
        "mime": mime_type,
        "size": part_bytes.len(),
        "data": data,
    }))
}

/// Resolve an attachment's bytes + metadata, shared by preview/export commands.
fn attachment_bytes(
    state: &AppState,
    message_id: &str,
    index: usize,
) -> ApiResult<(String, String, Vec<u8>)> {
    let message = find_message(state, message_id)?;
    let meta = message
        .attachments
        .get(index)
        .cloned()
        .ok_or_else(|| ApiError::not_found("这封邮件没有这个附件"))?;

    let (part_filename, part_mime, part_bytes) =
        match crate::blob::load(&state.data_dir, message_id) {
            Some(raw) => {
                let part = mime::attachment_at(&raw, index).ok_or_else(|| {
                    ApiError::not_found("原始报文里找不到这个附件（可能已被服务器改写）")
                })?;
                (part.filename, part.mime, part.bytes)
            }
            None => {
                let bytes = crate::blob::load_attachment(&state.data_dir, message_id, index)
                    .or_else(|| {
                        message.remote_id.strip_prefix("mapi:entry:").and_then(|_| {
                            crate::blob::load_attachment(&state.data_dir, &message.remote_id, index)
                        })
                    })
                    .or_else(|| {
                        // MAPI has no raw RFC 822 blob; older builds keyed its
                        // decoded attachment parts by the parsed Message-ID.
                        crate::blob::load_attachment(&state.data_dir, &message.message_id, index)
                    })
                    .ok_or_else(|| {
                        ApiError::not_found("本地还没有缓存这封邮件的附件；请重新同步该账号")
                    })?;
                (meta.filename.clone(), meta.mime.clone(), bytes)
            }
        };

    let filename = if part_filename.trim().is_empty() {
        meta.filename.clone()
    } else {
        part_filename.clone()
    };
    let mime_type = if part_mime.trim().is_empty() {
        "application/octet-stream".to_string()
    } else {
        part_mime
    };
    Ok((filename, mime_type, part_bytes))
}

/// Write a slice to a temp file so the OS can open it with its default program.
fn temp_path_for(filename: &str) -> Result<std::path::PathBuf, String> {
    let mut dir = std::env::temp_dir();
    dir.push("mailmuse");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
    cleanup_opened_attachment_temps(&dir);
    let safe = crate::util::slug(filename);
    dir.push(format!("open-{}-{safe}", crate::util::new_id("")));
    Ok(dir)
}

/// Keep files available to the external viewer, then remove only this feature's
/// abandoned files after a day. A unique name prevents concurrent opens of
/// same-named attachments from overwriting each other.
fn cleanup_opened_attachment_temps(dir: &std::path::Path) {
    const RETAIN: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_name().to_string_lossy().starts_with("open-") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        if now.duration_since(modified).is_ok_and(|age| age >= RETAIN) {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Remove abandoned plaintext attachment copies when the application starts.
pub(crate) fn cleanup_attachment_temps_at_startup() {
    let dir = std::env::temp_dir().join("mailmuse");
    cleanup_opened_attachment_temps(&dir);
}

fn write_opened_attachment_temp(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.flush()
}

#[cfg(test)]
mod opened_attachment_tests {
    use super::{temp_path_for, write_opened_attachment_temp};

    #[test]
    fn opening_same_named_attachments_uses_distinct_temp_files() {
        let first = temp_path_for("quarterly/report.pdf").unwrap();
        let second = temp_path_for("quarterly/report.pdf").unwrap();
        assert_ne!(first, second);
        assert_eq!(first.parent(), second.parent());
        assert!(first
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("report.pdf"));
        assert!(second
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with("report.pdf"));
    }

    #[test]
    fn opened_attachment_copy_is_private_and_never_overwrites() {
        let path = temp_path_for("private.txt").unwrap();
        write_opened_attachment_temp(&path, b"private attachment").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"private attachment");
        assert!(write_opened_attachment_temp(&path, b"replacement").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = std::fs::remove_file(path);
    }
}

/// Pop the system "save" dialog and write the attachment to the chosen path.
/// The dialog runs on a blocking thread; nothing is written unless the user
/// picks a destination.
#[tauri::command]
pub async fn save_attachment(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    message_id: String,
    index: usize,
) -> ApiResult<Value> {
    let (filename, _mime, bytes) = attachment_bytes(&state, &message_id, index)?;
    let suggested = if filename.trim().is_empty() {
        "attachment".to_string()
    } else {
        filename.clone()
    };
    let written = tokio::task::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        let Some(path) = app
            .dialog()
            .file()
            .set_file_name(&suggested)
            .blocking_save_file()
        else {
            return Ok::<_, ApiError>(None); // user cancelled
        };
        let path = path
            .into_path()
            .map_err(|e| ApiError::internal(format!("无法解析保存路径: {e}")))?;
        std::fs::write(&path, &bytes)
            .map_err(|e| ApiError::internal(format!("写入文件失败: {e}")))?;
        Ok::<_, ApiError>(Some(path.display().to_string()))
    })
    .await
    .map_err(|e| ApiError::upstream(e.to_string()))??;

    Ok(json!({ "ok": true, "saved": written }))
}

/// Write the attachment to a temp file and open it with the system default
/// program (image viewer, PDF reader, …) — never inside the app window.
#[tauri::command]
pub async fn open_attachment(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    message_id: String,
    index: usize,
) -> ApiResult<Value> {
    let (filename, _mime, bytes) = attachment_bytes(&state, &message_id, index)?;
    let opened = tokio::task::spawn_blocking(move || {
        use tauri_plugin_opener::OpenerExt;
        let path = temp_path_for(&filename).map_err(ApiError::internal)?;
        if let Err(error) = write_opened_attachment_temp(&path, &bytes) {
            let _ = std::fs::remove_file(&path);
            return Err(ApiError::internal(format!("写入临时文件失败: {error}")));
        }
        let path_str = path.display().to_string();
        if let Err(error) = app.opener().open_path(&path_str, None::<&str>) {
            let _ = std::fs::remove_file(&path);
            return Err(ApiError::internal(format!("打开文件失败: {error}")));
        }
        Ok::<_, ApiError>(path.display().to_string())
    })
    .await
    .map_err(|e| ApiError::upstream(e.to_string()))??;

    Ok(json!({ "ok": true, "opened": opened }))
}

#[tauri::command]
pub async fn download_raw(
    state: tauri::State<'_, Arc<AppState>>,
    message_id: String,
) -> ApiResult<Value> {
    let message = find_message(&state, &message_id)?;
    let raw = crate::blob::load(&state.data_dir, &message_id).ok_or_else(|| {
        ApiError::not_found("这封邮件没有可下载的原始报文（MAPI 与 EWS 的正文是结构化取回的）")
    })?;
    let name = format!("{}.eml", crate::util::slug(&message.subject));
    let data = base64::engine::general_purpose::STANDARD.encode(&raw);
    Ok(json!({ "filename": name, "mime": "message/rfc822", "size": raw.len(), "data": data }))
}

/// Pop the save dialog and write the raw `.eml` to the chosen path.
#[tauri::command]
pub async fn save_raw(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    message_id: String,
) -> ApiResult<Value> {
    let message = find_message(&state, &message_id)?;
    let raw = crate::blob::load(&state.data_dir, &message_id).ok_or_else(|| {
        ApiError::not_found("这封邮件没有可下载的原始报文（MAPI 与 EWS 的正文是结构化取回的）")
    })?;
    let name = format!("{}.eml", crate::util::slug(&message.subject));
    let written = tokio::task::spawn_blocking(move || {
        use tauri_plugin_dialog::DialogExt;
        let Some(path) = app
            .dialog()
            .file()
            .set_file_name(&name)
            .blocking_save_file()
        else {
            return Ok::<_, ApiError>(None);
        };
        let path = path
            .into_path()
            .map_err(|e| ApiError::internal(format!("无法解析保存路径: {e}")))?;
        std::fs::write(&path, &raw)
            .map_err(|e| ApiError::internal(format!("写入文件失败: {e}")))?;
        Ok::<_, ApiError>(Some(path.display().to_string()))
    })
    .await
    .map_err(|e| ApiError::upstream(e.to_string()))??;

    Ok(json!({ "ok": true, "saved": written }))
}

/* ------------------------------------------------------------------ drafts */

#[tauri::command]
pub async fn list_drafts(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    let mut drafts = state.store.drafts.all();
    drafts.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    Ok(json!(drafts))
}

#[tauri::command]
pub async fn save_draft(
    state: tauri::State<'_, Arc<AppState>>,
    mut body: crate::model::Draft,
) -> ApiResult<Value> {
    validate_local_draft_attachments(&body)?;
    if body.id.is_empty() {
        body.id = new_id("draft_");
    }
    body.updated_at = now_iso();
    state
        .store
        .drafts
        .put(body.clone())
        .map_err(ApiError::from)?;
    Ok(json!(body))
}

/// Validate draft attachment payloads before they reach the append-only store.
/// A renderer is not a trust boundary: callers can invoke this command with a
/// hand-built payload and otherwise grow the JSONL file without limit.
fn validate_local_draft_attachments(draft: &crate::model::Draft) -> ApiResult<()> {
    validate_local_draft_attachments_with_limit(draft, MAX_ATTACHMENT_TOTAL)
}

fn validate_local_draft_attachments_with_limit(
    draft: &crate::model::Draft,
    max_total: usize,
) -> ApiResult<()> {
    let mut encoded_total = 0usize;
    let mut decoded_total = 0usize;
    for attachment in &draft.attachments {
        encoded_total = encoded_total.saturating_add(attachment.data.len());
        // Base64 expands by at most 4/3, so this bound rejects obviously
        // oversized input before allocating decoded buffers while leaving
        // headroom for data-URL prefixes and whitespace accepted by unb64.
        if encoded_total > max_total.saturating_mul(2) {
            return Err(ApiError::bad("草稿附件总大小超过 50 MB"));
        }
        let bytes = crate::util::unb64(&attachment.data)
            .map_err(|error| ApiError::bad(format!("附件「{}」{error}", attachment.filename)))?;
        decoded_total = decoded_total.saturating_add(bytes.len());
        if decoded_total > max_total {
            return Err(ApiError::bad("草稿附件总大小超过 50 MB"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod local_draft_attachment_tests {
    use super::*;
    use crate::model::DraftAttachment;

    fn draft(data: &[&str]) -> crate::model::Draft {
        crate::model::Draft {
            attachments: data
                .iter()
                .map(|data| DraftAttachment {
                    filename: "file.bin".into(),
                    mime: "application/octet-stream".into(),
                    data: (*data).into(),
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn local_draft_attachment_payloads_are_decoded_and_capped_in_total() {
        assert!(validate_local_draft_attachments_with_limit(&draft(&["AQID", "BA=="]), 4).is_ok());
        assert!(validate_local_draft_attachments_with_limit(&draft(&["AQID", "BAUG"]), 4).is_err());
        assert!(validate_local_draft_attachments_with_limit(&draft(&["not-base64!"]), 32).is_err());
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteDraftRequest {
    pub id: String,
}

#[tauri::command]
pub async fn delete_draft(
    state: tauri::State<'_, Arc<AppState>>,
    body: DeleteDraftRequest,
) -> ApiResult<Value> {
    let deleted = state
        .store
        .drafts
        .delete(&body.id)
        .map_err(ApiError::from)?;
    if deleted {
        // Draft content and attachment bytes can be sensitive; remove the old
        // JSONL versions now instead of leaving them behind a tombstone.
        state.store.drafts.compact_now();
    }
    Ok(json!({ "ok": true, "deleted": deleted }))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveRemoteDraftRequest {
    pub account_id: String,
    #[serde(default)]
    pub remote_id: String,
    #[serde(default)]
    pub change_key: String,
    #[serde(default)]
    pub mailbox: String,
    #[serde(default)]
    pub uid: u32,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub message_local_id: String,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default)]
    pub bcc: Vec<String>,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references: Vec<String>,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub html: Option<String>,
    #[serde(default)]
    pub attachments: Vec<UploadedAttachment>,
}

#[tauri::command]
pub async fn save_remote_draft(
    state: tauri::State<'_, Arc<AppState>>,
    body: SaveRemoteDraftRequest,
) -> ApiResult<Value> {
    let account = accounts::get(&state, &body.account_id)?;
    let transport = account.usable_transport();
    let cred = accounts::credential(&state, &account).await?;
    let parse = |items: &[String]| {
        items
            .iter()
            .map(|a| crate::util::parse_address(a))
            .filter(|a| !a.email.is_empty())
            .collect::<Vec<_>>()
    };
    let mut attachments = Vec::new();
    let mut total = 0usize;
    for item in &body.attachments {
        let data = crate::util::unb64(&item.data)
            .map_err(|e| ApiError::bad(format!("附件「{}」{e}", item.filename)))?;
        total = total.saturating_add(data.len());
        if total > MAX_ATTACHMENT_TOTAL {
            return Err(ApiError::bad("附件总大小超过 50 MB"));
        }
        attachments.push(mime::OutAttachment {
            filename: if item.filename.is_empty() {
                "attachment".into()
            } else {
                item.filename.clone()
            },
            mime: if item.mime.is_empty() {
                "application/octet-stream".into()
            } else {
                item.mime.clone()
            },
            data,
        });
    }
    let requested = body
        .from
        .as_deref()
        .map(crate::contacts::normalize_email)
        .unwrap_or_default();
    let from = account
        .aliases
        .iter()
        .find(|a| {
            let alias = crate::contacts::normalize_email(a);
            !alias.is_empty() && alias == requested
        })
        .cloned()
        .unwrap_or_else(|| account.email.clone());
    let mut message_id = body.message_id.trim().trim_matches(['<', '>']).to_string();
    if message_id.is_empty() {
        message_id = format!("{}@draft.mailmuse", new_id("draft"));
    }
    let outgoing = mime::Outgoing {
        from: crate::model::Address {
            name: if account.display_name.is_empty() {
                from.clone()
            } else {
                account.display_name.clone()
            },
            email: from,
        },
        to: parse(&body.to),
        cc: parse(&body.cc),
        bcc: parse(&body.bcc),
        subject: body.subject,
        text: body.body,
        html: body.html.filter(|h| !h.trim().is_empty()),
        in_reply_to: body.in_reply_to,
        references: body.references,
        attachments,
        message_id: Some(message_id.clone()),
    };
    match transport {
        "ews" => {
            let new_ref = ews::save_draft(&state.http_send(), &account, &cred, &outgoing)
                .await
                .map_err(ApiError::upstream)?;
            if !body.remote_id.is_empty() {
                if let Err(err) = ews::delete_draft(
                    &state.http_ews(),
                    &account,
                    &cred,
                    &body.remote_id,
                    &body.change_key,
                )
                .await
                {
                    crate::trace::log(&format!("draft | 新版已保存，旧 EWS 草稿清理失败: {err}"));
                }
            }
            Ok(
                json!({ "remoteId": new_ref.item_id, "changeKey": new_ref.change_key, "mailbox": "Drafts", "uid": 0, "messageId": message_id,
                    "localMessageId": format!("{}::Drafts::{}", account.id, crate::mail::sync::stable_uid(&new_ref.item_id)) }),
            )
        }
        "imap" => {
            let raw = mime::render_draft(&outgoing, &message_id);
            let account_for_task = account.clone();
            let cred_for_task = cred.clone();
            let mailbox = if body.mailbox.is_empty() {
                None
            } else {
                Some(body.mailbox.clone())
            };
            let uid = body.uid;
            let message_id_for_task = message_id.clone();
            let saved = tokio::task::spawn_blocking(move || {
                crate::mail::imap::save_draft(
                    &account_for_task,
                    &cred_for_task,
                    mailbox.as_deref(),
                    uid,
                    &message_id_for_task,
                    &raw,
                )
            })
            .await
            .map_err(|e| ApiError::upstream(e.to_string()))?
            .map_err(ApiError::upstream)?;
            Ok(
                json!({ "remoteId": "", "changeKey": "", "mailbox": saved.0, "uid": saved.1, "messageId": message_id,
                    "localMessageId": format!("{}::{}::{}", account.id, saved.0, saved.1) }),
            )
        }
        _ => Err(ApiError::bad(
            "此账号协议暂不支持云端草稿；内容仍保存在本地草稿箱",
        )),
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeleteRemoteDraftRequest {
    pub account_id: String,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub remote_id: String,
    #[serde(default)]
    pub change_key: String,
    #[serde(default)]
    pub mailbox: String,
    #[serde(default)]
    pub uid: u32,
}

#[tauri::command]
pub async fn delete_remote_draft(
    state: tauri::State<'_, Arc<AppState>>,
    body: DeleteRemoteDraftRequest,
) -> ApiResult<Value> {
    let account = accounts::get(&state, &body.account_id)?;
    let cred = accounts::credential(&state, &account).await?;
    match account.usable_transport() {
        "ews" if !body.remote_id.is_empty() => ews::delete_draft(
            &state.http_ews(),
            &account,
            &cred,
            &body.remote_id,
            &body.change_key,
        )
        .await
        .map_err(ApiError::upstream)?,
        "imap" => {
            let acc = account.clone();
            let credential = cred.clone();
            tokio::task::spawn_blocking(move || {
                crate::mail::imap::delete_draft(
                    &acc,
                    &credential,
                    &body.mailbox,
                    body.uid,
                    &body.message_id,
                )
            })
            .await
            .map_err(|e| ApiError::upstream(e.to_string()))?
            .map_err(ApiError::upstream)?;
        }
        _ => return Err(ApiError::bad("此账号协议暂不支持删除云端草稿")),
    }
    Ok(json!({ "ok": true }))
}

/* ---------------------------------------------------------------- settings */

#[tauri::command]
pub async fn get_settings(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    Ok(state
        .settings
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .public_view())
}

/// Read paths from a recent native OS drag-drop event. The event handler grants
/// a short-lived, one-use capability; arbitrary invoke payloads cannot read
/// local files. The aggregate cap matches the compose UI.
#[tauri::command]
pub async fn read_dropped_files(
    state: tauri::State<'_, Arc<AppState>>,
    paths: Vec<String>,
) -> ApiResult<Value> {
    use base64::Engine;
    const MAX_BYTES: u64 = 50 * 1024 * 1024;
    let mut total = 0_u64;
    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        let path = std::path::PathBuf::from(path);
        if !state.consume_dropped_file(&path) {
            return Err(ApiError::bad("只能读取刚刚通过系统拖入的文件，请重新拖放"));
        }
        let metadata = std::fs::metadata(&path).map_err(ApiError::from)?;
        if !metadata.is_file() {
            continue;
        }
        total = total.saturating_add(metadata.len());
        if total > MAX_BYTES {
            return Err(ApiError::bad("拖入文件超过 50 MB 附件限制"));
        }
        let bytes = std::fs::read(&path).map_err(ApiError::from)?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("attachment");
        files.push(serde_json::json!({
            "name": name,
            "data": base64::engine::general_purpose::STANDARD.encode(bytes),
        }));
    }
    Ok(serde_json::json!({ "files": files }))
}

#[tauri::command]
pub async fn put_settings(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    body: crate::settings::Settings,
) -> ApiResult<Value> {
    let mut guard = state.settings.write().unwrap_or_else(|e| e.into_inner());
    let old_startup = guard.get().start_with_system;
    let startup_changed = old_startup != body.start_with_system;
    if startup_changed {
        crate::startup::set_enabled(&app, body.start_with_system).map_err(ApiError::from)?;
    }
    if let Err(error) = guard.save(body) {
        if startup_changed {
            let _ = crate::startup::set_enabled(&app, old_startup);
        }
        return Err(ApiError::from(error));
    }
    // The OAuth client id/secret just entered must be usable without a restart,
    // including by the token-refresh path that never sees `AppState`.
    crate::auth::apply_settings(&guard.get().oauth);
    let view = guard.public_view();
    drop(guard);
    // Same for the proxy: a corrected address takes effect on the next
    // request, no restart required.
    state.reload_http();
    // 实时收信 can be switched off; that has to close the EWS sockets now, not
    // on the next launch.
    crate::mail::ews_push::apply_settings(state.inner());
    Ok(view)
}

/* ---------------------------------------------------------------------- ai */

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AiThreadRequest {
    #[serde(default)]
    pub account_id: Option<String>,
    pub thread_id: String,
    #[serde(default)]
    pub refresh: bool,
}

fn load_thread(state: &AppState, account_id: Option<&str>, thread_id: &str) -> ApiResult<Thread> {
    collect_threads(state, account_id)
        .into_iter()
        .find(|t| t.id == thread_id)
        .ok_or_else(|| ApiError::not_found("找不到该会话"))
}

fn ai_mail_consent_scope(state: &AppState) -> ApiResult<(String, String, String, String)> {
    let (provider, config, consent_provider, consent_endpoint) = {
        let settings = state.settings.read().unwrap_or_else(|e| e.into_inner());
        let ai = &settings.get().ai;
        let config = ai
            .providers
            .get(&ai.active_provider)
            .cloned()
            .unwrap_or_default();
        (
            ai.active_provider.clone(),
            config,
            ai.mail_content_consent_provider.clone(),
            ai.mail_content_consent_endpoint.clone(),
        )
    };
    let endpoint = ai_providers::endpoint_for(&config, &provider)?;
    Ok((provider, endpoint, consent_provider, consent_endpoint))
}

fn require_ai_mail_content_consent(state: &AppState) -> ApiResult<()> {
    let (provider, endpoint, consent_provider, consent_endpoint) = ai_mail_consent_scope(state)?;
    if consent_provider == provider && consent_endpoint == endpoint {
        Ok(())
    } else {
        Err(ApiError::new(
            403,
            "处理邮件前需要在「设置 → AI 模型」明确允许将邮件内容发送给当前服务商。",
        ))
    }
}

fn has_ai_mail_content_consent(state: &AppState) -> bool {
    require_ai_mail_content_consent(state).is_ok()
}

#[tauri::command]
pub async fn ai_summary(
    state: tauri::State<'_, Arc<AppState>>,
    body: AiThreadRequest,
) -> ApiResult<Value> {
    require_ai_mail_content_consent(&state)?;
    let thread = load_thread(&state, body.account_id.as_deref(), &body.thread_id)?;
    let summary = assist::summarize(state.inner(), &thread, body.refresh).await?;
    Ok(summary)
}

#[tauri::command]
pub async fn ai_tasks(
    state: tauri::State<'_, Arc<AppState>>,
    body: AiThreadRequest,
) -> ApiResult<Value> {
    require_ai_mail_content_consent(&state)?;
    let thread = load_thread(&state, body.account_id.as_deref(), &body.thread_id)?;
    let tasks = assist::extract_tasks(state.inner(), &thread, body.refresh).await?;
    Ok(serde_json::to_value(tasks).unwrap_or(Value::Null))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftRequest {
    #[serde(default)]
    pub account_id: Option<String>,
    pub thread_id: String,
    #[serde(default)]
    pub intent: String,
    #[serde(default = "default_tone")]
    pub tone: String,
    #[serde(default)]
    pub language: String,
}

fn default_tone() -> String {
    "professional".into()
}

#[tauri::command]
pub async fn ai_draft(
    state: tauri::State<'_, Arc<AppState>>,
    body: DraftRequest,
) -> ApiResult<Value> {
    require_ai_mail_content_consent(&state)?;
    let thread = load_thread(&state, body.account_id.as_deref(), &body.thread_id)?;
    let user_name = body
        .account_id
        .as_deref()
        .and_then(|id| state.store.accounts.get(id))
        .map(|a| a.display_name)
        .unwrap_or_else(|| "me".into());
    let language = if body.language.is_empty() {
        "same as the last message".to_string()
    } else {
        body.language
    };
    let draft = assist::draft(
        state.inner(),
        &thread,
        &body.intent,
        &body.tone,
        &language,
        &user_name,
    )
    .await?;
    Ok(draft)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    #[serde(default)]
    pub account_id: Option<String>,
    pub query: String,
    #[serde(default)]
    pub limit: Option<usize>,
}

#[tauri::command]
pub async fn ai_search(
    state: tauri::State<'_, Arc<AppState>>,
    body: SearchRequest,
) -> ApiResult<Value> {
    require_ai_mail_content_consent(&state)?;
    let query = body.query.trim().to_string();
    if query.is_empty() {
        return Err(ApiError::bad("请输入检索内容"));
    }
    let limit = body.limit.unwrap_or(60).clamp(5, 120);

    let all_threads = collect_threads(&state, body.account_id.as_deref());
    let candidates: Vec<Message> = all_threads
        .iter()
        .take(limit)
        .filter_map(|t| t.messages.last().cloned())
        .collect();

    let parsed = SearchQuery::parse(&query);
    let mut local_hits: Vec<Thread> = all_threads
        .iter()
        .filter(|t| t.messages.iter().any(|m| parsed.matches(m)))
        .cloned()
        .collect();

    let result = assist::semantic_search(state.inner(), &query, &candidates).await?;
    let ids: Vec<String> = result
        .get("ids")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    for thread in all_threads.iter() {
        if thread.messages.iter().any(|m| ids.contains(&m.id))
            && !local_hits.iter().any(|t| t.id == thread.id)
        {
            local_hits.push(thread.clone());
        }
    }
    local_hits.sort_by(|a, b| b.last_date.cmp(&a.last_date));

    Ok(json!({
        "threads": local_hits.iter().map(|t| t.summary()).collect::<Vec<_>>(),
        "answer": result.get("answer").cloned().unwrap_or(Value::Null),
        "explanation": result.get("explanation").cloned().unwrap_or(Value::Null),
        "localMatches": local_hits.len(),
    }))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ComposeAssistRequest {
    #[serde(default)]
    pub instruction: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub body: String,
}

#[tauri::command]
pub async fn ai_compose(
    state: tauri::State<'_, Arc<AppState>>,
    body: ComposeAssistRequest,
) -> ApiResult<Value> {
    require_ai_mail_content_consent(&state)?;
    let out =
        assist::compose_assist(state.inner(), &body.instruction, &body.subject, &body.body).await?;
    Ok(out)
}

#[tauri::command]
pub async fn ai_test(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    let out = assist::ping(state.inner()).await?;
    Ok(out)
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsQuery {
    #[serde(default)]
    pub provider: Option<String>,
}

#[tauri::command]
pub async fn ai_models(
    state: tauri::State<'_, Arc<AppState>>,
    query: ModelsQuery,
) -> ApiResult<Value> {
    let (provider, cfg) = {
        let guard = state.settings.read().unwrap_or_else(|e| e.into_inner());
        match query.provider.clone() {
            Some(name) => (
                name.clone(),
                guard
                    .get()
                    .ai
                    .providers
                    .get(&name)
                    .cloned()
                    .unwrap_or_default(),
            ),
            None => guard.active_model(),
        }
    };
    let models = ai_providers::list_models(&state.http_sensitive(), &cfg, &provider).await?;
    Ok(json!({ "provider": provider, "models": models }))
}

/* ------------------------------------------------------------- translation */

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateRequest {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub texts: Option<Vec<String>>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
}

#[tauri::command]
pub async fn translate_text(
    state: tauri::State<'_, Arc<AppState>>,
    body: TranslateRequest,
) -> ApiResult<Value> {
    if let Some(texts) = body.texts.as_deref() {
        if texts.is_empty() || texts.iter().all(|text| text.trim().is_empty()) {
            return Err(ApiError::bad("没有可翻译的内容"));
        }
        return translate::translate_many(
            state.inner(),
            texts,
            body.target.as_deref(),
            body.provider.as_deref(),
        )
        .await;
    }

    let text = body.text.as_deref().unwrap_or_default();
    if text.trim().is_empty() {
        return Err(ApiError::bad("没有可翻译的内容"));
    }
    translate::translate(
        state.inner(),
        text,
        body.target.as_deref(),
        body.provider.as_deref(),
    )
    .await
}

/* ------------------------------------------------------------------- stats */

#[tauri::command]
pub async fn stats(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    use std::collections::BTreeMap;
    let mut per_account: Vec<Value> = Vec::new();
    let mut by_folder: BTreeMap<String, usize> = BTreeMap::new();
    for account in state.store.accounts.all() {
        let messages = state.store.messages_for_account(&account.id);
        for m in &messages {
            *by_folder.entry(m.folder_role.clone()).or_insert(0) += 1;
        }
        per_account.push(json!({
            "accountId": account.id,
            "email": account.email,
            "messages": messages.len(),
            "lastSyncAt": account.last_sync_at,
            "status": account.status,
        }));
    }
    Ok(json!({
        "accounts": per_account,
        "byFolder": by_folder,
        "totalMessages": state.store.messages.count(),
    }))
}

#[cfg(test)]
mod callback_tests {
    use super::*;

    #[test]
    fn oauth_state_modes_keep_compatibility_bounded_to_success_codes() {
        assert!(oauth_state_matches(
            Some("current"),
            "current",
            true,
            false,
            true,
        ));
        assert!(oauth_state_matches(
            Some("rewritten"),
            "current",
            true,
            false,
            false,
        ));
        assert!(oauth_state_matches(None, "current", true, false, false));

        assert!(!oauth_state_matches(
            Some("rewritten"),
            "current",
            true,
            false,
            true,
        ));
        assert!(!oauth_state_matches(None, "current", true, false, true));
        assert!(!oauth_state_matches(
            Some("rewritten"),
            "current",
            false,
            true,
            false,
        ));
        assert!(!oauth_state_matches(None, "current", false, false, false));
    }

    #[test]
    fn each_sign_in_keeps_its_captured_state_validation_mode() {
        use crate::state::PendingOauth;

        let strict = PendingOauth::new(
            "google",
            "state",
            "verifier",
            "http://localhost:1/callback",
            true,
        );
        let standard = PendingOauth::new(
            "google",
            "state",
            "verifier",
            "http://localhost:2/callback",
            false,
        );

        // Both the listener and paste command receive this same captured value.
        // A missing state can pass only the sign-in that started in standard mode.
        for flow in [&strict, &standard] {
            assert_eq!(
                oauth_state_matches(None, &flow.state, true, false, flow.strict_state_validation,),
                !flow.strict_state_validation,
            );
        }
    }

    /// A pasted URL is what the browser shows, which is not always the same
    /// string the provider sent: the scheme may be retyped away, and Microsoft's
    /// root redirect has no slash before its query. All of these have to reduce
    /// to the target the listener would have received.
    #[test]
    fn a_pasted_url_reduces_to_the_request_target() {
        assert_eq!(
            manual_request_target("http://localhost:52341/callback?state=AbC&code=4%2F0Ab"),
            "/callback?state=AbC&code=4%2F0Ab"
        );
        // Microsoft: the registration is the bare origin, so the slash before
        // the query is optional — both forms are the same resource.
        assert_eq!(
            manual_request_target("http://localhost:52341/?code=M.C516&state=AbC"),
            "/?code=M.C516&state=AbC"
        );
        assert_eq!(
            manual_request_target("http://localhost:52341?code=M.C516&state=AbC"),
            "/?code=M.C516&state=AbC"
        );
        // Scheme dropped, and the IPv6 spelling of loopback.
        assert_eq!(
            manual_request_target("localhost:52341/callback?code=x"),
            "/callback?code=x"
        );
        assert_eq!(
            manual_request_target("http://[::1]:52341/callback?code=x"),
            "/callback?code=x"
        );
        // Already origin-form (someone pasted the path from DevTools).
        assert_eq!(
            manual_request_target("/callback?code=x"),
            "/callback?code=x"
        );
        assert_eq!(manual_request_target("callback?code=x"), "/callback?code=x");
        // Copied with the browser's own quoting, plus a fragment that a server
        // would never see.
        assert_eq!(
            manual_request_target("\"http://localhost:52341/callback?code=x#frag\""),
            "/callback?code=x"
        );
        assert_eq!(manual_request_target("http://localhost:52341"), "/");
        assert_eq!(manual_request_target("   "), "/");
    }

    /// The header terminator is easy to get wrong when the request line has
    /// already eaten its own CRLF: header-less requests look like a bare `\r\n`.
    #[test]
    fn the_header_terminator_is_recognised_in_every_shape() {
        assert!(headers_are_complete(b"\r\n"), "no headers at all");
        assert!(headers_are_complete(b"\n"));
        assert!(!headers_are_complete(b"Host: localhost\r\n"));
        assert!(headers_are_complete(b"Host: localhost\r\n\r\n"));
        assert!(!headers_are_complete(
            b"Host: localhost\r\nAccept: text/html\r\n"
        ));
        assert!(headers_are_complete(
            b"Host: localhost\r\nAccept: text/html\r\n\r\n"
        ));
        assert!(headers_are_complete(b"Host: localhost\n\n"));
    }

    /// The paste box and the listener can reach the exchange at the same time;
    /// only one of them may spend the code.
    #[test]
    fn only_one_path_may_exchange_a_code() {
        use crate::state::{PendingOauth, SignInPath};
        let pending = PendingOauth::new(
            "google",
            "state",
            "verifier",
            "http://localhost:1/callback",
            false,
        );

        assert_eq!(pending.owner(), None);
        assert!(pending.claim(SignInPath::Manual));
        // The browser arriving a millisecond later must not try again.
        assert!(!pending.claim(SignInPath::Loopback));
        assert_eq!(pending.owner(), Some(SignInPath::Manual));

        // And the other way round.
        let other = PendingOauth::new(
            "google",
            "state",
            "verifier",
            "http://localhost:1/callback",
            false,
        );
        assert!(other.claim(SignInPath::Loopback));
        assert!(!other.claim(SignInPath::Manual));
        assert_eq!(other.owner(), Some(SignInPath::Loopback));
    }

    /// A sign-in that has outlived the listener's budget can no longer buy a
    /// token, so the paste box refuses it with an explanation instead of
    /// failing inside the provider's response.
    #[test]
    fn an_old_sign_in_is_reported_as_expired() {
        use crate::state::PendingOauth;
        let pending = PendingOauth::new(
            "google",
            "state",
            "verifier",
            "http://localhost:1/callback",
            false,
        );
        assert!(!pending.expired(CALLBACK_TIMEOUT));
        assert!(pending.expired(Duration::ZERO));
    }

    /// Route and payload are separate questions. What must never happen is a
    /// request on the *registered* path being classed as noise and answered
    /// `204` — Chrome keeps the consent page on a 204, which is exactly the
    /// "login never redirects" report.
    #[test]
    fn noise_off_the_route_is_never_the_callback() {
        for target in ["/favicon.ico", "/favicon.ico?v=2", "/robots.txt", "/other"] {
            let parsed = parse_request_target(target);
            assert!(
                !parsed.route_matches("/callback"),
                "{target} must not end a Google handshake"
            );
            assert!(
                !parsed.route_matches("/"),
                "{target} must not end a Microsoft handshake"
            );
        }

        // On-route without a payload is still on-route: it gets a page and the
        // loop keeps waiting, but it is not mistaken for the redirect either.
        for target in ["/callback", "/callback?state=abc", "/", "/?state=abc"] {
            let parsed = parse_request_target(target);
            assert!(
                !parsed.carries_result(),
                "{target} carries nothing to exchange"
            );
            assert!(parsed.route_matches(if target.starts_with("/callback") {
                "/callback"
            } else {
                "/"
            }));
        }
    }

    /// Each provider only owns its own path: a code on the wrong route is the
    /// other provider's redirect (or a stray probe), not this sign-in.
    #[test]
    fn only_the_registered_path_carries_the_handshake() {
        let query = "code=4%2F0Ab&state=AbC123";

        let google = parse_request_target(&format!("/callback?{query}"));
        assert!(google.route_matches("/callback"));
        assert!(!google.route_matches("/"));

        let microsoft = parse_request_target(&format!("/?{query}"));
        assert!(microsoft.route_matches("/"));
        assert!(!microsoft.route_matches("/callback"));

        // Microsoft's registration has no trailing slash, but a browser may
        // normalise one in; that must still be the callback.
        assert!(parse_request_target(&format!("/?{query}")).route_matches("/"));
        assert!(parse_request_target(&format!("/callback/?{query}")).route_matches("/callback"));
        assert!(parse_request_target(&format!("/CALLBACK?{query}")).route_matches("/callback"));
    }

    /// The real Google redirect, parameter order and all: `state` first, `iss`
    /// and `scope` in between, and a `code` containing `/`. The parser must not
    /// care about order, and `path` must be split at exactly the first `?`.
    #[test]
    fn a_real_redirect_is_decoded_and_kept() {
        let target = "/callback?state=AbC123&iss=https%3A%2F%2Faccounts.google.com\
                      &code=4%2F0Ab_c-1%2Fxyz&scope=email%20profile&authuser=0&prompt=consent";
        let parsed = parse_request_target(target);
        assert!(parsed.route_matches("/callback"));
        assert!(parsed.carries_result());
        assert_eq!(
            parsed.code.as_deref(),
            Some("4/0Ab_c-1/xyz"),
            "the code's own slash must survive"
        );
        assert_eq!(parsed.state.as_deref(), Some("AbC123"));

        // An absolute request line (proxy-style) parses too.
        let absolute = parse_request_target("http://localhost:9/callback?code=x&state=y");
        assert!(absolute.route_matches("/callback"));
        assert_eq!(absolute.code.as_deref(), Some("x"));

        // `+` is a space in a query, but not in a path.
        let spaced = parse_request_target("/callback?code=a%2Bb&state=c+d");
        assert_eq!(spaced.code.as_deref(), Some("a+b"));
        assert_eq!(spaced.state.as_deref(), Some("c d"));
    }

    /// A Microsoft redirect: `code` first, 700+ characters, `state` after it.
    /// Nothing may be dropped or re-ordered along the way.
    #[test]
    fn a_long_microsoft_redirect_keeps_every_byte() {
        let code = format!("M.C516_BAY.{}", "a1B2c3D4".repeat(110)); // 892 chars
        let target = format!("/?code={code}&state=StAtE123&session_state=abc");
        let parsed = parse_request_target(&target);
        assert!(parsed.route_matches("/"));
        assert_eq!(
            parsed.code.as_deref(),
            Some(code.as_str()),
            "a 700+ byte code must arrive whole"
        );
        assert_eq!(parsed.state.as_deref(), Some("StAtE123"));
        assert!(
            target.len() > 800,
            "the regression is about URLs over 800 bytes"
        );
    }

    #[test]
    fn a_refusal_is_the_callback_and_carries_its_reason() {
        let parsed = parse_request_target(
            "/callback?error=access_denied&error_description=User%20denied&state=abc",
        );
        assert!(parsed.route_matches("/callback"));
        assert_eq!(parsed.error.as_deref(), Some("access_denied"));
        assert_eq!(parsed.error_description.as_deref(), Some("User denied"));
        assert_eq!(parsed.state.as_deref(), Some("abc"));
        assert!(parsed.code.is_none());
    }

    /// The redirect the authorize request advertises must be the one the
    /// listener serves — same host, same path, only the port varies.
    #[test]
    fn the_advertised_redirect_matches_the_listener_route() {
        let google_redirect = redirect_url("google", 51234);
        assert_eq!(google_redirect, "http://localhost:51234/callback");
        let request = crate::auth::build_auth_request("google", &google_redirect, None).unwrap();
        assert!(
            request
                .url
                .contains("redirect_uri=http%3A%2F%2Flocalhost%3A51234%2Fcallback"),
            "unexpected redirect in {}",
            request.url
        );
        assert!(
            !request.url.contains("127.0.0.1"),
            "127.0.0.1 is not a registered loopback host"
        );
        assert!(
            parse_request_target("/callback?code=x&state=y").route_matches(redirect_path("google"))
        );

        // Microsoft's registration is the bare origin: appending `/callback`
        // is what Entra answers with `invalid_request`.
        let microsoft_redirect = redirect_url("microsoft", 51234);
        assert_eq!(microsoft_redirect, "http://localhost:51234");
        let request =
            crate::auth::build_auth_request("microsoft", &microsoft_redirect, None).unwrap();
        assert!(
            request
                .url
                .contains("redirect_uri=http%3A%2F%2Flocalhost%3A51234&"),
            "unexpected redirect in {}",
            request.url
        );
        assert!(
            !request.url.contains("callback"),
            "Microsoft must not be sent a /callback path"
        );
        assert!(parse_request_target("/?code=x&state=y").route_matches(redirect_path("microsoft")));
    }

    /// Both loopback families have to be listening on the same port, because
    /// the browser — not us — decides whether `localhost` means `127.0.0.1` or
    /// `::1`. This is the `ERR_CONNECTION_REFUSED` regression.
    #[tokio::test]
    async fn the_callback_listens_on_ipv4_and_ipv6() {
        let (loopback, port) = Loopback::bind().await.expect("bind");
        assert_eq!(
            loopback.v4.as_ref().map(|l| l.local_addr().unwrap().port()),
            Some(port)
        );
        if let Some(v6) = &loopback.v6 {
            assert_eq!(
                v6.local_addr().unwrap().port(),
                port,
                "both families must share the port"
            );
            assert!(v6.local_addr().unwrap().is_ipv6());
        }

        let mut families = vec![std::net::SocketAddr::from(([127, 0, 0, 1], port))];
        if loopback.v6.is_some() {
            families.push(std::net::SocketAddr::from((
                std::net::Ipv6Addr::LOCALHOST,
                port,
            )));
        }
        let expected = families.len();
        let client = tokio::spawn(async move {
            for addr in families {
                let stream = tokio::net::TcpStream::connect(addr).await.expect("connect");
                drop(stream);
            }
        });

        for _ in 0..expected {
            let accepted = tokio::time::timeout(Duration::from_secs(5), loopback.accept())
                .await
                .expect("every bound family must answer");
            let (stream, addr) = accepted.expect("accept");
            assert!(
                addr.ip().is_loopback(),
                "only loopback addresses may connect: {addr}"
            );
            drop(stream);
        }
        client.await.expect("client");
    }

    /// Error text lands in the browser page, so it must never be markup.
    #[test]
    fn the_result_page_escapes_provider_text() {
        let html = page(400, "连接失败", "<script>alert(1)</script> & \"quoted\"");
        assert!(!html.contains("<script>alert(1)</script>"));
        assert!(html.contains("&lt;script&gt;"));
        assert!(html.contains("&amp;"));
        assert!(html.contains("&quot;"));
    }

    /// End-to-end over a real socket: a `/favicon.ico` request must be answered
    /// and then ignored, and only the redirect carrying the right `state` may
    /// end the handshake. This is the exact sequence that used to break.
    #[tokio::test]
    async fn a_favicon_request_does_not_consume_the_callback() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let mut outcomes = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.expect("accept");
                let expected = ExpectedCallback {
                    path: "/callback",
                    code_prefix: "4/",
                    state: "StateAbC123",
                    strict_state: true,
                };
                outcomes.push(
                    handle_callback_connection(stream, &expected, None, |code| async move {
                        Ok(format!("signed-in:{code}"))
                    })
                    .await,
                );
            }
            outcomes
        });

        let responses = [
            "GET /favicon.ico HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "GET /callback?code=4%2F0Ab&state=StateAbC123 HTTP/1.1\r\nHost: localhost\r\n\r\n",
        ];
        let mut seen = Vec::new();
        for request in responses {
            let mut sock = tokio::net::TcpStream::connect(addr).await.expect("connect");
            sock.write_all(request.as_bytes()).await.expect("write");
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.expect("read");
            seen.push(String::from_utf8_lossy(&buf[..n]).to_string());
        }

        assert!(
            seen[0].starts_with("HTTP/1.1 204"),
            "favicon must not be a page: {}",
            &seen[0][..40]
        );
        assert!(seen[1].starts_with("HTTP/1.1 200"));
        assert!(
            seen[1].contains("授权成功"),
            "the browser must be given a document to navigate to"
        );
        assert!(seen[1].contains("Connection: close"));
        assert!(seen.iter().all(|response| {
            !response.contains("Access-Control-Allow-Origin")
                && !response.contains("Access-Control-Allow-Private-Network")
        }));

        let outcomes = server.await.expect("server");
        assert!(
            matches!(outcomes[0], Outcome::KeepWaiting),
            "favicon kept the handshake open"
        );
        match &outcomes[1] {
            // The stub above echoes `signed-in:{code}`, so the prefix proves the
            // exchange received the decoded code rather than the raw `4%2F0Ab`.
            Outcome::Done(Ok(email)) => {
                assert_eq!(email, "signed-in:4/0Ab", "the code must survive decoding")
            }
            other => panic!("expected a completed sign-in, got {other:?}"),
        }
    }

    /// Send one request in several writes, pausing in between, and return the
    /// raw response.
    ///
    /// This is the shape a long redirect actually takes on the wire: the request
    /// line straddles more than one TCP segment, so a listener that reads once
    /// into a fixed buffer sees a truncated line — and, for Google, a
    /// `/callback` request with no `code`, which used to be answered `204`.
    async fn send_in_pieces(addr: std::net::SocketAddr, request: &str, pieces: usize) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut sock = tokio::net::TcpStream::connect(addr).await.expect("connect");
        let bytes = request.as_bytes();
        let chunk = bytes.len().div_ceil(pieces.max(1));
        let mut start = 0;
        while start < bytes.len() {
            let end = (start + chunk).min(bytes.len());
            sock.write_all(&bytes[start..end]).await.expect("write");
            sock.flush().await.expect("flush");
            start = end;
            // Give the listener a chance to observe a partial line.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let mut buf = Vec::new();
        sock.read_to_end(&mut buf).await.expect("read");
        String::from_utf8_lossy(&buf).to_string()
    }

    /// Google's redirect: `state` comes *first*, `code` in the middle, the whole
    /// URL well past 800 bytes, arriving across several reads. Nothing may be
    /// truncated, and the response must be a document — never a 204, which
    /// leaves Chrome sitting on the consent page.
    #[tokio::test]
    async fn a_long_google_callback_split_across_reads_is_read_whole() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let expected = ExpectedCallback {
                path: "/callback",
                code_prefix: "4/",
                state: "St4tE4f2",
                strict_state: true,
            };
            handle_callback_connection(stream, &expected, None, |code| async move { Ok(code) })
                .await
        });

        let code = format!("4/0AVG7{}", "zQ9".repeat(300));
        let request = format!(
            "GET /callback?state=St4tE4f2&iss=https%3A%2F%2Faccounts.google.com\
             &code={code}&scope=openid%20email%20profile%20https%3A%2F%2Fmail.google.com%2F\
             &authuser=0&prompt=consent HTTP/1.1\r\n\
             Host: localhost\r\nUser-Agent: Mozilla/5.0\r\nAccept: text/html\r\n\r\n"
        );
        assert!(
            request.len() > 800,
            "this test is about URLs over 800 bytes: {}",
            request.len()
        );

        let response = send_in_pieces(addr, &request, 6).await;
        assert!(
            response.starts_with("HTTP/1.1 200"),
            "a request on the registered path must never get a 204: {:?}",
            &response[..response.len().min(40)]
        );
        assert!(response.contains("授权成功"));

        match server.await.expect("server") {
            Outcome::Done(Ok(got)) => assert_eq!(got, code, "every byte of the code must survive"),
            other => panic!("expected a completed sign-in, got {other:?}"),
        }
    }

    /// The request a system proxy delivers when it rebuilds an absolute-form
    /// request line by cutting at the *last* `/` of the URL: the callback
    /// arrives headless — no `/callback`, no `?`, no `state`, no `code=` key —
    /// with Google's code body sitting in the path. This is the exact shape
    /// observed in the wild (a proxy's "absolute → origin" rewrite slices at
    /// the slash *inside* Google's `4/…` code, so Microsoft never trips it).
    #[tokio::test]
    async fn a_proxy_mangled_callback_requires_manual_completion_without_state() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let expected = ExpectedCallback {
                path: "/callback",
                code_prefix: "4/",
                state: "St4tE4f2",
                strict_state: true,
            };
            handle_callback_connection(stream, &expected, None, |code| async move { Ok(code) })
                .await
        });

        let body = format!("0AUn6Hd8{}", "Jnl93tGu".repeat(9));
        let request = format!(
            "GET /{body}&scope=email%20profile%20https%3A%2F%2Fwww.googleapis.com%2F\
             auth%2Fuserinfo.profile&authuser=0&prompt=consent HTTP/1.1\r\n\
             Host: localhost\r\nUser-Agent: Mozilla/5.0\r\nAccept: text/html\r\n\r\n"
        );

        let response = send_in_pieces(addr, &request, 3).await;
        assert!(response.starts_with("HTTP/1.1 400"));
        assert!(response.contains("无法安全验证 state"));
        assert!(response.contains("paste the full localhost URL"));
        assert!(matches!(
            server.await.expect("server"),
            Outcome::KeepWaiting
        ));
    }

    /// Recovery must stay narrow: intact queries, plain probes and short or
    /// exotic "bodies" are not callbacks and must be left to the strict parse.
    #[test]
    fn mangled_callback_recovery_rejects_everything_that_is_not_one() {
        let prefix = "4/";
        // An intact query is the normal parse's job.
        assert!(recover_mangled_callback("/callback?code=4/0AUn6&state=s", prefix).is_none());
        // No parameter tail at all.
        assert!(recover_mangled_callback("/favicon.ico", prefix).is_none());
        // A body far too short to be a code.
        assert!(recover_mangled_callback("/short&scope=email", prefix).is_none());
        // Path syntax inside the "body".
        assert!(recover_mangled_callback("/no/slashes/allowed&scope=email", prefix).is_none());
        // A tail without any `=` is not form data.
        assert!(recover_mangled_callback("/0AUn6abcdefghij123456&nope", prefix).is_none());

        // The real shape: recovers the body with the prefix re-attached.
        let target = "/0AUn6abcdefghij123456&authuser=0&prompt=consent";
        let got = recover_mangled_callback(target, prefix).expect("the observed shape recovers");
        assert_eq!(got.code.as_deref(), Some("4/0AUn6abcdefghij123456"));
        assert!(got.recovered);
        assert!(
            got.state.is_none(),
            "the mangler cut the state off with the head"
        );

        // A milder mangle that kept `code=` keeps the parsed value.
        let kept = "/straypath&code=4/RealCode12345678&state=kept";
        let got = recover_mangled_callback(kept, prefix).expect("a kept code recovers");
        assert_eq!(got.code.as_deref(), Some("4/RealCode12345678"));
        assert_eq!(got.state.as_deref(), Some("kept"));
        // An explicit state survives the recovery and must still be checked.
        assert!(got.recovered);

        // The proxy may deliver the mangled URL in absolute form, authority
        // intact — v0.2.17 rejected exactly this shape because the body slice
        // started at `http:` instead of after the host.
        let absolute = "http://localhost:51404/0AUn6abcdefghij123456&authuser=0&prompt=consent";
        let got =
            recover_mangled_callback(absolute, prefix).expect("the absolute-form mangle recovers");
        assert_eq!(got.code.as_deref(), Some("4/0AUn6abcdefghij123456"));
        assert!(got.recovered && got.state.is_none());

        // Intact absolute-form callbacks stay with the strict parse.
        assert!(recover_mangled_callback(
            "http://localhost:57279/callback?state=s&code=4/0AUn6",
            prefix
        )
        .is_none());
    }
    #[tokio::test]
    async fn a_long_microsoft_callback_is_read_whole_on_the_bare_origin() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let expected = ExpectedCallback {
                path: "/",
                code_prefix: "",
                state: "MsState42",
                strict_state: true,
            };
            handle_callback_connection(stream, &expected, None, |code| async move { Ok(code) })
                .await
        });

        let code = format!("M.C516_BAY.{}", "9f8e7d6c".repeat(110));
        let request = format!(
            "GET /?code={code}&state=MsState42&session_state=6f3a1c00-1111-2222-3333-444455556666 HTTP/1.1\r\n\
             Host: localhost\r\nUser-Agent: Mozilla/5.0\r\nAccept: text/html\r\n\r\n"
        );
        assert!(
            request.len() > 800,
            "a real Microsoft redirect is over 800 bytes: {}",
            request.len()
        );

        let response = send_in_pieces(addr, &request, 5).await;
        assert!(
            response.starts_with("HTTP/1.1 200"),
            "the bare-origin redirect must get a document: {:?}",
            &response[..response.len().min(40)]
        );
        match server.await.expect("server") {
            Outcome::Done(Ok(got)) => assert_eq!(got, code, "a 700+ byte code must arrive whole"),
            other => panic!("expected a completed sign-in, got {other:?}"),
        }
    }

    /// A request on the registered path with no payload still gets a document.
    /// For Microsoft this is easy to hit — the route is `/` — and answering 204
    /// would leave a visible tab stuck while the handshake quietly timed out.
    #[tokio::test]
    async fn an_empty_request_on_the_route_gets_a_page_not_a_204() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let expected = ExpectedCallback {
                path: "/",
                code_prefix: "",
                state: "fresh",
                strict_state: true,
            };
            handle_callback_connection(stream, &expected, None, |code| async move { Ok(code) })
                .await
        });

        let mut sock = tokio::net::TcpStream::connect(addr).await.expect("connect");
        sock.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .expect("write");
        let mut buf = vec![0u8; 4096];
        let n = sock.read(&mut buf).await.expect("read");
        let response = String::from_utf8_lossy(&buf[..n]).to_string();

        assert!(
            response.starts_with("HTTP/1.1 200"),
            "expected a page, got {:?}",
            &response[..40]
        );
        assert!(response.contains("text/html"));
        assert!(
            matches!(server.await.expect("server"), Outcome::KeepWaiting),
            "the real redirect may still arrive"
        );
    }

    /// A preconnect that never sends a byte must not park the listener for the
    /// whole sign-in budget: the redirect is already queued behind it.
    #[tokio::test]
    async fn a_silent_preconnect_returns_promptly() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let client = tokio::spawn(async move {
            let sock = tokio::net::TcpStream::connect(addr).await.expect("connect");
            tokio::time::sleep(Duration::from_secs(2)).await;
            drop(sock);
        });

        let (stream, _) = listener.accept().await.expect("accept");
        let expected = ExpectedCallback {
            path: "/callback",
            code_prefix: "4/",
            state: "fresh",
            strict_state: true,
        };
        let outcome = tokio::time::timeout(
            Duration::from_secs(2),
            handle_callback_connection(stream, &expected, None, |code| async move { Ok(code) }),
        )
        .await
        .expect("a silent socket must not hold the handshake");
        assert!(matches!(outcome, Outcome::KeepWaiting));
        client.abort();
    }

    /// A stale window (wrong state) is reported to the browser but must not end
    /// the sign-in the user is actually waiting for.
    #[tokio::test]
    async fn a_stale_state_is_answered_but_keeps_the_listener_open() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server =
            tokio::spawn(async move {
                let mut seen = Vec::new();
                for _ in 0..2 {
                    let (stream, _) = listener.accept().await.expect("accept");
                    let expected = ExpectedCallback {
                        path: "/callback",
                        code_prefix: "4/",
                        state: "fresh",
                        strict_state: true,
                    };
                    seen.push(
                        handle_callback_connection(stream, &expected, None, |code| async move {
                            Ok(code)
                        })
                        .await,
                    );
                }
                seen
            });

        let mut stale = String::new();
        for request in [
            "GET /callback?code=old&state=stale HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "GET /callback?code=new&state=fresh HTTP/1.1\r\nHost: localhost\r\n\r\n",
        ] {
            let mut sock = tokio::net::TcpStream::connect(addr).await.expect("connect");
            sock.write_all(request.as_bytes()).await.expect("write");
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.expect("read");
            if stale.is_empty() {
                stale = String::from_utf8_lossy(&buf[..n]).to_string();
            }
        }

        assert!(stale.starts_with("HTTP/1.1 400"));
        assert!(stale.contains("state 与当前登录请求不一致"));
        let outcomes = server.await.expect("server");
        assert!(matches!(outcomes[0], Outcome::KeepWaiting));
        assert!(matches!(outcomes[1], Outcome::Done(Ok(ref code)) if code == "new"));
    }

    /// Standard mode lets a successful automatic callback through when a proxy
    /// strips or rewrites `state`; the code still proceeds through the same
    /// PKCE-bound exchange and ID-token nonce validation as an exact match.
    #[tokio::test]
    async fn standard_mode_accepts_automatic_callbacks_with_missing_or_rewritten_state() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let mut outcomes = Vec::new();
            for _ in 0..2 {
                let (stream, _) = listener.accept().await.expect("accept");
                let expected = ExpectedCallback {
                    path: "/callback",
                    code_prefix: "4/",
                    state: "fresh",
                    strict_state: false,
                };
                outcomes.push(
                    handle_callback_connection(stream, &expected, None, |code| async move {
                        Ok(format!("signed-in:{code}"))
                    })
                    .await,
                );
            }
            outcomes
        });

        let requests = [
            "GET /callback?code=4%2Fwithoutstate HTTP/1.1\r\nHost: localhost\r\n\r\n",
            "GET /callback?code=4%2Frevisedstate&state=rewritten HTTP/1.1\r\nHost: localhost\r\n\r\n",
        ];
        let mut responses = Vec::new();
        for request in requests {
            let mut sock = tokio::net::TcpStream::connect(addr).await.expect("connect");
            sock.write_all(request.as_bytes()).await.expect("write");
            let mut buf = vec![0u8; 4096];
            let n = sock.read(&mut buf).await.expect("read");
            responses.push(String::from_utf8_lossy(&buf[..n]).to_string());
        }

        assert!(responses
            .iter()
            .all(|response| response.starts_with("HTTP/1.1 200")));
        assert!(responses
            .iter()
            .all(|response| response.contains("授权成功")));
        let outcomes = server.await.expect("server");
        assert!(
            matches!(outcomes[0], Outcome::Done(Ok(ref email)) if email == "signed-in:4/withoutstate")
        );
        assert!(
            matches!(outcomes[1], Outcome::Done(Ok(ref email)) if email == "signed-in:4/revisedstate")
        );
    }
}

#[cfg(test)]
mod wire_args {
    //! End-to-end contract for command arguments.
    //!
    //! `toCommand()` in `web/js/api.js` is the single place that shapes what
    //! the frontend sends. This test runs the real function (through Node) on
    //! the sample calls in `web/tests/calls.mjs`, then deserialises every
    //! payload into the real request struct below. It catches what checking
    //! command names cannot: fields sent flat instead of under `body`, a
    //! parameter renamed on one side only, or a number arriving as a string.
    //!
    //! Limitation: serde ignores unknown keys, so a misspelled *optional*
    //! field is not detected here; required fields and types are.

    use super::*;
    use serde::de::DeserializeOwned;
    use serde::Serialize;
    use std::process::Command;

    /// What Tauri binds for commands whose parameters are plain scalars.
    #[derive(Deserialize, Serialize)]
    struct WithId {
        id: String,
    }

    /// `patch_account` sends a plain `id` next to its wrapped `body`; a
    /// `Value` round-trips untouched, so only genuinely unknown keys are
    /// reported.
    #[derive(Deserialize, Serialize)]
    struct WithIdBody {
        id: String,
        body: Value,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct WithMessageId {
        message_id: String,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct WithAttachment {
        message_id: String,
        index: usize,
    }

    /// `discover_mail_config(email)` binds one scalar parameter by name.
    #[derive(Deserialize, Serialize)]
    struct WithEmail {
        email: String,
    }

    /// `oauth_complete_manual(callback_url)` binds one scalar parameter by name.
    /// The frontend sends it as `callbackUrl`, which is what Tauri looks up.
    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct WithCallbackUrl {
        callback_url: String,
    }

    /// `list_contacts(query, group)` binds two optional scalars by name; both
    /// always travel (empty string = "no filter") so the key set is stable.
    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct ContactsQuery {
        #[serde(default)]
        query: Option<String>,
        #[serde(default)]
        group: Option<String>,
    }

    /// `import_contacts_vcf(content)` binds the pasted/read file text.
    #[derive(Deserialize, Serialize)]
    struct WithContent {
        content: String,
    }

    #[derive(Deserialize, Serialize)]
    struct WithPaths {
        paths: Vec<String>,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct VaultSetupPayload {
        level: String,
        password: Option<String>,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct VaultPasswordPayload {
        password: Option<String>,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct VaultChangePayload {
        level: String,
        password: Option<String>,
    }

    /// `suggest_recipients(query, limit)` binds two flat scalars, the second
    /// optional so a caller can take the default result count.
    #[derive(Deserialize, Serialize)]
    struct SuggestQuery {
        #[serde(default)]
        query: String,
        #[serde(default)]
        limit: Option<usize>,
    }

    #[derive(Deserialize, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct PatchBody {
        display_name: String,
    }

    /// Keys present in what the frontend sent but absent after a round trip
    /// through the request struct. Deserialising fills in defaults but never
    /// invents keys, so anything missing afterwards was ignored by serde — a
    /// field the struct does not have (typo, renamed on one side only). Such a
    /// field is the nastiest kind of mismatch: the call succeeds and the value
    /// silently does nothing. `null` means "not set" and is not reported.
    fn ignored_keys(sent: &Value, kept: &Value, path: &str, out: &mut Vec<String>) {
        match (sent, kept) {
            (Value::Object(s), Value::Object(k)) => {
                for (key, value) in s {
                    if value.is_null() {
                        continue;
                    }
                    let here = if path.is_empty() {
                        key.clone()
                    } else {
                        format!("{path}.{key}")
                    };
                    match k.get(key) {
                        None => out.push(here),
                        Some(kept_value) => ignored_keys(value, kept_value, &here, out),
                    }
                }
            }
            (Value::Array(s), Value::Array(k)) => {
                for (i, (a, b)) in s.iter().zip(k).enumerate() {
                    ignored_keys(a, b, &format!("{path}[{i}]"), out);
                }
            }
            _ => {}
        }
    }

    /// Deserialise into the real request struct and reject ignored fields.
    fn strict<T: DeserializeOwned + Serialize>(value: Value, command: &str) -> Result<(), String> {
        let parsed: T =
            serde_json::from_value(value.clone()).map_err(|e| format!("{command}: {e}"))?;
        let round: Value = serde_json::to_value(parsed).map_err(|e| format!("{command}: {e}"))?;
        let mut ignored = Vec::new();
        ignored_keys(&value, &round, "", &mut ignored);
        if ignored.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "{command}: field(s) the backend silently ignores: {}",
                ignored.join(", ")
            ))
        }
    }

    /// The payloads the frontend would send for every sample call.
    fn wire() -> Vec<Value> {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("src-tauri/ has a parent")
            .to_path_buf();
        let out = Command::new("node")
            .arg("web/tests/dump-wire.mjs")
            .current_dir(&root)
            .output()
            .expect("`node` is required for this test: it drives the real toCommand()");
        assert!(
            out.status.success(),
            "web/tests/dump-wire.mjs failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).expect("dump-wire.mjs must print a JSON array")
    }

    fn check(command: &str, args: &Value) -> Result<(), String> {
        let wrapped = |key: &str| {
            args.get(key)
                .cloned()
                .ok_or_else(|| format!("{command}: arguments have no `{key}` key"))
        };
        fn parse<T: DeserializeOwned + Serialize>(
            value: Value,
            command: &str,
        ) -> Result<(), String> {
            strict::<T>(value, command)
        }

        match command {
            "vault_setup" => parse::<VaultSetupPayload>(args.clone(), command),
            "vault_unlock" => parse::<VaultPasswordPayload>(args.clone(), command),
            "vault_change_level" => parse::<VaultChangePayload>(args.clone(), command),
            "oauth_start" => parse::<OauthStart>(wrapped("body")?, command),
            // Flat arguments: `{ callbackUrl: "http://localhost:…" }`.
            "oauth_complete_manual" => parse::<WithCallbackUrl>(args.clone(), command),
            "set_window_theme" => {
                // The command takes a bare `String`, so the payload is flat.
                let theme = args
                    .get("theme")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("{command}: arguments have no string `theme`"))?;
                if theme != "light" && theme != "dark" {
                    return Err(format!("{command}: expected light or dark, got {theme:?}"));
                }
                Ok(())
            }
            "set_ui_language" => {
                let language = args
                    .get("language")
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("{command}: arguments have no string `language`"))?;
                assert!(
                    ["zh-CN", "zh-TW", "en", "ja", "ko", "fr", "de", "es"].contains(&language),
                    "{command}: unsupported language {language:?}"
                );
                Ok(())
            }
            "create_account" => parse::<accounts::NewAccount>(wrapped("body")?, command),
            "list_threads" => parse::<ThreadQuery>(wrapped("params")?, command),
            "get_thread" => parse::<ThreadRef>(wrapped("params")?, command),
            "set_flags" => parse::<FlagsPatch>(wrapped("body")?, command),
            "move_messages" => parse::<MoveBatch>(wrapped("body")?, command),
            "delete_messages" => parse::<DeleteBatch>(wrapped("body")?, command),
            "send_mail" => parse::<SendRequest>(wrapped("body")?, command),
            "schedule_mail" => {
                let body = wrapped("body")?;
                parse::<ScheduleRequest>(body.clone(), command)?;
                let job: ScheduleRequest =
                    serde_json::from_value(body).map_err(|e| format!("{command}: {e}"))?;
                assert!(
                    job.send_at.ends_with('Z') || job.send_at.contains('+'),
                    "{command}: sendAt must be an RFC 3339 instant, got {}",
                    job.send_at
                );
                Ok(())
            }
            "cancel_scheduled" => parse::<CancelScheduledRequest>(wrapped("body")?, command),
            "discover_mail_config" => parse::<WithEmail>(args.clone(), command),
            "get_attachment" => parse::<AttachmentQuery>(wrapped("query")?, command),
            "save_draft" => parse::<crate::model::Draft>(wrapped("body")?, command),
            "delete_draft" => parse::<DeleteDraftRequest>(wrapped("body")?, command),
            "save_remote_draft" => parse::<SaveRemoteDraftRequest>(wrapped("body")?, command),
            "delete_remote_draft" => parse::<DeleteRemoteDraftRequest>(wrapped("body")?, command),
            "ai_summary" | "ai_tasks" => parse::<AiThreadRequest>(wrapped("body")?, command),
            "ai_draft" => parse::<DraftRequest>(wrapped("body")?, command),
            "ai_search" => parse::<SearchRequest>(wrapped("body")?, command),
            "ai_compose" => parse::<ComposeAssistRequest>(wrapped("body")?, command),
            "translate_text" => parse::<TranslateRequest>(wrapped("body")?, command),
            "ai_models" => parse::<ModelsQuery>(wrapped("query")?, command),

            // Plain scalar parameters live at the top level of `args`.
            // `patch_account` takes `id` plus a free-form `Value` body;
            // `accounts::update` reads `displayName` among others, so prove
            // the value survives the wrapper instead of only proving the
            // key exists. `WithIdBody` covers both keys, so the round-trip
            // check does not flag the legitimate `body` as ignored.
            "patch_account" => {
                parse::<WithIdBody>(args.clone(), command)?;
                let body: PatchBody = serde_json::from_value(wrapped("body")?)
                    .map_err(|e| format!("{command}: {e}"))?;
                assert_eq!(
                    body.display_name, "Work",
                    "{command}: displayName was not delivered"
                );
                Ok(())
            }
            "put_settings" => parse::<crate::settings::Settings>(wrapped("body")?, command),
            "read_dropped_files" => parse::<WithPaths>(args.clone(), command),
            "delete_account" | "test_account" | "sync_account_cmd" | "folders" => {
                parse::<WithId>(args.clone(), command)
            }
            // Takes a single `params: FolderRef`, so the payload is wrapped
            // (`{ params: { accountId, folder } }`) exactly like `list_threads`.
            "backfill_folder" => parse::<FolderRef>(wrapped("params")?, command),
            "save_attachment" | "open_attachment" => parse::<WithAttachment>(args.clone(), command),
            "download_raw" | "save_raw" => parse::<WithMessageId>(args.clone(), command),

            // contacts & priority
            "list_contacts" => parse::<ContactsQuery>(args.clone(), command),
            "suggest_recipients" => parse::<SuggestQuery>(args.clone(), command),
            "list_all_attachments" => parse::<SuggestQuery>(args.clone(), command),
            "upsert_contact" => parse::<ContactInput>(wrapped("body")?, command),
            "delete_contact" => parse::<WithId>(args.clone(), command),
            "get_contact_by_email" => parse::<WithEmail>(args.clone(), command),
            "import_contacts_vcf" => parse::<WithContent>(args.clone(), command),
            "update_message_priority" => parse::<PriorityPatch>(wrapped("body")?, command),

            // No arguments: Tauri is invoked with `{}`.
            _ => {
                assert_eq!(args, &json!({}), "{command}: expected no arguments");
                Ok(())
            }
        }
    }

    #[test]
    fn frontend_payloads_deserialise_into_the_request_structs() {
        let wire = wire();
        assert!(
            wire.len() >= 30,
            "suspiciously few sample calls: {}",
            wire.len()
        );

        let mut failures = Vec::new();
        for call in &wire {
            let command = call["command"].as_str().expect("command name");
            if let Err(e) = check(command, &call["args"]) {
                failures.push(format!("{e}\n    args: {}", call["args"]));
            }
        }
        assert!(
            failures.is_empty(),
            "{} payload(s) rejected by the request structs:\n  {}",
            failures.len(),
            failures.join("\n  ")
        );
    }

    #[test]
    fn translation_request_accepts_single_and_batch_payloads() {
        let single: TranslateRequest =
            serde_json::from_value(json!({ "text": "Hello" })).expect("legacy single-text request");
        assert_eq!(single.text.as_deref(), Some("Hello"));

        let batch: TranslateRequest =
            serde_json::from_value(json!({ "texts": ["Hello", "World"] }))
                .expect("batch text request");
        assert_eq!(
            batch
                .texts
                .as_deref()
                .unwrap()
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["Hello", "World"]
        );
    }
}

#[cfg(test)]
mod list_filter_tests {
    use super::*;
    use crate::model::{Address, Flags};

    fn msg(mailbox: &str, role: &str, seen: bool, flagged: bool) -> Message {
        Message {
            id: format!("m:{mailbox}:{role}:{}", if seen { "r" } else { "u" }),
            account_id: "a".into(),
            mailbox: mailbox.into(),
            uid: 1,
            message_id: String::new(),
            in_reply_to: None,
            references: vec![],
            from: Address::default(),
            to: vec![],
            cc: vec![],
            bcc: vec![],
            reply_to: None,
            subject: "s".into(),
            date: "2026-11-30T00:00:00Z".into(),
            snippet: String::new(),
            text: String::new(),
            html: None,
            flags: Flags {
                seen,
                flagged,
                ..Default::default()
            },
            size: 1,
            attachments: vec![],
            labels: vec![],
            snooze_until: None,
            folder_role: role.into(),
            local_move_at: None,
            flags_updated_at: None,
            flagged_updated_at: None,
            remote_id: String::new(),
            change_key: String::new(),
            ews_body_pending: false,
            imap_body_pending: false,
            priority: crate::classifier::NORMAL,
            priority_source: "auto".into(),
            bulk_hint: false,
            otp: String::new(),
            list_unsubscribe: String::new(),
            list_unsubscribe_post: false,
        }
    }

    fn thread(messages: Vec<Message>) -> Thread {
        crate::threads::group(messages).remove(0)
    }

    #[test]
    fn virtual_views_are_never_emptied_by_folder_match() {
        // A thread whose mailbox is a raw IMAP name (never synced, wrong role):
        let odd = thread(vec![msg("[Gmail]/&V4NXPpCuTvY-", "custom", false, false)]);
        let inbox = thread(vec![msg("INBOX", "inbox", true, false)]);
        let list = vec![odd.clone(), inbox.clone()];

        // The folder filter alone keeps only the inbox thread.
        let filtered = apply_list_filters(list.clone(), Some("inbox"), None, None, None);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, inbox.id);

        // But the 未读 virtual view must ignore the folder marker entirely —
        // this is the exact shape that returned an empty list before.
        let unread_view = apply_list_filters(list.clone(), Some("inbox"), Some(true), None, None);
        assert_eq!(unread_view.len(), 1);
        assert_eq!(unread_view[0].id, odd.id);

        // Same for the 重要 (starred) view.
        let starred = thread(vec![msg("INBOX", "inbox", true, true)]);
        let starred_view = apply_list_filters(
            vec![odd.clone(), inbox, starred.clone()],
            Some("inbox"),
            None,
            Some(true),
            None,
        );
        assert_eq!(starred_view.len(), 1);
        assert_eq!(starred_view[0].id, starred.id);
    }

    #[test]
    fn empty_folder_marker_filters_nothing() {
        let inbox = thread(vec![msg("INBOX", "inbox", true, false)]);
        let out = apply_list_filters(vec![inbox.clone()], Some(""), None, None, None);
        assert_eq!(out.len(), 1);
        let out = apply_list_filters(vec![inbox], Some("all"), None, None, None);
        assert_eq!(out.len(), 1);
    }

    /// One-message thread with a distinct subject / Message-ID, so the ids the
    /// grouper derives stay distinguishable.
    fn one(subject: &str, role: &str, flagged: bool, level: i64) -> Thread {
        let mut m = msg("M", role, true, flagged);
        m.subject = subject.into();
        m.message_id = format!("<{subject}@example.test>");
        m.priority = level;
        thread(vec![m])
    }

    /// The「重要」view is a union: a manual star *or* the classifier promoting a
    /// message to 重点. It used to read the star alone, so every auto-detected
    /// important message — the ones showing the `!` badge — was missing from the
    /// one view a user opens to find them.
    ///
    /// Junk and trash are excluded per message: a starred message the user
    /// already filed away is dealt with, not important.
    #[test]
    fn the_important_view_is_stars_plus_promoted_mail() {
        let starred = one("starred", "inbox", true, crate::classifier::NORMAL);
        let promoted = one("promoted", "inbox", false, crate::classifier::HIGH);
        let plain = one("plain", "inbox", false, crate::classifier::NORMAL);
        let trashed_star = one("trashed", "trash", true, crate::classifier::NORMAL);
        let junked_promoted = one("junked", "junk", false, crate::classifier::HIGH);

        let view = apply_list_filters(
            vec![starred, promoted, plain, trashed_star, junked_promoted],
            Some(""),
            None,
            Some(true),
            None,
        );
        let mut subjects: Vec<String> = view.iter().map(|t| t.subject.clone()).collect();
        subjects.sort();
        assert_eq!(
            subjects,
            vec!["promoted".to_string(), "starred".to_string()],
            "重要 must hold stars and promoted mail, and nothing from trash or junk"
        );
    }

    /// 重点 / 通知低优 are a single band, and a thread sits in the band of its
    /// loudest child: one important reply makes the conversation 重点, and it is
    /// only 低优 when nothing inside it is normal or important.
    #[test]
    fn the_focus_band_keeps_only_threads_whose_loudest_child_matches() {
        let mut first = msg("M", "inbox", true, false);
        first.id = "h0".into();
        first.message_id = "<h0@example.test>".into();
        first.subject = "high".into();
        first.priority = crate::classifier::LOW;
        let mut reply = msg("M", "inbox", true, false);
        reply.id = "h1".into();
        reply.message_id = "<h1@example.test>".into();
        reply.in_reply_to = Some("<h0@example.test>".into());
        reply.subject = "high".into();
        reply.priority = crate::classifier::HIGH;
        let high = thread(vec![first, reply]);
        assert_eq!(
            high.messages.len(),
            2,
            "the reply must land in the same thread"
        );
        assert_eq!(high.priority(), crate::classifier::HIGH);

        let normal = one("normal", "inbox", false, crate::classifier::NORMAL);
        let low = one("low", "inbox", false, crate::classifier::LOW);
        let all = vec![high, normal, low];

        let band = |level: i64| {
            let view = apply_list_filters(all.clone(), Some("inbox"), None, None, Some(level));
            view.iter().map(|t| t.subject.clone()).collect::<Vec<_>>()
        };

        assert_eq!(band(crate::classifier::HIGH), vec!["high".to_string()]);
        assert_eq!(band(crate::classifier::LOW), vec!["low".to_string()]);
        assert_eq!(
            band(crate::classifier::NORMAL),
            vec!["normal".to_string()],
            "a thread with one 重点 child must not also answer to 普通"
        );
        // No band means 全部: nothing is dropped.
        assert_eq!(
            apply_list_filters(all, Some("inbox"), None, None, None).len(),
            3
        );
    }

    /// The 未读 view and every sidebar counter share `counts_as_unread`: junk,
    /// deleted, draft and sent copies must not show up as unread mail, while
    /// inbox / archive / custom labels still do.
    #[test]
    fn unread_view_ignores_junk_trash_and_drafts() {
        let mut list = Vec::new();
        for role in [
            "inbox", "archive", "custom", "spam", "junk", "trash", "drafts", "sent",
        ] {
            list.push(thread(vec![msg("M", role, false, false)]));
        }
        let view = apply_list_filters(list.clone(), Some(""), Some(true), None, None);
        let roles: Vec<String> = view.iter().map(|t| t.folder_role.clone()).collect();
        assert_eq!(
            view.len(),
            3,
            "junk/trash/drafts/sent must not be counted as unread: {roles:?}"
        );
        for role in ["inbox", "archive", "custom"] {
            assert!(roles.iter().any(|r| r == role), "missing {role}: {roles:?}");
        }

        // The badge total is computed with the same predicate over the same
        // unfiltered snapshot.
        let total = list.iter().filter(|t| counts_as_unread(t)).count();
        assert_eq!(total, view.len());
    }

    #[test]
    fn unread_badges_follow_each_messages_read_state_and_folder() {
        let read_inbox = msg("INBOX", "inbox", true, false);
        let unread_junk = msg("Junk", "spam", false, false);
        let mixed = thread(vec![read_inbox.clone(), unread_junk]);
        assert!(!counts_as_unread(&mixed));
        assert!(!counts_as_inbox_unread(&mixed));
        assert_eq!(mixed.summary_with_unread(message_in_inbox)["unread"], false);

        // The mailbox name can still be INBOX while a local archive is pending.
        let unread_archive = msg("INBOX", "archive", false, false);
        let mixed = thread(vec![read_inbox, unread_archive.clone()]);
        assert!(counts_as_unread(&mixed));
        assert!(!counts_as_inbox_unread(&mixed));
        assert!(!in_folder(&thread(vec![unread_archive]), "inbox"));
        assert!(counts_as_inbox_unread(&thread(vec![msg(
            "INBOX", "", false, false
        )])));
    }

    /// Two accounts with very different mailbox sizes must stay independent and
    /// come back complete — no shared cursor, no silent window cap. This is the
    /// regression guard for "every mailbox only shows 31 messages".
    #[test]
    fn accounts_of_different_sizes_are_independent_and_complete() {
        fn build(account: &str, count: u32) -> Vec<Message> {
            (1..=count)
                .map(|uid| {
                    let mut m = msg("INBOX", "inbox", true, false);
                    m.id = format!("{account}::INBOX::{uid}");
                    m.account_id = account.to_string();
                    m.uid = uid;
                    m.message_id = format!("<{account}-{uid}@example.test>");
                    m.subject = format!("{account} message {uid}");
                    m
                })
                .collect()
        }

        let small = crate::threads::group(build("acc_a", 31));
        let large = crate::threads::group(build("acc_b", 250));
        assert_eq!(small.len(), 31);
        assert_eq!(large.len(), 250, "a large mailbox must not be truncated");

        // Every message is reachable through the folder filter, account by
        // account: no cross-account bleed, nothing dropped.
        let small_view = apply_list_filters(small.clone(), Some("inbox"), None, None, None);
        let large_view = apply_list_filters(large.clone(), Some("inbox"), None, None, None);
        assert_eq!(small_view.len(), 31);
        assert_eq!(large_view.len(), 250);
        assert!(large_view.iter().all(|t| t.account_id == "acc_b"));
        assert!(small_view.iter().all(|t| t.account_id == "acc_a"));

        // Paging through the large mailbox yields every thread exactly once.
        let limit = 100usize;
        let mut seen = std::collections::HashSet::new();
        let mut offset = 0usize;
        while offset < large_view.len() {
            for t in large_view.iter().skip(offset).take(limit) {
                assert!(seen.insert(t.id.clone()), "duplicate row across pages");
            }
            offset += limit;
        }
        assert_eq!(seen.len(), 250);
    }
}
