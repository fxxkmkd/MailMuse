//! Durable, bounded queue for completing IMAP messages after their list rows
//! have been saved. `imap_body_pending` is the queue record: unfinished work
//! survives restarts, while this module limits live workers and batch size.

use std::sync::Arc;
use std::time::Duration;

use crate::error::{ApiError, ApiResult};
use crate::mail::{accounts, imap, sync};
use crate::state::AppState;

const BODY_BATCH_SIZE: usize = 12;
const MAX_ATTEMPTS: usize = 3;
const RETRY_DELAYS: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(8)];
const QUEUE_RETRY_DELAY: Duration = Duration::from_secs(30);

/// Requeue durable IMAP body work after startup or vault unlock.
pub fn ensure(state: &Arc<AppState>) {
    if !state.vault.is_unlocked() {
        return;
    }
    for account in state.store.accounts.all() {
        ensure_account(state, &account.id);
    }
}

/// Schedule one account if it has unfinished IMAP body rows.
pub fn ensure_account(state: &Arc<AppState>, account_id: &str) {
    if !state.vault.is_unlocked() || state.account_is_removing(account_id) {
        return;
    }
    let Some(account) = state.store.accounts.get(account_id) else {
        return;
    };
    if account.usable_transport() != "imap" {
        return;
    }
    let has_pending_rows = has_pending(state, account_id);
    let has_unchecked_legacy_stub = has_legacy_oversize_stub(state, account_id)
        && !state
            .imap_legacy_body_rechecks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(account_id);
    if !has_pending_rows && !has_unchecked_legacy_stub {
        return;
    }

    let inserted = state
        .imap_body_accounts
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(account_id.to_string());
    if !inserted {
        return;
    }

    let state = state.clone();
    let account_id = account_id.to_string();
    tauri::async_runtime::spawn(async move {
        let mut failures = 0;
        loop {
            match process_next_batch(&state, &account_id).await {
                Ok(true) => failures = 0,
                Ok(false) => break,
                Err(error) => {
                    failures += 1;
                    crate::trace::log(&format!(
                        "imap body queue | {account_id}: {} (attempt {failures}/{MAX_ATTEMPTS})",
                        error.message
                    ));
                    if failures >= MAX_ATTEMPTS {
                        break;
                    }
                    tokio::time::sleep(RETRY_DELAYS[failures - 1]).await;
                }
            }
        }

        state
            .imap_body_accounts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&account_id);

        // Close the small race where a sync persisted a pending row while this
        // worker was finishing and its enqueue observed the active marker.
        if (has_pending(&state, &account_id)
            || (has_legacy_oversize_stub(&state, &account_id)
                && !state
                    .imap_legacy_body_rechecks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(&account_id)))
            && !state.account_is_removing(&account_id)
            && state.vault.is_unlocked()
        {
            let retry_state = state.clone();
            let retry_account = account_id.clone();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(QUEUE_RETRY_DELAY).await;
                ensure_account(&retry_state, &retry_account);
            });
        }
    });
}

fn has_pending(state: &AppState, account_id: &str) -> bool {
    let mut found = false;
    state.store.messages.for_each(|message| {
        found |= message.account_id == account_id && message.imap_body_pending;
    });
    found
}

fn has_legacy_oversize_stub(state: &AppState, account_id: &str) -> bool {
    let mut found = false;
    state.store.messages.for_each(|message| {
        found |= message.account_id == account_id
            && !message.imap_body_pending
            && message.text == imap::OVERSIZED_BODY_NOTICE;
    });
    found
}

fn requeue_legacy_oversize_stubs(state: &AppState, account_id: &str) -> ApiResult<()> {
    let mut candidates = Vec::new();
    state.store.messages.for_each(|message| {
        if message.account_id == account_id
            && !message.imap_body_pending
            && message.text == imap::OVERSIZED_BODY_NOTICE
        {
            candidates.push(message.clone());
        }
    });
    for mut message in candidates {
        message.imap_body_pending = true;
        state
            .store
            .messages
            .put(message)
            .map_err(|error| ApiError::internal(format!("重试邮件正文记录失败: {error}")))?;
    }
    state
        .imap_legacy_body_rechecks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(account_id.to_string());
    Ok(())
}

fn same_imap_connection(before: &crate::model::Account, current: &crate::model::Account) -> bool {
    before.id == current.id
        && before.usable_transport() == "imap"
        && current.usable_transport() == "imap"
        && before.provider_id == current.provider_id
        && before.email.eq_ignore_ascii_case(&current.email)
        && before.auth == current.auth
        && before.username == current.username
        && before.password == current.password
        && before.oauth_provider == current.oauth_provider
        && before.oauth_subject == current.oauth_subject
        && before.imap.host.eq_ignore_ascii_case(&current.imap.host)
        && before.imap.port == current.imap.port
        && before.imap.secure == current.imap.secure
        && before.imap.plain == current.imap.plain
        && before.imap.insecure == current.imap.insecure
}

async fn process_next_batch(state: &Arc<AppState>, account_id: &str) -> ApiResult<bool> {
    let mut removal = state.account_removal_receiver(account_id);
    if state.account_is_removing(account_id) {
        return Ok(false);
    }
    let permit = tokio::select! {
        biased;
        _ = removal.changed() => return Ok(false),
        permit = state.imap_body_permits.clone().acquire_owned() => {
            permit.map_err(|error| ApiError::upstream(format!("正文队列已关闭: {error}")))?
        }
    };

    let sync_guard = match sync::acquire_sync_guard(state, account_id).await {
        Ok(guard) => guard,
        Err(_) => return Ok(false),
    };
    if !state.vault.is_unlocked() || state.account_is_removing(account_id) {
        return Ok(false);
    }
    let needs_legacy_recheck = !state
        .imap_legacy_body_rechecks
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(account_id);
    if needs_legacy_recheck {
        requeue_legacy_oversize_stubs(state, account_id)?;
    }
    let account = accounts::get(state, account_id)?;
    if account.usable_transport() != "imap" {
        return Ok(false);
    }

    let mut pending = Vec::new();
    state.store.messages.for_each(|message| {
        if message.account_id == account_id && message.imap_body_pending {
            pending.push(message.clone());
        }
    });
    pending.sort_by(|left, right| {
        left.mailbox
            .cmp(&right.mailbox)
            .then_with(|| right.uid.cmp(&left.uid))
    });
    let Some(first) = pending.first() else {
        return Ok(false);
    };
    let mailbox = first.mailbox.clone();
    let expected_uid_validity = state
        .store
        .mailbox_cursor(account_id, &mailbox)
        .map(|cursor| cursor.uid_validity)
        .filter(|validity| *validity != 0);
    let mut uids = pending
        .into_iter()
        .filter(|message| message.mailbox == mailbox)
        .take(BODY_BATCH_SIZE)
        .map(|message| message.uid)
        .collect::<Vec<_>>();
    uids.sort_unstable();
    uids.dedup();
    if uids.is_empty() {
        return Ok(false);
    }

    let credential =
        sync::cancel_on_account_removal(state, account_id, accounts::credential(state, &account))
            .await?;
    sync::ensure_account_active(state, account_id)?;
    // Do not hold the account sync lock through a potentially large MIME
    // transfer. IDLE and manual sync can keep processing new UIDs while this
    // worker fetches bodies; the pending row and UIDVALIDITY are checked again
    // under the lock before any response is persisted.
    drop(sync_guard);
    let acc = account.clone();
    let credential_for_fetch = credential.clone();
    let mailbox_for_fetch = mailbox.clone();
    let task = tokio::task::spawn_blocking(move || {
        imap::fetch_bodies(
            &acc,
            &credential_for_fetch,
            &mailbox_for_fetch,
            &uids,
            expected_uid_validity,
        )
    });
    let fetched = sync::cancel_on_account_removal(state, account_id, async move {
        task.await
            .map_err(|error| ApiError::upstream(format!("IMAP 正文任务失败: {error}")))?
            .map_err(ApiError::upstream)
    })
    .await?;
    sync::ensure_account_active(state, account_id)?;
    if !state.vault.is_unlocked() {
        return Err(ApiError::bad(
            "正文下载期间本地保险库已锁定；稍后会自动重试",
        ));
    }
    if fetched.is_empty() {
        return Err(ApiError::upstream("服务器暂未返回待补齐邮件正文"));
    }

    let Ok(_persist_guard) = sync::acquire_sync_guard(state, account_id).await else {
        return Ok(false);
    };
    sync::ensure_account_active(state, account_id)?;
    if !state.vault.is_unlocked() {
        return Ok(false);
    }
    let current_account = match accounts::get(state, account_id) {
        Ok(current) if same_imap_connection(&account, &current) => current,
        _ => return Ok(false),
    };
    let current_validity = state
        .store
        .mailbox_cursor(account_id, &mailbox)
        .map(|cursor| cursor.uid_validity)
        .filter(|validity| *validity != 0);
    if current_validity != expected_uid_validity || current_account.usable_transport() != "imap" {
        return Ok(false);
    }

    let mut fetched = fetched;
    fetched.retain(|message| {
        let id = format!("{account_id}::{mailbox}::{}", message.uid);
        state
            .store
            .messages
            .get(&id)
            .is_some_and(|saved| saved.imap_body_pending && saved.mailbox == mailbox)
    });
    if fetched.is_empty() {
        return Ok(true);
    }

    let message_ids = fetched
        .iter()
        .map(|message| format!("{account_id}::{mailbox}::{}", message.uid))
        .collect::<Vec<_>>();
    let remote = fetched
        .into_iter()
        .map(|message| {
            sync::RemoteRow::body(message.uid, message.flags, message.parsed).complete_imap_body()
        })
        .collect();
    let report = sync::ingest_remote(Arc::clone(state), account_id, &mailbox, remote).await?;
    sync::emit_sync(state, &report);
    let _ = state.events.send(serde_json::json!({
        "type": "body",
        "accountId": account_id,
        "messageIds": message_ids,
    }));

    drop(permit);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_reconfiguration_invalidates_an_in_flight_body_result() {
        let account: crate::model::Account = serde_json::from_value(serde_json::json!({
            "id": "a",
            "email": "a@example.test",
            "providerId": "imap-provider",
            "transport": "imap",
            "auth": "password",
            "username": "a@example.test",
            "imap": { "host": "imap.example.test", "port": 993, "secure": true }
        }))
        .unwrap();
        let mut changed = account.clone();
        changed.imap.host = "new-imap.example.test".into();
        assert!(!same_imap_connection(&account, &changed));

        changed = account.clone();
        changed.last_sync_at = Some("2026-12-09T00:00:00Z".into());
        assert!(same_imap_connection(&account, &changed));
    }
}
