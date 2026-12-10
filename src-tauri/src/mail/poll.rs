//! Adaptive background polling for transports without a push channel.
//!
//! IMAP accounts get IDLE (see [`crate::mail::idle`]) and EWS accounts get a
//! streaming subscription (see [`crate::mail::ews_push`]); POP3 and MAPI have
//! nothing equivalent, so a per-account task polls on a schedule that tracks
//! how much attention the user is giving the app:
//!
//! * foreground (or within three minutes of sending a mail): **20 s**
//! * background / tray-resident: **45 s**
//! * EWS with a live streaming subscription: **60 s** (safety net only)
//!
//! Fallback polling checks at least once per minute. Each account runs in its
//! own task — one slow server can never delay another account's mail — and
//! every sync is serialised per account through the same guard the manual
//! refresh uses, so a poll and a user click can never interleave.
//!
//! Window focus is wired up in `lib.rs`: regaining focus flips
//! [`AppState::foreground`] and triggers an immediate concurrent sync of all
//! accounts, which is also the network-recovery trigger.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::mail::sync;
use crate::state::AppState;

/// Foreground cadence (and the post-send burst window).
const FAST_INTERVAL: Duration = Duration::from_secs(20);
/// Tray-resident cadence. The requirement is "within a minute": the interval
/// plus one sync round-trip must stay comfortably below that.
const SLOW_INTERVAL: Duration = Duration::from_secs(45);
/// Safety net for an EWS account whose streaming subscription is live.
///
/// Streaming delivers in milliseconds, so the poll is only there to catch the
/// case where the server silently stops delivering (an appliance that buffers
/// the connection, a proxy that answers 200 and closes). One minute bounds how
/// long a lost event can hide without polling at the normal cadence.
const STREAMING_SAFETY_INTERVAL: Duration = Duration::from_secs(60);

/// How many accounts may fetch at the same time during a focus-triggered
/// "sync everything" burst.
pub(crate) const MAX_CONCURRENT_SYNCS: usize = 4;

/// Cancellation for one account's background poller.
#[derive(Debug, Default)]
pub struct PollStop {
    flag: AtomicBool,
    notify: tokio::sync::Notify,
}

impl PollStop {
    fn request(&self) {
        self.flag.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
        self.notify.notify_one();
    }

    fn requested(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    async fn wait(&self) {
        if self.requested() {
            return;
        }
        self.notify.notified().await;
    }
}

/// Keep exactly one poller per account that needs one. This is called from
/// setup, unlock and account-creation paths, so it must be safe to call more
/// than once.
pub fn ensure(state: &Arc<AppState>) {
    if !state.vault.is_unlocked() {
        stop_all(state);
        return;
    }
    let desired: HashSet<String> = state
        .store
        .accounts
        .all()
        .into_iter()
        .filter(|account| needs_polling(state, &account.id))
        .map(|account| account.id)
        .collect();
    let mut running = state.poll_tasks.lock().unwrap_or_else(|e| e.into_inner());
    running.retain(|account_id, stop| {
        if !desired.contains(account_id) || stop.requested() {
            stop.request();
            false
        } else {
            true
        }
    });
    for account_id in desired {
        if running.contains_key(&account_id) {
            continue;
        }
        let stop = Arc::new(PollStop::default());
        running.insert(account_id.clone(), stop.clone());
        let state = state.clone();
        let id_for_cleanup = account_id.clone();
        let handle = stop.clone();
        tauri::async_runtime::spawn(async move {
            run(state.clone(), account_id, stop).await;
            let mut running = state.poll_tasks.lock().unwrap_or_else(|e| e.into_inner());
            if running
                .get(&id_for_cleanup)
                .is_some_and(|current| Arc::ptr_eq(current, &handle))
            {
                running.remove(&id_for_cleanup);
            }
        });
    }
}

/// Stop one account's background poller, usually before account deletion.
pub fn stop(state: &Arc<AppState>, account_id: &str) {
    let stop = state
        .poll_tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(account_id);
    if let Some(stop) = stop {
        stop.request();
    }
}

/// Stop all polling while the vault is locked.
pub fn stop_all(state: &AppState) {
    let stops: Vec<Arc<PollStop>> = state
        .poll_tasks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .drain()
        .map(|(_, stop)| stop)
        .collect();
    for stop in stops {
        stop.request();
    }
}

/// Transports without their own push channel. (MAPI polls on manual sync
/// only: Outlook's profile drives its own notifications.)
///
/// IMAP normally gets IDLE instead, but two cases need the poller as well:
/// the user turned IDLE off, and a server that advertises IDLE yet drops the
/// connection on every attempt. Without this fallback those accounts would sit
/// silent until someone clicked 立即同步.
fn needs_polling(state: &Arc<AppState>, account_id: &str) -> bool {
    if state.account_is_removing(account_id) {
        return false;
    }
    let Some(account) = state.store.accounts.get(account_id) else {
        return false;
    };
    match account.usable_transport() {
        "pop3" => !account.pop3.host.is_empty(),
        "ews" => !account.ews.url.is_empty(),
        "imap" => {
            let idle_enabled = state
                .settings
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get()
                .sync
                .idle;
            !idle_enabled && !account.imap.host.is_empty()
        }
        _ => false,
    }
}

async fn run(state: Arc<AppState>, account_id: String, stop: Arc<PollStop>) {
    loop {
        // The account may have been deleted mid-run; re-read each round.
        if stop.requested() || !needs_polling(&state, &account_id) {
            return;
        }
        // An EWS account with a live streaming subscription is already being
        // pushed to; polling it every 20 s as well would double the SOAP traffic
        // for no latency gain. It keeps a slow safety tick instead — and falls
        // straight back to the normal cadence the moment streaming stops.
        let interval = if state.is_streaming_live(&account_id) {
            STREAMING_SAFETY_INTERVAL
        } else if state.fast_poll_window() {
            FAST_INTERVAL
        } else {
            SLOW_INTERVAL
        };
        if wait_or_stop(&stop, interval).await {
            return;
        }

        // Still alive? (The guard below also keeps this from racing a manual
        // refresh.)
        if stop.requested() || !needs_polling(&state, &account_id) {
            return;
        }
        let result = tokio::select! {
            _ = stop.wait() => return,
            result = sync::sync_incremental(state.clone(), &account_id) => result,
        };
        if stop.requested() {
            return;
        }
        match result {
            Ok(report) => sync::emit_sync(&state, &report),
            Err(err) => {
                // Polling failures are routine (offline laptop, sleeping
                // server); log quietly and let the next round retry.
                crate::trace::log(&format!("poll | {account_id}: {}", err.message));
            }
        }
    }
}

async fn wait_or_stop(stop: &PollStop, delay: Duration) -> bool {
    tokio::select! {
        _ = stop.wait() => true,
        _ = tokio::time::sleep(delay) => false,
    }
}

/// Sync every account concurrently and push events for whatever is new.
///
/// Called when the main window regains focus (and conceptually "on network
/// recovery": the moment the user looks at the app after being offline is
/// exactly when mail queued up on the server should appear). Each account is
/// its own task, so a dead server cannot block the others, and a semaphore
/// caps how many run at once — ten accounts each opening a TLS session to a
/// distant provider at the same instant is how a focus event used to look like
/// a network outage.
pub async fn sync_all(state: Arc<AppState>) {
    if !state.vault.is_unlocked() {
        return;
    }
    if state
        .focus_sync_running
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        state.focus_sync_pending.store(true, Ordering::Release);
        return;
    }
    let mut reset = FocusSyncReset {
        state: state.clone(),
        active: true,
    };
    loop {
        sync_all_pass(state.clone()).await;
        if !state.vault.is_unlocked() {
            return;
        }
        if state.focus_sync_pending.swap(false, Ordering::AcqRel) {
            continue;
        }

        // Release the running flag, then recheck pending to close the race with
        // a focus event arriving between the first check and this release.
        state.focus_sync_running.store(false, Ordering::Release);
        reset.active = false;
        if state.focus_sync_pending.swap(false, Ordering::AcqRel)
            && state
                .focus_sync_running
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            reset.active = true;
            continue;
        }
        return;
    }
}

async fn sync_all_pass(state: Arc<AppState>) {
    let ids: Vec<String> = state
        .store
        .accounts
        .all()
        .into_iter()
        .map(|a| a.id)
        .collect();
    let permits = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_SYNCS));
    let mut tasks = Vec::with_capacity(ids.len());
    for id in ids {
        let state = state.clone();
        let permits = permits.clone();
        tasks.push(tauri::async_runtime::spawn(async move {
            // Held for the whole sync so at most MAX_CONCURRENT_SYNCS accounts
            // are fetching at once; the queue is FIFO, so no account starves.
            let _permit = permits.acquire().await.ok();
            // Incremental, not a fixed "recent N" window: the old focus sync
            // re-fetched the same 30 bodies every time the window was focused
            // and never grew the local mailbox past them.
            match sync::sync_incremental(state.clone(), &id).await {
                Ok(report) => sync::emit_sync(&state, &report),
                Err(err) => crate::trace::log(&format!("poll | sync_all {id}: {}", err.message)),
            }
        }));
    }
    for task in tasks {
        let _ = task.await;
    }
}

struct FocusSyncReset {
    state: Arc<AppState>,
    active: bool,
}

impl Drop for FocusSyncReset {
    fn drop(&mut self) {
        if self.active {
            self.state
                .focus_sync_running
                .store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_stop_request_wakes_a_sleeping_poller() {
        let stop = Arc::new(PollStop::default());
        let waiter = {
            let stop = stop.clone();
            tokio::spawn(async move { wait_or_stop(&stop, Duration::from_secs(30)).await })
        };
        tokio::task::yield_now().await;
        stop.request();
        assert!(tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .unwrap()
            .unwrap());
    }

    #[tokio::test]
    async fn a_stop_requested_before_wait_is_not_lost() {
        let stop = PollStop::default();
        stop.request();
        assert!(wait_or_stop(&stop, Duration::from_secs(30)).await);
    }
}
