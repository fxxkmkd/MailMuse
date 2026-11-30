//! Unified sync: pick the transport, fetch, merge, persist.
//!
//! Local-only state (labels, snooze) survives re-syncs; server flags win for
//! `seen` but a local star is never dropped, because plenty of IMAP servers do
//! not round-trip `\Flagged` reliably.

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

    let (remote, total, mailbox) = match transport.as_str() {
        "ews" => {
            let items = ews::find_items(&state.http(), &account, &cred, "inbox", limit).await?;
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
            if let Ok(full) = ews::get_items(&state.http(), &account, &cred, &ids).await {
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
            (converted, items.len() as u32, "Inbox".to_string())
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
            (converted, total, "Inbox".to_string())
        }
        "pop3" => {
            let acc = account.clone();
            let credential = cred;
            let fetched =
                tokio::task::spawn_blocking(move || pop3::fetch_recent(&acc, &credential, limit))
                    .await
                    .map_err(|e| ApiError::upstream(format!("POP3 任务失败: {e}")))??;
            let total = fetched.len() as u32;
            let converted = fetched
                .into_iter()
                .map(|r| (r.uid, r.flags, r.parsed))
                .collect::<Vec<_>>();
            (converted, total, "INBOX".to_string())
        }
        _ => {
            let acc = account.clone();
            let credential = cred;
            let (fetched, total) = tokio::task::spawn_blocking(move || {
                imap::fetch_recent(&acc, &credential, "INBOX", limit)
            })
            .await
            .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))??;
            let converted = fetched
                .into_iter()
                .map(|r| (r.uid, r.flags, r.parsed))
                .collect::<Vec<_>>();
            (converted, total, "INBOX".to_string())
        }
    };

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

        let mut merged_flags = flags;
        let (labels, snooze) = match &existing {
            Some(old) => {
                merged_flags.flagged = merged_flags.flagged || old.flags.flagged;
                merged_flags.answered = merged_flags.answered || old.flags.answered;
                (old.labels.clone(), old.snooze_until.clone())
            }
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
    let names = tokio::task::spawn_blocking(move || imap::list_folders(&acc, &cred))
        .await
        .map_err(|e| ApiError::upstream(format!("IMAP 任务失败: {e}")))??;

    Ok(names
        .into_iter()
        .map(|name| {
            let role = providers::role_for_folder(&name);
            json!({ "name": name, "role": role })
        })
        .collect())
}
