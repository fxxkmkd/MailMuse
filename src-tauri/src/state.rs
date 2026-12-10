//! Process-wide state: settings, storage, redirect-disabled HTTP client.
//!
//! In the Tauri build there is no long-lived HTTP server, so `base_url` and the
//! static `web_dir` are gone. Real-time push to the UI goes through
//! `AppHandle::emit` instead of an SSE stream, but the internal broadcast
//! channel is kept so IDLE watchers and sync tasks can fan out one event to
//! every interested listener without each holding an `AppHandle`.
//!
//! The one piece of sign-in data that does live here is [`PendingOauth`]: the
//! loopback task and the "paste the callback URL" command are two ways into the
//! same handshake, and the paste box has no way to learn the PKCE verifier from
//! a closed-over argument. It is one slot, replaced on every new `oauth_start`,
//! so a stale sign-in can never shadow a live one — and it is claimed exactly
//! once, so the two paths cannot both exchange the same code.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::settings::SettingsStore;
use crate::store::Store;

pub struct AppState {
    pub data_dir: PathBuf,
    pub vault: crate::vault::VaultController,
    vault_migration_error: RwLock<Option<String>>,
    pub settings: RwLock<SettingsStore>,
    pub store: Store,
    /// General HTTP client for endpoints that explicitly permit redirects.
    /// Mail content, credentials and API keys must use the sensitive client.
    pub http_client: RwLock<reqwest::Client>,
    /// Mail/API requests carry message text or API keys and must never follow
    /// redirects to an unconsented destination.
    sensitive_http_client: RwLock<reqwest::Client>,
    pub started_at: Instant,
    /// Internal event bus. IDLE/sync publish here; a forwarder in `lib.rs`
    /// drains it and re-emits onto the Tauri `AppHandle` so the webview gets
    /// `mail:new_message` / `mail:sync` events.
    pub events: tokio::sync::broadcast::Sender<serde_json::Value>,
    /// Accounts that already have an IDLE watcher running.
    pub idle_accounts: Mutex<HashSet<String>>,
    /// Cancellation handles for IMAP IDLE watchers, including the live socket
    /// clone so account removal can close a blocked read immediately.
    pub idle_stops: Mutex<HashMap<String, Arc<crate::mail::idle::IdleStop>>>,
    /// Accounts with an IMAP body-enrichment worker queued or running. Pending
    /// rows are durable in the store and are requeued on startup.
    pub imap_body_accounts: Mutex<HashSet<String>>,
    /// Accounts whose pre-fix oversized-message stubs have been retried during
    /// this process lifetime.
    pub imap_legacy_body_rechecks: Mutex<HashSet<String>>,
    /// Global cap on concurrent background MIME downloads across accounts.
    pub imap_body_permits: Arc<tokio::sync::Semaphore>,
    /// EWS streaming watchers, one per account, holding the cancel signal.
    /// Separate from `idle_accounts` because a watcher also has to be *stopped*
    /// on delete / transport change, which a `HashSet` cannot express.
    pub ews_push: Mutex<HashMap<String, Arc<crate::mail::ews_push::PushStop>>>,
    /// Background pollers, keyed by account so repeated setup/unlock calls do
    /// not start duplicate network loops for the same mailbox.
    pub poll_tasks: Mutex<HashMap<String, Arc<crate::mail::poll::PollStop>>>,
    /// Accounts whose EWS streaming subscription is currently established.
    /// The poller reads this to fall back to its normal cadence when streaming
    /// is unavailable (an on-prem server that refuses `Subscribe`), and to a
    /// one-minute safety cadence when it is.
    streaming_live: Mutex<HashSet<String>>,
    /// One mutex per account id, serialising OAuth token refresh. Without this,
    /// two concurrent requests that both find the access token expired would
    /// each call the provider's refresh endpoint; providers that rotate the
    /// refresh token (Google, Microsoft) then invalidate the new token on the
    /// second call, locking the account out until re-login. Uses a tokio mutex
    /// so the guard can be held across the async `auth::refresh` call.
    pub refresh_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// One mutex per account id, serialising mailbox syncs: a background
    /// poll and a manual "立即同步" must not interleave persist() on the same
    /// account (the last writer would resurrect stale flags). Same pattern as
    /// `refresh_locks` — tokio mutexes, held across awaits.
    pub sync_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Serializes read-modify-write updates to one account row. Sync status and
    /// OAuth refreshes must merge into the latest row so neither can restore a
    /// stale credential or overwrite settings edited by the user.
    pub account_write_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Accounts being removed. Used to reject new syncs, discard late results,
    /// and suppress notifications while deletion drains in-flight work.
    removing_accounts: Mutex<HashSet<String>>,
    /// Watch channel per account so syncs waiting for the per-account lock,
    /// and async network requests already in flight, can observe removal
    /// immediately instead of starting or applying stale work afterward.
    account_removal_signals: Mutex<HashMap<String, tokio::sync::watch::Sender<bool>>>,
    /// Serializes saving verified password accounts so concurrent adds reuse
    /// the same record for the same provider, address and protocol.
    pub account_setup_lock: tokio::sync::Mutex<()>,
    /// Whether the main window is in the foreground. The adaptive poller runs
    /// 20 s intervals while the user is actively looking (and right after a
    /// send), 45 s while the app sits in the tray.
    pub foreground: std::sync::atomic::AtomicBool,
    /// Prevent overlapping focus-triggered catch-up passes from queueing
    /// redundant per-account syncs behind a live push/manual refresh.
    pub focus_sync_running: AtomicBool,
    /// Collapse focus events received during a catch-up into one follow-up pass.
    pub focus_sync_pending: AtomicBool,
    /// Locale selected by the web UI, shared with native notifications and tray UI.
    ui_language: AtomicU8,
    /// When the last mail was sent. For three minutes afterwards the poller
    /// keeps the fast cadence: replies tend to come in a burst.
    pub last_send_at: Mutex<Option<Instant>>,
    /// When each non-inbox folder (key `account\u{1}folder`) was last pulled on
    /// demand. The background pipeline only pushes INBOX; the sidebar's
    /// 垃圾邮件/已发送/… rows are fetched the first time someone opens them,
    /// and the timestamp keeps a burst of list queries (search keystrokes,
    /// badge refreshes) down to one IMAP round-trip per window.
    folder_sync: Mutex<HashMap<String, Instant>>,
    /// One-time capability set populated only by native OS drag-drop events.
    /// The file-read command rejects arbitrary paths supplied by webview JS.
    dropped_files: Mutex<HashMap<PathBuf, Instant>>,
    /// The sign-in currently waiting for a code — at most one.
    pending_oauth: Mutex<Option<Arc<PendingOauth>>>,
    /// Cloud half of folder moves. A 删除 / 归档 / 移动 command commits the new
    /// folder locally and returns; this queue drains the IMAP/EWS write behind
    /// it, per account and in order. See [`crate::move_queue`].
    pub moves: crate::move_queue::MoveQueue,
    /// Serializes scheduled-mail state transitions with user cancellation.
    pub scheduled_lock: tokio::sync::Mutex<()>,
    pub scheduler_started: AtomicBool,
}

/// Which door a code came through.
///
/// Recorded on the pending sign-in because the two paths have to behave
/// differently afterwards: whoever claims the exchange reports it to the UI, and
/// the loser must stay silent instead of turning a success into an error toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInPath {
    /// The browser delivered the redirect to the loopback listener.
    Loopback,
    /// The user pasted the callback URL into the app.
    Manual,
}

impl SignInPath {
    fn code(self) -> u8 {
        match self {
            Self::Loopback => 1,
            Self::Manual => 2,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::Loopback),
            2 => Some(Self::Manual),
            _ => None,
        }
    }
}

/// One sign-in in flight: everything the code exchange needs, plus a way to stop
/// the listener.
///
/// It has to be shared (`Arc`) because three places touch it: the loopback task
/// that is still holding the port, the paste command, and the cleanup that
/// forgets it. `claim` makes the exchange a single-owner operation — a user who
/// pastes the URL while the browser is also delivering it would otherwise create
/// two accounts from one code, and the provider rejects the second exchange with
/// an opaque `invalid_grant`.
pub struct PendingOauth {
    pub provider: String,
    /// The `state` minted for this authorize request, and only this one.
    pub state: String,
    /// The PKCE verifier matching the `code_challenge` that was sent.
    pub verifier: String,
    /// Byte-identical to the `redirect_uri` in the authorize request; Entra
    /// compares the whole string and rejects any drift.
    pub redirect_uri: String,
    /// The state-validation policy selected when this sign-in started. Both
    /// callback paths use this snapshot for the lifetime of this handshake.
    pub strict_state_validation: bool,
    pub created_at: Instant,
    /// 0 = unclaimed, 1 = loopback, 2 = paste box.
    owner: AtomicU8,
    /// Wakes the loopback task so it drops the port instead of waiting out the
    /// remaining budget.
    finish: tokio::sync::Notify,
}

impl PendingOauth {
    pub fn new(
        provider: impl Into<String>,
        state: impl Into<String>,
        verifier: impl Into<String>,
        redirect_uri: impl Into<String>,
        strict_state_validation: bool,
    ) -> Self {
        Self {
            provider: provider.into(),
            state: state.into(),
            verifier: verifier.into(),
            redirect_uri: redirect_uri.into(),
            strict_state_validation,
            created_at: Instant::now(),
            owner: AtomicU8::new(0),
            finish: tokio::sync::Notify::new(),
        }
    }

    /// Become the one path allowed to exchange the code.
    ///
    /// `compare_exchange` rather than a plain store: exactly one caller wins,
    /// even when the browser redirect and a paste land in the same millisecond.
    pub fn claim(&self, path: SignInPath) -> bool {
        self.owner
            .compare_exchange(0, path.code(), Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Who claimed the exchange, if anyone.
    pub fn owner(&self) -> Option<SignInPath> {
        SignInPath::from_code(self.owner.load(Ordering::Acquire))
    }

    /// Whether this sign-in is older than the listener's own budget, i.e. the
    /// port is gone and a pasted URL can no longer be traded for a token.
    pub fn expired(&self, budget: Duration) -> bool {
        self.created_at.elapsed() > budget
    }

    /// Wait until either path finishes the sign-in.
    ///
    /// Cancel-safe: `Notify` stores one permit, so a completion that happens
    /// between two loops is still observed.
    pub async fn finished(&self) {
        self.finish.notified().await;
    }

    /// Tell the loopback task to stop: the sign-in is done elsewhere.
    pub fn complete_elsewhere(&self) {
        self.finish.notify_one();
    }
}

impl AppState {
    pub fn new(data_dir: PathBuf) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&data_dir)?;
        crate::trace::init(&data_dir);
        crate::api::cleanup_attachment_temps_at_startup();
        let vault = crate::vault::VaultController::load(&data_dir);
        let is_unlocked = vault.is_unlocked();
        let setup_required = vault.status() == crate::vault::VaultStatus::SetupRequired;
        let mut settings = if is_unlocked || setup_required {
            SettingsStore::load(&data_dir)
        } else {
            SettingsStore::locked(&data_dir)
        };
        // Publish the OAuth client ids saved in settings before anything can
        // start a sign-in or refresh a token.
        if is_unlocked || setup_required {
            crate::auth::apply_settings(&settings.get().oauth);
        }
        let store = if is_unlocked || setup_required {
            Store::open(data_dir.clone())
        } else {
            Store::empty(data_dir.clone())
        };
        let vault_migration_error = if is_unlocked {
            match migrate_local_data(&store, &data_dir, &mut settings) {
                Ok(()) => None,
                Err(error) => {
                    crate::trace::log(&format!("vault | migration incomplete: {error}"));
                    Some(error)
                }
            }
        } else {
            None
        };
        // Fold the duplicate rows older builds left behind: Gmail serves one
        // message through INBOX, every label folder and All Mail, and storing
        // folder+UID as identity wrote it once per folder. Idempotent and a
        // no-op on a clean profile.
        let folded = if is_unlocked {
            crate::store::dedupe_messages(&store, &data_dir)
        } else {
            0
        };
        if folded > 0 {
            crate::trace::log(&format!(
                "startup | folded {folded} duplicate message row(s)"
            ));
        }
        if is_unlocked {
            let live_messages = store.messages.all();
            let _ = crate::blob::prune_unreferenced(&data_dir, &live_messages);
        }
        let proxy = crate::proxy::resolve(&settings.get().network);
        // Publish for the blocking mail transports (spawn_blocking threads
        // never see AppState) and log what the HTTP clients will use.
        crate::proxy::publish(proxy.clone());
        crate::trace::log(&format!(
            "startup | http client proxy: {}",
            proxy
                .as_ref()
                .map(|p| p.describe())
                .unwrap_or_else(|| "direct (none detected)".into())
        ));
        let http = build_http(proxy.as_ref())?;
        let sensitive_http = build_http_sensitive(proxy.as_ref())?;
        let (events, _) = tokio::sync::broadcast::channel(128);
        Ok(Self {
            data_dir,
            vault,
            vault_migration_error: RwLock::new(vault_migration_error),
            settings: RwLock::new(settings),
            store,
            http_client: RwLock::new(http),
            sensitive_http_client: RwLock::new(sensitive_http),
            started_at: Instant::now(),
            events,
            idle_accounts: Mutex::new(HashSet::new()),
            idle_stops: Mutex::new(HashMap::new()),
            imap_body_accounts: Mutex::new(HashSet::new()),
            imap_legacy_body_rechecks: Mutex::new(HashSet::new()),
            imap_body_permits: Arc::new(tokio::sync::Semaphore::new(3)),
            ews_push: Mutex::new(HashMap::new()),
            poll_tasks: Mutex::new(HashMap::new()),
            streaming_live: Mutex::new(HashSet::new()),
            refresh_locks: Mutex::new(HashMap::new()),
            sync_locks: Mutex::new(HashMap::new()),
            account_write_locks: Mutex::new(HashMap::new()),
            removing_accounts: Mutex::new(HashSet::new()),
            account_removal_signals: Mutex::new(HashMap::new()),
            account_setup_lock: tokio::sync::Mutex::new(()),
            foreground: std::sync::atomic::AtomicBool::new(true),
            focus_sync_running: AtomicBool::new(false),
            focus_sync_pending: AtomicBool::new(false),
            ui_language: AtomicU8::new(0),
            last_send_at: Mutex::new(None),
            folder_sync: Mutex::new(HashMap::new()),
            dropped_files: Mutex::new(HashMap::new()),
            pending_oauth: Mutex::new(None),
            moves: crate::move_queue::MoveQueue::new(),
            scheduled_lock: tokio::sync::Mutex::new(()),
            scheduler_started: AtomicBool::new(false),
        })
    }

    pub fn unlock_vault(self: &Arc<Self>, password: Option<&str>) -> Result<(), String> {
        self.vault.unlock(password)?;
        self.store.reload();
        let migration = {
            let mut settings = self.settings.write().unwrap_or_else(|e| e.into_inner());
            settings.reload();
            crate::auth::apply_settings(&settings.get().oauth);
            migrate_local_data(&self.store, &self.data_dir, &mut settings)
        };
        self.reload_http();
        *self
            .vault_migration_error
            .write()
            .unwrap_or_else(|e| e.into_inner()) = migration.as_ref().err().cloned();
        migration
    }

    pub fn migrate_unlocked_data(&self) -> Result<(), String> {
        let migration = {
            let mut settings = self.settings.write().unwrap_or_else(|e| e.into_inner());
            migrate_local_data(&self.store, &self.data_dir, &mut settings)
        };
        *self
            .vault_migration_error
            .write()
            .unwrap_or_else(|e| e.into_inner()) = migration.as_ref().err().cloned();
        migration
    }

    pub fn vault_migration_error(&self) -> Option<String> {
        self.vault_migration_error
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_ui_language(&self, language: &str) {
        let index = match language {
            "zh-TW" => 1,
            "en" => 2,
            "ja" => 3,
            "ko" => 4,
            "fr" => 5,
            "de" => 6,
            "es" => 7,
            _ => 0,
        };
        self.ui_language.store(index, Ordering::Relaxed);
    }

    pub fn ui_language(&self) -> &'static str {
        match self.ui_language.load(Ordering::Relaxed) {
            1 => "zh-TW",
            2 => "en",
            3 => "ja",
            4 => "ko",
            5 => "fr",
            6 => "de",
            7 => "es",
            _ => "zh-CN",
        }
    }

    pub fn lock_vault(self: &Arc<Self>) {
        // Revoke encryption immediately; gated tasks stop before their next
        // protected store action, while already-started network calls unwind.
        self.vault.lock();
        let ids: Vec<String> = self
            .idle_stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect();
        for id in ids {
            crate::mail::idle::stop(self, &id);
        }
        // EWS subscriptions hold credentials in watcher tasks; stop them before
        // clearing the caches and zeroising the key.
        crate::mail::ews_push::stop_all(self);
        crate::mail::poll::stop_all(self);
        self.store.clear_caches();
        self.settings
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear_for_lock();
        crate::auth::apply_settings(&crate::settings::OauthSettings::default());
        crate::proxy::publish(None);
        if let Ok(client) = build_http(None) {
            *self.http_client.write().unwrap_or_else(|e| e.into_inner()) = client;
        }
        if let Ok(client) = build_http_sensitive(None) {
            *self
                .sensitive_http_client
                .write()
                .unwrap_or_else(|e| e.into_inner()) = client;
        }
    }

    pub fn register_dropped_files(&self, paths: &[PathBuf]) {
        let now = Instant::now();
        let mut allowed = self.dropped_files.lock().unwrap_or_else(|e| e.into_inner());
        allowed.retain(|_, at| now.duration_since(*at) < Duration::from_secs(120));
        for path in paths {
            if let Ok(canonical) = std::fs::canonicalize(path) {
                allowed.insert(canonical, now);
            }
        }
    }

    pub fn consume_dropped_file(&self, path: &PathBuf) -> bool {
        let Ok(canonical) = std::fs::canonicalize(path) else {
            return false;
        };
        let now = Instant::now();
        let mut allowed = self.dropped_files.lock().unwrap_or_else(|e| e.into_inner());
        allowed.retain(|_, at| now.duration_since(*at) < Duration::from_secs(120));
        allowed.remove(&canonical).is_some()
    }

    /// General HTTP client. Keep this for public, non-sensitive integrations;
    /// EWS, message content and requests carrying secrets must use `http_ews`
    /// or `http_sensitive` so redirects cannot replay them elsewhere.
    #[allow(dead_code)]
    pub fn http(&self) -> reqwest::Client {
        self.http_client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// HTTP client for mail text and API keys. Redirects are disabled so the
    /// destination cannot silently change after the consent and URL checks.
    pub fn http_sensitive(&self) -> reqwest::Client {
        self.sensitive_http_client
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// HTTP client for EWS requests. SOAP bodies can contain credentials and
    /// mail content, so EWS must never replay them to a redirect destination.
    pub fn http_ews(&self) -> reqwest::Client {
        self.http_sensitive()
    }

    /// A client for the EWS streaming long-poll.
    ///
    /// The shared client times out after 120 s, which would kill every
    /// `GetStreamingEvents` request long before Exchange answers it (the
    /// server holds the connection for 30 minutes). A separate client also
    /// keeps a stalled stream from occupying a shared pool slot. It still
    /// follows the configured proxy and TLS settings, while refusing redirects
    /// so SOAP credentials and bodies cannot be replayed to another endpoint.
    pub fn http_streaming(&self) -> reqwest::Client {
        // 35 minutes: the server's own hold is 30, and the answer may only
        // arrive after a full hold plus a slow round trip.
        self.http_with_timeout(std::time::Duration::from_secs(35 * 60))
    }

    /// A client for an upload-shaped EWS call (`CreateItem` with attachments).
    ///
    /// A 50 MB attachment is ~67 MB of base64 in one SOAP body; on a 2 Mbit/s
    /// uplink that alone takes several minutes, so allow a longer send timeout.
    pub fn http_send(&self) -> reqwest::Client {
        self.http_with_timeout(std::time::Duration::from_secs(10 * 60))
    }

    /// Build an EWS client with the configured proxy, a dedicated timeout and
    /// redirects disabled for every SOAP request.
    fn http_with_timeout(&self, timeout: std::time::Duration) -> reqwest::Client {
        let proxy = {
            let guard = self.settings.read().unwrap_or_else(|e| e.into_inner());
            crate::proxy::resolve(&guard.get().network)
        };
        let mut builder = reqwest::Client::builder()
            .user_agent(format!(
                "MailMuse/{} (+https://github.com/fxxkmkd/MailMuse)",
                env!("CARGO_PKG_VERSION")
            ))
            .timeout(timeout)
            .connect_timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(spec) = proxy {
            // A malformed proxy URL keeps the fallback below rather than losing
            // the request entirely.
            if let Ok(route) = reqwest::Proxy::all(spec.url()) {
                builder = builder.proxy(route);
            }
        }
        builder.build().unwrap_or_else(|err| {
            crate::trace::log(&format!(
                "http | 专用 EWS 客户端构建失败，回退禁用重定向的客户端（120s 超时）: {err}"
            ));
            self.http_ews()
        })
    }

    /// Record whether an account currently holds a live streaming subscription.
    pub fn set_streaming_live(&self, account_id: &str, live: bool) {
        let mut set = self
            .streaming_live
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if live {
            set.insert(account_id.to_string());
        } else {
            set.remove(account_id);
        }
    }

    pub fn is_streaming_live(&self, account_id: &str) -> bool {
        self.streaming_live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(account_id)
    }

    /// Re-resolve the proxy from the just-saved settings and swap the HTTP
    /// client in place, so a corrected proxy takes effect without a restart.
    /// The same spec is published for the raw-TCP mail transports.
    pub fn reload_http(&self) {
        let proxy = {
            let guard = self.settings.read().unwrap_or_else(|e| e.into_inner());
            crate::proxy::resolve(&guard.get().network)
        };
        // Transports first: even if the HTTP client rebuild fails (malformed
        // custom URL), the dial path must agree with what was just saved.
        crate::proxy::publish(proxy.clone());
        match build_http(proxy.as_ref()) {
            Ok(client) => {
                *self.http_client.write().unwrap_or_else(|e| e.into_inner()) = client;
                crate::trace::log(&format!(
                    "settings | http client rebuilt, proxy: {}",
                    proxy
                        .as_ref()
                        .map(|p| p.describe())
                        .unwrap_or_else(|| "direct (none detected)".into())
                ));
            }
            Err(err) => {
                // Keep the old client: a bad proxy URL must not take the
                // working direct route away from every other feature.
                crate::trace::log(&format!("settings | http rebuild failed: {err}"));
            }
        }
        match build_http_sensitive(proxy.as_ref()) {
            Ok(client) => {
                *self
                    .sensitive_http_client
                    .write()
                    .unwrap_or_else(|e| e.into_inner()) = client;
            }
            Err(err) => {
                crate::trace::log(&format!("settings | sensitive http rebuild failed: {err}"))
            }
        }
    }

    /// Remember a new sign-in, replacing whatever was waiting before.
    ///
    /// Replacing rather than queueing is deliberate: two sign-ins cannot share
    /// one loopback port, and an older entry would only ever produce a `state`
    /// mismatch against the window the user is actually looking at.
    pub fn begin_oauth(&self, pending: Arc<PendingOauth>) {
        *self.pending_oauth.lock().unwrap_or_else(|e| e.into_inner()) = Some(pending);
    }

    /// The sign-in waiting for a code right now, if any.
    pub fn current_oauth(&self) -> Option<Arc<PendingOauth>> {
        self.pending_oauth
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Forget `pending` — but only if it is still the current sign-in.
    ///
    /// The identity check matters: a task that times out three minutes late
    /// must not clear the slot a fresh sign-in just filled.
    pub fn end_oauth(&self, pending: &Arc<PendingOauth>) {
        let mut slot = self.pending_oauth.lock().unwrap_or_else(|e| e.into_inner());
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, pending))
        {
            *slot = None;
        }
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

    /// Per-account sync serialisation, same pattern as [`Self::refresh_lock`].
    /// Callers hold the returned `Arc` (which must outlive the guard they take
    /// from it) and lock it for the whole fetch + persist, so a manual refresh
    /// and a background poll cannot interleave on one account.
    pub fn sync_lock(&self, account_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.sync_locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(account_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Per-account lock for read-modify-write updates to the account record.
    pub fn account_write_lock(&self, account_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self
            .account_write_locks
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.entry(account_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    pub fn begin_account_removal(&self, account_id: &str) {
        self.removing_accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(account_id.to_string());
        let mut signals = self
            .account_removal_signals
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let signal = signals.entry(account_id.to_string()).or_insert_with(|| {
            let (signal, _receiver) = tokio::sync::watch::channel(false);
            signal
        });
        signal.send_replace(true);
    }

    pub fn finish_account_removal(&self, account_id: &str) {
        self.removing_accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(account_id);
        if let Some(signal) = self
            .account_removal_signals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(account_id)
        {
            signal.send_replace(false);
        }
    }

    /// Subscribe to account removal. The synchronous removal flag remains the
    /// source of truth; callers check it after subscribing to close the race
    /// between checking and receiving the watch notification.
    pub fn account_removal_receiver(&self, account_id: &str) -> tokio::sync::watch::Receiver<bool> {
        let mut signals = self
            .account_removal_signals
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        signals
            .entry(account_id.to_string())
            .or_insert_with(|| {
                let (signal, _receiver) = tokio::sync::watch::channel(false);
                signal
            })
            .subscribe()
    }

    pub fn account_is_removing(&self, account_id: &str) -> bool {
        self.removing_accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(account_id)
    }

    /// Whether the adaptive poller should use the fast cadence right now:
    /// the window is focused, or a mail went out less than three minutes ago.
    pub fn fast_poll_window(&self) -> bool {
        if self.foreground.load(std::sync::atomic::Ordering::Relaxed) {
            return true;
        }
        let sent_at = self.last_send_at.lock().unwrap_or_else(|e| e.into_inner());
        matches!(*sent_at, Some(at) if at.elapsed() < Duration::from_secs(3 * 60))
    }

    /// Reserve the on-demand fetch of one folder. `true` means this caller
    /// performs it; `false` means another one already did within `ttl` (or is
    /// in flight right now). The timestamp is written before the network call
    /// on purpose: a click that fans out into several list queries must not
    /// turn into several IMAP logins.
    pub fn claim_folder_sync(&self, key: &str, ttl: Duration) -> bool {
        let mut map = self.folder_sync.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = map.get(key) {
            if at.elapsed() < ttl {
                return false;
            }
        }
        map.insert(key.to_string(), Instant::now());
        true
    }

    /// Drop a reservation whose fetch failed, so the next click retries
    /// instead of waiting out the throttle window.
    pub fn release_folder_sync(&self, key: &str) {
        self.folder_sync
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(key);
    }
}

fn migrate_local_data(
    store: &Store,
    data_dir: &std::path::Path,
    settings: &mut SettingsStore,
) -> Result<(), String> {
    if !crate::vault::has_key() {
        return Err("本地保险库尚未解锁，无法迁移本地数据".into());
    }
    let mut errors = Vec::new();
    if let Err(error) = settings.protect_legacy_temp() {
        errors.push(format!("旧设置临时文件：{error}"));
    }
    if let Err(error) = store.migrate_to_vault() {
        errors.push(format!("邮件记录：{error}"));
    }
    if let Some(error) = settings.public_view()["loadError"].as_str() {
        errors.push(format!("设置文件：{error}"));
    } else if !settings.is_vault_encrypted_on_disk() {
        let current = settings.get().clone();
        if let Err(error) = settings.save(current) {
            errors.push(format!("设置文件：{error}"));
        }
    }
    match crate::blob::migrate(data_dir) {
        Ok(migrated_blobs) if migrated_blobs > 0 => crate::trace::log(&format!(
            "vault | encrypted {migrated_blobs} legacy mail blob(s)"
        )),
        Ok(_) => {}
        Err(error) => errors.push(format!("邮件附件：{error}")),
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("；"))
    }
}

/// Build the general HTTP client, routing through `proxy` when one was
/// resolved. Keep-alive stays at reqwest defaults so bursts reuse the same
/// exit connection and do not change apparent proxy identity.
fn build_http(proxy: Option<&crate::proxy::ProxySpec>) -> anyhow::Result<reqwest::Client> {
    build_http_with_redirects(proxy, true)
}

fn build_http_sensitive(
    proxy: Option<&crate::proxy::ProxySpec>,
) -> anyhow::Result<reqwest::Client> {
    build_http_with_redirects(proxy, false)
}

fn build_http_with_redirects(
    proxy: Option<&crate::proxy::ProxySpec>,
    follow_redirects: bool,
) -> anyhow::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(format!(
            "MailMuse/{} (+https://github.com/fxxkmkd/MailMuse)",
            env!("CARGO_PKG_VERSION")
        ))
        .timeout(std::time::Duration::from_secs(120))
        .connect_timeout(std::time::Duration::from_secs(30));
    if !follow_redirects {
        builder = builder.redirect(reqwest::redirect::Policy::none());
    }
    if let Some(spec) = proxy {
        builder = builder.proxy(
            reqwest::Proxy::all(spec.url())
                .map_err(|e| anyhow::anyhow!("代理地址不可用 ({}): {e}", spec.describe()))?,
        );
    }
    Ok(builder.build()?)
}

#[cfg(test)]
mod ews_http_tests {
    use super::build_http_sensitive;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn ews_clients_do_not_follow_post_redirects() {
        let destination = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination_addr = destination.local_addr().unwrap();
        let endpoint = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint_addr = endpoint.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = endpoint.accept().await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut content_length = 0usize;
            let mut line = String::new();
            loop {
                line.clear();
                socket.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        content_length = value.trim().parse().unwrap();
                    }
                }
            }
            let mut body = vec![0; content_length];
            socket.read_exact(&mut body).await.unwrap();
            assert_eq!(body, b"sensitive SOAP body");
            let response = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{destination_addr}/redirected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            socket
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        });

        let client = build_http_sensitive(None).unwrap();
        let response = client
            .post(format!("http://{endpoint_addr}/ews"))
            .body("sensitive SOAP body")
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
        server.await.unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), destination.accept())
                .await
                .is_err()
        );
    }
}
