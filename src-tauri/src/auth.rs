//! OAuth2 for Google and Microsoft, with two credential channels.
//!
//! **Built-in (the default).** Thunderbird's public desktop client ids are
//! compiled in, so a fresh install signs in by clicking the button — no Cloud
//! console, no Azure app registration. Those ids are registered with a loopback
//! redirect on `http://localhost` (port free to vary), which is why
//! `api::oauth_start` binds a random loopback port and advertises
//! `http://localhost:{port}`.
//!
//! The two registrations differ in the *path*, and both vendors compare it
//! exactly: Google's desktop client is registered with `/callback`, Microsoft's
//! public client with the bare origin. `api::redirect_path` is the single place
//! that knows this — sending Microsoft a `/callback` suffix fails with
//! `invalid_request: The provided value for the input parameter 'redirect_uri'
//! is not valid`. A custom client id must therefore be registered the same way
//! (see the table in README).
//!
//! Thunderbird's Google id is a *desktop* client that still expects its public
//! client secret on the token endpoint; Google rejects the exchange with
//! `invalid_client` when it is missing, so the built-in Google channel always
//! sends it. Microsoft's public client is pure PKCE and takes no secret.
//!
//! **Custom.** A client id saved in settings (or `GOOGLE_CLIENT_ID` /
//! `MICROSOFT_CLIENT_ID`) wins over the built-in one. A custom id runs pure
//! PKCE: the only secret ever sent is one the user typed for their own id, and
//! never the built-in one, which belongs to Thunderbird's registration.
//!
//! A secret shipped in a desktop binary is not a secret — it is a public-client
//! identifier that both vendors treat as such. The flow is PKCE either way, so
//! the code challenge is what actually protects the exchange.

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::model::OauthTokens;
use crate::settings::OauthSettings;
use crate::util::{b64url, now_ms};

/// Thunderbird's public desktop client, so signing in works out of the box.
///
/// These are not this project's credentials and they are not secret (they ship
/// in every Thunderbird build and travel in every authorize URL). They are the
/// only reason a Gmail account can be added without the user first creating a
/// Google Cloud project, which was the single biggest drop-off in the account
/// setup flow. Anyone who prefers their own registration can still set one.
pub const GOOGLE_DEFAULT_CLIENT_ID: &str =
    "406964657835-aq8lmia8j95dhl1a2bvharmfk3t1hgqj.apps.googleusercontent.com";
pub const GOOGLE_DEFAULT_CLIENT_SECRET: &str = "kSmqreRr0qwBWJgbf5Y-PjSU";
pub const MICROSOFT_DEFAULT_CLIENT_ID: &str = "9e5f94bc-e8a4-4e73-b8be-63364c29d753";

pub struct OauthClient {
    pub label: &'static str,
    pub auth_url: &'static str,
    pub token_url: &'static str,
    pub scopes: &'static [&'static str],
    pub extra_auth: &'static [(&'static str, &'static str)],
}

/// Thunderbird's own authorize request sends **only** `login_hint` on top of
/// the mandatory parameters — no `access_type`, no `prompt`, no
/// `include_granted_scopes` (see `OAuth2.sys.mjs` / `OAuth2Module.sys.mjs` in
/// comm-central). We copy that flow but deliberately keep one extra param:
///
/// - `access_type=offline` asks for a refresh token at all. Thunderbird can
///   live without one because it re-runs the whole authorization on
///   `invalid_grant`; this app has no such retry, so an account without a
///   refresh token would die after an hour. aerc reuses this same Thunderbird
///   client with `access_type=offline` and still gets the Gmail scope, so the
///   parameter does not interfere with the consent.
///
/// The remaining differences from Thunderbird used to include
/// `prompt=consent` and the v2 authorize endpoint. Both are gone now, and the
/// field report that motivated the change is the reason: with
/// `prompt=consent` on `/o/oauth2/v2/auth`, Google **silently dropped the
/// restricted `https://mail.google.com/` scope** — the exchange succeeded, the
/// redirect reported only the userinfo scopes, and Gmail's IMAP then rejected
/// the token with `AUTHENTICATIONFAILED`. Thunderbird and aerc both request
/// the Gmail scope through `/o/oauth2/auth` without `prompt` and both get it
/// granted, so the request below matches that proven shape: the legacy
/// endpoint, the scope list with `https://mail.google.com/` first, and no
/// `prompt`.
///
/// `include_granted_scopes` is deprecated by Google, serves no purpose here
/// and is what Thunderbird does not send, so it goes.
pub const GOOGLE: OauthClient = OauthClient {
    label: "Google",
    auth_url: "https://accounts.google.com/o/oauth2/auth",
    token_url: "https://oauth2.googleapis.com/token",
    scopes: &[
        "https://mail.google.com/",
        "openid",
        "https://www.googleapis.com/auth/userinfo.email",
        "https://www.googleapis.com/auth/userinfo.profile",
    ],
    extra_auth: &[("access_type", "offline")],
};

pub const MICROSOFT: OauthClient = OauthClient {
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

/// The id/secret pair actually used for one provider on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    pub id: String,
    pub secret: String,
    /// `true` when the id came from the built-in table rather than the user.
    pub builtin: bool,
}

fn filled(value: &str) -> bool {
    !value.trim().is_empty()
}

/// Resolve the credentials for `key`: user settings, then the environment, then
/// the built-in Thunderbird client. Never empty, so every sign-in path works on
/// a fresh install.
pub fn credentials(key: &str) -> Credentials {
    let saved = saved_credentials();
    let (saved_id, saved_secret, id_var, secret_var) = if key == "google" {
        (
            saved.google_client_id.as_str(),
            saved.google_client_secret.as_str(),
            "GOOGLE_CLIENT_ID",
            "GOOGLE_CLIENT_SECRET",
        )
    } else {
        (
            saved.microsoft_client_id.as_str(),
            saved.microsoft_client_secret.as_str(),
            "MICROSOFT_CLIENT_ID",
            "MICROSOFT_CLIENT_SECRET",
        )
    };
    let env_id = std::env::var(id_var).unwrap_or_default();
    let env_secret = std::env::var(secret_var).unwrap_or_default();

    if filled(saved_id) || filled(&env_id) {
        let id = if filled(saved_id) {
            saved_id.trim()
        } else {
            env_id.trim()
        };
        // Pure PKCE for a custom id. The secret that belongs to the built-in
        // client is never paired with someone else's client id — Google would
        // reject that with `unauthorized_client`. A secret the user typed for
        // their own registration is honoured, because a "Web application" client
        // needs one and this is the only place it can come from.
        let secret = if filled(saved_secret) {
            saved_secret.trim()
        } else {
            env_secret.trim()
        };
        return Credentials {
            id: id.to_string(),
            secret: secret.to_string(),
            builtin: false,
        };
    }

    let (id, secret) = if key == "google" {
        (GOOGLE_DEFAULT_CLIENT_ID, GOOGLE_DEFAULT_CLIENT_SECRET)
    } else {
        (MICROSOFT_DEFAULT_CLIENT_ID, "")
    };
    Credentials {
        id: id.to_string(),
        secret: secret.to_string(),
        builtin: true,
    }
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

/// A client id is always available now (settings → env → built-in), so the
/// login buttons are never disabled. Kept as a function because callers want the
/// capability flag to keep meaning "a sign-in can start right now".
pub fn configured(_key: &str) -> bool {
    true
}

/// Where the id came from, for the hint under the settings fields.
pub fn source(key: &str) -> &'static str {
    let cred = credentials(key);
    if cred.builtin {
        "builtin"
    } else if filled(&saved_credentials_id(key)) {
        "settings"
    } else {
        "env"
    }
}

fn saved_credentials_id(key: &str) -> String {
    let saved = saved_credentials();
    if key == "google" {
        saved.google_client_id
    } else {
        saved.microsoft_client_id
    }
}

pub fn availability() -> Value {
    let mut out = serde_json::Map::new();
    for key in ["google", "microsoft"] {
        let cred = credentials(key);
        // Char-boundary safe: a user can paste anything into the settings field.
        let hint: String = cred.id.chars().take(8).collect();
        out.insert(
            key.to_string(),
            json!({
                // Always true: the built-in channel is the fallback, so nothing
                // in the UI needs to gate on a saved client id any more.
                "configured": true,
                "builtin": cred.builtin,
                "clientId": if cred.builtin { Value::Null } else { json!(cred.id) },
                "clientIdHint": format!("{hint}…"),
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

pub fn build_auth_request(
    key: &str,
    redirect_uri: &str,
    login_hint: Option<&str>,
) -> Result<AuthRequest, String> {
    let client = client_for(key).ok_or_else(|| format!("不支持的 OAuth 提供方: {key}"))?;
    let cred = credentials(key);

    // Alphanumeric only (no `-`/`_`/padding): the same bytes are compared against
    // the query string Google hands back, so keeping the alphabet boring removes
    // one whole class of "state mismatch" reports caused by an encoder
    // disagreement on the way out vs the way in.
    let state = random_alnum(32);
    let verifier = random_alnum(64);
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));

    let mut params: Vec<(String, String)> = vec![
        ("client_id".into(), cred.id),
        ("redirect_uri".into(), redirect_uri.to_string()),
        ("response_type".into(), "code".into()),
        ("scope".into(), client.scopes.join(" ")),
        ("state".into(), state.clone()),
        // Reuse the high-entropy, one-shot state as the OIDC nonce. It is
        // retained only in the in-flight handshake and checked against the
        // signed ID token before its claims can identify an account.
        ("nonce".into(), state.clone()),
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
    Ok(AuthRequest {
        url: format!("{}?{}", client.auth_url, query),
        state,
        verifier,
    })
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
    expected_nonce: &str,
) -> Result<(OauthTokens, Option<Value>), String> {
    let client = client_for(key).ok_or("不支持的 OAuth 提供方")?;
    let cred = credentials(key);
    let mut form: HashMap<&str, String> = HashMap::new();
    form.insert("client_id", cred.id.clone());
    form.insert("code", code.to_string());
    form.insert("code_verifier", verifier.to_string());
    form.insert("redirect_uri", redirect_uri.to_string());
    form.insert("grant_type", "authorization_code".into());
    // The built-in Google client will not exchange a code without its secret;
    // a custom id without one is a plain PKCE exchange.
    if !cred.secret.is_empty() {
        form.insert("client_secret", cred.secret);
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
        return Err(format!(
            "令牌交换被拒绝 ({status}): {}",
            truncate_body(&body)
        ));
    }
    let token: TokenResponse =
        serde_json::from_str(&body).map_err(|e| format!("令牌响应无法解析: {e}"))?;

    let id_token = token
        .id_token
        .as_deref()
        .ok_or_else(|| "OAuth 响应未提供身份令牌，无法验证账号身份".to_string())?;
    let profile = verify_id_token(http, key, &cred.id, expected_nonce, id_token).await?;
    let tokens = OauthTokens {
        access_token: token.access_token,
        refresh_token: token.refresh_token,
        expires_at: now_ms() + (token.expires_in.unwrap_or(3600) - 60) * 1000,
        scope: token.scope.unwrap_or_default(),
    };
    Ok((tokens, Some(profile)))
}

pub async fn refresh(
    http: &reqwest::Client,
    key: &str,
    refresh_token: &str,
) -> Result<OauthTokens, String> {
    let client = client_for(key).ok_or("不支持的 OAuth 提供方")?;
    let cred = credentials(key);
    let mut form: HashMap<&str, String> = HashMap::new();
    form.insert("client_id", cred.id);
    form.insert("refresh_token", refresh_token.to_string());
    form.insert("grant_type", "refresh_token".into());
    if !cred.secret.is_empty() {
        form.insert("client_secret", cred.secret);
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
    let token: TokenResponse =
        serde_json::from_str(&body).map_err(|e| format!("令牌响应无法解析: {e}"))?;
    Ok(OauthTokens {
        access_token: token.access_token,
        refresh_token: token
            .refresh_token
            .or_else(|| Some(refresh_token.to_string())),
        expires_at: now_ms() + (token.expires_in.unwrap_or(3600) - 60) * 1000,
        scope: token.scope.unwrap_or_default(),
    })
}

async fn verify_id_token(
    http: &reqwest::Client,
    provider: &str,
    client_id: &str,
    expected_nonce: &str,
    id_token: &str,
) -> Result<Value, String> {
    let mut segments = id_token.split('.');
    let encoded_header = segments.next().ok_or("身份令牌格式无效")?;
    let encoded_claims = segments.next().ok_or("身份令牌格式无效")?;
    let encoded_signature = segments.next().ok_or("身份令牌格式无效")?;
    if segments.next().is_some() {
        return Err("身份令牌格式无效".into());
    }
    let header = decode_jwt_segment(encoded_header)?;
    let claims = decode_jwt_segment(encoded_claims)?;
    if header.get("alg").and_then(Value::as_str) != Some("RS256")
        || header.get("crit").is_some()
        || header.get("b64").and_then(Value::as_bool) == Some(false)
    {
        return Err("身份令牌签名算法无效".into());
    }
    let kid = header
        .get("kid")
        .and_then(Value::as_str)
        .ok_or("身份令牌缺少签名密钥标识")?;
    let signature = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(encoded_signature)
        .map_err(|_| "身份令牌签名格式无效")?;

    let jwks_url = match provider {
        "google" => "https://www.googleapis.com/oauth2/v3/certs",
        "microsoft" => "https://login.microsoftonline.com/common/discovery/v2.0/keys",
        _ => return Err("不支持的身份令牌签发方".into()),
    };
    let jwks = http
        .get(jwks_url)
        .send()
        .await
        .map_err(|_| "无法获取身份服务的签名密钥".to_string())?
        .error_for_status()
        .map_err(|_| "身份服务签名密钥请求失败".to_string())?
        .json::<Value>()
        .await
        .map_err(|_| "身份服务签名密钥响应无效".to_string())?;
    let keys = jwks
        .get("keys")
        .and_then(Value::as_array)
        .ok_or("身份服务未返回签名密钥")?;
    let jwk = keys
        .iter()
        .find(|key| key.get("kid").and_then(Value::as_str) == Some(kid))
        .ok_or("身份令牌的签名密钥未被身份服务认可")?;
    if jwk.get("kty").and_then(Value::as_str) != Some("RSA")
        || jwk
            .get("use")
            .and_then(Value::as_str)
            .is_some_and(|value| value != "sig")
        || jwk
            .get("alg")
            .and_then(Value::as_str)
            .is_some_and(|value| value != "RS256")
    {
        return Err("身份令牌签名密钥类型无效".into());
    }
    let modulus = jwk
        .get("n")
        .and_then(Value::as_str)
        .ok_or("身份令牌签名密钥无效")?;
    let exponent = jwk
        .get("e")
        .and_then(Value::as_str)
        .ok_or("身份令牌签名密钥无效")?;
    let modulus = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(modulus)
        .map_err(|_| "身份令牌签名密钥无效")?;
    let exponent = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(exponent)
        .map_err(|_| "身份令牌签名密钥无效")?;
    let signing_input = format!("{encoded_header}.{encoded_claims}");
    ring::signature::RsaPublicKeyComponents {
        n: &modulus,
        e: &exponent,
    }
    .verify(
        &ring::signature::RSA_PKCS1_2048_8192_SHA256,
        signing_input.as_bytes(),
        &signature,
    )
    .map_err(|_| "身份令牌签名验证失败".to_string())?;

    validate_id_token_claims(provider, client_id, expected_nonce, &claims)?;
    Ok(claims)
}

fn decode_jwt_segment(segment: &str) -> Result<Value, String> {
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(segment)
        .map_err(|_| "身份令牌格式无效".to_string())?;
    serde_json::from_slice(&decoded).map_err(|_| "身份令牌内容无效".to_string())
}

fn validate_id_token_claims(
    provider: &str,
    client_id: &str,
    expected_nonce: &str,
    claims: &Value,
) -> Result<(), String> {
    let issuer = claims
        .get("iss")
        .and_then(Value::as_str)
        .ok_or("身份令牌缺少签发方")?;
    match provider {
        "google" if issuer != "https://accounts.google.com" && issuer != "accounts.google.com" => {
            return Err("身份令牌签发方不匹配".into());
        }
        "microsoft" => {
            let tenant = claims
                .get("tid")
                .and_then(Value::as_str)
                .ok_or("身份令牌缺少租户标识")?;
            if tenant.is_empty()
                || issuer != format!("https://login.microsoftonline.com/{tenant}/v2.0")
            {
                return Err("身份令牌签发方不匹配".into());
            }
        }
        "google" => {}
        _ => return Err("不支持的身份令牌签发方".into()),
    }

    let audience = claims.get("aud");
    let audience_matches = match audience {
        Some(Value::String(audience)) => audience == client_id,
        Some(Value::Array(audiences)) => audiences
            .iter()
            .any(|value| value.as_str() == Some(client_id)),
        _ => false,
    };
    let multiple_audiences = audience
        .and_then(Value::as_array)
        .is_some_and(|audiences| audiences.len() > 1);
    let authorized_party_matches = claims.get("azp").map_or(true, |authorized_party| {
        authorized_party.as_str() == Some(client_id)
    });
    if !audience_matches
        || (multiple_audiences && claims.get("azp").and_then(Value::as_str).is_none())
        || !authorized_party_matches
    {
        return Err("身份令牌接收方不匹配".into());
    }
    if claims.get("nonce").and_then(Value::as_str) != Some(expected_nonce) {
        return Err("身份令牌 nonce 与当前登录请求不匹配".into());
    }

    let now = crate::util::now_ms() / 1000;
    let expires = claims
        .get("exp")
        .and_then(Value::as_i64)
        .ok_or("身份令牌缺少有效期")?;
    let issued = claims
        .get("iat")
        .and_then(Value::as_i64)
        .ok_or("身份令牌缺少签发时间")?;
    if expires <= now || issued > now + 300 {
        return Err("身份令牌已过期或尚未生效".into());
    }
    if claims
        .get("nbf")
        .and_then(Value::as_i64)
        .is_some_and(|not_before| not_before > now + 300)
    {
        return Err("身份令牌尚未生效".into());
    }
    if claims
        .get("sub")
        .and_then(Value::as_str)
        .map_or(true, str::is_empty)
    {
        return Err("身份令牌缺少用户标识".into());
    }

    let email = claims
        .get("email")
        .and_then(Value::as_str)
        .or_else(|| claims.get("preferred_username").and_then(Value::as_str))
        .or_else(|| claims.get("upn").and_then(Value::as_str));
    if email.map_or(true, str::is_empty) {
        return Err("OAuth 未返回邮箱地址，无法创建账号".into());
    }
    if provider == "google" && claims.get("email_verified") != Some(&Value::Bool(true)) {
        return Err("Google 未验证该邮箱地址，无法创建账号".into());
    }
    Ok(())
}

/// A random alphanumeric string of `len` characters (A–Z, a–z, 0–9).
///
/// Used for both `state` and `code_verifier`: 32 and 64 characters give 190 and
/// 381 bits, far past what RFC 7636 asks for, and the alphabet needs no escaping
/// in a query string — so what is sent is byte-identical to what is compared.
fn random_alnum(len: usize) -> String {
    use rand::Rng;
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::thread_rng();
    (0..len)
        .map(|_| ALPHABET[rng.gen_range(0..ALPHABET.len())] as char)
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;

    /// These assertions share the process-wide credential slot, so they live in
    /// one test that always restores the default on the way out.
    #[test]
    fn builtin_google_keeps_its_secret_and_custom_ids_do_not() {
        apply_settings(&OauthSettings::default());

        let google = credentials("google");
        assert!(
            google.builtin,
            "a fresh install must fall back to the built-in id"
        );
        assert_eq!(google.id, GOOGLE_DEFAULT_CLIENT_ID);
        assert_eq!(
            google.secret, GOOGLE_DEFAULT_CLIENT_SECRET,
            "Google refuses the code exchange for this client without its secret"
        );

        let ms = credentials("microsoft");
        assert!(ms.builtin);
        assert_eq!(ms.id, MICROSOFT_DEFAULT_CLIENT_ID);
        assert!(
            ms.secret.is_empty(),
            "the Microsoft public client is pure PKCE"
        );

        // A custom id wins, and never inherits Thunderbird's secret.
        let mut custom = OauthSettings {
            google_client_id: "mine.apps.googleusercontent.com".into(),
            ..Default::default()
        };
        apply_settings(&custom);
        assert_eq!(credentials("google").id, "mine.apps.googleusercontent.com");
        assert_eq!(credentials("google").secret, "");
        assert!(!credentials("google").builtin);
        assert_eq!(source("google"), "settings");

        // A secret typed for that custom id is honoured (confidential client).
        custom.google_client_secret = "my-own-secret".into();
        apply_settings(&custom);
        assert_eq!(credentials("google").secret, "my-own-secret");

        apply_settings(&OauthSettings::default());
        assert!(
            credentials("google").builtin,
            "slot must be restored for other tests"
        );
        assert_eq!(source("google"), "builtin");
    }

    #[test]
    fn state_and_verifier_are_plain_alphanumeric() {
        let request = build_auth_request("google", "http://localhost:4567/callback", None)
            .expect("built-in client");
        assert!(
            request.state.chars().all(|c| c.is_ascii_alphanumeric()),
            "state: {}",
            request.state
        );
        assert!(request.verifier.chars().all(|c| c.is_ascii_alphanumeric()));
        assert!(request.state.len() >= 16);
        // RFC 7636 requires 43–128 characters for the verifier.
        assert!(request.verifier.len() >= 43 && request.verifier.len() <= 128);
        // The redirect must survive encoding and reach the provider unchanged.
        assert!(request
            .url
            .contains("redirect_uri=http%3A%2F%2Flocalhost%3A4567%2Fcallback"));
        assert!(request.url.contains("code_challenge_method=S256"));
        assert!(request.url.contains(&format!("nonce={}", request.state)));
    }

    /// v0.2.19's field report: with `prompt=consent` on the v2 endpoint, Google
    /// granted the userinfo scopes but silently dropped the restricted Gmail
    /// scope, so the account could sign in yet never read mail. Thunderbird and
    /// aerc both get the Gmail scope granted from this same client through the
    /// legacy endpoint without `prompt` — this pins that proven shape.
    #[test]
    fn google_authorize_matches_the_shape_that_gets_the_gmail_scope_granted() {
        assert!(GOOGLE
            .auth_url
            .starts_with("https://accounts.google.com/o/oauth2/auth"));
        assert_eq!(GOOGLE.scopes.first(), Some(&"https://mail.google.com/"));
        assert!(GOOGLE.scopes.contains(&"openid"));
        assert!(GOOGLE
            .scopes
            .iter()
            .any(|s| s.ends_with("/auth/userinfo.email")));
        assert!(
            GOOGLE.extra_auth.iter().all(|(k, _)| *k != "prompt"),
            "prompt must stay out of the request: it is the only remaining suspect for the silent scope drop"
        );
        let request = build_auth_request("google", "http://localhost:4567/callback", None)
            .expect("built-in client");
        assert!(!request.url.contains("prompt="));
    }

    #[test]
    fn scopes_cover_imap_and_smtp_for_both_providers() {
        assert!(GOOGLE.scopes.contains(&"https://mail.google.com/"));
        for scope in [
            "offline_access",
            "https://outlook.office.com/IMAP.AccessAsUser.All",
            "https://outlook.office.com/SMTP.Send",
        ] {
            assert!(MICROSOFT.scopes.contains(&scope), "missing {scope}");
        }
    }

    fn google_claims() -> Value {
        let now = crate::util::now_ms() / 1000;
        json!({
            "iss": "https://accounts.google.com",
            "aud": "test-client-id",
            "sub": "subject-123",
            "email": "person@example.com",
            "email_verified": true,
            "nonce": "expected-nonce",
            "iat": now,
            "exp": now + 3600,
        })
    }

    #[test]
    fn id_token_claims_require_trusted_issuer_audience_nonce_and_verified_email() {
        let claims = google_claims();
        assert!(
            validate_id_token_claims("google", "test-client-id", "expected-nonce", &claims).is_ok()
        );

        let mut wrong_audience = claims.clone();
        wrong_audience["aud"] = json!("attacker-client-id");
        assert!(validate_id_token_claims(
            "google",
            "test-client-id",
            "expected-nonce",
            &wrong_audience
        )
        .is_err());

        let mut wrong_nonce = claims.clone();
        wrong_nonce["nonce"] = json!("another-login");
        assert!(validate_id_token_claims(
            "google",
            "test-client-id",
            "expected-nonce",
            &wrong_nonce
        )
        .is_err());

        let mut unverified_email = claims.clone();
        unverified_email["email_verified"] = json!(false);
        assert!(validate_id_token_claims(
            "google",
            "test-client-id",
            "expected-nonce",
            &unverified_email
        )
        .is_err());

        let mut expired = claims.clone();
        expired["exp"] = json!(crate::util::now_ms() / 1000 - 1);
        assert!(
            validate_id_token_claims("google", "test-client-id", "expected-nonce", &expired)
                .is_err()
        );

        let mut wrong_issuer = claims;
        wrong_issuer["iss"] = json!("https://attacker.example");
        assert!(validate_id_token_claims(
            "google",
            "test-client-id",
            "expected-nonce",
            &wrong_issuer
        )
        .is_err());
    }

    #[test]
    fn two_requests_never_share_a_state() {
        let a = build_auth_request("google", "http://localhost:1/callback", None).unwrap();
        let b = build_auth_request("google", "http://localhost:1/callback", None).unwrap();
        assert_ne!(a.state, b.state);
        assert_ne!(a.verifier, b.verifier);
    }
}
