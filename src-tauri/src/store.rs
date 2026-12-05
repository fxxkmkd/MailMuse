//! Append-only JSONL store.
//!
//! Mail is append-heavy (flags flip, bodies arrive, summaries get cached) and a
//! local client should never need a native database to boot. Each file is a log
//! where the *last* line for an id wins; `__deleted` tombstones remove a row.
//! Compaction rewrites the log once it grows past 3x the live row count.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, RwLock};

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::model::{
    Account, BayesMeta, BayesToken, Contact, Draft, MailboxState, Message, ScheduledMail,
};
use crate::move_queue::MoveJob;

pub trait HasId {
    fn id(&self) -> &str;
}

impl HasId for Account {
    fn id(&self) -> &str {
        &self.id
    }
}
impl HasId for Message {
    fn id(&self) -> &str {
        &self.id
    }
}
impl HasId for Draft {
    fn id(&self) -> &str {
        &self.id
    }
}
impl HasId for ScheduledMail {
    fn id(&self) -> &str {
        &self.id
    }
}
impl HasId for MoveJob {
    fn id(&self) -> &str {
        &self.job_id
    }
}

impl HasId for MailboxState {
    fn id(&self) -> &str {
        &self.id
    }
}

impl HasId for Contact {
    fn id(&self) -> &str {
        &self.id
    }
}

impl HasId for BayesToken {
    fn id(&self) -> &str {
        &self.id
    }
}

impl HasId for BayesMeta {
    fn id(&self) -> &str {
        &self.id
    }
}

pub struct Jsonl<T> {
    path: PathBuf,
    rows: RwLock<HashMap<String, T>>,
    lines: AtomicUsize,
    /// Rows that parsed as JSON but could not be decoded as `T` (for example,
    /// a DPAPI secret from another Windows profile). Keep the file read-only
    /// for compaction so those original records are never discarded silently.
    load_errors: Vec<String>,
    /// Guards every byte written to `path` and the rename in `compact()`.
    ///
    /// Without this, a concurrent `put` opens the file for append exactly while
    /// `compact` renames it: on Windows the rename fails (file in use), and even
    /// where it succeeds the append lands on the renamed-away inode and is lost
    /// from the new file. Holding this mutex across append+flush and across the
    /// rename makes compaction atomic with respect to writers.
    file_lock: Mutex<()>,
}

impl<T> Jsonl<T>
where
    T: HasId + Serialize + DeserializeOwned + Clone,
{
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let (rows, lines, load_errors) = Self::load(&path);
        Self {
            path,
            rows: RwLock::new(rows),
            lines: AtomicUsize::new(lines),
            load_errors,
            file_lock: Mutex::new(()),
        }
    }

    fn load(path: &Path) -> (HashMap<String, T>, usize, Vec<String>) {
        let mut out: HashMap<String, T> = HashMap::new();
        let mut lines = 0usize;
        let mut load_errors = Vec::new();
        let Ok(file) = fs::File::open(path) else {
            return (out, 0, load_errors);
        };
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            lines += 1;
            let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                continue; // truncated tail after a crash
            };
            let Some(id) = value
                .get("id")
                .or_else(|| value.get("jobId"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
            else {
                continue;
            };
            if value
                .get("__deleted")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                out.remove(&id);
                continue;
            }
            match serde_json::from_value::<T>(value) {
                Ok(row) => {
                    out.insert(id, row);
                }
                Err(error) => {
                    let detail = format!(
                        "{}: record {id} could not be decoded: {error}",
                        path.display()
                    );
                    crate::trace::log(&format!("store | {detail}"));
                    load_errors.push(detail);
                }
            }
        }
        (out, lines, load_errors)
    }

    pub fn load_errors(&self) -> &[String] {
        &self.load_errors
    }

    pub fn all(&self) -> Vec<T> {
        let guard = self.rows.read().unwrap_or_else(|e| e.into_inner());
        guard.values().cloned().collect()
    }

    /// Walk the live rows without cloning them.
    ///
    /// [`all`](Self::all) clones the whole table; for `messages` that means
    /// copying every body and HTML part. Recipient suggestions only need the
    /// address headers and run while the user types, so paying that per
    /// keystroke is not acceptable.
    pub fn for_each(&self, mut f: impl FnMut(&T)) {
        let guard = self.rows.read().unwrap_or_else(|e| e.into_inner());
        for row in guard.values() {
            f(row);
        }
    }

    pub fn get(&self, id: &str) -> Option<T> {
        let guard = self.rows.read().unwrap_or_else(|e| e.into_inner());
        guard.get(id).cloned()
    }

    pub fn count(&self) -> usize {
        self.rows.read().unwrap_or_else(|e| e.into_inner()).len()
    }

    pub fn compact_now(&self) {
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.compact_locked();
    }

    pub fn put(&self, item: T) -> std::io::Result<()> {
        let line = serde_json::to_string(&item)?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        // file_lock is held across append + sync so compaction cannot rename
        // the file out from under us mid-write, and so two writers do not
        // interleave half-lines.
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        append_line(&self.path, &line)?;

        let key = item.id().to_string();
        {
            let mut guard = self.rows.write().unwrap_or_else(|e| e.into_inner());
            guard.insert(key, item);
        }
        let lines = self.lines.fetch_add(1, Ordering::Relaxed) + 1;
        let live = self.count();
        if lines > live * 3 + 500 {
            self.compact_locked();
        }
        Ok(())
    }

    pub fn put_many(&self, items: Vec<T>) -> std::io::Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let count = items.len();
        // Serialize once outside the lock, then append all lines under the
        // file_lock so the batch is contiguous on disk and not split by a
        // concurrent compaction rename.
        let serialized: Vec<String> = items
            .iter()
            .map(|item| serde_json::to_string(item))
            .collect::<Result<_, _>>()?;
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            for line in &serialized {
                writeln!(file, "{line}")?;
            }
            file.flush()?;
            // fsync so a crash right after the batch does not lose the whole
            // sync worth of mail. The cost is one syscall per sync, not per row.
            let _ = file.sync_all();
        }

        {
            let mut guard = self.rows.write().unwrap_or_else(|e| e.into_inner());
            for item in items {
                guard.insert(item.id().to_string(), item);
            }
        }
        // Was fetch_add(1) — that under-counted by `count - 1` per batch, so a
        // store receiving only put_many never compacted. Add the real number.
        self.lines.fetch_add(count, Ordering::Relaxed);

        let lines = self.lines.load(Ordering::Relaxed);
        let live = self.count();
        if lines > live * 3 + 500 {
            self.compact_locked();
        }
        Ok(())
    }

    pub fn delete(&self, id: &str) -> std::io::Result<bool> {
        {
            let mut guard = self.rows.write().unwrap_or_else(|e| e.into_inner());
            if guard.remove(id).is_none() {
                return Ok(false);
            }
        }
        let tombstone = serde_json::json!({ "id": id, "__deleted": true });
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        append_line(&self.path, &tombstone.to_string())?;
        Ok(true)
    }

    /// Delete many ids in one file open + fsync, instead of one per id. Used
    /// when an account is removed: a thousand-message mailbox otherwise paid a
    /// thousand open/flush/sync cycles, each blocking the writer mutex.
    pub fn delete_many(&self, ids: &[String]) -> std::io::Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut removed = 0usize;
        let tombstones: Vec<String> = {
            let mut guard = self.rows.write().unwrap_or_else(|e| e.into_inner());
            ids.iter()
                .filter_map(|id| {
                    if guard.remove(id).is_some() {
                        removed += 1;
                        Some(serde_json::json!({ "id": id, "__deleted": true }).to_string())
                    } else {
                        None
                    }
                })
                .collect()
        };
        if tombstones.is_empty() {
            return Ok(0);
        }
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&self.path)?;
            for line in &tombstones {
                writeln!(file, "{line}")?;
            }
            file.flush()?;
            let _ = file.sync_all();
        }
        let lines = self.lines.fetch_add(tombstones.len(), Ordering::Relaxed) + tombstones.len();
        let live = self.count();
        if lines > live * 3 + 500 {
            self.compact_locked();
        }
        Ok(removed)
    }

    /// Rewrite the file with one line per live row and reset the counters.
    /// The automatic trigger inside `put`/`put_many` calls `compact_locked`
    /// directly, which reuses the caller-held `file_lock` without re-locking.
    fn compact_locked(&self) {
        if !self.load_errors.is_empty() {
            return;
        }
        let rows: Vec<T> = self.all();
        let tmp = self.path.with_extension("compact");
        {
            let Ok(mut file) = File::create(&tmp) else {
                return;
            };
            for row in &rows {
                if let Ok(line) = serde_json::to_string(row) {
                    let _ = writeln!(file, "{line}");
                }
            }
            let _ = file.flush();
            let _ = file.sync_all();
        }
        // Safe now: file_lock blocks concurrent appends, so no writer holds the
        // target open and the rename cannot lose data on Windows.
        if fs::rename(&tmp, &self.path).is_ok() {
            self.lines.store(rows.len(), Ordering::Relaxed);
        }
    }
}

/// Append one JSONL line under the caller's `file_lock`, with an fsync so a
/// power loss does not roll back the last account/draft change.
fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    writeln!(file, "{line}")?;
    file.flush()?;
    let _ = file.sync_all();
    Ok(())
}

pub struct Store {
    pub accounts: Jsonl<Account>,
    /// Records that could not be decoded are retained on disk and surfaced at
    /// startup instead of appearing to have been deleted.
    pub account_load_errors: Vec<String>,
    pub messages: Jsonl<Message>,
    pub drafts: Jsonl<Draft>,
    /// Queued "send later" messages. Only pending/failed rows live here; a
    /// delivered message is deleted (tombstoned) so the file stays tiny.
    pub scheduled: Jsonl<ScheduledMail>,
    /// Durable cloud folder operations; failed writes remain queued for retry.
    pub move_jobs: Jsonl<MoveJob>,
    /// Per-mailbox `UIDVALIDITY` + highest stored UID, one row per mailbox.
    /// Tiny (a handful of rows per account) and only written after a sync, so
    /// it never shows up in the hot path.
    pub mailbox_state: Jsonl<MailboxState>,
    /// Local address book, one row per normalised address.
    pub contacts: Jsonl<Contact>,
    /// Naive-Bayes token tallies, one row per token. `id` is the token.
    pub bayes_tokens: Jsonl<BayesToken>,
    /// `total_spam` / `total_ham`, the sample counts the model gates on.
    pub bayes_meta: Jsonl<BayesMeta>,
}

#[cfg(all(test, windows))]
mod secret_migration_tests {
    use super::*;

    #[test]
    fn opening_legacy_accounts_rewrites_plaintext_secrets() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-account-migration-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.jsonl");
        fs::write(
            &path,
            r#"{"id":"account-1","providerId":"custom","email":"user@example.com","password":"legacy-secret"}"#,
        )
        .unwrap();

        let store = Store::open(&dir);
        assert_eq!(
            store.accounts.get("account-1").unwrap().password,
            "legacy-secret"
        );
        let persisted = fs::read_to_string(&path).unwrap();
        assert!(persisted.contains("dpapi:v1:"));
        assert!(!persisted.contains("legacy-secret"));

        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod unreadable_secret_tests {
    use super::*;

    #[test]
    fn undecodable_account_secrets_are_reported_and_preserved_on_compaction() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-account-decrypt-error-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("accounts.jsonl");
        let original = r#"{"id":"account-1","providerId":"custom","email":"user@example.com","password":"dpapi:v1:not-valid"}"#;
        fs::write(&path, original).unwrap();

        let store = Jsonl::<Account>::open(&path);
        assert!(store.get("account-1").is_none());
        assert_eq!(store.load_errors().len(), 1);
        store.compact_now();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        drop(store);
        fs::remove_dir_all(dir).unwrap();
    }
}

impl Store {
    pub fn open(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let _ = fs::create_dir_all(&dir);
        let accounts_path = dir.join("accounts.jsonl");
        let accounts = Jsonl::open(&accounts_path);
        let account_load_errors = accounts.load_errors().to_vec();
        let migrate_secrets = fs::read_to_string(&accounts_path)
            .ok()
            .is_some_and(|contents| {
                contents.lines().any(|line| {
                    serde_json::from_str::<Value>(line)
                        .is_ok_and(|value| crate::secret::has_plaintext_secrets(&value))
                })
            });
        if migrate_secrets && account_load_errors.is_empty() {
            accounts.compact_now();
        }
        Self {
            accounts,
            account_load_errors,
            messages: Jsonl::open(dir.join("messages.jsonl")),
            drafts: Jsonl::open(dir.join("drafts.jsonl")),
            scheduled: Jsonl::open(dir.join("scheduled.jsonl")),
            move_jobs: Jsonl::open(dir.join("move_jobs.jsonl")),
            mailbox_state: Jsonl::open(dir.join("mailbox_state.jsonl")),
            contacts: Jsonl::open(dir.join("contacts.jsonl")),
            bayes_tokens: Jsonl::open(dir.join("bayes_tokens.jsonl")),
            bayes_meta: Jsonl::open(dir.join("bayes_meta.jsonl")),
        }
    }

    /// One contact by address, ignoring case and surrounding spaces.
    pub fn contact_by_email(&self, email: &str) -> Option<Contact> {
        let key = crate::contacts::normalize_email(email);
        if key.is_empty() {
            return None;
        }
        self.contacts.all().into_iter().find(|c| c.email == key)
    }

    /// The whole address book, cheap enough to load per batch this way.
    pub fn contact_index(&self) -> std::collections::HashMap<String, Contact> {
        self.contacts
            .all()
            .into_iter()
            .map(|c| (c.email.clone(), c))
            .collect()
    }

    /// Next `AUTOINCREMENT`-style id: never reused, never recomputed from the
    /// live row count (a deleted row must not free its number).
    pub fn next_contact_id(&self) -> String {
        let highest = self
            .contacts
            .all()
            .iter()
            .filter_map(|c| c.id.parse::<i64>().ok())
            .max()
            .unwrap_or(0);
        (highest + 1).to_string()
    }

    /// The stored cursor for one mailbox, if it has ever been synced.
    pub fn mailbox_cursor(&self, account_id: &str, mailbox: &str) -> Option<MailboxState> {
        self.mailbox_state
            .get(&MailboxState::key(account_id, mailbox))
    }

    /// Record the cursor after a successful sync of `mailbox`.
    pub fn put_mailbox_cursor(
        &self,
        account_id: &str,
        mailbox: &str,
        uid_validity: u32,
        last_uid: u32,
    ) {
        let row = MailboxState {
            id: MailboxState::key(account_id, mailbox),
            account_id: account_id.to_string(),
            mailbox: mailbox.to_string(),
            uid_validity,
            last_uid,
            updated: crate::util::now_iso(),
        };
        let _ = self.mailbox_state.put(row);
    }

    pub fn messages_for_account(&self, account_id: &str) -> Vec<Message> {
        let mut rows: Vec<Message> = self
            .messages
            .all()
            .into_iter()
            .filter(|m| m.account_id == account_id)
            .collect();
        rows.sort_by(|a, b| a.date.cmp(&b.date).then(a.uid.cmp(&b.uid)));
        rows
    }
}

/* ------------------------------------------------------------- deduplication */

/// How complete a row is, for picking the survivor of a duplicate pair.
///
/// Inbox first: that is the copy the user opens. A body and real attachments
/// break the remaining ties, and a row filed into junk / trash / drafts / sent
/// loses even when it is the one carrying the body — the reader is looking for
/// the message in the inbox, not in 已删除.
fn keep_score(role: &str, has_body: bool, has_attachments: bool) -> i32 {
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

/// Fold rows that share a `Message-ID` inside one account, keeping the most
/// complete copy and tombstones the rest.
///
/// Gmail exposes the same mail through INBOX, one folder per label and
/// `[Gmail]/All Mail`; a client that trusts folder + UID as identity stores it
/// several times. Mirrored folders are no longer fetched (see
/// `imap::fetch_window`), but rows written before that existed — or by a build
/// that fetched labels — are still in the log, so startup folds them.
///
/// Returns how many rows were removed. Idempotent: a second run finds nothing
/// to fold. Thread counts are derived from the rows at query time, so nothing
/// else needs refreshing.
pub fn dedupe_messages(store: &Store, data_dir: &Path) -> usize {
    let mut groups: HashMap<(String, String), Vec<(String, i32)>> = HashMap::new();
    store.messages.for_each(|m| {
        let mid = crate::extract::normalize_message_id(&m.message_id);
        if mid.is_empty() {
            return;
        }
        let score = keep_score(
            &m.folder_role,
            !m.text.trim().is_empty(),
            !m.attachments.is_empty(),
        );
        groups
            .entry((m.account_id.clone(), mid))
            .or_default()
            .push((m.id.clone(), score));
    });

    let mut doomed: Vec<String> = Vec::new();
    for (_, rows) in groups {
        if rows.len() < 2 {
            continue;
        }
        // Deterministic winner: best score, then the smallest id, so a second
        // start folds exactly the same rows as the first.
        let mut best = &rows[0];
        for row in rows.iter().skip(1) {
            if row.1 > best.1 || (row.1 == best.1 && row.0 < best.0) {
                best = row;
            }
        }
        for row in &rows {
            if row.0 != best.0 {
                doomed.push(row.0.clone());
            }
        }
    }
    if doomed.is_empty() {
        return 0;
    }
    let _ = store.messages.delete_many(&doomed);
    for id in &doomed {
        crate::blob::remove(data_dir, id);
    }
    doomed.len()
}
