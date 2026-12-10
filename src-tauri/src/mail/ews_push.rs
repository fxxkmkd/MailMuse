//! EWS streaming push — the Exchange equivalent of IMAP IDLE.
//!
//! One watcher per EWS account, shaped exactly like [`crate::mail::idle`]:
//!
//! 1. **Subscribe** — register a `StreamingSubscription` for the inbox and keep
//!    the `SubscriptionId`. The response's `Set-Cookie` is kept too: the load
//!    balancer pins the subscription to one back-end, and a follow-up without
//!    the cookie lands on a node that has never heard of it.
//! 2. **Hold the connection** — one `GetStreamingEvents` request with a
//!    30-minute `ConnectionTimeout` and an HTTP client that allows 35. The body
//!    is a chunked stream of complete SOAP documents; [`ews::StreamSplitter`]
//!    reassembles frames across chunk boundaries.
//! 3. **React** — any real event triggers the same incremental sync the poller
//!    uses, which also pushes `mail:new_message` style events to the UI. Empty
//!    heartbeats are ignored.
//! 4. **Self-heal** — `ConnectionStatus=Closed` (the normal 30-minute expiry)
//!    re-enters step 2 with the *same* subscription. A lost subscription
//!    (`ErrorSubscriptionNotFound` / `ErrorInvalidSubscription`) or a network
//!    failure resubscribes after 2 s → 5 s → 15 s → 30 s and syncs immediately
//!    to pick up whatever happened while the stream was down.
//!
//! The adaptive poller deliberately keeps running for EWS accounts, just at a
//! slow safety cadence: if a server silently stops delivering (an appliance
//! buffering the connection, a proxy killing long requests), mail still arrives.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::mail::{accounts, ews, sync};
use crate::state::AppState;

/// Server-side hold time, in minutes. 30 is the EWS maximum; the request
/// timeout on the streaming client is set above it.
const CONNECTION_TIMEOUT_MIN: u32 = 30;

/// Reconnect ladder. Shorter than IDLE's because a subscription failure is
/// usually a token/host problem that a retry cannot fix but a refresh can.
const BACKOFF_SECS: [u64; 4] = [2, 5, 15, 30];

/// A subscription that stayed up this long counts as healthy, so the next
/// reconnect starts the ladder over.
const HEALTHY_HOLD: Duration = Duration::from_secs(60);

/// Events arrive per message; a busy mailbox would otherwise start one sync per
/// event. Anything inside this window collapses into the next sync.
const RESYNC_DEBOUNCE: Duration = Duration::from_millis(700);

/// A hold shorter than this produced nothing useful: the server (or a proxy in
/// front of it) hung up instead of streaming. Three such rounds in a row mean
/// the subscription is not actually working.
const MIN_HOLD: Duration = Duration::from_secs(5);

fn backoff(step: usize) -> Duration {
    Duration::from_secs(BACKOFF_SECS[step.min(BACKOFF_SECS.len() - 1)])
}

/// Cancellation handle for one watcher.
///
/// `Notify` alone cannot express "already cancelled": a `notify_waiters()` that
/// fires between two `await`s is lost. The flag is the durable part, and the
/// permit stored by `notify_one()` makes the next `notified()` return at once.
#[derive(Debug, Default)]
pub struct PushStop {
    flag: AtomicBool,
    notify: tokio::sync::Notify,
}

impl PushStop {
    fn request(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
        self.notify.notify_one();
    }

    fn requested(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Resolves when cancellation is requested (immediately if it already was).
    async fn wait(&self) {
        if self.requested() {
            return;
        }
        self.notify.notified().await;
    }
}

/// Start a watcher for every EWS account that does not have one.
///
/// Called from `setup`, after an account is added or edited, and after a token
/// refresh — the same hook points as [`crate::mail::idle::ensure`].
pub fn ensure(state: &Arc<AppState>) {
    if !push_enabled(state) {
        return;
    }
    for account in state.store.accounts.all() {
        if account.usable_transport() != "ews" || account.ews.url.trim().is_empty() {
            continue;
        }
        let stop = Arc::new(PushStop::default());
        {
            let mut running = state.ews_push.lock().unwrap_or_else(|e| e.into_inner());
            // A watcher that has been cancelled but has not removed itself yet
            // is stale, not running: replacing it is what makes "turn push off,
            // turn it back on" work without a restart.
            if running
                .get(&account.id)
                .is_some_and(|existing| !existing.requested())
            {
                continue;
            }
            running.insert(account.id.clone(), stop.clone());
        }
        let state = state.clone();
        let account_id = account.id.clone();
        let id_for_cleanup = account_id.clone();
        let handle = stop.clone();
        tauri::async_runtime::spawn(async move {
            watch(state.clone(), account_id, stop).await;
            // Only drop our own entry: a replacement watcher may already have
            // taken the slot while this one was shutting down.
            let mut running = state.ews_push.lock().unwrap_or_else(|e| e.into_inner());
            if running
                .get(&id_for_cleanup)
                .is_some_and(|current| Arc::ptr_eq(current, &handle))
            {
                running.remove(&id_for_cleanup);
                drop(running);
                state.set_streaming_live(&id_for_cleanup, false);
            }
        });
    }
}

/// Apply the current 实时推送 setting without a restart.
///
/// Turning the switch off has to actually stop the sockets: a watcher left
/// behind would keep a subscription (and a credential in memory) alive while the
/// UI claims push is off.
pub fn apply_settings(state: &Arc<AppState>) {
    if push_enabled(state) {
        ensure(state);
    } else {
        stop_all(state);
    }
}

/// Stop one account's watcher (deleted, disabled, or moved off EWS).
pub fn stop(state: &Arc<AppState>, account_id: &str) {
    let handle = state
        .ews_push
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(account_id)
        .cloned();
    if let Some(handle) = handle {
        handle.request();
    }
    state.set_streaming_live(account_id, false);
}

/// Stop every watcher — the real quit path (closing the window keeps the app in
/// the tray, so this is the only place a shutdown happens on purpose).
pub fn stop_all(state: &Arc<AppState>) {
    let handles: Vec<Arc<PushStop>> = state
        .ews_push
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    for handle in handles {
        handle.request();
    }
}

/// Restart a watcher after its account changed (password, URL, transport).
pub fn restart(state: &Arc<AppState>, account_id: &str) {
    stop(state, account_id);
    // The old task removes itself from the map on exit; give it a moment so
    // `ensure` does not see the stale entry and skip the respawn.
    let state = state.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(150)).await;
        ensure(&state);
    });
}

fn push_enabled(state: &Arc<AppState>) -> bool {
    state
        .settings
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get()
        .sync
        .idle
}

/// How the inner long-poll ended.
enum StreamEnd {
    /// Cancelled from the outside.
    Stopped,
    /// The subscription is gone (expired, server restart, mailbox moved).
    Gone,
    /// Network/socket failure, or a non-auth protocol error.
    Network,
}

async fn watch(state: Arc<AppState>, account_id: String, stop: Arc<PushStop>) {
    let mut step = 0usize;
    loop {
        if stop.requested() {
            return;
        }
        // Re-read every round: the account may have been deleted or switched
        // transport while we were waiting on the previous subscription.
        let account = match accounts::get(&state, &account_id) {
            Ok(account) => account,
            Err(_) => return,
        };
        if account.usable_transport() != "ews" {
            return;
        }
        if !push_enabled(&state) {
            return;
        }

        let cred = match accounts::credential(&state, &account).await {
            Ok(cred) => cred,
            Err(err) => {
                crate::trace::log(&format!(
                    "ews-push | {account_id} 凭据不可用: {}",
                    err.message
                ));
                if wait_or_stop(&stop, backoff(step)).await {
                    return;
                }
                step += 1;
                continue;
            }
        };

        let http = state.http_streaming();
        let subscription = match ews::subscribe(&http, &account, &cred).await {
            Ok(subscription) => subscription,
            Err(err) => {
                // Exchange Online without the EWS scope, an on-prem CAS that
                // refuses streaming, or a wrong URL: all land here. The poller
                // is still running, so mail keeps arriving while we retry.
                crate::trace::log(&format!("ews-push | {account_id} 订阅失败: {err}"));
                if wait_or_stop(&stop, backoff(step)).await {
                    return;
                }
                step += 1;
                continue;
            }
        };
        state.set_streaming_live(&account_id, true);
        let subscribed_at = std::time::Instant::now();
        crate::trace::log(&format!(
            "ews-push | {account_id} 已订阅 {}（水位 {}，{} 分钟长连接）",
            subscription.id, subscription.watermark, CONNECTION_TIMEOUT_MIN
        ));

        // A subscription that just came up may have missed events while we had
        // none (restart, network drop). One incremental sync closes the gap.
        resync(&state, &account_id).await;

        match stream_until_closed(
            &state,
            &account_id,
            &account,
            &cred,
            &http,
            &subscription,
            &stop,
        )
        .await
        {
            StreamEnd::Stopped => {
                let _ = tokio::time::timeout(
                    Duration::from_secs(5),
                    ews::unsubscribe(&http, &account, &cred, &subscription.id),
                )
                .await;
                state.set_streaming_live(&account_id, false);
                return;
            }
            StreamEnd::Gone => {
                state.set_streaming_live(&account_id, false);
                crate::trace::log(&format!("ews-push | {account_id} 订阅已失效，重新订阅"));
            }
            StreamEnd::Network => {
                state.set_streaming_live(&account_id, false);
            }
        }

        // Reset the ladder only after a stream that actually held: a server
        // that accepts `Subscribe` and drops the connection a second later must
        // escalate 2 → 5 → 15 → 30 s instead of retrying every 2 s forever.
        if subscribed_at.elapsed() >= HEALTHY_HOLD {
            step = 0;
        }
        if wait_or_stop(&stop, backoff(step)).await {
            return;
        }
        step += 1;
    }
}

/// Hold the subscription until it expires, dies, or is cancelled.
///
/// `Closed` is not an error: it is the documented end of a 30-minute hold, and
/// the same `SubscriptionId` is still valid, so the loop simply re-issues the
/// request.
async fn stream_until_closed(
    state: &Arc<AppState>,
    account_id: &str,
    account: &crate::model::Account,
    cred: &crate::mail::imap::Credential,
    http: &reqwest::Client,
    subscription: &ews::Subscription,
    stop: &PushStop,
) -> StreamEnd {
    let mut empty_rounds = 0u32;
    loop {
        let hold_started = std::time::Instant::now();
        let request = ews::get_streaming_events(
            http,
            account,
            cred,
            &subscription.id,
            CONNECTION_TIMEOUT_MIN,
            &subscription.cookies,
        );
        let response = tokio::select! {
            _ = stop.wait() => return StreamEnd::Stopped,
            response = request => response,
        };
        let mut response = match response {
            Ok(response) => response,
            Err(err) => {
                crate::trace::log(&format!("ews-push | {account_id} 长连接失败: {err}"));
                return StreamEnd::Network;
            }
        };

        if !response.status().is_success() {
            let status = response.status();
            let text = match ews::read_limited_text(response, ews::MAX_EWS_RESPONSE_BYTES).await {
                Ok(text) => text,
                Err(err) => {
                    crate::trace::log(&format!(
                        "ews-push | {account_id} 错误响应无法安全读取: {err}"
                    ));
                    return StreamEnd::Network;
                }
            };
            let batch = ews::parse_stream_batch(&text);
            if batch.subscription_gone {
                return StreamEnd::Gone;
            }
            crate::trace::log(&format!(
                "ews-push | {account_id} 长连接返回 {status}: {}",
                text.chars().take(200).collect::<String>()
            ));
            return StreamEnd::Network;
        }

        let mut splitter = ews::StreamSplitter::new();
        let mut pending_resync: Option<tokio::time::Instant> = None;
        let mut closed = false;
        let mut frames = 0usize;
        loop {
            let chunk = tokio::select! {
                _ = stop.wait() => return StreamEnd::Stopped,
                _ = async {
                    match pending_resync {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    pending_resync = None;
                    crate::trace::log(&format!(
                        "ews-push | {account_id} 防抖窗口到期，触发增量同步"
                    ));
                    resync(state, account_id).await;
                    continue;
                }
                chunk = response.chunk() => chunk,
            };
            let bytes = match chunk {
                Ok(Some(bytes)) => bytes,
                Ok(None) => break,
                Err(err) => {
                    // A 30-minute request through a home router is routinely
                    // cut by NAT; that is a reconnect, not a subscription loss.
                    crate::trace::log(&format!("ews-push | {account_id} 流读取中断: {err}"));
                    return StreamEnd::Network;
                }
            };
            for frame in splitter.push(&bytes) {
                frames += 1;
                let batch = ews::parse_stream_batch(&frame);
                if batch.subscription_gone {
                    return StreamEnd::Gone;
                }
                if batch.fault {
                    // A SOAP fault (as opposed to the documented `Closed`
                    // status) means the hold is over for a reason we cannot fix
                    // by re-reading: reconnect and resubscribe.
                    crate::trace::log(&format!(
                        "ews-push | {account_id} 收到 SOAP 错误帧，重建订阅"
                    ));
                    return StreamEnd::Network;
                }
                if queue_resync(
                    batch.has_events(),
                    batch.more_events,
                    tokio::time::Instant::now(),
                    &mut pending_resync,
                ) {
                    // `MoreEvents` means the server still has queued
                    // notifications: drain the burst without waiting for the
                    // debounce timer.
                    crate::trace::log(&format!(
                        "ews-push | {account_id} 收到 {:?}（水位 {}），触发增量同步",
                        batch.events, batch.watermark
                    ));
                    resync(state, account_id).await;
                }
                // `Closed` ends the hold early; there is nothing left to read.
                if batch.is_closed() {
                    closed = true;
                }
            }
            if closed {
                break;
            }
        }

        // A normal stream close can arrive before the debounce timer fires.
        // Flush that pending event before reconnecting so it is not lost.
        if pending_resync.take().is_some() && !stop.requested() {
            resync(state, account_id).await;
        }

        // Body ended: either the hold expired (`ConnectionStatus=Closed`) or
        // something closed it early. Both are handled by asking again with the
        // same `SubscriptionId`; the only difference is one extra round trip.
        crate::trace::log(&format!(
            "ews-push | {account_id} 连接到期（{} 帧 / {} 字节未成帧），续订同一订阅",
            frames,
            splitter.pending()
        ));
        if stop.requested() {
            return StreamEnd::Stopped;
        }
        // A server that accepts the request and closes immediately would
        // otherwise be hammered in a tight loop. Back off briefly, and treat
        // three useless rounds as a broken stream (resubscribe).
        if frames == 0 && hold_started.elapsed() < MIN_HOLD {
            empty_rounds += 1;
            if empty_rounds >= 3 {
                crate::trace::log(&format!("ews-push | {account_id} 长连接连续空转，重建订阅"));
                return StreamEnd::Network;
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        } else {
            empty_rounds = 0;
        }
    }
}

/// Queue a debounced sync for an ordinary event, or return true when a queued
/// server burst should be drained immediately.
fn queue_resync(
    has_events: bool,
    more_events: bool,
    now: tokio::time::Instant,
    pending_resync: &mut Option<tokio::time::Instant>,
) -> bool {
    if !has_events {
        return false;
    }
    if more_events {
        *pending_resync = None;
        true
    } else {
        *pending_resync = Some(now + RESYNC_DEBOUNCE);
        false
    }
}

/// The incremental fetch every event funnels into.
///
/// It takes the per-account sync guard itself, so a streaming event, a poll and
/// a manual 立即同步 queue behind each other instead of racing.
async fn resync(state: &Arc<AppState>, account_id: &str) {
    match sync::sync_incremental(state.clone(), account_id).await {
        Ok(report) => sync::emit_sync(state, &report),
        Err(err) => crate::trace::log(&format!(
            "ews-push | {account_id} 同步失败: {}",
            err.message
        )),
    }
}

/// Sleep, unless cancellation arrives first. `true` means "stop now".
async fn wait_or_stop(stop: &PushStop, delay: Duration) -> bool {
    tokio::select! {
        _ = stop.wait() => true,
        _ = tokio::time::sleep(delay) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_event_always_gets_a_debounce_deadline() {
        let now = tokio::time::Instant::now();
        let mut pending = None;
        assert!(!queue_resync(true, false, now, &mut pending));
        assert_eq!(pending, Some(now + RESYNC_DEBOUNCE));
    }

    #[test]
    fn queued_events_bypass_debounce_and_clear_the_timer() {
        let now = tokio::time::Instant::now();
        let mut pending = Some(now + RESYNC_DEBOUNCE);
        assert!(queue_resync(true, true, now, &mut pending));
        assert_eq!(pending, None);
    }

    #[test]
    fn backoff_ladder_is_capped_at_thirty_seconds() {
        assert_eq!(backoff(0), Duration::from_secs(2));
        assert_eq!(backoff(1), Duration::from_secs(5));
        assert_eq!(backoff(2), Duration::from_secs(15));
        assert_eq!(backoff(3), Duration::from_secs(30));
        assert_eq!(backoff(9), Duration::from_secs(30));
    }

    #[tokio::test]
    async fn a_stop_request_wakes_an_idle_waiter() {
        let stop = Arc::new(PushStop::default());
        let waiter = {
            let stop = stop.clone();
            tokio::spawn(async move { stop.wait().await })
        };
        // Give the task a chance to register before cancelling.
        tokio::task::yield_now().await;
        stop.request();
        assert!(tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .is_ok());
    }

    #[tokio::test]
    async fn a_stop_requested_before_the_wait_is_not_lost() {
        // The race a bare `Notify` would lose: cancel first, await later.
        let stop = PushStop::default();
        stop.request();
        assert!(
            tokio::time::timeout(Duration::from_secs(1), stop.wait())
                .await
                .is_ok(),
            "an already-cancelled watcher must not block"
        );
        assert!(wait_or_stop(&stop, Duration::from_secs(30)).await);
    }
}
