//! Gmail-style search syntax, evaluated locally.
//!
//! `from:ada subject:invoice has:attachment is:unread after:2024-01-01 q3`
//!
//! The point is speed and privacy: most searches never touch the model, and the
//! parsed structure doubles as a filter the AI search can reuse.

use time::{Date, Duration, OffsetDateTime};

use crate::model::Message;

#[derive(Debug, Default, Clone)]
pub struct SearchQuery {
    pub text: Vec<String>,
    pub from: Vec<String>,
    pub to: Vec<String>,
    pub subject: Vec<String>,
    pub has_attachment: bool,
    pub unread: Option<bool>,
    pub starred: bool,
    pub after: Option<Date>,
    pub before: Option<Date>,
    pub folder: Option<String>,
    pub label: Vec<String>,
    pub larger_than: Option<u64>,
}

impl SearchQuery {
    pub fn parse(raw: &str) -> Self {
        let mut q = SearchQuery::default();
        for token in split_tokens(raw) {
            let (key, value) = match token.split_once(':') {
                Some((k, v)) => (k.to_ascii_lowercase(), v.trim().to_string()),
                None => {
                    q.text.push(token.to_ascii_lowercase());
                    continue;
                }
            };
            if value.is_empty() {
                q.text.push(token.to_ascii_lowercase());
                continue;
            }
            match key.as_str() {
                "from" => q.from.push(value.to_ascii_lowercase()),
                "to" | "recipient" => q.to.push(value.to_ascii_lowercase()),
                "subject" => q.subject.push(value.to_ascii_lowercase()),
                "has" => {
                    if value.eq_ignore_ascii_case("attachment") {
                        q.has_attachment = true;
                    }
                }
                "is" => match value.to_ascii_lowercase().as_str() {
                    "unread" => q.unread = Some(true),
                    "read" => q.unread = Some(false),
                    "starred" => q.starred = true,
                    _ => q.text.push(value.to_ascii_lowercase()),
                },
                "after" | "newer_than" => q.after = parse_date(&value),
                "before" | "older_than" => q.before = parse_date(&value),
                "in" | "folder" => q.folder = Some(value),
                "label" => q.label.push(value),
                "larger" => q.larger_than = parse_size(&value),
                _ => q.text.push(token.to_ascii_lowercase()),
            }
        }
        q
    }

    pub fn matches(&self, m: &Message) -> bool {
        if self.has_attachment && m.attachments.is_empty() {
            return false;
        }
        if let Some(unread) = self.unread {
            if unread == m.flags.seen {
                return false;
            }
        }
        if self.starred && !m.flags.flagged {
            return false;
        }
        if let Some(min) = self.larger_than {
            if m.size < min {
                return false;
            }
        }
        if let Some(folder) = &self.folder {
            let f = folder.to_ascii_lowercase();
            if !(m.mailbox.to_ascii_lowercase().contains(&f) || m.folder_role == f) {
                return false;
            }
        }
        if !self.label.is_empty() {
            let labels: Vec<String> = m.labels.iter().map(|l| l.to_ascii_lowercase()).collect();
            if !self
                .label
                .iter()
                .all(|l| labels.contains(&l.to_ascii_lowercase()))
            {
                return false;
            }
        }

        let date = OffsetDateTime::parse(&m.date, &time::format_description::well_known::Rfc3339)
            .map(|d| d.to_offset(time::UtcOffset::UTC).date())
            .ok();
        if let (Some(after), Some(date)) = (self.after, date) {
            if date < after {
                return false;
            }
        }
        if let (Some(before), Some(date)) = (self.before, date) {
            if date > before {
                return false;
            }
        }

        let from_blob = format!("{} {}", m.from.name, m.from.email).to_ascii_lowercase();
        if !self.from.is_empty() && !self.from.iter().all(|f| from_blob.contains(f)) {
            return false;
        }

        let to_blob =
            m.to.iter()
                .chain(m.cc.iter())
                .map(|a| format!("{} {}", a.name, a.email))
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
        if !self.to.is_empty() && !self.to.iter().all(|t| to_blob.contains(t)) {
            return false;
        }

        let subject = m.subject.to_ascii_lowercase();
        if !self.subject.is_empty() && !self.subject.iter().all(|s| subject.contains(s)) {
            return false;
        }

        if !self.text.is_empty() {
            let haystack = format!("{} {} {}", subject, from_blob, m.text.to_ascii_lowercase());
            if !self.text.iter().all(|t| haystack.contains(t)) {
                return false;
            }
        }
        true
    }
}

fn split_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    for c in raw.chars() {
        match c {
            '"' => in_quotes = !in_quotes,
            c if c.is_whitespace() && !in_quotes => {
                if !current.is_empty() {
                    out.push(std::mem::take(&mut current));
                }
            }
            c => current.push(c),
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn parse_date(value: &str) -> Option<Date> {
    let v = value.trim();
    // relative: 7d / 3m / 1y
    let (num, unit) = v.split_at(v.len().saturating_sub(1));
    if let (Ok(n), "d" | "m" | "y") = (num.parse::<i64>(), unit) {
        let days = match unit {
            "d" => n,
            "m" => n * 30,
            _ => n * 365,
        };
        return Some((OffsetDateTime::now_utc() - Duration::days(days)).date());
    }
    for fmt in ["%Y-%m-%d", "%Y/%m/%d", "%Y.%m.%d", "%m/%d/%Y"] {
        let fmt = match fmt {
            "%Y-%m-%d" => "[year]-[month]-[day]",
            "%Y/%m/%d" => "[year]/[month]/[day]",
            "%Y.%m.%d" => "[year].[month].[day]",
            _ => "[month]/[day]/[year]",
        };
        let description = time::format_description::parse(fmt).ok()?;
        if let Ok(d) = Date::parse(v, &description) {
            return Some(d);
        }
    }
    None
}

fn parse_size(value: &str) -> Option<u64> {
    let v = value.trim().to_ascii_lowercase();
    let (num, mult) = if let Some(n) = v.strip_suffix("mb") {
        (n, 1024 * 1024)
    } else if let Some(n) = v.strip_suffix("kb") {
        (n, 1024)
    } else {
        (v.as_str(), 1)
    };
    num.trim()
        .parse::<f64>()
        .ok()
        .map(|n| (n * mult as f64) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Address, Flags};

    fn msg(from: &str, subject: &str, body: &str) -> Message {
        Message {
            id: "m1".into(),
            account_id: "a".into(),
            mailbox: "INBOX".into(),
            uid: 1,
            message_id: "<x@y>".into(),
            in_reply_to: None,
            references: vec![],
            from: Address {
                name: "Ada".into(),
                email: from.into(),
            },
            to: vec![],
            cc: vec![],
            bcc: vec![],
            reply_to: None,
            subject: subject.into(),
            date: crate::util::now_iso(),
            snippet: String::new(),
            text: body.into(),
            html: None,
            flags: Flags {
                seen: true,
                ..Default::default()
            },
            size: 2_000_000,
            attachments: vec![],
            labels: vec![],
            snooze_until: None,
            folder_role: "inbox".into(),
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
        }
    }

    #[test]
    fn operators_filter_correctly() {
        let m = msg("ada@example.com", "Q3 invoice", "please pay");
        assert!(SearchQuery::parse("from:ada invoice").matches(&m));
        assert!(!SearchQuery::parse("from:bob").matches(&m));
        assert!(SearchQuery::parse("larger:1mb").matches(&m));
        assert!(!SearchQuery::parse("has:attachment").matches(&m));
        assert!(SearchQuery::parse("is:read").matches(&m));
        assert!(!SearchQuery::parse("is:unread").matches(&m));
    }

    #[test]
    fn quoted_phrases_stay_together() {
        let q = SearchQuery::parse("subject:\"quarterly plan\"");
        assert_eq!(q.subject, vec!["quarterly plan".to_string()]);
    }
}
