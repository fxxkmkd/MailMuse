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

use chrono::{DateTime, Utc};
use serde_json::json;

use crate::api::{deliver, SendRequest};
use crate::state::AppState;

/// Longest the loop sleeps while something is queued. Also bounds how long a
/// freshly queued message can wait for the loop to notice it.
const MAX_TICK: Duration = Duration::from_secs(15);

pub fn spawn(state: Arc<AppState>) {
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
    let now = Utc::now();
    let mut next: Option<DateTime<Utc>> = None;

    let mut jobs = state.store.scheduled.all();
    jobs.sort_by(|a, b| a.send_at.cmp(&b.send_at));

    for job in jobs {
        if job.status != "pending" {
            continue;
        }
        let at = match DateTime::parse_from_rfc3339(&job.send_at) {
            Ok(at) => at.with_timezone(&Utc),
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

        let subject = job
            .payload
            .get("subject")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        match serde_json::from_value::<SendRequest>(job.payload.clone()) {
            Ok(mail) => match deliver(state, mail).await {
                Ok(_) => {
                    let _ = state.store.scheduled.delete(&job.id);
                    let _ = state.events.send(json!({
                        "type": "scheduled",
                        "ok": true,
                        "subject": subject,
                    }));
                }
                Err(err) => {
                    let mut failed = job.clone();
                    failed.status = "failed".into();
                    failed.last_error = err.message.clone();
                    let _ = state.store.scheduled.put(failed);
                    let _ = state.events.send(json!({
                        "type": "scheduled",
                        "ok": false,
                        "subject": subject,
                        "error": err.message,
                    }));
                }
            },
            Err(err) => {
                let mut failed = job.clone();
                failed.status = "failed".into();
                failed.last_error = format!("排期数据损坏: {err}");
                let _ = state.store.scheduled.put(failed);
            }
        }
    }

    next.map(|at| (at - now).to_std().unwrap_or(MAX_TICK))
}
