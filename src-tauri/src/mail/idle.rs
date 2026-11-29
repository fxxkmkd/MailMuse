//! IMAP IDLE (RFC 2177).
//!
//! One long-lived connection per account sits in IDLE and tells the UI the
//! moment the server says the mailbox changed. That is the difference between
//! "refresh every N minutes" and mail arriving while you look at the list.
//!
//! Each watcher owns a blocking thread for the lifetime of the process: the
//! `imap` crate is synchronous, and holding a session open is exactly the point
//! of IDLE. Failures back off exponentially instead of hammering the server.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::error::ApiResult;
// `imap` is our own transport module here, so the crate needs an explicit path.
use ::imap::extensions::idle::WaitOutcome;

use crate::mail::{accounts, imap, sync};
use crate::model::Account;
use crate::state::AppState;

/// RFC 2177 recommends re-issuing IDLE at least every 29 minutes.
const KEEPALIVE: Duration = Duration::from_secs(29 * 60);
const MIN_BACKOFF: Duration = Duration::from_secs(5);
const MAX_BACKOFF: Duration = Duration::from_secs(300);

/// Blocking: returns once the selected mailbox changes.
fn wait_for_change(acc: &Account, cred: &imap::Credential) -> Result<(), String> {
    let mut session = imap::open(acc, cred)?;
    imap::send_id(&mut session);
    session
        .select("INBOX")
        .map_err(|e| format!("IDLE 打开收件箱失败: {e}"))?;

    // `keepalive` re-issues IDLE in place when the 29-minute timer fires, so
    // this only returns when the mailbox actually moved (or the link died).
    // The handle borrows the session mutably, hence the scoped block.
    let outcome = {
        let mut handle = session.idle();
        handle.timeout(KEEPALIVE).keepalive(true);
        handle.wait_while(::imap::extensions::idle::stop_on_any)
    };

    match outcome {
        Ok(WaitOutcome::MailboxChanged) | Ok(WaitOutcome::TimedOut) => {
            let _ = session.logout();
            Ok(())
        }
        Err(e) => Err(format!("IDLE 连接中断: {e}")),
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
    let idle_enabled = state.settings.read().unwrap_or_else(|e| e.into_inner()).get().sync.idle;
    if !idle_enabled {
        return;
    }
    for account in state.store.accounts.all() {
        if account.usable_transport() != "imap" || account.imap.host.is_empty() {
            continue;
        }
        let mut running = state.idle_accounts.lock().unwrap_or_else(|e| e.into_inner());
        if !running.insert(account.id.clone()) {
            continue;
        }
        drop(running);
        let state = state.clone();
        let account_id = account.id.clone();
        tauri::async_runtime::spawn(async move {
            watch(state.clone(), account_id.clone()).await;
            state
                .idle_accounts
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&account_id);
        });
    }
}

async fn watch(state: Arc<AppState>, account_id: String) {
    let mut backoff = MIN_BACKOFF;
    loop {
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
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
                continue;
            }
        };

        let acc = account.clone();
        let outcome = tokio::task::spawn_blocking(move || wait_for_change(&acc, &cred)).await;

        match outcome {
            Ok(Ok(())) => {
                backoff = MIN_BACKOFF;
                if let Ok(report) = sync::sync_account(state.clone(), &account_id, Some(30)).await {
                    if report.new_messages > 0 {
                        let _ = state.events.send(json!({
                            "type": "sync",
                            "accountId": report.account_id,
                            "mailbox": report.mailbox,
                            "newMessages": report.new_messages,
                            "total": report.total,
                            "at": crate::util::now_iso(),
                        }));
                    }
                }
            }
            Ok(Err(err)) => {
                eprintln!("[idle] {account_id}: {err}");
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
            Err(_) => {
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(MAX_BACKOFF);
            }
        }
    }
}

/// Probe that the server actually supports IDLE, for the account test button.
pub fn supports_idle(acc: &Account, cred: &imap::Credential) -> ApiResult<bool> {
    let mut session = imap::open(acc, cred).map_err(crate::error::ApiError::upstream)?;
    let caps = session
        .capabilities()
        .map_err(|e| crate::error::ApiError::upstream(format!("读取能力失败: {e}")))?;
    let has = caps.has_str("IDLE");
    let _ = session.logout();
    Ok(has)
}
