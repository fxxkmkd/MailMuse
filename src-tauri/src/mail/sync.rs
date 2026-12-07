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
    /// Present when the transport write-back needs an opaque id (EWS).
    pub remote: Option<RemoteRef>,
    ews_body_pending: Option<bool>,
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

type FetchResult = (Vec<RemoteRow>, u32, String, Option<(u32, u32)>);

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
    let lock = state.sync_lock(account_id);
    let _guard = lock.lock().await;
    sync_account_locked(state, account_id, limit).await
}

/// The body of [`sync_account`], for callers that already hold the per-account
/// sync guard (the IDLE watcher's ingest path).
async fn sync_account_locked(
    state: Arc<AppState>,
    account_id: &str,
    limit: Option<u32>,
) -> ApiResult<SyncReport> {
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
        accounts::credential(&state, &account).await?
    };

    let (remote, total, mailbox, cursor) =
        fetch_role(&state, &account, &cred, "inbox", limit).await?;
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

    let mut updated = account.clone();
    updated.last_sync_at = Some(now_iso());
    updated.status = "ok".into();
    updated.status_message.clear();
    let _ = state.store.accounts.put(updated);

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
    let lock = state.sync_lock(account_id);
    let _guard = lock.lock().await;
    let account = accounts::get(&state, account_id)?;
    // POP3 / EWS / MAPI have no UID cursor to advance. Their fetches are still
    // incremental — POP3 diffs `UIDL`, EWS diffs item ids — but they need a
    // window to compare against, so the poll asks for a bounded page.
    if account.usable_transport() != "imap" {
        let local = state.store.messages_for_account(account_id).len();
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

    let cred = accounts::credential(&state, &account).await?;
    let acc = account.clone();
    let credential = cred.clone();
    let delta = tokio::task::spawn_blocking(move || {
        imap::fetch_new_since(&acc, &credential, "INBOX", after, Some(30))
    })
    .await
    .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
    .map_err(ApiError::upstream)?;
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
        .map(|m| RemoteRow::body(m.uid, m.flags, m.parsed))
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

/// Which UIDs of the window still need their body downloaded: the ones whose
/// row the local store does not hold.
///
/// Kept separate from [`finish_window`] so the "a re-sync downloads nothing"
/// rule can be tested without a live server.
fn uids_needing_bodies(window: &imap::Window, known: &HashSet<u32>) -> Vec<u32> {
    window
        .rows
        .iter()
        .filter(|row| !known.contains(&row.uid))
        .map(|row| row.uid)
        .collect()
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
    let stale: Vec<String> = state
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
        .map(|m| m.id)
        .collect();
    let dropped = stale.len();
    if !stale.is_empty() {
        state.store.messages.delete_many(&stale)?;
        for id in &stale {
            crate::blob::remove(&state.data_dir, id);
        }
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
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad("本地保险库已锁定，无法同步邮件"));
    }
    let account = accounts::get(&state, account_id)?;
    let cred = accounts::credential(&state, &account).await?;
    let (remote, total, mailbox, cursor) =
        fetch_role(&state, &account, &cred, "inbox", limit).await?;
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
    let mut updated = account.clone();
    updated.last_sync_at = Some(now_iso());
    updated.status = "ok".into();
    updated.status_message.clear();
    let _ = state.store.accounts.put(updated);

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
/// A row is `parsed: None` when the message body is already in the local store
/// and only its flags needed refreshing — that is what keeps a re-sync of an
/// unchanged mailbox down to a metadata round-trip on every transport.
async fn fetch_role(
    state: &Arc<AppState>,
    account: &crate::model::Account,
    cred: &imap::Credential,
    role: &str,
    limit: u32,
) -> ApiResult<FetchResult> {
    match account.usable_transport() {
        "ews" => {
            let items = ews::find_items(&state.http_ews(), account, cred, role, limit).await?;
            let name = match role {
                "spam" => "Junk Email",
                "sent" => "Sent Items",
                "drafts" => "Drafts",
                "trash" => "Deleted Items",
                "archive" => "Archive",
                _ => "Inbox",
            };
            // Only items the store has not seen *in this folder* need a body.
            // `FindItem` already answered with headers, so a quiet mailbox costs
            // one SOAP call and no MIME transfer at all. New items are batched
            // instead of capped: the old `.take(50)` left every message past the
            // fiftieth with a placeholder body, and it was never repaired because
            // the next sync saw the row and stopped asking.
            let known = known_uids_in(state, &account.id, name);
            let pending: Vec<Message> = state
                .store
                .messages_for_account(&account.id)
                .into_iter()
                .filter(|m| {
                    m.mailbox.eq_ignore_ascii_case(name)
                        && m.ews_body_pending
                        && !m.remote_id.is_empty()
                })
                .collect();
            const EWS_BODY_BATCH: usize = 50;
            let mut ids: Vec<String> = items
                .iter()
                .filter(|i| {
                    !known.contains(&stable_uid(&i.item_id))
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
                let uid = stable_uid(&item.item_id);
                let full = bodies.get(&item.item_id);
                let row = match full {
                    Some(full) => RemoteRow::body(uid, ews::flags_for(full), ews::to_parsed(full))
                        .complete_ews_body(),
                    None if known.contains(&uid) => {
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
            Ok((converted, items.len() as u32, name.to_string(), None))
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
            let converted = fetched
                .into_iter()
                .enumerate()
                .map(|(index, parsed)| {
                    RemoteRow::body(
                        index as u32 + 1,
                        Flags {
                            seen: false,
                            ..Default::default()
                        },
                        parsed,
                    )
                })
                .collect::<Vec<_>>();
            Ok((converted, total, "Inbox".to_string(), None))
        }
        "pop3" => {
            let acc = account.clone();
            let credential = cred.clone();
            let known = known_uids_in(state, &account.id, "INBOX");
            let fetched = tokio::task::spawn_blocking(move || {
                pop3::fetch_recent(&acc, &credential, limit, &known)
            })
            .await
            .map_err(|e| ApiError::upstream(format!("POP3 任务失败: {e}")))??;
            let total = fetched.len() as u32;
            let converted = fetched
                .into_iter()
                .map(|r| RemoteRow::body(r.uid, r.flags, r.parsed))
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

/// IMAP: metadata window first, bodies only for UIDs we do not have.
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
    let acc = account.clone();
    let credential = cred.clone();
    let wanted = role.to_string();
    let window =
        tokio::task::spawn_blocking(move || imap::fetch_window(&acc, &credential, &wanted, limit))
            .await
            .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
            .map_err(ApiError::upstream)?;

    // The mailbox may have been rebuilt on the server; UIDs then name other
    // messages, so the local copy is dropped *before* phase 2 decides what is
    // new. The window itself was read under the new validity, so it stays
    // usable — no second round-trip is needed.
    mailbox_was_renewed(state, &account.id, &window.mailbox, window.uid_validity)?;
    finish_window(state, account, cred, window).await
}

/// Phase 2 of the IMAP fetch: download bodies for the new UIDs only.
async fn finish_window(
    state: &Arc<AppState>,
    account: &crate::model::Account,
    cred: &imap::Credential,
    window: imap::Window,
) -> ApiResult<FetchResult> {
    let known = known_uids_in(state, &account.id, &window.mailbox);
    let need = uids_needing_bodies(&window, &known);

    let mut bodies: HashMap<u32, imap::RemoteMessage> = if need.is_empty() {
        HashMap::new()
    } else {
        let acc = account.clone();
        let credential = cred.clone();
        let mailbox = window.mailbox.clone();
        let fetched = tokio::task::spawn_blocking(move || {
            imap::fetch_bodies(&acc, &credential, &mailbox, &need)
        })
        .await
        .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
        .map_err(ApiError::upstream)?;
        fetched.into_iter().map(|m| (m.uid, m)).collect()
    };

    // `remove` rather than `get`: a parsed body owns its raw bytes and decoded
    // parts, and cloning it per row would double the memory of a first sync.
    let rows = window
        .rows
        .iter()
        .map(|row| match bodies.remove(&row.uid) {
            // The body fetch is a later server snapshot than the window.
            Some(message) => RemoteRow::body(row.uid, message.flags, message.parsed),
            None => RemoteRow::flags_only(row.uid, row.flags),
        })
        .collect::<Vec<_>>();

    // Record the cursor: this window's newest UID plus the validity it was read
    // under, so the next incremental poll and the next restart both resume here.
    // The cursor only ever moves forward for a given validity — a "refresh the
    // newest 30" pass must not drag it backwards and make the next poll re-read
    // mail it already had.
    let previous = state
        .store
        .mailbox_cursor(&account.id, &window.mailbox)
        .filter(|cursor| cursor.uid_validity == window.uid_validity)
        .map(|cursor| cursor.last_uid)
        .unwrap_or(0);
    let highest = window
        .rows
        .iter()
        .map(|row| row.uid)
        .max()
        .unwrap_or(0)
        .max(previous);
    let cursor = (window.uid_validity != 0).then_some((window.uid_validity, highest));
    Ok((rows, window.total, window.mailbox, cursor))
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
    let key = format!("{}\u{1}bg-junk", account.id);
    if !state.claim_folder_sync(&key, std::time::Duration::from_secs(180)) {
        return;
    }
    match fetch_role(state, account, cred, "spam", limit).await {
        Ok((remote, _total, mailbox, cursor)) => {
            if remote.is_empty() {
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
    let account = accounts::get(&state, account_id)?;
    if !matches!(account.usable_transport(), "imap" | "pop3" | "ews") {
        return Ok(0);
    }
    // Backfill writes whole `Message` rows (flags included). Serialise it with
    // the sync pipeline and with `set_flags`, otherwise paging older mail could
    // persist a pre-read snapshot right after the user marked it read.
    let lock = state.sync_lock(account_id);
    let _guard = lock.lock().await;
    if account.usable_transport() == "ews" {
        let role = providers::role_for_folder(folder);
        return backfill_ews(state, &account, &role).await;
    }
    if account.usable_transport() == "pop3" {
        let cred = accounts::credential(&state, &account).await?;
        let (remote, _, mailbox, _) = fetch_role(&state, &account, &cred, "inbox", 200).await?;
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

    let cred = accounts::credential(&state, &account).await?;
    let acc = account.clone();
    let wanted = folder.to_string();
    let (rows, mailbox) =
        tokio::task::spawn_blocking(move || imap::fetch_before(&acc, &cred, &wanted, before, 200))
            .await
            .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
            .map_err(ApiError::upstream)?;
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
    let cred = accounts::credential(&state, account).await?;
    let offset = state
        .store
        .mailbox_cursor(&account.id, mailbox)
        .filter(|c| c.uid_validity == 0)
        .map(|c| c.last_uid)
        .unwrap_or(0);
    const PAGE_SIZE: u32 = 200;
    let page = ews::find_items_page(&state.http_ews(), account, &cred, role, PAGE_SIZE, offset)
        .await
        .map_err(ApiError::upstream)?;
    let known = known_uids_in(&state, &account.id, mailbox);
    let pending: Vec<Message> = state
        .store
        .messages_for_account(&account.id)
        .into_iter()
        .filter(|m| m.mailbox.eq_ignore_ascii_case(mailbox) && m.ews_body_pending)
        .collect();
    let mut ids: Vec<String> = page
        .items
        .iter()
        .filter(|item| {
            !known.contains(&stable_uid(&item.item_id))
                || pending.iter().any(|m| m.remote_id == item.item_id)
        })
        .map(|item| item.item_id.clone())
        .collect();
    ids.extend(pending.iter().map(|m| m.remote_id.clone()));
    ids.sort();
    ids.dedup();
    let mut bodies = HashMap::new();
    for batch in ids.chunks(50) {
        match ews::get_items(&state.http_ews(), account, &cred, batch).await {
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
        let uid = stable_uid(&item.item_id);
        let full = bodies.get(&item.item_id);
        let row =
            match full {
                Some(full) => RemoteRow::body(uid, ews::flags_for(full), ews::to_parsed(full))
                    .complete_ews_body(),
                None if known.contains(&uid) => {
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

    let mut updated = account.clone();
    updated.last_sync_at = Some(now_iso());
    updated.status = "ok".into();
    updated.status_message.clear();
    let _ = state.store.accounts.put(updated);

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

    let lock = state.sync_lock(account_id);
    let _guard = lock.lock().await;

    let result = sync_folder_locked(state.clone(), account, &folder).await;
    if result.is_err() {
        // Let the next click retry instead of waiting out the window.
        state.release_folder_sync(&key);
    }
    result.map(Some)
}

async fn sync_folder_locked(
    state: Arc<AppState>,
    account: crate::model::Account,
    folder: &str,
) -> ApiResult<SyncReport> {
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
    let cred = accounts::credential(&state, &account).await?;
    // Same two-phase path as INBOX: `folder` is either a role or a raw/decoded
    // label, and `fetch_window` resolves it against the server's LIST output.
    // Re-opening a folder the user keeps on screen therefore re-reads flags
    // only, instead of re-downloading its whole page every two minutes.
    let (remote, total, mailbox, cursor) =
        fetch_role(&state, &account, &cred, folder, limit).await?;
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
    let mut updated = account.clone();
    updated.last_sync_at = Some(now_iso());
    updated.status = "ok".into();
    updated.status_message.clear();
    let _ = state.store.accounts.put(updated);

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
    let authority = store
        .accounts
        .get(account_id)
        .map(|a| FlagAuthority::for_transport(a.usable_transport()))
        .unwrap_or_else(FlagAuthority::read_only);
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
            uid,
            flags,
            parsed,
            remote,
            ews_body_pending,
        } = row;
        let id = format!("{account_id}::{mailbox}::{uid}");
        let existing = store.messages.get(&id);

        // Bodies are only downloaded for UIDs the store has never seen, so a
        // `None` here means "refresh this row's flags and nothing else". A row
        // that is somehow missing is skipped: the next window fetch will treat
        // its UID as unknown and download it properly, which is much better
        // than materialising a bodyless message that looks empty forever.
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
        let duplicate_id = mid_index
            .get(&mid)
            .cloned()
            .filter(|dup_id| !mid.is_empty() && dup_id != &id)
            .or_else(|| {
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
            priority,
            priority_source,
            bulk_hint: parsed.bulk,
            otp,
            list_unsubscribe: parsed.list_unsubscribe,
            list_unsubscribe_post: parsed.list_unsubscribe_post,
        });
    }

    store.messages.put_many(batch)?;
    for id in duplicate_ids {
        store.messages.delete(&id)?;
        crate::blob::remove(data_dir, &id);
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
                })
                .collect(),
        }
    }

    /// The whole point of the two-phase fetch: a re-sync of a window the store
    /// already holds must ask for **no** bodies at all.
    #[test]
    fn a_known_window_needs_no_body_download() {
        let known: HashSet<u32> = [11, 12, 13].into_iter().collect();
        assert!(uids_needing_bodies(&window(&[11, 12, 13]), &known).is_empty());
    }

    #[test]
    fn only_new_uids_are_downloaded() {
        let known: HashSet<u32> = [11, 12].into_iter().collect();
        assert_eq!(
            uids_needing_bodies(&window(&[11, 12, 13, 14]), &known),
            vec![13, 14]
        );
        // Nothing known yet (first sync): the whole window still gets bodies,
        // otherwise the list would show empty rows.
        assert_eq!(
            uids_needing_bodies(&window(&[1, 2]), &HashSet::new()),
            vec![1, 2]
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
