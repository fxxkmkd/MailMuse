//! Unified sync: pick the transport, fetch, merge, persist.
//!
//! Local-only state (labels, snooze) survives re-syncs; server flags win for
//! `seen` **unless** a local read/unread has not been confirmed by the server
//! yet (`Message::flags_updated_at`), because merging the stale snapshot is
//! what resurrected the unread badge. A local star is never dropped either,
//! since plenty of IMAP servers do not round-trip `\Flagged` reliably.

use std::collections::HashMap;
use std::sync::Arc;

use crate::error::{ApiError, ApiResult};
use crate::mail::{accounts, ews, imap, mapi, mime, pop3, providers};
use crate::model::{Flags, Message};
use crate::state::AppState;
use crate::store::Store;
use crate::util::now_iso;

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    pub account_id: String,
    pub mailbox: String,
    pub transport: String,
    pub fetched: usize,
    pub total: u32,
    pub new_messages: usize,
}

pub async fn sync_account(
    state: Arc<AppState>,
    account_id: &str,
    limit: Option<u32>,
) -> ApiResult<SyncReport> {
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

    let (remote, total, mailbox) = fetch_role(&state, &account, &cred, "inbox", limit).await?;

    let role = providers::role_for_folder(&mailbox);
    // persist() does synchronous disk IO (jsonl reads/writes + blob writes).
    // Running it on the async runtime blocks every other request on that
    // worker; move it to the blocking pool so a large sync does not stall the
    // server. The state Arc is cloned into the task so the closure is 'static.
    let state_for_persist = state.clone();
    let account_id_for_persist = account.id.clone();
    let mailbox_for_persist = mailbox.clone();
    let role_for_persist = role.clone();
    let new_messages = tokio::task::spawn_blocking(move || {
        persist(
            &state_for_persist,
            &account_id_for_persist,
            &mailbox_for_persist,
            &role_for_persist,
            remote,
        )
    })
    .await
    .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))?;

    // 垃圾邮件 is the one folder the background pipeline must not skip: a
    // misfiled invoice never shows up in INBOX, so "sync everything the user
    // cares about" has to include it. Throttled per account to keep the 20 s
    // poll from re-downloading the junk folder on every tick.
    pull_junk(&state, &account, &cred, limit).await;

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
        new_messages,
    })
}

/// One cheap poll for the background loop: append only UIDs newer than the
/// newest one we already hold.
///
/// The adaptive poll used to call [`sync_account`] with a fixed "recent N"
/// window, which made every tick re-download the same handful of bodies and,
/// on a freshly installed profile, left the store holding only that window —
/// the "每个邮箱都只有 31 封" bug. A UID cursor keeps the local mailbox growing
/// instead of circling a fixed slice of it.
pub async fn sync_incremental(state: Arc<AppState>, account_id: &str) -> ApiResult<SyncReport> {
    let lock = state.sync_lock(account_id);
    let _guard = lock.lock().await;
    let account = accounts::get(&state, account_id)?;
    // POP3 / EWS / MAPI have no UID cursor to advance: a stable UID/UIDL hash
    // makes a bounded recent fetch idempotent. Seed the full window on an empty
    // profile, then keep polls cheap.
    if account.usable_transport() != "imap" {
        let local = state.store.messages_for_account(account_id).len();
        let limit = if local == 0 { None } else { Some(60) };
        return sync_account_locked(state, account_id, limit).await;
    }

    let after = state
        .store
        .messages_for_account(account_id)
        .into_iter()
        .filter(|m| m.folder_role.eq_ignore_ascii_case("inbox"))
        .map(|m| m.uid)
        .max()
        .unwrap_or(0);
    if after == 0 {
        // Nothing indexed yet (fresh profile or a brand-new account): seed the
        // full configured window instead of a token slice.
        return sync_account_locked(state, account_id, None).await;
    }

    let cred = accounts::credential(&state, &account).await?;
    let acc = account.clone();
    let credential = cred.clone();
    let (rows, _highest) = tokio::task::spawn_blocking(move || {
        imap::fetch_new_since(&acc, &credential, "INBOX", after)
    })
    .await
    .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
    .map_err(ApiError::upstream)?;

    let remote = rows
        .into_iter()
        .map(|m| (m.uid, m.flags, m.parsed))
        .collect::<Vec<_>>();
    let report = ingest_remote(state.clone(), account_id, "INBOX", remote).await?;
    pull_junk(&state, &account, &cred, 120).await;
    Ok(report)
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
    let account = accounts::get(&state, account_id)?;
    let cred = accounts::credential(&state, &account).await?;
    let (remote, total, mailbox) = fetch_role(&state, &account, &cred, "inbox", limit).await?;
    let role = providers::role_for_folder(&mailbox);
    let state_for_persist = state.clone();
    let account_id_for_persist = account.id.clone();
    let mailbox_for_persist = mailbox.clone();
    let new_messages = tokio::task::spawn_blocking(move || {
        persist(
            &state_for_persist,
            &account_id_for_persist,
            &mailbox_for_persist,
            &role,
            remote,
        )
    })
    .await
    .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))?;

    Ok(SyncReport {
        account_id: account.id,
        mailbox,
        transport: "imap".into(),
        fetched: total as usize,
        total,
        new_messages,
    })
}

/// Fetch one folder by canonical role, whichever transport the account uses.
///
/// Returns `(messages, server total, mailbox name to persist)`. Only INBOX is
/// reachable on POP3/MAPI, and those transports ignore `role`.
async fn fetch_role(
    state: &Arc<AppState>,
    account: &crate::model::Account,
    cred: &imap::Credential,
    role: &str,
    limit: u32,
) -> ApiResult<(Vec<(u32, Flags, mime::Parsed)>, u32, String)> {
    match account.usable_transport() {
        "ews" => {
            let items = ews::find_items(&state.http(), account, cred, role, limit).await?;
            // EWS GetItem is one SOAP call per batch: cap the bodies we pull to
            // a sane per-request ceiling instead of the old hard-coded 25, but
            // still avoid asking the server for hundreds of full MIME blobs in
            // one round-trip (which times out on on-prem Exchange).
            const EWS_BODY_BATCH: usize = 50;
            let ids: Vec<String> = items
                .iter()
                .map(|i| i.item_id.clone())
                .take(limit as usize)
                .take(EWS_BODY_BATCH)
                .collect();
            let mut bodies: HashMap<String, ews::EwsItem> = HashMap::new();
            if let Ok(full) = ews::get_items(&state.http(), account, cred, &ids).await {
                for item in full {
                    bodies.insert(item.item_id.clone(), item);
                }
            }
            let mut converted: Vec<(u32, Flags, mime::Parsed)> = Vec::new();
            for item in items.iter() {
                let merged = bodies
                    .get(&item.item_id)
                    .cloned()
                    .unwrap_or_else(|| item.clone());
                // EWS has no numeric UID; the old code used `len - index`, which
                // changes when the server reorders, so the same message got a
                // different `id` on every sync and was duplicated in the store.
                // A stable hash of the immutable item id is the right key.
                converted.push((
                    stable_uid(&item.item_id),
                    ews::flags_for(&merged),
                    ews::to_parsed(&merged),
                ));
            }
            let name = match role {
                "spam" => "Junk Email",
                "sent" => "Sent Items",
                "drafts" => "Drafts",
                "trash" => "Deleted Items",
                "archive" => "Archive",
                _ => "Inbox",
            };
            Ok((converted, items.len() as u32, name.to_string()))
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
                    (
                        index as u32 + 1,
                        Flags {
                            seen: false,
                            ..Default::default()
                        },
                        parsed,
                    )
                })
                .collect::<Vec<_>>();
            Ok((converted, total, "Inbox".to_string()))
        }
        "pop3" => {
            let acc = account.clone();
            let credential = cred.clone();
            let fetched =
                tokio::task::spawn_blocking(move || pop3::fetch_recent(&acc, &credential, limit))
                    .await
                    .map_err(|e| ApiError::upstream(format!("POP3 任务失败: {e}")))??;
            let total = fetched.len() as u32;
            let converted = fetched
                .into_iter()
                .map(|r| (r.uid, r.flags, r.parsed))
                .collect::<Vec<_>>();
            Ok((converted, total, "INBOX".to_string()))
        }
        _ => {
            let acc = account.clone();
            let credential = cred.clone();
            let wanted = role.to_string();
            let (fetched, total, mailbox) = tokio::task::spawn_blocking(move || {
                if wanted == "inbox" {
                    imap::fetch_recent(&acc, &credential, "INBOX", limit)
                        .map(|(rows, total)| (rows, total, "INBOX".to_string()))
                } else {
                    imap::fetch_folder(&acc, &credential, &wanted, limit)
                }
            })
            .await
            .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))??;
            let converted = fetched
                .into_iter()
                .map(|r| (r.uid, r.flags, r.parsed))
                .collect::<Vec<_>>();
            Ok((converted, total, mailbox))
        }
    }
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
        Ok((remote, _total, mailbox)) => {
            if remote.is_empty() {
                return;
            }
            let role = "spam".to_string();
            let state_for_persist = state.clone();
            let account_id = account.id.clone();
            let mailbox_for_persist = mailbox.clone();
            let persisted = tokio::task::spawn_blocking(move || {
                persist(&state_for_persist, &account_id, &mailbox_for_persist, &role, remote)
            })
            .await;
            match persisted {
                Ok(count) if count > 0 => {
                    crate::trace::log(&format!(
                        "sync | {} 垃圾邮件新增 {count} 封",
                        account.email
                    ));
                }
                Ok(_) => {}
                Err(err) => {
                    crate::trace::log(&format!("sync | 垃圾邮件持久化失败: {err}"));
                }
            }
        }
        Err(err) => {
            // Let the next tick retry: an expired token or a dropped socket
            // should not silence the folder for three minutes.
            state.release_folder_sync(&key);
            crate::trace::log(&format!(
                "sync | {} 垃圾邮件同步失败: {}",
                account.email, err.message
            ));
        }
    }
}

/// Pull the next window of *older* mail for a folder into the local store.
///
/// The initial sync only keeps the newest `initialLimit` messages; without this
/// a mailbox with thousands of messages could never be browsed past that
/// window even though the list is paged. The front-end calls it when the user
/// scrolls to the end of a folder.
pub async fn backfill(state: Arc<AppState>, account_id: &str, folder: &str) -> ApiResult<usize> {
    let account = accounts::get(&state, account_id)?;
    if account.usable_transport() != "imap" {
        return Ok(0);
    }
    // Backfill writes whole `Message` rows (flags included). Serialise it with
    // the sync pipeline and with `set_flags`, otherwise paging older mail could
    // persist a pre-read snapshot right after the user marked it read.
    let lock = state.sync_lock(account_id);
    let _guard = lock.lock().await;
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
    let (rows, mailbox) = tokio::task::spawn_blocking(move || {
        imap::fetch_before(&acc, &cred, &wanted, before, 200)
    })
    .await
    .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
    .map_err(ApiError::upstream)?;
    if rows.is_empty() {
        return Ok(0);
    }

    let fetched = rows.len();
    let persisted_role = providers::role_for_folder(&mailbox);
    let state_for_persist = state.clone();
    let account_id_for_persist = account.id.clone();
    let mailbox_for_persist = mailbox.clone();
    tokio::task::spawn_blocking(move || {
        persist(
            &state_for_persist,
            &account_id_for_persist,
            &mailbox_for_persist,
            &persisted_role,
            rows.into_iter().map(|m| (m.uid, m.flags, m.parsed)).collect(),
        )
    })
    .await
    .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))?;
    Ok(fetched)
}

/// Persist remote messages that were already fetched (the IDLE watcher's
/// header-first path: only the UIDs above the last known one) and touch the
/// account row. The caller must already hold the per-account sync guard.
pub(crate) async fn ingest_remote(
    state: Arc<AppState>,
    account_id: &str,
    mailbox: &str,
    remote: Vec<(u32, Flags, mime::Parsed)>,
) -> ApiResult<SyncReport> {
    let account = accounts::get(&state, account_id)?;
    let role = providers::role_for_folder(mailbox);
    let fetched = remote.len();
    let mut new_messages = 0usize;
    if !remote.is_empty() {
        let state_for_persist = state.clone();
        let account_id_for_persist = account_id.to_string();
        let mailbox_for_persist = mailbox.to_string();
        let role_for_persist = role.to_string();
        new_messages = tokio::task::spawn_blocking(move || {
            persist(
                &state_for_persist,
                &account_id_for_persist,
                &mailbox_for_persist,
                &role_for_persist,
                remote,
            )
        })
        .await
        .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))?;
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
        new_messages,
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
    let account = accounts::get(&state, account_id)?;
    // POP3/EWS/MAPI expose a single inbox; there is no folder to open.
    if account.usable_transport() != "imap" {
        return Ok(None);
    }
    let key = format!("{account_id}\u{1}{folder}");
    if !state.claim_folder_sync(&key, FOLDER_SYNC_TTL) {
        return Ok(None);
    }

    let lock = state.sync_lock(account_id);
    let _guard = lock.lock().await;

    let result = sync_folder_locked(state.clone(), account, folder).await;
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
    let limit = state
        .settings
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get()
        .sync
        .initial_limit;
    let cred = accounts::credential(&state, &account).await?;
    let acc = account.clone();
    let wanted = folder.to_string();
    // `fetch_folder` resolves a role or a decoded folder name against the
    // server's own LIST output and returns the wire name to persist.
    let (remote, total, mailbox) = tokio::task::spawn_blocking(move || {
        imap::fetch_folder(&acc, &cred, &wanted, limit)
    })
    .await
    .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))?
    .map_err(ApiError::upstream)?;

    let fetched = remote.len();
    let persisted_role = providers::role_for_folder(&mailbox);
    let state_for_persist = state.clone();
    let account_id = account.id.clone();
    let mailbox_for_persist = mailbox.clone();
    let role_for_persist = persisted_role.clone();
    let new_messages = tokio::task::spawn_blocking(move || {
        persist(
            &state_for_persist,
            &account_id,
            &mailbox_for_persist,
            &role_for_persist,
            remote
                .into_iter()
                .map(|m| (m.uid, m.flags, m.parsed))
                .collect(),
        )
    })
    .await
    .map_err(|e| ApiError::upstream(format!("持久化任务失败: {e}")))?;

    let mut updated = account.clone();
    updated.last_sync_at = Some(now_iso());
    updated.status = "ok".into();
    updated.status_message.clear();
    let _ = state.store.accounts.put(updated);

    Ok(SyncReport {
        account_id: account.id,
        mailbox,
        transport: "imap".into(),
        fetched,
        total,
        new_messages,
    })
}

/// FNV-1a 32-bit hash of an opaque server id, used as a stable `uid` for
/// transports that do not expose a numeric one (EWS). The same id always
/// hashes to the same u32, so the local row id `{account}::{mailbox}::{uid}`
/// stays constant across syncs even when the server changes ordering.
fn stable_uid(id: &str) -> u32 {
    let mut hash: u32 = 2_166_136_261;
    for byte in id.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

/// How long a local flag write may keep winning over a stale server snapshot
/// when the remote STORE never confirmed it. Long enough to survive a flaky
/// network and the next poll, short enough that a genuine change made on
/// another device (read there → mark unread here) is not blocked forever.
const LOCAL_FLAG_GRACE_MS: i64 = 24 * 60 * 60 * 1000;

/// Merge one remote flag snapshot into the row we already have.
///
/// Returns the flags to persist and the `flags_updated_at` guard for the new
/// row. The rules:
///
/// * a local star (`flagged`) is never dropped — many IMAP servers do not
///   round-trip `\Flagged`;
/// * a local `seen` whose remote write has not landed outranks the snapshot,
///   otherwise the next poll re-marks read mail unread (the bouncing badge);
/// * once the server agrees, the guard is dropped so genuine changes made on
///   another device still flow in;
/// * transports that cannot write flags (POP3, EWS, MAPI today) keep the local
///   value indefinitely: their snapshots are not authoritative for `seen`.
fn merge_flags(
    remote: Flags,
    existing: Option<&Message>,
    now: i64,
    remote_can_write_flags: bool,
) -> (Flags, Option<i64>) {
    let mut merged = remote;
    let Some(old) = existing else {
        return (merged, None);
    };

    merged.flagged = merged.flagged || old.flags.flagged;
    merged.answered = merged.answered || old.flags.answered;

    if let Some(at) = old.flags_updated_at {
        let fresh = !remote_can_write_flags || now.saturating_sub(at) < LOCAL_FLAG_GRACE_MS;
        if fresh && remote.seen != old.flags.seen {
            merged.seen = old.flags.seen;
            return (merged, Some(at));
        }
    }
    (merged, None)
}

fn persist(
    state: &AppState,
    account_id: &str,
    mailbox: &str,
    role: &str,
    remote: Vec<(u32, Flags, mime::Parsed)>,
) -> usize {
    let store: &Store = &state.store;
    let mut new_count = 0usize;
    let mut batch: Vec<Message> = Vec::with_capacity(remote.len());
    // Only IMAP (and, through it, the IDLE path) can write flags back. POP3 has
    // no flags at all and EWS/MAPI flag writes are not implemented, so for
    // those transports the server's `seen: false` is not authoritative and a
    // local read must stay read.
    let remote_can_write_flags = store
        .accounts
        .get(account_id)
        .map(|a| a.usable_transport() == "imap")
        .unwrap_or(false);
    let now = crate::util::now_ms();

    for (uid, flags, parsed) in remote {
        let id = format!("{account_id}::{mailbox}::{uid}");
        let existing = store.messages.get(&id);
        if existing.is_none() {
            new_count += 1;
        }

        // Keep the original bytes when there is something to download later.
        if let Some(raw) = &parsed.raw {
            let _ = crate::blob::save(&state.data_dir, &id, raw);
        }

        let (merged_flags, flags_updated_at) =
            merge_flags(flags, existing.as_ref(), now, remote_can_write_flags);
        let (labels, snooze) = match &existing {
            Some(old) => (old.labels.clone(), old.snooze_until.clone()),
            None => (Vec::new(), None),
        };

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
            bcc: Vec::new(),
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
            folder_role: role.to_string(),
            flags_updated_at,
        });
    }

    if let Err(err) = store.messages.put_many(batch) {
        eprintln!("[sync] 写入本地存储失败: {err}");
        return 0;
    }
    new_count
}

/// Push a "sync" event for `report`, but only when it actually brought new
/// mail — the event is what triggers the desktop notification, the sidebar
/// badge update and the tray tooltip. Shared by the IDLE watcher and the
/// adaptive poller.
pub(crate) fn emit_new(state: &Arc<AppState>, report: &SyncReport) {
    if report.new_messages == 0 {
        return;
    }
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
        "newMessages": report.new_messages,
        "total": report.total,
        "at": now_iso(),
    }));
}

/// Folder list straight from the server (IMAP only; others report presets).
pub async fn folders(state: &AppState, account_id: &str) -> ApiResult<Vec<serde_json::Value>> {
    use serde_json::json;
    let account = accounts::get(state, account_id)?;
    if account.usable_transport() != "imap" {
        return Ok(vec![
            json!({ "name": "INBOX", "role": "inbox" }),
            json!({ "name": "Sent Items", "role": "sent" }),
            json!({ "name": "Deleted Items", "role": "trash" }),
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
            flags: Flags { seen, ..Default::default() },
            size: 0,
            attachments: vec![],
            labels: vec![],
            snooze_until: None,
            folder_role: "inbox".into(),
            flags_updated_at: guard,
        }
    }

    /// The reported bug: read a message, the next incremental fetch still says
    /// `\Seen` is absent, and the unread badge comes back. The local value is
    /// protected until the server confirms it.
    #[test]
    fn a_local_read_survives_a_stale_remote_snapshot() {
        let now = 1_000_000;
        let (flags, guard) =
            merge_flags(Flags::default(), Some(&row(true, Some(now - 5_000))), now, true);
        assert!(flags.seen, "local read must outrank an unconfirmed snapshot");
        assert_eq!(guard, Some(now - 5_000), "the guard must stay until it lands");
    }

    #[test]
    fn the_guard_clears_when_the_server_agrees_or_the_grace_ends() {
        let now = 1_000_000;
        let confirmed = Flags { seen: true, ..Default::default() };
        let (flags, guard) = merge_flags(confirmed, Some(&row(true, Some(now - 5_000))), now, true);
        assert!(flags.seen);
        assert_eq!(guard, None, "remote caught up: stop overriding it");

        // Past the grace window and still unconfirmed → remote wins again, so a
        // change made on another device is not blocked forever.
        let (flags, guard) = merge_flags(
            Flags::default(),
            Some(&row(true, Some(now - LOCAL_FLAG_GRACE_MS - 1))),
            now,
            true,
        );
        assert!(!flags.seen);
        assert_eq!(guard, None);
    }

    #[test]
    fn transports_that_cannot_write_flags_keep_the_local_value() {
        let (flags, guard) = merge_flags(Flags::default(), Some(&row(true, Some(1))), 1_000_000, false);
        assert!(flags.seen, "POP3/EWS/MAPI snapshots are not authoritative for seen");
        assert_eq!(guard, Some(1));
    }

    #[test]
    fn a_local_star_is_never_dropped() {
        let mut old = row(true, None);
        old.flags.flagged = true;
        let (flags, _) = merge_flags(Flags { seen: true, ..Default::default() }, Some(&old), 1_000_000, true);
        assert!(flags.flagged);
    }
}
