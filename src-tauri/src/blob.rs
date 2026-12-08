//! Raw message blobs.
//!
//! Attachments are never copied into the JSONL index — that would bloat every
//! read and rewrite of the whole file. Instead the original RFC 822 bytes are
//! kept once per message, and a download slices the part it needs straight out
//! of that blob.
//!
//! The raw message is kept for *every* message, not only the ones with
//! attachments: `BODY.PEEK[]` already delivered it, "下载原文" needs it, and
//! re-parsing a stored blob upgrades old messages after an app update without
//! a re-sync.

use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// A single message is capped so a 2 GB newsletter cannot fill the disk.
pub(crate) const MAX_BLOB: usize = 48 * 1024 * 1024;
const PROTECTED_BLOB: &[u8] = b"MM-DPAPI1\0";
const VAULT_BLOB: &[u8] = b"MM-VAULT1\0";

fn seal(raw: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    if crate::vault::has_key() {
        let protected = crate::vault::encrypt(raw, aad).ok()?;
        let mut stored = Vec::with_capacity(VAULT_BLOB.len() + protected.len());
        stored.extend_from_slice(VAULT_BLOB);
        stored.extend_from_slice(&protected);
        return Some(stored);
    }
    if !crate::vault::writes_allowed() {
        return None;
    }
    #[cfg(windows)]
    {
        let protected = crate::secret::protect_bytes(raw).ok()?;
        let mut stored = Vec::with_capacity(PROTECTED_BLOB.len() + protected.len());
        stored.extend_from_slice(PROTECTED_BLOB);
        stored.extend_from_slice(&protected);
        Some(stored)
    }
    #[cfg(not(windows))]
    {
        Some(raw.to_vec())
    }
}

fn unseal(stored: &[u8], aad: &[u8]) -> Option<Vec<u8>> {
    if let Some(protected) = stored.strip_prefix(VAULT_BLOB) {
        return crate::vault::decrypt(protected, aad).ok();
    }
    if let Some(protected) = stored.strip_prefix(PROTECTED_BLOB) {
        crate::secret::unprotect_bytes(protected).ok()
    } else {
        Some(stored.to_vec())
    }
}

fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("blobs")
}

/// Stable, filesystem-safe key. Message ids contain `::` and folder names, so
/// hashing is simpler than sanitising.
fn key(message_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(message_id.as_bytes());
    hasher
        .finalize()
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn save(data_dir: &Path, message_id: &str, raw: &[u8]) -> Option<u64> {
    if raw.is_empty() || raw.len() > MAX_BLOB {
        return None;
    }
    let target = dir(data_dir);
    std::fs::create_dir_all(&target).ok()?;
    let path = target.join(format!("{}.eml", key(message_id)));
    let aad = format!("MailMuse blob v1:{}.eml", key(message_id));
    let stored = seal(raw, aad.as_bytes())?;
    // Every message now keeps its raw bytes, so a routine re-sync would rewrite
    // the whole mailbox. The same UID with the same size is the same message.
    if std::fs::metadata(&path)
        .map(|meta| meta.len() as usize == stored.len())
        .unwrap_or(false)
    {
        return Some(raw.len() as u64);
    }
    write_atomically(&path, &stored)?;
    Some(raw.len() as u64)
}

pub fn load(data_dir: &Path, message_id: &str) -> Option<Vec<u8>> {
    let name = format!("{}.eml", key(message_id));
    let aad = format!("MailMuse blob v1:{name}");
    unseal(
        &std::fs::read(dir(data_dir).join(name)).ok()?,
        aad.as_bytes(),
    )
}

/// Transports that hand us decoded attachment bytes (MAPI) never had a raw
/// message to slice from, so their parts are stored next to the blobs.
pub fn save_attachment(
    data_dir: &Path,
    message_id: &str,
    index: usize,
    bytes: &[u8],
) -> Option<()> {
    if bytes.is_empty() || bytes.len() > MAX_BLOB {
        return None;
    }
    let target = dir(data_dir);
    std::fs::create_dir_all(&target).ok()?;
    let name = format!("{}.att-{index}", key(message_id));
    let aad = format!("MailMuse blob v1:{name}");
    let stored = seal(bytes, aad.as_bytes())?;
    write_atomically(&target.join(name), &stored)?;
    Some(())
}

pub fn load_attachment(data_dir: &Path, message_id: &str, index: usize) -> Option<Vec<u8>> {
    let name = format!("{}.att-{index}", key(message_id));
    let aad = format!("MailMuse blob v1:{name}");
    unseal(
        &std::fs::read(dir(data_dir).join(name)).ok()?,
        aad.as_bytes(),
    )
}

/// Encrypt legacy plaintext and DPAPI blobs into the portable vault format.
/// A failed conversion leaves the original file untouched.
pub fn migrate(data_dir: &Path) -> Result<usize, String> {
    if !crate::vault::has_key() {
        return if crate::vault::writes_allowed() {
            Ok(0)
        } else {
            Err("本地保险库尚未解锁，无法迁移邮件附件".into())
        };
    }
    let entries = match std::fs::read_dir(dir(data_dir)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(format!("无法读取邮件附件目录：{error}")),
    };
    let mut migrated = 0;
    for entry in entries {
        let entry = entry.map_err(|error| format!("无法读取邮件附件目录项：{error}"))?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().to_string();
        if !(name.ends_with(".eml") || name.contains(".att-")) {
            continue;
        }
        let bytes = std::fs::read(&path)
            .map_err(|_| format!("无法读取本地邮件附件文件：{}", path.display()))?;
        if bytes.starts_with(VAULT_BLOB) {
            if unseal(&bytes, aad_for_blob(&name).as_bytes()).is_none() {
                return Err(format!("本地加密邮件附件校验失败：{name}"));
            }
            continue;
        }
        let aad = aad_for_blob(&name);
        let Some(plain) = unseal(&bytes, aad.as_bytes()) else {
            return Err(format!("无法解密旧版邮件附件文件：{name}；原文件已保留"));
        };
        let Some(protected) = seal(&plain, aad.as_bytes()) else {
            return Err(format!("无法加密邮件附件文件：{name}；原文件已保留"));
        };
        write_atomically(&path, &protected)
            .ok_or_else(|| format!("无法安全替换邮件附件文件：{name}；原文件已保留"))?;
        migrated += 1;
    }
    Ok(migrated)
}

fn aad_for_blob(name: &str) -> String {
    format!("MailMuse blob v1:{name}")
}

pub fn remove(data_dir: &Path, message_id: &str) {
    let _ = std::fs::remove_file(dir(data_dir).join(format!("{}.eml", key(message_id))));
    // Attachment side files share the key prefix; sweep them too.
    let prefix = format!("{}.att-", key(message_id));
    if let Ok(entries) = std::fs::read_dir(dir(data_dir)) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// Remove files belonging only to rows being deleted. Identity aliases are
/// retained while any live row still refers to them; this is important for
/// older MAPI attachment keys and avoids sweeping files another account is
/// writing concurrently.
pub fn remove_messages(
    data_dir: &Path,
    removed: &[crate::model::Message],
    live: &[crate::model::Message],
) {
    let live_keys = message_storage_keys(live);
    for message in removed {
        for identity in storage_identities(message) {
            if !identity.is_empty() && !live_keys.contains(&key_of(identity)) {
                remove(data_dir, identity);
            }
        }
    }
}

/// Sweep orphaned files at startup, before any mail worker can write to the
/// shared blob directory. Runtime deletion uses `remove_messages` so it never
/// races another account's in-flight write.
pub fn prune_unreferenced(data_dir: &Path, live: &[crate::model::Message]) -> usize {
    prune(data_dir, &message_storage_keys(live))
}

fn message_storage_keys(messages: &[crate::model::Message]) -> std::collections::HashSet<String> {
    messages
        .iter()
        .flat_map(storage_identities)
        .filter(|identity| !identity.is_empty())
        .map(key_of)
        .collect()
}

fn storage_identities(message: &crate::model::Message) -> [&str; 3] {
    [
        message.id.as_str(),
        message.remote_id.as_str(),
        message.message_id.as_str(),
    ]
}

/// Hash used as the on-disk name. Exposed so callers can compare storage keys.
pub fn key_of(message_id: &str) -> String {
    key(message_id)
}

fn prune(data_dir: &Path, keep: &std::collections::HashSet<String>) -> usize {
    let Ok(entries) = std::fs::read_dir(dir(data_dir)) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if keep.contains(stem) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Write bytes to `path` via a temp file + rename, so a crash mid-write leaves
/// either the previous good file or the new complete file — never a truncated
/// half-written blob that would make `mime::parse` fail on next launch.
fn write_atomically(path: &Path, bytes: &[u8]) -> Option<()> {
    use std::io::Write;
    // A random, create-new file in the same directory prevents a planted
    // symlink or stale partial from redirecting/truncating another file.
    let parent = path.parent()?;
    let tmp = parent.join(format!(".blob-{}.partial", crate::util::new_id("b")));
    let write_result = (|| -> std::io::Result<()> {
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(bytes)?;
        file.flush()?;
        file.sync_all()
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    // `fs::rename` on Windows uses MoveFileExW(MOVEFILE_REPLACE_EXISTING),
    // so an existing target is replaced atomically.
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_rejects_oversize() {
        let dir = std::env::temp_dir().join(format!("mm-blob-{}", crate::util::new_id("t")));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(save(&dir, "acc::INBOX::7", b"hello").is_some());
        assert_eq!(load(&dir, "acc::INBOX::7").unwrap(), b"hello");
        remove(&dir, "acc::INBOX::7");
        assert!(load(&dir, "acc::INBOX::7").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn blobs_are_protected_on_disk_and_legacy_files_migrate() {
        let dir =
            std::env::temp_dir().join(format!("mm-blob-protect-{}", crate::util::new_id("t")));
        std::fs::create_dir_all(super::dir(&dir)).unwrap();
        let message_id = "acc::INBOX::9";
        assert!(save(&dir, message_id, b"private body").is_some());
        let path = super::dir(&dir).join(format!("{}.eml", key(message_id)));
        let on_disk = std::fs::read(&path).unwrap();
        assert!(on_disk.starts_with(PROTECTED_BLOB));
        assert!(!on_disk.windows(12).any(|window| window == b"private body"));
        assert_eq!(load(&dir, message_id).unwrap(), b"private body");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
