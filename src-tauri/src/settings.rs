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
            auto_summary: true,
            extract_tasks: true,
            drafting: true,
            semantic_search: true,
            redact_pii: false,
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
}

impl Default for TranslationSettings {
    fn default() -> Self {
        Self {
            provider: "edge-free".into(),
            target_lang: "zh-CN".into(),
            auto_translate: false,
            keys: TranslationKeys::default(),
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
/// The proxy password is echoed back to the UI verbatim: hiding it behind the
/// `{configured, hint}` mask is exactly what broke the first proxy UI — the
/// form round-trips the whole settings object on every save, so a masked value
/// would silently wipe the saved password on an unrelated change. It lives in
/// `settings.json` next to the OAuth secrets.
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
            proxy: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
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
}

/* --------------------------------------------------------------- persistence */

pub struct SettingsStore {
    path: PathBuf,
    current: Settings,
    /// Present when the existing settings file could not be read safely. Keep
    /// the application usable, but refuse writes so defaults cannot overwrite
    /// the user's encrypted values after a DPAPI failure or corrupt file.
    load_error: Option<String>,
}

impl SettingsStore {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("settings.json");
        let (current, migrate_secrets, load_error) = match fs::read_to_string(&path) {
            Ok(raw) => {
                let has_plaintext_secrets = serde_json::from_str::<Value>(&raw)
                    .is_ok_and(|value| crate::secret::has_plaintext_secrets(&value));
                match serde_json::from_str::<Settings>(&raw) {
                    Ok(settings) => (settings, has_plaintext_secrets, None),
                    Err(error) => {
                        crate::trace::log(&format!(
                            "settings | 读取失败，保留原文件且禁止覆盖: {error}"
                        ));
                        let message = if raw.contains("dpapi:v1:") {
                            "加密凭据解密失败；设置保存已锁定，以免覆盖原数据。请使用原 Windows 用户配置文件重新启动。"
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
        };
        if migrate_secrets {
            let _ = store.save(store.current.clone());
        }
        store
    }

    pub fn get(&self) -> &Settings {
        &self.current
    }

    pub fn save(&mut self, incoming: Settings) -> std::io::Result<&Settings> {
        if let Some(error) = &self.load_error {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                error.clone(),
            ));
        }
        self.current = self.merged(incoming);
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        // Write + fsync the temp file before the rename, so a crash between
        // write and rename never leaves a half-written settings.json (the
        // rename itself is atomic on both Windows and Unix).
        {
            use std::io::Write;
            let mut file = fs::File::create(&tmp)?;
            file.write_all(&serde_json::to_vec_pretty(&self.current)?)?;
            file.flush()?;
            let _ = file.sync_all();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&tmp, &self.path)?;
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
                "providers": providers,
                "features": s.ai.features,
            },
            "translation": {
                "provider": s.translation.provider,
                "targetLang": s.translation.target_lang,
                "autoTranslate": s.translation.auto_translate,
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
            },
            "compose": {
                "signature": s.compose.signature,
                "formatBar": s.compose.format_bar,
            },
            // Verbatim, password included: the settings form round-trips the
            // whole object on every save, and a masked value here would wipe
            // the saved password on an unrelated change (see the struct docs).
            "network": {
                "mode": s.network.mode,
                "protocol": s.network.protocol,
                "host": s.network.host,
                "port": s.network.port,
                "username": s.network.username,
                "password": s.network.password,
            },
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
        };
        store.current.network = NetworkSettings {
            mode: "custom".into(),
            protocol: "socks5h".into(),
            host: "127.0.0.1".into(),
            port: 7891,
            username: String::new(),
            password: "pw".into(),
            proxy: String::new(),
        };
        let view = store.public_view();
        let network = view
            .get("network")
            .expect("network must reach the UI, or every save wipes it");
        assert_eq!(network["mode"], "custom");
        assert_eq!(network["host"], "127.0.0.1");
        assert_eq!(network["port"], 7891);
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
        };
        assert_eq!(store.public_view()["sync"]["newMailSound"], false);
    }
}
