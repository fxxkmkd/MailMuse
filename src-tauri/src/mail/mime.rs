//! MIME in, MIME out.
//!
//! Parsing is delegated to `mailparse` (charset, quoted-printable, base64, RFC
//! 2047 subjects — all handled). Composition is hand-written so the client keeps
//! full control over threading headers and never sends a header it cannot see.

use mailparse::{DispositionType, MailHeaderMap, ParsedMail};

use crate::model::{Address, Attachment};
use crate::util::{b64, encode_header_value, html_to_text, parse_address, parse_address_list, snippet, truncate_chars};

pub struct Parsed {
    pub message_id: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub reply_to: Option<Address>,
    pub subject: String,
    pub date: String,
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    pub size: u64,
    /// Original bytes, kept only when the message carries attachments so the
    /// caller can persist them once (see `crate::blob`).
    pub raw: Option<Vec<u8>>,
}

/// One attachment sliced back out of a stored message.
pub struct AttachmentPart {
    pub filename: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[derive(Default)]
struct Bodies {
    text: Option<String>,
    html: Option<String>,
    attachments: Vec<Attachment>,
}

pub fn parse(raw: &[u8]) -> Parsed {
    let fallback = Parsed {
        message_id: String::new(),
        in_reply_to: None,
        references: vec![],
        from: Address::default(),
        to: vec![],
        cc: vec![],
        reply_to: None,
        subject: String::from("(无法解析的邮件)"),
        date: crate::util::now_iso(),
        text: String::from("这封邮件的 MIME 结构无法解析。"),
        html: None,
        attachments: vec![],
        size: raw.len() as u64,
        raw: None,
    };

    let Ok(mail) = mailparse::parse_mail(raw) else {
        return fallback;
    };

    let header = |name: &str| mail.headers.get_first_value(name).unwrap_or_default();

    let subject = header("Subject");
    let from = parse_address(&header("From"));
    let to = parse_address_list(&header("To"));
    let cc = parse_address_list(&header("Cc"));
    let reply_to_raw = header("Reply-To");
    let reply_to = if reply_to_raw.is_empty() {
        None
    } else {
        let addr = parse_address(&reply_to_raw);
        if addr.email.is_empty() {
            None
        } else {
            Some(addr)
        }
    };

    let date_raw = header("Date");
    let date = chrono::DateTime::parse_from_rfc2822(&date_raw)
        .map(|d| d.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_else(|_| crate::util::now_iso());

    let message_id = header("Message-ID").trim().to_string();
    let in_reply_to = {
        let v = header("In-Reply-To").trim().to_string();
        if v.is_empty() {
            None
        } else {
            Some(strip_brackets(&v))
        }
    };
    let references = header("References")
        .split_whitespace()
        .map(strip_brackets)
        .filter(|s| !s.is_empty())
        .collect();

    let mut bodies = Bodies::default();
    walk(&mail, &mut bodies);

    let text = match (&bodies.text, &bodies.html) {
        (Some(t), _) if !t.trim().is_empty() => truncate_chars(t, 200_000),
        (_, Some(h)) => truncate_chars(&html_to_text(h), 200_000),
        _ => String::from("(无正文)"),
    };

    // Keep the bytes only when there is something to slice out of them later.
    let keep_raw = !bodies.attachments.is_empty() && raw.len() <= 48 * 1024 * 1024;

    Parsed {
        message_id,
        in_reply_to,
        references,
        from,
        to,
        cc,
        reply_to,
        subject: if subject.is_empty() { String::from("(无主题)") } else { subject },
        date,
        text,
        html: bodies.html.map(|h| truncate_chars(&h, 400_000)),
        attachments: bodies.attachments,
        size: raw.len() as u64,
        raw: if keep_raw { Some(raw.to_vec()) } else { None },
    }
}

fn walk(part: &ParsedMail<'_>, out: &mut Bodies) {
    if part.subparts.is_empty() {
        let ctype = part.ctype.mimetype.to_ascii_lowercase();
        let disposition = part.get_content_disposition();
        let filename = disposition
            .params
            .get("filename")
            .cloned()
            .or_else(|| part.ctype.params.get("name").cloned());
        let is_attachment = disposition.disposition == DispositionType::Attachment || filename.is_some();

        if is_attachment {
            let size = part.get_body_raw().map(|b| b.len()).unwrap_or(0);
            let content_id = part.ctype.params.get("name").cloned();
            out.attachments.push(Attachment {
                filename: filename.unwrap_or_else(|| "attachment".into()),
                mime: ctype,
                size: size as u64,
                content_id,
            });
            return;
        }

        if ctype == "text/plain" && out.text.is_none() {
            if let Ok(body) = part.get_body() {
                out.text = Some(body);
            }
        } else if ctype == "text/html" && out.html.is_none() {
            if let Ok(body) = part.get_body() {
                out.html = Some(body);
            }
        } else if ctype.starts_with("multipart/") {
            for sub in &part.subparts {
                walk(sub, out);
            }
        }
        return;
    }

    for sub in &part.subparts {
        walk(sub, out);
    }
}

fn strip_brackets(raw: &str) -> String {
    raw.split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(|c| c == '<' || c == '>' || c == ',')
        .to_string()
}

/* --------------------------------------------------------------- extraction */

/// Slice the `index`-th attachment out of a stored message. The order matches
/// `Parsed::attachments`, so a UI index is enough to address a part.
pub fn attachment_at(raw: &[u8], index: usize) -> Option<AttachmentPart> {
    let mail = mailparse::parse_mail(raw).ok()?;
    let mut counter = 0usize;
    find_part(&mail, &mut counter, index)
}

fn find_part(part: &ParsedMail<'_>, counter: &mut usize, want: usize) -> Option<AttachmentPart> {
    if part.subparts.is_empty() {
        let disposition = part.get_content_disposition();
        let filename = disposition
            .params
            .get("filename")
            .cloned()
            .or_else(|| part.ctype.params.get("name").cloned());
        let is_attachment = disposition.disposition == DispositionType::Attachment || filename.is_some();
        if is_attachment {
            if *counter == want {
                let bytes = part.get_body_raw().ok()?;
                return Some(AttachmentPart {
                    filename: filename.unwrap_or_else(|| "attachment".into()),
                    mime: part.ctype.mimetype.to_ascii_lowercase(),
                    bytes,
                });
            }
            *counter += 1;
        }
        return None;
    }
    for sub in &part.subparts {
        if let Some(found) = find_part(sub, counter, want) {
            return Some(found);
        }
    }
    None
}

/* -------------------------------------------------------------- composition */

#[derive(Clone)]
pub struct OutAttachment {
    pub filename: String,
    pub mime: String,
    pub data: Vec<u8>,
}

#[derive(Clone)]
pub struct Outgoing {
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub subject: String,
    pub text: String,
    pub html: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub attachments: Vec<OutAttachment>,
}

impl Outgoing {
    /// All recipients, for the SMTP envelope (Bcc included, headers excluded).
    pub fn envelope_recipients(&self) -> Vec<String> {
        self.to
            .iter()
            .chain(self.cc.iter())
            .chain(self.bcc.iter())
            .map(|a| a.email.clone())
            .filter(|e| !e.is_empty())
            .collect()
    }
}

/// Render a complete RFC 5322 message. CRLF everywhere, base64 bodies so no
/// 8-bit or line-length surprises with strict relays.
pub fn render(outgoing: &Outgoing) -> Vec<u8> {
    let boundary = format!(
        "=_mailmuse_{}",
        crate::util::new_id("").trim_start_matches('_').replace(['-', '_'], "")
    );
    let domain = outgoing
        .from
        .email
        .split('@')
        .nth(1)
        .unwrap_or("mailmuse.local")
        .to_string();

    let mut headers: Vec<String> = Vec::new();
    headers.push(format!("From: {}", outgoing.from.header()));
    if !outgoing.to.is_empty() {
        headers.push(format!(
            "To: {}",
            outgoing.to.iter().map(|a| a.header()).collect::<Vec<_>>().join(", ")
        ));
    }
    if !outgoing.cc.is_empty() {
        headers.push(format!(
            "Cc: {}",
            outgoing.cc.iter().map(|a| a.header()).collect::<Vec<_>>().join(", ")
        ));
    }
    headers.push(format!("Subject: {}", encode_header_value(&outgoing.subject)));
    headers.push(format!("Date: {}", chrono::Local::now().to_rfc2822()));
    headers.push(format!("Message-ID: <{}@{}>", crate::util::new_id("m"), domain));
    if let Some(irt) = &outgoing.in_reply_to {
        headers.push(format!("In-Reply-To: <{}>", irt.trim_matches(|c| c == '<' || c == '>')));
    }
    if !outgoing.references.is_empty() {
        let refs = outgoing
            .references
            .iter()
            .map(|r| format!("<{}>", r.trim_matches(|c| c == '<' || c == '>')))
            .collect::<Vec<_>>()
            .join(" ");
        headers.push(format!("References: {refs}"));
    }
    headers.push("MIME-Version: 1.0".into());

    let text_body = if outgoing.text.trim().is_empty() {
        snippet(&html_to_text(outgoing.html.as_deref().unwrap_or("")), 4000)
    } else {
        outgoing.text.clone()
    };

    let html_body = match outgoing.html.clone() {
        Some(html) => html,
        None => format!(
            "<div style=\"white-space:pre-wrap\">{}</div>",
            html_escape(&text_body)
        ),
    };

    let alt_boundary = boundary.clone();
    let has_files = !outgoing.attachments.is_empty();
    let mixed_boundary = format!("{boundary}_mix");

    // The alternative block is built first; whether it is the whole body or a
    // nested part depends on whether there are files to carry.
    let mut alt = String::new();
    for (ctype, content) in [
        ("text/plain; charset=utf-8", text_body),
        ("text/html; charset=utf-8", html_body),
    ] {
        alt.push_str(&format!("\r\n--{alt_boundary}\r\n"));
        alt.push_str(&format!("Content-Type: {ctype}\r\n"));
        alt.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
        alt.push_str(&wrap76(&b64(content.as_bytes())));
        alt.push_str("\r\n");
    }
    alt.push_str(&format!("--{alt_boundary}--\r\n"));

    let body = if !has_files {
        headers.push(format!(
            "Content-Type: multipart/alternative; boundary=\"{alt_boundary}\""
        ));
        alt
    } else {
        headers.push(format!("Content-Type: multipart/mixed; boundary=\"{mixed_boundary}\""));
        let mut mixed = String::new();
        mixed.push_str(&format!("\r\n--{mixed_boundary}\r\n"));
        mixed.push_str(&format!(
            "Content-Type: multipart/alternative; boundary=\"{alt_boundary}\"\r\n"
        ));
        mixed.push_str(&alt);
        for file in &outgoing.attachments {
            mixed.push_str(&format!("--{mixed_boundary}\r\n"));
            mixed.push_str(&format!(
                "Content-Type: {}; name=\"{}\"\r\n",
                file.mime,
                ascii_fallback(&file.filename)
            ));
            // Outgoing parts are always `attachment`: we never build a
            // `Content-ID` for the HTML body, so `inline` would just make some
            // clients render the file next to the text instead of listing it.
            mixed.push_str(&format!(
                "Content-Disposition: attachment; {}\r\n",
                rfc2231_filename(&file.filename)
            ));
            mixed.push_str("Content-Transfer-Encoding: base64\r\n\r\n");
            mixed.push_str(&wrap76(&b64(&file.data)));
            mixed.push_str("\r\n");
        }
        mixed.push_str(&format!("--{mixed_boundary}--\r\n"));
        mixed
    };

    let mut raw = format!("{}\r\n{}", headers.join("\r\n"), body);
    if !raw.ends_with("\r\n") {
        raw.push_str("\r\n");
    }
    raw.into_bytes()
}

/// Types a mail client may show inline without asking (also used when serving
/// downloads, so a stored `.html` cannot execute in the app's origin).
///
/// This is about *serving* a stored attachment over HTTP, not about the
/// `Content-Disposition` we write when sending — see `render`.
#[allow(dead_code)]
pub fn is_inlineable(mime: &str) -> bool {
    let m = mime.to_ascii_lowercase();
    m.starts_with("image/")
        || m == "application/pdf"
        || m == "text/plain"
        || m.starts_with("audio/")
        || m.starts_with("video/")
}

fn ascii_fallback(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' { c } else { '_' })
        .collect();
    if cleaned.is_empty() {
        "attachment".into()
    } else {
        cleaned
    }
}

/// RFC 2231 parameter, so `季度报告.pdf` survives every relay.
fn rfc2231_filename(name: &str) -> String {
    if name.is_ascii() && !name.contains(['"', '\\']) {
        return format!("filename=\"{name}\"");
    }
    format!("filename*=UTF-8''{}", pct(name))
}

/// Full `Content-Disposition` value carrying both the ASCII fallback and the
/// RFC 5987 form, which is what browsers actually honour.
#[allow(dead_code)]
pub fn content_disposition(kind: &str, name: &str) -> String {
    format!(
        "{kind}; filename=\"{}\"; filename*=UTF-8''{}",
        ascii_fallback(name),
        pct(name)
    )
}

fn pct(name: &str) -> String {
    let mut out = String::new();
    for byte in name.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(*byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}


fn wrap76(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(bytes.len() + bytes.len() / 60);
    for chunk in bytes.chunks(76) {
        out.push_str(&String::from_utf8_lossy(chunk));
        out.push_str("\r\n");
    }
    out.trim_end().to_string()
}

fn html_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
        .replace('\n', "<br>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_threading_headers_and_alternative_parts() {
        let outgoing = Outgoing {
            from: Address { name: "我".into(), email: "me@example.com".into() },
            to: vec![Address { name: "Ada".into(), email: "ada@example.com".into() }],
            cc: vec![],
            bcc: vec![],
            subject: "Re: 第三季度计划".into(),
            text: "同意，周四前给结论。".into(),
            html: None,
            in_reply_to: Some("<abc@x>".into()),
            references: vec!["<abc@x>".into()],
            attachments: vec![],
        };
        let raw = String::from_utf8(render(&outgoing)).unwrap();
        assert!(raw.contains("In-Reply-To: <abc@x>"));
        assert!(raw.contains("multipart/alternative"));
        assert!(raw.contains("=?UTF-8?B?"));
        assert!(raw.contains("\r\n"));
    }

    #[test]
    fn parses_what_it_renders() {
        let outgoing = Outgoing {
            from: Address { name: "Me".into(), email: "me@example.com".into() },
            to: vec![Address { email: "ada@example.com".into(), ..Default::default() }],
            cc: vec![],
            bcc: vec![],
            subject: "Hello".into(),
            text: "Body text".into(),
            html: None,
            in_reply_to: None,
            references: vec![],
            attachments: vec![],
        };
        let parsed = parse(&render(&outgoing));
        assert_eq!(parsed.subject, "Hello");
        assert!(parsed.text.contains("Body text"));
        assert_eq!(parsed.to[0].email, "ada@example.com");
    }

    #[test]
    fn attachments_survive_the_round_trip() {
        let outgoing = Outgoing {
            from: Address { email: "me@example.com".into(), ..Default::default() },
            to: vec![Address { email: "ada@example.com".into(), ..Default::default() }],
            cc: vec![],
            bcc: vec![],
            subject: "报表".into(),
            text: "见附件".into(),
            html: None,
            in_reply_to: None,
            references: vec![],
            attachments: vec![
                OutAttachment {
                    filename: "季度报告.pdf".into(),
                    mime: "application/pdf".into(),
                    data: vec![0x25, 0x50, 0x44, 0x46, 0x01, 0x02],
                },
                OutAttachment {
                    filename: "notes.txt".into(),
                    mime: "text/plain".into(),
                    data: b"hello attachment".to_vec(),
                },
            ],
        };
        let raw = render(&outgoing);
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("multipart/mixed"));
        assert!(text.contains("filename*=UTF-8''"), "non-ascii name must use RFC 2231");
        // Nothing in the body references a Content-ID, so marking a file
        // `inline` would make clients paint it next to the text.
        assert_eq!(text.matches("Content-Disposition: attachment;").count(), 2);
        assert!(!text.contains("Content-Disposition: inline"));

        let parsed = parse(&raw);
        assert_eq!(parsed.attachments.len(), 2);
        assert_eq!(parsed.attachments[0].filename, "季度报告.pdf");
        assert!(parsed.raw.is_some(), "raw bytes are kept for later download");

        let first = attachment_at(&raw, 0).expect("first attachment");
        assert_eq!(first.filename, "季度报告.pdf");
        assert_eq!(first.bytes, vec![0x25, 0x50, 0x44, 0x46, 0x01, 0x02]);
        let second = attachment_at(&raw, 1).expect("second attachment");
        assert_eq!(second.bytes, b"hello attachment");
        assert!(attachment_at(&raw, 9).is_none());
    }
}
