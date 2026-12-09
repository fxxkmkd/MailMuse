//! Cloud half of a folder move, drained in the background.
//!
//! Every 删除 / 归档 / 标为垃圾 / 移动 command commits the new `folder_role` to
//! the local store **first** and returns, so the list, the reader and the
//! sidebar badges update in the same tick as the click. The IMAP `MOVE` /
//! `UID EXPUNGE` or EWS `MoveItem` that has to happen afterwards can take
//! seconds on a slow server, and it must never block the click that caused it.
//!
//! That leaves a queue with three properties this module has to provide:
//!
//! * **Per-account FIFO.** Two moves of the same message, or a move followed by
//!   a permanent delete, must reach the server in the order the user asked for
//!   them. Accounts do not wait for each other.
//! * **Coalescing.** Clicking 归档 twice before a worker picks the job up is one
//!   cloud write, not two (which is what produced the "找不到该邮件" toast from a
//!   server that had already moved the message).
//! * **Idempotence.** If the message is already where the user wants it — or is
//!   already gone — the job is done, not failed. Nothing here ever surfaces an
//!   error: the local state is authoritative and a retry is the next sync's job.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::mail::{accounts, ews, imap};
use crate::model::{Account, Message};
use crate::state::AppState;

/// What the queue has to do with one message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MoveKind {
    /// Re-file it: `role` says where.
    File,
    /// Remove it from the server for good (垃圾箱里的 彻底删除).
    Purge,
}

/// One pending cloud operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveJob {
    /// Unique durable id; a newer write can queue while an older write is in flight.
    /// The JSONL store requires every row's key to be serialized as `id`.
    #[serde(rename = "id", alias = "jobId")]
    pub job_id: String,
    pub account_id: String,
    /// Local store id. Doubles as the coalescing key: one message can only have
    /// one pending destination.
    pub message_id: String,
    /// Mailbox the message was in when the user acted — the one to address it
    /// in. `uid` may be stale (another client re-filed it); the IMAP path
    /// re-locates the message by `header_id` before touching it.
    pub mailbox: String,
    pub uid: u32,
    /// EWS `ItemId` / `ChangeKey`. Empty for IMAP.
    pub remote_id: String,
    pub change_key: String,
    /// RFC 5322 `Message-ID`, used to find the message again when the UID moved.
    pub header_id: String,
    /// Target role (`trash`, `archive`, `spam`, `inbox`, a custom label).
    pub role: String,
    pub kind: MoveKind,
    /// Stable FIFO position, preserved when a pending destination is coalesced.
    #[serde(default)]
    pub queued_at: i64,
}

impl MoveJob {
    /// Build the job for moving `message` to `role`.
    pub fn file(message: &Message, role: &str) -> Self {
        Self {
            job_id: crate::util::new_id("mv_"),
            account_id: message.account_id.clone(),
            message_id: message.id.clone(),
            mailbox: message.mailbox.clone(),
            uid: message.uid,
            remote_id: message.remote_id.clone(),
            change_key: message.change_key.clone(),
            header_id: message.message_id.clone(),
            role: role.to_string(),
            kind: MoveKind::File,
            queued_at: crate::util::now_ms(),
        }
    }

    /// Build the job for removing `message` from the server for good.
    pub fn purge(message: &Message) -> Self {
        Self {
            role: String::new(),
            kind: MoveKind::Purge,
            ..Self::file(message, "")
        }
    }
}

#[derive(Default)]
struct AccountQueue {
    jobs: VecDeque<MoveJob>,
    in_flight: Option<String>,
    /// A worker task is draining this account right now.
    running: bool,
    retry_waiting: bool,
}

/// The queue itself. One `Mutex` guards every account's state; the lock is only
/// held to touch the bookkeeping, never across a network call.
#[derive(Default)]
pub struct MoveQueue {
    inner: Mutex<HashMap<String, AccountQueue>>,
    /// Strictly increasing wall-clock nanoseconds used to restore FIFO order
    /// from JSONL, including actions queued in the same millisecond.
    last_queued_at: AtomicI64,
}

impl MoveQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue `job` and make sure a worker is draining its account.
    ///
    /// Returns `true` when the job was newly queued, `false` when it was folded
    /// into a job that had not started yet.
    pub fn enqueue(state: &Arc<AppState>, mut job: MoveJob) -> bool {
        job.queued_at = state.moves.next_queued_at();
        let account_id = job.account_id.clone();
        let (queued, should_spawn) = {
            let mut guard = state.moves.inner.lock().unwrap_or_else(|e| e.into_inner());
            let queue = guard.entry(account_id.clone()).or_default();
            // Coalesce with a job that is still waiting. A job already handed to
            // the worker is *not* touched: it may be mid-flight, and rewriting
            // its destination would make the server write land out of order.
            let (queued, persisted) = fold(queue, job);
            if let Err(error) = state.store.move_jobs.put(persisted.clone()) {
                crate::trace::log(&format!(
                    "move | 持久化队列失败 {}: {error}",
                    persisted.message_id
                ));
            }
            // Only one worker per account: it drains the queue in order.
            let spawn = !queue.running && !queue.retry_waiting;
            if spawn {
                queue.running = true;
            }
            (queued, spawn)
        };
        if should_spawn {
            start_drain(state.clone(), account_id);
        }
        queued
    }

    /// Forget everything queued for an account.
    ///
    /// Called when the account is deleted: those jobs have no mailbox left to
    /// write to. A worker that is already draining is not interrupted — it
    /// re-reads the account store, finds nothing, and stops on its own.
    pub fn clear(&self, account_id: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.remove(account_id);
    }

    /// Restore queued cloud writes before background sync starts.
    pub fn restore(state: &Arc<AppState>) {
        let mut jobs = state.store.move_jobs.all();
        if let Some(latest) = jobs.iter().map(|job| job.queued_at).max() {
            state
                .moves
                .last_queued_at
                .fetch_max(latest, Ordering::Relaxed);
        }
        jobs.sort_by(|a, b| {
            a.queued_at
                .cmp(&b.queued_at)
                .then(a.message_id.cmp(&b.message_id))
        });
        let accounts: Vec<String> = {
            let mut guard = state.moves.inner.lock().unwrap_or_else(|e| e.into_inner());
            for job in jobs {
                let account_id = job.account_id.clone();
                let queue = guard.entry(account_id).or_default();
                if queue.in_flight.as_deref() != Some(job.job_id.as_str())
                    && !queue
                        .jobs
                        .iter()
                        .any(|pending| pending.job_id == job.job_id)
                {
                    queue.jobs.push_back(job);
                }
            }
            guard
                .iter_mut()
                .filter_map(|(id, queue)| {
                    if queue.jobs.is_empty() || queue.running {
                        return None;
                    }
                    queue.running = true;
                    Some(id.clone())
                })
                .collect()
        };
        for account_id in accounts {
            start_drain(state.clone(), account_id);
        }
    }

    fn next_queued_at(&self) -> i64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
            .min(i64::MAX as u128) as i64;
        let mut last = self.last_queued_at.load(Ordering::Relaxed);
        loop {
            let next = now.max(last.saturating_add(1));
            match self.last_queued_at.compare_exchange_weak(
                last,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return next,
                Err(actual) => last = actual,
            }
        }
    }
}

fn start_drain(state: Arc<AppState>, account_id: String) {
    tauri::async_runtime::spawn(drain(state, account_id));
}

/// Add `job` to `queue`, folding it into a not-yet-started job for the same
/// message. Returns `true` when it became a new entry.
fn fold(queue: &mut AccountQueue, job: MoveJob) -> (bool, MoveJob) {
    match queue
        .jobs
        .iter_mut()
        .rev()
        .find(|pending| pending.message_id == job.message_id)
    {
        Some(pending) => {
            pending.role = job.role;
            pending.kind = job.kind;
            pending.mailbox = job.mailbox;
            pending.uid = job.uid;
            pending.remote_id = job.remote_id;
            pending.change_key = job.change_key;
            pending.header_id = job.header_id;
            (false, pending.clone())
        }
        None => {
            queue.jobs.push_back(job.clone());
            (true, job)
        }
    }
}

/// Drain one account's queue, one job at a time.
async fn drain(state: Arc<AppState>, account_id: String) {
    loop {
        let job = {
            let mut guard = state.moves.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(queue) = guard.get_mut(&account_id) else {
                return;
            };
            match queue.jobs.pop_front() {
                Some(job) => {
                    queue.in_flight = Some(job.job_id.clone());
                    Some(job)
                }
                None => {
                    queue.running = false;
                    return;
                }
            }
        };
        let Some(job) = job else { return };
        let completed = run(&state, &job).await;
        {
            let mut guard = state.moves.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(queue) = guard.get_mut(&account_id) {
                if queue.in_flight.as_deref() == Some(job.job_id.as_str()) {
                    queue.in_flight = None;
                }
            }
        }
        if !state.vault.is_unlocked() {
            let mut guard = state.moves.inner.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(queue) = guard.get_mut(&account_id) {
                queue.jobs.push_front(job);
                queue.running = false;
            }
            return;
        }
        if completed {
            if let Err(error) = state.store.move_jobs.delete(&job.job_id) {
                crate::trace::log(&format!(
                    "move | 清理已完成队列失败 {}: {error}",
                    job.message_id
                ));
            }
            continue;
        }

        let schedule_retry = {
            let mut guard = state.moves.inner.lock().unwrap_or_else(|e| e.into_inner());
            let Some(queue) = guard.get_mut(&account_id) else {
                return;
            };
            queue.jobs.push_front(job);
            queue.running = false;
            if queue.retry_waiting {
                false
            } else {
                queue.retry_waiting = true;
                true
            }
        };
        if schedule_retry {
            let state = state.clone();
            let account_id = account_id.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                let should_run = {
                    let mut guard = state.moves.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(queue) = guard.get_mut(&account_id) else {
                        return;
                    };
                    queue.retry_waiting = false;
                    if queue.running || queue.jobs.is_empty() {
                        false
                    } else {
                        queue.running = true;
                        true
                    }
                };
                if should_run {
                    start_drain(state, account_id);
                }
            });
        }
        return;
    }
}

/// Push one job to the server. Every failure is logged and swallowed: the local
/// store already holds the user's intent, and the next sync reconciles.
async fn run(state: &Arc<AppState>, job: &MoveJob) -> bool {
    if !state.vault.is_unlocked() {
        return false;
    }
    let Some(account) = state.store.accounts.get(&job.account_id) else {
        // Account deleted between the click and the worker: nothing to push.
        return true;
    };
    let transport = account.usable_transport().to_string();
    if transport == "imap" && job.uid == 0 {
        crate::trace::log(&format!(
            "move | {} 是本地合成副本，没有服务器 UID；仅保留本地文件夹状态",
            job.message_id
        ));
        return true;
    }
    if !matches!(transport.as_str(), "imap" | "ews") {
        // POP3 / MAPI have no server-side folders; the local row is the record.
        return true;
    }
    let cred = match accounts::credential(state, &account).await {
        Ok(cred) => cred,
        Err(err) => {
            crate::trace::log(&format!(
                "move | 取凭据失败，云端同步跳过（本地已生效）: {}",
                err.message
            ));
            return false;
        }
    };
    if !state.vault.is_unlocked() {
        return false;
    }
    let outcome = if transport == "imap" {
        imap_job(&account, &cred, job).await
    } else {
        ews_job(state, &account, &cred, job).await
    };
    match outcome {
        Ok(note) => {
            crate::trace::log(&format!(
                "move | {transport} {} → {}: {note}",
                job.message_id,
                if job.kind == MoveKind::Purge {
                    "彻底删除"
                } else {
                    job.role.as_str()
                }
            ));
            true
        }
        Err(err) => {
            crate::trace::log(&format!(
                "move | {transport} 云端同步失败（本地已生效，稍后自动重试）: {err}"
            ));
            false
        }
    }
}

async fn imap_job(
    account: &Account,
    cred: &imap::Credential,
    job: &MoveJob,
) -> Result<String, String> {
    let acc = account.clone();
    let credential = cred.clone();
    let mailbox = job.mailbox.clone();
    let uid = job.uid;
    let header = job.header_id.clone();
    let role = job.role.clone();
    let kind = job.kind;
    tokio::task::spawn_blocking(move || match kind {
        MoveKind::Purge => {
            imap::purge_message(&acc, &credential, &mailbox, uid, &header)?;
            Ok("已从服务器删除".to_string())
        }
        MoveKind::File if role.eq_ignore_ascii_case("archive") => {
            let plan = imap::archive_message(&acc, &credential, &mailbox, uid, &header)?;
            Ok(match plan {
                imap::ArchivePlan::Folder(target) => format!("已移入 {target}"),
                imap::ArchivePlan::DropInboxLabel => "已移除 Inbox 标签（Gmail 归档）".to_string(),
                imap::ArchivePlan::LocalOnly => "服务器无归档文件夹，仅本地归档".to_string(),
            })
        }
        MoveKind::File => {
            let target = imap::resolve_folder(&acc, &credential, &role)?;
            imap::move_message(&acc, &credential, &mailbox, uid, &header, &target)?;
            Ok(format!("已移入 {target}"))
        }
    })
    .await
    .map_err(|e| format!("IMAP 任务失败: {e}"))?
}

async fn ews_job(
    state: &Arc<AppState>,
    account: &Account,
    cred: &imap::Credential,
    job: &MoveJob,
) -> Result<String, String> {
    if job.remote_id.is_empty() {
        return Err("该邮件没有 EWS ItemId，无法回写服务器".into());
    }
    let http = state.http_ews();
    match job.kind {
        MoveKind::Purge => {
            ews::delete_item(&http, account, cred, &job.remote_id, &job.change_key, true).await?;
            Ok("已从服务器彻底删除".into())
        }
        MoveKind::File => {
            // Only the system roles have a distinguished id; anything else is a
            // folder the user made, which `MoveItem` can only address by the
            // `FolderId` a lookup hands back.
            if matches!(
                job.role.to_ascii_lowercase().as_str(),
                "inbox" | "sent" | "drafts" | "trash" | "spam" | "archive"
            ) {
                ews::move_item(
                    &http,
                    account,
                    cred,
                    &job.remote_id,
                    &job.change_key,
                    &job.role,
                )
                .await?;
                return Ok(format!("已移入 {}", job.role));
            }
            let folder_id = ews::resolve_folder_id(&http, account, cred, &job.role).await?;
            ews::move_item_to_folder(
                &http,
                account,
                cred,
                &job.remote_id,
                &job.change_key,
                &folder_id,
            )
            .await?;
            Ok(format!("已移入 {}", job.role))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Address, Flags};

    fn message(id: &str) -> Message {
        Message {
            id: id.to_string(),
            account_id: "a".into(),
            mailbox: "INBOX".into(),
            uid: 7,
            message_id: "<x@y>".into(),
            in_reply_to: None,
            references: vec![],
            from: Address {
                name: "n".into(),
                email: "e@x".into(),
            },
            to: vec![],
            cc: vec![],
            bcc: vec![],
            reply_to: None,
            subject: "s".into(),
            date: "2026-01-01T00:00:00Z".into(),
            snippet: String::new(),
            text: String::new(),
            html: None,
            flags: Flags::default(),
            size: 0,
            attachments: vec![],
            labels: vec![],
            snooze_until: None,
            folder_role: "inbox".into(),
            local_move_at: None,
            flags_updated_at: None,
            flagged_updated_at: None,
            remote_id: String::new(),
            change_key: String::new(),
            ews_body_pending: false,
            imap_body_pending: false,
            priority: crate::classifier::NORMAL,
            priority_source: "auto".into(),
            bulk_hint: false,
            otp: String::new(),
            list_unsubscribe: String::new(),
            list_unsubscribe_post: false,
        }
    }

    /// A second click on the same message before the worker starts is one job
    /// whose destination is the newest one — not two cloud writes.
    #[test]
    fn repeated_moves_of_one_message_coalesce() {
        let mut queue = AccountQueue::default();
        let first = MoveJob::file(&message("m1"), "trash");
        let first_id = first.job_id.clone();
        assert!(fold(&mut queue, first).0);
        assert!(!fold(&mut queue, MoveJob::file(&message("m1"), "archive")).0);
        assert_eq!(queue.jobs.len(), 1);
        assert_eq!(queue.jobs[0].job_id, first_id);
        assert_eq!(queue.jobs[0].role, "archive");
        // A different message is its own job.
        assert!(fold(&mut queue, MoveJob::file(&message("m2"), "trash")).0);
        assert_eq!(queue.jobs.len(), 2);
        // A purge replaces the pending destination for the same message.
        assert!(!fold(&mut queue, MoveJob::purge(&message("m2"))).0);
        assert_eq!(queue.jobs.len(), 2);
        assert_eq!(queue.jobs[1].kind, MoveKind::Purge);
    }

    /// Once a worker has popped a message, a later move must get its own
    /// durable id. Deleting the in-flight job after it completes must not also
    /// tombstone the newer destination queued behind it.
    #[test]
    fn a_move_queued_behind_an_in_flight_job_keeps_a_distinct_id() {
        let mut queue = AccountQueue::default();
        let first = MoveJob::file(&message("m1"), "trash");
        let first_id = first.job_id.clone();
        assert!(fold(&mut queue, first).0);
        let in_flight = queue.jobs.pop_front().expect("first job");

        let next = MoveJob::file(&message("m1"), "archive");
        let next_id = next.job_id.clone();
        assert!(fold(&mut queue, next).0);
        assert_ne!(in_flight.job_id, next_id);
        assert_eq!(queue.jobs.len(), 1);
        assert_eq!(queue.jobs[0].job_id, next_id);
        assert_ne!(first_id, next_id);
    }

    #[test]
    fn a_new_move_coalesces_into_the_latest_pending_job_for_that_message() {
        let mut queue = AccountQueue::default();
        let original = MoveJob::file(&message("m1"), "trash");
        let newer = MoveJob::file(&message("m1"), "archive");
        let newer_id = newer.job_id.clone();
        // A failed in-flight operation can be requeued ahead of a newer job
        // for the same message, so duplicates may legitimately be pending.
        queue.jobs.push_back(original);
        queue.jobs.push_back(newer);

        let result = fold(&mut queue, MoveJob::file(&message("m1"), "spam"));
        assert!(!result.0);
        assert_eq!(queue.jobs.len(), 2);
        assert_eq!(queue.jobs[0].role, "trash");
        assert_eq!(queue.jobs[1].job_id, newer_id);
        assert_eq!(queue.jobs[1].role, "spam");
        assert_eq!(result.1.job_id, newer_id);
    }

    #[test]
    fn durable_queue_positions_are_strictly_increasing() {
        let queue = MoveQueue::new();
        let first = queue.next_queued_at();
        let second = queue.next_queued_at();
        assert!(second > first);
    }

    #[test]
    fn move_jobs_survive_jsonl_reload_and_can_be_tombstoned_by_job_id() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-move-job-store-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("move_jobs.jsonl");
        let job = MoveJob::file(&message("m1"), "archive");
        {
            let store = crate::store::Jsonl::<MoveJob>::open(&path);
            store.put(job.clone()).unwrap();
        }
        {
            let store = crate::store::Jsonl::<MoveJob>::open(&path);
            let restored = store.get(&job.job_id).expect("restored queued move");
            assert_eq!(restored.message_id, job.message_id);
            assert!(store.delete(&job.job_id).unwrap());
        }
        let store = crate::store::Jsonl::<MoveJob>::open(&path);
        assert!(store.all().is_empty());
        drop(store);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_purge_job_forgets_the_target_role() {
        let job = MoveJob::purge(&message("m2"));
        assert_eq!(job.kind, MoveKind::Purge);
        assert!(job.role.is_empty());
        assert_eq!(job.mailbox, "INBOX");
        assert_eq!(job.header_id, "<x@y>");
    }
}
