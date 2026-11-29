//! OAuth2 with PKCE for Google and Microsoft.
//!
//! Public client flow: no client secret is required (both vendors support it),
//! which is the correct shape for a local-first desktop app where a shipped
//! secret is not a secret at all. A secret is used when provided, for web
//! deployments behind a confidential client.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::model::OauthTokens;
use crate::settings::OauthSettings;
use crate::util::{b64url, now_ms};

pub struct OauthClient {
    #[allow(dead_code)]
    pub key: &'static str,
    pub label: &'static str,
    pub auth_url: &'static str,
    pub token_url: &'static str,
    pub scopes: &'static [&'static str],
    pub extra_auth: &'static [(&'static str, &'static str)],
}

pub const GOOGLE: OauthClient = OauthClient {
    key: "google",
    label: "Google",
    auth_url: "https://accounts.google.com/o/oauth2/v2/auth",
    token_url: "https://oauth2.googleapis.com/token",
    scopes: &["openid", "email", "profile", "https://mail.google.com/"],
    extra_auth: &[("access_type", "offline"), ("prompt", "consent"), ("include_granted_scopes", "true")],
};

pub const MICROSOFT: OauthClient = OauthClient {
    key: "microsoft",
    label: "Microsoft",
    auth_url: "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
    token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    scopes: &[
        "offline_access",
        "openid",
        "email",
        "profile",
        "https://outlook.office.com/IMAP.AccessAsUser.All",
        "https://outlook.office.com/SMTP.Send",
        "https://outlook.office.com/Mail.ReadWrite",
    ],
    extra_auth: &[("prompt", "select_account")],
};

pub fn client_for(key: &str) -> Option<&'static OauthClient> {
    match key {
        "google" => Some(&GOOGLE),
        "microsoft" => Some(&MICROSOFT),
        _ => None,
    }
}

fn client_id(key: &str) -> String {
    let saved = saved_credentials();
    let from_settings = if key == "google" {
        saved.google_client_id.clone()
    } else {
        saved.microsoft_client_id.clone()
    };
    if !from_settings.trim().is_empty() {
        return from_settings.trim().to_string();
    }
    let var = if key == "google" { "GOOGLE_CLIENT_ID" } else { "MICROSOFT_CLIENT_ID" };
    std::env::var(var).unwrap_or_default().trim().to_string()
}

fn client_secret(key: &str) -> String {
    let saved = saved_credentials();
    let from_settings = if key == "google" {
        saved.google_client_secret.clone()
    } else {
        saved.microsoft_client_secret.clone()
    };
    if !from_settings.trim().is_empty() {
        return from_settings.trim().to_string();
    }
    let var = if key == "google" { "GOOGLE_CLIENT_SECRET" } else { "MICROSOFT_CLIENT_SECRET" };
    std::env::var(var).unwrap_or_default().trim().to_string()
}

/// Credentials entered in the settings UI, mirrored into a process-wide slot.
///
/// `auth` is reached from the sync/IDLE paths that hold no `AppState`, so the
/// settings would otherwise have to be threaded through every credential
/// lookup. The slot is written on startup and on every settings save.
static SAVED: OnceLock<RwLock<OauthSettings>> = OnceLock::new();

fn slot() -> &'static RwLock<OauthSettings> {
    SAVED.get_or_init(|| RwLock::new(OauthSettings::default()))
}

fn saved_credentials() -> OauthSettings {
    slot().read().map(|g| g.clone()).unwrap_or_default()
}

/// Publish the credentials just saved in settings. Called on startup and after
/// a settings write, so the next sign-in / token refresh sees them at once.
pub fn apply_settings(oauth: &OauthSettings) {
    if let Ok(mut guard) = slot().write() {
        *guard = oauth.clone();
    }
}

/// Is a usable client id known for this provider (settings first, env second)?
pub fn configured(key: &str) -> bool {
    !client_id(key).is_empty()
}

/// Where the id came from, for the "已配置 / 来自环境变量" hint in the UI.
fn source(key: &str) -> &'static str {
    let saved = saved_credentials();
    let from_settings = if key == "google" {
        saved.google_client_id
    } else {
        saved.microsoft_client_id
    };
    if !from_settings.trim().is_empty() {
        "settings"
    } else if std::env::var(if key == "google" { "GOOGLE_CLIENT_ID" } else { "MICROSOFT_CLIENT_ID" })
        .map(|v| !v.trim().is_empty())
        .unwrap_or(false)
    {
        "env"
    } else {
        "none"
    }
}

pub fn availability() -> Value {
    let mut out = serde_json::Map::new();
    for key in ["google", "microsoft"] {
        let id = client_id(key);
        // Char-boundary safe: a user can paste anything into the settings field.
        let hint: String = id.chars().take(8).collect();
        out.insert(
            key.to_string(),
            json!({
                "configured": !id.is_empty(),
                "clientIdHint": if id.is_empty() { Value::Null } else { json!(format!("{hint}…")) },
                "source": source(key),
                "envVar": if key == "google" { "GOOGLE_CLIENT_ID" } else { "MICROSOFT_CLIENT_ID" },
            }),
        );
    }
    Value::Object(out)
}

pub struct AuthRequest {
    pub url: String,
    pub state: String,
    pub verifier: String,
}

pub fn build_auth_request(key: &str, redirect_uri: &str, login_hint: Option<&str>) -> Result<AuthRequest, String> {
    let client = client_for(key).ok_or_else(|| format!("不支持的 OAuth 提供方: {key}"))?;
    let id = client_id(key);
    if id.is_empty() {
        return Err(format!(
            "还没有填写 {} 的 OAuth Client ID：请到「设置 → 账号与协议 → OAuth 一键登录」里填入并保存（也可用环境变量 {} 注入），回调地址登记为 {}",
            client.label,
            if key == "google" { "GOOGLE_CLIENT_ID" } else { "MICROSOFT_CLIENT_ID" },
            redirect_uri
        ));
    }

    let state = b64url(&random_bytes(16));
    let verifier = b64url(&random_bytes(48));
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));

    let mut params: Vec<(String, String)> = vec![
        ("client_id".into(), id),
        ("redirect_uri".into(), redirect_uri.to_string()),
        ("response_type".into(), "code".into()),
        ("scope".into(), client.scopes.join(" ")),
        ("state".into(), state.clone()),
        ("code_challenge".into(), challenge),
        ("code_challenge_method".into(), "S256".into()),
    ];
    for (k, v) in client.extra_auth {
        params.push(((*k).into(), (*v).into()));
    }
    if let Some(hint) = login_hint {
        params.push(("login_hint".into(), hint.to_string()));
    }

    let query = params
        .iter()
        .map(|(k, v)| format!("{}={}", k, percent_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    Ok(AuthRequest { url: format!("{}?{}", client.auth_url, query), state, verifier })
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
    #[serde(default)]
    expires_in: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    id_token: Option<String>,
}

pub async fn exchange_code(
    http: &reqwest::Client,
    key: &str,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<(OauthTokens, Option<Value>), String> {
    let client = client_for(key).ok_or("不支持的 OAuth 提供方")?;
    let secret = client_secret(key);
    let mut form: HashMap<&str, String> = HashMap::new();
    form.insert("client_id", client_id(key));
    form.insert("code", code.to_string());
    form.insert("code_verifier", verifier.to_string());
    form.insert("redirect_uri", redirect_uri.to_string());
    form.insert("grant_type", "authorization_code".into());
    if !secret.is_empty() {
        form.insert("client_secret", secret);
    }

    let res = http
        .post(client.token_url)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("令牌交换请求失败: {e}"))?;
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("令牌交换被拒绝 ({status}): {}", truncate_body(&body)));
    }
    let token: TokenResponse = serde_json::from_str(&body).map_err(|e| format!("令牌响应无法解析: {e}"))?;

    let profile = token.id_token.as_deref().and_then(decode_id_token);
    let tokens = OauthTokens {
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at: now_ms() + (token.expires_in.unwrap_or(3600) - 60) * 1000,
        scope: token.scope.unwrap_or_default(),
    };
    Ok((tokens, profile))
}

pub async fn refresh(http: &reqwest::Client, key: &str, refresh_token: &str) -> Result<OauthTokens, String> {
    let client = client_for(key).ok_or("不支持的 OAuth 提供方")?;
    let secret = client_secret(key);
    let mut form: HashMap<&str, String> = HashMap::new();
    form.insert("client_id", client_id(key));
    form.insert("refresh_token", refresh_token.to_string());
    form.insert("grant_type", "refresh_token".into());
    if !secret.is_empty() {
        form.insert("client_secret", secret);
    }

    let res = http
        .post(client.token_url)
        .form(&form)
        .send()
        .await
        .map_err(|e| format!("刷新令牌请求失败: {e}"))?;
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("刷新令牌失败 ({status}): {}", truncate_body(&body)));
    }
    let token: TokenResponse = serde_json::from_str(&body).map_err(|e| format!("令牌响应无法解析: {e}"))?;
    Ok(OauthTokens {
        access_token: token.access_token,
        refresh_token: token.refresh_token.or_else(|| Some(refresh_token.to_string())),
        expires_at: now_ms() + (token.expires_in.unwrap_or(3600) - 60) * 1000,
        scope: token.scope.unwrap_or_default(),
    })
}

/// Decode a JWT payload (no signature check) to learn who just signed in.
pub fn decode_id_token(id_token: &str) -> Option<Value> {
    let payload = id_token.split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload).ok()?;
    serde_json::from_slice(&decoded).ok()
}

fn random_bytes(n: usize) -> Vec<u8> {
    use rand::RngCore;
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    buf
}

fn percent_encode(value: &str) -> String {
    percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC).to_string()
}

fn truncate_body(body: &str) -> String {
    if body.len() > 300 {
        format!("{}…", &body[..300])
    } else {
        body.to_string()
    }
}
