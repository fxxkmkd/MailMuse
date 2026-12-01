//! Adaptive priority scoring: contacts first, rules second, Bayes last.
//!
//! Every message that lands in the store gets a `priority` in `{0, 1, 2}` plus
//! the `priority_source` that produced it. The order below is deliberate and
//! must not be reordered — each step exists because the one after it is worse
//! at that particular decision:
//!
//! 1. **服务器垃圾箱** — if the server already filed it under junk, no local
//!    heuristic gets a vote. This is the only rule a contact cannot override.
//! 2. **联系人** — a VIP (家人 / 重要VIP) is important, always. Anyone else in
//!    the address book is at least normal: mail from someone you know is never
//!    spam, even when it looks like a newsletter.
//! 3. **强先验规则** — OTP / 账单 / 回复 threads are important; bulk headers
//!    are low. These are cheap and wrong too rarely to leave to statistics.
//! 4. **朴素贝叶斯** — only for strangers with no strong signal. Laplace
//!    smoothing keeps a token seen twice from ever reaching probability 0 or 1,
//!    and the model abstains until it has ten labelled samples.
//!
//! Nothing here touches disk: [`Engine`] is a snapshot built per batch, so a
//! sync never pays for a fresh read per message.

use std::collections::HashMap;

use crate::model::{BayesMeta, BayesToken, Contact, Message};
use crate::store::Store;

pub const LOW: i64 = 0;
pub const NORMAL: i64 = 1;
pub const HIGH: i64 = 2;

/// Subjects that mean "deal with me now". Matched case-insensitively.
const IMPORTANT_TERMS: [&str; 8] = [
    "验证码",
    "verification code",
    "otp",
    "异地登录",
    "账单",
    "发票",
    "re:",
    "回复:",
];

/// Sender local-parts that are almost always machine mail when we have no
/// training data to say otherwise.
const NOREPLY_HINTS: [&str; 3] = ["noreply", "no-reply", "newsletter"];

/// Below this many labelled messages the model abstains.
const SAMPLE_GATE: i64 = 10;

/// How many tokens of the subject + body excerpt feed the model.
const MAX_FEATURES: usize = 60;

/// Characters of body text considered.
const BODY_WINDOW: usize = 400;

/// Tokens used for one verdict: the most opinionated 15.
const TOP_TOKENS: usize = 15;

/* ---------------------------------------------------------------- tokenizer */

fn is_han(c: char) -> bool {
    matches!(c as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF)
}

/// Split text into lowercase ASCII words and Chinese **2-grams**.
///
/// English is split on anything that is not alphanumeric; Chinese has no word
/// boundaries, so a sliding window of two characters is the standard cheap
/// approximation ("发票" and "票已" both carry signal). Runs shorter than two
/// characters carry none, which is why single ASCII letters and lone Han
/// characters are dropped.
pub fn tokenize(text: &str) -> Vec<String> {
    fn flush_ascii(buf: &mut String, out: &mut Vec<String>) {
        if buf.chars().count() >= 2 {
            out.push(std::mem::take(buf));
        } else {
            buf.clear();
        }
    }
    fn flush_han(buf: &mut Vec<char>, out: &mut Vec<String>) {
        if buf.len() >= 2 {
            for pair in buf.windows(2) {
                out.push(pair.iter().collect::<String>());
            }
        }
        buf.clear();
    }

    let mut out: Vec<String> = Vec::new();
    let mut ascii = String::new();
    let mut han: Vec<char> = Vec::new();

    for ch in text.chars() {
        if is_han(ch) {
            flush_ascii(&mut ascii, &mut out);
            han.push(ch);
        } else if ch.is_ascii_alphanumeric() {
            flush_han(&mut han, &mut out);
            ascii.push(ch.to_ascii_lowercase());
        } else {
            flush_ascii(&mut ascii, &mut out);
            flush_han(&mut han, &mut out);
        }
    }
    flush_ascii(&mut ascii, &mut out);
    flush_han(&mut han, &mut out);
    out
}

/// Take the first `n` characters, never splitting a UTF-8 sequence.
fn window(text: &str, n: usize) -> &str {
    match text.char_indices().nth(n) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

fn domain_of(email: &str) -> String {
    email
        .rsplit_once('@')
        .map(|(_, d)| d.to_string())
        .unwrap_or_default()
}

/// The feature vector for one message: sender identity, a bulk-header marker,
/// and up to [`MAX_FEATURES`] unique tokens of subject + body excerpt.
pub fn features(from_email: &str, subject: &str, body: &str, bulk_hint: bool) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let email = crate::contacts::normalize_email(from_email);
    if !email.is_empty() {
        out.push(format!("from:{email}"));
        let domain = domain_of(&email);
        if !domain.is_empty() {
            out.push(format!("domain:{domain}"));
        }
    }
    if bulk_hint {
        out.push("hdr:bulk".to_string());
    }

    let text = format!("{subject} {}", window(body, BODY_WINDOW));
    let mut seen: std::collections::HashSet<String> = out.iter().cloned().collect();
    let mut tokens = 0usize;
    for token in tokenize(&text) {
        if tokens >= MAX_FEATURES {
            break;
        }
        if seen.insert(token.clone()) {
            out.push(token);
            tokens += 1;
        }
    }
    out
}

/* -------------------------------------------------------------------- bayes */

/// Laplace-smoothed spam model over [`features`].
#[derive(Debug, Default, Clone)]
pub struct BayesModel {
    tokens: HashMap<String, (i64, i64)>,
    pub total_spam: i64,
    pub total_ham: i64,
}

impl BayesModel {
    pub fn from_rows(tokens: Vec<BayesToken>, meta: Vec<BayesMeta>) -> Self {
        let mut model = BayesModel::default();
        for row in tokens {
            if row.id.is_empty() {
                continue;
            }
            model.tokens.insert(row.id, (row.spam_count, row.ham_count));
        }
        for row in meta {
            match row.id.as_str() {
                "total_spam" => model.total_spam = row.value,
                "total_ham" => model.total_ham = row.value,
                _ => {}
            }
        }
        model
    }

    pub fn samples(&self) -> i64 {
        self.total_spam + self.total_ham
    }

    /// `P(token | spam)` with Laplace smoothing (+1 over two outcomes), so a
    /// token seen in ten hams and zero spams reads 1/12, never 0.
    pub fn token_probability(&self, token: &str) -> f64 {
        match self.tokens.get(token) {
            Some((spam, ham)) => {
                let spam = *spam as f64;
                let ham = *ham as f64;
                (spam + 1.0) / (spam + ham + 2.0)
            }
            None => 0.5,
        }
    }

    /// Probability the message is spam, or `None` when the model has too few
    /// samples or none of the features were ever seen.
    ///
    /// The product-of-odds form is the standard naive-Bayes shortcut: summing
    /// `log(p / (1 - p))` over the most opinionated tokens, then squashing with
    /// the logistic function, avoids multiplying a long chain of small floats.
    pub fn spam_probability(&self, feats: &[String]) -> Option<f64> {
        if self.samples() < SAMPLE_GATE {
            return None;
        }
        let mut scored: Vec<(f64, f64)> = feats
            .iter()
            .filter(|f| self.tokens.contains_key(*f))
            .map(|f| {
                let p = self.token_probability(f);
                ((p - 0.5).abs(), p)
            })
            .collect();
        if scored.is_empty() {
            return None;
        }
        scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(TOP_TOKENS);

        let log_odds: f64 = scored
            .iter()
            .map(|(_, p)| {
                let p = p.clamp(1e-6, 1.0 - 1e-6);
                (p / (1.0 - p)).ln()
            })
            .sum();
        Some(1.0 / (1.0 + (-log_odds).exp()))
    }
}

/// Fold one labelled message into the tallies. `spam = true` is the user
/// saying 标为垃圾; `false` is 标为重要.
pub fn train(store: &Store, feats: &[String], spam: bool) -> Result<(), String> {
    for token in feats {
        if token.is_empty() {
            continue;
        }
        let mut row = store.bayes_tokens.get(token).unwrap_or_else(|| BayesToken {
            id: token.clone(),
            spam_count: 0,
            ham_count: 0,
        });
        if spam {
            row.spam_count += 1;
        } else {
            row.ham_count += 1;
        }
        store
            .bayes_tokens
            .put(row)
            .map_err(|e| format!("写贝叶斯词表失败: {e}"))?;
    }

    let key = if spam { "total_spam" } else { "total_ham" };
    let mut meta = store.bayes_meta.get(key).unwrap_or_else(|| BayesMeta {
        id: key.to_string(),
        value: 0,
    });
    meta.value += 1;
    store
        .bayes_meta
        .put(meta)
        .map_err(|e| format!("写贝叶斯计数失败: {e}"))?;
    Ok(())
}

/* ------------------------------------------------------------------ engine */

/// A folder the server itself considers junk.
///
/// `role` covers the mapped system folders (`spam` for IMAP `\Junk` and EWS
/// `junkemail`); the name check catches custom IMAP folders that were never
/// mapped to a role.
pub fn is_junk_folder(role: &str, mailbox: &str) -> bool {
    if role.eq_ignore_ascii_case("spam") {
        return true;
    }
    let name = mailbox.to_lowercase();
    ["junk", "spam", "垃圾邮件", "垃圾箱"]
        .iter()
        .any(|marker| name.contains(marker))
}

fn hits_important(subject: &str) -> bool {
    let lowered = subject.to_lowercase();
    IMPORTANT_TERMS.iter().any(|term| lowered.contains(term))
}

fn looks_machine_generated(email: &str) -> bool {
    let lowered = email.to_lowercase();
    NOREPLY_HINTS.iter().any(|marker| lowered.contains(marker))
}

/// Everything [`priority_for`] needs, loaded once per batch.
pub struct Engine {
    contacts: HashMap<String, Contact>,
    bayes: BayesModel,
}

impl Engine {
    pub fn load(store: &Store) -> Self {
        Engine {
            contacts: store.contact_index(),
            bayes: BayesModel::from_rows(store.bayes_tokens.all(), store.bayes_meta.all()),
        }
    }

    /// Test-only seam: production always reaches an `Engine` through [`load`],
    /// and a constructor the shipped binary never calls would be dead code.
    #[cfg(test)]
    pub fn from_parts(contacts: HashMap<String, Contact>, bayes: BayesModel) -> Self {
        Engine { contacts, bayes }
    }

    pub fn priority_for(
        &self,
        from_email: &str,
        subject: &str,
        body: &str,
        bulk_hint: bool,
        junk_folder: bool,
    ) -> i64 {
        // 1. The server already decided.
        if junk_folder {
            return LOW;
        }

        let email = crate::contacts::normalize_email(from_email);
        let contact = self.contacts.get(&email);
        // 2. Someone in the address book.
        if let Some(person) = contact {
            if person.is_vip {
                return HIGH;
            }
        }

        // 3. Hard rules.
        if hits_important(subject) {
            return HIGH;
        }
        if bulk_hint && contact.is_none() {
            return LOW;
        }

        // 4. Statistics, then the weakest fallback.
        let feats = features(&email, subject, body, bulk_hint);
        let probability = self.bayes.spam_probability(&feats);
        let score = match probability {
            Some(p) if p < 0.25 => HIGH,
            Some(p) if p > 0.75 => LOW,
            Some(_) => NORMAL,
            None => {
                if looks_machine_generated(&email) {
                    LOW
                } else {
                    NORMAL
                }
            }
        };
        // A known sender is never spam, however newsletter-shaped the body is.
        if contact.is_some() {
            score.max(NORMAL)
        } else {
            score
        }
    }
}

/// The feature vector for a stored row — the same one ingest used, so manual
/// feedback trains exactly the tokens that would have decided the row.
pub fn features_for_message(message: &Message) -> Vec<String> {
    features(
        &message.from.email,
        &message.subject,
        &message.text,
        message.bulk_hint,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Contact;

    fn contact(email: &str, group: &str, vip: bool) -> Contact {
        Contact {
            id: "1".into(),
            email: email.into(),
            display_name: String::new(),
            group_name: group.into(),
            note: String::new(),
            is_vip: vip,
            interaction_count: 0,
            updated_at: 0,
        }
    }

    fn engine(contacts: Vec<Contact>) -> Engine {
        Engine::from_parts(
            contacts.into_iter().map(|c| (c.email.clone(), c)).collect(),
            BayesModel::default(),
        )
    }

    #[test]
    fn chinese_splits_into_two_char_windows() {
        assert_eq!(tokenize("发票已开"), vec!["发票", "票已", "已开"]);
        // A single Han character cannot form a window.
        assert!(tokenize("好").is_empty());
    }

    #[test]
    fn ascii_words_lowercase_and_drop_single_letters() {
        assert_eq!(tokenize("Hello, WORLD! a b2"), vec!["hello", "world", "b2"]);
    }

    #[test]
    fn mixed_scripts_do_not_merge_tokens() {
        let tokens = tokenize("账单invoice2024");
        assert!(tokens.contains(&"账单".to_string()));
        assert!(tokens.contains(&"invoice2024".to_string()));
    }

    #[test]
    fn features_cap_tokens_and_dedupe() {
        let body = "invoice invoice invoice ".repeat(80);
        let feats = features("A@B.com", "invoice", &body, true);
        assert!(feats.contains(&"from:a@b.com".to_string()));
        assert!(feats.contains(&"domain:b.com".to_string()));
        assert!(feats.contains(&"hdr:bulk".to_string()));
        let tokens = feats
            .iter()
            .filter(|f| {
                !f.starts_with("from:") && !f.starts_with("domain:") && !f.starts_with("hdr:")
            })
            .count();
        assert!(tokens <= MAX_FEATURES);
        assert_eq!(feats.iter().filter(|f| *f == "invoice").count(), 1);
    }

    #[test]
    fn junk_folder_outranks_everything() {
        let vip = vec![contact("boss@corp.com", "重要VIP", true)];
        assert_eq!(
            engine(vip).priority_for("boss@corp.com", "验证码", "", false, true),
            LOW
        );
    }

    #[test]
    fn vip_is_important_even_for_bulk_mail() {
        let vip = vec![contact("boss@corp.com", "重要VIP", true)];
        assert_eq!(
            engine(vip).priority_for("boss@corp.com", "newsletter", "", true, false),
            HIGH
        );
    }

    #[test]
    fn known_sender_is_never_low() {
        let known = vec![contact("friend@x.com", "默认", false)];
        assert_eq!(
            engine(known).priority_for("friend@x.com", "weekly digest", "", true, false),
            NORMAL
        );
    }

    #[test]
    fn important_subject_beats_bulk_header() {
        assert_eq!(
            engine(vec![]).priority_for("a@b.com", "Re: 账单确认", "", false, false),
            HIGH
        );
        assert_eq!(
            engine(vec![]).priority_for("a@b.com", "sale", "", true, false),
            LOW
        );
    }

    #[test]
    fn no_samples_falls_back_to_sender_heuristics() {
        assert_eq!(
            engine(vec![]).priority_for("noreply@shop.com", "sale", "", false, false),
            LOW
        );
        assert_eq!(
            engine(vec![]).priority_for("alice@shop.com", "hi", "", false, false),
            NORMAL
        );
    }

    #[test]
    fn laplace_never_reaches_zero_or_one() {
        let model = BayesModel::from_rows(
            vec![BayesToken {
                id: "免费".into(),
                spam_count: 40,
                ham_count: 0,
            }],
            vec![
                BayesMeta {
                    id: "total_spam".into(),
                    value: 40,
                },
                BayesMeta {
                    id: "total_ham".into(),
                    value: 0,
                },
            ],
        );
        let p = model.token_probability("免费");
        assert!((0.9..1.0).contains(&p));
        assert_eq!(model.token_probability("没见过的词"), 0.5);
    }

    #[test]
    fn ten_samples_are_enough_to_move_the_verdict() {
        let mut tokens = Vec::new();
        let mut spam = 0;
        let mut ham = 0;
        for i in 0..30 {
            let token = format!("promo{i}");
            tokens.push(BayesToken {
                id: token,
                spam_count: 6,
                ham_count: 0,
            });
            spam += 6;
            if i == 0 {
                tokens.push(BayesToken {
                    id: "invoice".into(),
                    spam_count: 0,
                    ham_count: 9,
                });
                ham += 9;
            }
        }
        let model = BayesModel::from_rows(
            tokens,
            vec![
                BayesMeta {
                    id: "total_spam".into(),
                    value: spam,
                },
                BayesMeta {
                    id: "total_ham".into(),
                    value: ham,
                },
            ],
        );
        let engine = Engine::from_parts(HashMap::new(), model);
        assert_eq!(
            engine.priority_for("x@y.com", "promo0 大促销", "promo1", false, false),
            LOW
        );
        assert_eq!(
            engine.priority_for("x@y.com", "invoice", "invoice", false, false),
            HIGH
        );
    }

    #[test]
    fn model_abstains_below_ten_samples() {
        let model = BayesModel::from_rows(
            vec![BayesToken {
                id: "promo".into(),
                spam_count: 5,
                ham_count: 0,
            }],
            vec![BayesMeta {
                id: "total_spam".into(),
                value: 5,
            }],
        );
        assert_eq!(model.samples(), 5);
        assert_eq!(model.spam_probability(&["promo".to_string()]), None);
    }
}
