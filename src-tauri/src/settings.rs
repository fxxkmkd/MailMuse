//! Settings + secrets.
//!
//! Stored at `data/settings.json` (DPAPI-protected secrets on Windows, 0600 on Unix). The public view replaces every
//! secret with `{configured, hint}` so keys never reach the browser — which also
//! means the frontend can round-trip the whole object without wiping them.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/* ------------------------------------------------------------------- shapes */

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Appearance {
    pub theme: String,
    pub density: String,
    pub reading_pane: String,
    pub accent: String,
    pub font_scale: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            theme: "system".into(),
            density: "comfortable".into(),
            reading_pane: "right".into(),
            accent: "#0b57d0".into(),
            font_scale: 1.0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelConfig {
    #[serde(with = "crate::secret")]
    pub api_key: String,
    pub base_url: String,
    pub model: String,
    /// One-shot settings update flag; never persisted or returned to the UI.
    #[serde(default, skip_serializing)]
    pub clear_api_key: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiFeatures {
    pub auto_summary: bool,
    pub extract_tasks: bool,
    pub drafting: bool,
    pub semantic_search: bool,
    pub redact_pii: bool,
    pub max_thread_messages: usize,
    pub auto_sync_minutes: u32,
}

impl Default for AiFeatures {
    fn default() -> Self {
        Self {
            auto_summary: false,
            extract_tasks: true,
            drafting: true,
            semantic_search: true,
            redact_pii: true,
            max_thread_messages: 40,
            auto_sync_minutes: 5,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AiSettings {
    pub active_provider: String,
    pub temperature: f32,
    pub providers: BTreeMap<String, ModelConfig>,
    pub features: AiFeatures,
    /// Consent is scoped to a provider and endpoint so changing either prompts again.
    pub mail_content_consent_provider: String,
    pub mail_content_consent_endpoint: String,
}

impl Default for AiSettings {
    fn default() -> Self {
        let mut providers = BTreeMap::new();
        providers.insert(
            "openai".into(),
            ModelConfig {
                api_key: String::new(),
                base_url: "https://api.openai.com/v1".into(),
                model: "gpt-4o-mini".into(),
                clear_api_key: false,
            },
        );
        providers.insert(
            "anthropic".into(),
            ModelConfig {
                api_key: String::new(),
                base_url: "https://api.anthropic.com".into(),
                model: "claude-3-5-sonnet-latest".into(),
                clear_api_key: false,
            },
        );
        providers.insert(
            "gemini".into(),
            ModelConfig {
                api_key: String::new(),
                base_url: "https://generativelanguage.googleapis.com/v1beta".into(),
                model: "gemini-2.0-flash".into(),
                clear_api_key: false,
            },
        );
        providers.insert(
            "ollama".into(),
            ModelConfig {
                api_key: String::new(),
                base_url: "http://127.0.0.1:11434".into(),
                model: "llama3.1".into(),
                clear_api_key: false,
            },
        );
        providers.insert(
            "compatible".into(),
            ModelConfig {
                api_key: String::new(),
                base_url: "https://api.deepseek.com/v1".into(),
                model: "deepseek-chat".into(),
                clear_api_key: false,
            },
        );
        Self {
            active_provider: "openai".into(),
            temperature: 0.3,
            providers,
            features: AiFeatures::default(),
            mail_content_consent_provider: String::new(),
            mail_content_consent_endpoint: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TranslationKeys {
    #[serde(with = "crate::secret")]
    pub google: String,
    #[serde(with = "crate::secret")]
    pub microsoft: String,
    pub microsoft_region: String,
    #[serde(with = "crate::secret")]
    pub deepl: String,
    pub libretranslate_url: String,
}

impl Default for TranslationKeys {
    fn default() -> Self {
        Self {
            google: String::new(),
            microsoft: String::new(),
            microsoft_region: String::new(),
            deepl: String::new(),
            libretranslate_url: "http://localhost:5000".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TranslationSettings {
    pub provider: String,
    pub target_lang: String,
    pub auto_translate: bool,
    pub keys: TranslationKeys,
    /// Consent is scoped to a provider and endpoint so changing either prompts again.
    pub mail_content_consent_provider: String,
    pub mail_content_consent_endpoint: String,
}

impl Default for TranslationSettings {
    fn default() -> Self {
        Self {
            provider: "edge-free".into(),
            target_lang: "zh-CN".into(),
            auto_translate: false,
            keys: TranslationKeys::default(),
            mail_content_consent_provider: String::new(),
            mail_content_consent_endpoint: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct VoiceSettings {
    pub language: String,
    pub rate: f32,
    pub pitch: f32,
    pub auto_speak: bool,
    pub dictation_language: String,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            language: "zh-CN".into(),
            rate: 1.0,
            pitch: 1.0,
            auto_speak: false,
            dictation_language: "zh-CN".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SyncSettings {
    pub initial_limit: u32,
    pub mark_read_on_open: bool,
    pub fetch_html: bool,
    pub new_mail_sound: bool,
    /// Hold an IDLE connection so new mail shows up without polling.
    pub idle: bool,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self {
            // A first page big enough that a normal mailbox is fully local;
            // anything older arrives through the paging backfill.
            initial_limit: 300,
            mark_read_on_open: true,
            fetch_html: true,
            new_mail_sound: true,
            idle: true,
        }
    }
}

/// OAuth client credentials entered in the settings UI.
///
/// They live here rather than in environment variables because a desktop user
/// installing an MSI has no practical way to set `GOOGLE_CLIENT_ID` for the
/// process the shell starts. `auth.rs` reads this first and falls back to the
/// environment so CI / power users can still inject one.
///
/// A client id is not a secret (it travels in every authorize URL), so the
/// public view returns it verbatim; the secret is masked like any other key.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct OauthSettings {
    pub google_client_id: String,
    #[serde(with = "crate::secret")]
    pub google_client_secret: String,
    pub microsoft_client_id: String,
    #[serde(with = "crate::secret")]
    pub microsoft_client_secret: String,
    /// Require an exact state match even when the user manually pastes an
    /// OAuth callback. The default compatibility mode still relies on PKCE
    /// and the verified ID-token nonce before accepting a code.
    pub strict_state_validation: bool,
}

/// Defaults for the compose window.
///
/// `signature` is plain text: it is turned into HTML at insert time so a pasted
/// `<script>` can never become part of an outgoing message. `format_bar` only
/// remembers whether the rich-text toolbar was open the last time it was used,
/// so the composer looks the same on the next launch.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ComposeSettings {
    pub signature: String,
    pub format_bar: bool,
}

impl Default for ComposeSettings {
    fn default() -> Self {
        Self {
            signature: String::new(),
            format_bar: true,
        }
    }
}

/// Network overrides for every outbound connection the app makes — the HTTP
/// clients (OAuth token exchange, AI, translation, EWS) *and* the raw-TCP mail
/// transports (IMAP, POP3, SMTP) through `mail/transport.rs`.
///
/// Three modes: `system` (default) auto-detects the OS proxy, then the
/// conventional environment variables; `direct` never proxies; `custom` uses
/// the fields entered in the settings UI. This matters because the browser
/// opens the OAuth consent page through the system proxy while an app without
/// proxy support connects directly — and Google's endpoints are unreachable
/// directly from some networks, which used to look like a broken sign-in.
///
/// The proxy password stays in the native settings store and is represented in
/// the browser only by `{configured, hint}`. An empty incoming password keeps
/// the saved value, while an explicit clear flag removes it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NetworkSettings {
    /// `system` | `direct` | `custom`.
    pub mode: String,
    /// Custom mode: `http` (CONNECT) or `socks5h` (remote DNS). Any other
    /// value is treated as `http` by `proxy::custom_spec`.
    pub protocol: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    #[serde(with = "crate::secret")]
    pub password: String,
    /// One-shot UI flag; never persisted or returned to the browser.
    #[serde(default, skip_serializing)]
    pub clear_password: bool,
    /// Legacy single-string form (v0.2.16–0.2.19). Newer settings leave it
    /// empty; [`SettingsStore::load`] migrates a non-empty one into the
    /// structured fields above, and `proxy::parse` still understands it for
    /// environment variables.
    #[serde(with = "crate::secret")]
    pub proxy: String,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            mode: "system".into(),
            protocol: "http".into(),
            host: String::new(),
            port: 0,
            username: String::new(),
            password: String::new(),
            clear_password: false,
            proxy: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Whether MailMuse should launch when the current Windows user signs in.
    pub start_with_system: bool,
    pub appearance: Appearance,
    pub ai: AiSettings,
    pub translation: TranslationSettings,
    pub voice: VoiceSettings,
    pub sync: SyncSettings,
    pub oauth: OauthSettings,
    pub compose: ComposeSettings,
    pub network: NetworkSettings,
    /// Indicates whether privacy-safe defaults have been applied to this file.
    pub privacy_defaults_version: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            start_with_system: false,
            appearance: Appearance::default(),
            ai: AiSettings::default(),
            translation: TranslationSettings::default(),
            voice: VoiceSettings::default(),
            sync: SyncSettings::default(),
            oauth: OauthSettings::default(),
            compose: ComposeSettings::default(),
            network: NetworkSettings::default(),
            privacy_defaults_version: 1,
        }
    }
}

/* --------------------------------------------------------------- persistence */

pub struct SettingsStore {
    path: PathBuf,
    current: Settings,
    /// Present when the existing settings file could not be read safely. Keep
    /// the application usable, but refuse writes so defaults cannot overwrite
    /// the user's encrypted values after a DPAPI failure or corrupt file.
    load_error: Option<String>,
    locked: bool,
}

impl SettingsStore {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("settings.json");
        let (current, migrate_secrets, load_error) = match fs::read_to_string(&path) {
            Ok(raw) => {
                let has_plaintext_secrets = if raw.contains("\"__vault\":\"mailmuse-v1\"") {
                    false
                } else {
                    serde_json::from_str::<Value>(&raw)
                        .is_ok_and(|value| crate::secret::has_plaintext_secrets(&value))
                };
                match decode_settings(&raw) {
                    Ok(settings) => (settings, has_plaintext_secrets, None),
                    Err(error) => {
                        crate::trace::log(&format!(
                            "settings | 读取失败，保留原文件且禁止覆盖: {error}"
                        ));
                        let message = if raw.contains("dpapi:v1:") || raw.contains("mailmuse-v1") {
                            "加密设置无法解密；设置保存已锁定，以免覆盖原数据。请使用匹配的设备凭据或保险库密钥恢复。"
                        } else {
                            "设置文件无法安全读取；设置保存已锁定，以免覆盖原数据。请查看日志。"
                        };
                        (Settings::default(), false, Some(message.to_string()))
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                (Settings::default(), false, None)
            }
            Err(error) => {
                crate::trace::log(&format!(
                    "settings | 读取失败，保留原文件且禁止覆盖: {error}"
                ));
                (
                    Settings::default(),
                    false,
                    Some(
                        "设置文件无法读取；设置保存已锁定，以免覆盖原数据。请检查文件权限。".into(),
                    ),
                )
            }
        };
        let mut store = Self {
            path,
            current: migrate_network(current),
            load_error,
            locked: false,
        };
        if migrate_secrets {
            let _ = store.save(store.current.clone());
        }
        store
    }

    pub fn locked(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join("settings.json"),
            current: Settings::default(),
            load_error: Some("本地保险库尚未解锁".into()),
            locked: true,
        }
    }

    pub fn reload(&mut self) {
        if let Some(dir) = self.path.parent() {
            *self = Self::load(dir);
        }
    }

    pub fn clear_for_lock(&mut self) {
        self.current = Settings::default();
        self.load_error = Some("本地保险库已锁定".into());
        self.locked = true;
    }

    pub fn is_vault_encrypted_on_disk(&self) -> bool {
        fs::read_to_string(&self.path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|value| {
                value
                    .get("__vault")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .as_deref()
            == Some("mailmuse-v1")
    }

    /// A crash in an older release could leave its fixed-name plaintext temp
    /// file behind. Preserve its bytes but seal them before migration succeeds.
    pub fn protect_legacy_temp(&self) -> Result<(), String> {
        let path = self.path.with_extension("json.tmp");
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("无法检查旧设置临时文件：{error}")),
        };
        if !metadata.file_type().is_file() {
            return Err("旧设置临时路径不是普通文件；已保留原路径".into());
        }
        let raw = fs::read(&path).map_err(|error| format!("无法读取旧设置临时文件：{error}"))?;
        let existing = serde_json::from_slice::<Value>(&raw).ok();
        if existing.as_ref().is_some_and(|value| {
            matches!(
                value.get("__vault").and_then(Value::as_str),
                Some("mailmuse-v1" | "mailmuse-temp-v1")
            )
        }) {
            return Ok(());
        }
        let encrypted = crate::vault::encrypt(&raw, b"MailMuse settings temp v1")?;
        use base64::Engine;
        let protected = serde_json::to_vec(&json!({
            "__vault": "mailmuse-temp-v1",
            "payload": base64::engine::general_purpose::STANDARD.encode(encrypted),
        }))
        .map_err(|error| error.to_string())?;
        write_private_atomically(&path, &protected)
            .map_err(|error| format!("无法安全替换旧设置临时文件：{error}"))
    }

    pub fn get(&self) -> &Settings {
        &self.current
    }

    pub fn save(&mut self, incoming: Settings) -> std::io::Result<&Settings> {
        if self.locked || !crate::vault::writes_allowed() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "本地保险库尚未解锁；无法保存设置",
            ));
        }
        if let Some(error) = &self.load_error {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                error.clone(),
            ));
        }
        let mut next = self.merged(incoming);
        for config in next.ai.providers.values() {
            if !config.base_url.trim().is_empty() {
                crate::ai::providers::validate_endpoint_config(&config.base_url).map_err(
                    |error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error.message),
                )?;
            }
        }
        if !next.translation.keys.libretranslate_url.trim().is_empty() {
            crate::ai::providers::validate_endpoint_config(
                &next.translation.keys.libretranslate_url,
            )
            .map_err(|error| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, error.message)
            })?;
        }
        // Requests may only persist consent for the exact current provider and
        // validated endpoint that would receive mail data.
        let ai_provider = next.ai.active_provider.clone();
        if next.ai.mail_content_consent_provider.is_empty() {
            next.ai.mail_content_consent_endpoint.clear();
        } else {
            let ai_config = next
                .ai
                .providers
                .get(&ai_provider)
                .cloned()
                .unwrap_or_default();
            let ai_endpoint = crate::ai::providers::endpoint_for(&ai_config, &ai_provider)
                .map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::InvalidInput, error.message)
                })?;
            if next.ai.mail_content_consent_provider != ai_provider
                || next.ai.mail_content_consent_endpoint != ai_endpoint
            {
                next.ai.mail_content_consent_provider.clear();
                next.ai.mail_content_consent_endpoint.clear();
            }
        }
        if !next.translation.mail_content_consent_provider.is_empty() {
            let translation_endpoint = crate::translate::consent_endpoint(
                &next,
                &next.translation.mail_content_consent_provider,
            );
            match translation_endpoint {
                Ok(endpoint)
                    if next.translation.mail_content_consent_provider
                        == next.translation.provider
                        && next.translation.mail_content_consent_endpoint == endpoint => {}
                _ => {
                    next.translation.mail_content_consent_provider.clear();
                    next.translation.mail_content_consent_endpoint.clear();
                }
            }
        } else {
            next.translation.mail_content_consent_endpoint.clear();
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let plain = serde_json::to_vec_pretty(&next)?;
        let persisted = if crate::vault::has_key() {
            use base64::Engine;
            let encrypted = crate::vault::encrypt(&plain, b"MailMuse settings v1")
                .map_err(std::io::Error::other)?;
            serde_json::to_vec(&json!({
                "__vault": "mailmuse-v1",
                "payload": base64::engine::general_purpose::STANDARD.encode(encrypted),
            }))?
        } else {
            plain
        };
        write_private_atomically(&self.path, &persisted)?;
        self.current = next;
        Ok(&self.current)
    }

    /// Empty secrets in the incoming payload mean "leave what is saved alone".
    fn merged(&self, incoming: Settings) -> Settings {
        let mut next = incoming;
        let old = &self.current;

        for (name, cfg) in next.ai.providers.iter_mut() {
            if cfg.clear_api_key {
                cfg.api_key.clear();
                cfg.clear_api_key = false;
            } else if cfg.api_key.trim().is_empty() {
                if let Some(prev) = old.ai.providers.get(name) {
                    cfg.api_key = prev.api_key.clone();
                }
            }
            if cfg.base_url.trim().is_empty() {
                if let Some(prev) = old.ai.providers.get(name) {
                    cfg.base_url = prev.base_url.clone();
                }
            }
        }
        // providers missing from the payload keep their saved values
        for (name, prev) in old.ai.providers.iter() {
            if !next.ai.providers.contains_key(name) {
                next.ai.providers.insert(name.clone(), prev.clone());
            }
        }
        if next.ai.active_provider.trim().is_empty() {
            next.ai.active_provider = old.ai.active_provider.clone();
        }

        let k = &mut next.translation.keys;
        if k.google.is_empty() {
            k.google = old.translation.keys.google.clone();
        }
        if k.microsoft.is_empty() {
            k.microsoft = old.translation.keys.microsoft.clone();
        }
        if k.microsoft_region.is_empty() {
            k.microsoft_region = old.translation.keys.microsoft_region.clone();
        }
        if k.deepl.is_empty() {
            k.deepl = old.translation.keys.deepl.clone();
        }
        if k.libretranslate_url.is_empty() {
            k.libretranslate_url = old.translation.keys.libretranslate_url.clone();
        }
        if next.translation.target_lang.is_empty() {
            next.translation.target_lang = old.translation.target_lang.clone();
        }
        if next.translation.provider.is_empty() {
            next.translation.provider = old.translation.provider.clone();
        }

        // Client ids are echoed to the UI, so an empty value means the user
        // cleared it on purpose. Secrets are never echoed, so empty keeps the
        // saved one (same rule as the AI keys above).
        if next.oauth.google_client_secret.is_empty() {
            next.oauth.google_client_secret = old.oauth.google_client_secret.clone();
        }
        if next.oauth.microsoft_client_secret.is_empty() {
            next.oauth.microsoft_client_secret = old.oauth.microsoft_client_secret.clone();
        }
        if next.network.clear_password {
            next.network.password.clear();
        } else if next.network.password.is_empty() {
            next.network.password = old.network.password.clone();
        }
        next.network.clear_password = false;
        next
    }

    pub fn public_view(&self) -> Value {
        let s = &self.current;
        let providers: BTreeMap<String, Value> =
            s.ai.providers
                .iter()
                .map(|(name, cfg)| {
                    (
                        name.clone(),
                        json!({
                            "baseUrl": cfg.base_url,
                            "model": cfg.model,
                            "keyConfigured": !cfg.api_key.is_empty(),
                            "keyHint": mask(&cfg.api_key),
                        }),
                    )
                })
                .collect();

        json!({
            "loadError": self.load_error.as_deref(),
            "startWithSystem": s.start_with_system,
            "appearance": s.appearance,
            "ai": {
                "activeProvider": s.ai.active_provider,
                "temperature": s.ai.temperature,
                "mailContentConsentProvider": s.ai.mail_content_consent_provider,
                "mailContentConsentEndpoint": s.ai.mail_content_consent_endpoint,
                "providers": providers,
                "features": s.ai.features,
            },
            "translation": {
                "provider": s.translation.provider,
                "targetLang": s.translation.target_lang,
                "autoTranslate": s.translation.auto_translate,
                "mailContentConsentProvider": s.translation.mail_content_consent_provider,
                "mailContentConsentEndpoint": s.translation.mail_content_consent_endpoint,
                "keys": {
                    "google": secret(&s.translation.keys.google),
                    "microsoft": secret(&s.translation.keys.microsoft),
                    "microsoftRegion": s.translation.keys.microsoft_region,
                    "deepl": secret(&s.translation.keys.deepl),
                    "libretranslateUrl": s.translation.keys.libretranslate_url,
                },
            },
            "voice": s.voice,
            "sync": s.sync,
            "oauth": {
                // Verbatim: a client id is public by design and the form has to
                // show what is saved so it can be edited or cleared.
                "googleClientId": s.oauth.google_client_id,
                "microsoftClientId": s.oauth.microsoft_client_id,
                "googleClientSecret": secret(&s.oauth.google_client_secret),
                "microsoftClientSecret": secret(&s.oauth.microsoft_client_secret),
                "strictStateValidation": s.oauth.strict_state_validation,
            },
            "compose": {
                "signature": s.compose.signature,
                "formatBar": s.compose.format_bar,
            },
            // The proxy password is kept out of the browser process. An empty
            // incoming value means "preserve" in `merged`; the explicit
            // clear flag handles intentional removal.
            "network": {
                "mode": s.network.mode,
                "protocol": s.network.protocol,
                "host": s.network.host,
                "port": s.network.port,
                "username": s.network.username,
                "password": secret_without_hint(&s.network.password),
            },
            "privacyDefaultsVersion": s.privacy_defaults_version,
        })
    }

    pub fn active_model(&self) -> (String, ModelConfig) {
        let name = self.current.ai.active_provider.clone();
        let cfg = self
            .current
            .ai
            .providers
            .get(&name)
            .cloned()
            .unwrap_or_default();
        (name, cfg)
    }
}

fn decode_settings(raw: &str) -> Result<Settings, String> {
    let value: Value = serde_json::from_str(raw).map_err(|error| error.to_string())?;
    if value.get("__vault").and_then(Value::as_str) == Some("mailmuse-v1") {
        use base64::Engine;
        let payload = value
            .get("payload")
            .and_then(Value::as_str)
            .ok_or_else(|| "设置文件中的加密载荷缺失".to_string())?;
        let encrypted = base64::engine::general_purpose::STANDARD
            .decode(payload)
            .map_err(|_| "设置文件中的加密载荷格式无效".to_string())?;
        let plain = crate::vault::decrypt(&encrypted, b"MailMuse settings v1")?;
        let value: Value = serde_json::from_slice(&plain).map_err(|error| error.to_string())?;
        decode_settings_value(value)
    } else {
        decode_settings_value(value)
    }
}

fn decode_settings_value(value: Value) -> Result<Settings, String> {
    let legacy_privacy_defaults = value
        .get("privacyDefaultsVersion")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        < 1;
    let mut settings: Settings =
        serde_json::from_value(value).map_err(|error| error.to_string())?;
    if legacy_privacy_defaults {
        settings.ai.features.auto_summary = false;
        settings.ai.features.redact_pii = true;
        settings.privacy_defaults_version = 1;
    }
    Ok(settings)
}

fn write_private_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(".settings-{}.tmp", crate::util::new_id("s")));
    let write_result = (|| -> std::io::Result<()> {
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    if let Err(error) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

/// Upgrade a v1 `network.proxy` string into the structured fields.
///
/// The single-string form shipped in v0.2.16–0.2.19; a settings.json written
/// by one of those versions must keep working after the update. Detection
/// cannot rely on an empty `mode` — serde's `#[serde(default)]` fills a
/// missing mode with "system" — so the trigger is a non-empty legacy string
/// with no structured host, which a v2 file never has.
fn migrate_network(mut settings: Settings) -> Settings {
    let net = &mut settings.network;
    if net.proxy.trim().is_empty() || !net.host.trim().is_empty() {
        return settings;
    }
    match crate::proxy::parse(&net.proxy) {
        Some(spec) => {
            net.mode = "custom".into();
            net.protocol = match spec.kind {
                crate::proxy::ProxyKind::Http => "http".into(),
                crate::proxy::ProxyKind::Socks5 => "socks5h".into(),
            };
            net.host = spec.host;
            net.port = spec.port;
            if let Some((user, pass)) = spec.auth {
                net.username = user;
                net.password = pass;
            }
        }
        None => {
            // Garbage string: fall back to auto-detect rather than carrying
            // it forward as a "custom" endpoint that never connects.
            net.mode = "system".into();
        }
    }
    net.proxy.clear();
    settings
}

fn mask(secret: &str) -> Option<String> {
    if secret.is_empty() {
        return None;
    }
    let chars: Vec<char> = secret.chars().collect();
    if chars.len() <= 8 {
        return Some("••••".into());
    }
    Some(format!(
        "{}…{}",
        chars[..4].iter().collect::<String>(),
        chars[chars.len() - 4..].iter().collect::<String>()
    ))
}

fn secret(value: &str) -> Value {
    json!({ "configured": !value.is_empty(), "hint": mask(value) })
}

fn secret_without_hint(value: &str) -> Value {
    json!({
        "configured": !value.is_empty(),
        "hint": if value.is_empty() { Value::Null } else { json!("••••") },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn network_defaults_to_follow_the_system() {
        let net = NetworkSettings::default();
        assert_eq!(net.mode, "system");
        assert_eq!(net.protocol, "http");
        assert_eq!(net.port, 0);
    }

    #[test]
    fn startup_is_disabled_by_default_and_exposed_to_the_ui() {
        let store = SettingsStore {
            path: PathBuf::from("unused.json"),
            current: Settings::default(),
            load_error: None,
            locked: false,
        };
        assert!(!store.current.start_with_system);
        assert_eq!(store.public_view()["startWithSystem"], false);
        let mut enabled = store.current.clone();
        enabled.start_with_system = true;
        let loaded: Settings =
            serde_json::from_value(serde_json::to_value(enabled).unwrap()).unwrap();
        assert!(loaded.start_with_system);
    }

    #[test]
    fn edge_translation_is_the_default_provider() {
        assert_eq!(TranslationSettings::default().provider, "edge-free");
    }

    #[test]
    fn legacy_settings_migrate_to_privacy_safe_ai_defaults() {
        let migrated = decode_settings_value(json!({
            "ai": {
                "features": {
                    "autoSummary": true,
                    "redactPii": false
                }
            }
        }))
        .expect("legacy settings");
        assert!(!migrated.ai.features.auto_summary);
        assert!(migrated.ai.features.redact_pii);
        assert_eq!(migrated.privacy_defaults_version, 1);

        let opted_in = decode_settings_value(json!({
            "privacyDefaultsVersion": 1,
            "ai": {
                "features": {
                    "autoSummary": true,
                    "redactPii": false
                }
            }
        }))
        .expect("current settings");
        assert!(opted_in.ai.features.auto_summary);
        assert!(!opted_in.ai.features.redact_pii);
    }

    #[test]
    fn legacy_proxy_string_migrates_into_the_structured_fields() {
        let mut settings: Settings = serde_json::from_value(json!({
            "network": { "proxy": "socks5h://user:pw@proxy.lan:1080" }
        }))
        .expect("v1 settings");
        // serde's `default` fills the missing mode — the trigger is the
        // legacy string, not an empty mode.
        assert_eq!(settings.network.mode, "system");
        assert_eq!(settings.network.host, "");
        settings = migrate_network(settings);

        assert_eq!(settings.network.mode, "custom");
        assert_eq!(settings.network.protocol, "socks5h");
        assert_eq!(settings.network.host, "proxy.lan");
        assert_eq!(settings.network.port, 1080);
        assert_eq!(settings.network.username, "user");
        assert_eq!(settings.network.password, "pw");
        assert_eq!(
            settings.network.proxy, "",
            "the legacy field is cleared once migrated"
        );
    }

    #[test]
    fn garbage_legacy_proxy_falls_back_to_system() {
        let settings: Settings = serde_json::from_value(json!({
            "network": { "proxy": "ftp://nonsense" }
        }))
        .expect("v1 settings");
        let settings = migrate_network(settings);
        assert_eq!(settings.network.mode, "system");
    }

    #[test]
    fn migration_never_touches_structured_settings() {
        let settings: Settings = serde_json::from_value(json!({
            "network": {
                "mode": "custom",
                "protocol": "http",
                "host": "p.lan",
                "port": 3128,
                "username": "",
                "password": "",
                "proxy": "stale-but-ignored"
            }
        }))
        .expect("v2 settings");
        let migrated = migrate_network(settings);
        assert_eq!(migrated.network.host, "p.lan");
        assert_eq!(migrated.network.port, 3128);
    }

    #[test]
    fn public_view_exposes_the_network_block() {
        let mut store = SettingsStore {
            path: std::path::PathBuf::from("unused.json"),
            current: Settings::default(),
            load_error: None,
            locked: false,
        };
        store.current.network = NetworkSettings {
            mode: "custom".into(),
            protocol: "socks5h".into(),
            host: "127.0.0.1".into(),
            port: 7891,
            username: String::new(),
            password: "pw".into(),
            clear_password: false,
            proxy: String::new(),
        };
        let view = store.public_view();
        let network = view
            .get("network")
            .expect("network must reach the UI, or every save wipes it");
        assert_eq!(network["mode"], "custom");
        assert_eq!(network["host"], "127.0.0.1");
        assert_eq!(network["port"], 7891);
        assert_eq!(network["password"]["configured"], true);
        assert_ne!(network["password"], "pw");
    }

    #[test]
    fn oauth_state_validation_defaults_to_standard_and_is_exposed() {
        let legacy: Settings = serde_json::from_value(json!({
            "oauth": { "googleClientId": "client-id" }
        }))
        .expect("settings saved before the state mode existed");
        assert!(!legacy.oauth.strict_state_validation);

        let mut store = SettingsStore {
            path: std::path::PathBuf::from("unused.json"),
            current: legacy,
            load_error: None,
            locked: false,
        };
        assert_eq!(store.public_view()["oauth"]["strictStateValidation"], false);
        store.current.oauth.strict_state_validation = true;
        assert_eq!(store.public_view()["oauth"]["strictStateValidation"], true);
    }

    #[test]
    fn merged_network_settings_preserve_or_clear_saved_password_explicitly() {
        let mut previous = Settings::default();
        previous.network.password = "saved-proxy-secret".into();
        let store = SettingsStore {
            path: PathBuf::from("unused.json"),
            current: previous,
            load_error: None,
            locked: false,
        };
        let incoming: Settings = serde_json::from_value(json!({
            "network": { "mode": "custom", "host": "proxy.lan", "port": 8080 }
        }))
        .unwrap();
        assert_eq!(
            store.merged(incoming).network.password,
            "saved-proxy-secret"
        );

        let clear: Settings = serde_json::from_value(json!({
            "network": { "clearPassword": true }
        }))
        .unwrap();
        assert!(store.merged(clear).network.password.is_empty());
    }

    #[test]
    fn round_trip_preserves_the_password() {
        let raw = json!({
            "network": { "mode": "custom", "protocol": "http", "host": "p.lan",
                         "port": 3128, "username": "u", "password": "s3cret" }
        });
        let settings: Settings = serde_json::from_value(raw).expect("deserialise");
        let back = serde_json::to_value(&settings).expect("serialise");
        #[cfg(windows)]
        {
            let stored = back["network"]["password"].as_str().unwrap();
            assert!(stored.starts_with("dpapi:v1:"));
            assert!(!stored.contains("s3cret"));
            let restored: Settings = serde_json::from_value(back.clone()).expect("reload");
            assert_eq!(restored.network.password, "s3cret");
        }
        #[cfg(not(windows))]
        assert_eq!(back["network"]["password"], "s3cret");
        assert_eq!(back["network"]["mode"], "custom");
    }

    #[test]
    fn model_settings_can_explicitly_clear_a_saved_api_key() {
        let mut previous = Settings::default();
        let openai = previous.ai.providers.get_mut("openai").unwrap();
        openai.api_key = "saved-secret".into();
        openai.model = "old-model".into();
        let store = SettingsStore {
            path: PathBuf::from("unused.json"),
            current: previous,
            load_error: None,
            locked: false,
        };
        let incoming: Settings = serde_json::from_value(json!({
            "ai": {
                "activeProvider": "openai",
                "providers": {
                    "openai": {
                        "apiKey": "",
                        "clearApiKey": true,
                        "baseUrl": "https://api.openai.com/v1",
                        "model": ""
                    }
                }
            }
        }))
        .expect("settings with explicit key clear");

        let merged = store.merged(incoming);
        let config = merged.ai.providers.get("openai").unwrap();
        assert!(config.api_key.is_empty());
        assert!(config.model.is_empty());
        assert!(!config.clear_api_key);
        let persisted = serde_json::to_value(&merged).unwrap();
        assert!(persisted["ai"]["providers"]["openai"]
            .get("clearApiKey")
            .is_none());
    }

    #[cfg(windows)]
    #[test]
    fn loading_legacy_settings_encrypts_secrets_immediately() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-settings-migration-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        fs::write(
            &path,
            r#"{"network":{"mode":"custom","password":"legacy-secret"}}"#,
        )
        .unwrap();

        let loaded = SettingsStore::load(&dir);
        assert_eq!(loaded.current.network.password, "legacy-secret");
        let persisted = fs::read_to_string(&path).unwrap();
        assert!(persisted.contains("dpapi:v1:"));
        assert!(!persisted.contains("legacy-secret"));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_secret_decryption_does_not_overwrite_settings_with_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-settings-decrypt-error-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let original = r#"{"network":{"mode":"custom","host":"proxy.example","password":"dpapi:v1:not-valid"}}"#;
        fs::write(&path, original).unwrap();

        let mut loaded = SettingsStore::load(&dir);
        assert!(loaded.load_error.is_some());
        assert!(loaded.public_view()["loadError"].as_str().is_some());
        assert!(loaded.save(Settings::default()).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn new_mail_sound_defaults_on_and_preserves_an_explicit_off_setting() {
        let previous: Settings =
            serde_json::from_value(json!({ "sync": { "idle": false } })).unwrap();
        assert!(previous.sync.new_mail_sound);

        let current: Settings =
            serde_json::from_value(json!({ "sync": { "newMailSound": false } })).unwrap();
        assert!(!current.sync.new_mail_sound);
        let store = SettingsStore {
            path: std::path::PathBuf::from("unused.json"),
            current,
            load_error: None,
            locked: false,
        };
        assert_eq!(store.public_view()["sync"]["newMailSound"], false);
    }
}
