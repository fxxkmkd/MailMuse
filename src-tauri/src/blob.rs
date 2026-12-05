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
const MAX_BLOB: usize = 48 * 1024 * 1024;
const PROTECTED_BLOB: &[u8] = b"MM-DPAPI1\0";

fn seal(raw: &[u8]) -> Option<Vec<u8>> {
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

fn unseal(stored: &[u8]) -> Option<Vec<u8>> {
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
    let Some(stored) = seal(raw) else {
        return None;
    };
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
    unseal(&std::fs::read(dir(data_dir).join(format!("{}.eml", key(message_id)))).ok()?)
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
    let stored = seal(bytes)?;
    write_atomically(
        &target.join(format!("{}.att-{index}", key(message_id))),
        &stored,
    )?;
    Some(())
}

pub fn load_attachment(data_dir: &Path, message_id: &str, index: usize) -> Option<Vec<u8>> {
    unseal(&std::fs::read(dir(data_dir).join(format!("{}.att-{index}", key(message_id)))).ok()?)
}

/// Encrypt legacy plaintext blobs on Windows during the one-time profile
/// migration. A failed protection leaves the original file untouched.
pub fn migrate(data_dir: &Path) -> usize {
    #[cfg(windows)]
    {
        let Ok(entries) = std::fs::read_dir(dir(data_dir)) else {
            return 0;
        };
        let mut migrated = 0;
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if !(name.ends_with(".eml") || name.contains(".att-")) {
                continue;
            }
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.starts_with(PROTECTED_BLOB) {
                continue;
            }
            let Some(protected) = seal(&bytes) else {
                crate::trace::log(&format!(
                    "blob | could not protect legacy file {}",
                    path.display()
                ));
                continue;
            };
            if write_atomically(&path, &protected).is_some() {
                migrated += 1;
            } else {
                crate::trace::log(&format!(
                    "blob | could not migrate legacy file {}",
                    path.display()
                ));
            }
        }
        migrated
    }
    #[cfg(not(windows))]
    {
        let _ = data_dir;
        0
    }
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

/// Hash used as the on-disk name. Exposed so callers can prune by ownership.
pub fn key_of(message_id: &str) -> String {
    key(message_id)
}

/// Write bytes to `path` via a temp file + rename, so a crash mid-write leaves
/// either the previous good file or the new complete file — never a truncated
/// half-written blob that would make `mime::parse` fail on next launch.
fn write_atomically(path: &Path, bytes: &[u8]) -> Option<()> {
    use std::io::Write;
    // `.partial` next to the target; same volume so the rename is atomic.
    let tmp = path.with_extension("partial");
    let mut file = std::fs::File::create(&tmp).ok()?;
    file.write_all(bytes).ok()?;
    file.flush().ok()?;
    let _ = file.sync_all();
    drop(file);
    // `fs::rename` on Windows uses MoveFileExW(MOVEFILE_REPLACE_EXISTING),
    // so an existing target is replaced atomically.
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return None;
    }
    Some(())
}

/// Drop blobs whose key is no longer referenced (account deleted, mail expunged).
pub fn prune(data_dir: &Path, keep: &std::collections::HashSet<String>) -> usize {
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

        let legacy = super::dir(&dir).join("legacy.att-0");
        std::fs::write(&legacy, b"old attachment").unwrap();
        assert_eq!(migrate(&dir), 1);
        assert!(std::fs::read(&legacy).unwrap().starts_with(PROTECTED_BLOB));
        assert_eq!(
            unseal(&std::fs::read(&legacy).unwrap()).unwrap(),
            b"old attachment"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod debug_tests {
    #[test]
    fn prints_key() {
        println!("KEY={}", super::key("acc_test::INBOX::4"));
        let base = std::path::Path::new("C:/Users/TOM/AppData/Local/Temp/mm-test");
        println!("MSG_EXISTS={}", base.join("messages.jsonl").exists());
        println!(
            "BASE_LIST={:?}",
            std::fs::read_dir(base).map(|it| it
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect::<Vec<_>>())
        );
        println!("DIR_IS_DIR={:?}", super::dir(base).is_dir());
        println!(
            "ENTRIES={:?}",
            std::fs::read_dir(super::dir(base)).map(|it| it
                .flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .collect::<Vec<_>>())
        );
        let p = super::dir(base).join(format!("{}.eml", super::key("acc_test::INBOX::4")));
        println!("PATH={:?} EXISTS={}", p, p.exists());
        println!(
            "READ={:?}",
            std::fs::read(&p)
                .map(|b| b.len())
                .map_err(|e| e.to_string())
        );
    }
}
