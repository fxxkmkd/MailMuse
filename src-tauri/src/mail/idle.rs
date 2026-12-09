//! IMAP IDLE (RFC 2177) — the primary "new mail" signal path.
//!
//! One long-lived connection per account sits in IDLE and tells the UI the
//! moment the server says the mailbox changed. Three layers of heartbeat keep
//! that connection alive through NATs, home routers and proxy software that
//! forget silent mappings (the Thunderbird stack does the same):
//!
//! 1. **OS keepalive** — `transport::dial` sets SO_KEEPALIVE 30 s/10 s/3.
//! 2. **Protocol keepalive** — IDLE reconnects every 240 s and checks recent
//!    flags, including changes made while the watcher was between sessions.
//! 3. **Reconnect backoff** — after a drop, reconnection steps 1 s → 2 s →
//!    5 s → 15 s and stays at 15 s, so the watcher is listening again within
//!    a quarter minute of the network coming back.
//!
//! On a wake-up the fetch is **header-first**: only UIDs above the last one
//! seen are downloaded (usually one message), the event is pushed to the UI
//! immediately, and a bounded background sync follows to catch flag/move
//! changes without ever re-notifying.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

// `imap` is our own transport module here, so the crate needs an explicit path.
use ::imap::extensions::idle::WaitOutcome;

use crate::mail::{accounts, imap, sync};
use crate::model::Account;
use crate::state::AppState;

/// Re-issue IDLE every four minutes. RFC 2177's 29-minute advice predates the
/// reality of CGNAT and always-on proxies: connections that sit silent for
/// half an hour are routinely dead long before the server says so.
const KEEPALIVE: Duration = Duration::from_secs(240);

/// Reconnect backoff ladder, seconds. Capped at 15: after a network blip the
/// watcher must be listening again well inside a minute.
const BACKOFF_STEPS: [u64; 4] = [1, 2, 5, 15];

/// Shared stop signal and duplicate TCP handle for one IDLE watcher.
pub struct IdleStop {
    cancelled: AtomicBool,
    socket: std::sync::Mutex<Option<std::net::TcpStream>>,
    wake: tokio::sync::Notify,
}

impl IdleStop {
    fn new() -> Self {
        Self {
            cancelled: AtomicBool::new(false),
            socket: std::sync::Mutex::new(None),
            wake: tokio::sync::Notify::new(),
        }
    }

    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        if let Some(socket) = self.socket.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
        self.wake.notify_one();
    }

    fn set_socket(&self, socket: std::net::TcpStream) -> bool {
        let mut slot = self.socket.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_cancelled() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
            return false;
        }
        *slot = Some(socket);
        true
    }

    fn clear_socket(&self) {
        self.socket.lock().unwrap_or_else(|e| e.into_inner()).take();
    }

    async fn sleep_or_cancel(&self, duration: Duration) -> bool {
        if self.is_cancelled() {
            return false;
        }
        tokio::select! {
            _ = tokio::time::sleep(duration) => !self.is_cancelled(),
            _ = self.wake.notified() => false,
        }
    }
}

fn backoff(step: usize) -> Duration {
    Duration::from_secs(BACKOFF_STEPS[step.min(BACKOFF_STEPS.len() - 1)])
}

/// Highest inbox UID already persisted for this account (0 when the profile
/// has never been synced). The IDLE cursor and the poll's incremental path
/// both start from here, which is what keeps a restart from re-downloading the
/// whole window.
pub(crate) fn newest_inbox_uid(state: &Arc<AppState>, account_id: &str) -> u32 {
    state
        .store
        .messages_for_account(account_id)
        .into_iter()
        .filter(|m| m.folder_role.eq_ignore_ascii_case("inbox"))
        .map(|m| m.uid)
        .max()
        .unwrap_or(0)
}

/// Blocking: returns once the selected mailbox changes.
fn wait_for_change(
    acc: &Account,
    cred: &imap::Credential,
    stop: &Arc<IdleStop>,
) -> Result<(), String> {
    if stop.is_cancelled() {
        return Ok(());
    }
    let (mut session, socket) = imap::open_cancellable(acc, cred)?;
    if !stop.set_socket(socket) {
        return Ok(());
    }
    let result = (|| {
        imap::send_id(&mut session);
        session
            .select("INBOX")
            .map_err(|e| format!("IDLE 打开收件箱失败: {e}"))?;

        // Return on timeout too: a server may omit a flag notification, or send
        // it while the previous IDLE session was disconnected.
        // The handle borrows the session mutably, hence the scoped block.
        let outcome = {
            let mut handle = session.idle();
            handle.timeout(KEEPALIVE).keepalive(false);
            handle.wait_while(::imap::extensions::idle::stop_on_any)
        };

        match outcome {
            Ok(WaitOutcome::MailboxChanged) | Ok(WaitOutcome::TimedOut) => {
                let _ = session.logout();
                Ok(())
            }
            Err(e) => Err(format!("IDLE 连接中断: {e}")),
        }
    })();
    stop.clear_socket();
    result
}

/// Stop a running watcher and shut down its blocked socket read immediately.
pub(crate) fn stop(state: &Arc<AppState>, account_id: &str) {
    let stop = state
        .idle_stops
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(account_id)
        .cloned();
    if let Some(stop) = stop {
        stop.cancel();
    }
}

/// Start watchers for every IMAP account that does not have one yet.
///
/// Spawns through [`tauri::async_runtime`] rather than [`tokio::spawn`]: this
/// runs from the `setup` hook on the main thread, which has no Tokio runtime
/// in scope, and `tokio::spawn` panics there (`there is no reactor running`).
/// The Tauri runtime is global, so it works from any thread — and from an
/// async command too.
pub fn ensure(state: &Arc<AppState>) {
    let idle_enabled = state
        .settings
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get()
        .sync
        .idle;
    if !idle_enabled {
        let ids = state
            .idle_stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for id in ids {
            stop(state, &id);
        }
        return;
    }
    for account in state.store.accounts.all() {
        if account.usable_transport() != "imap" || account.imap.host.is_empty() {
            continue;
        }
        let mut running = state
            .idle_accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !running.insert(account.id.clone()) {
            continue;
        }
        drop(running);
        let state = state.clone();
        let account_id = account.id.clone();
        let stop = Arc::new(IdleStop::new());
        state
            .idle_stops
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(account_id.clone(), stop.clone());
        tauri::async_runtime::spawn(async move {
            watch(state.clone(), account_id.clone(), stop.clone()).await;
            state
                .idle_accounts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&account_id);
            let mut stops = state.idle_stops.lock().unwrap_or_else(|e| e.into_inner());
            if stops
                .get(&account_id)
                .is_some_and(|current| Arc::ptr_eq(current, &stop))
            {
                stops.remove(&account_id);
            }
            // A user can turn IDLE off and back on while the old socket is
            // still unwinding. Restart after removing its running marker so
            // the brief overlap never leaves the account without a watcher.
            if state
                .settings
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get()
                .sync
                .idle
            {
                ensure(&state);
            }
        });
    }
}

async fn watch(state: Arc<AppState>, account_id: String, stop: Arc<IdleStop>) {
    let mut step = 0usize;
    // Highest UID already persisted for this mailbox. Seeded from the store so
    // a restart does not re-download the whole window, and so the first IDLE
    // wake-up only fetches genuinely new mail.
    let mut last_uid: u32 = newest_inbox_uid(&state, &account_id);
    let mut first_round = true;
    loop {
        if stop.is_cancelled() {
            return;
        }
        let account = match accounts::get(&state, &account_id) {
            Ok(account) => account,
            // Account deleted: stop watching.
            Err(_) => return,
        };
        if account.usable_transport() != "imap" {
            return;
        }

        let cred = match accounts::credential(&state, &account).await {
            Ok(cred) => cred,
            Err(_) => {
                // Expired token, bad password, or offline. Retry later; the
                // inbox listing still works through manual sync.
                if !stop.sleep_or_cancel(backoff(step)).await {
                    return;
                }
                step += 1;
                continue;
            }
        };

        // Seed / repair the local window before settling into IDLE.
        //
        // Two cases matter here:
        //   * a brand-new profile, which would otherwise sit at whatever the
        //     first catch-up fetched (the "every mailbox only has 31 messages"
        //     report);
        //   * a profile written by an older build whose window was truncated —
        //     the server advertises more messages than we hold, so one bounded
        //     refresh fills the gap.
        // Both are one round-trip (SELECT) when nothing needs doing.
        if first_round || last_uid == 0 {
            first_round = false;
            let local = state
                .store
                .messages_for_account(&account_id)
                .into_iter()
                .filter(|m| m.folder_role.eq_ignore_ascii_case("inbox"))
                .count();
            let behind = if local == 0 {
                true
            } else {
                let acc = account.clone();
                let credential = cred.clone();
                matches!(
                    tokio::task::spawn_blocking(move || imap::inbox_total(&acc, &credential)).await,
                    Ok(Ok(total)) if total as usize > local
                )
            };
            if behind {
                match sync::sync_account(state.clone(), &account_id, None).await {
                    Ok(report) => {
                        sync::emit_sync(&state, &report);
                        last_uid = newest_inbox_uid(&state, &account_id);
                        if last_uid == 0 {
                            if !stop.sleep_or_cancel(backoff(step)).await {
                                return;
                            }
                            step += 1;
                            continue;
                        }
                    }
                    Err(err) => {
                        crate::trace::log(&format!(
                            "idle | {account_id} 首次同步失败: {}",
                            err.message
                        ));
                        if !stop.sleep_or_cancel(backoff(step)).await {
                            return;
                        }
                        step += 1;
                        continue;
                    }
                }
            }
        }

        let acc = account.clone();
        // A clone of the credential goes into the blocking wait; the original
        // stays available for the incremental fetch after the wake-up.
        let cred_for_wait = cred.clone();
        let outcome = tokio::task::spawn_blocking({
            let stop = stop.clone();
            move || wait_for_change(&acc, &cred_for_wait, &stop)
        })
        .await;

        match outcome {
            Ok(Ok(())) => {
                if stop.is_cancelled() {
                    return;
                }
                step = 0;
                // Both phases run under the per-account sync lock, the same
                // one a manual "立即同步" takes — a poll and a click can never
                // interleave on one mailbox.
                let _guard = match sync::acquire_sync_guard(&state, &account_id).await {
                    Ok(guard) => guard,
                    Err(_) => return,
                };
                if stop.is_cancelled() || state.account_is_removing(&account_id) {
                    return;
                }
                // Phase 1 — download only what is actually new and push the
                // notification the moment it is persisted.
                let acc = account.clone();
                let cred = cred.clone();
                let since = last_uid;
                let fetched = tokio::task::spawn_blocking(move || {
                    imap::fetch_new_since(&acc, &cred, "INBOX", since, None)
                })
                .await;
                match fetched {
                    Ok(Ok(delta)) => {
                        if stop.is_cancelled() || state.account_is_removing(&account_id) {
                            return;
                        }
                        // A renewed UIDVALIDITY invalidates the cursor: drop the
                        // local copy and let the next round re-seed it instead
                        // of waiting for mail that will never match.
                        let renewed = match sync::mailbox_was_renewed(
                            &state,
                            &account_id,
                            "INBOX",
                            delta.uid_validity,
                        ) {
                            Ok(value) => value,
                            Err(err) => {
                                crate::trace::log(&format!(
                                    "idle | {account_id} cursor reset failed: {}",
                                    err.message
                                ));
                                continue;
                            }
                        };
                        if renewed {
                            last_uid = 0;
                            continue;
                        }
                        let next_uid = delta.highest_uid.max(last_uid);
                        let validity = delta.uid_validity;
                        if !delta.messages.is_empty() {
                            let converted = delta
                                .messages
                                .into_iter()
                                .map(|m| {
                                    let row = sync::RemoteRow::body(m.uid, m.flags, m.parsed);
                                    if m.body_pending {
                                        row.pending_imap_body()
                                    } else {
                                        row
                                    }
                                })
                                .collect();
                            match sync::ingest_remote(state.clone(), &account_id, "INBOX", converted).await {
                                Ok(report) => {
                                    sync::emit_sync(&state, &report);
                                    if validity != 0 {
                                        match state.store.put_mailbox_cursor(
                                            &account_id, "INBOX", validity, next_uid,
                                        ) {
                                            Ok(()) => last_uid = next_uid,
                                            Err(err) => crate::trace::log(&format!(
                                                "idle | {account_id} cursor write failed: {err}"
                                            )),
                                        }
                                    } else {
                                        last_uid = next_uid;
                                    }
                                }
                                Err(err) => crate::trace::log(&format!(
                                    "idle | {account_id} ingest failed, falling back to full sync: {}",
                                    err.message
                                )),
                            }
                        } else if validity != 0 {
                            match state.store.put_mailbox_cursor(
                                &account_id,
                                "INBOX",
                                validity,
                                next_uid,
                            ) {
                                Ok(()) => last_uid = next_uid,
                                Err(err) => crate::trace::log(&format!(
                                    "idle | {account_id} cursor write failed: {err}"
                                )),
                            }
                        } else {
                            last_uid = next_uid;
                        }
                    }
                    // Incremental path unavailable (uid_search rejected, server
                    // quirk, transient error): the full sync below covers it.
                    Ok(Err(err)) => {
                        crate::trace::log(&format!("idle | {account_id} incremental fetch: {err}"))
                    }
                    Err(err) => {
                        crate::trace::log(&format!("idle | {account_id} fetch task: {err}"))
                    }
                }

                // Phase 2 — bounded catch-up for flags/moves (usually finds
                // nothing new after phase 1). This must **not** go through
                // `sync_account`: that takes the per-account guard we are
                // already holding, and a tokio mutex is not reentrant, so the
                // watcher would block forever after its first notification.
                if let Ok(report) = sync::refresh_window(state.clone(), &account_id, 30).await {
                    sync::emit_sync(&state, &report);
                }
            }
            Ok(Err(err)) => {
                if stop.is_cancelled() {
                    return;
                }
                crate::trace::log(&format!("idle | {account_id}: {err}"));
                if !stop.sleep_or_cancel(backoff(step)).await {
                    return;
                }
                step += 1;
            }
            Err(_) => {
                if !stop.sleep_or_cancel(backoff(step)).await {
                    return;
                }
                step += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_ladder_is_capped_at_fifteen_seconds() {
        assert_eq!(backoff(0), Duration::from_secs(1));
        assert_eq!(backoff(1), Duration::from_secs(2));
        assert_eq!(backoff(2), Duration::from_secs(5));
        assert_eq!(backoff(3), Duration::from_secs(15));
        assert_eq!(backoff(4), Duration::from_secs(15));
        assert_eq!(backoff(99), Duration::from_secs(15));
    }
}
