//! Frontend ↔ backend command parity.
//!
//! The web UI talks to Rust through `window.__TAURI__.core.invoke(command)`.
//! The mapping lives in `web/js/api.js` (`toCommand`) and the Rust side
//! registers handlers in `src/lib.rs` (`tauri::generate_handler![…]`). Nothing
//! in the compiler ties the two together: a command mapped in JS but never
//! registered (or registered but unreachable) fails only at runtime, in the
//! user's hands. This test reads the files as text and fails whenever the two
//! sets diverge in either direction.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

fn project_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("src-tauri/ must sit at the project root")
        .to_path_buf()
}

/// Command names the frontend can invoke, taken from the body of
/// `toCommand()`: every single-quoted lowercase identifier literal.
///
/// REST keys contain `/` (`'mail/threads'`) and HTTP verbs are uppercase
/// (`'POST'`), so neither matches; `'true'` / `'false'` are filtered by the
/// single-word allow-list. A new one-word command must be added there.
fn frontend_commands(api_js: &str) -> BTreeSet<String> {
    const SINGLE_WORD: &[&str] = &["bootstrap", "health", "stats", "folders"];

    let start = api_js
        .find("function toCommand(")
        .expect("api.js must define toCommand()");
    // The signature destructures its options (`{ method = 'GET', … } = {}`), so
    // the body does not start at the first `{` — it starts after the `) {` that
    // closes the parameter list.
    let open = start
        + api_js[start..]
            .find(") {")
            .expect("toCommand() parameter list is not closed with `) {`")
        + 2;
    // Brace-match the body. Braces inside the template literal (`${path}`) are
    // balanced, so a plain depth counter is enough; line endings (CRLF) do not
    // matter.
    let mut depth = 0usize;
    let mut end = api_js.len();
    for (offset, ch) in api_js[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    end = open + offset + 1;
                    break;
                }
            }
            _ => {}
        }
    }
    // Only the code matters. A `'` inside a comment (`the server's folder`)
    // would otherwise pair with the next real quote and silently truncate the
    // scan — the set then looks smaller than it is, and the failure points at
    // a command that is in fact mapped.
    let body = api_js[open..end]
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");

    let mut names = BTreeSet::new();
    let mut rest = body.as_str();
    while let Some(open) = rest.find('\'') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('\'') else { break };
        let literal = &after[..close];
        let ok = (literal.contains('_') && !literal.starts_with('_') && !literal.ends_with('_'))
            || SINGLE_WORD.contains(&literal);
        if ok
            && literal
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        {
            names.insert(literal.to_owned());
        }
        rest = &after[close + 1..];
    }
    names
}

/// `api::<name>` entries inside `tauri::generate_handler![ … ]`.
fn backend_commands(lib_rs: &str) -> BTreeSet<String> {
    let start = lib_rs
        .find("tauri::generate_handler![")
        .expect("lib.rs must register commands with generate_handler!");
    let end = start
        + lib_rs[start..]
            .find("])")
            .expect("generate_handler! block is unterminated");
    lib_rs[start..end]
        .lines()
        .filter_map(|l| l.trim().strip_prefix("api::"))
        .map(|n| n.trim_end_matches(',').trim().to_owned())
        .filter(|n| !n.is_empty())
        .collect()
}

#[test]
fn frontend_and_backend_commands_match_exactly() {
    let root = project_root();
    let api_js = fs::read_to_string(root.join("web/js/api.js")).expect("web/js/api.js is readable");
    let lib_rs = fs::read_to_string(root.join("src-tauri/src/lib.rs"))
        .expect("src-tauri/src/lib.rs is readable");

    let frontend = frontend_commands(&api_js);
    let backend = backend_commands(&lib_rs);

    assert!(
        !frontend.is_empty() && !backend.is_empty(),
        "parsed empty command sets — check the test's extraction rules"
    );

    let mapped_but_unregistered: Vec<_> = frontend.difference(&backend).collect();
    let registered_but_unmapped: Vec<_> = backend.difference(&frontend).collect();

    assert!(
        mapped_but_unregistered.is_empty(),
        "frontend maps commands the backend never registers (invoke would fail at runtime): {mapped_but_unregistered:?}"
    );
    assert!(
        registered_but_unmapped.is_empty(),
        "backend registers commands the frontend can never reach: {registered_but_unmapped:?}"
    );
}

#[test]
fn every_registered_command_is_a_tauri_command_function() {
    let root = project_root();
    let lib_rs = fs::read_to_string(root.join("src-tauri/src/lib.rs"))
        .expect("src-tauri/src/lib.rs is readable");
    let api_rs = fs::read_to_string(root.join("src-tauri/src/api.rs")).expect("api.rs is readable");

    for name in backend_commands(&lib_rs) {
        let Some(pos) = api_rs.find(&format!("fn {name}(")) else {
            panic!(
                "`api::{name}` is registered in lib.rs but no function `{name}` exists in api.rs"
            );
        };
        // Walk upward from the `fn` line over attribute / doc lines.
        let annotated = api_rs[..pos]
            .lines()
            .rev()
            .skip(1)
            .take_while(|l| {
                let t = l.trim();
                t.starts_with("#[") || t.starts_with("//")
            })
            .any(|l| l.trim().starts_with("#[tauri::command"));
        assert!(
            annotated,
            "`api::{name}` exists but is not marked `#[tauri::command]`; invoke() would reject it"
        );
    }
}
