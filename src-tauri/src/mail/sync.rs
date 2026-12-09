//! Unified sync: pick the transport, fetch, merge, persist.
//!
//! Local-only state (labels, snooze) survives re-syncs; server flags win for
//! `seen` **unless** a local read/unread has not been confirmed by the server
//! yet (`Message::flags_updated_at`), because merging the stale snapshot is
//! what resurrected the unread badge. A local star is never dropped either,
//! since plenty of IMAP servers do not round-trip `\Flagged` reliably.
//!
//! Fetching is incremental on every transport, because re-downloading the
//! visible page on each tick is what makes a mail client feel slow:
//!
//! * **IMAP** — two phases. The window is read as `UID FLAGS` metadata, then
//!   only UIDs the store has never seen are asked for their body. UIDs are
//!   only meaningful inside one `UIDVALIDITY`, so the cursor is stored with it
//!   and a renewed validity drops the mailbox instead of silently stalling.
//! * **POP3** — `UIDL` is compared against the local rows; known messages are
//!   never `RETR`-ed again.
//! * **EWS** — `FindItem` (headers, no bodies) filters the ids already stored,
//!   so `GetItem` only carries genuinely new mail.
//!
//! MAPI is the exception: Outlook's profile hands over a folder copy per call.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::Arc;

use crate::error::{ApiError, ApiResult};
use crate::mail::{accounts, ews, imap, mapi, mime, pop3, providers};
use crate::model::{Flags, Message};
use crate::state::AppState;
use crate::store::Store;
use crate::util::now_iso;

/// Server-side identity for transports whose item id is opaque (EWS).
///
/// IMAP and POP3 address a message by its `uid`, so they leave this empty. EWS
/// needs the literal `ItemId` *and* its current `ChangeKey` to write a flag
/// back, and neither can be recovered from the hashed `uid`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteRef {
    pub id: String,
    pub change_key: String,
}

/// One remote row: a message body when it was downloaded, or flags only for a
/// UID whose body the local store already holds.
///
/// `parsed == None` is what makes a routine re-sync cheap: the server still
/// reports the flags, so `\Seen` and moves keep flowing in, but nothing is
/// transferred beyond the metadata that was already read in phase 1.
pub struct RemoteRow {
    pub uid: u32,
    pub flags: Flags,
    pub parsed: Option<mime::Parsed>,
    /// Opaque transport identity (EWS ItemId, POP3 UIDL, or MAPI EntryId).
    pub remote: Option<RemoteRef>,
    ews_body_pending: Option<bool>,
    imap_body_pending: Option<bool>,
}

impl RemoteRow {
    /// A row whose body came down with this fetch.
    pub fn body(uid: u32, flags: Flags, parsed: mime::Parsed) -> Self {
        Self {
            uid,
            flags,
            parsed: Some(parsed),
            remote: None,
            ews_body_pending: None,
            imap_body_pending: None,
        }
    }

    /// A row that only refreshes flags: the body is already in the store.
    pub fn flags_only(uid: u32, flags: Flags) -> Self {
        Self {
            uid,
            flags,
            parsed: None,
            remote: None,
            ews_body_pending: None,
            imap_body_pending: None,
        }
    }

    /// Attach the EWS identity so a later star/read can be written back.
    pub fn with_remote(mut self, id: &str, change_key: &str) -> Self {
        if !id.is_empty() {
            self.remote = Some(RemoteRef {
                id: id.to_string(),
                change_key: change_key.to_string(),
            });
        }
        self
    }

    fn pending_ews_body(mut self) -> Self {
        self.ews_body_pending = Some(true);
        self
    }

    fn complete_ews_body(mut self) -> Self {
        self.ews_body_pending = Some(false);
        self
    }

    pub(crate) fn pending_imap_body(mut self) -> Self {
        self.imap_body_pending = Some(true);
        self
    }

    pub(crate) fn complete_imap_body(mut self) -> Self {
        self.imap_body_pending = Some(false);
        self
    }
}

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub account_id: String,
    pub mailbox: String,
    pub transport: String,
    pub fetched: usize,
    pub total: u32,
    #[serde(flatten)]
    changes: PersistReport,
}

async fn mark_sync_success(state: &AppState, account_id: &str) {
    if state.account_is_removing(account_id) {
        return;
    }
    let write_lock = state.account_write_lock(account_id);
    let _write_guard = write_lock.lock().await;
    if state.account_is_removing(account_id) {
        return;
    }
    let Some(mut account) = state.store.accounts.get(account_id) else {
        return;
    };
    account.last_sync_at = Some(now_iso());
    account.status = "ok".into();
    account.status_message.clear();
    let _ = state.store.accounts.put(account);
}

type FetchResult = (Vec<RemoteRow>, u32, String, Option<(u32, u32)>);
const EWS_PAGE_SIZE: u32 = 50;

fn removal_error() -> ApiError {
    ApiError::bad("邮箱正在删除，已取消同步")
}

/// Acquire the account sync lock unless removal begins first. This prevents
/// queued poll, folder, and manual sync requests from running after deletion
/// has started and later writing a stale account snapshot back to disk.
pub async fn acquire_sync_guard(
    state: &Arc<AppState>,
    account_id: &str,
) -> ApiResult<tokio::sync::OwnedMutexGuard<()>> {
    let mut removal = state.account_removal_receiver(account_id);
    if state.account_is_removing(account_id) {
        return Err(removal_error());
    }
    let lock = state.sync_lock(account_id);
    tokio::select! {
        biased;
        _ = removal.changed() => Err(removal_error()),
        guard = lock.lock_owned() => {
            if state.account_is_removing(account_id) {
                Err(removal_error())
            } else {
                Ok(guard)
            }
        }
    }
}

/// Race an async network operation against account removal. Dropping the
/// future aborts in-flight HTTP requests, and the final flag check discards a
/// response that arrives at the same time as the delete request.
pub async fn cancel_on_account_removal<T, F>(
    state: &AppState,
    account_id: &str,
    future: F,
) -> ApiResult<T>
where
    F: Future<Output = ApiResult<T>>,
{
    let mut removal = state.account_removal_receiver(account_id);
    if state.account_is_removing(account_id) {
        return Err(removal_error());
    }
    tokio::select! {
        biased;
        _ = removal.changed() => Err(removal_error()),
        result = future => {
            if state.account_is_removing(account_id) {
                Err(removal_error())
            } else {
                result
            }
        }
    }
}

pub fn ensure_account_active(state: &AppState, account_id: &str) -> ApiResult<()> {
    if state.account_is_removing(account_id) {
        Err(removal_error())
    } else {
        Ok(())
    }
}

impl SyncReport {
    pub fn new_messages(&self) -> usize {
        self.changes.new_messages
    }
}

#[derive(Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PersistReport {
    new_messages: usize,
    new_read_messages: usize,
    messages_changed: bool,
}

pub async fn sync_account(
    state: Arc<AppState>,
    account_id: &str,
    limit: Option<u32>,
) -> ApiResult<SyncReport> {
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法同步邮件"));
    }
    // Serialise fetch+persist per account: a background poll and a manual
    // "立即同步" hitting the same mailbox would otherwise interleave and the
    // older result would overwrite newer flags. The lock Arc outlives the
    // guard (declared first), which is what makes the borrow checker happy
    // while `state` still moves into the body below.
    let _guard = acquire_sync_guard(&state, account_id).await?;
    sync_account_locked(state, account_id, limit).await
}

/// The body of [`sync_account`], for callers that already hold the per-account
/// sync guard (the IDLE watcher's ingest path).
async fn sync_account_locked(
    state: Arc<AppState>,
    account_id: &str,
    limit: Option<u32>,
) -> ApiResult<SyncReport> {
    ensure_account_active(&state, account_id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法同步邮件"));
    }
    let account = accounts::get(&state, account_id)?;
    let limit = limit.unwrap_or_else(|| {
        state
            .settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get()
            .sync
            .initial_limit
    });
    let transport = account.usable_transport().to_string();
    // MAPI authenticates through the Outlook profile, not a stored secret.
    let cred = if transport == "mapi" {
        imap::Credential::Password(String::new())
    } else {
        cancel_on_account_removal(&state, account_id, accounts::credential(&state, &account))
            .await?
    };

    let fetched = fetch_role(&state, &account, &cred, "inbox", limit);
    let (remote, total, mailbox, cursor) = if transport == "ews" {
        cancel_on_account_removal(&state, account_id, fetched).await?
    } else {
        fetched.await?
    };
    if transport == "mapi" {
        if state.account_is_removing(account_id) {
            // MAPI writes attachment blobs while decoding the Outlook message.
            // If deletion interrupted the sync before its rows were persisted,
            // remove unreferenced files by their exact remote identity.
            let stored_remote_ids = state
                .store
                .messages_for_account(account_id)
                .into_iter()
                .map(|message| message.remote_id)
                .collect::<HashSet<_>>();
            for row in &remote {
                if let Some(reference) = &row.remote {
                    if !stored_remote_ids.contains(&reference.id) {
                        crate::blob::remove(&state.data_dir, &reference.id);
                    }
                }
            }
            return Err(removal_error());
        }
    } else {
        ensure_account_active(&state, account_id)?;
    }
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("同步期间本地保险库已锁定；请解锁后重试"));
    }

    let role = providers::role_for_folder(&mailbox); // persist() does synchronous disk IO (jsonl reads/writes + blob writes).
                                                     // Running it on the async runtime blocks every other request on that
                                                     // worker; move it to the blocking pool so a large sync does not stall the
                                                     // server. The state Arc is cloned into the task so the closure is 'static.
    let state_for_persist = state.clone();
    let account_id_for_persist = account.id.clone();
    let mailbox_for_persist = mailbox.clone();
    let role_for_persist = role.clone();
    let changes = tokio::task::spawn_blocking(move || {
        persist_with_cursor(
            &state_for_persist.store,
            &state_for_persist.data_dir,
            &account_id_for_persist,
            &mailbox_for_persist,
            &role_for_persist,
            remote,
            cursor,
        )
    })
    .await
    .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))??;
    // 垃圾邮件 is the one folder the background pipeline must not skip: a
    // misfiled invoice never shows up in INBOX, so "sync everything the user
    // cares about" has to include it. Throttled per account to keep the 20 s
    // poll from re-downloading the junk folder on every tick.
    // The inbox is already persisted, so do not keep the refresh waiting for
    // an unrelated junk-folder round trip.
    spawn_junk(state.clone(), account.clone(), cred.clone(), limit);

    mark_sync_success(&state, &account.id).await;

    Ok(SyncReport {
        account_id: account_id.to_string(),
        mailbox,
        transport,
        fetched: total as usize,
        total,
        changes,
    })
}

/// Download new UIDs and reconcile recent read flags on quiet polls.
///
/// The adaptive poll used to call [`sync_account`] with a fixed "recent N"
/// window, which made every tick re-download the same handful of bodies and,
/// on a freshly installed profile, left the store holding only that window —
/// the "每个邮箱都只有 31 封" bug. A UID cursor keeps the local mailbox growing
/// instead of circling a fixed slice of it.
pub async fn sync_incremental(state: Arc<AppState>, account_id: &str) -> ApiResult<SyncReport> {
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法同步邮件"));
    }
    let _guard = acquire_sync_guard(&state, account_id).await?;
    let account = accounts::get(&state, account_id)?;
    // POP3 / EWS / MAPI have no UID cursor to advance. Their fetches are still
    // incremental — POP3 diffs `UIDL`, EWS diffs item ids — but they need a
    // window to compare against, so the poll asks for a bounded page.
    if account.usable_transport() != "imap" {
        let local = state
            .store
            .messages_for_account(account_id)
            .into_iter()
            .filter(|message| match account.usable_transport() {
                "ews" | "mapi" => message.mailbox.eq_ignore_ascii_case("Inbox"),
                "pop3" => message.mailbox.eq_ignore_ascii_case("INBOX"),
                _ => false,
            })
            .count();
        let limit = if local == 0 { None } else { Some(60) };
        return sync_account_locked(state, account_id, limit).await;
    }

    // The persisted cursor is authoritative; the derived maximum is the
    // migration path for a profile written before cursors existed.
    let cursored = state.store.mailbox_cursor(account_id, "INBOX");
    let after = match cursored.as_ref().map(|c| c.last_uid).filter(|uid| *uid > 0) {
        Some(uid) => uid,
        None => state
            .store
            .messages_for_account(account_id)
            .into_iter()
            .filter(|m| m.folder_role.eq_ignore_ascii_case("inbox"))
            .map(|m| m.uid)
            .max()
            .unwrap_or(0),
    };
    if after == 0 {
        // Nothing indexed yet (fresh profile or a brand-new account): seed the
        // full configured window instead of a token slice.
        return sync_account_locked(state, account_id, None).await;
    }

    let cred =
        cancel_on_account_removal(&state, account_id, accounts::credential(&state, &account))
            .await?;
    let acc = account.clone();
    let credential = cred.clone();
    let delta = tokio::task::spawn_blocking(move || {
        imap::fetch_new_since(&acc, &credential, "INBOX", after, Some(30))
    })
    .await
    .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
    .map_err(ApiError::upstream)?;
    ensure_account_active(&state, account_id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("同步期间本地保险库已锁定；请解锁后重试"));
    }

    // UIDs from before a UIDVALIDITY bump name completely different messages.
    // Asking for `UID <huge>:*` then returns nothing forever, so the mailbox is
    // dropped and re-seeded rather than left silently stale.
    if mailbox_was_renewed(&state, account_id, "INBOX", delta.uid_validity)? {
        return sync_account_locked(state, account_id, None).await;
    }

    let remote = delta
        .messages
        .into_iter()
        .map(|m| {
            let row = RemoteRow::body(m.uid, m.flags, m.parsed);
            if m.body_pending {
                row.pending_imap_body()
            } else {
                row
            }
        })
        .chain(
            delta
                .recent_flags
                .into_iter()
                .map(|m| RemoteRow::flags_only(m.uid, m.flags)),
        )
        .collect::<Vec<_>>();
    let report = ingest_remote(state.clone(), account_id, "INBOX", remote).await?;
    if delta.uid_validity != 0 {
        state.store.put_mailbox_cursor(
            account_id,
            "INBOX",
            delta.uid_validity,
            delta.highest_uid.max(after),
        )?;
    }
    spawn_junk(state.clone(), account.clone(), cred.clone(), 120);
    Ok(report)
}

/// Has the server handed this mailbox a new `UIDVALIDITY`?
///
/// The rule itself lives in [`renewal_detected`]; a zero on either side means
/// "unknown" (a server that omits UIDVALIDITY, or a profile that never
/// recorded one) and is never treated as a change.
fn renewal_detected(stored: Option<u32>, remote: u32) -> bool {
    matches!(stored, Some(stored) if stored != 0 && remote != 0 && stored != remote)
}

/// Apply [`renewal_detected`]: when the validity moved, every stored UID for
/// this mailbox is garbage. The local copy is dropped and the cursor reset, so
/// the caller's next full window seeds it again.
///
/// Returns `true` when the caller must re-fetch.
pub(crate) fn mailbox_was_renewed(
    state: &AppState,
    account_id: &str,
    mailbox: &str,
    remote_validity: u32,
) -> ApiResult<bool> {
    ensure_account_active(state, account_id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("同步期间本地保险库已锁定；请解锁后重试"));
    }
    let Some(stored) = state.store.mailbox_cursor(account_id, mailbox) else {
        return Ok(false);
    };
    if !renewal_detected(Some(stored.uid_validity), remote_validity) {
        return Ok(false);
    }
    // The wire name is what `Message.mailbox` holds; compare both so a cursor
    // recorded against a decoded name still matches its wire-named rows.
    //
    // A row the user filed *elsewhere* keeps its place: its UID belongs to the
    // old mailbox generation, but the message itself is now logically in
    // 归档 / 垃圾邮件 / 回收站 and deleting it here would silently empty those
    // views. Its stale UID is harmless — nothing addresses it any more.
    let stale: Vec<Message> = state
        .store
        .messages_for_account(account_id)
        .into_iter()
        .filter(|m| {
            m.mailbox.eq_ignore_ascii_case(mailbox)
                || providers::decode_modified_utf7(&m.mailbox).eq_ignore_ascii_case(mailbox)
        })
        // Only rows that still claim to live *in* this mailbox generation. A
        // row the user filed elsewhere is logically somewhere else now.
        .filter(|m| m.local_move_at.is_none() && folder_is_mailbox(m, mailbox))
        .collect::<Vec<_>>();
    let stale_ids: Vec<String> = stale.iter().map(|message| message.id.clone()).collect();
    let dropped = stale.len();
    if !stale.is_empty() {
        state.store.messages.delete_many(&stale_ids)?;
        let live_messages = state.store.messages.all();
        crate::blob::remove_messages(&state.data_dir, &stale, &live_messages);
    }
    state
        .store
        .put_mailbox_cursor(account_id, mailbox, remote_validity, 0)?;
    crate::trace::log(&format!(
        "sync | {account_id} 的 {mailbox} 换了 UIDVALIDITY（{} → {remote_validity}），已清空 {dropped} 封本地邮件准备重建",
        stored.uid_validity
    ));
    Ok(true)
}

/// Re-read the newest `limit` messages of INBOX so server-side flag and move
/// changes (read on the phone, archived on the web) reach the list.
///
/// The caller **must** already hold the per-account sync guard: the IDLE
/// watcher uses this instead of [`sync_account`] precisely because taking the
/// same tokio mutex twice deadlocks.
pub async fn refresh_window(
    state: Arc<AppState>,
    account_id: &str,
    limit: u32,
) -> ApiResult<SyncReport> {
    ensure_account_active(&state, account_id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法同步邮件"));
    }
    let account = accounts::get(&state, account_id)?;
    let cred =
        cancel_on_account_removal(&state, account_id, accounts::credential(&state, &account))
            .await?;
    let fetched = fetch_role(&state, &account, &cred, "inbox", limit);
    let (remote, total, mailbox, cursor) = if account.usable_transport() == "ews" {
        cancel_on_account_removal(&state, account_id, fetched).await?
    } else {
        fetched.await?
    };
    ensure_account_active(&state, account_id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("同步期间本地保险库已锁定；请解锁后重试"));
    }
    let role = providers::role_for_folder(&mailbox);
    let state_for_persist = state.clone();
    let account_id_for_persist = account.id.clone();
    let mailbox_for_persist = mailbox.clone();
    let changes = tokio::task::spawn_blocking(move || {
        persist_with_cursor(
            &state_for_persist.store,
            &state_for_persist.data_dir,
            &account_id_for_persist,
            &mailbox_for_persist,
            &role,
            remote,
            cursor,
        )
    })
    .await
    .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))??;
    // An IDLE wake-up that found nothing new is still a successful sync: the
    // settings page shows 尚未同步 whenever this is not touched, so a quiet
    // mailbox used to look like a broken one.
    mark_sync_success(&state, account_id).await;

    Ok(SyncReport {
        account_id: account.id,
        mailbox,
        transport: "imap".into(),
        fetched: total as usize,
        total,
        changes,
    })
}

/// Fetch one folder by canonical role, whichever transport the account uses.
///
/// Returns `(rows, server total, mailbox name to persist)`. Only INBOX is
/// reachable on POP3/MAPI, and those transports ignore `role`.
///
/// IMAP sends parsed header summaries for new rows and `parsed: None` when an
/// existing row only needs a flag refresh. The latter keeps a re-sync of an
/// unchanged mailbox down to a metadata round-trip.
async fn fetch_role(
    state: &Arc<AppState>,
    account: &crate::model::Account,
    cred: &imap::Credential,
    role: &str,
    limit: u32,
) -> ApiResult<FetchResult> {
    match account.usable_transport() {
        "ews" => {
            let name = match role {
                "spam" => "Junk Email",
                "sent" => "Sent Items",
                "drafts" => "Drafts",
                "trash" => "Deleted Items",
                "archive" => "Archive",
                _ => "Inbox",
            };
            let known = known_remote_uids_in(state, &account.id, name);
            let legacy_uids = legacy_hashed_uids_in(state, &account.id, name);
            let occupied = known_uids_in(state, &account.id, name);
            // Keep every sync response to one page. Older items remain
            // reachable through `backfill_ews`, which persists its offset
            // after each page instead of retaining a whole catch-up in memory.
            let page = ews::find_items_page(
                &state.http_ews(),
                account,
                cred,
                role,
                limit.clamp(1, EWS_PAGE_SIZE),
                0,
            )
            .await?;
            let next_offset = page.next_offset;
            let items = page.items;
            let item_ids = items
                .iter()
                .map(|item| item.item_id.clone())
                .collect::<Vec<_>>();
            let item_id_set: HashSet<String> = item_ids.iter().cloned().collect();
            let uid_map = stable_uid_map(&item_ids, &known, &occupied, &legacy_uids);
            // Retry header-only rows when their page is visible. Older pending
            // rows are retried when backfill reaches their page, keeping each
            // body request bounded even after a long offline period.
            let pending: Vec<Message> = state
                .store
                .messages_for_account(&account.id)
                .into_iter()
                .filter(|m| {
                    m.mailbox.eq_ignore_ascii_case(name)
                        && m.ews_body_pending
                        && item_id_set.contains(&m.remote_id)
                })
                .collect();
            const EWS_BODY_BATCH: usize = EWS_PAGE_SIZE as usize;
            let mut ids: Vec<String> = items
                .iter()
                .filter(|i| {
                    (!known.contains_key(&i.item_id)
                        && !(legacy_uids.contains(&stable_uid(&i.item_id))
                            && uid_map.get(&i.item_id) == Some(&stable_uid(&i.item_id))))
                        || pending.iter().any(|m| m.remote_id == i.item_id)
                })
                .map(|i| i.item_id.clone())
                .collect();
            ids.extend(pending.iter().map(|m| m.remote_id.clone()));
            ids.sort();
            ids.dedup();
            let mut bodies: HashMap<String, ews::EwsItem> = HashMap::new();
            for chunk in ids.chunks(EWS_BODY_BATCH) {
                match ews::get_items(&state.http_ews(), account, cred, chunk).await {
                    Ok(full) => {
                        for item in full {
                            bodies.insert(item.item_id.clone(), item);
                        }
                    }
                    Err(error) => {
                        crate::trace::log(&format!("ews | 正文获取失败，将重试: {error}"))
                    }
                }
            }
            let mut converted: Vec<RemoteRow> = Vec::new();
            for item in items.iter() {
                // EWS has no numeric UID; the old code used `len - index`, which
                // changes when the server reorders, so the same message got a
                // different `id` on every sync and was duplicated in the store.
                // A stable hash of the immutable item id is the right key.
                let uid = uid_map[&item.item_id];
                let full = bodies.get(&item.item_id);
                let row = match full {
                    Some(full) => RemoteRow::body(uid, ews::flags_for(full), ews::to_parsed(full))
                        .complete_ews_body(),
                    None if known.contains_key(&item.item_id)
                        || (legacy_uids.contains(&stable_uid(&item.item_id))
                            && uid == stable_uid(&item.item_id)) =>
                    {
                        let row = RemoteRow::flags_only(uid, ews::flags_for(item));
                        if pending.iter().any(|m| m.remote_id == item.item_id) {
                            row.pending_ews_body()
                        } else {
                            row
                        }
                    }
                    // GetItem failed for a brand-new item: keep the row with the
                    // header-only shape so the list still shows it.
                    None => RemoteRow::body(uid, ews::flags_for(item), ews::to_parsed(item))
                        .pending_ews_body(),
                };
                // `FindItem` already returned the id and ChangeKey; the
                // `GetItem` copy is newer when it exists (and is required when
                // the header response omitted it).
                let source = full.filter(|f| !f.change_key.is_empty()).unwrap_or(item);
                converted.push(row.with_remote(&source.item_id, &source.change_key));
            }
            for old in pending
                .iter()
                .filter(|old| !items.iter().any(|i| i.item_id == old.remote_id))
            {
                if let Some(full) = bodies.get(&old.remote_id) {
                    converted.push(
                        RemoteRow::body(old.uid, ews::flags_for(full), ews::to_parsed(full))
                            .complete_ews_body()
                            .with_remote(&full.item_id, &full.change_key),
                    );
                }
            }
            let backfill_cursor =
                if items.is_empty() || state.store.mailbox_cursor(&account.id, name).is_some() {
                    None
                } else {
                    Some((0, next_offset.unwrap_or(items.len() as u32)))
                };
            Ok((
                converted,
                items.len() as u32,
                name.to_string(),
                backfill_cursor,
            ))
        }
        "mapi" => {
            // 惰性探测：只在用户手动同步 MAPI 账号时（首次）触发 MAPILogon。
            mapi::ensure_probed();
            if !mapi::available() {
                return Err(ApiError::upstream(
                    "本机没有可用的 MAPI 配置文件：请安装并登录 Outlook，或改用 IMAP / EWS / 授权码登录",
                ));
            }
            let data_dir = state.data_dir.clone();
            let account_id = account.id.clone();
            let fetched = tokio::task::spawn_blocking(move || {
                mapi::fetch_inbox(&data_dir, &account_id, limit)
            })
            .await
            .map_err(|e| ApiError::upstream(format!("MAPI 任务失败: {e}")))??;
            let total = fetched.len() as u32;
            let known = known_mapi_uids_in(state, &account.id, "Inbox");
            let occupied = known_uids_in(state, &account.id, "Inbox");
            let remote_ids = fetched.iter().map(|(id, _)| id.clone()).collect::<Vec<_>>();
            let uid_map = stable_uid_map(&remote_ids, &known, &occupied, &HashSet::new());
            let converted = fetched
                .into_iter()
                .map(|(remote_id, parsed)| {
                    RemoteRow::body(
                        uid_map[&remote_id],
                        Flags {
                            seen: false,
                            ..Default::default()
                        },
                        parsed,
                    )
                    .with_remote(&format!("mapi:entry:{}:{remote_id}", account.id), "")
                })
                .collect::<Vec<_>>();
            Ok((converted, total, "Inbox".to_string(), None))
        }
        "pop3" => {
            let acc = account.clone();
            let credential = cred.clone();
            let existing = state
                .store
                .messages_for_account(&account.id)
                .into_iter()
                .filter(|message| message.mailbox.eq_ignore_ascii_case("INBOX"))
                .collect::<Vec<_>>();
            let known_uidls = existing
                .iter()
                .filter_map(|message| message.remote_id.strip_prefix("pop3:uidl:"))
                .map(str::to_string)
                .collect::<HashSet<_>>();
            let known_uids = existing
                .iter()
                .map(|message| message.uid)
                .collect::<HashSet<_>>();
            let legacy_uids = existing
                .iter()
                .filter(|message| message.remote_id.is_empty())
                .map(|message| message.uid)
                .collect::<HashSet<_>>();
            let fetched = tokio::task::spawn_blocking(move || {
                pop3::fetch_recent(
                    &acc,
                    &credential,
                    limit,
                    &known_uidls,
                    &known_uids,
                    &legacy_uids,
                )
            })
            .await
            .map_err(|e| ApiError::upstream(format!("POP3 任务失败: {e}")))??;
            let total = fetched.messages.len() as u32;
            let converted = fetched
                .messages
                .into_iter()
                .map(|(uidl, message)| {
                    RemoteRow::body(message.uid, message.flags, message.parsed)
                        .with_remote(&format!("pop3:uidl:{uidl}"), "")
                })
                .collect::<Vec<_>>();
            Ok((converted, total, "INBOX".to_string(), None))
        }
        _ => fetch_imap_window(state, account, cred, role, limit).await,
    }
}

/// UIDs the local store already holds **in one mailbox**.
///
/// POP3 and EWS synthesise their UID from a stable hash, so the set is compared
/// against the mailbox the fetch is about to write. Scoping it matters: the id
/// of a row is `{account}::{mailbox}::{uid}`, so a message that was filed into
/// another folder is *not* present in this one and still needs its body.
fn known_uids_in(state: &AppState, account_id: &str, mailbox: &str) -> HashSet<u32> {
    state
        .store
        .messages_for_account(account_id)
        .into_iter()
        .filter(|m| m.mailbox.eq_ignore_ascii_case(mailbox))
        .map(|m| m.uid)
        .collect()
}

fn known_remote_uids_in(state: &AppState, account_id: &str, mailbox: &str) -> HashMap<String, u32> {
    state
        .store
        .messages_for_account(account_id)
        .into_iter()
        .filter(|message| {
            message.mailbox.eq_ignore_ascii_case(mailbox)
                && !message.remote_id.is_empty()
                && !message.remote_id.starts_with("pop3:uidl:")
                && !message.remote_id.starts_with("mapi:entry:")
        })
        .map(|message| (message.remote_id, message.uid))
        .collect()
}

fn legacy_hashed_uids_in(state: &AppState, account_id: &str, mailbox: &str) -> HashSet<u32> {
    state
        .store
        .messages_for_account(account_id)
        .into_iter()
        .filter(|message| {
            message.mailbox.eq_ignore_ascii_case(mailbox) && message.remote_id.is_empty()
        })
        .map(|message| message.uid)
        .collect()
}

fn known_mapi_uids_in(state: &AppState, account_id: &str, mailbox: &str) -> HashMap<String, u32> {
    let prefix = format!("mapi:entry:{account_id}:");
    state
        .store
        .messages_for_account(account_id)
        .into_iter()
        .filter(|message| {
            message.mailbox.eq_ignore_ascii_case(mailbox) && message.remote_id.starts_with(&prefix)
        })
        .map(|message| (message.remote_id[prefix.len()..].to_string(), message.uid))
        .collect()
}

fn stable_uid_map(
    ids: &[String],
    known: &HashMap<String, u32>,
    existing_uids: &HashSet<u32>,
    legacy_hashed_uids: &HashSet<u32>,
) -> HashMap<String, u32> {
    let mut result = HashMap::new();
    let mut occupied = existing_uids.clone();
    for id in ids {
        if let Some(uid) = known.get(id) {
            result.insert(id.clone(), *uid);
            occupied.insert(*uid);
        }
    }

    // Before `remote_id` was persisted, EWS rows used the raw 32-bit hash as
    // their local UID. Keep that key for one matching item during migration.
    // `ids` follows server recency order, so in the rare hash-collision case
    // the most recent item retains the existing row and the other gets a free
    // deterministic UID.
    let mut legacy_available = legacy_hashed_uids.clone();
    for id in ids {
        if result.contains_key(id) {
            continue;
        }
        let base = stable_uid(id);
        if legacy_available.remove(&base) {
            occupied.insert(base);
            result.insert(id.clone(), base);
        }
    }

    let mut unknown = ids
        .iter()
        .filter(|id| !result.contains_key(*id))
        .cloned()
        .collect::<Vec<_>>();
    unknown.sort();
    unknown.dedup();
    for id in unknown {
        let mut salt = 0u32;
        let uid = loop {
            let candidate = if salt == 0 {
                stable_uid(&id)
            } else {
                stable_uid(&format!("{id}\0{salt}"))
            };
            if occupied.insert(candidate) {
                break candidate;
            }
            salt = salt.wrapping_add(1);
            if salt == 0 {
                // A mailbox cannot contain 2^32 distinct items. Returning a
                // map without this id makes the caller fail closed on lookup.
                break 0;
            }
        };
        result.insert(id, uid);
    }
    result
}

/// IMAP: list metadata and bounded headers first; full bodies are queued after
/// the summary rows are persisted.
///
/// This is the difference between "every re-sync downloads the visible page
/// again" (what a 300-message `initialLimit` plus a 3-minute junk refresh adds
/// up to) and "a re-sync transfers a few kilobytes of flags".
async fn fetch_imap_window(
    state: &Arc<AppState>,
    account: &crate::model::Account,
    cred: &imap::Credential,
    role: &str,
    limit: u32,
) -> ApiResult<FetchResult> {
    let mut known_by_mailbox: HashMap<String, (Option<u32>, HashSet<u32>)> = HashMap::new();
    state.store.messages.for_each(|message| {
        if message.account_id == account.id {
            let validity = state
                .store
                .mailbox_cursor(&account.id, &message.mailbox)
                .map(|cursor| cursor.uid_validity);
            known_by_mailbox
                .entry(message.mailbox.to_lowercase())
                .or_insert_with(|| (validity, HashSet::new()))
                .1
                .insert(message.uid);
        }
    });
    let acc = account.clone();
    let credential = cred.clone();
    let wanted = role.to_string();
    let window = tokio::task::spawn_blocking(move || {
        imap::fetch_window(&acc, &credential, &wanted, limit, &known_by_mailbox)
    })
    .await
    .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
    .map_err(ApiError::upstream)?;

    // The mailbox may have been rebuilt on the server; UIDs then name other
    // messages, so the local copy is dropped *before* phase 2 decides what is
    // new. The window itself was read under the new validity, so it stays
    // usable — no second round-trip is needed.
    mailbox_was_renewed(state, &account.id, &window.mailbox, window.uid_validity)?;
    finish_window(state, account, window)
}

/// Convert the header-first window into list rows and advance the cursor only
/// through rows already stored or successfully summarized.
fn finish_window(
    state: &Arc<AppState>,
    account: &crate::model::Account,
    window: imap::Window,
) -> ApiResult<FetchResult> {
    let known = known_uids_in(state, &account.id, &window.mailbox);
    let fetched_uids = window
        .rows
        .iter()
        .filter(|row| row.parsed.is_some())
        .map(|row| row.uid)
        .collect::<HashSet<_>>();

    // Advance only through known or actually fetched rows. If the body budget
    // deferred a new UID, advancing past it here would make incremental sync
    // skip it forever.
    let previous = state
        .store
        .mailbox_cursor(&account.id, &window.mailbox)
        .filter(|cursor| cursor.uid_validity == window.uid_validity)
        .map(|cursor| cursor.last_uid)
        .unwrap_or(0);
    let highest = highest_contiguous_window_uid(&window.rows, &known, &fetched_uids, previous);
    let cursor = (window.uid_validity != 0).then_some((window.uid_validity, highest));
    let rows = window
        .rows
        .into_iter()
        .map(|row| match row.parsed {
            Some(parsed) => RemoteRow::body(row.uid, row.flags, parsed).pending_imap_body(),
            None => RemoteRow::flags_only(row.uid, row.flags),
        })
        .collect();
    Ok((rows, window.total, window.mailbox, cursor))
}

fn highest_contiguous_window_uid(
    rows: &[imap::WindowRow],
    known: &HashSet<u32>,
    fetched: &HashSet<u32>,
    previous: u32,
) -> u32 {
    let mut ordered = rows
        .iter()
        .filter(|row| row.uid > previous)
        .map(|row| row.uid)
        .collect::<Vec<_>>();
    ordered.sort_unstable();
    ordered.dedup();
    let mut highest = previous;
    for uid in ordered {
        if !known.contains(&uid) && !fetched.contains(&uid) {
            break;
        }
        highest = uid;
    }
    highest
}

/// Sync the spam folder as part of a normal inbox sync.
///
/// Throttled per account: the adaptive poll runs every 20 s in the foreground,
/// and re-downloading the junk folder that often would be pure waste. Errors
/// are logged and swallowed — a broken junk folder must never fail the inbox
/// sync the user is actually waiting for.
async fn pull_junk(
    state: &Arc<AppState>,
    account: &crate::model::Account,
    cred: &imap::Credential,
    limit: u32,
) {
    let transport = account.usable_transport();
    if transport == "pop3" || transport == "mapi" {
        return;
    }
    // This worker is detached from the inbox sync and can outlive account
    // deletion. Serialize it with account removal/settings changes, then
    // re-check the tombstone after waiting for the lock.
    let Ok(_sync_guard) = acquire_sync_guard(state, &account.id).await else {
        return;
    };
    if state.account_is_removing(&account.id) || !state.vault.is_unlocked() {
        return;
    }
    let key = format!("{}\u{1}bg-junk", account.id);
    if !state.claim_folder_sync(&key, std::time::Duration::from_secs(180)) {
        return;
    }
    let fetched = fetch_role(state, account, cred, "spam", limit);
    let fetched = if transport == "ews" {
        cancel_on_account_removal(state, &account.id, fetched).await
    } else {
        fetched.await
    };
    match fetched {
        Ok((remote, _total, mailbox, cursor)) => {
            if ensure_account_active(state, &account.id).is_err() {
                return;
            }
            if remote.is_empty() {
                return;
            }
            if !state.vault.is_unlocked() {
                state.release_folder_sync(&key);
                return;
            }
            let role = "spam".to_string();
            let state_for_persist = state.clone();
            let account_id = account.id.clone();
            let mailbox_for_persist = mailbox.clone();
            let persisted = tokio::task::spawn_blocking(move || {
                persist_with_cursor(
                    &state_for_persist.store,
                    &state_for_persist.data_dir,
                    &account_id,
                    &mailbox_for_persist,
                    &role,
                    remote,
                    cursor,
                )
            })
            .await;
            match persisted {
                Ok(Ok(report)) if report.new_messages > 0 => {
                    let count = report.new_messages;
                    crate::trace::log(&format!("sync | junk folder added {count} message(s)"));
                }
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    state.release_folder_sync(&key);
                    crate::trace::log(&format!("sync | 垃圾邮件持久化失败: {}", err.message));
                }
                Err(err) => {
                    crate::trace::log(&format!("sync | 垃圾邮件持久化失败: {err}"));
                }
            }
        }
        Err(err) => {
            // Let the next tick retry: an expired token or a dropped socket
            // should not silence the folder for three minutes.
            state.release_folder_sync(&key);
            crate::trace::log(&format!("sync | junk folder sync failed: {}", err.message));
        }
    }
    if transport == "imap" {
        crate::mail::imap_body_queue::ensure_account(state, &account.id);
    }
}

fn spawn_junk(
    state: Arc<AppState>,
    account: crate::model::Account,
    cred: imap::Credential,
    limit: u32,
) {
    tauri::async_runtime::spawn(async move {
        pull_junk(&state, &account, &cred, limit).await;
    });
}

/// Pull the next window of *older* mail for a folder into the local store.
///
/// The initial sync only keeps the newest `initialLimit` messages; without this
/// a mailbox with thousands of messages could never be browsed past that
/// window even though the list is paged. The front-end calls it when the user
/// scrolls to the end of a folder.
pub async fn backfill(state: Arc<AppState>, account_id: &str, folder: &str) -> ApiResult<usize> {
    ensure_account_active(&state, account_id)?;
    let account = accounts::get(&state, account_id)?;
    if !matches!(account.usable_transport(), "imap" | "pop3" | "ews") {
        return Ok(0);
    }
    // Backfill writes whole `Message` rows (flags included). Serialise it with
    // the sync pipeline and with `set_flags`, otherwise paging older mail could
    // persist a pre-read snapshot right after the user marked it read.
    let _guard = acquire_sync_guard(&state, account_id).await?;
    if account.usable_transport() == "ews" {
        let role = providers::role_for_folder(folder);
        return backfill_ews(state, &account, &role).await;
    }
    if account.usable_transport() == "pop3" {
        let cred =
            cancel_on_account_removal(&state, account_id, accounts::credential(&state, &account))
                .await?;
        let fetched = fetch_role(&state, &account, &cred, "inbox", 200);
        let (remote, _, mailbox, _) = if account.usable_transport() == "ews" {
            cancel_on_account_removal(&state, account_id, fetched).await?
        } else {
            fetched.await?
        };
        ensure_account_active(&state, account_id)?;
        let fetched = remote.len();
        if fetched > 0 {
            let state_for_persist = state.clone();
            let account_id = account.id.clone();
            tokio::task::spawn_blocking(move || {
                persist(&state_for_persist, &account_id, &mailbox, "inbox", remote)
            })
            .await
            .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))??;
        }
        return Ok(fetched);
    }
    let role = providers::role_for_folder(folder);
    let wanted_name = providers::decode_modified_utf7(folder);
    // A custom folder has no role of its own (`role_for_folder` says "custom"
    // for all of them), so only the mailbox name may be used there — matching
    // on "custom" would take the cursor from an unrelated label.
    let by_role = role != "custom";
    // Oldest UID we already hold for this folder — the paging cursor.
    let before = state
        .store
        .messages_for_account(account_id)
        .into_iter()
        .filter(|m| {
            (by_role && m.folder_role.eq_ignore_ascii_case(&role))
                || m.mailbox.eq_ignore_ascii_case(folder)
                || providers::decode_modified_utf7(&m.mailbox).eq_ignore_ascii_case(&wanted_name)
        })
        .map(|m| m.uid)
        .min();
    let Some(before) = before else {
        // Nothing indexed yet: the normal folder sync seeds the newest window.
        return Ok(0);
    };
    if before <= 1 {
        return Ok(0);
    }

    let cred =
        cancel_on_account_removal(&state, account_id, accounts::credential(&state, &account))
            .await?;
    let acc = account.clone();
    let wanted = folder.to_string();
    let (rows, mailbox) =
        tokio::task::spawn_blocking(move || imap::fetch_before(&acc, &cred, &wanted, before, 200))
            .await
            .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
            .map_err(ApiError::upstream)?;
    ensure_account_active(&state, account_id)?;
    if rows.is_empty() {
        return Ok(0);
    }

    let fetched = rows.len();
    let persisted_role = providers::role_for_folder(&mailbox);
    let is_inbox = persisted_role == "inbox";
    let state_for_persist = state.clone();
    let account_id_for_persist = account.id.clone();
    let mailbox_for_persist = mailbox.clone();
    tokio::task::spawn_blocking(move || {
        persist(
            &state_for_persist,
            &account_id_for_persist,
            &mailbox_for_persist,
            &persisted_role,
            rows.into_iter()
                .map(|m| RemoteRow::body(m.uid, m.flags, m.parsed))
                .collect(),
        )
    })
    .await
    .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))??;
    if is_inbox {
        let _ = state
            .events
            .send(serde_json::json!({ "type": "inbox_changed" }));
    }
    Ok(fetched)
}

async fn backfill_ews(
    state: Arc<AppState>,
    account: &crate::model::Account,
    role: &str,
) -> ApiResult<usize> {
    let mailbox = ews_mailbox(role).ok_or_else(|| ApiError::bad("不支持同步此 EWS 文件夹"))?;
    let cred =
        cancel_on_account_removal(&state, &account.id, accounts::credential(&state, account))
            .await?;
    let offset = state
        .store
        .mailbox_cursor(&account.id, mailbox)
        .filter(|c| c.uid_validity == 0)
        .map(|c| c.last_uid)
        .unwrap_or(0);
    let page = cancel_on_account_removal(&state, &account.id, async {
        Ok(ews::find_items_page(
            &state.http_ews(),
            account,
            &cred,
            role,
            EWS_PAGE_SIZE,
            offset,
        )
        .await)
    })
    .await?
    .map_err(ApiError::upstream)?;
    let known = known_remote_uids_in(&state, &account.id, mailbox);
    let occupied = known_uids_in(&state, &account.id, mailbox);
    let legacy_uids = legacy_hashed_uids_in(&state, &account.id, mailbox);
    let item_ids = page
        .items
        .iter()
        .map(|item| item.item_id.clone())
        .collect::<Vec<_>>();
    let item_id_set: HashSet<String> = item_ids.iter().cloned().collect();
    let pending: Vec<Message> = state
        .store
        .messages_for_account(&account.id)
        .into_iter()
        .filter(|m| {
            m.mailbox.eq_ignore_ascii_case(mailbox)
                && m.ews_body_pending
                && item_id_set.contains(&m.remote_id)
        })
        .collect();
    let uid_map = stable_uid_map(&item_ids, &known, &occupied, &legacy_uids);
    let mut ids: Vec<String> = page
        .items
        .iter()
        .filter(|item| {
            (!known.contains_key(&item.item_id)
                && !(legacy_uids.contains(&stable_uid(&item.item_id))
                    && uid_map.get(&item.item_id) == Some(&stable_uid(&item.item_id))))
                || pending.iter().any(|m| m.remote_id == item.item_id)
        })
        .map(|item| item.item_id.clone())
        .collect();
    ids.extend(pending.iter().map(|m| m.remote_id.clone()));
    ids.sort();
    ids.dedup();
    let mut bodies = HashMap::new();
    for batch in ids.chunks(50) {
        let items = cancel_on_account_removal(&state, &account.id, async {
            Ok(ews::get_items(&state.http_ews(), account, &cred, batch).await)
        })
        .await?;
        match items {
            Ok(items) => {
                for item in items {
                    bodies.insert(item.item_id.clone(), item);
                }
            }
            Err(err) => crate::trace::log(&format!("ews | 回填正文失败，将重试: {err}")),
        }
    }

    let mut rows = Vec::with_capacity(page.items.len() + pending.len());
    for item in &page.items {
        let uid = uid_map[&item.item_id];
        let full = bodies.get(&item.item_id);
        let row =
            match full {
                Some(full) => RemoteRow::body(uid, ews::flags_for(full), ews::to_parsed(full))
                    .complete_ews_body(),
                None if known.contains_key(&item.item_id)
                    || (legacy_uids.contains(&stable_uid(&item.item_id))
                        && uid == stable_uid(&item.item_id)) =>
                {
                    let row = RemoteRow::flags_only(uid, ews::flags_for(item));
                    if pending.iter().any(|m| m.remote_id == item.item_id) {
                        row.pending_ews_body()
                    } else {
                        row
                    }
                }
                None => RemoteRow::body(uid, ews::flags_for(item), ews::to_parsed(item))
                    .pending_ews_body(),
            };
        let reference = full
            .filter(|item| !item.change_key.is_empty())
            .unwrap_or(item);
        rows.push(row.with_remote(&reference.item_id, &reference.change_key));
    }
    for old in pending
        .iter()
        .filter(|m| !page.items.iter().any(|item| item.item_id == m.remote_id))
    {
        if let Some(full) = bodies.get(&old.remote_id) {
            rows.push(
                RemoteRow::body(old.uid, ews::flags_for(full), ews::to_parsed(full))
                    .complete_ews_body()
                    .with_remote(&full.item_id, &full.change_key),
            );
        }
    }

    let fetched = rows.len();
    ensure_account_active(&state, &account.id)?;
    if !rows.is_empty() {
        let state_for_persist = state.clone();
        let account_id = account.id.clone();
        let mailbox = mailbox.to_owned();
        let role = role.to_owned();
        tokio::task::spawn_blocking(move || {
            persist(&state_for_persist, &account_id, &mailbox, &role, rows)
        })
        .await
        .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))??;
    }
    let next_offset = page.next_offset.unwrap_or(page.total.max(offset));
    state
        .store
        .put_mailbox_cursor(&account.id, mailbox, 0, next_offset)?;
    Ok(fetched)
}

/// Persist remote messages that were already fetched (the IDLE watcher's
/// header-first path: only the UIDs above the last known one) and touch the
/// account row. The caller must already hold the per-account sync guard.
pub(crate) async fn ingest_remote(
    state: Arc<AppState>,
    account_id: &str,
    mailbox: &str,
    remote: Vec<RemoteRow>,
) -> ApiResult<SyncReport> {
    ensure_account_active(&state, account_id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法保存同步结果"));
    }
    let account = accounts::get(&state, account_id)?;
    let role = providers::role_for_folder(mailbox);
    let fetched = remote.len();
    let mut changes = PersistReport::default();
    if !remote.is_empty() {
        let state_for_persist = state.clone();
        let account_id_for_persist = account_id.to_string();
        let mailbox_for_persist = mailbox.to_string();
        let role_for_persist = role.to_string();
        changes = tokio::task::spawn_blocking(move || {
            persist(
                &state_for_persist,
                &account_id_for_persist,
                &mailbox_for_persist,
                &role_for_persist,
                remote,
            )
        })
        .await
        .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))??;
    }

    mark_sync_success(&state, &account.id).await;

    Ok(SyncReport {
        account_id: account_id.to_string(),
        mailbox: mailbox.to_string(),
        transport: "imap".into(),
        fetched,
        total: fetched as u32,
        changes,
    })
}

/// How long an on-demand folder fetch is considered fresh. Long enough that
/// clicking 垃圾邮件 repeatedly, or typing in the search box while it is open,
/// does not hammer the server; short enough that a new spam message shows up
/// without a restart.
const FOLDER_SYNC_TTL: std::time::Duration = std::time::Duration::from_secs(120);

/// Pull a non-inbox folder the first time someone opens it.
///
/// The background pipeline (IDLE + adaptive poll) only ever pushes INBOX — that
/// is what keeps it cheap. Every other row in the sidebar (垃圾邮件 / 已发送 /
/// 草稿 / 已删除 / 归档, plus custom folders) therefore has no local copy
/// until it is asked for, which is exactly why those views used to be empty
/// even though the web UI showed mail in them.
///
/// `folder` is either a canonical role (`spam`) or a raw server folder name
/// (a custom label). Roles are resolved against the server's own LIST output
/// inside a single IMAP session; anything else is selected as-is. Throttled per
/// account+folder by [`AppState::claim_folder_sync`], and serialised with the
/// background sync through the same per-account lock.
pub async fn sync_folder(
    state: Arc<AppState>,
    account_id: &str,
    folder: &str,
) -> ApiResult<Option<SyncReport>> {
    ensure_account_active(&state, account_id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法同步邮件"));
    }
    let account = accounts::get(&state, account_id)?;
    if !matches!(account.usable_transport(), "imap" | "ews") {
        return Ok(None);
    }
    let folder = if account.usable_transport() == "ews" {
        match providers::role_for_folder(folder).as_str() {
            role @ ("inbox" | "sent" | "drafts" | "trash" | "spam" | "archive") => role.to_string(),
            _ => return Ok(None),
        }
    } else {
        folder.to_string()
    };
    let key = format!("{account_id}\u{1}{folder}");
    if !state.claim_folder_sync(&key, FOLDER_SYNC_TTL) {
        return Ok(None);
    }

    let _guard = acquire_sync_guard(&state, account_id).await?;

    let result = sync_folder_locked(state.clone(), account, &folder).await;
    if result.is_err() {
        // Let the next click retry instead of waiting out the window.
        state.release_folder_sync(&key);
    }
    drop(_guard);
    if result.is_ok() {
        crate::mail::imap_body_queue::ensure_account(&state, account_id);
    }
    result.map(Some)
}

async fn sync_folder_locked(
    state: Arc<AppState>,
    account: crate::model::Account,
    folder: &str,
) -> ApiResult<SyncReport> {
    ensure_account_active(&state, &account.id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法同步邮件"));
    }
    let limit = state
        .settings
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get()
        .sync
        .initial_limit;
    let cred =
        cancel_on_account_removal(&state, &account.id, accounts::credential(&state, &account))
            .await?;
    // Same two-phase path as INBOX: `folder` is either a role or a raw/decoded
    // label, and `fetch_window` resolves it against the server's LIST output.
    // Re-opening a folder the user keeps on screen therefore re-reads flags
    // only, instead of re-downloading its whole page every two minutes.
    let fetched = fetch_role(&state, &account, &cred, folder, limit);
    let (remote, total, mailbox, cursor) = if account.usable_transport() == "ews" {
        cancel_on_account_removal(&state, &account.id, fetched).await?
    } else {
        fetched.await?
    };
    ensure_account_active(&state, &account.id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("同步期间本地保险库已锁定；请解锁后重试"));
    }

    let fetched = remote.len();
    // A custom folder has no system role: `role_for_folder` answers "custom",
    // which is not a folder anything can be listed by. Its own name is what
    // `commit_move` writes into `folder_role`, so persisting the name is what
    // keeps a 移动到… from being undone by the next sync of that folder.
    let persisted_role = match providers::role_for_folder(&mailbox) {
        role if role == "custom" => providers::decode_modified_utf7(&mailbox),
        role => role,
    };
    let state_for_persist = state.clone();
    let account_id = account.id.clone();
    let mailbox_for_persist = mailbox.clone();
    let role_for_persist = persisted_role.clone();
    let changes = tokio::task::spawn_blocking(move || {
        persist_with_cursor(
            &state_for_persist.store,
            &state_for_persist.data_dir,
            &account_id,
            &mailbox_for_persist,
            &role_for_persist,
            remote,
            cursor,
        )
    })
    .await
    .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))??;
    mark_sync_success(&state, &account.id).await;

    let transport = account.usable_transport().to_string();
    Ok(SyncReport {
        account_id: account.id,
        mailbox,
        transport,
        fetched,
        total,
        changes,
    })
}

/// FNV-1a 32-bit hash of an opaque server id, used as a stable `uid` for
/// transports that do not expose a numeric one (EWS). The same id always
/// hashes to the same u32, so the local row id `{account}::{mailbox}::{uid}`
/// stays constant across syncs even when the server changes ordering.
pub(crate) fn stable_uid(id: &str) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for byte in id.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

fn ews_mailbox(role: &str) -> Option<&'static str> {
    match role {
        "inbox" => Some("Inbox"),
        "sent" => Some("Sent Items"),
        "drafts" => Some("Drafts"),
        "trash" => Some("Deleted Items"),
        "spam" => Some("Junk Email"),
        "archive" => Some("Archive"),
        _ => None,
    }
}

/// How long a local flag write may keep winning over a stale server snapshot
/// when the remote STORE never confirmed it. Long enough to survive a flaky
/// network and the next poll, short enough that a genuine change made on
/// another device (read there → mark unread here) is not blocked forever.
const LOCAL_FLAG_GRACE_MS: i64 = 24 * 60 * 60 * 1000;

/// How much authority a server snapshot has over the local row.
///
/// `writable` says the transport can push a flag change back; without it the
/// local value is the only truth and a `seen: false` snapshot must never win.
/// `star_is_authoritative` additionally says the snapshot's *star* can be
/// trusted: EWS returns an exact tri-state `FlagStatus` for every item, whereas
/// IMAP servers routinely fail to round-trip `\Flagged`, which is why a local
/// star is kept there even when the server omits it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FlagAuthority {
    pub writable: bool,
    pub star_is_authoritative: bool,
}

impl FlagAuthority {
    pub const fn read_only() -> Self {
        Self {
            writable: false,
            star_is_authoritative: false,
        }
    }

    pub fn for_transport(transport: &str) -> Self {
        match transport {
            "imap" => Self {
                writable: true,
                star_is_authoritative: false,
            },
            "ews" => Self {
                writable: true,
                star_is_authoritative: true,
            },
            // POP3 has no flags; MAPI's flag write is not implemented.
            _ => Self::read_only(),
        }
    }
}

/// Merge one remote flag snapshot into the row we already have.
///
/// Returns the flags to persist plus the two guards (`seen`, `flagged`) for the
/// new row. The rules:
///
/// * a local `seen` whose remote write has not landed outranks the snapshot,
///   otherwise the next poll re-marks read mail unread (the bouncing badge);
/// * the star has its own guard, so starring a message never extends the read
///   guard (and vice versa);
/// * once the server agrees, the guard is dropped so genuine changes made on
///   another device still flow in;
/// * transports that cannot write flags keep the local value indefinitely;
/// * a local star survives an IMAP snapshot that drops `\Flagged`, but not an
///   authoritative EWS one — otherwise un-starring on a phone would be undone
///   by the next sync here.
fn merge_flags(
    remote: Flags,
    existing: Option<&Message>,
    now: i64,
    authority: FlagAuthority,
) -> (Flags, Option<i64>, Option<i64>) {
    let mut merged = remote;
    let Some(old) = existing else {
        return (merged, None, None);
    };

    merged.answered = merged.answered || old.flags.answered;

    let mut seen_guard = None;
    if let Some(at) = old.flags_updated_at {
        let fresh = !authority.writable || now.saturating_sub(at) < LOCAL_FLAG_GRACE_MS;
        if fresh && remote.seen != old.flags.seen {
            merged.seen = old.flags.seen;
            seen_guard = Some(at);
        }
    }

    let mut star_guard = None;
    let pending_star = old.flagged_updated_at.is_some_and(|at| {
        let fresh = !authority.writable || now.saturating_sub(at) < LOCAL_FLAG_GRACE_MS;
        fresh && remote.flagged != old.flags.flagged
    });
    if pending_star {
        merged.flagged = old.flags.flagged;
        star_guard = old.flagged_updated_at;
    } else if old.flags.flagged && !authority.star_is_authoritative {
        merged.flagged = true;
    }

    (merged, seen_guard, star_guard)
}

/// Rows that share a `Message-ID` are one message seen through several
/// folders. The inbox copy wins; then a copy that actually carries a body;
/// then anything that is not junk/trash/drafts/sent.
fn duplicate_score(role: &str, has_body: bool, has_attachments: bool) -> i32 {
    let mut score = 0;
    if has_body {
        score += 2;
    }
    if has_attachments {
        score += 1;
    }
    let role = role.to_ascii_lowercase();
    if role == "inbox" {
        score += 4;
    } else if matches!(
        role.as_str(),
        "trash" | "spam" | "junk" | "drafts" | "sent" | "outbox"
    ) {
        score -= 3;
    }
    score
}

/// Is this row's *logical* folder still the physical mailbox being recycled?
///
/// A UIDVALIDITY bump invalidates the UIDs of one mailbox, so only rows that
/// still describe mail in it may be dropped. `folder_role` is compared against
/// the role the mailbox itself carries: `INBOX` → `inbox`, `[Gmail]/Trash` →
/// `trash`, and a custom label keeps `custom` on both sides.
fn folder_is_mailbox(message: &Message, mailbox: &str) -> bool {
    let role = providers::role_for_folder(mailbox);
    if role == "custom" {
        // Custom labels are addressed by name, not by role.
        return true;
    }
    let logical = if message.folder_role.is_empty() {
        "inbox"
    } else {
        message.folder_role.as_str()
    };
    logical.eq_ignore_ascii_case(&role)
}

/// How long a locally filed message may keep its folder while the cloud write
/// is still in flight (or failed and is being retried).
///
/// Long enough for a background move queue that runs behind a slow IMAP login,
/// short enough that a message the user later moved *elsewhere* (in Gmail, on
/// the phone) is not pinned here forever.
const LOCAL_MOVE_GRACE_MS: i64 = 24 * 60 * 60 * 1000;

/// Which `folder_role` a synced message should end up with.
///
/// The local database is committed before the server is told about a move, so a
/// sync can observe the message in its old folder while the move queue is still
/// working. Overwriting the role there is what made an archived message bounce
/// back into the inbox (and made the archive view look empty on Gmail, where the
/// message is simply absent from `INBOX` afterwards). A row that carries
/// `local_move_at` therefore keeps its role until the server agrees — which
/// clears the stamp — or the grace window expires.
fn folder_after_sync(
    existing: Option<&Message>,
    remote_role: &str,
    now: i64,
) -> (String, Option<i64>) {
    let Some(old) = existing else {
        return (remote_role.to_string(), None);
    };
    if old.folder_role.eq_ignore_ascii_case(remote_role) {
        // Server agrees with us: the pending move is confirmed, forget it.
        return (remote_role.to_string(), None);
    }
    match old.local_move_at {
        Some(at) if now.saturating_sub(at) <= LOCAL_MOVE_GRACE_MS => {
            (old.folder_role.clone(), old.local_move_at)
        }
        _ => (remote_role.to_string(), None),
    }
}

fn persist(
    state: &AppState,
    account_id: &str,
    mailbox: &str,
    role: &str,
    remote: Vec<RemoteRow>,
) -> ApiResult<PersistReport> {
    persist_rows(
        &state.store,
        &state.data_dir,
        account_id,
        mailbox,
        role,
        remote,
    )
}

fn persist_with_cursor(
    store: &Store,
    data_dir: &std::path::Path,
    account_id: &str,
    mailbox: &str,
    role: &str,
    remote: Vec<RemoteRow>,
    cursor: Option<(u32, u32)>,
) -> ApiResult<PersistReport> {
    let report = persist_rows(store, data_dir, account_id, mailbox, role, remote)?;
    if let Some((validity, uid)) = cursor {
        store.put_mailbox_cursor(account_id, mailbox, validity, uid)?;
    }
    Ok(report)
}

fn persist_rows(
    store: &Store,
    data_dir: &std::path::Path,
    account_id: &str,
    mailbox: &str,
    role: &str,
    remote: Vec<RemoteRow>,
) -> ApiResult<PersistReport> {
    let mut report = PersistReport::default();
    let mut batch: Vec<Message> = Vec::with_capacity(remote.len());
    let mut duplicate_ids = Vec::new();
    // Which snapshot may override a local flag depends on the transport: IMAP
    // and EWS can write flags back, POP3/MAPI cannot. See [`FlagAuthority`].
    let account_transport = store
        .accounts
        .get(account_id)
        .map(|account| account.usable_transport().to_string())
        .unwrap_or_default();
    let authority = FlagAuthority::for_transport(&account_transport);
    let now = crate::util::now_ms();
    // Contacts + Bayes tallies, loaded once for the batch and only when a row
    // actually needs a verdict (a flag-only refresh does not).
    let mut classifier: Option<crate::classifier::Engine> = None;
    let junk_folder = crate::classifier::is_junk_folder(role, mailbox);
    // `Message-ID` → the row already holding that message, for this account.
    // Gmail hands the same mail out through INBOX, one folder per label and
    // All Mail; keying identity on folder + UID stores it once per folder.
    let mut mid_index: HashMap<String, String> = HashMap::new();
    let mut remote_index: HashMap<String, String> = HashMap::new();
    let mut mapi_migrated_legacy_ids = HashSet::new();
    if remote.iter().any(|row| row.parsed.is_some()) {
        store.messages.for_each(|m| {
            if m.account_id != account_id {
                return;
            }
            let mid = crate::extract::normalize_message_id(&m.message_id);
            if !mid.is_empty() {
                mid_index.entry(mid).or_insert_with(|| m.id.clone());
            }
            if !m.remote_id.is_empty() {
                remote_index
                    .entry(m.remote_id.clone())
                    .or_insert_with(|| m.id.clone());
            }
        });
    }

    for row in remote {
        let RemoteRow {
            uid: row_uid,
            flags,
            parsed,
            remote,
            ews_body_pending,
            imap_body_pending,
        } = row;
        let mut uid = row_uid;
        let mut id = format!("{account_id}::{mailbox}::{uid}");
        let mut existing = store.messages.get(&id);
        // Older MAPI rows used the conversation/subject/date-derived synthetic
        // Message-ID and a sequence number. Preserve those row IDs during the
        // first EntryId-based sync, attach the new opaque identity, and then use
        // that identity on later syncs. This avoids doubling every mailbox on
        // upgrade while still allowing distinct messages in one conversation.
        if account_transport == "mapi"
            && existing.is_none()
            && remote
                .as_ref()
                .is_some_and(|reference| reference.id.starts_with("mapi:entry:"))
        {
            if let Some(parsed) = parsed.as_ref() {
                let mid = crate::extract::normalize_message_id(&parsed.message_id);
                if let Some(legacy_id) = mid_index.get(&mid) {
                    if !mapi_migrated_legacy_ids.contains(legacy_id) {
                        if let Some(old) = store.messages.get(legacy_id).filter(|old| {
                            old.mailbox.eq_ignore_ascii_case(mailbox) && old.remote_id.is_empty()
                        }) {
                            uid = old.uid;
                            id = old.id.clone();
                            existing = Some(old);
                            mapi_migrated_legacy_ids.insert(id.clone());
                        }
                    }
                }
            }
        }

        // A `None` here means "refresh this row's flags and nothing else". A
        // row that is somehow missing is skipped: the next window fetch will
        // treat its UID as unknown and make a summary, rather than
        // materialising a bodyless message that looks empty forever.
        let Some(parsed) = parsed else {
            let Some(old) = existing else {
                continue;
            };
            let (merged_flags, flags_updated_at, flagged_updated_at) =
                merge_flags(flags, Some(&old), now, authority);
            // The message may have been filed into this folder by another
            // client; the role has to follow or the sidebar counts it wrongly.
            // A folder the user just changed here wins until the server agrees
            // (see `folder_after_sync`) — otherwise archiving a message and
            // hitting a sync seconds later put it straight back in the inbox.
            let (folder_role, local_move_at) = folder_after_sync(Some(&old), role, now);
            // …and if that folder is junk, an auto-scored row follows it down.
            // A manual verdict is the user's, not the server's, so it stays.
            let priority = if junk_folder && old.priority_source == "auto" {
                crate::classifier::LOW
            } else {
                old.priority
            };
            // Self-heal rows written before `remote_id` existed (or by a build
            // that did not store it): without it, a star on an Exchange account
            // can only be applied locally.
            let reference = remote.filter(|reference| {
                (old.remote_id.is_empty() || !reference.change_key.is_empty())
                    && (old.remote_id != reference.id || old.change_key != reference.change_key)
            });
            let visible_change = merged_flags != old.flags
                || folder_role != old.folder_role
                || priority != old.priority;
            if !visible_change
                && flags_updated_at == old.flags_updated_at
                && flagged_updated_at == old.flagged_updated_at
                && local_move_at == old.local_move_at
                && reference.is_none()
            {
                continue;
            }
            report.messages_changed |= visible_change;
            let mut row = old;
            row.flags = merged_flags;
            row.flags_updated_at = flags_updated_at;
            row.flagged_updated_at = flagged_updated_at;
            row.folder_role = folder_role;
            row.local_move_at = local_move_at;
            row.priority = priority;
            if let Some(pending) = ews_body_pending {
                row.ews_body_pending = pending;
            }
            if let Some(pending) = imap_body_pending {
                row.imap_body_pending = pending;
            }
            if let Some(reference) = reference {
                row.remote_id = reference.id;
                row.change_key = reference.change_key;
            }
            batch.push(row);
            continue;
        };

        // Keep the original bytes when there is something to download later.
        if let Some(raw) = &parsed.raw {
            let _ = crate::blob::save(data_dir, &id, raw);
        }

        let (mut merged_flags, flags_updated_at, flagged_updated_at) =
            merge_flags(flags, existing.as_ref(), now, authority);
        let (labels, snooze) = match &existing {
            Some(old) => (old.labels.clone(), old.snooze_until.clone()),
            None => (Vec::new(), None),
        };
        // Keep whatever this fetch did not provide (IMAP/POP3 never send an
        // id, and an EWS header response may omit the key) instead of erasing a
        // value that still works.
        let previous = existing.as_ref();
        let remote_id = remote
            .as_ref()
            .map(|reference| reference.id.clone())
            .filter(|id| !id.is_empty())
            .or_else(|| previous.map(|old| old.remote_id.clone()))
            .unwrap_or_default();
        let change_key = remote
            .as_ref()
            .map(|reference| reference.change_key.clone())
            .filter(|key| !key.is_empty())
            .or_else(|| previous.map(|old| old.change_key.clone()))
            .unwrap_or_default();

        // Priority: the user's manual verdict survives every later sync; an
        // auto verdict is recomputed from scratch so a newly added contact or a
        // fresh Bayes sample takes effect on the next fetch of this row.
        let (mut priority, mut priority_source) = match previous {
            Some(old) if old.priority_source == "manual" => (old.priority, "manual".to_string()),
            _ => {
                let engine =
                    classifier.get_or_insert_with(|| crate::classifier::Engine::load(store));
                let priority = engine.priority_for(
                    &parsed.from.email,
                    &parsed.subject,
                    &parsed.text,
                    parsed.bulk,
                    junk_folder,
                );
                (priority, "auto".to_string())
            }
        };

        // Account-level dedup: the second copy of a message must not become a
        // second row. The copy that stays is the more useful one, and the
        // flags the user already set on the other copy follow it over.
        let mid = crate::extract::normalize_message_id(&parsed.message_id);
        let mut is_new = existing.is_none();
        let mid_duplicate = mid_index.get(&mid).cloned().filter(|dup_id| {
            !mid.is_empty()
                && dup_id != &id
                && (account_transport != "mapi"
                    || (!mapi_migrated_legacy_ids.contains(dup_id)
                        && store
                            .messages
                            .get(dup_id)
                            .is_some_and(|message| message.remote_id.is_empty())))
        });
        let duplicate_id = mid_duplicate.or_else(|| {
            (!remote_id.is_empty())
                .then(|| remote_index.get(&remote_id).cloned())
                .flatten()
                .filter(|dup_id| dup_id != &id)
        });
        if let Some(dup_id) = duplicate_id {
            is_new = false;
            let dup = store.messages.get(&dup_id);
            let fresh = duplicate_score(
                role,
                !parsed.text.trim().is_empty(),
                !parsed.attachments.is_empty(),
            );
            // A row still sitting in `batch` is not visible through the
            // store: count it as an equal, which keeps the first one.
            let held = dup
                .as_ref()
                .map(|m| {
                    duplicate_score(
                        &m.folder_role,
                        !m.text.trim().is_empty(),
                        !m.attachments.is_empty(),
                    )
                })
                .unwrap_or(fresh);
            if fresh <= held {
                // The stored copy wins; this fetch only confirmed it.
                continue;
            }
            if let Some(old) = &dup {
                merged_flags.seen |= old.flags.seen;
                merged_flags.flagged |= old.flags.flagged;
                if old.priority_source == "manual" {
                    priority = old.priority;
                    priority_source = "manual".to_string();
                }
            }
            duplicate_ids.push(dup_id);
        }
        if !mid.is_empty() {
            mid_index.insert(mid, id.clone());
        }
        if !remote_id.is_empty() {
            remote_index.insert(remote_id.clone(), id.clone());
        }

        // One-time codes are read once, here: the list shows a copy chip on
        // every verification mail and must not re-scan bodies to do it.
        let otp = crate::extract::otp(&parsed.subject, &parsed.text);
        // Same guard as the flags-only branch: a message the user just filed
        // somewhere else keeps that folder until the server catches up.
        let (folder_role, local_move_at) = folder_after_sync(existing.as_ref(), role, now);
        report.messages_changed = true;
        if is_new {
            report.new_messages += 1;
            report.new_read_messages += usize::from(merged_flags.seen);
        }
        batch.push(Message {
            id,
            account_id: account_id.to_string(),
            mailbox: mailbox.to_string(),
            uid,
            message_id: parsed.message_id,
            in_reply_to: parsed.in_reply_to,
            references: parsed.references,
            from: parsed.from,
            to: parsed.to,
            cc: parsed.cc,
            bcc: parsed.bcc,
            reply_to: parsed.reply_to,
            subject: parsed.subject,
            date: parsed.date,
            snippet: String::new(),
            text: parsed.text,
            html: parsed.html,
            flags: merged_flags,
            size: parsed.size,
            attachments: parsed.attachments,
            labels,
            snooze_until: snooze,
            folder_role,
            local_move_at,
            flags_updated_at,
            flagged_updated_at,
            remote_id,
            change_key,
            ews_body_pending: ews_body_pending.unwrap_or(false),
            imap_body_pending: imap_body_pending.unwrap_or(false),
            priority,
            priority_source,
            bulk_hint: parsed.bulk,
            otp,
            list_unsubscribe: parsed.list_unsubscribe,
            list_unsubscribe_post: parsed.list_unsubscribe_post,
        });
    }

    store.messages.put_many(batch)?;
    let mut removed_duplicates = Vec::new();
    for id in duplicate_ids {
        if let Some(removed) = store.messages.get(&id) {
            store.messages.delete(&id)?;
            removed_duplicates.push(removed);
        }
    }
    if !removed_duplicates.is_empty() {
        let live_messages = store.messages.all();
        crate::blob::remove_messages(data_dir, &removed_duplicates, &live_messages);
    }
    Ok(report)
}

/// Publish successful syncs, including flag-only updates, for the tray count.
/// New-mail notifications still depend on `newMessages` being positive.
pub(crate) fn emit_sync(state: &Arc<AppState>, report: &SyncReport) {
    let email = state
        .store
        .accounts
        .get(&report.account_id)
        .map(|a| a.email.clone())
        .unwrap_or_default();
    let _ = state.events.send(serde_json::json!({
        "type": "sync",
        "accountId": report.account_id,
        "accountEmail": email,
        "mailbox": report.mailbox,
        "newMessages": report.changes.new_messages,
        "newReadMessages": report.changes.new_read_messages,
        "messagesChanged": report.changes.messages_changed,
        "total": report.total,
        "at": now_iso(),
    }));
    if report.transport == "imap" {
        crate::mail::imap_body_queue::ensure_account(state, &report.account_id);
    }
}

/// Folder list straight from the server where supported, otherwise presets.
pub async fn folders(state: &AppState, account_id: &str) -> ApiResult<Vec<serde_json::Value>> {
    use serde_json::json;
    let account = accounts::get(state, account_id)?;
    if account.usable_transport() != "imap" {
        if account.usable_transport() != "ews" {
            return Ok(vec![
                json!({ "name": "INBOX", "role": "inbox" }),
                json!({ "name": "Sent Items", "role": "sent" }),
                json!({ "name": "Deleted Items", "role": "trash" }),
            ]);
        }
        return Ok(vec![
            json!({ "name": "INBOX", "role": "inbox" }),
            json!({ "name": "Sent Items", "role": "sent" }),
            json!({ "name": "Drafts", "role": "drafts" }),
            json!({ "name": "Junk Email", "role": "spam" }),
            json!({ "name": "Deleted Items", "role": "trash" }),
            json!({ "name": "Archive", "role": "archive" }),
        ]);
    }
    let cred = accounts::credential(state, &account).await?;
    let acc = account.clone();
    let rows = tokio::task::spawn_blocking(move || imap::list_folders(&acc, &cred))
        .await
        .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))??;

    Ok(rows
        .into_iter()
        .map(|f| json!({ "name": f.name, "role": f.role }))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Address, Message};

    #[test]
    fn stable_uid_map_resolves_collisions_and_preserves_known_identity() {
        let id = "same-server-id".to_string();
        let occupied = HashSet::from([stable_uid(&id)]);
        let empty = HashMap::new();
        let no_legacy = HashSet::new();
        let reassigned = stable_uid_map(std::slice::from_ref(&id), &empty, &occupied, &no_legacy);
        assert_ne!(reassigned[&id], stable_uid(&id));
        assert_eq!(
            reassigned[&id],
            stable_uid_map(std::slice::from_ref(&id), &empty, &occupied, &no_legacy)[&id]
        );

        let known = HashMap::from([(id.clone(), 17)]);
        let preserved = stable_uid_map(std::slice::from_ref(&id), &known, &occupied, &no_legacy);
        assert_eq!(preserved[&id], 17);

        let legacy_uid = stable_uid(&id);
        let legacy = HashSet::from([legacy_uid]);
        let migrated = stable_uid_map(std::slice::from_ref(&id), &empty, &occupied, &legacy);
        assert_eq!(migrated[&id], legacy_uid);

        // This known FNV-1a collision makes the migration test deterministic.
        let first = "costarring".to_string();
        let second = "liquid".to_string();
        let hash = stable_uid(&first);
        assert_eq!(hash, stable_uid(&second));
        let legacy = HashSet::from([hash]);
        let occupied = HashSet::from([hash]);
        let both = stable_uid_map(&[first.clone(), second.clone()], &empty, &occupied, &legacy);
        assert_eq!(both[&first], hash);
        assert_ne!(both[&second], hash);
    }

    #[test]
    fn mapi_entry_id_migration_keeps_legacy_rows_and_distinct_messages() {
        let dir =
            std::env::temp_dir().join(format!("mailmuse-mapi-migrate-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir);
        let account: crate::model::Account = serde_json::from_value(serde_json::json!({
            "id": "mapi-account", "email": "a@example.test", "providerId": "", "transport": "mapi"
        }))
        .unwrap();
        store.accounts.put(account).unwrap();

        let synthetic_mid = "mapi-account::MAPI::legacy-hash";
        let mut legacy = row(false, None);
        legacy.id = "mapi-account::Inbox::1".into();
        legacy.account_id = "mapi-account".into();
        legacy.mailbox = "Inbox".into();
        legacy.uid = 1;
        legacy.message_id = format!("<{synthetic_mid}>");
        legacy.subject = "same conversation".into();
        legacy.text = "older cached body".into();
        store.messages.put(legacy).unwrap();

        let parsed = mime::parse(
            format!("Message-ID: <{synthetic_mid}>\r\nSubject: same conversation\r\n\r\nbody")
                .as_bytes(),
        );
        let report = persist_rows(
            &store,
            &dir,
            "mapi-account",
            "Inbox",
            "inbox",
            vec![RemoteRow::body(900, Flags::default(), parsed)
                .with_remote("mapi:entry:mapi-account:entry-1", "")],
        )
        .unwrap();
        assert_eq!(report.new_messages, 0);
        let migrated = store.messages.get("mapi-account::Inbox::1").unwrap();
        assert_eq!(migrated.uid, 1);
        assert_eq!(migrated.remote_id, "mapi:entry:mapi-account:entry-1");
        assert_eq!(store.messages_for_account("mapi-account").len(), 1);

        // A second message can have the same legacy synthetic Message-ID. Its
        // distinct EntryId must win over account-level Message-ID de-duplication.
        let parsed = mime::parse(
            format!(
                "Message-ID: <{synthetic_mid}>\r\nSubject: same conversation\r\n\r\nsecond body"
            )
            .as_bytes(),
        );
        persist_rows(
            &store,
            &dir,
            "mapi-account",
            "Inbox",
            "inbox",
            vec![RemoteRow::body(901, Flags::default(), parsed)
                .with_remote("mapi:entry:mapi-account:entry-2", "")],
        )
        .unwrap();
        let messages = store.messages_for_account("mapi-account");
        assert_eq!(messages.len(), 2);
        assert!(messages
            .iter()
            .any(|message| message.remote_id == "mapi:entry:mapi-account:entry-2"));
        let _ = std::fs::remove_dir_all(dir);
    }

    fn row(seen: bool, guard: Option<i64>) -> Message {
        Message {
            id: "m1".into(),
            account_id: "a".into(),
            mailbox: "INBOX".into(),
            uid: 1,
            message_id: String::new(),
            in_reply_to: None,
            references: vec![],
            from: Address::default(),
            to: vec![],
            cc: vec![],
            bcc: vec![],
            reply_to: None,
            subject: "s".into(),
            date: "2026-11-30T00:00:00Z".into(),
            snippet: String::new(),
            text: String::new(),
            html: None,
            flags: Flags {
                seen,
                ..Default::default()
            },
            size: 0,
            attachments: vec![],
            labels: vec![],
            snooze_until: None,
            folder_role: "inbox".into(),
            local_move_at: None,
            flags_updated_at: guard,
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

    #[test]
    fn failed_persistence_returns_an_error_without_advancing_the_cursor() {
        let dir =
            std::env::temp_dir().join(format!("mailmuse-sync-fail-{}", rand::random::<u64>()));
        let store = Store::open(&dir);
        let account = serde_json::from_value(serde_json::json!({
            "id": "a", "email": "a@example.test", "providerId": "", "transport": "imap"
        }))
        .unwrap();
        store.accounts.put(account).unwrap();
        std::fs::create_dir(dir.join("messages.jsonl")).unwrap();

        let result = persist_with_cursor(
            &store,
            &dir,
            "a",
            "INBOX",
            "inbox",
            vec![RemoteRow::body(
                1,
                Flags::default(),
                mime::parse(b"Subject: x\r\n\r\nbody"),
            )],
            Some((123, 1)),
        );
        assert!(result.is_err());
        assert!(store.mailbox_cursor("a", "INBOX").is_none());
        assert_eq!(store.messages.count(), 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn failed_ews_body_is_marked_for_a_later_retry() {
        let dir =
            std::env::temp_dir().join(format!("mailmuse-ews-pending-{}", rand::random::<u64>()));
        let store = Store::open(&dir);
        let account = serde_json::from_value(serde_json::json!({
            "id": "ews", "email": "a@example.test", "providerId": "", "transport": "ews"
        }))
        .unwrap();
        store.accounts.put(account).unwrap();
        let header =
            mime::parse(b"Subject: Header\r\nMessage-ID: <ews-pending@example.test>\r\n\r\n");
        let pending = RemoteRow::body(7, Flags::default(), header)
            .pending_ews_body()
            .with_remote("ews-item-7", "ck-1");
        persist_rows(&store, &dir, "ews", "Inbox", "inbox", vec![pending]).unwrap();
        let id = "ews::Inbox::7";
        assert!(store.messages.get(id).unwrap().ews_body_pending);

        persist_rows(
            &store,
            &dir,
            "ews",
            "Inbox",
            "inbox",
            vec![RemoteRow::flags_only(7, Flags::default())
                .pending_ews_body()
                .with_remote("ews-item-7", "ck-2")],
        )
        .unwrap();
        assert!(store.messages.get(id).unwrap().ews_body_pending);

        let complete = mime::parse(
            b"Subject: Full\r\nMessage-ID: <ews-pending@example.test>\r\n\r\nreceived body",
        );
        persist_rows(
            &store,
            &dir,
            "ews",
            "Inbox",
            "inbox",
            vec![RemoteRow::body(7, Flags::default(), complete)
                .complete_ews_body()
                .with_remote("ews-item-7", "ck-3")],
        )
        .unwrap();
        let saved = store.messages.get(id).unwrap();
        assert!(!saved.ews_body_pending);
        assert_eq!(saved.text, "received body");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn imap_body_completion_clears_the_durable_pending_marker() {
        let dir =
            std::env::temp_dir().join(format!("mailmuse-imap-pending-{}", rand::random::<u64>()));
        let store = Store::open(&dir);
        let account = serde_json::from_value(serde_json::json!({
            "id": "imap", "email": "a@example.test", "providerId": "", "transport": "imap"
        }))
        .unwrap();
        store.accounts.put(account).unwrap();
        let header = mime::parse_headers(
            b"Subject: Header\r\nMessage-ID: <imap-pending@example.test>\r\n\r\n",
            128,
        );
        persist_rows(
            &store,
            &dir,
            "imap",
            "INBOX",
            "inbox",
            vec![RemoteRow::body(7, Flags::default(), header).pending_imap_body()],
        )
        .unwrap();
        let id = "imap::INBOX::7";
        let summary = store.messages.get(id).unwrap();
        assert!(summary.imap_body_pending);
        assert!(summary.text.is_empty());
        drop(store);

        // Pending work is stored on the message row, so a process restart can
        // reconstruct the body queue instead of losing the unfinished fetch.
        let store = Store::open(&dir);
        assert!(store.messages.get(id).unwrap().imap_body_pending);

        let complete = mime::parse(
            b"Subject: Full\r\nMessage-ID: <imap-pending@example.test>\r\n\r\nreceived body",
        );
        persist_rows(
            &store,
            &dir,
            "imap",
            "INBOX",
            "inbox",
            vec![RemoteRow::body(7, Flags::default(), complete).complete_imap_body()],
        )
        .unwrap();
        let saved = store.messages.get(id).unwrap();
        assert!(!saved.imap_body_pending);
        assert_eq!(saved.text, "received body");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn arrival_and_remote_read_changes_are_reported_separately() {
        let dir = std::env::temp_dir().join(format!("mailmuse-sync-{}", rand::random::<u64>()));
        let store = Store::open(&dir);
        for (id, transport) in [("imap-account", "imap"), ("ews-account", "ews")] {
            let account = serde_json::from_value(serde_json::json!({
                "id": id, "email": format!("{id}@example.test"), "providerId": "", "transport": transport,
            }))
            .unwrap();
            store.accounts.put(account).unwrap();
        }
        let flags = |seen| Flags {
            seen,
            ..Default::default()
        };
        let body = || mime::parse(b"Subject: Test\r\nMessage-ID: <test@example.test>\r\n\r\nBody");
        for (account, seen) in [("imap-account", true), ("ews-account", false)] {
            let report = persist_rows(
                &store,
                &dir,
                account,
                "INBOX",
                "inbox",
                vec![RemoteRow::body(1, flags(seen), body())],
            )
            .unwrap();
            assert_eq!(report.new_messages, 1);
            assert_eq!(report.new_read_messages, usize::from(seen));
            assert!(report.messages_changed);
            let report = persist_rows(
                &store,
                &dir,
                account,
                "INBOX",
                "inbox",
                vec![RemoteRow::flags_only(1, flags(true))],
            )
            .unwrap();
            assert_eq!(report.new_messages, 0);
            assert_eq!(report.new_read_messages, 0);
            assert_eq!(report.messages_changed, !seen);
            let saved = store.messages.get(&format!("{account}::INBOX::1")).unwrap();
            assert!(saved.flags.seen);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ews_sent_copy_matches_local_row_by_remote_item_id_when_message_id_differs() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-ews-sent-dedupe-{}",
            rand::random::<u64>()
        ));
        let store = Store::open(&dir);
        let account: crate::model::Account = serde_json::from_value(serde_json::json!({
            "id": "ews-account", "email": "me@example.test", "providerId": "", "transport": "ews"
        }))
        .unwrap();
        store.accounts.put(account).unwrap();
        let mut local = row(true, None);
        local.id = "ews-account::Sent::local".into();
        local.account_id = "ews-account".into();
        local.mailbox = "Sent".into();
        local.folder_role = "sent".into();
        local.message_id = "local-stub@example.test".into();
        local.remote_id = "ews-item-123".into();
        local.text = "sent body".into();
        store.messages.put(local).unwrap();

        let parsed = mime::parse(
            b"Subject: Sent\r\nMessage-ID: <server-generated@example.test>\r\n\r\nSent body",
        );
        let report = persist_rows(
            &store,
            &dir,
            "ews-account",
            "Sent Items",
            "sent",
            vec![RemoteRow::body(
                1,
                Flags {
                    seen: true,
                    ..Default::default()
                },
                parsed,
            )
            .with_remote("ews-item-123", "change-2")],
        )
        .unwrap();
        assert_eq!(report.new_messages, 0);
        assert_eq!(store.messages_for_account("ews-account").len(), 1);
        assert_eq!(
            store
                .messages
                .get("ews-account::Sent::local")
                .unwrap()
                .remote_id,
            "ews-item-123"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Snapshot authority for the transport each test is about.
    fn imap() -> FlagAuthority {
        FlagAuthority::for_transport("imap")
    }

    fn ews() -> FlagAuthority {
        FlagAuthority::for_transport("ews")
    }

    /// The reported bug: read a message, the next incremental fetch still says
    /// `\Seen` is absent, and the unread badge comes back. The local value is
    /// protected until the server confirms it.
    #[test]
    fn a_local_read_survives_a_stale_remote_snapshot() {
        let now = 1_000_000;
        let (flags, guard, _) = merge_flags(
            Flags::default(),
            Some(&row(true, Some(now - 5_000))),
            now,
            imap(),
        );
        assert!(
            flags.seen,
            "local read must outrank an unconfirmed snapshot"
        );
        assert_eq!(
            guard,
            Some(now - 5_000),
            "the guard must stay until it lands"
        );
    }

    #[test]
    fn the_guard_clears_when_the_server_agrees_or_the_grace_ends() {
        let now = 1_000_000;
        let confirmed = Flags {
            seen: true,
            ..Default::default()
        };
        let (flags, guard, _) =
            merge_flags(confirmed, Some(&row(true, Some(now - 5_000))), now, imap());
        assert!(flags.seen);
        assert_eq!(guard, None, "remote caught up: stop overriding it");

        // Past the grace window and still unconfirmed → remote wins again, so a
        // change made on another device is not blocked forever.
        let (flags, guard, _) = merge_flags(
            Flags::default(),
            Some(&row(true, Some(now - LOCAL_FLAG_GRACE_MS - 1))),
            now,
            imap(),
        );
        assert!(!flags.seen);
        assert_eq!(guard, None);
    }

    #[test]
    fn transports_that_cannot_write_flags_keep_the_local_value() {
        let (flags, guard, _) = merge_flags(
            Flags::default(),
            Some(&row(true, Some(1))),
            1_000_000,
            FlagAuthority::read_only(),
        );
        assert!(
            flags.seen,
            "POP3/MAPI snapshots are not authoritative for seen"
        );
        assert_eq!(guard, Some(1));
    }

    #[test]
    fn an_imap_snapshot_does_not_drop_a_local_star() {
        // Plenty of IMAP servers never echo `\Flagged` back; dropping the star
        // on their word would lose it on every sync.
        let mut old = row(true, None);
        old.flags.flagged = true;
        let (flags, _, _) = merge_flags(
            Flags {
                seen: true,
                ..Default::default()
            },
            Some(&old),
            1_000_000,
            imap(),
        );
        assert!(flags.flagged);
    }

    #[test]
    fn an_ews_snapshot_can_unstar_because_the_server_is_authoritative() {
        // Un-starred on a phone: EWS returns a real `NotFlagged`, and the local
        // row has no pending write, so the change has to come through.
        let mut old = row(true, None);
        old.flags.flagged = true;
        let (flags, _, star_guard) = merge_flags(
            Flags {
                seen: true,
                ..Default::default()
            },
            Some(&old),
            1_000_000,
            ews(),
        );
        assert!(!flags.flagged);
        assert_eq!(star_guard, None);
    }

    #[test]
    fn a_pending_unstar_is_not_resurrected_by_a_stale_ews_snapshot() {
        // The user un-starred here and the UpdateItem did not land, so the
        // server still reports Flagged. The star must stay off.
        let now = 1_000_000;
        let mut old = row(true, None);
        old.flags.flagged = false;
        old.flagged_updated_at = Some(now - 3_000);
        let (flags, _, star_guard) = merge_flags(
            Flags {
                seen: true,
                flagged: true,
                ..Default::default()
            },
            Some(&old),
            now,
            ews(),
        );
        assert!(!flags.flagged, "the local un-star must win until it lands");
        assert_eq!(star_guard, Some(now - 3_000));
    }

    #[test]
    fn starring_does_not_extend_the_read_guard() {
        // A star write must not pin `seen` for a day: the two guards are
        // independent on purpose. Here the read is still pending (guard set)
        // while the star already landed.
        let now = 1_000_000;
        let mut old = row(true, Some(now - 1_000));
        old.flags.flagged = true;
        let (flags, seen_guard, star_guard) = merge_flags(
            Flags {
                seen: false,
                flagged: true,
                ..Default::default()
            },
            Some(&old),
            now,
            ews(),
        );
        assert!(
            flags.seen,
            "the pending local read still outranks the snapshot"
        );
        assert_eq!(seen_guard, Some(now - 1_000));
        assert!(flags.flagged);
        assert_eq!(
            star_guard, None,
            "the star has its own guard, already cleared"
        );
    }

    fn window(uids: &[u32]) -> imap::Window {
        imap::Window {
            mailbox: "INBOX".into(),
            uid_validity: 7,
            total: uids.len() as u32,
            rows: uids
                .iter()
                .map(|uid| imap::WindowRow {
                    uid: *uid,
                    flags: Flags::default(),
                    size: Some(10),
                    parsed: None,
                })
                .collect(),
        }
    }

    #[test]
    fn a_missing_header_does_not_advance_the_cursor_past_unlisted_mail() {
        let rows = window(&[10, 11, 12, 13, 14]).rows;
        let known = HashSet::from([10, 11]);
        let fetched = HashSet::from([12, 14]);
        assert_eq!(
            highest_contiguous_window_uid(&rows, &known, &fetched, 11),
            12
        );

        let fetched = HashSet::from([12, 13, 14]);
        assert_eq!(
            highest_contiguous_window_uid(&rows, &known, &fetched, 11),
            14
        );
    }

    /// UIDs are only stable inside one UIDVALIDITY. Without this check a
    /// renewed mailbox keeps asking for `UID <old_cursor>:*` — which the server
    /// answers with nothing — and new mail silently never appears again.
    #[test]
    fn a_renewed_uidvalidity_is_detected() {
        assert!(renewal_detected(Some(100), 101));
        assert!(!renewal_detected(Some(100), 100));
        // Unknown on either side is never a change.
        assert!(!renewal_detected(None, 100));
        assert!(!renewal_detected(Some(100), 0));
        assert!(!renewal_detected(Some(0), 100));
    }
}
