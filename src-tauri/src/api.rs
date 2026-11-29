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

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::Emitter;
use base64::Engine;

use crate::ai::{assist, providers as ai_providers};
use crate::auth;
use crate::error::{ApiError, ApiResult};
use crate::mail::{accounts, ews, imap, mime, providers, smtp, sync};
use crate::model::{Address, Message, Thread};
use crate::query::SearchQuery;
use crate::state::{AppState, PendingOauth};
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
        "mode": if std::env::var("MAILMUSE_DEMO").is_ok() { "demo" } else { "live" },
    }))
}

#[tauri::command]
pub async fn bootstrap(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    let settings = state.settings.read().unwrap_or_else(|e| e.into_inner()).public_view();
    Ok(json!({
        "version": version(),
        "accounts": accounts::list(&state),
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

/* ------------------------------------------------------------------ oauth */

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OauthStart {
    pub provider: String,
    #[serde(default)]
    pub login_hint: Option<String>,
}

/// Begin an OAuth sign-in. A one-shot loopback listener is bound on a random
/// 127.0.0.1 port only for the duration of this handshake; the moment the
/// provider redirects back with a code, the listener is dropped and the port
/// is released. No port is held while the user is not signing in.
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
    // Check the credentials before binding a port, so a missing client id is a
    // clear message instead of a hang followed by a timeout.
    let Some(client) = auth::client_for(&body.provider) else {
        return Err(ApiError::bad(format!("不支持的 OAuth 提供方: {}", body.provider)));
    };
    if !auth::configured(&body.provider) {
        return Err(ApiError::bad(format!(
            "还没有填写 {} 的 OAuth Client ID：请在「设置 → 账号与协议」的「OAuth 一键登录」里填写并保存后重试",
            client.label
        )));
    }

    // Bind first so we know the real port before building the auth URL.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| ApiError::internal(format!("无法绑定本地回调端口: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| ApiError::internal(format!("读取本地端口失败: {e}")))?
        .port();
    let redirect = format!("http://127.0.0.1:{port}/callback");

    let request = auth::build_auth_request(&body.provider, &redirect, body.login_hint.as_deref())
        .map_err(ApiError::bad)?;

    {
        let mut pending = state.pending_oauth.lock().unwrap_or_else(|e| e.into_inner());
        pending.retain(|_, v| crate::util::now_ms() - v.created_at < 10 * 60 * 1000);
        pending.insert(
            request.state.clone(),
            PendingOauth {
                verifier: request.verifier.clone(),
                provider: body.provider.clone(),
                redirect_uri: redirect,
                created_at: crate::util::now_ms(),
            },
        );
    }

    // Accept exactly one connection, parse the redirect, finish the flow, then
    // release the port. The browser hands the window back to us through the
    // emitted event.
    let state_arc = state.inner().clone();
    let state_token = request.state.clone();
    let provider = body.provider.clone();
    let app_for_callback = app.clone();
    tokio::spawn(async move {
        run_oauth_callback(app_for_callback, state_arc, listener, provider, state_token).await;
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

    Ok(json!({ "url": request.url, "state": request.state, "opened": opened }))
}

/// Drain the one-shot listener, exchange the code, emit the result.
async fn run_oauth_callback(
    app: tauri::AppHandle,
    state: Arc<AppState>,
    listener: tokio::net::TcpListener,
    provider: String,
    expected_state: String,
) {
    // The provider should redirect within a couple of minutes; give up after 10.
    let accept = tokio::time::timeout(std::time::Duration::from_secs(600), listener.accept()).await;
    let (mut stream, _) = match accept {
        Ok(Ok(conn)) => conn,
        _ => return,
    };
    // Read the request line + headers (we only need the query string).
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buf = [0u8; 4096];
    let n = match stream.read(&mut buf).await {
        Ok(n) if n > 0 => n,
        _ => return,
    };
    let request = String::from_utf8_lossy(&buf[..n]);
    let path = request.lines().next().unwrap_or("").split_whitespace().nth(1).unwrap_or("");
    let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");

    // Respond to the browser so it shows a friendly page instead of a hang.
    let (code, err, err_desc, got_state) = parse_callback_query(query);
    let (title, body_text, ok) = match (&code, &err) {
        (Some(_), None) => ("✓ 已连接", "授权成功，正在添加账号…", true),
        _ => ("连接失败", "授权未完成，请重试", false),
    };
    let color = if ok { "#0b57d0" } else { "#b3261e" };
    let html = format!(
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<title>MailMuse 授权</title>
<style>
body{{font-family:system-ui,sans-serif;background:#f6f8fc;display:grid;place-items:center;height:100vh;margin:0}}
.card{{background:#fff;padding:32px 40px;border-radius:20px;box-shadow:0 12px 32px rgba(60,64,67,.16);max-width:420px;text-align:center}}
h1{{font-size:18px;margin:0 0 12px;color:{color}}}p{{margin:0;color:#444746;line-height:1.6;font-size:14px}}
</style></head><body><div class="card"><h1>{title}</h1><p>{body_text}</p></div></body></html>"#
    );
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        html.len(),
        html
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;

    // Finish the exchange only if the state matches; ignore otherwise.
    if got_state != expected_state {
        let _ = app.emit("oauth:complete", json!({ "ok": false, "error": "state 不匹配，请重试" }));
        return;
    }

    let result = complete_oauth(&state, code, got_state, err, err_desc).await;
    let payload = match result {
        Ok(email) => json!({ "ok": true, "email": email, "provider": provider }),
        Err(err) => json!({ "ok": false, "error": err }),
    };
    let _ = app.emit("oauth:complete", payload);
    // New account: pick up IDLE immediately.
    crate::mail::idle::ensure(&state);
}

fn parse_callback_query(query: &str) -> (Option<String>, Option<String>, Option<String>, String) {
    let mut code = None;
    let mut err = None;
    let mut err_desc = None;
    let mut state = String::new();
    for pair in query.split('&') {
        let (k, v) = match pair.split_once('=') { Some(kv) => kv, None => continue };
        let val = percent_decode(v);
        match k {
            "code" => code = Some(val),
            "error" => err = Some(val),
            "error_description" => err_desc = Some(val),
            "state" => state = val,
            _ => {}
        }
    }
    (code, err, err_desc, state)
}

fn percent_decode(input: &str) -> String {
    use percent_encoding::percent_decode_str;
    percent_decode_str(input).decode_utf8_lossy().to_string()
}

async fn complete_oauth(
    state: &AppState,
    code: Option<String>,
    state_token: String,
    error: Option<String>,
    error_description: Option<String>,
) -> Result<String, String> {
    if let Some(err) = error {
        return Err(format!("{err}: {}", error_description.unwrap_or_default()));
    }
    let code = code.ok_or("回调缺少 code 参数")?;

    let pending = {
        let mut map = state.pending_oauth.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&state_token).ok_or("state 无效或已过期，请重新登录")?
    };

    let (tokens, profile) = auth::exchange_code(&state.http, &pending.provider, &code, &pending.verifier, &pending.redirect_uri)
        .await?;

    let account = accounts::upsert_oauth_account(
        state,
        &pending.provider,
        tokens,
        profile.clone(),
        None,
    )
    .map_err(|e| e.message)?;

    Ok(account.email)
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
    let account = accounts::create(&state, body)?;
    // New account: pick up IDLE immediately instead of on the next restart.
    crate::mail::idle::ensure(state.inner());
    Ok(account.to_public())
}

#[tauri::command]
pub async fn patch_account(
    state: tauri::State<'_, Arc<AppState>>,
    id: String,
    body: Value,
) -> ApiResult<Value> {
    let account = accounts::update(&state, &id, body)?;
    Ok(account.to_public())
}

#[tauri::command]
pub async fn delete_account(
    state: tauri::State<'_, Arc<AppState>>,
    id: String,
) -> ApiResult<Value> {
    accounts::remove(&state, &id)?;
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn test_account(
    state: tauri::State<'_, Arc<AppState>>,
    id: String,
) -> ApiResult<Value> {
    let account = accounts::get(&state, &id)?;
    let transport = account.usable_transport().to_string();
    let cred = if transport == "mapi" {
        crate::mail::imap::Credential::Password(String::new())
    } else {
        accounts::credential(&state, &account).await?
    };

    let outcome = match transport.as_str() {
        "mapi" => tokio::task::spawn_blocking(crate::mail::mapi::test)
            .await
            .map_err(|e| ApiError::upstream(e.to_string()))?
            .map(|line| vec![line]),
        "ews" => ews::test(&state.http, &account, &cred).await.map(|_| vec!["EWS: Inbox".to_string()]),
        "pop3" => {
            let acc = account.clone();
            tokio::task::spawn_blocking(move || crate::mail::pop3::test(&acc, &cred))
                .await
                .map_err(|e| ApiError::upstream(e.to_string()))?
                .map(|_| vec!["POP3: INBOX".to_string()])
        }
        _ => {
            let acc = account.clone();
            let cred_clone = match &cred {
                crate::mail::imap::Credential::Password(p) => crate::mail::imap::Credential::Password(p.clone()),
                crate::mail::imap::Credential::OAuth(t) => crate::mail::imap::Credential::OAuth(t.clone()),
            };
            let cred_idle = match &cred {
                crate::mail::imap::Credential::Password(p) => crate::mail::imap::Credential::Password(p.clone()),
                crate::mail::imap::Credential::OAuth(t) => crate::mail::imap::Credential::OAuth(t.clone()),
            };
            let acc_idle = account.clone();
            tokio::task::spawn_blocking(move || {
                let mut folders = imap::test(&acc, &cred_clone)?;
                if crate::mail::idle::supports_idle(&acc_idle, &cred_idle).unwrap_or(false) {
                    folders.push("IDLE: 支持实时推送".to_string());
                }
                Ok::<Vec<String>, String>(folders)
            })
            .await
            .map_err(|e| ApiError::upstream(e.to_string()))?
        }
    };

    match outcome {
        Ok(folders) => {
            let mut updated = account.clone();
            updated.status = "ok".into();
            updated.status_message.clear();
            let _ = state.store.accounts.put(updated);
            Ok(json!({ "ok": true, "folders": folders, "transport": transport }))
        }
        Err(err) => {
            let mut updated = account.clone();
            updated.status = "error".into();
            updated.status_message = err.clone();
            let _ = state.store.accounts.put(updated);
            Err(ApiError::upstream(err))
        }
    }
}

#[tauri::command]
pub async fn sync_account_cmd(
    state: tauri::State<'_, Arc<AppState>>,
    id: String,
) -> ApiResult<Value> {
    let report = sync::sync_account(state.inner().clone(), &id, None).await?;
    Ok(serde_json::to_value(report).unwrap_or(Value::Null))
}

#[tauri::command]
pub async fn folders(
    state: tauri::State<'_, Arc<AppState>>,
    id: String,
) -> ApiResult<Value> {
    let list = sync::folders(&state, &id).await?;
    Ok(Value::Array(list))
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
}

fn collect_threads(state: &AppState, account_id: Option<&str>) -> Vec<Thread> {
    match account_id {
        Some(id) => threads::group(state.store.messages_for_account(id)),
        None => {
            let mut all: Vec<Thread> = Vec::new();
            for account in state.store.accounts.all() {
                all.extend(threads::group(state.store.messages_for_account(&account.id)));
            }
            all.sort_by(|a, b| b.last_date.cmp(&a.last_date));
            all
        }
    }
}

fn in_folder(thread: &Thread, folder: &str) -> bool {
    let wanted = folder.to_ascii_lowercase();
    thread.messages.iter().any(|m| {
        m.folder_role.eq_ignore_ascii_case(&wanted)
            || m.mailbox.eq_ignore_ascii_case(folder)
            || m.labels.iter().any(|l| l.eq_ignore_ascii_case(folder))
    })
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

    let started = std::time::Instant::now();
    let mut list = collect_threads(&state, params.account_id.as_deref());
    let snapshot: Vec<Thread> = list.clone();

    if let Some(folder) = params.folder.as_deref().filter(|f| !f.is_empty() && *f != "all") {
        list.retain(|t| in_folder(t, folder));
    }
    if let Some(true) = params.unread {
        list.retain(|t| t.unread);
    }
    if let Some(true) = params.starred {
        list.retain(|t| t.starred);
    }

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
            let (semantic_enabled, redact) = {
                let guard = state.settings.read().unwrap_or_else(|e| e.into_inner());
                (guard.get().ai.features.semantic_search, guard.get().ai.features.redact_pii)
            };
            if semantic_enabled && !redact {
                let candidates: Vec<Message> = snapshot
                    .iter()
                    .take(80)
                    .filter_map(|t| t.messages.last().cloned())
                    .collect();
                if let Ok(result) = assist::semantic_search(state.inner(), raw, &candidates).await {
                    let ids: Vec<String> = result
                        .get("ids")
                        .and_then(|v| v.as_array())
                        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                        .unwrap_or_default();
                    answer = result.get("answer").and_then(|v| v.as_str()).unwrap_or("").to_string();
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
    let limit = params.limit.unwrap_or(50).clamp(1, 200);
    let page: Vec<Value> = list.iter().skip(offset).take(limit).map(|t| t.summary()).collect();

    let unread_total = snapshot
        .iter()
        .filter(|t| t.unread && in_folder(t, "inbox"))
        .count();

    Ok(json!({
        "threads": page,
        "total": total,
        "unread": unread_total,
        "mode": mode,
        "answer": answer,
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
    });
    Ok(value)
}

fn find_message(state: &AppState, id: &str) -> ApiResult<Message> {
    state.store.messages.get(id).ok_or_else(|| ApiError::not_found("找不到该邮件"))
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FlagsPatch {
    pub id: String,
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
    let mut message = find_message(&state, &body.id)?;
    let account = accounts::get(&state, &message.account_id)?;

    let mut add: Vec<&str> = Vec::new();
    let mut remove: Vec<&str> = Vec::new();
    if let Some(seen) = body.seen {
        message.flags.seen = seen;
        if seen {
            add.push("Seen");
        } else {
            remove.push("Seen");
        }
    }
    if let Some(flagged) = body.flagged {
        message.flags.flagged = flagged;
        if flagged {
            add.push("Flagged");
        } else {
            remove.push("Flagged");
        }
    }

    if (!add.is_empty() || !remove.is_empty()) && account.usable_transport() == "imap" {
        let cred = accounts::credential(&state, &account).await?;
        let acc = account.clone();
        let mailbox = message.mailbox.clone();
        let uid = message.uid;
        let add_owned: Vec<String> = add.iter().map(|s| s.to_string()).collect();
        let remove_owned: Vec<String> = remove.iter().map(|s| s.to_string()).collect();
        let result = tokio::task::spawn_blocking(move || {
            imap::store_flags(&acc, &cred, &mailbox, uid, &add_owned.iter().map(|s| s.as_str()).collect::<Vec<_>>(), &remove_owned.iter().map(|s| s.as_str()).collect::<Vec<_>>())
        })
        .await
        .map_err(|e| ApiError::upstream(e.to_string()))?;
        if let Err(err) = result {
            eprintln!("[flags] 服务器同步失败（本地已更新）: {err}");
        }
    }

    state.store.messages.put(message.clone()).map_err(ApiError::from)?;
    Ok(message.to_value())
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveRequest {
    pub id: String,
    pub folder: String,
}

#[tauri::command]
pub async fn move_message(
    state: tauri::State<'_, Arc<AppState>>,
    body: MoveRequest,
) -> ApiResult<Value> {
    let message = find_message(&state, &body.id)?;
    let account = accounts::get(&state, &message.account_id)?;

    if account.usable_transport() != "imap" {
        let mut updated = message.clone();
        updated.folder_role = body.folder.clone();
        state.store.messages.put(updated).map_err(ApiError::from)?;
        return Ok(json!({ "ok": true, "local": true }));
    }

    let cred = accounts::credential(&state, &account).await?;
    let acc = account.clone();
    let mailbox = message.mailbox.clone();
    let uid = message.uid;
    let role = body.folder.clone();
    let target = tokio::task::spawn_blocking({
        let acc = acc.clone();
        let cred = match &cred {
            imap::Credential::Password(p) => imap::Credential::Password(p.clone()),
            imap::Credential::OAuth(t) => imap::Credential::OAuth(t.clone()),
        };
        move || imap::resolve_folder(&acc, &cred, &role)
    })
    .await
    .map_err(|e| ApiError::upstream(e.to_string()))?
    .map_err(ApiError::upstream)?;

    tokio::task::spawn_blocking(move || imap::move_message(&acc, &cred, &mailbox, uid, &target))
        .await
        .map_err(|e| ApiError::upstream(e.to_string()))?
        .map_err(ApiError::upstream)?;

    state.store.messages.delete(&message.id).map_err(ApiError::from)?;
    Ok(json!({ "ok": true, "movedTo": body.folder }))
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

const MAX_ATTACHMENT_TOTAL: usize = 20 * 1024 * 1024;

#[tauri::command]
pub async fn send_mail(state: tauri::State<'_, Arc<AppState>>, body: SendRequest) -> ApiResult<Value> {
    deliver(state.inner(), body).await
}

/// Send one message. Shared by the `send_mail` command and the "send later"
/// scheduler, which has no `tauri::State` of its own to hand over.
pub async fn deliver(state: &Arc<AppState>, body: SendRequest) -> ApiResult<Value> {
    let account = accounts::get(state, &body.account_id)?;
    if body.to.is_empty() && body.cc.is_empty() && body.bcc.is_empty() {
        return Err(ApiError::bad("至少需要一个收件人"));
    }
    let mut attachments: Vec<mime::OutAttachment> = Vec::new();
    let mut total_bytes = 0usize;
    for file in &body.attachments {
        let data = crate::util::unb64(&file.data)
            .map_err(|e| ApiError::bad(format!("附件「{}」{e}", file.filename)))?;
        total_bytes += data.len();
        if total_bytes > MAX_ATTACHMENT_TOTAL {
            return Err(ApiError::bad("附件总大小超过 20 MB，请改用网盘链接"));
        }
        attachments.push(mime::OutAttachment {
            filename: if file.filename.trim().is_empty() { "attachment".into() } else { file.filename.clone() },
            mime: if file.mime.trim().is_empty() { "application/octet-stream".into() } else { file.mime.clone() },
            data,
        });
    }

    let to = body.to.iter().map(|a| crate::util::parse_address(a)).filter(|a| !a.email.is_empty()).collect::<Vec<_>>();
    let cc = body.cc.iter().map(|a| crate::util::parse_address(a)).filter(|a| !a.email.is_empty()).collect::<Vec<_>>();
    let bcc = body.bcc.iter().map(|a| crate::util::parse_address(a)).filter(|a| !a.email.is_empty()).collect::<Vec<_>>();

    let outgoing = mime::Outgoing {
        from: Address {
            name: if account.display_name.is_empty() { account.email.clone() } else { account.display_name.clone() },
            email: account.email.clone(),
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
    };

    let transport = account.usable_transport().to_string();
    let cred = if transport == "mapi" {
        crate::mail::imap::Credential::Password(String::new())
    } else {
        accounts::credential(state, &account).await?
    };

    let outcome: Result<String, String> = if transport == "mapi" {
        let acc = account.clone();
        let mail = outgoing.clone();
        tokio::task::spawn_blocking(move || crate::mail::mapi::send(&acc, &mail))
            .await
            .map_err(|e| ApiError::upstream(e.to_string()))?
    } else if transport == "ews" {
        ews::send(&state.http, &account, &cred, &outgoing)
            .await
            .map(|_| "EWS: 已提交发送".to_string())
    } else {
        let acc = account.clone();
        let mail = outgoing.clone();
        tokio::task::spawn_blocking(move || smtp::send(&acc, &cred, &mail))
            .await
            .map_err(|e| ApiError::upstream(e.to_string()))?
    };
    let response = outcome.map_err(ApiError::upstream)?;

    let sent_id = format!("{}::Sent::{}", account.id, new_id("s"));
    let sent = Message {
        id: sent_id,
        account_id: account.id.clone(),
        mailbox: "Sent".into(),
        uid: (crate::util::now_ms() % 1_000_000) as u32,
        message_id: new_id("mid"),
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
        flags: crate::model::Flags { seen: true, answered: true, ..Default::default() },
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
    let when = chrono::DateTime::parse_from_rfc3339(&body.send_at)
        .map_err(|_| ApiError::bad("定时发送的时间格式不正确"))?
        .with_timezone(&chrono::Utc);
    let now = chrono::Utc::now();
    if when <= now + chrono::Duration::seconds(30) {
        return Err(ApiError::bad("定时发送的时间要晚于当前时间 30 秒以上"));
    }
    if body.mail.to.is_empty() && body.mail.cc.is_empty() && body.mail.bcc.is_empty() {
        return Err(ApiError::bad("至少需要一个收件人"));
    }
    // Verify the account exists now, not fifteen minutes from now on a timer
    // nobody is watching.
    accounts::get(&state, &body.mail.account_id)?;

    let total: usize = body.mail.attachments.iter().map(|a| a.data.len()).sum();
    if total > MAX_ATTACHMENT_TOTAL * 2 {
        return Err(ApiError::bad("待发附件太大，请先发送或改用网盘链接"));
    }

    let job = crate::model::ScheduledMail {
        id: new_id("sch_"),
        account_id: body.mail.account_id.clone(),
        send_at: when.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        payload: serde_json::to_value(&body.mail).map_err(ApiError::from)?,
        created_at: now_iso(),
        status: "pending".into(),
        last_error: String::new(),
    };
    state.store.scheduled.put(job.clone()).map_err(ApiError::from)?;

    Ok(json!({ "scheduled": true, "id": job.id, "sendAt": job.send_at }))
}

/// Probe a domain for its mail servers (autoconfig → SRV → Exchange → guesses).
///
/// The module owns its own HTTP client: discovery needs a 3 s connect timeout
/// that the shared 120 s client cannot express, and reusing one client across
/// clicks keeps the DoH TLS sessions warm.
#[tauri::command]
pub async fn discover_mail_config(_state: tauri::State<'_, Arc<AppState>>, email: String) -> ApiResult<Value> {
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
    let (filename, mime_type, part_bytes) = attachment_bytes(&state, &query.message_id, query.index)?;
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

    let (part_filename, part_mime, part_bytes) = match crate::blob::load(&state.data_dir, message_id) {
        Some(raw) => {
            let part = mime::attachment_at(&raw, index)
                .ok_or_else(|| ApiError::not_found("原始报文里找不到这个附件（可能已被服务器改写）"))?;
            (part.filename, part.mime, part.bytes)
        }
        None => {
            let bytes = crate::blob::load_attachment(&state.data_dir, message_id, index)
                .ok_or_else(|| {
                    ApiError::not_found("本地还没有缓存这封邮件的附件；请重新同步该账号")
                })?;
            (meta.filename.clone(), meta.mime.clone(), bytes)
        }
    };

    let filename = if part_filename.trim().is_empty() { meta.filename.clone() } else { part_filename.clone() };
    let mime_type = if part_mime.trim().is_empty() { "application/octet-stream".to_string() } else { part_mime };
    Ok((filename, mime_type, part_bytes))
}

/// Write a slice to a temp file so the OS can open it with its default program.
fn temp_path_for(filename: &str) -> Result<std::path::PathBuf, String> {
    let mut dir = std::env::temp_dir();
    dir.push("mailmuse");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建临时目录失败: {e}"))?;
    let name = crate::util::slug(filename);
    let safe = if name.is_empty() { "attachment".to_string() } else { name };
    dir.push(safe);
    Ok(dir)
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
    let suggested = if filename.trim().is_empty() { "attachment".to_string() } else { filename.clone() };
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
        std::fs::write(&path, &bytes).map_err(|e| ApiError::internal(format!("写入文件失败: {e}")))?;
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
        std::fs::write(&path, &bytes).map_err(|e| ApiError::internal(format!("写入临时文件失败: {e}")))?;
        let path_str = path.display().to_string();
        app.opener()
            .open_path(&path_str, None::<&str>)
            .map_err(|e| ApiError::internal(format!("打开文件失败: {e}")))?;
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
        let Some(path) = app.dialog().file().set_file_name(&name).blocking_save_file() else {
            return Ok::<_, ApiError>(None);
        };
        let path = path
            .into_path()
            .map_err(|e| ApiError::internal(format!("无法解析保存路径: {e}")))?;
        std::fs::write(&path, &raw).map_err(|e| ApiError::internal(format!("写入文件失败: {e}")))?;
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
    if body.id.is_empty() {
        body.id = new_id("draft_");
    }
    body.updated_at = now_iso();
    state.store.drafts.put(body.clone()).map_err(ApiError::from)?;
    Ok(json!(body))
}

/* ---------------------------------------------------------------- settings */

#[tauri::command]
pub async fn get_settings(state: tauri::State<'_, Arc<AppState>>) -> ApiResult<Value> {
    Ok(state.settings.read().unwrap_or_else(|e| e.into_inner()).public_view())
}

#[tauri::command]
pub async fn put_settings(
    state: tauri::State<'_, Arc<AppState>>,
    body: crate::settings::Settings,
) -> ApiResult<Value> {
    let mut guard = state.settings.write().unwrap_or_else(|e| e.into_inner());
    guard.save(body).map_err(ApiError::from)?;
    // The OAuth client id/secret just entered must be usable without a restart,
    // including by the token-refresh path that never sees `AppState`.
    crate::auth::apply_settings(&guard.get().oauth);
    Ok(guard.public_view())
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

#[tauri::command]
pub async fn ai_summary(
    state: tauri::State<'_, Arc<AppState>>,
    body: AiThreadRequest,
) -> ApiResult<Value> {
    let thread = load_thread(&state, body.account_id.as_deref(), &body.thread_id)?;
    let summary = assist::summarize(state.inner(), &thread, body.refresh).await?;
    Ok(summary)
}

#[tauri::command]
pub async fn ai_tasks(
    state: tauri::State<'_, Arc<AppState>>,
    body: AiThreadRequest,
) -> ApiResult<Value> {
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
    let draft = assist::draft(state.inner(), &thread, &body.intent, &body.tone, &language, &user_name).await?;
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
        .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
        .unwrap_or_default();

    for thread in all_threads.iter() {
        if thread.messages.iter().any(|m| ids.contains(&m.id)) && !local_hits.iter().any(|t| t.id == thread.id) {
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
    let out = assist::compose_assist(state.inner(), &body.instruction, &body.subject, &body.body).await?;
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
            Some(name) => (name.clone(), guard.get().ai.providers.get(&name).cloned().unwrap_or_default()),
            None => guard.active_model(),
        }
    };
    let models = ai_providers::list_models(&state.http, &cfg, &provider).await;
    Ok(json!({ "provider": provider, "models": models }))
}

/* ------------------------------------------------------------- translation */

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslateRequest {
    pub text: String,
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
    if body.text.trim().is_empty() {
        return Err(ApiError::bad("没有可翻译的内容"));
    }
    let out = translate::translate(state.inner(), &body.text, body.target.as_deref(), body.provider.as_deref()).await?;
    Ok(out)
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
                    let here = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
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
        let parsed: T = serde_json::from_value(value.clone()).map_err(|e| format!("{command}: {e}"))?;
        let round: Value = serde_json::to_value(parsed).map_err(|e| format!("{command}: {e}"))?;
        let mut ignored = Vec::new();
        ignored_keys(&value, &round, "", &mut ignored);
        if ignored.is_empty() {
            Ok(())
        } else {
            Err(format!("{command}: field(s) the backend silently ignores: {}", ignored.join(", ")))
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
        fn parse<T: DeserializeOwned + Serialize>(value: Value, command: &str) -> Result<(), String> {
            strict::<T>(value, command)
        }

        match command {
            "oauth_start" => parse::<OauthStart>(wrapped("body")?, command),
            "create_account" => parse::<accounts::NewAccount>(wrapped("body")?, command),
            "list_threads" => parse::<ThreadQuery>(wrapped("params")?, command),
            "get_thread" => parse::<ThreadRef>(wrapped("params")?, command),
            "set_flags" => parse::<FlagsPatch>(wrapped("body")?, command),
            "move_message" => parse::<MoveRequest>(wrapped("body")?, command),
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
            "discover_mail_config" => parse::<WithEmail>(args.clone(), command),
            "get_attachment" => parse::<AttachmentQuery>(wrapped("query")?, command),
            "save_draft" => parse::<crate::model::Draft>(wrapped("body")?, command),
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
                let body: PatchBody =
                    serde_json::from_value(wrapped("body")?).map_err(|e| format!("{command}: {e}"))?;
                assert_eq!(body.display_name, "Work", "{command}: displayName was not delivered");
                Ok(())
            }
            "put_settings" => parse::<crate::settings::Settings>(wrapped("body")?, command),
            "delete_account" | "test_account" | "sync_account_cmd" | "folders" => {
                parse::<WithId>(args.clone(), command)
            }
            "save_attachment" | "open_attachment" => parse::<WithAttachment>(args.clone(), command),
            "download_raw" | "save_raw" => parse::<WithMessageId>(args.clone(), command),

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
        assert!(wire.len() >= 30, "suspiciously few sample calls: {}", wire.len());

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
}
