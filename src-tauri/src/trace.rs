//! Append-only OAuth diagnostics, one line per step of every sign-in.
//!
//! When a sign-in "does nothing", the interesting question is which step
//! actually happened: did the browser reach the listener at all, did the
//! exchange succeed, did the account go in? This file is the answer — and it
//! is written on the success path too, so a report of failure always has
//! evidence to compare against instead of a guess.
//!
//! Secrets stay out: codes, states and verifiers are reduced to a short peek
//! by [`peek`], enough to correlate two lines but useless to replay.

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
    let stamp = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
    let line = format!("{stamp} | {message}\n");

    let result = (|| -> std::io::Result<()> {
        if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) > MAX_BYTES {
            // Rewrite instead of append: the recent sign-ins are what matters.
            std::fs::write(&path, b"--- log rotated ---\n")?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)?;
        file.write_all(line.as_bytes())
    })();
    let _ = result;
}

/// Short, replay-safe view of a secret-looking parameter.
pub fn peek(value: &str) -> String {
    let count = value.chars().count();
    let head: String = value.chars().take(6).collect();
    if count <= 6 {
        format!("{head}({count})")
    } else {
        format!("{head}…(len {count})")
    }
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
        assert!(peeked.starts_with("4/0AfJ"));
        assert!(peeked.ends_with(&format!("len {})", full.chars().count())));
        assert!(!peeked.contains("kL9mNo"));
    }
}
