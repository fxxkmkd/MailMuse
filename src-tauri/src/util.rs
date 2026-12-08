//! Small helpers shared by the protocol and AI layers. Deliberately dependency
//! light so the whole data path stays easy to audit.

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine;
use rand::RngCore;

use crate::model::Address;

pub fn new_id(prefix: &str) -> String {
    let mut buf = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut buf);
    format!("{prefix}{}", URL_SAFE_NO_PAD.encode(buf))
}

pub fn b64(data: &[u8]) -> String {
    STANDARD.encode(data)
}

pub fn b64url(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

/// Lenient decoder for browser uploads: accepts the standard alphabet with or
/// without padding, and tolerates `data:...;base64,` prefixes and stray newlines.
pub fn unb64(text: &str) -> Result<Vec<u8>, String> {
    let mut payload = text.trim();
    if let Some(comma) = payload.find("base64,") {
        payload = &payload[comma + 7..];
    }
    let cleaned: String = payload.chars().filter(|c| !c.is_whitespace()).collect();
    let cleaned = cleaned.trim_end_matches('=').to_string();
    STANDARD
        .decode(cleaned.as_bytes())
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(cleaned.as_bytes()))
        .map_err(|e| format!("base64 解码失败: {e}"))
}

/// Turn a subject into something safe to put in a `Content-Disposition` name.
pub fn slug(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' => c,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '-',
            c if c.is_whitespace() => '-',
            c if c.is_ascii() => c,
            // Keep CJK: it is legal in a filename and aids recognition.
            c if !c.is_control() => c,
            _ => '-',
        })
        .collect();
    let trimmed = cleaned.trim_matches('-').trim();
    let capped: String = trimmed.chars().take(80).collect();
    if capped.is_empty() {
        "message".into()
    } else {
        capped
    }
}

pub fn now_iso() -> String {
    format_utc(time::OffsetDateTime::now_utc())
}

pub fn format_utc(value: time::OffsetDateTime) -> String {
    value
        .to_offset(time::UtcOffset::UTC)
        .format(&time::format_description::well_known::Rfc3339)
        .expect("current mail timestamps fit RFC 3339")
}

pub fn now_rfc2822() -> String {
    let now = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    now.format(&time::format_description::well_known::Rfc2822)
        .unwrap_or_else(|_| format_utc(now))
}

pub fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// One-line preview for the message list.
pub fn snippet(text: &str, max: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&collapsed, max)
}

/// Minimal HTML → text. Not a renderer: enough to feed previews and prompts.
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let mut in_script = false;
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        let c = html[i..].chars().next().unwrap_or(' ');
        if !in_tag && c == '<' {
            if lower[i..].starts_with("<script") || lower[i..].starts_with("<style") {
                in_script = true;
            }
            if lower[i..].starts_with("</script") || lower[i..].starts_with("</style") {
                in_script = false;
            }
            for tag in [
                "<br", "</p", "</div", "</li", "</tr", "</h1", "</h2", "</h3",
            ] {
                if lower[i..].starts_with(tag) {
                    out.push('\n');
                    break;
                }
            }
            in_tag = true;
            i += 1;
            continue;
        }
        if in_tag {
            if c == '>' {
                in_tag = false;
            }
            i += c.len_utf8();
            continue;
        }
        if !in_script {
            out.push(c);
        }
        i += c.len_utf8();
    }

    let decoded = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");

    // collapse vertical whitespace
    let mut lines: Vec<String> = Vec::new();
    for line in decoded.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty()
            && lines
                .last()
                .map(|l: &String| l.trim().is_empty())
                .unwrap_or(true)
        {
            continue;
        }
        lines.push(trimmed.to_string());
    }
    lines.join("\n").trim().to_string()
}

/// Split a header on commas that are not inside quotes or angle brackets.
pub fn split_addresses(raw: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut escaped = false;
    let mut depth = 0i32;
    for c in raw.chars() {
        if in_quotes {
            current.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_quotes = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_quotes = true;
                current.push(c);
            }
            '<' => {
                depth += 1;
                current.push(c);
            }
            '>' => {
                depth -= 1;
                current.push(c);
            }
            ',' if depth <= 0 => {
                if !current.trim().is_empty() {
                    parts.push(current.trim().to_string());
                }
                current.clear();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        parts.push(current.trim().to_string());
    }
    parts
}

pub fn parse_address_list(raw: &str) -> Vec<Address> {
    split_addresses(raw)
        .iter()
        .map(|s| parse_address(s))
        .filter(|a| !a.email.is_empty())
        .collect()
}

pub fn parse_address(raw: &str) -> Address {
    let raw = raw.trim();
    if let Some((open, close)) = address_angle_bounds(raw) {
        let name = raw[..open].trim().trim_matches('"').trim().to_string();
        let email = raw[open + 1..close].trim().to_string();
        return Address { name, email };
    }
    Address {
        name: String::new(),
        email: raw.to_string(),
    }
}

fn address_angle_bounds(raw: &str) -> Option<(usize, usize)> {
    let mut in_quotes = false;
    let mut escaped = false;
    let mut open = None;
    for (index, byte) in raw.bytes().enumerate() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                in_quotes = false;
            }
            continue;
        }
        match byte {
            b'"' => in_quotes = true,
            b'<' if open.is_none() => open = Some(index),
            b'>' if open.is_some() => return open.map(|start| (start, index)),
            _ => {}
        }
    }
    None
}

/// Validate the ASCII addr-spec forms supported by SMTP without allowing a
/// caller to break out of an envelope command or a rendered address header.
/// SMTPUTF8 addresses remain unsupported until the transport negotiates it.
pub fn is_valid_smtp_addr_spec(address: &str) -> bool {
    if !address.is_ascii() || address.len() > 254 || address.is_empty() {
        return false;
    }
    let bytes = address.as_bytes();
    let (local, domain) = if bytes.first() == Some(&b'"') {
        let mut escaped = false;
        let mut closing = None;
        for (index, byte) in bytes.iter().copied().enumerate().skip(1) {
            if escaped {
                if !(byte == b' ' || (33..=126).contains(&byte)) {
                    return false;
                }
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                closing = Some(index);
                break;
            } else if !(byte == b' '
                || byte == b'!'
                || (b'#'..=b'[').contains(&byte)
                || (b']'..=b'~').contains(&byte))
            {
                return false;
            }
        }
        let Some(end) = closing else {
            return false;
        };
        if escaped || bytes.get(end + 1) != Some(&b'@') {
            return false;
        }
        (&address[..=end], &address[end + 2..])
    } else {
        let Some((local, domain)) = address.split_once('@') else {
            return false;
        };
        if domain.contains('@') || local.contains('"') {
            return false;
        }
        (local, domain)
    };

    if local.is_empty() || local.len() > 64 || domain.is_empty() || domain.len() > 255 {
        return false;
    }
    let local_ok = if local.starts_with('"') {
        local.ends_with('"') && local.len() >= 2
    } else {
        local.split('.').all(|atom| {
            !atom.is_empty()
                && atom.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric() || b"!#$%&'*+-/=?^_`{|}~".contains(&byte)
                })
        })
    };
    if !local_ok {
        return false;
    }

    if domain.starts_with('[') || domain.ends_with(']') {
        if !(domain.starts_with('[') && domain.ends_with(']')) {
            return false;
        }
        let literal = &domain[1..domain.len() - 1];
        if literal
            .get(..5)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("IPv6:"))
        {
            return literal[5..].parse::<std::net::Ipv6Addr>().is_ok();
        }
        if literal.parse::<std::net::Ipv4Addr>().is_ok() {
            return true;
        }
        let Some((tag, content)) = literal.split_once(':') else {
            return false;
        };
        let mut tag_bytes = tag.bytes();
        return tag_bytes
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && tag_bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            && !content.is_empty()
            && content
                .bytes()
                .all(|byte| (33..=90).contains(&byte) || (94..=126).contains(&byte));
    }

    domain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

/// "Re: [EXTERNAL] Fwd: Q3 numbers" → "q3 numbers"
pub fn normalize_subject(subject: &str) -> String {
    let mut s = subject.trim().to_string();
    loop {
        let lower = s.to_ascii_lowercase();
        let mut stripped = false;
        for prefix in [
            "re:",
            "fw:",
            "fwd:",
            "aw:",
            "sv:",
            "回复：",
            "答复：",
            "转发：",
        ] {
            if lower.starts_with(prefix) {
                s = s[prefix.len()..].trim_start().to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// RFC 2047 encoded-word, required for non-ASCII subjects.
pub fn encode_header_value(value: &str) -> String {
    if value.is_ascii() {
        return value.to_string();
    }
    format!("=?UTF-8?B?{}?=", b64(value.as_bytes()))
}

/// Strip markdown fences and pull the first JSON object/array out of a model answer.
pub fn extract_json(text: &str) -> Option<serde_json::Value> {
    let cleaned = text.replace("```json", "").replace("```", "");
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(cleaned.trim()) {
        return Some(v);
    }
    let bytes = cleaned.as_bytes();
    let start_obj = cleaned.find('{');
    let start_arr = cleaned.find('[');
    let start = match (start_obj, start_arr) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }?;
    let end = if cleaned[start..].starts_with('{') {
        cleaned.rfind('}')
    } else {
        cleaned.rfind(']')
    }?;
    if end <= start {
        return None;
    }
    let _ = bytes;
    serde_json::from_str::<serde_json::Value>(&cleaned[start..=end]).ok()
}

pub fn now_ms() -> i64 {
    (time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000) as i64
}

pub fn xml_event_text(event: quick_xml::events::Event<'_>) -> Option<String> {
    match event {
        quick_xml::events::Event::Text(text) => {
            let text = std::str::from_utf8(text.as_ref()).ok()?;
            quick_xml::escape::unescape(text)
                .ok()
                .map(|value| value.into_owned())
        }
        quick_xml::events::Event::GeneralRef(reference) => {
            let reference_name = std::str::from_utf8(reference.as_ref()).ok()?;
            let character = match reference_name {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "apos" => Some('\''),
                "quot" => Some('"'),
                _ => reference.resolve_char_ref().ok().flatten(),
            }?;
            Some(character.to_string())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subject_prefixes_are_stripped() {
        assert_eq!(normalize_subject("Re: Fwd: Q3 Numbers "), "q3 numbers");
        assert_eq!(normalize_subject("回复：合同"), "合同");
    }

    #[test]
    fn addresses_split_on_top_level_commas() {
        let list = parse_address_list("\"Doe, John\" <john@x.com>, jane@y.com");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Doe, John");
        assert_eq!(list[1].email, "jane@y.com");
    }

    #[test]
    fn escaped_quotes_and_angle_chars_inside_quoted_local_parts_are_preserved() {
        let list = parse_address_list("\"a\\\"b,c\"@example.com, next@example.com");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].email, "\"a\\\"b,c\"@example.com");
        assert_eq!(
            parse_address("Display <\"a>b<c\"@example.com>").email,
            "\"a>b<c\"@example.com"
        );
    }

    #[test]
    fn smtp_addr_spec_accepts_quoted_local_parts_and_ip_literals() {
        for address in [
            "\"a b\"@example.com",
            "\"a@b\"@example.com",
            "\"a\\\"b\"@example.com",
            "user@[192.0.2.1]",
            "user@[IPv6:2001:db8::1]",
            "user@[X-TEST:mailhost]",
        ] {
            assert!(is_valid_smtp_addr_spec(address), "{address}");
        }
        assert_eq!(
            parse_address("\"a@b\"@example.com").email,
            "\"a@b\"@example.com"
        );
    }

    #[test]
    fn smtp_addr_spec_rejects_malformed_or_injectable_addresses() {
        for address in [
            "\"unclosed@example.com",
            "\"bad\\\r\nRCPT TO:<x@y>\"@example.com",
            "a..b@example.com",
            "user@[999.0.2.1]",
            "user@[IPv6:invalid]",
            "用户@example.com",
            "a@example.com\r\nRCPT TO:<x@y>",
        ] {
            assert!(!is_valid_smtp_addr_spec(address), "{address:?}");
        }
    }

    #[test]
    fn html_becomes_readable_text() {
        let text = html_to_text("<p>Hello<br>world</p><script>bad()</script><p>Bye</p>");
        assert!(text.contains("Hello"));
        assert!(text.contains("Bye"));
        assert!(!text.contains("bad()"));
    }

    #[test]
    fn json_survives_fences_and_prose() {
        let v = extract_json("here you go:\n```json\n{\"a\":1}\n```").unwrap();
        assert_eq!(v["a"], 1);
    }
}
