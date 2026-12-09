//! Conversation grouping.
//!
//! Servers disagree about threading (Gmail has X-GM-THRID, Exchange has its own
//! conversation ids, plain IMAP has nothing), so we rebuild threads from
//! `Message-ID` / `In-Reply-To` / `References` and fall back to the normalised
//! subject when headers are missing. Deterministic, no server-specific APIs.

use std::collections::HashMap;

use crate::model::{Address, Message, Thread};
use crate::util::normalize_subject;

pub fn group(messages: Vec<Message>) -> Vec<Thread> {
    if messages.is_empty() {
        return Vec::new();
    }

    let mut index: HashMap<(String, String), usize> = HashMap::new();
    for (i, m) in messages.iter().enumerate() {
        if let Some(mid) = clean_id(&m.message_id) {
            index.entry((m.account_id.clone(), mid)).or_insert(i);
        }
    }

    let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();
    for i in 0..messages.len() {
        let key = root_key(i, &messages, &index);
        buckets.entry(key).or_default().push(i);
    }

    let mut threads: Vec<Thread> = buckets
        .into_iter()
        .map(|(key, mut idxs)| {
            idxs.sort_by(|a, b| {
                messages[*a]
                    .date
                    .cmp(&messages[*b].date)
                    .then(messages[*a].uid.cmp(&messages[*b].uid))
            });
            let msgs: Vec<Message> = idxs.iter().map(|i| messages[*i].clone()).collect();
            build_thread(key, msgs)
        })
        .collect();

    threads.sort_by(|a, b| b.last_date.cmp(&a.last_date));
    threads
}

fn build_thread(key: String, msgs: Vec<Message>) -> Thread {
    let first = msgs.first().expect("non-empty by construction");
    let subject = if first.subject.is_empty() {
        msgs.iter()
            .map(|m| m.subject.clone())
            .find(|s| !s.is_empty())
            .unwrap_or_default()
    } else {
        first.subject.clone()
    };

    let mut participants: Vec<Address> = Vec::new();
    for m in &msgs {
        let candidates = std::iter::once(&m.from).chain(m.to.iter());
        for addr in candidates {
            if addr.email.is_empty() {
                continue;
            }
            if !participants
                .iter()
                .any(|p| p.email.eq_ignore_ascii_case(&addr.email))
            {
                participants.push(addr.clone());
            }
        }
    }
    // Whoever spoke last usually matters most in the list view.
    if let Some(last_from) = msgs.last().map(|m| m.from.clone()) {
        participants.sort_by_key(|p| !p.email.eq_ignore_ascii_case(&last_from.email));
    }

    let mut labels: Vec<String> = Vec::new();
    for m in &msgs {
        for l in &m.labels {
            if !labels.contains(l) {
                labels.push(l.clone());
            }
        }
    }

    Thread {
        id: key,
        account_id: first.account_id.clone(),
        subject,
        last_date: msgs.last().map(|m| m.date.clone()).unwrap_or_default(),
        unread: msgs.iter().any(|m| !m.flags.seen),
        starred: msgs.iter().any(|m| m.flags.flagged),
        has_attachments: msgs.iter().any(|m| !m.attachments.is_empty()),
        labels,
        folder_role: msgs
            .last()
            .map(|m| m.folder_role.clone())
            .unwrap_or_default(),
        participants,
        messages: msgs,
    }
}

/// Walk up the reply chain to the earliest message we actually have.
fn root_key(idx: usize, messages: &[Message], index: &HashMap<(String, String), usize>) -> String {
    let mut current = idx;
    for _ in 0..40 {
        let m = &messages[current];
        let parent = m
            .in_reply_to
            .as_ref()
            .and_then(|v| clean_id(v))
            .or_else(|| m.references.iter().rev().find_map(|r| clean_id(r)));
        match parent.and_then(|p| index.get(&(m.account_id.clone(), p)).copied()) {
            Some(next) if next != current => current = next,
            _ => break,
        }
    }
    let root = &messages[current];
    if let Some(mid) = clean_id(&root.message_id) {
        // Unified inboxes combine accounts. Message-IDs are not guaranteed to
        // be globally unique, so scope conversation identity to its account.
        return format!("{}::{mid}", root.account_id);
    }
    // No usable Message-ID: fall back to subject + month bucket so that unrelated
    // one-word subjects ("Hi") from different months do not collapse into one.
    format!(
        "{}::subj:{}:{}",
        root.account_id,
        normalize_subject(&root.subject),
        &root.date[..7.min(root.date.len())]
    )
}

fn clean_id(raw: &str) -> Option<String> {
    let trimmed = raw
        .trim()
        .trim_matches(|c| c == '<' || c == '>' || c == ' ');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Flags, Message};

    fn message(uid: u32, mid: &str, irt: Option<&str>, subject: &str) -> Message {
        Message {
            id: format!("m{uid}"),
            account_id: "a".into(),
            mailbox: "INBOX".into(),
            uid,
            message_id: mid.into(),
            in_reply_to: irt.map(str::to_string),
            references: vec![],
            from: Address {
                name: format!("u{uid}"),
                email: format!("u{uid}@x.com"),
            },
            to: vec![],
            cc: vec![],
            bcc: vec![],
            reply_to: None,
            subject: subject.into(),
            date: format!("2026-01-0{}T10:00:00Z", uid.clamp(1, 9)),
            snippet: String::new(),
            text: "body".into(),
            html: None,
            flags: Flags::default(),
            size: 10,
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
    fn reply_chains_collapse_into_one_thread() {
        let msgs = vec![
            message(1, "<a@x>", None, "Q3 plan"),
            message(2, "<b@x>", Some("<a@x>"), "Re: Q3 plan"),
            message(3, "<c@x>", Some("<b@x>"), "Re: Q3 plan"),
        ];
        let threads = group(msgs);
        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].messages.len(), 3);
    }

    #[test]
    fn separate_subjects_stay_separate() {
        let msgs = vec![
            message(1, "<a@x>", None, "Q3 plan"),
            message(2, "<b@x>", None, "Lunch"),
        ];
        assert_eq!(group(msgs).len(), 2);
    }

    #[test]
    fn same_message_id_in_two_accounts_never_merges_or_shares_thread_id() {
        let mut first = message(1, "<same@x>", None, "Invoice");
        let mut second = message(1, "<same@x>", None, "Invoice");
        first.account_id = "account-a".into();
        second.account_id = "account-b".into();
        let threads = group(vec![first, second]);
        assert_eq!(threads.len(), 2);
        assert_ne!(threads[0].id, threads[1].id);
        assert_eq!(threads.iter().map(|t| t.messages.len()).sum::<usize>(), 2);
    }
}
