//! Local address book: normalisation, upsert rules, vCard import/export.
//!
//! Rows live in `contacts.jsonl` (see [`crate::store`]) and are keyed by the
//! normalised address, so "Zhao@Corp.com " and "zhao@corp.com" are one person.
//! Everything here is pure Rust — the vCard reader/writer folds lines, handles
//! parameters (`EMAIL;TYPE=INTERNET:`) and the handful of escapes that matter
//! (`\\`, `\;`, `\,`, `\n`); no third-party parser is involved.

use crate::model::{Address, Contact, Message};
use crate::store::Store;

use std::collections::HashMap;

/// The natural key: trimmed and lowercased. Every write goes through this.
pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

/// Displayable name for an address: stored name, then the header's name, then
/// the local part.
fn best_name(existing: &str, incoming: &str, email: &str) -> String {
    if !existing.trim().is_empty() {
        return existing.trim().to_string();
    }
    if !incoming.trim().is_empty() {
        return incoming.trim().to_string();
    }
    email.split('@').next().unwrap_or_default().to_string()
}

/// Create or update one contact.
///
/// A blank group falls back to `默认`; a group change re-derives `is_vip`
/// unless the caller stated it explicitly.
pub fn upsert(
    store: &Store,
    email: &str,
    display_name: &str,
    group: Option<&str>,
    note: Option<&str>,
    is_vip: Option<bool>,
) -> Result<Contact, String> {
    let key = normalize_email(email);
    if key.is_empty() || !key.contains('@') {
        return Err("请填写有效的邮箱地址".into());
    }
    let now = crate::util::now_ms();
    let existing = store.contact_by_email(&key);

    let mut row = existing.unwrap_or_else(|| Contact {
        id: store.next_contact_id(),
        email: key.clone(),
        display_name: String::new(),
        group_name: crate::model::default_group(),
        note: String::new(),
        is_vip: false,
        interaction_count: 0,
        updated_at: now,
    });

    row.display_name = best_name(&row.display_name, display_name, &key);
    if let Some(group) = group.map(str::trim).filter(|g| !g.is_empty()) {
        if group != row.group_name {
            row.group_name = group.to_string();
            row.is_vip = is_vip.unwrap_or_else(|| Contact::vip_for_group(group));
        }
    }
    if let Some(vip) = is_vip {
        row.is_vip = vip;
    }
    if let Some(note) = note {
        row.note = note.trim().to_string();
    }
    row.updated_at = now;

    store
        .contacts
        .put(row.clone())
        .map_err(|e| format!("保存联系人失败: {e}"))?;
    Ok(row)
}

/// Bump the interaction count for a known address, or create it silently.
///
/// Called after a successful send: mail you sent is the strongest evidence that
/// the recipient is somebody, so an unknown address becomes a `默认` contact
/// without any prompt.
pub fn remember_recipients(store: &Store, recipients: &[Address]) -> usize {
    let now = crate::util::now_ms();
    let mut touched = 0usize;
    for person in recipients {
        let key = normalize_email(&person.email);
        if key.is_empty() || !key.contains('@') {
            continue;
        }
        match store.contact_by_email(&key) {
            Some(mut row) => {
                row.interaction_count += 1;
                if row.display_name.trim().is_empty() && !person.name.trim().is_empty() {
                    row.display_name = person.name.trim().to_string();
                }
                row.updated_at = now;
                if store.contacts.put(row).is_ok() {
                    touched += 1;
                }
            }
            None => {
                let row = Contact {
                    id: store.next_contact_id(),
                    email: key.clone(),
                    display_name: person.name.trim().to_string(),
                    group_name: crate::model::default_group(),
                    note: String::new(),
                    is_vip: false,
                    interaction_count: 1,
                    updated_at: now,
                };
                if store.contacts.put(row).is_ok() {
                    touched += 1;
                }
            }
        }
    }
    touched
}

pub fn remove(store: &Store, id: &str) -> Result<bool, String> {
    store
        .contacts
        .delete(id)
        .map_err(|e| format!("删除联系人失败: {e}"))
}

/// Address-book rows, filtered then ordered by "who matters most":
/// VIP → interactions → recency.
pub fn list(store: &Store, query: Option<&str>, group: Option<&str>) -> Vec<Contact> {
    let needle = query.unwrap_or("").trim().to_lowercase();
    let group = group
        .map(str::trim)
        .filter(|g| !g.is_empty() && *g != "全部");
    let mut rows: Vec<Contact> = store
        .contacts
        .all()
        .into_iter()
        .filter(|c| match group {
            Some(group) => c.group_name == group,
            None => true,
        })
        .filter(|c| {
            needle.is_empty()
                || c.email.contains(&needle)
                || c.display_name.to_lowercase().contains(&needle)
                || c.note.to_lowercase().contains(&needle)
        })
        .collect();
    rows.sort_by(|a, b| {
        b.is_vip
            .cmp(&a.is_vip)
            .then(b.interaction_count.cmp(&a.interaction_count))
            .then(b.updated_at.cmp(&a.updated_at))
            .then(a.email.cmp(&b.email))
    });
    rows
}

/* ---------------------------------------------------------------- suggest */

/// Local parts that mark machine mail.
///
/// Nobody reads the replies to these, so they are bad autocomplete candidates
/// and worse address-book entries. They are still reachable — see
/// [`prefix_hit`] — for the one case where the user is deliberately typing
/// `bounce@`.
const MACHINE_LOCALS: [&str; 22] = [
    "noreply",
    "no-reply",
    "no_reply",
    "donotreply",
    "do-not-reply",
    "do_not_reply",
    "notification",
    "notifications",
    "notify",
    "bounce",
    "bounces",
    "mailer-daemon",
    "postmaster",
    "automated",
    "auto-reply",
    "autoreply",
    "calendar-notification",
    "deploy",
    "webhook",
    "alerts",
    "digest",
    "newsletter",
];

/// Where a suggestion came from, best first. Lower sorts higher.
const BAND_CONTACT: u8 = 0;
const BAND_SENT: u8 = 1;
const BAND_RECEIVED: u8 = 2;

/// Default result count: a dropdown tall enough to be useful, short enough that
/// nothing needs scrolling.
pub const SUGGEST_LIMIT: usize = 8;

#[derive(Debug, Clone)]
pub struct Suggestion {
    pub email: String,
    pub display_name: String,
    pub source: &'static str,
    pub group: String,
}

impl Suggestion {
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "email": self.email,
            "displayName": self.display_name,
            "source": self.source,
            "group": self.group,
        })
    }
}

/// Accumulator for one address while three sources are merged into it.
struct Candidate {
    email: String,
    name: String,
    group: String,
    source: &'static str,
    band: u8,
    weight: i64,
    vip: bool,
}

/// One observation about an address, from a contact row or a message header.
struct Hit<'a> {
    email: &'a str,
    name: &'a str,
    group: &'a str,
    source: &'static str,
    band: u8,
    weight: i64,
    vip: bool,
}

/// The fragment the caret is actually in.
///
/// The field can hold `a@x.com, b@y.co` (a paste), or the user may call this
/// with the whole line; only the last comma/semicolon-separated piece is being
/// typed, so only that one should be matched. Byte slicing is never used —
/// these are Chinese commas as often as ASCII ones, and `str` indexing by byte
/// would panic mid-character.
fn last_fragment(query: &str) -> String {
    query
        .rsplit([',', ';', '，', '；'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_lowercase()
}

fn local_part(email: &str) -> &str {
    email.split('@').next().unwrap_or_default()
}

fn is_machine_local(email: &str) -> bool {
    let local = local_part(email);
    MACHINE_LOCALS
        .iter()
        .any(|marker| local.starts_with(marker))
}

/// Is the user already spelling out the machine address on purpose?
///
/// One character is not intent — `n` should not surface `noreply@`. Counted in
/// characters, not bytes, so a Chinese needle is not treated as three.
fn prefix_hit(email: &str, needle: &str) -> bool {
    needle.chars().count() > 1 && local_part(email).starts_with(needle)
}

/// Sent copies are the `已发送` folder under whatever name the server uses.
fn is_sent_copy(message: &Message) -> bool {
    if message.folder_role.eq_ignore_ascii_case("sent") {
        return true;
    }
    let mailbox = message.mailbox.to_lowercase();
    ["sent", "已发送", "已寄出"]
        .iter()
        .any(|marker| mailbox.contains(marker))
}

/// Mail the user actually corresponded with: not junk, not deleted, not a
/// draft, not their own copy.
fn counts_as_correspondence(message: &Message) -> bool {
    let role = if message.folder_role.is_empty() {
        "inbox"
    } else {
        message.folder_role.as_str()
    };
    !matches!(
        role.to_ascii_lowercase().as_str(),
        "spam" | "junk" | "trash" | "drafts" | "draft" | "sent" | "outbox"
    )
}

fn add(table: &mut HashMap<String, Candidate>, hit: Hit<'_>, needle: &str) {
    let key = normalize_email(hit.email);
    if key.is_empty() || !key.contains('@') {
        return;
    }
    let name = hit.name.trim();
    if !key.contains(needle) && !name.to_lowercase().contains(needle) {
        return;
    }
    match table.get_mut(&key) {
        Some(row) => {
            // A better source replaces the verdict but keeps the name: contact
            // rows are sometimes nameless while the mail header is not.
            if hit.band < row.band {
                row.band = hit.band;
                row.source = hit.source;
                row.weight = hit.weight;
                row.vip = hit.vip;
                row.group = hit.group.trim().to_string();
            } else if hit.band == row.band {
                row.weight += hit.weight;
                row.vip = row.vip || hit.vip;
                if row.group.is_empty() {
                    row.group = hit.group.trim().to_string();
                }
            }
            if row.name.is_empty() && !name.is_empty() {
                row.name = name.to_string();
            }
        }
        None => {
            table.insert(
                key.clone(),
                Candidate {
                    email: key,
                    name: name.to_string(),
                    group: hit.group.trim().to_string(),
                    source: hit.source,
                    band: hit.band,
                    weight: hit.weight,
                    vip: hit.vip,
                },
            );
        }
    }
}

/// Addresses worth offering for what is being typed right now.
///
/// Three sources, merged by address: the local book (strongest — the user said
/// so explicitly), people the user has written to, and people who have written
/// to the user. Within a source the ranking is "vip, then how much traffic,
/// then alphabetical", so the order is stable between keystrokes instead of
/// shuffling as rows come out of a `HashMap`.
///
/// This walks the message table once per call; it is a read of already-loaded
/// rows, no disk I/O, and only address headers are touched. An inverted index
/// would be faster still, but it would need invalidation on every sync and the
/// keystroke path is already debounced.
pub fn suggest(store: &Store, query: &str, limit: usize) -> Vec<Suggestion> {
    let needle = last_fragment(query);
    if needle.is_empty() {
        return Vec::new();
    }
    let limit = limit.clamp(1, 50);

    let mut table: HashMap<String, Candidate> = HashMap::new();

    for contact in store.contacts.all() {
        add(
            &mut table,
            Hit {
                email: &contact.email,
                name: &contact.display_name,
                group: &contact.group_name,
                source: "contact",
                band: BAND_CONTACT,
                weight: contact.interaction_count,
                vip: contact.is_vip,
            },
            &needle,
        );
    }

    store.messages.for_each(|message| {
        if is_sent_copy(message) {
            for person in message.to.iter().chain(message.cc.iter()) {
                add(
                    &mut table,
                    Hit {
                        email: &person.email,
                        name: &person.name,
                        group: "",
                        source: "sent",
                        band: BAND_SENT,
                        weight: 1,
                        vip: false,
                    },
                    &needle,
                );
            }
            return;
        }
        if !counts_as_correspondence(message) {
            return;
        }
        let email = normalize_email(&message.from.email);
        if is_machine_local(&email) && !prefix_hit(&email, &needle) {
            return;
        }
        add(
            &mut table,
            Hit {
                email: &email,
                name: &message.from.name,
                group: "",
                source: "received",
                band: BAND_RECEIVED,
                weight: 1,
                vip: false,
            },
            &needle,
        );
    });

    let mut rows: Vec<Candidate> = table.into_values().collect();
    rows.sort_by(|a, b| {
        a.band
            .cmp(&b.band)
            .then(b.vip.cmp(&a.vip))
            .then(b.weight.cmp(&a.weight))
            .then_with(|| a.email.cmp(&b.email))
    });
    rows.truncate(limit);
    rows.into_iter()
        .map(|row| Suggestion {
            email: row.email,
            display_name: row.name,
            source: row.source,
            group: row.group,
        })
        .collect()
}

/* -------------------------------------------------------------------- vCard */

/// Escape one vCard text value (RFC 6350 §3.4).
fn escape_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' | '\r' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') | Some('N') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

/// Export every contact as one vCard 3.0 document.
pub fn export_vcf(contacts: &[Contact]) -> String {
    let mut out = String::new();
    for contact in contacts {
        out.push_str("BEGIN:VCARD\r\nVERSION:3.0\r\n");
        let name = if contact.display_name.trim().is_empty() {
            contact.email.clone()
        } else {
            contact.display_name.trim().to_string()
        };
        out.push_str(&format!("FN:{}\r\n", escape_value(&name)));
        out.push_str(&format!(
            "EMAIL;TYPE=INTERNET:{}\r\n",
            escape_value(&contact.email)
        ));
        out.push_str(&format!(
            "CATEGORIES:{}\r\n",
            escape_value(&contact.group_name)
        ));
        if !contact.note.trim().is_empty() {
            out.push_str(&format!("NOTE:{}\r\n", escape_value(&contact.note)));
        }
        out.push_str("END:VCARD\r\n");
    }
    out
}

/// One parsed card. Only the fields the app stores are kept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VcfCard {
    pub name: String,
    pub email: String,
    pub group: String,
    pub note: String,
}

/// Split a property line into `(name, value)`, dropping group prefixes
/// (`item1.EMAIL`) and parameters (`EMAIL;TYPE=INTERNET`).
fn split_property(line: &str) -> Option<(String, String)> {
    let (head, value) = line.split_once(':')?;
    let head = head.split('.').next_back().unwrap_or(head);
    let name = head
        .split(';')
        .next()
        .unwrap_or(head)
        .trim()
        .to_ascii_uppercase();
    // A quoted parameter may itself contain a colon; splitting on the first one
    // is still right because the value we want comes after it.
    Some((name, value.trim().to_string()))
}

/// Undo RFC 6350 line folding: a line starting with space or tab belongs to the
/// previous one.
fn unfold(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if (line.starts_with(' ') || line.starts_with('\t')) && !lines.is_empty() {
            if let Some(last) = lines.last_mut() {
                last.push_str(&line[1..]);
            }
            continue;
        }
        lines.push(line.to_string());
    }
    lines
}

/// Parse one or more vCards. Cards without a usable address are dropped.
pub fn parse_vcf(text: &str) -> Vec<VcfCard> {
    let mut cards: Vec<VcfCard> = Vec::new();
    let mut current: Option<VcfCard> = None;
    let mut in_card = false;

    for line in unfold(text) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let upper = trimmed.to_ascii_uppercase();
        if upper == "BEGIN:VCARD" {
            in_card = true;
            current = Some(VcfCard::default());
            continue;
        }
        if upper == "END:VCARD" {
            if let Some(card) = current.take() {
                let email = normalize_email(&card.email);
                if !email.is_empty() && email.contains('@') {
                    cards.push(VcfCard {
                        email,
                        name: card.name.trim().to_string(),
                        group: card.group.trim().to_string(),
                        note: card.note.trim().to_string(),
                    });
                }
            }
            in_card = false;
            continue;
        }
        if !in_card {
            continue;
        }
        let Some((name, value)) = split_property(trimmed) else {
            continue;
        };
        let Some(card) = current.as_mut() else {
            continue;
        };
        let decoded = unescape_value(&value);
        match name.as_str() {
            // FN is the display form; N is a structured fallback ("姓;名;;;").
            "FN" if card.name.is_empty() => card.name = decoded,
            "N" if card.name.is_empty() => {
                let parts: Vec<&str> = decoded.split(';').collect();
                let joined = parts
                    .iter()
                    .filter(|p| !p.trim().is_empty())
                    .copied()
                    .collect::<Vec<_>>()
                    .join(" ");
                if !joined.is_empty() {
                    card.name = joined;
                }
            }
            "EMAIL" if card.email.is_empty() => card.email = decoded,
            "CATEGORIES" if card.group.is_empty() => {
                card.group = decoded
                    .split(',')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .to_string();
            }
            "NOTE" if card.note.is_empty() => card.note = decoded,
            _ => {}
        }
    }
    cards
}

/// Merge a vCard file into the address book.
///
/// Existing addresses are updated in place (only the fields the card actually
/// carries), new ones are created in the card's group. Returns `(created,
/// updated, skipped)` so the UI can say what happened.
pub fn import_vcf(store: &Store, text: &str) -> Result<(usize, usize, usize), String> {
    let cards = parse_vcf(text);
    if cards.is_empty() {
        return Err("没有解析到任何联系人（需要 BEGIN:VCARD / FN / EMAIL 结构）".into());
    }
    let mut created = 0usize;
    let mut updated = 0usize;
    let mut skipped = 0usize;
    for card in cards {
        let existing = store.contact_by_email(&card.email);
        let group = if card.group.is_empty() {
            crate::model::default_group()
        } else {
            card.group.clone()
        };
        match upsert(
            store,
            &card.email,
            &card.name,
            Some(&group),
            Some(&card.note),
            None,
        ) {
            Ok(_) if existing.is_some() => updated += 1,
            Ok(_) => created += 1,
            Err(err) => {
                crate::trace::log(&format!("contacts | 导入 {} 失败: {err}", card.email));
                skipped += 1;
            }
        }
    }
    Ok((created, updated, skipped))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contact(email: &str, name: &str, group: &str) -> Contact {
        Contact {
            id: "1".into(),
            email: email.into(),
            display_name: name.into(),
            group_name: group.into(),
            note: String::new(),
            is_vip: Contact::vip_for_group(group),
            interaction_count: 0,
            updated_at: 0,
        }
    }

    #[test]
    fn export_then_parse_round_trips() {
        let rows = vec![
            contact("a@x.com", "张三", "家人"),
            contact("b@x.com", "李四; 备注, 逗号", "工作"),
        ];
        let text = export_vcf(&rows);
        assert!(text.contains("BEGIN:VCARD"));
        assert!(text.contains("CATEGORIES:家人"));
        let cards = parse_vcf(&text);
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].email, "a@x.com");
        assert_eq!(cards[0].name, "张三");
        assert_eq!(cards[0].group, "家人");
        assert_eq!(cards[1].name, "李四; 备注, 逗号");
    }

    #[test]
    fn parse_handles_folding_params_and_escapes() {
        let text = "BEGIN:VCARD\r\nVERSION:3.0\r\nFN:王\r\n 小明\r\nitem1.EMAIL;TYPE=INTERNET:Wang@Corp.COM\r\nCATEGORIES:工作,同事\r\nNOTE:第一行\\n第二行\\,结束\r\nEND:VCARD\r\n";
        let cards = parse_vcf(text);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].name, "王小明");
        assert_eq!(cards[0].email, "wang@corp.com");
        assert_eq!(cards[0].group, "工作");
        assert_eq!(cards[0].note, "第一行\n第二行,结束");
    }

    #[test]
    fn cards_without_email_are_skipped() {
        let cards = parse_vcf("BEGIN:VCARD\r\nFN:无名\r\nEND:VCARD\r\n");
        assert!(cards.is_empty());
    }

    #[test]
    fn name_falls_back_to_structured_n_field() {
        let cards = parse_vcf("BEGIN:VCARD\r\nN:张;三;;;\r\nEMAIL:z@x.com\r\nEND:VCARD\r\n");
        assert_eq!(cards[0].name, "张 三");
    }

    #[test]
    fn vip_follows_the_group() {
        assert!(Contact::vip_for_group("家人"));
        assert!(Contact::vip_for_group("重要VIP"));
        assert!(!Contact::vip_for_group("工作"));
        assert!(!Contact::vip_for_group("默认"));
    }

    /* ------------------------------------------------------------ suggest */

    fn temp_store() -> Store {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-suggest-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default()
        ));
        Store::open(dir)
    }

    fn put_contact(store: &Store, email: &str, name: &str, group: &str, count: i64) -> Contact {
        let row = Contact {
            id: store.next_contact_id(),
            email: email.into(),
            display_name: name.into(),
            group_name: group.into(),
            note: String::new(),
            is_vip: Contact::vip_for_group(group),
            interaction_count: count,
            updated_at: 0,
        };
        store.contacts.put(row.clone()).expect("write contact");
        row
    }

    fn put_mail(
        store: &Store,
        uid: u32,
        from: (&str, &str),
        to: &[(&str, &str)],
        role: &str,
        mailbox: &str,
    ) {
        store
            .messages
            .put(Message {
                id: format!("a::{mailbox}::{uid}"),
                account_id: "a".into(),
                mailbox: mailbox.into(),
                uid,
                message_id: String::new(),
                in_reply_to: None,
                references: vec![],
                from: Address {
                    name: from.0.into(),
                    email: from.1.into(),
                },
                to: to
                    .iter()
                    .map(|(name, email)| Address {
                        name: (*name).into(),
                        email: (*email).into(),
                    })
                    .collect(),
                cc: vec![],
                bcc: vec![],
                reply_to: None,
                subject: "s".into(),
                date: "2026-12-01T00:00:00Z".into(),
                snippet: String::new(),
                text: String::new(),
                html: None,
                flags: crate::model::Flags::default(),
                size: 1,
                attachments: vec![],
                labels: vec![],
                snooze_until: None,
                folder_role: role.into(),
                local_move_at: None,
                flags_updated_at: None,
                flagged_updated_at: None,
                remote_id: String::new(),
                change_key: String::new(),
                ews_body_pending: false,
                imap_body_pending: false,
                priority: crate::classifier::NORMAL,
                priority_source: "auto".into(),
                bulk_hint: false,
                otp: String::new(),
                list_unsubscribe: String::new(),
                list_unsubscribe_post: false,
            })
            .expect("write message");
    }

    fn emails(rows: &[Suggestion]) -> Vec<String> {
        rows.iter().map(|r| r.email.clone()).collect()
    }

    #[test]
    fn only_the_fragment_being_typed_is_matched() {
        let store = temp_store();
        put_contact(&store, "priya@acme.io", "Priya Raman", "工作", 2);
        put_contact(&store, "adam@acme.io", "Adam West", "工作", 1);

        // A whole line arrives; only the last comma-separated piece counts.
        let rows = suggest(&store, "adam@acme.io, pri", SUGGEST_LIMIT);
        assert_eq!(emails(&rows), vec!["priya@acme.io"]);
        // The Chinese comma is just as common in a composed header.
        let rows = suggest(&store, "adam@acme.io，Pri", SUGGEST_LIMIT);
        assert_eq!(emails(&rows), vec!["priya@acme.io"]);
    }

    #[test]
    fn contacts_outrank_correspondence_and_vips_outrank_contacts() {
        let store = temp_store();
        put_contact(&store, "normal@acme.io", "Normal Person", "工作", 9);
        put_contact(&store, "vip@acme.io", "Very Important", "家人", 0);
        put_mail(
            &store,
            1,
            ("me@acme.io", "me@acme.io"),
            &[("Sent To", "sent@acme.io")],
            "sent",
            "Sent Items",
        );
        put_mail(
            &store,
            2,
            ("Received From", "recv@acme.io"),
            &[("Me", "me@acme.io")],
            "inbox",
            "INBOX",
        );

        let rows = suggest(&store, "acme.io", SUGGEST_LIMIT);
        assert_eq!(
            emails(&rows),
            vec![
                "vip@acme.io",
                "normal@acme.io",
                "sent@acme.io",
                "recv@acme.io"
            ]
        );
        assert_eq!(rows[0].source, "contact");
        assert_eq!(rows[3].source, "received");
        assert_eq!(rows[0].group, "家人");
    }

    #[test]
    fn one_address_appears_once_with_the_stronger_source() {
        let store = temp_store();
        put_contact(&store, "ada@acme.io", "Ada Lovelace", "工作", 4);
        put_mail(
            &store,
            1,
            ("Me", "me@acme.io"),
            &[("Ada", "Ada@Acme.IO")],
            "sent",
            "Sent Items",
        );
        put_mail(
            &store,
            2,
            ("Ada", "ada@acme.io"),
            &[("Me", "me@acme.io")],
            "inbox",
            "INBOX",
        );

        let rows = suggest(&store, "ada", SUGGEST_LIMIT);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source, "contact");
        assert_eq!(rows[0].display_name, "Ada Lovelace");
    }

    #[test]
    fn machine_senders_stay_hidden_until_typed_out() {
        let store = temp_store();
        put_mail(
            &store,
            1,
            ("No Reply", "noreply@acme.io"),
            &[("Me", "me@acme.io")],
            "inbox",
            "INBOX",
        );
        put_mail(
            &store,
            2,
            ("Real", "real@acme.io"),
            &[("Me", "me@acme.io")],
            "inbox",
            "INBOX",
        );

        let rows = suggest(&store, "acme.io", SUGGEST_LIMIT);
        assert_eq!(emails(&rows), vec!["real@acme.io"]);

        // Typing the local part means the user wants it after all.
        let rows = suggest(&store, "norep", SUGGEST_LIMIT);
        assert_eq!(emails(&rows), vec!["noreply@acme.io"]);
    }

    #[test]
    fn junk_and_trash_senders_are_not_suggested() {
        let store = temp_store();
        put_mail(
            &store,
            1,
            ("Spammer", "spam@acme.io"),
            &[("Me", "me@acme.io")],
            "spam",
            "Junk",
        );
        put_mail(
            &store,
            2,
            ("Deleted", "gone@acme.io"),
            &[("Me", "me@acme.io")],
            "trash",
            "Trash",
        );
        put_mail(
            &store,
            3,
            ("Draft", "draft@acme.io"),
            &[("Me", "me@acme.io")],
            "drafts",
            "Drafts",
        );

        assert!(suggest(&store, "acme.io", SUGGEST_LIMIT).is_empty());
    }

    #[test]
    fn the_cap_is_respected_and_empty_input_offers_nothing() {
        let store = temp_store();
        for i in 0..10 {
            put_contact(&store, &format!("person{i}@acme.io"), "Person", "工作", 0);
        }
        assert_eq!(suggest(&store, "acme.io", 3).len(), 3);
        assert!(suggest(&store, "", SUGGEST_LIMIT).is_empty());
        assert!(suggest(&store, "   ", SUGGEST_LIMIT).is_empty());
    }
}
