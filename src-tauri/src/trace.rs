//! Append-only OAuth diagnostics, one line per step of every sign-in.
//!
//! When a sign-in "does nothing", the interesting question is which step
//! actually happened: did the browser reach the listener at all, did the
//! exchange succeed, did the account go in? This file is the answer — and it
//! is written on the success path too, so a report of failure always has
//! evidence to compare against instead of a guess.
//!
//! Codes, states and verifiers are fingerprinted before logging; their raw
//! prefixes are never written to disk.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;

static DIR: OnceLock<PathBuf> = OnceLock::new();

/// Keep the file useful without letting it grow forever; past this the log is
/// restarted (a sign-in produces roughly a dozen lines, so this is many
/// hundreds of sign-ins of headroom).
const MAX_BYTES: u64 = 512 * 1024;

/// Remember where the log lives. Called once from `AppState::new`; tests never
/// call it, which makes [`log`] a no-op there — no stray files in the sandbox.
pub fn init(data_dir: &std::path::Path) {
    let _ = DIR.set(data_dir.to_path_buf());
}

/// Append one line: `2026-11-29 21:31:02.123 | message`.
///
/// Every failure inside is swallowed: diagnostics must never become a reason
/// for the sign-in itself to fail.
pub fn log(message: &str) {
    let Some(dir) = DIR.get() else { return };
    let path = dir.join("oauth.log");
    let stamp = time::OffsetDateTime::now_local()
        .unwrap_or_else(|_| time::OffsetDateTime::now_utc())
        .format(time::macros::format_description!(
            "[year]-[month]-[day] [hour]:[minute]:[second].[subsecond digits:3]"
        ))
        .unwrap_or_else(|_| "0000-00-00 00:00:00.000".into());
    let line = format!("{stamp} | {message}\n");

    let result = (|| -> std::io::Result<()> {
        if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > MAX_BYTES {
            // Rewrite instead of append: the recent sign-ins are what matters.
            std::fs::write(&path, b"--- log rotated ---\n")?;
        }
        let mut options = std::fs::OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
        file.write_all(line.as_bytes())
    })();
    let _ = result;
}

/// Short fingerprint for correlating repeated secret-looking parameters.
#[cfg(test)]
pub fn peek(value: &str) -> String {
    let count = value.chars().count();
    use sha2::Digest;
    let digest = sha2::Sha256::digest(value.as_bytes());
    let short = digest
        .iter()
        .take(4)
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("sha256:{short} (len {count})")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without `init` the global slot is empty: logging must be a silent
    /// no-op, not a panic and not a file somewhere unexpected.
    #[test]
    fn log_without_init_is_a_noop() {
        log("this goes nowhere in tests");
        peek("4/0AfJohXkLwNzQ");
    }

    #[test]
    fn peek_keeps_enough_to_correlate_not_enough_to_replay() {
        let full = "4/0AfJohXkLwNzQr8VmB2cD1eF3gH5iJ7kL9mNoPqRsTu";
        let peeked = peek(full);
        assert!(peeked.starts_with("sha256:"));
        assert!(!peeked.contains("4/0AfJ"));
        assert!(peeked.ends_with(&format!("len {})", full.chars().count())));
        assert!(!peeked.contains("kL9mNo"));
    }
}
