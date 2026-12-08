//! Account lifecycle + credential resolution.
//!
//! Every transport asks this module for a credential, so token refresh happens
//! in exactly one place and a rotated refresh token is persisted immediately.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::auth;
use crate::error::{ApiError, ApiResult};
use crate::mail::imap;
use crate::mail::imap::Credential;
use crate::mail::providers;
use crate::model::{Account, OauthTokens};
use crate::state::AppState;
use crate::util::{new_id, now_iso};

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAccount {
    pub provider_id: String,
    pub email: String,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub transport: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub imap_host: Option<String>,
    #[serde(default)]
    pub imap_port: Option<u16>,
    #[serde(default)]
    pub smtp_host: Option<String>,
    #[serde(default)]
    pub smtp_port: Option<u16>,
    #[serde(default)]
    pub smtp_secure: Option<bool>,
    #[serde(default)]
    pub smtp_plain: Option<bool>,
    #[serde(default)]
    pub insecure_tls: Option<bool>,
    #[serde(default)]
    pub pop3_host: Option<String>,
    #[serde(default)]
    pub pop3_port: Option<u16>,
    /// Implicit TLS (995). When omitted the port decides; auto-discovery
    /// reports this explicitly for `_pop3s` vs `_pop3` SRV records.
    #[serde(default)]
    pub pop3_secure: Option<bool>,
    /// No TLS at all, for a LAN relay.
    #[serde(default)]
    pub pop3_plain: Option<bool>,
    #[serde(default)]
    pub ews_url: Option<String>,
}

pub fn list(state: &AppState) -> Vec<Value> {
    let mut accounts = state.store.accounts.all();
    accounts.sort_by(|a, b| a.created_at.cmp(&b.created_at));
    accounts.iter().map(|a| a.to_public()).collect()
}

pub fn get(state: &AppState, id: &str) -> ApiResult<Account> {
    state
        .store
        .accounts
        .get(id)
        .ok_or_else(|| ApiError::not_found("账号不存在"))
}

pub fn prepare(input: NewAccount) -> ApiResult<Account> {
    let preset = providers::provider_by_id(&input.provider_id);
    let email = input.email.trim().to_lowercase();
    if !email.contains('@') {
        return Err(ApiError::bad("请输入有效的邮箱地址"));
    }
    let mut imap = preset.imap.clone();
    if let Some(host) = input.imap_host.filter(|h| !h.trim().is_empty()) {
        imap.host = host;
    }
    if let Some(port) = input.imap_port.filter(|p| *p > 0) {
        imap.port = port;
    }
    let mut smtp = preset.smtp.clone();
    if let Some(host) = input.smtp_host.filter(|h| !h.trim().is_empty()) {
        smtp.host = host;
    }
    if let Some(port) = input.smtp_port.filter(|p| *p > 0) {
        smtp.port = port;
    }
    if let Some(secure) = input.smtp_secure {
        smtp.secure = secure;
    }
    if let Some(plain) = input.smtp_plain {
        smtp.plain = plain;
    }
    let insecure_tls = input.insecure_tls.unwrap_or(false);
    if insecure_tls {
        imap.insecure = true;
        smtp.insecure = true;
    }
    let mut pop3 = preset.pop3.clone();
    pop3.insecure = insecure_tls;
    if let Some(host) = input.pop3_host.filter(|h| !h.trim().is_empty()) {
        pop3.host = host;
    }
    if let Some(port) = input.pop3_port.filter(|p| *p > 0) {
        pop3.port = port;
    }
    if let Some(secure) = input.pop3_secure {
        pop3.secure = secure;
    }
    if let Some(plain) = input.pop3_plain {
        pop3.plain = plain;
    }
    let mut ews = preset.ews.clone();
    if let Some(url) = input.ews_url.filter(|u| !u.trim().is_empty()) {
        ews.url = url;
    }

    let transport = input
        .transport
        .filter(|t| ["imap", "pop3", "ews", "mapi"].contains(&t.as_str()))
        .unwrap_or_else(|| {
            if preset.capabilities.iter().any(|c| c == "imap") && !imap.host.is_empty() {
                "imap".into()
            } else if !ews.url.is_empty() {
                "ews".into()
            } else if !pop3.host.is_empty() {
                "pop3".into()
            } else {
                "imap".into()
            }
        });

    if transport != "imap" {
        imap = Default::default();
    }
    if transport != "pop3" {
        pop3 = Default::default();
    }
    if !matches!(transport.as_str(), "imap" | "pop3") {
        smtp = Default::default();
    }
    if transport != "ews" {
        ews = Default::default();
    }

    Ok(Account {
        id: new_id("acc_"),
        provider_id: preset.id.clone(),
        email,
        display_name: input.display_name.unwrap_or_default(),
        auth: "password".into(),
        username: input
            .username
            .filter(|u| !u.trim().is_empty())
            .unwrap_or_default(),
        password: input.password.unwrap_or_default(),
        oauth: None,
        oauth_provider: preset.oauth.clone(),
        oauth_subject: String::new(),
        imap,
        smtp,
        pop3,
        ews,
        transport,
        capabilities: preset.capabilities.clone(),
        color: preset.color.clone(),
        signature: input.signature.unwrap_or_default(),
        aliases: Vec::new(),
        last_sync_at: None,
        status: "ok".into(),
        status_message: String::new(),
        created_at: now_iso(),
    })
}

pub async fn save_verified(state: &AppState, mut account: Account) -> ApiResult<Account> {
    let _save = state.account_setup_lock.lock().await;
    let existing = state.store.accounts.all().into_iter().find(|existing| {
        existing.oauth.is_none()
            && existing.email.eq_ignore_ascii_case(&account.email)
            && existing.provider_id == account.provider_id
            && existing.usable_transport() == account.usable_transport()
    });
    let sync_lock = existing
        .as_ref()
        .map(|existing| state.sync_lock(&existing.id));
    let _sync = match &sync_lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };
    if let Some(existing) = existing.and_then(|existing| state.store.accounts.get(&existing.id)) {
        account.id = existing.id;
        account.created_at = existing.created_at;
        account.last_sync_at = existing.last_sync_at;
        account.color = existing.color;
        account.aliases = existing.aliases;
        if account.display_name.is_empty() {
            account.display_name = existing.display_name;
        }
        if account.signature.is_empty() {
            account.signature = existing.signature;
        }
    }
    let write_lock = state.account_write_lock(&account.id);
    let _write_guard = write_lock.lock().await;
    state
        .store
        .accounts
        .put(account.clone())
        .map_err(ApiError::from)?;
    imap::forget(&account.id);
    Ok(account)
}

pub fn update(state: &AppState, id: &str, patch: Value) -> ApiResult<Account> {
    let mut account = get(state, id)?;
    if let Some(v) = patch.get("displayName").and_then(|v| v.as_str()) {
        account.display_name = v.to_string();
    }
    if let Some(v) = patch.get("signature").and_then(|v| v.as_str()) {
        account.signature = v.to_string();
    }
    // Aliases arrive as an array (or a comma-separated string, which is how the
    // settings field posts it). Normalised, de-duplicated, primary excluded —
    // an alias identical to the account address is not an alias.
    if let Some(v) = patch.get("aliases") {
        let raw: Vec<String> = match v {
            serde_json::Value::Array(items) => items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect(),
            serde_json::Value::String(text) => text.split(',').map(str::to_string).collect(),
            _ => Vec::new(),
        };
        let primary = crate::contacts::normalize_email(&account.email);
        let mut seen: Vec<String> = Vec::new();
        for candidate in raw {
            let address = crate::contacts::normalize_email(&candidate);
            if address.is_empty() || address == primary || seen.contains(&address) {
                continue;
            }
            seen.push(address);
        }
        account.aliases = seen;
    }
    if let Some(v) = patch.get("password").and_then(|v| v.as_str()) {
        if !v.is_empty() {
            account.password = v.to_string();
        }
    }
    if let Some(v) = patch.get("username").and_then(|v| v.as_str()) {
        account.username = v.to_string();
    }
    if let Some(v) = patch.get("transport").and_then(|v| v.as_str()) {
        if ["imap", "pop3", "ews"].contains(&v) {
            account.transport = v.to_string();
        }
    }
    if let Some(v) = patch.get("color").and_then(|v| v.as_str()) {
        account.color = v.to_string();
    }
    state
        .store
        .accounts
        .put(account.clone())
        .map_err(ApiError::from)?;
    // The password / host / proxy may have changed: a pooled IMAP session was
    // authenticated with the old settings and must not serve the next request.
    imap::forget(&account.id);
    Ok(account)
}

pub fn remove(state: &AppState, id: &str) -> ApiResult<()> {
    get(state, id)?;
    imap::forget(id);
    state.store.accounts.delete(id).map_err(ApiError::from)?;
    // Collect every message id first, then delete them in one batch (one file
    // open + one fsync) instead of one tombstone write per message — a large
    // mailbox otherwise spent seconds opening and syncing the jsonl file in a
    // tight loop.
    let messages = state.store.messages_for_account(id);
    let ids: Vec<String> = messages.iter().map(|m| m.id.clone()).collect();
    let _ = state.store.messages.delete_many(&ids);
    let live_messages = state.store.messages.all();
    crate::blob::remove_messages(&state.data_dir, &messages, &live_messages);
    let draft_ids: Vec<String> = state
        .store
        .drafts
        .all()
        .into_iter()
        .filter(|draft| draft.account_id == id)
        .map(|draft| draft.id)
        .collect();
    let _ = state.store.drafts.delete_many(&draft_ids);
    state.store.drafts.compact_now();
    let scheduled_ids: Vec<String> = state
        .store
        .scheduled
        .all()
        .into_iter()
        .filter(|job| job.account_id == id)
        .map(|job| job.id)
        .collect();
    let _ = state.store.scheduled.delete_many(&scheduled_ids);
    state.store.scheduled.compact_now();
    let move_ids: Vec<String> = state
        .store
        .move_jobs
        .all()
        .into_iter()
        .filter(|job| job.account_id == id)
        .map(|job| job.job_id)
        .collect();
    let _ = state.store.move_jobs.delete_many(&move_ids);
    state.store.move_jobs.compact_now();
    // Drop the sync cursors too, so re-adding the same address starts from a
    // clean window instead of resuming another mailbox's UID numbering.
    let cursors: Vec<String> = state
        .store
        .mailbox_state
        .all()
        .into_iter()
        .filter(|row| row.account_id == id)
        .map(|row| row.id)
        .collect();
    let _ = state.store.mailbox_state.delete_many(&cursors);
    Ok(())
}

/// Resolve (and if needed refresh) the credential a transport should use.
pub async fn credential(state: &AppState, account: &Account) -> ApiResult<Credential> {
    let current = state
        .store
        .accounts
        .get(&account.id)
        .ok_or_else(|| ApiError::unauthorized("该邮箱账号已被删除，请重新添加"))?;
    if current.auth != "oauth2" {
        if current.password.is_empty() {
            return Err(ApiError::unauthorized("该账号没有保存密码，请重新填写"));
        }
        return Ok(Credential::Password(current.password));
    }

    // Fast path: cached token still fresh — no network, no lock.
    let tokens = current.oauth.clone().unwrap_or_default();
    if tokens.is_fresh() {
        return Ok(Credential::OAuth(tokens.access_token));
    }

    // Slow path: refresh. Serialise per account so two concurrent callers
    // (IDLE watcher + manual sync) do not both hit the refresh endpoint —
    // rotating refresh tokens (Google, Microsoft) would let the second call
    // invalidate the token the first call just minted.
    let lock = state.refresh_lock(&account.id);
    let _guard = lock.lock().await;

    // Re-read after acquiring the lock: a concurrent caller that won the lock
    // first may have already refreshed and persisted the new token.
    let current = state
        .store
        .accounts
        .get(&account.id)
        .ok_or_else(|| ApiError::unauthorized("该邮箱账号已被删除，请重新添加"))?;
    let tokens = current.oauth.clone().unwrap_or_default();
    if tokens.is_fresh() {
        return Ok(Credential::OAuth(tokens.access_token));
    }

    let Some(refresh_token) = tokens.refresh_token.clone().filter(|t| !t.is_empty()) else {
        return Err(ApiError::unauthorized("登录已过期，请重新授权该账号"));
    };
    let provider = current
        .oauth_provider
        .clone()
        .or_else(|| providers::provider_by_id(&current.provider_id).oauth)
        .ok_or_else(|| ApiError::bad("该账号缺少 OAuth 提供方信息"))?;

    match auth::refresh(&state.http_sensitive(), &provider, &refresh_token).await {
        Ok(fresh) => {
            let write_lock = state.account_write_lock(&account.id);
            let _write_guard = write_lock.lock().await;
            let Some(mut updated) = state.store.accounts.get(&account.id) else {
                return Err(ApiError::unauthorized("该邮箱账号已被删除，请重新添加"));
            };
            if let Some(latest) = &updated.oauth {
                if latest.is_fresh() {
                    return Ok(Credential::OAuth(latest.access_token.clone()));
                }
                if latest.refresh_token.as_deref() != Some(refresh_token.as_str()) {
                    return Err(ApiError::unauthorized("账号授权已更新，请重试连接"));
                }
            }
            if updated.auth != "oauth2" {
                return Err(ApiError::unauthorized("该邮箱账号的登录方式已更改，请重试"));
            }
            updated.oauth = Some(OauthTokens {
                access_token: fresh.access_token.clone(),
                refresh_token: fresh.refresh_token.or(Some(refresh_token)),
                expires_at: fresh.expires_at,
                scope: fresh.scope,
            });
            updated.status = "ok".into();
            updated.status_message.clear();
            let _ = state.store.accounts.put(updated);
            Ok(Credential::OAuth(fresh.access_token))
        }
        Err(err) => {
            let write_lock = state.account_write_lock(&account.id);
            let _write_guard = write_lock.lock().await;
            let Some(mut failed) = state.store.accounts.get(&account.id) else {
                return Err(ApiError::unauthorized("该邮箱账号已被删除，请重新添加"));
            };
            if let Some(latest) = &failed.oauth {
                if latest.is_fresh() {
                    return Ok(Credential::OAuth(latest.access_token.clone()));
                }
                if latest.refresh_token.as_deref() != Some(refresh_token.as_str()) {
                    return Err(ApiError::unauthorized("账号授权已更新，请重试连接"));
                }
            }
            failed.status = "auth-error".into();
            failed.status_message = err.clone();
            let _ = state.store.accounts.put(failed);
            Err(ApiError::unauthorized(format!(
                "刷新令牌失败，请重新登录：{err}"
            )))
        }
    }
}

/// Called from the OAuth callback once tokens and profile are known.
pub async fn upsert_oauth_account(
    state: &AppState,
    provider: &str,
    tokens: OauthTokens,
    profile: Option<Value>,
    fallback_email: Option<&str>,
) -> ApiResult<Account> {
    let _setup = state.account_setup_lock.lock().await;
    let subject = profile
        .as_ref()
        .and_then(|claims| claims.get("sub"))
        .and_then(Value::as_str)
        .filter(|subject| !subject.is_empty())
        .ok_or_else(|| ApiError::bad("OAuth 身份令牌缺少用户标识，无法创建账号"))?;
    let email = profile
        .as_ref()
        .and_then(|p| {
            p.get("email")
                .or_else(|| p.get("preferred_username"))
                .or_else(|| p.get("upn"))
                .and_then(|v| v.as_str())
        })
        .map(str::to_string)
        .or_else(|| fallback_email.map(str::to_string))
        .ok_or_else(|| ApiError::bad("OAuth 未返回邮箱地址，无法创建账号"))?;

    let provider_id = if provider == "google" {
        "gmail"
    } else {
        "microsoft"
    };
    let preset = providers::provider_by_id(provider_id);

    let existing = state.store.accounts.all().into_iter().find(|a| {
        a.auth == "oauth2" && a.email.eq_ignore_ascii_case(&email) && a.provider_id == provider_id
    });
    if existing.as_ref().is_some_and(|account| {
        !account.oauth_subject.is_empty() && account.oauth_subject != subject
    }) {
        return Err(ApiError::bad(
            "此邮箱已绑定到另一个 OAuth 身份。为避免账号混淆，请先确认现有账号身份后再继续。",
        ));
    }
    let sync_lock = existing
        .as_ref()
        .map(|account| state.sync_lock(&account.id));
    let _sync_guard = match &sync_lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };
    let existing = existing.and_then(|account| state.store.accounts.get(&account.id));
    let mut account = existing.unwrap_or_else(|| Account {
        id: new_id("acc_"),
        provider_id: preset.id.clone(),
        email: email.clone(),
        display_name: String::new(),
        auth: "oauth2".into(),
        username: email.clone(),
        password: String::new(),
        oauth: None,
        oauth_provider: preset.oauth.clone(),
        oauth_subject: String::new(),
        imap: preset.imap.clone(),
        smtp: preset.smtp.clone(),
        pop3: preset.pop3.clone(),
        ews: preset.ews.clone(),
        transport: "imap".into(),
        capabilities: preset.capabilities.clone(),
        color: preset.color.clone(),
        signature: String::new(),
        aliases: Vec::new(),
        last_sync_at: None,
        status: "ok".into(),
        status_message: String::new(),
        created_at: now_iso(),
    });

    account.auth = "oauth2".into();
    account.oauth = Some(tokens);
    account.oauth_provider = Some(provider.to_string());
    account.oauth_subject = subject.to_string();
    account.status = "ok".into();
    account.status_message.clear();
    if account.display_name.is_empty() {
        account.display_name = profile
            .as_ref()
            .and_then(|p| p.get("name").and_then(|v| v.as_str()))
            .unwrap_or_else(|| email.split('@').next().unwrap_or("me"))
            .to_string();
    }

    let write_lock = state.account_write_lock(&account.id);
    let _write_guard = write_lock.lock().await;
    state
        .store
        .accounts
        .put(account.clone())
        .map_err(ApiError::from)?;
    Ok(account)
}

/// Human-readable shape of the OAuth redirect. The real port is picked when a
/// sign-in starts (`api::oauth_start` binds a random loopback port), so this is
/// a pattern for display and documentation, never a URL to register verbatim.
///
/// `localhost`, not `127.0.0.1`: the built-in client ids are registered with a
/// loopback redirect on `http://localhost`, and RFC 8252 lets the port vary but
/// not the host. The *path* differs per provider — Google registers
/// `/callback`, Microsoft registers the bare origin — and both vendors compare
/// it exactly (see `api::redirect_path`).
pub const OAUTH_REDIRECT_PATTERN: &str =
    "Google: http://localhost:<随机空闲端口>/callback ｜ Microsoft: http://localhost:<随机空闲端口>";

pub fn oauth_state_summary(_state: &AppState) -> Value {
    json!({
        "redirectUri": OAUTH_REDIRECT_PATTERN,
        "redirectUriDynamic": true,
        "registerHint": "Google 登记 http://localhost/callback；Microsoft 登记 http://localhost（均不带端口）",
        "providers": auth::availability(),
        "note": "内置 Thunderbird 公开客户端通道，开箱即可登录；本地回环端口在授权时随机分配，完成后立即释放。"
    })
}

#[cfg(test)]
mod setup_tests {
    use super::*;

    fn discovered(transport: &str, password: &str) -> Account {
        prepare(
            serde_json::from_value(json!({
                "providerId": "custom",
                "email": "person@example.com",
                "transport": transport,
                "password": password,
                "imapHost": "imap.example.com",
                "pop3Host": "pop.example.com",
                "smtpHost": "smtp.example.com",
                "ewsUrl": "https://exchange.example.com/EWS/Exchange.asmx",
            }))
            .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn discovered_servers_are_limited_to_the_selected_transport() {
        let imap = discovered("imap", "mail-password");
        assert_eq!(imap.imap.host, "imap.example.com");
        assert_eq!(imap.smtp.host, "smtp.example.com");
        assert!(imap.pop3.host.is_empty());
        assert!(imap.ews.url.is_empty());

        let pop3 = discovered("pop3", "mail-password");
        assert_eq!(pop3.pop3.host, "pop.example.com");
        assert_eq!(pop3.smtp.host, "smtp.example.com");
        assert!(pop3.imap.host.is_empty());
        assert!(pop3.ews.url.is_empty());

        let ews = discovered("ews", "exchange-password");
        assert_eq!(
            ews.ews.url,
            "https://exchange.example.com/EWS/Exchange.asmx"
        );
        assert!(ews.imap.host.is_empty());
        assert!(ews.pop3.host.is_empty());
        assert!(ews.smtp.host.is_empty());
    }

    #[tokio::test]
    async fn retry_repairs_the_same_protocol_without_touching_ews() {
        let dir = std::env::temp_dir().join(new_id("mailmuse-account-"));
        let state = AppState::new(dir.clone()).unwrap();
        let mut imap = discovered("imap", "stale-password");
        imap.status = "error".into();
        imap.display_name = "Work".into();
        imap.last_sync_at = Some(now_iso());
        state.store.accounts.put(imap.clone()).unwrap();
        let ews = save_verified(&state, discovered("ews", "exchange-password"))
            .await
            .unwrap();
        let repaired = save_verified(&state, discovered("imap", "mail-password"))
            .await
            .unwrap();

        assert_eq!(state.store.accounts.count(), 2);
        assert_eq!(repaired.id, imap.id);
        assert_eq!(repaired.password, "mail-password");
        assert_eq!(repaired.display_name, "Work");
        assert_eq!(repaired.last_sync_at, imap.last_sync_at);
        assert_eq!(repaired.status, "ok");
        assert_ne!(ews.id, repaired.id);
        assert_eq!(get(&state, &ews.id).unwrap().password, "exchange-password");
        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn credential_uses_latest_saved_secret_and_rejects_deleted_accounts() {
        let dir = std::env::temp_dir().join(new_id("mailmuse-credential-"));
        let state = AppState::new(dir.clone()).unwrap();
        let saved = save_verified(&state, discovered("imap", "old-password"))
            .await
            .unwrap();
        let stale_snapshot = saved.clone();
        let mut patch = serde_json::Map::new();
        patch.insert("password".into(), Value::String("new-password".into()));
        update(&state, &saved.id, Value::Object(patch)).unwrap();

        assert!(matches!(
            credential(&state, &stale_snapshot).await,
            Ok(Credential::Password(password)) if password == "new-password"
        ));
        remove(&state, &saved.id).unwrap();
        assert!(credential(&state, &stale_snapshot).await.is_err());

        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn removing_one_account_keeps_other_mapi_attachment_blobs() {
        let dir = std::env::temp_dir().join(new_id("mailmuse-mapi-blobs-"));
        let state = AppState::new(dir.clone()).unwrap();
        for (id, email) in [("mapi-a", "a@example.com"), ("mapi-b", "b@example.com")] {
            let account: Account = serde_json::from_value(json!({
                "id": id,
                "providerId": "custom",
                "email": email,
                "transport": "mapi"
            }))
            .unwrap();
            state.store.accounts.put(account).unwrap();
        }
        let message = |id: &str, account_id: &str, remote_id: &str, message_id: &str| {
            serde_json::from_value(json!({
                "id": id,
                "accountId": account_id,
                "mailbox": "Inbox",
                "uid": 1,
                "from": {},
                "subject": "MAPI message",
                "date": "2026-12-08T00:00:00Z",
                "messageId": message_id,
                "remoteId": remote_id
            }))
            .unwrap()
        };
        let remote_a = "mapi:entry:mapi-a:entry-a";
        let remote_b = "mapi:entry:mapi-b:entry-b";
        let legacy_a = "mapi-a::MAPI::old-message";
        let legacy_b = "mapi-b::MAPI::old-message";
        state
            .store
            .messages
            .put(message("mapi-a::Inbox::1", "mapi-a", remote_a, legacy_a))
            .unwrap();
        state
            .store
            .messages
            .put(message("mapi-b::Inbox::1", "mapi-b", remote_b, legacy_b))
            .unwrap();
        crate::blob::save_attachment(&dir, remote_a, 0, b"removed account").unwrap();
        crate::blob::save_attachment(&dir, legacy_a, 0, b"removed legacy").unwrap();
        crate::blob::save_attachment(&dir, remote_b, 0, b"live account").unwrap();
        crate::blob::save_attachment(&dir, legacy_b, 0, b"live legacy").unwrap();

        remove(&state, "mapi-a").unwrap();

        assert!(crate::blob::load_attachment(&dir, remote_a, 0).is_none());
        assert!(crate::blob::load_attachment(&dir, legacy_a, 0).is_none());
        assert_eq!(
            crate::blob::load_attachment(&dir, remote_b, 0).unwrap(),
            b"live account"
        );
        assert_eq!(
            crate::blob::load_attachment(&dir, legacy_b, 0).unwrap(),
            b"live legacy"
        );

        drop(state);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
