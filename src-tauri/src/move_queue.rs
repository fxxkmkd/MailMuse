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

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use crate::mail::{accounts, ews, imap};
use crate::model::{Account, Message};
use crate::state::AppState;

/// What the queue has to do with one message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveKind {
    /// Re-file it: `role` says where.
    File,
    /// Remove it from the server for good (垃圾箱里的 彻底删除).
    Purge,
}

/// One pending cloud operation.
#[derive(Debug, Clone)]
pub struct MoveJob {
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
}

impl MoveJob {
    /// Build the job for moving `message` to `role`.
    pub fn file(message: &Message, role: &str) -> Self {
        Self {
            account_id: message.account_id.clone(),
            message_id: message.id.clone(),
            mailbox: message.mailbox.clone(),
            uid: message.uid,
            remote_id: message.remote_id.clone(),
            change_key: message.change_key.clone(),
            header_id: message.message_id.clone(),
            role: role.to_string(),
            kind: MoveKind::File,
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
    /// A worker task is draining this account right now.
    running: bool,
}

/// The queue itself. One `Mutex` guards every account's state; the lock is only
/// held to touch the bookkeeping, never across a network call.
#[derive(Default)]
pub struct MoveQueue {
    inner: Mutex<HashMap<String, AccountQueue>>,
}

impl MoveQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue `job` and make sure a worker is draining its account.
    ///
    /// Returns `true` when the job was newly queued, `false` when it was folded
    /// into a job that had not started yet.
    pub fn enqueue(state: &Arc<AppState>, job: MoveJob) -> bool {
        let account_id = job.account_id.clone();
        let (queued, should_spawn) = {
            let mut guard = state.moves.inner.lock().unwrap_or_else(|e| e.into_inner());
            let queue = guard.entry(account_id.clone()).or_default();
            // Coalesce with a job that is still waiting. A job already handed to
            // the worker is *not* touched: it may be mid-flight, and rewriting
            // its destination would make the server write land out of order.
            let queued = fold(queue, job);
            // Only one worker per account: it drains the queue in order.
            let spawn = !queue.running;
            queue.running = true;
            (queued, spawn)
        };
        if should_spawn {
            tauri::async_runtime::spawn(drain(state.clone(), account_id));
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
}

/// Add `job` to `queue`, folding it into a not-yet-started job for the same
/// message. Returns `true` when it became a new entry.
fn fold(queue: &mut AccountQueue, job: MoveJob) -> bool {
    match queue
        .jobs
        .iter_mut()
        .find(|pending| pending.message_id == job.message_id)
    {
        Some(pending) => {
            pending.role = job.role;
            pending.kind = job.kind;
            pending.mailbox = job.mailbox;
            pending.uid = job.uid;
            false
        }
        None => {
            queue.jobs.push_back(job);
            true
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
                Some(job) => Some(job),
                None => {
                    queue.running = false;
                    return;
                }
            }
        };
        let Some(job) = job else { return };
        run(&state, &job).await;
    }
}

/// Push one job to the server. Every failure is logged and swallowed: the local
/// store already holds the user's intent, and the next sync reconciles.
async fn run(state: &Arc<AppState>, job: &MoveJob) {
    let Some(account) = state.store.accounts.get(&job.account_id) else {
        // Account deleted between the click and the worker: nothing to push.
        return;
    };
    let transport = account.usable_transport().to_string();
    if !matches!(transport.as_str(), "imap" | "ews") {
        // POP3 / MAPI have no server-side folders; the local row is the record.
        return;
    }
    let cred = match accounts::credential(state, &account).await {
        Ok(cred) => cred,
        Err(err) => {
            crate::trace::log(&format!(
                "move | 取凭据失败，云端同步跳过（本地已生效）: {}",
                err.message
            ));
            return;
        }
    };
    let outcome = if transport == "imap" {
        imap_job(&account, &cred, job).await
    } else {
        ews_job(state, &account, &cred, job).await
    };
    match outcome {
        Ok(note) => crate::trace::log(&format!(
            "move | {transport} {} → {}: {note}",
            job.message_id,
            if job.kind == MoveKind::Purge {
                "彻底删除"
            } else {
                job.role.as_str()
            }
        )),
        Err(err) => crate::trace::log(&format!(
            "move | {transport} 云端同步失败（本地已生效，等下次同步重试）: {err}"
        )),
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
            imap::move_message(&acc, &credential, &mailbox, uid, &target)?;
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
    let http = state.http();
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
        assert!(fold(&mut queue, MoveJob::file(&message("m1"), "trash")));
        assert!(!fold(&mut queue, MoveJob::file(&message("m1"), "archive")));
        assert_eq!(queue.jobs.len(), 1);
        assert_eq!(queue.jobs[0].role, "archive");
        // A different message is its own job.
        assert!(fold(&mut queue, MoveJob::file(&message("m2"), "trash")));
        assert_eq!(queue.jobs.len(), 2);
        // A purge replaces the pending destination for the same message.
        assert!(!fold(&mut queue, MoveJob::purge(&message("m2"))));
        assert_eq!(queue.jobs.len(), 2);
        assert_eq!(queue.jobs[1].kind, MoveKind::Purge);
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
