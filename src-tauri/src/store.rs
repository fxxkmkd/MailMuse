//! Append-only JSONL store.
//!
//! Mail is append-heavy (flags flip, bodies arrive, summaries get cached) and a
//! local client should never need a native database to boot. Each file is a log
//! where the *last* line for an id wins; `__deleted` tombstones remove a row.
//! Compaction rewrites the log once it grows past 3x the live row count.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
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

const PROTECTED_RECORD: &str = "__protected";

/// Seal each record with the vault key. Legacy DPAPI remains available only
/// before vault setup and in standalone tests.
fn encode_row<T: HasId + Serialize>(item: &T) -> Result<String, String> {
    if crate::vault::has_key() {
        use base64::Engine;
        let plain = serde_json::to_vec(item).map_err(|error| error.to_string())?;
        let aad = format!("MailMuse record v1:{}", item.id());
        let encrypted = crate::vault::encrypt(&plain, aad.as_bytes())?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(encrypted);
        return serde_json::to_string(
            &serde_json::json!({ "id": item.id(), PROTECTED_RECORD: encoded }),
        )
        .map_err(|error| error.to_string());
    }
    if !crate::vault::writes_allowed() {
        return Err("本地保险库尚未解锁；无法保存邮箱数据".into());
    }
    #[cfg(windows)]
    {
        use base64::Engine;
        let plain = serde_json::to_vec(item).map_err(|error| error.to_string())?;
        let encrypted = crate::secret::protect_bytes(&plain)?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(encrypted);
        serde_json::to_string(&serde_json::json!({ "id": item.id(), "__protected": encoded }))
            .map_err(|error| error.to_string())
    }
    #[cfg(not(windows))]
    {
        serde_json::to_string(item).map_err(|error| error.to_string())
    }
}

fn decode_row(value: Value, id: &str) -> Result<Value, String> {
    let Some(encoded) = value.get(PROTECTED_RECORD).and_then(Value::as_str) else {
        return Ok(value);
    };
    use base64::Engine;
    let encrypted = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|_| "protected record is malformed".to_string())?;
    if encrypted.starts_with(b"MMV1") {
        let aad = format!("MailMuse record v1:{id}");
        let plain = crate::vault::decrypt(&encrypted, aad.as_bytes())?;
        return serde_json::from_slice(&plain)
            .map_err(|error| format!("protected record is invalid: {error}"));
    }
    #[cfg(windows)]
    {
        let plain = crate::secret::unprotect_bytes(&encrypted)?;
        serde_json::from_slice(&plain)
            .map_err(|error| format!("protected record is invalid: {error}"))
    }
    #[cfg(not(windows))]
    {
        let _ = (encrypted, encoded, id);
        Err("DPAPI-protected records can only be read on Windows".into())
    }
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
    load_errors: RwLock<Vec<String>>,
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
    #[cfg(test)]
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let store = Self::empty(path);
        store.reload();
        store
    }

    fn empty(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            rows: RwLock::new(HashMap::new()),
            lines: AtomicUsize::new(0),
            load_errors: RwLock::new(Vec::new()),
            file_lock: Mutex::new(()),
        }
    }

    pub fn reload(&self) {
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        let (rows, lines, load_errors, needs_migration) = Self::load(&self.path);
        *self.rows.write().unwrap_or_else(|e| e.into_inner()) = rows;
        self.lines.store(lines, Ordering::Relaxed);
        *self.load_errors.write().unwrap_or_else(|e| e.into_inner()) = load_errors;
        if needs_migration && self.load_errors().is_empty() {
            self.compact_locked();
        }
    }

    pub fn clear_cache(&self) {
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.rows.write().unwrap_or_else(|e| e.into_inner()).clear();
        self.lines.store(0, Ordering::Relaxed);
    }

    pub fn migrate_to_vault(&self) -> Result<(), String> {
        if !self.load_errors().is_empty() {
            return Err("此数据文件包含无法读取的记录".into());
        }
        if self
            .needs_vault_migration()
            .map_err(|error| error.to_string())?
        {
            self.compact_now();
        }
        if self
            .needs_vault_migration()
            .map_err(|error| error.to_string())?
        {
            return Err(format!(
                "未能将 {} 完整写入加密格式",
                self.path.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        Ok(())
    }

    fn needs_vault_migration(&self) -> std::io::Result<bool> {
        use base64::Engine;
        let raw = match fs::read_to_string(&self.path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        for (index, line) in raw.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let value: Value = serde_json::from_str(line).map_err(|error| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{} 第 {} 行无效: {error}", self.path.display(), index + 1),
                )
            })?;
            if value
                .get("__deleted")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                continue;
            }
            let Some(encoded) = value.get(PROTECTED_RECORD).and_then(Value::as_str) else {
                return Ok(true);
            };
            let encrypted = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(|error| {
                    std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
                })?;
            if !encrypted.starts_with(b"MMV1") {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn load(path: &Path) -> (HashMap<String, T>, usize, Vec<String>, bool) {
        let mut out: HashMap<String, T> = HashMap::new();
        let mut lines = 0usize;
        let mut load_errors = Vec::new();
        let mut needs_migration = false;
        let file = match fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return (out, 0, load_errors, needs_migration);
            }
            Err(error) => {
                load_errors.push(format!(
                    "{}: cannot open data file: {error}",
                    path.display()
                ));
                return (out, 0, load_errors, needs_migration);
            }
        };
        for line in BufReader::new(file).lines() {
            let line = match line {
                Ok(line) => line,
                Err(error) => {
                    load_errors.push(format!(
                        "{}: cannot read data file: {error}",
                        path.display()
                    ));
                    break;
                }
            };
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            lines += 1;
            let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
                load_errors.push(format!("{}: invalid JSON at line {lines}", path.display()));
                continue;
            };
            #[cfg(windows)]
            if !value.get(PROTECTED_RECORD).is_some()
                && !value
                    .get("__deleted")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
            {
                needs_migration = true;
            }
            let Some(id) = value
                .get("id")
                .or_else(|| value.get("jobId"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
            else {
                load_errors.push(format!(
                    "{}: missing record id at line {lines}",
                    path.display()
                ));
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
            let decoded = decode_row(value, &id);
            match decoded
                .and_then(|value| serde_json::from_value::<T>(value).map_err(|e| e.to_string()))
            {
                Ok(row) if row.id() == id => {
                    out.insert(id, row);
                }
                Ok(_) => {
                    let detail = format!(
                        "{}: record {id} has a mismatched protected id",
                        path.display()
                    );
                    crate::trace::log(&format!("store | {detail}"));
                    load_errors.push(detail);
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
        (out, lines, load_errors, needs_migration)
    }

    pub fn load_errors(&self) -> Vec<String> {
        self.load_errors
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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
        let line = encode_row(&item).map_err(std::io::Error::other)?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        // file_lock is held across append + sync so compaction cannot rename
        // the file out from under us mid-write, and so two writers do not
        // interleave half-lines.
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        ensure_writes_allowed()?;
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
            .map(encode_row)
            .collect::<Result<_, _>>()
            .map_err(std::io::Error::other)?;
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        ensure_writes_allowed()?;
        {
            let mut file = open_private(&self.path, true)?;
            for line in &serialized {
                writeln!(file, "{line}")?;
            }
            file.flush()?;
            // fsync so a crash right after the batch does not lose the whole
            // sync worth of mail. The cost is one syscall per sync, not per row.
            file.sync_all()?;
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
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        ensure_writes_allowed()?;
        if self.get(id).is_none() {
            return Ok(false);
        }
        let tombstone = serde_json::json!({ "id": id, "__deleted": true });
        append_line(&self.path, &tombstone.to_string())?;
        self.rows
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        self.lines.fetch_add(1, Ordering::Relaxed);
        Ok(true)
    }

    /// Delete many ids in one file open + fsync, instead of one per id. Used
    /// when an account is removed: a thousand-message mailbox otherwise paid a
    /// thousand open/flush/sync cycles, each blocking the writer mutex.
    pub fn delete_many(&self, ids: &[String]) -> std::io::Result<usize> {
        if ids.is_empty() {
            return Ok(0);
        }
        let _file_guard = self.file_lock.lock().unwrap_or_else(|e| e.into_inner());
        ensure_writes_allowed()?;
        let existing: std::collections::HashSet<&String> = {
            let guard = self.rows.read().unwrap_or_else(|e| e.into_inner());
            ids.iter().filter(|id| guard.contains_key(*id)).collect()
        };
        if existing.is_empty() {
            return Ok(0);
        }
        {
            let mut file = open_private(&self.path, true)?;
            for id in &existing {
                writeln!(
                    file,
                    "{}",
                    serde_json::json!({ "id": id, "__deleted": true })
                )?;
            }
            file.flush()?;
            file.sync_all()?;
        }
        {
            let mut guard = self.rows.write().unwrap_or_else(|e| e.into_inner());
            for id in &existing {
                guard.remove(*id);
            }
        }
        let removed = existing.len();
        let lines = self.lines.fetch_add(removed, Ordering::Relaxed) + removed;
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
        if !crate::vault::writes_allowed() || !self.load_errors().is_empty() {
            return;
        }
        let rows: Vec<T> = self.all();
        let Some(parent) = self.path.parent() else {
            return;
        };
        let tmp = parent.join(format!(".store-{}.compact", crate::util::new_id("s")));
        {
            let Ok(mut file) = create_private_new(&tmp) else {
                return;
            };
            for row in &rows {
                let Ok(line) = encode_row(row) else {
                    let _ = fs::remove_file(&tmp);
                    return;
                };
                if writeln!(file, "{line}").is_err() {
                    let _ = fs::remove_file(&tmp);
                    return;
                }
            }
            if file.flush().and_then(|_| file.sync_all()).is_err() {
                drop(file);
                let _ = fs::remove_file(&tmp);
                return;
            }
        }
        // Safe now: file_lock blocks concurrent appends, so no writer holds the
        // target open and the rename cannot lose data on Windows.
        if fs::rename(&tmp, &self.path).is_ok() {
            self.lines.store(rows.len(), Ordering::Relaxed);
        } else {
            let _ = fs::remove_file(&tmp);
        }
    }
}

/// Append one JSONL line under the caller's `file_lock`, with an fsync so a
/// power loss does not roll back the last account/draft change.
fn append_line(path: &Path, line: &str) -> std::io::Result<()> {
    let mut file = open_private(path, true)?;
    writeln!(file, "{line}")?;
    file.flush()?;
    file.sync_all()?;
    Ok(())
}

fn ensure_writes_allowed() -> std::io::Result<()> {
    if crate::vault::writes_allowed() {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "本地保险库已锁定；无法写入邮箱数据",
        ))
    }
}

fn open_private(path: &Path, append: bool) -> std::io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    options.create(true).write(true);
    if append {
        options.append(true);
    } else {
        options.truncate(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

fn create_private_new(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    Ok(file)
}

pub struct Store {
    pub accounts: Jsonl<Account>,
    /// Records that could not be decoded are retained on disk and surfaced at
    /// startup instead of appearing to have been deleted.
    account_load_errors: RwLock<Vec<String>>,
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

impl Store {
    pub fn open(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        let _ = fs::create_dir_all(&dir);
        let store = Self::empty(dir.clone());
        store.reload();
        let accounts_path = dir.join("accounts.jsonl");
        let account_load_errors = store.accounts.load_errors();
        let migrate_secrets = fs::read_to_string(&accounts_path)
            .ok()
            .is_some_and(|contents| {
                contents.lines().any(|line| {
                    serde_json::from_str::<Value>(line)
                        .is_ok_and(|value| crate::secret::has_plaintext_secrets(&value))
                })
            });
        if migrate_secrets && account_load_errors.is_empty() {
            store.accounts.compact_now();
        }
        store
    }

    pub fn empty(dir: impl Into<PathBuf>) -> Self {
        let dir = dir.into();
        Self {
            accounts: Jsonl::empty(dir.join("accounts.jsonl")),
            account_load_errors: RwLock::new(Vec::new()),
            messages: Jsonl::empty(dir.join("messages.jsonl")),
            drafts: Jsonl::empty(dir.join("drafts.jsonl")),
            scheduled: Jsonl::empty(dir.join("scheduled.jsonl")),
            move_jobs: Jsonl::empty(dir.join("move_jobs.jsonl")),
            mailbox_state: Jsonl::empty(dir.join("mailbox_state.jsonl")),
            contacts: Jsonl::empty(dir.join("contacts.jsonl")),
            bayes_tokens: Jsonl::empty(dir.join("bayes_tokens.jsonl")),
            bayes_meta: Jsonl::empty(dir.join("bayes_meta.jsonl")),
        }
    }

    pub fn reload(&self) {
        self.accounts.reload();
        self.messages.reload();
        self.drafts.reload();
        self.scheduled.reload();
        self.move_jobs.reload();
        self.mailbox_state.reload();
        self.contacts.reload();
        self.bayes_tokens.reload();
        self.bayes_meta.reload();
        *self
            .account_load_errors
            .write()
            .unwrap_or_else(|e| e.into_inner()) = self.accounts.load_errors();
    }

    pub fn clear_caches(&self) {
        self.accounts.clear_cache();
        self.messages.clear_cache();
        self.drafts.clear_cache();
        self.scheduled.clear_cache();
        self.move_jobs.clear_cache();
        self.mailbox_state.clear_cache();
        self.contacts.clear_cache();
        self.bayes_tokens.clear_cache();
        self.bayes_meta.clear_cache();
        self.account_load_errors
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    pub fn account_load_errors(&self) -> Vec<String> {
        self.account_load_errors
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn data_load_error_count(&self) -> usize {
        self.accounts.load_errors().len()
            + self.messages.load_errors().len()
            + self.drafts.load_errors().len()
            + self.scheduled.load_errors().len()
            + self.move_jobs.load_errors().len()
            + self.mailbox_state.load_errors().len()
            + self.contacts.load_errors().len()
            + self.bayes_tokens.load_errors().len()
            + self.bayes_meta.load_errors().len()
    }

    pub fn migrate_to_vault(&self) -> Result<(), String> {
        self.validate_vault_migration()?;
        self.accounts.migrate_to_vault()?;
        self.messages.migrate_to_vault()?;
        self.drafts.migrate_to_vault()?;
        self.scheduled.migrate_to_vault()?;
        self.move_jobs.migrate_to_vault()?;
        self.mailbox_state.migrate_to_vault()?;
        self.contacts.migrate_to_vault()?;
        self.bayes_tokens.migrate_to_vault()?;
        self.bayes_meta.migrate_to_vault()?;
        Ok(())
    }

    pub fn validate_vault_migration(&self) -> Result<(), String> {
        let tables = [
            ("accounts", self.accounts.load_errors()),
            ("messages", self.messages.load_errors()),
            ("drafts", self.drafts.load_errors()),
            ("scheduled", self.scheduled.load_errors()),
            ("move jobs", self.move_jobs.load_errors()),
            ("mailbox state", self.mailbox_state.load_errors()),
            ("contacts", self.contacts.load_errors()),
            ("Bayes tokens", self.bayes_tokens.load_errors()),
            ("Bayes metadata", self.bayes_meta.load_errors()),
        ];
        for (name, errors) in tables {
            if !errors.is_empty() {
                return Err(format!(
                    "{name} 中存在无法读取的数据，已停止加密迁移以保护原文件"
                ));
            }
        }
        Ok(())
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
    ) -> std::io::Result<()> {
        let row = MailboxState {
            id: MailboxState::key(account_id, mailbox),
            account_id: account_id.to_string(),
            mailbox: mailbox.to_string(),
            uid_validity,
            last_uid,
            updated: crate::util::now_iso(),
        };
        self.mailbox_state.put(row)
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
    let mut rows = Vec::new();
    store.messages.for_each(|m| {
        let mid = crate::extract::normalize_message_id(&m.message_id);
        if mid.is_empty() && m.remote_id.is_empty() {
            return;
        }
        let score = keep_score(
            &m.folder_role,
            !m.text.trim().is_empty(),
            !m.attachments.is_empty(),
        );
        rows.push((
            m.id.clone(),
            m.account_id.clone(),
            mid,
            m.remote_id.clone(),
            score,
        ));
    });

    // A remote Exchange ItemId is a second identity key. This folds the local
    // Sent stub with the copy fetched from Exchange even when a restricted EWS
    // server rejected MimeContent and generated a different Message-ID.
    let mut parent = (0..rows.len()).collect::<Vec<_>>();
    let mut representative: HashMap<(String, String), usize> = HashMap::new();
    for (index, (_, account, mid, remote_id, _)) in rows.iter().enumerate() {
        // MAPI rows use a synthetic Message-ID derived from conversation
        // metadata. Distinct messages in one conversation can therefore share
        // it; their account-scoped EntryIds are their authoritative identity.
        let mapi_entry = remote_id.starts_with("mapi:entry:");
        let keys = [
            (!mapi_entry && !mid.is_empty()).then(|| (account.clone(), format!("mid:{mid}"))),
            (!remote_id.is_empty()).then(|| (account.clone(), format!("remote:{remote_id}"))),
        ];
        for key in keys.into_iter().flatten() {
            if let Some(previous) = representative.insert(key, index) {
                let left = find_root(&mut parent, previous);
                let right = find_root(&mut parent, index);
                if left != right {
                    parent[right] = left;
                }
            }
        }
    }

    let mut groups: HashMap<usize, Vec<(String, i32)>> = HashMap::new();
    for (index, (id, _, _, _, score)) in rows.into_iter().enumerate() {
        let root = find_root(&mut parent, index);
        groups.entry(root).or_default().push((id, score));
    }
    let mut doomed: Vec<String> = Vec::new();
    for rows in groups.into_values() {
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
    let removed: Vec<Message> = doomed
        .iter()
        .filter_map(|id| store.messages.get(id))
        .collect();
    let _ = store.messages.delete_many(&doomed);
    let live_messages = store.messages.all();
    crate::blob::remove_messages(data_dir, &removed, &live_messages);
    doomed.len()
}

fn find_root(parent: &mut [usize], mut index: usize) -> usize {
    let mut root = index;
    while parent[root] != root {
        root = parent[root];
    }
    while parent[index] != index {
        let next = parent[index];
        parent[index] = root;
        index = next;
    }
    root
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
        assert!(persisted.contains("__protected"));
        assert!(!persisted.contains("legacy-secret"));

        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn local_draft_records_are_encrypted_and_can_be_reopened() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-draft-protection-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("drafts.jsonl");
        let drafts = Jsonl::<Draft>::open(&path);
        drafts
            .put(Draft {
                id: "draft-1".into(),
                body: "confidential draft body".into(),
                ..Default::default()
            })
            .unwrap();
        let persisted = fs::read_to_string(&path).unwrap();
        assert!(persisted.contains("__protected"));
        assert!(!persisted.contains("confidential draft body"));
        let reopened = Jsonl::<Draft>::open(&path);
        assert_eq!(
            reopened.get("draft-1").unwrap().body,
            "confidential draft body"
        );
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

#[cfg(test)]
mod mapi_identity_tests {
    use super::*;

    #[test]
    fn startup_dedup_keeps_distinct_mapi_entries_with_the_same_synthetic_message_id() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-mapi-dedupe-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir);
        let account: Account = serde_json::from_value(serde_json::json!({
            "id": "mapi-account",
            "providerId": "custom",
            "email": "mapi@example.com",
            "transport": "mapi"
        }))
        .unwrap();
        store.accounts.put(account).unwrap();
        for (uid, entry) in [(1, "entry-1"), (2, "entry-2")] {
            let message: Message = serde_json::from_value(serde_json::json!({
                "id": format!("mapi-account::Inbox::{uid}"),
                "accountId": "mapi-account",
                "mailbox": "Inbox",
                "uid": uid,
                "from": {},
                "subject": "Same conversation",
                "date": "2026-12-08T00:00:00Z",
                "messageId": "<mapi-account::MAPI::same>" ,
                "remoteId": format!("mapi:entry:mapi-account:{entry}")
            }))
            .unwrap();
            store.messages.put(message).unwrap();
        }

        assert_eq!(dedupe_messages(&store, &dir), 0);
        assert_eq!(store.messages_for_account("mapi-account").len(), 2);

        drop(store);
        fs::remove_dir_all(dir).unwrap();
    }
}
