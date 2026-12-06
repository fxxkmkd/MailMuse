//! "Send later" queue.
//!
//! Scheduled messages are stored in `data/scheduled.jsonl` (via the generic
//! JSONL store) together with the exact payload the user confirmed, so a queued
//! mail survives a restart, a crash, or the app being closed to the tray. The
//! loop below wakes at most once every 15 s, delivers everything that is due
//! through the same code path as an immediate send, and then sleeps until the
//! next deadline.
//!
//! A delivery that fails is marked `failed` and left alone: retrying a message
//! that the SMTP server rejected (bad address, auth revoked) every 15 s forever
//! is worse than reporting it once. The failure is pushed to the UI as a
//! `scheduled` event and stays on disk for inspection.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use time::OffsetDateTime;

use crate::api::{deliver, SendRequest};
use crate::state::AppState;

/// Longest the loop sleeps while something is queued. Also bounds how long a
/// freshly queued message can wait for the loop to notice it.
const MAX_TICK: Duration = Duration::from_secs(15);

pub fn spawn(state: Arc<AppState>) {
    if state
        .scheduler_started
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }
    tauri::async_runtime::spawn(async move { run(state).await });
}

async fn run(state: Arc<AppState>) {
    loop {
        let wait = tick(&state)
            .await
            .unwrap_or(MAX_TICK)
            .min(MAX_TICK)
            .max(Duration::from_secs(1));
        tokio::time::sleep(wait).await;
    }
}

/// Deliver everything that is due; return how long to sleep until the next one.
async fn tick(state: &Arc<AppState>) -> Option<Duration> {
    if !state.vault.is_unlocked() {
        return Some(MAX_TICK);
    }
    let now = OffsetDateTime::now_utc();
    let mut next: Option<OffsetDateTime> = None;

    // A prior process may have exited after marking a message as sending but
    // before recording the SMTP/EWS result. Never resend it automatically: the
    // provider may already have accepted it, so an automatic retry could
    // duplicate mail. Surface the uncertain outcome for the user to inspect.
    {
        let _guard = state.scheduled_lock.lock().await;
        for mut job in state
            .store
            .scheduled
            .all()
            .into_iter()
            .filter(|job| job.status == "sending")
        {
            job.status = "uncertain".into();
            job.last_error = "应用关闭时发送结果未知；请检查已发送邮件后再决定是否重发".into();
            let _ = state.store.scheduled.put(job);
        }
    }

    let mut jobs = state.store.scheduled.all();
    jobs.sort_by(|a, b| a.send_at.cmp(&b.send_at));

    for job in jobs {
        if !state.vault.is_unlocked() {
            return Some(MAX_TICK);
        }
        if job.status != "pending" {
            continue;
        }
        let at = match OffsetDateTime::parse(
            &job.send_at,
            &time::format_description::well_known::Rfc3339,
        ) {
            Ok(at) => at.to_offset(time::UtcOffset::UTC),
            Err(_) => {
                // Unparsable timestamp: it can never be delivered.
                let _ = state.store.scheduled.delete(&job.id);
                continue;
            }
        };
        if at > now {
            next = Some(at);
            continue;
        }

        let sending = {
            // Cancellation and the pending→sending transition must be atomic
            // with respect to each other. Otherwise a click can delete a job
            // after this loop has selected it but before it sends.
            let _guard = state.scheduled_lock.lock().await;
            let Some(mut current) = state.store.scheduled.get(&job.id) else {
                continue;
            };
            if current.status != "pending" {
                continue;
            }
            let current_at = match OffsetDateTime::parse(
                &current.send_at,
                &time::format_description::well_known::Rfc3339,
            ) {
                Ok(at) => at.to_offset(time::UtcOffset::UTC),
                Err(_) => {
                    let _ = state.store.scheduled.delete(&current.id);
                    continue;
                }
            };
            if current_at > OffsetDateTime::now_utc() {
                next = Some(next.map_or(current_at, |old: OffsetDateTime| old.min(current_at)));
                continue;
            }
            current.status = "sending".into();
            current.last_error.clear();
            if let Err(error) = state.store.scheduled.put(current.clone()) {
                crate::trace::log(&format!(
                    "schedule | 无法记录发送状态 {}，已跳过发送: {error}",
                    current.id
                ));
                continue;
            }
            current
        };
        let subject = sending
            .payload
            .get("subject")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        match serde_json::from_value::<SendRequest>(sending.payload.clone()) {
            Ok(mail) => match deliver(state, mail).await {
                Ok(_) => {
                    if state.store.scheduled.delete(&sending.id).unwrap_or(false) {
                        state.store.scheduled.compact_now();
                    }
                    let _ = state.events.send(json!({
                        "type": "scheduled",
                        "ok": true,
                        "id": sending.id,
                        "subject": subject,
                    }));
                }
                Err(err) => {
                    let mut failed = sending.clone();
                    if state.vault.is_unlocked() {
                        failed.status = "failed".into();
                        failed.last_error = err.message.clone();
                    } else {
                        failed.status = "uncertain".into();
                        failed.last_error =
                            "保险库锁定时发送结果未知；请检查已发送邮件后再决定是否重发".into();
                    }
                    let _ = state.store.scheduled.put(failed);
                    let _ = state.events.send(json!({
                        "type": "scheduled",
                        "ok": false,
                        "id": sending.id,
                        "subject": subject,
                        "error": err.message,
                    }));
                }
            },
            Err(err) => {
                let mut failed = sending.clone();
                failed.status = "failed".into();
                failed.last_error = format!("排期数据损坏: {err}");
                let _ = state.store.scheduled.put(failed);
            }
        }
    }

    next.map(|at| Duration::from_secs((at - now).whole_seconds().max(0) as u64).min(MAX_TICK))
}
