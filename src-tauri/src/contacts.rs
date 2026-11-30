//! Local address book: normalisation, upsert rules, vCard import/export.
//!
//! Rows live in `contacts.jsonl` (see [`crate::store`]) and are keyed by the
//! normalised address, so "Zhao@Corp.com " and "zhao@corp.com" are one person.
//! Everything here is pure Rust — the vCard reader/writer folds lines, handles
//! parameters (`EMAIL;TYPE=INTERNET:`) and the handful of escapes that matter
//! (`\\`, `\;`, `\,`, `\n`); no third-party parser is involved.

use crate::model::{Address, Contact};
use crate::store::Store;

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

    store.contacts.put(row.clone()).map_err(|e| format!("保存联系人失败: {e}"))?;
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
    store.contacts.delete(id).map_err(|e| format!("删除联系人失败: {e}"))
}

/// Address-book rows, filtered then ordered by "who matters most":
/// VIP → interactions → recency.
pub fn list(store: &Store, query: Option<&str>, group: Option<&str>) -> Vec<Contact> {
    let needle = query.unwrap_or("").trim().to_lowercase();
    let group = group.map(str::trim).filter(|g| !g.is_empty() && *g != "全部");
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
        out.push_str(&format!("EMAIL;TYPE=INTERNET:{}\r\n", escape_value(&contact.email)));
        out.push_str(&format!("CATEGORIES:{}\r\n", escape_value(&contact.group_name)));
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
    let name = head.split(';').next().unwrap_or(head).trim().to_ascii_uppercase();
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
                let joined = parts.iter().filter(|p| !p.trim().is_empty()).copied().collect::<Vec<_>>().join(" ");
                if !joined.is_empty() {
                    card.name = joined;
                }
            }
            "EMAIL" if card.email.is_empty() => card.email = decoded,
            "CATEGORIES" if card.group.is_empty() => {
                card.group = decoded.split(',').next().unwrap_or_default().trim().to_string();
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
}
