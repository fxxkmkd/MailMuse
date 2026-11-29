//! Settings + secrets.
//!
//! Stored at `data/settings.json` (0600 on unix). The public view replaces every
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
    pub api_key: String,
    pub base_url: String,
    pub model: String,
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
            },
        );
        providers.insert(
            "anthropic".into(),
            ModelConfig {
                api_key: String::new(),
                base_url: "https://api.anthropic.com".into(),
                model: "claude-3-5-sonnet-latest".into(),
            },
        );
        providers.insert(
            "gemini".into(),
            ModelConfig {
                api_key: String::new(),
                base_url: "https://generativelanguage.googleapis.com/v1beta".into(),
                model: "gemini-2.0-flash".into(),
            },
        );
        providers.insert(
            "ollama".into(),
            ModelConfig {
                api_key: String::new(),
                base_url: "http://127.0.0.1:11434".into(),
                model: "llama3.1".into(),
            },
        );
        providers.insert(
            "compatible".into(),
            ModelConfig {
                api_key: String::new(),
                base_url: "https://api.deepseek.com/v1".into(),
                model: "deepseek-chat".into(),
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
    pub google: String,
    pub microsoft: String,
    pub microsoft_region: String,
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
            provider: "google-free".into(),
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
    /// Hold an IDLE connection so new mail shows up without polling.
    pub idle: bool,
}

impl Default for SyncSettings {
    fn default() -> Self {
        Self { initial_limit: 120, mark_read_on_open: true, fetch_html: true, idle: true }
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
    pub google_client_secret: String,
    pub microsoft_client_id: String,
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
        Self { signature: String::new(), format_bar: true }
    }
}

/// Network overrides for every HTTP client the app builds.
///
/// `proxy` accepts `http(s)://host:port`, `socks5(h)://host:port` or a bare
/// `host:port` (`proxy::parse` for the exact grammar). Empty means
/// "auto-detect": the OS-configured proxy first, then the conventional
/// environment variables. This matters because the browser opens the OAuth
/// consent page through the system proxy while an app without proxy support
/// connects directly — and Google's endpoints are unreachable directly from
/// some networks, which used to look like a broken sign-in.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NetworkSettings {
    pub proxy: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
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
}

impl SettingsStore {
    pub fn load(data_dir: &Path) -> Self {
        let path = data_dir.join("settings.json");
        let current = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Settings>(&raw).ok())
            .unwrap_or_default();
        Self { path, current }
    }

    pub fn get(&self) -> &Settings {
        &self.current
    }

    pub fn save(&mut self, incoming: Settings) -> std::io::Result<&Settings> {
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
            if cfg.api_key.trim().is_empty() {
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
        let providers: BTreeMap<String, Value> = s
            .ai
            .providers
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
