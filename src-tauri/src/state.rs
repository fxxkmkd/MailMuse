//! Process-wide state: settings, storage, HTTP client.
//!
//! In the Tauri build there is no long-lived HTTP server, so `base_url` and the
//! static `web_dir` are gone. The OAuth `state` and PKCE verifier deliberately
//! live nowhere in here: they are arguments of the one callback task that owns
//! them (`api::oauth_start`), so a second sign-in — or a stale entry from five
//! minutes ago — can never invalidate a live one. Real-time push to the UI goes
//! through `AppHandle::emit` instead of an SSE stream, but the internal broadcast
//! channel is kept so IDLE watchers and sync tasks can fan out one event to
//! every interested listener without each holding an `AppHandle`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use crate::settings::SettingsStore;
use crate::store::Store;

pub struct AppState {
    pub data_dir: PathBuf,
    pub settings: RwLock<SettingsStore>,
    pub store: Store,
    pub http: reqwest::Client,
    pub started_at: Instant,
    /// Internal event bus. IDLE/sync publish here; a forwarder in `lib.rs`
    /// drains it and re-emits onto the Tauri `AppHandle` so the webview gets
    /// `mail:new_message` / `mail:sync` events.
    pub events: tokio::sync::broadcast::Sender<serde_json::Value>,
    /// Accounts that already have an IDLE watcher running.
    pub idle_accounts: Mutex<HashSet<String>>,
    /// One mutex per account id, serialising OAuth token refresh. Without this,
    /// two concurrent requests that both find the access token expired would
    /// each call the provider's refresh endpoint; providers that rotate the
    /// refresh token (Google, Microsoft) then invalidate the new token on the
    /// second call, locking the account out until re-login. Uses a tokio mutex
    /// so the guard can be held across the async `auth::refresh` call.
    pub refresh_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl AppState {
    pub fn new(data_dir: PathBuf) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&data_dir)?;
        let settings = SettingsStore::load(&data_dir);
        // Publish the OAuth client ids saved in settings before anything can
        // start a sign-in or refresh a token.
        crate::auth::apply_settings(&settings.get().oauth);
        let store = Store::open(data_dir.clone());
        let http = reqwest::Client::builder()
            .user_agent("MailMuse/0.1 (+https://github.com/your-org/mailmuse)")
            .timeout(std::time::Duration::from_secs(120))
            .build()?;
        let (events, _) = tokio::sync::broadcast::channel(128);
        Ok(Self {
            data_dir,
            settings: RwLock::new(settings),
            store,
            http,
            started_at: Instant::now(),
            events,
            idle_accounts: Mutex::new(HashSet::new()),
            refresh_locks: Mutex::new(HashMap::new()),
        })
    }

    /// Acquire (or lazily create) the per-account mutex that serialises OAuth
    /// token refresh. Returns a clone of the `Arc` so the lock can be held
    /// across an `.await` without borrowing `self`.
    pub fn refresh_lock(&self, account_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.refresh_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(account_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}
