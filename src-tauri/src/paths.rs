//! Where the mailbox database lives.
//!
//! Since v0.2.24 the default is **`<exe dir>/data`** — the install directory,
//! next to `MailMuse.exe`. An installed copy therefore keeps its mail with the
//! program (`%LOCALAPPDATA%\Programs\MailMuse\data` for the NSIS per-user
//! install), which is what makes the build behave like a portable app without
//! requiring a `portable.txt` marker any more.
//!
//! Resolution order:
//!
//! 1. `MAILMUSE_DATA_DIR` — an explicit override always wins (tests, CI, users
//!    who keep the database on another drive).
//! 2. `<exe dir>/data`.
//! 3. `<cwd>/data` when `current_exe()` fails (a `cargo run` from a source
//!    tree, or a launcher that cannot report its own path).
//! 4. `%APPDATA%\MailMuse` (`$XDG_DATA_HOME`, `~/.local/share`) when even the
//!    current directory is unknown.
//!
//! A directory that cannot be created (the exe sits in `Program Files`, a
//! read-only share) falls through to (4) instead of failing the launch.
//!
//! Upgrading from ≤ v0.2.23: those builds kept data in `%APPDATA%\MailMuse`.
//! The first launch on the new layout copies that tree over once, so switching
//! the default never looks like "all my mail disappeared".

use std::path::{Path, PathBuf};

/// Read an environment variable as a path, treating blank as unset.
pub fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var(key)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(PathBuf::from)
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
}

fn roaming_dir() -> Option<PathBuf> {
    if let Some(dir) = env_path("APPDATA") {
        return Some(dir);
    }
    if let Some(dir) = env_path("XDG_DATA_HOME") {
        return Some(dir);
    }
    env_path("HOME").map(|home| home.join(".local").join("share"))
}

/// Pure precedence rule, split out so the tests can pin every branch without
/// touching the real filesystem or the process environment.
pub fn pick_data_dir(exe: Option<&Path>, cwd: Option<&Path>, roaming: Option<&Path>) -> PathBuf {
    if let Some(dir) = exe {
        return dir.join("data");
    }
    if let Some(dir) = cwd {
        return dir.join("data");
    }
    if let Some(roaming) = roaming {
        return roaming.join("MailMuse");
    }
    PathBuf::from("data")
}

/// Resolve (and create) the directory the app should open its store in.
pub fn resolve_data_dir() -> PathBuf {
    if let Some(dir) = env_path("MAILMUSE_DATA_DIR") {
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }

    let exe = exe_dir();
    let cwd = std::env::current_dir().ok();
    let roaming = roaming_dir();
    let preferred = pick_data_dir(exe.as_deref(), cwd.as_deref(), roaming.as_deref());

    if std::fs::create_dir_all(&preferred).is_ok() {
        migrate_legacy(&preferred, roaming.as_deref());
        return preferred;
    }

    // The install directory is not writable (Program Files, a read-only
    // image). An app that cannot store mail is worse than one that stores it
    // in the user profile, so fall back rather than fail at startup.
    if let Some(roaming) = roaming {
        let fallback = roaming.join("MailMuse");
        let _ = std::fs::create_dir_all(&fallback);
        return fallback;
    }
    PathBuf::from("data")
}

/// One-time rescue of a ≤ v0.2.23 profile: copy `%APPDATA%\MailMuse` into the
/// new default when the target has no index yet.
///
/// Only missing entries are copied, so a partially populated new directory is
/// completed rather than overwritten, and the old tree is left untouched
/// (nothing is deleted here — a user who wants the space back can remove it).
fn migrate_legacy(target: &Path, roaming: Option<&Path>) {
    let Some(roaming) = roaming else {
        return;
    };
    let legacy = roaming.join("MailMuse");
    if legacy == target {
        return;
    }
    if target.join("accounts.jsonl").is_file() || !legacy.join("accounts.jsonl").is_file() {
        return;
    }
    if let Err(err) = copy_missing(&legacy, target) {
        // Not fatal: the app opens with an empty store and the old data is
        // still on disk, so nothing is lost — just not where the user expects.
        eprintln!("[paths] legacy data copy failed: {err}");
    }
}

/// Recursively copy entries of `from` that do not exist in `to`.
fn copy_missing(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if dst.exists() {
            continue;
        }
        if src.is_dir() {
            copy_missing(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_directory_wins_without_any_marker_file() {
        // No `portable.txt` involved: the install dir is simply the default.
        let dir = pick_data_dir(
            Some(Path::new("/opt/mailmuse")),
            None,
            Some(Path::new("/home/u/.config")),
        );
        assert_eq!(dir, PathBuf::from("/opt/mailmuse").join("data"));
    }

    #[test]
    fn falls_back_to_cwd_then_roaming() {
        let cwd = pick_data_dir(
            None,
            Some(Path::new("/work/mailmuse")),
            Some(Path::new("/home/u/.config")),
        );
        assert_eq!(cwd, PathBuf::from("/work/mailmuse").join("data"));

        let roaming = pick_data_dir(None, None, Some(Path::new("/home/u/.config")));
        assert_eq!(roaming, PathBuf::from("/home/u/.config").join("MailMuse"));

        // Nothing known at all: a relative path, still usable.
        assert_eq!(pick_data_dir(None, None, None), PathBuf::from("data"));
    }

    #[test]
    fn legacy_profile_is_copied_once_and_never_overwritten() {
        let root = std::env::temp_dir().join(format!(
            "mailmuse-paths-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        let roaming = root.join("roaming");
        let legacy = roaming.join("MailMuse");
        let target = root.join("app").join("data");
        std::fs::create_dir_all(legacy.join("blobs")).unwrap();
        std::fs::write(legacy.join("accounts.jsonl"), b"account").unwrap();
        std::fs::write(legacy.join("messages.jsonl"), b"messages").unwrap();
        std::fs::write(legacy.join("blobs").join("a.eml"), b"raw").unwrap();

        migrate_legacy(&target, Some(&roaming));
        assert_eq!(
            std::fs::read_to_string(target.join("accounts.jsonl")).unwrap(),
            "account"
        );
        assert!(target.join("blobs").join("a.eml").is_file());

        // A fresh index in the target wins: the old profile is not copied over.
        std::fs::write(target.join("accounts.jsonl"), b"new").unwrap();
        migrate_legacy(&target, Some(&roaming));
        assert_eq!(
            std::fs::read_to_string(target.join("accounts.jsonl")).unwrap(),
            "new"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
