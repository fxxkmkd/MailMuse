//! MIME in, MIME out.
//!
//! Parsing is delegated to `mailparse` for the tree + transfer encodings, but
//! character sets are decoded here: `mailparse::ParsedMail::get_body` uses the
//! `charset` crate, which does not know GBK/GB2312/GB18030, so Chinese mail
//! (163/126/QQ/企业邮) came out as mojibake. `encoding_rs` has the full WHATWG
//! label table, so `gb2312`, `gbk` and `gb18030` all decode correctly.
//!
//! Composition is hand-written so the client keeps full control over threading
//! headers and never sends a header it cannot see.

use base64::Engine;
use encoding_rs::{Encoding, GB18030};
use mailparse::{DispositionType, MailHeaderMap, ParsedMail};

use crate::model::{Address, Attachment};
use crate::util::{
    b64, encode_header_value, html_to_text, parse_address, parse_address_list, snippet,
    truncate_chars,
};

pub struct Parsed {
    pub message_id: String,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub from: Address,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub reply_to: Option<Address>,
    pub subject: String,
    pub date: String,
    pub text: String,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    pub size: u64,
    /// `List-Unsubscribe` or `Precedence: bulk` was present. A cheap, extremely
    /// reliable "this is a broadcast" marker for the priority classifier.
    pub bulk: bool,
    /// Raw `List-Unsubscribe` header, kept verbatim so the reader can offer the
    /// unsubscribe button without re-reading the blob.
    pub list_unsubscribe: String,
    /// `List-Unsubscribe-Post: List-Unsubscribe=One-Click` — the sender accepts
    /// a POST, which the UI must not pretend to send (it opens the page).
    pub list_unsubscribe_post: bool,
    /// Original RFC 822 bytes. Kept for every message (not just those with
    /// attachments) so "下载原文" works and attachments can be sliced out later
    /// without a second IMAP round trip.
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
    /// `Content-ID` → (mime, bytes) for parts the HTML references through
    /// `cid:`. Rewritten to `data:` URIs so the body renders offline.
    inline: Vec<(String, String, Vec<u8>)>,
}

/// A single message can legitimately carry a 20 MB newsletter; the body we keep
/// in the JSONL index must stay reasonable, so embedded images are budgeted.
/// (The full RFC 822 bytes still go to `blobs/`, so nothing is lost.)
const INLINE_BUDGET: usize = 4 * 1024 * 1024;
const HTML_LIMIT: usize = 3_000_000;
const TEXT_LIMIT: usize = 400_000;
/// Files above this are never written to `blobs/` either (see `blob::MAX_BLOB`).
const RAW_KEEP_LIMIT: usize = 48 * 1024 * 1024;

pub fn parse(raw: &[u8]) -> Parsed {
    let fallback = Parsed {
        message_id: String::new(),
        in_reply_to: None,
        references: vec![],
        from: Address::default(),
        to: vec![],
        cc: vec![],
        bcc: vec![],
        reply_to: None,
        subject: String::from("(无法解析的邮件)"),
        date: crate::util::now_iso(),
        text: String::from("这封邮件的 MIME 结构无法解析。"),
        html: None,
        attachments: vec![],
        size: raw.len() as u64,
        bulk: false,
        list_unsubscribe: String::new(),
        list_unsubscribe_post: false,
        raw: if raw.len() <= RAW_KEEP_LIMIT {
            Some(raw.to_vec())
        } else {
            None
        },
    };

    let Ok(mail) = mailparse::parse_mail(raw) else {
        return fallback;
    };

    let header = |name: &str| mail.headers.get_first_value(name).unwrap_or_default();

    let subject = subject_header(&mail);
    let from = parse_address(&header("From"));
    let to = parse_address_list(&header("To"));
    let cc = parse_address_list(&header("Cc"));
    let bcc = parse_address_list(&header("Bcc"));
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
    let date = if date_raw.len() <= 256 {
        time::OffsetDateTime::parse(&date_raw, &time::format_description::well_known::Rfc2822)
            .map(crate::util::format_utc)
            .unwrap_or_else(|_| crate::util::now_iso())
    } else {
        crate::util::now_iso()
    };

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
    walk(&mail, &mut bodies, 0);

    // Broad-cast markers. `Precedence` is compared, not just checked: the
    // header also carries `first-class`, which is decidedly not bulk.
    let bulk = !header("List-Unsubscribe").trim().is_empty()
        || header("Precedence").trim().eq_ignore_ascii_case("bulk");

    // Prefer a real text/plain part; otherwise derive readable text from the
    // HTML. `html` itself is kept verbatim (sanitised in the webview), never
    // replaced by the plain-text alternative.
    let html = bodies
        .html
        .as_ref()
        .map(|h| inline_images(h, &bodies.inline));
    let text = match (&bodies.text, &html) {
        (Some(t), _) if !t.trim().is_empty() => truncate_chars(t, TEXT_LIMIT),
        (_, Some(h)) => truncate_chars(&html_to_text(h), TEXT_LIMIT),
        _ => String::from("(无正文)"),
    };

    Parsed {
        message_id,
        in_reply_to,
        references,
        from,
        to,
        cc,
        bcc,
        reply_to,
        subject: if subject.trim().is_empty() {
            String::from("(无主题)")
        } else {
            subject
        },
        date,
        text,
        html: html.map(|h| truncate_chars(&h, HTML_LIMIT)),
        attachments: bodies.attachments,
        size: raw.len() as u64,
        bulk,
        list_unsubscribe: header("List-Unsubscribe").trim().to_string(),
        list_unsubscribe_post: header("List-Unsubscribe-Post")
            .trim()
            .to_lowercase()
            .contains("one-click"),
        raw: if raw.len() <= RAW_KEEP_LIMIT {
            Some(raw.to_vec())
        } else {
            None
        },
    }
}

/// Parse only the RFC 822 headers for an IMAP list row. The returned record
/// deliberately carries no body or raw blob; the durable `imap_body_pending`
/// flag lets the background queue fill those fields later.
pub fn parse_headers(raw: &[u8], message_size: u64) -> Parsed {
    let mut header = raw.to_vec();
    if !header.ends_with(b"\r\n\r\n") && !header.ends_with(b"\n\n") {
        header.extend_from_slice(b"\r\n\r\n");
    }
    let mut parsed = parse(&header);
    parsed.text.clear();
    parsed.html = None;
    parsed.attachments.clear();
    parsed.raw = None;
    parsed.size = message_size;
    parsed
}

/// `Subject` (and other unstructured headers) arrive RFC 2047 encoded; the
/// charset inside the encoded word can also be GBK, which `mailparse` would
/// garble for the same reason as bodies.
fn subject_header(mail: &ParsedMail<'_>) -> String {
    let raw = mail.headers.get_first_value("Subject").unwrap_or_default();
    decode_rfc2047(&raw)
}

fn decode_rfc2047(value: &str) -> String {
    if !value.contains("=?") {
        return value.to_string();
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("=?") {
        out.push_str(&rest[..start]);
        let tail = &rest[start + 2..];
        // `tail` is `charset?B|Q?payload?=…`; anything unparsable is literal.
        let mut fields = tail.splitn(3, '?');
        let (Some(charset), Some(encoding), Some(after_encoding)) =
            (fields.next(), fields.next(), fields.next())
        else {
            out.push_str("=?");
            rest = tail;
            continue;
        };
        let Some(end) = after_encoding.find("?=") else {
            out.push_str("=?");
            rest = tail;
            continue;
        };
        let payload = &after_encoding[..end];
        let decoded = match encoding.to_ascii_uppercase().as_str() {
            "B" => base64::engine::general_purpose::STANDARD
                .decode(payload)
                .ok(),
            "Q" => {
                let mut buf = Vec::with_capacity(payload.len());
                let mut bytes = payload.bytes();
                let mut ok = true;
                while let Some(b) = bytes.next() {
                    match b {
                        b'_' => buf.push(b' '),
                        b'=' => match (bytes.next(), bytes.next()) {
                            (Some(hi), Some(lo)) => {
                                let pair = [hi, lo];
                                match std::str::from_utf8(&pair)
                                    .ok()
                                    .and_then(|s| u8::from_str_radix(s, 16).ok())
                                {
                                    Some(byte) => buf.push(byte),
                                    None => ok = false,
                                }
                            }
                            _ => ok = false,
                        },
                        other => buf.push(other),
                    }
                }
                if ok {
                    Some(buf)
                } else {
                    None
                }
            }
            _ => None,
        };
        match decoded {
            Some(bytes) => {
                out.push_str(&decode_bytes(&bytes, charset));
                rest = &after_encoding[end + 2..];
            }
            None => {
                out.push_str("=?");
                rest = tail;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Decode `bytes` with the declared charset.
///
/// `gb2312`/`gbk` are routed to GB18030 on purpose: GB18030 is a strict
/// superset, so a GB2312 declaration that actually carries GBK-only characters
/// (extremely common) decodes instead of producing replacement glyphs.
pub fn decode_bytes(bytes: &[u8], charset: &str) -> String {
    let label = charset
        .trim()
        .trim_matches('"')
        .trim_matches('\'')
        .to_ascii_lowercase();
    let label = match label.as_str() {
        "gb2312" | "gb_2312" | "gb_2312-80" | "gbk" | "x-gbk" | "cp936" | "ms936" | "gb18030"
        | "euc-cn" => "gb18030",
        "" => "",
        other => other,
    };
    if label == "gb18030" {
        let (text, _, _) = GB18030.decode(bytes);
        return text.into_owned();
    }
    if !label.is_empty() {
        if let Some(encoding) = Encoding::for_label(label.as_bytes()) {
            let (text, _, _) = encoding.decode(bytes);
            return text.into_owned();
        }
    }
    sniff(bytes)
}

/// No usable charset: UTF-8 wins, then GB18030 (the common real-world case for
/// mail declared as `us-ascii` / `unknown-8bit`), then a lossy fallback.
fn sniff(bytes: &[u8]) -> String {
    if bytes.is_ascii() {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_string();
    }
    let (text, _, errors) = GB18030.decode(bytes);
    if errors {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        text.into_owned()
    }
}

/// What a leaf part is, decided once so `walk` (building the index) and
/// `find_part` (slicing attachment N out of a blob) always agree on ordering.
enum PartKind {
    Html,
    Text,
    /// Inline image referenced by `Content-ID` from the HTML.
    Inline(String),
    Attachment {
        filename: Option<String>,
        mime: String,
        content_id: Option<String>,
    },
    Other,
}

fn classify(part: &ParsedMail<'_>) -> PartKind {
    let ctype = part.ctype.mimetype.to_ascii_lowercase();
    let disposition = part.get_content_disposition();
    let filename = disposition
        .params
        .get("filename")
        .cloned()
        .or_else(|| part.ctype.params.get("name").cloned())
        .filter(|name| !name.trim().is_empty());
    let content_id = part
        .headers
        .get_first_value("Content-ID")
        .map(|value| {
            value
                .trim()
                .trim_matches(|c| c == '<' || c == '>')
                .to_string()
        })
        .filter(|value| !value.is_empty());
    let declared_attachment = disposition.disposition == DispositionType::Attachment;

    // A part with a filename is an attachment even when it claims to be
    // text/plain (`.txt`, `.log`, `.csv`); without one it is the body.
    if !declared_attachment && filename.is_none() {
        if ctype == "text/html" {
            return PartKind::Html;
        }
        if ctype == "text/plain" {
            return PartKind::Text;
        }
    }

    // Signature logos, screenshots pasted into the body: displayed in place,
    // never listed as a downloadable attachment.
    if ctype.starts_with("image/") && content_id.is_some() && !declared_attachment {
        return PartKind::Inline(content_id.unwrap_or_default());
    }

    if declared_attachment || filename.is_some() || content_id.is_some() {
        return PartKind::Attachment {
            filename,
            mime: ctype,
            content_id,
        };
    }
    PartKind::Other
}

fn walk(part: &ParsedMail<'_>, out: &mut Bodies, depth: usize) {
    // Malformed mail can nest arbitrarily; no real message needs this deep.
    if depth > 12 {
        return;
    }
    let ctype = part.ctype.mimetype.to_ascii_lowercase();
    if ctype.starts_with("multipart/") {
        for sub in &part.subparts {
            walk(sub, out, depth + 1);
        }
        return;
    }

    match classify(part) {
        // multipart/alternative lists text/plain before text/html; keeping the
        // first of each type means the HTML variant is never replaced by the
        // plain one, and `html` stays available for the reader pane.
        PartKind::Html => {
            if out.html.is_none() {
                if let Ok(body) = part.get_body_raw() {
                    out.html = Some(trim_body_breaks(decode_bytes(&body, &part.ctype.charset)));
                }
            }
        }
        PartKind::Text => {
            if out.text.is_none() {
                if let Ok(body) = part.get_body_raw() {
                    out.text = Some(trim_body_breaks(decode_bytes(&body, &part.ctype.charset)));
                }
            }
        }
        PartKind::Inline(cid) => {
            let Ok(bytes) = part.get_body_raw() else {
                return;
            };
            let used: usize = out.inline.iter().map(|(_, _, data)| data.len()).sum();
            if used + bytes.len() <= INLINE_BUDGET {
                out.inline.push((cid, ctype, bytes));
            }
        }
        PartKind::Attachment {
            filename,
            mime,
            content_id,
        } => {
            let Ok(bytes) = part.get_body_raw() else {
                return;
            };
            out.attachments.push(Attachment {
                filename: filename
                    .unwrap_or_else(|| default_filename(&mime, out.attachments.len())),
                mime,
                size: bytes.len() as u64,
                content_id,
            });
        }
        // An attached `.eml` was handled above; a *forwarded* one (no filename,
        // no disposition) is part of the body, so descend into it.
        PartKind::Other => {
            if ctype == "message/rfc822" {
                for sub in &part.subparts {
                    walk(sub, out, depth + 1);
                }
            }
        }
    }
}

/// mailparse keeps the CRLF that precedes the next MIME boundary; no client
/// shows it, and it adds a stray blank line to every rendered body.
fn trim_body_breaks(text: String) -> String {
    text.trim_end_matches(['\r', '\n']).to_string()
}

fn default_filename(mime: &str, index: usize) -> String {
    let ext = match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        "application/pdf" => "pdf",
        "message/rfc822" => "eml",
        _ => "bin",
    };
    format!("attachment-{}.{ext}", index + 1)
}

/// Replace `cid:…` references with `data:` URIs so inline images paint without
/// a network fetch (the app has no HTTP file server for mail parts).
fn inline_images(html: &str, inline: &[(String, String, Vec<u8>)]) -> String {
    if inline.is_empty() || !html.contains("cid:") {
        return html.to_string();
    }
    let mut out = html.to_string();
    for (cid, mime, bytes) in inline {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        let uri = format!("data:{mime};base64,{encoded}");
        for needle in [
            format!("cid:{cid}"),
            format!("cid:{}", cid.replace('%', "%25")),
            format!("CID:{cid}"),
        ] {
            if out.contains(&needle) {
                out = out.replace(&needle, &uri);
            }
        }
    }
    out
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
    let ctype = part.ctype.mimetype.to_ascii_lowercase();
    if ctype.starts_with("multipart/") || (part.subparts.len() == 1 && ctype == "message/rfc822") {
        for sub in &part.subparts {
            if let Some(found) = find_part(sub, counter, want) {
                return Some(found);
            }
        }
        return None;
    }
    // Same classification as `walk`, so `attachments[i]` always addresses the
    // i-th part counted here (this used to drift when a text part had a name).
    if let PartKind::Attachment { filename, mime, .. } = classify(part) {
        if *counter == want {
            let bytes = part.get_body_raw().ok()?;
            return Some(AttachmentPart {
                filename: filename.unwrap_or_else(|| default_filename(&mime, *counter)),
                mime,
                bytes,
            });
        }
        *counter += 1;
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
    /// Stable RFC 5322 identity shared by the transport and the local Sent row.
    pub message_id: Option<String>,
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
///
/// Bcc is deliberately absent: SMTP carries it in the envelope (`RCPT TO`), and
/// putting it in the message would leak the blind recipients to everyone else.
pub fn render(outgoing: &Outgoing) -> Vec<u8> {
    render_inner(outgoing, false, outgoing.message_id.as_deref())
}

/// Create a syntactically safe, account-domain Message-ID before sending so
/// locally filed Sent rows can be folded with the copy fetched from the server.
pub fn new_message_id(from_email: &str) -> String {
    let domain = safe_domain(from_email.split('@').nth(1).unwrap_or_default());
    format!("{}@{}", crate::util::new_id("m"), domain)
}

/// Render a draft with a stable caller-supplied Message-ID so an IMAP server
/// without UIDPLUS can still find the newly appended copy before replacing the old one.
pub fn render_draft(outgoing: &Outgoing, message_id: &str) -> Vec<u8> {
    render_inner(outgoing, true, Some(message_id))
}

/// Render for a transport that has **no envelope**: EWS `CreateItem`.
///
/// Exchange resolves recipients from the item itself, so a Bcc that is not in
/// the message is silently dropped — the mail is sent to To/Cc only. Adding the
/// header is what makes Bcc delivery work there; Exchange expands it and strips
/// it for the delivered copies, exactly as a relay would.
pub fn render_for_ews(outgoing: &Outgoing) -> Vec<u8> {
    render_inner(outgoing, true, outgoing.message_id.as_deref())
}

fn render_inner(outgoing: &Outgoing, include_bcc: bool, message_id: Option<&str>) -> Vec<u8> {
    let boundary = format!(
        "=_mailmuse_{}",
        crate::util::new_id("")
            .trim_start_matches('_')
            .replace(['-', '_'], "")
    );
    let domain = safe_domain(outgoing.from.email.split('@').nth(1).unwrap_or_default());

    let mut headers: Vec<String> = Vec::new();
    headers.push(format!("From: {}", header_address(&outgoing.from)));
    let to = outgoing
        .to
        .iter()
        .map(header_address)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    if !to.is_empty() {
        headers.push(format!("To: {}", to.join(", ")));
    }
    let cc = outgoing
        .cc
        .iter()
        .map(header_address)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    if !cc.is_empty() {
        headers.push(format!("Cc: {}", cc.join(", ")));
    }
    let bcc = outgoing
        .bcc
        .iter()
        .map(header_address)
        .filter(|value| !value.is_empty())
        .collect::<Vec<_>>();
    if include_bcc && !bcc.is_empty() {
        headers.push(format!("Bcc: {}", bcc.join(", ")));
    }
    headers.push(format!(
        "Subject: {}",
        encode_header_value(&one_line(&outgoing.subject))
    ));
    headers.push(format!("Date: {}", crate::util::now_rfc2822()));
    headers.push(format!(
        "Message-ID: <{}>",
        message_id
            .and_then(safe_message_id)
            .unwrap_or_else(|| format!("{}@{}", crate::util::new_id("m"), domain))
    ));
    if let Some(irt) = outgoing.in_reply_to.as_deref().and_then(safe_message_id) {
        headers.push(format!("In-Reply-To: <{irt}>"));
    }
    if !outgoing.references.is_empty() {
        let refs = outgoing
            .references
            .iter()
            .filter_map(|r| safe_message_id(r).map(|id| format!("<{id}>")))
            .collect::<Vec<_>>()
            .join(" ");
        if !refs.is_empty() {
            headers.push(format!("References: {refs}"));
        }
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
        headers.push(format!(
            "Content-Type: multipart/mixed; boundary=\"{mixed_boundary}\""
        ));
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
                safe_content_type(&file.mime),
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

/// Header values must never be allowed to create a second RFC 5322 header.
/// Keep horizontal tab as a space and replace every other control character,
/// including CR/LF, before encoding or quoting the value.
fn one_line(value: &str) -> String {
    value
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn header_address(address: &Address) -> String {
    // Email input is validated before delivery. This second boundary also
    // protects direct renderer callers (drafts/EWS) and refuses address-list
    // delimiters which could turn one mailbox into additional recipients.
    let email = address.email.trim();
    if !crate::util::is_valid_smtp_addr_spec(email) {
        return String::new();
    }

    let name = one_line(&address.name);
    if name.is_empty() {
        return format!("<{email}>");
    }
    if !name.is_ascii() {
        return format!("{} <{email}>", encode_header_value(&name));
    }

    // Quoting all ASCII display names keeps commas and other phrase specials
    // from changing the address-list structure; escaping is required inside a
    // quoted string even though CR/LF has already been removed.
    let quoted = name.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{quoted}\" <{email}>")
}

fn safe_message_id(value: &str) -> Option<String> {
    let id = one_line(value).trim().trim_matches(['<', '>']).to_string();
    if id.is_empty()
        || !id.is_ascii()
        || id.bytes().any(|byte| {
            byte.is_ascii_whitespace() || byte.is_ascii_control() || b"<>\"\\,;".contains(&byte)
        })
    {
        return None;
    }
    Some(id)
}

fn safe_domain(value: &str) -> String {
    let domain = value.trim();
    let valid = !domain.is_empty()
        && domain.is_ascii()
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && domain.split('.').all(|label| {
            !label.is_empty()
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        });
    if valid {
        domain.to_string()
    } else {
        "mailmuse.local".into()
    }
}

fn safe_content_type(value: &str) -> String {
    let media_type = value.trim().split(';').next().unwrap_or_default().trim();
    let Some((kind, subtype)) = media_type.split_once('/') else {
        return "application/octet-stream".into();
    };
    let token = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&byte))
    };
    if token(kind) && token(subtype) && !subtype.contains('/') {
        media_type.to_string()
    } else {
        "application/octet-stream".into()
    }
}

fn ascii_fallback(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() && c != '"' && c != '\\' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "attachment".into()
    } else {
        cleaned
    }
}

/// RFC 2231 parameter, so `季度报告.pdf` survives every relay.
fn rfc2231_filename(name: &str) -> String {
    if name.is_ascii()
        && name
            .bytes()
            .all(|byte| byte == b' ' || byte.is_ascii_graphic())
        && !name.contains(['"', '\\'])
    {
        return format!("filename=\"{name}\"");
    }
    format!("filename*=UTF-8''{}", pct(name))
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
    fn header_only_rows_keep_summary_fields_without_body_or_raw_bytes() {
        let parsed = parse_headers(
            b"From: Ada <ada@example.test>\r\nTo: me@example.test\r\nSubject: Hello\r\nMessage-ID: <header-only@example.test>\r\nList-Unsubscribe: <https://example.test/unsubscribe>\r\nContent-Type: multipart/mixed; boundary=mail-boundary\r\n",
            4096,
        );

        assert_eq!(parsed.from.email, "ada@example.test");
        assert_eq!(parsed.subject, "Hello");
        assert_eq!(parsed.message_id, "<header-only@example.test>");
        assert_eq!(parsed.size, 4096);
        assert_eq!(
            parsed.list_unsubscribe,
            "<https://example.test/unsubscribe>"
        );
        assert!(parsed.text.is_empty());
        assert!(parsed.html.is_none());
        assert!(parsed.attachments.is_empty());
        assert!(parsed.raw.is_none());
    }

    #[test]
    fn renders_threading_headers_and_alternative_parts() {
        let outgoing = Outgoing {
            from: Address {
                name: "我".into(),
                email: "me@example.com".into(),
            },
            to: vec![Address {
                name: "Ada".into(),
                email: "ada@example.com".into(),
            }],
            cc: vec![],
            bcc: vec![],
            subject: "Re: 第三季度计划".into(),
            text: "同意，周四前给结论。".into(),
            html: None,
            in_reply_to: Some("<abc@x>".into()),
            references: vec!["<abc@x>".into()],
            attachments: vec![],
            message_id: None,
        };
        let raw = String::from_utf8(render(&outgoing)).unwrap();
        assert!(raw.contains("In-Reply-To: <abc@x>"));
        assert!(raw.contains("multipart/alternative"));
        assert!(raw.contains("=?UTF-8?B?"));
        assert!(raw.contains("\r\n"));
    }

    #[test]
    fn untrusted_header_values_cannot_add_headers_or_mime_parameters() {
        let outgoing = Outgoing {
            from: Address {
                name: "Sender\r\nX-Injected: yes".into(),
                email: "me@example.com\r\nBcc: victim@example.com".into(),
            },
            to: vec![Address {
                email: "ada@example.com".into(),
                name: String::new(),
            }],
            cc: vec![],
            bcc: vec![],
            subject: "Subject\r\nX-Injected: yes".into(),
            text: "body".into(),
            html: None,
            in_reply_to: Some("parent@example.com\r\nBcc: victim@example.com".into()),
            references: vec![
                "one@example.com".into(),
                "two@example.com\r\nX-Test: yes".into(),
            ],
            attachments: vec![OutAttachment {
                filename: "file\r\nX-Injected: yes.txt".into(),
                mime: "text/plain\r\nX-Injected: yes".into(),
                data: vec![1],
            }],
            message_id: Some("chosen@example.com\r\nBcc: victim@example.com".into()),
        };

        let raw = String::from_utf8(render_for_ews(&outgoing)).unwrap();
        let headers = raw.split("\r\n\r\n").next().unwrap();
        assert!(!headers.contains("\r\nX-Injected:"));
        assert!(!headers.contains("\r\nBcc: victim@example.com"));
        assert!(!headers.contains("<chosen@example.com"));
        assert!(headers.contains("Message-ID: <m"));
        assert!(raw.contains("Content-Type: application/octet-stream;"));
        assert!(raw.contains("filename*=UTF-8''file%0D%0AX-Injected"));
    }

    #[test]
    fn safe_content_type_keeps_valid_media_type_and_drops_parameters() {
        assert_eq!(safe_content_type("image/svg+xml"), "image/svg+xml");
        assert_eq!(
            safe_content_type("text/plain; charset=utf-8\r\nX-Bad: yes"),
            "text/plain"
        );
        assert_eq!(
            safe_content_type("text/plain\r\nBcc: x"),
            "application/octet-stream"
        );
    }

    #[test]
    fn headers_keep_rfc_valid_quoted_local_parts_and_domain_literals() {
        assert_eq!(
            header_address(&Address {
                name: String::new(),
                email: "\"a@b\"@example.com".into(),
            }),
            "<\"a@b\"@example.com>"
        );
        assert_eq!(
            header_address(&Address {
                name: String::new(),
                email: "user@[IPv6:2001:db8::1]".into(),
            }),
            "<user@[IPv6:2001:db8::1]>"
        );
    }

    #[test]
    fn bcc_is_in_the_ews_copy_but_never_in_the_smtp_one() {
        // SMTP delivers Bcc through `RCPT TO`; a Bcc header there would leak the
        // blind recipients. EWS has no envelope, so without the header a
        // blind-copied recipient is never delivered at all.
        let outgoing = Outgoing {
            from: Address {
                name: "Me".into(),
                email: "me@example.com".into(),
            },
            to: vec![Address {
                email: "ada@example.com".into(),
                ..Default::default()
            }],
            cc: vec![],
            bcc: vec![Address {
                email: "secret@example.com".into(),
                ..Default::default()
            }],
            subject: "s".into(),
            text: "t".into(),
            html: None,
            in_reply_to: None,
            references: vec![],
            attachments: vec![],
            message_id: None,
        };
        let smtp = String::from_utf8(render(&outgoing)).unwrap();
        assert!(!smtp.contains("Bcc:"), "an SMTP message must not carry Bcc");
        let ews = String::from_utf8(render_for_ews(&outgoing)).unwrap();
        assert!(ews.contains("Bcc: <secret@example.com>"));
        assert_eq!(
            parse(&render_draft(&outgoing, "draft@example.com")).bcc[0].email,
            "secret@example.com"
        );
    }

    #[test]
    fn parses_what_it_renders() {
        let mut outgoing = Outgoing {
            from: Address {
                name: "Me".into(),
                email: "me@example.com".into(),
            },
            to: vec![Address {
                email: "ada@example.com".into(),
                ..Default::default()
            }],
            cc: vec![],
            bcc: vec![],
            subject: "Hello".into(),
            text: "Body text".into(),
            html: None,
            in_reply_to: None,
            references: vec![],
            attachments: vec![],
            message_id: None,
        };
        let parsed = parse(&render(&outgoing));
        assert_eq!(parsed.subject, "Hello");
        assert!(parsed.text.contains("Body text"));
        assert_eq!(parsed.to[0].email, "ada@example.com");
        let stable =
            String::from_utf8(render_draft(&outgoing, "stable-draft@example.com")).unwrap();
        assert!(stable.contains("Message-ID: <stable-draft@example.com>"));
        outgoing.message_id = Some("shared@example.com".into());
        assert!(String::from_utf8(render(&outgoing))
            .unwrap()
            .contains("Message-ID: <shared@example.com>"));
        assert!(String::from_utf8(render_for_ews(&outgoing))
            .unwrap()
            .contains("Message-ID: <shared@example.com>"));
    }

    #[test]
    fn attachments_survive_the_round_trip() {
        let outgoing = Outgoing {
            from: Address {
                email: "me@example.com".into(),
                ..Default::default()
            },
            to: vec![Address {
                email: "ada@example.com".into(),
                ..Default::default()
            }],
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
            message_id: None,
        };
        let raw = render(&outgoing);
        let text = String::from_utf8_lossy(&raw);
        assert!(text.contains("multipart/mixed"));
        assert!(
            text.contains("filename*=UTF-8''"),
            "non-ascii name must use RFC 2231"
        );
        // Nothing in the body references a Content-ID, so marking a file
        // `inline` would make clients paint it next to the text.
        assert_eq!(text.matches("Content-Disposition: attachment;").count(), 2);
        assert!(!text.contains("Content-Disposition: inline"));

        let parsed = parse(&raw);
        assert_eq!(parsed.attachments.len(), 2);
        assert_eq!(parsed.attachments[0].filename, "季度报告.pdf");
        assert!(
            parsed.raw.is_some(),
            "raw bytes are kept for later download"
        );

        let first = attachment_at(&raw, 0).expect("first attachment");
        assert_eq!(first.filename, "季度报告.pdf");
        assert_eq!(first.bytes, vec![0x25, 0x50, 0x44, 0x46, 0x01, 0x02]);
        let second = attachment_at(&raw, 1).expect("second attachment");
        assert_eq!(second.bytes, b"hello attachment");
        assert!(attachment_at(&raw, 9).is_none());
    }

    /* ------------------------------------------------- chinese mailbox mime */

    /// A GB2312 body must decode to real characters, not `??????`. This is the
    /// regression that made IMAP accounts (163/QQ/企业邮) show mojibake.
    #[test]
    fn gb2312_body_is_decoded() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b"Subject: hi\r\nMIME-Version: 1.0\r\n");
        raw.extend_from_slice(b"Content-Type: text/plain; charset=\"gb2312\"\r\n");
        raw.extend_from_slice(b"Content-Transfer-Encoding: 8bit\r\n\r\n");
        // "中文" in GBK.
        raw.extend_from_slice(&[0xD6, 0xD0, 0xCE, 0xC4]);

        let parsed = parse(&raw);
        assert_eq!(
            parsed.text, "中文",
            "GB2312 must be decoded via encoding_rs"
        );
        assert!(parsed.html.is_none());
    }

    /// GBK-only characters in a part declared as `gb2312` still decode: the
    /// label is routed to GB18030, which is a strict superset.
    #[test]
    fn gbk_label_is_treated_as_gb18030() {
        // "镕" (U+9555) is not in GB2312 but exists in GBK/GB18030: A8 80? ->
        // use the GBK encoding of "葲" style rare char: 0xFE 0x50 for "龘".
        let rare = "\u{9F98}"; // 龘
        let (encoded, _, _) = GB18030.encode(rare);
        let decoded = decode_bytes(&encoded, "gb2312");
        assert_eq!(decoded, rare);
    }

    /// Encoded-word subjects from Outlook China carry `=?gb2312?B?…?=`.
    #[test]
    fn rfc2047_gbk_subject_is_decoded() {
        assert_eq!(decode_rfc2047("=?gb2312?B?1tDOxA==?="), "中文");
        assert_eq!(decode_rfc2047("Re: =?GBK?B?1tDOxA==?="), "Re: 中文");
        assert_eq!(decode_rfc2047("plain subject"), "plain subject");
    }

    /// multipart/alternative: the HTML variant must win for `html`, and the
    /// plain part must still be kept for the text preview.
    #[test]
    fn alternative_keeps_html_and_text() {
        let raw = concat!(
            "Subject: t\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/alternative; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nplain body\r\n",
            "--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>html body</p>\r\n",
            "--b--\r\n"
        );
        let parsed = parse(raw.as_bytes());
        assert_eq!(parsed.text, "plain body");
        assert_eq!(parsed.html.as_deref(), Some("<p>html body</p>"));
    }

    /// `cid:` images are embedded as `data:` URIs instead of becoming a
    /// downloadable attachment, so signatures and pasted screenshots paint.
    #[test]
    fn inline_cid_images_become_data_uris() {
        let raw = concat!(
            "Subject: t\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/related; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
            "<p><img src=\"cid:logo@x\"></p>\r\n",
            "--b\r\nContent-Type: image/png\r\nContent-ID: <logo@x>\r\n",
            "Content-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n",
            "--b--\r\n"
        );
        let parsed = parse(raw.as_bytes());
        let html = parsed.html.expect("html body");
        assert!(
            html.contains("src=\"data:image/png;base64,iVBORw0KGgo=\""),
            "got: {html}"
        );
        assert!(
            !html.contains("cid:"),
            "cid reference left unresolved: {html}"
        );
        assert!(
            parsed.attachments.is_empty(),
            "inline image must not be listed as a file"
        );
    }

    /// A text part with a filename is a file, not the message body.
    #[test]
    fn named_text_part_is_an_attachment() {
        let raw = concat!(
            "Subject: t\r\nMIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b\"\r\n\r\n",
            "--b\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nbody\r\n",
            "--b\r\nContent-Type: text/plain; charset=utf-8; name=\"log.txt\"\r\n",
            "Content-Disposition: attachment; filename=\"log.txt\"\r\n\r\nlines\r\n",
            "--b--\r\n"
        );
        let parsed = parse(raw.as_bytes());
        assert_eq!(parsed.text, "body");
        assert_eq!(parsed.attachments.len(), 1);
        assert_eq!(parsed.attachments[0].filename, "log.txt");
        // 7bit parts keep the CRLF before the boundary; base64 ones are exact.
        assert!(attachment_at(raw.as_bytes(), 0)
            .unwrap()
            .bytes
            .starts_with(b"lines"));
    }
}
