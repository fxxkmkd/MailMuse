//! Small, dependency-free extractors shared by ingest and the reader.
//!
//! Three jobs live here because they all answer the same question — "what of
//! this message does the user actually need right now?" — and all three are
//! pure functions over a string, which is what makes them testable without a
//! store, a server or a webview.
//!
//! * [`otp`] finds a one-time code in the subject or the first paragraph.
//! * [`newest_part`] cuts the quoted history off a plain-text body.
//! * [`unsubscribe_targets`] reads a `List-Unsubscribe` header.
//!
//! Everything works on `char` vectors rather than byte slices: a 4-digit code
//! sitting next to 中文 must never hand the caller an index that is not a
//! character boundary.

/// Words that introduce a one-time code. Matched case-insensitively against
/// the subject and the first 400 characters of the body.
const OTP_TRIGGERS: [&str; 14] = [
    "验证码",
    "校验码",
    "动态码",
    "确认码",
    "verification code",
    "security code",
    "login code",
    "one-time code",
    "one time password",
    "passcode",
    "otp",
    "2fa code",
    "auth code",
    "验证代码",
];

/// How far after (or before) a trigger a code may sit.
const OTP_REACH: usize = 80;

/// Is `c` the start/continuation of a code token?
fn is_code_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
}

/// Trim `<` `>` and case so ` <ABC@x> ` and `<abc@x>` compare equal.
pub fn normalize_message_id(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_ascii_lowercase()
}

/// Candidate tokens in `hay[start..end]`, with the index they start at.
fn tokens(hay: &[char], start: usize, end: usize) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut i = start;
    while i < end.min(hay.len()) {
        if !is_code_char(hay[i]) {
            i += 1;
            continue;
        }
        let begin = i;
        while i < end.min(hay.len()) && is_code_char(hay[i]) {
            i += 1;
        }
        out.push((begin, hay[begin..i].iter().collect()));
    }
    out
}

/// The character two places before `at`, for `¥ 1,299` style prefixes.
fn char_before(hay: &[char], at: usize, back: usize) -> Option<char> {
    at.checked_sub(back).and_then(|i| hay.get(i)).copied()
}

/// Would this token plausibly be a one-time code?
fn acceptable(hay: &[char], at: usize, token: &str) -> bool {
    let len = token.chars().count();
    if !(4..=8).contains(&len) {
        return false;
    }
    let digits = token.chars().filter(char::is_ascii_digit).count();
    let upper = token.chars().filter(|c| c.is_ascii_uppercase()).count();
    let lower = token.chars().filter(|c| c.is_ascii_lowercase()).count();
    // Pure digits, or an upper-case + digit mixture (A1B2C3). A run with
    // lower-case letters is a word or a host name, not a code.
    if lower > 0 {
        return false;
    }
    if digits < 3 && !(digits >= 2 && upper >= 2) {
        return false;
    }
    if upper == 0 && digits != len {
        return false;
    }
    // A four-digit year is never a code.
    if len == 4 && digits == 4 {
        if let Ok(year) = token.parse::<u16>() {
            if (1900..=2100).contains(&year) {
                return false;
            }
        }
    }
    // Reject URL/path fragments and money: `/123456`, `¥1999`, `12:30` is
    // already split by the colon, `5499元` is a price.
    match char_before(hay, at, 1) {
        Some('/') | Some('.') | Some('\\') | Some('@') | Some('#') | Some('¥') | Some('￥')
        | Some('$') | Some('€') => return false,
        _ => {}
    }
    if matches!(
        char_before(hay, at, 2),
        Some('¥') | Some('￥') | Some('$') | Some('€')
    ) {
        return false;
    }
    let after = at + len;
    !matches!(
        hay.get(after),
        Some('元') | Some('%') | Some('万') | Some('/')
    )
}

/// First acceptable token of a window. `from_end` walks the window backwards
/// so `849201 是你的验证码` finds the code that precedes the trigger.
fn pick(hay: &[char], start: usize, end: usize, from_end: bool) -> Option<String> {
    let found = tokens(hay, start, end);
    let iter: Box<dyn Iterator<Item = &(usize, String)>> = if from_end {
        Box::new(found.iter().rev())
    } else {
        Box::new(found.iter())
    };
    for (at, token) in iter {
        if acceptable(hay, *at, token) {
            return Some(token.clone());
        }
    }
    None
}

/// A one-time code from the subject or the opening of the body, or `""`.
///
/// The trigger has to be there: without one, "2024" in a newsletter or a
/// phone number in a signature would be copied as if it were a code, and the
/// card would show up on mail the user never asked to unlock.
pub fn otp(subject: &str, body: &str) -> String {
    let head: String = body.chars().take(400).collect();
    let mut hay: Vec<char> = Vec::with_capacity(subject.chars().count() + head.len() + 1);
    hay.extend(subject.chars());
    hay.push(' ');
    hay.extend(head.chars());
    let lower: Vec<char> = hay.iter().map(|c| c.to_ascii_lowercase()).collect();

    for trigger in OTP_TRIGGERS {
        let key: Vec<char> = trigger.chars().collect();
        if key.is_empty() || key.len() > lower.len() {
            continue;
        }
        let mut i = 0usize;
        while i + key.len() <= lower.len() {
            if lower[i..i + key.len()] == key[..] {
                // Prefer the text right after the trigger ("验证码：849201"),
                // then the code just before it ("849201 is your code").
                if let Some(code) = pick(&hay, i + key.len(), i + key.len() + OTP_REACH, false) {
                    return code;
                }
                let back_start = i.saturating_sub(OTP_REACH);
                if let Some(code) = pick(&hay, back_start, i, true) {
                    return code;
                }
                i += key.len();
            } else {
                i += 1;
            }
        }
    }
    String::new()
}

/// Does this line open a quoted reply block?
fn opens_quote(line: &str, next: Option<&str>) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('>') {
        return true;
    }
    if trimmed.contains("—— 原邮件 ——") || trimmed.contains("-----原始邮件-----") {
        return true;
    }
    let lower = trimmed.to_lowercase();
    if lower.contains("original message")
        && (trimmed.starts_with('-') || trimmed.starts_with('_') || trimmed.starts_with('='))
    {
        return true;
    }
    // `On Mon, 1 Dec 2025 at 09:12, Ada <ada@x.com> wrote:`
    if (lower.starts_with("on ") || lower.starts_with("在 ")) && lower.ends_with("wrote:") {
        return true;
    }
    if lower.ends_with("写道：") || lower.ends_with("写道:") {
        return true;
    }
    // A separator line of dashes or underscores.
    if trimmed.len() >= 10
        && trimmed
            .chars()
            .all(|c| c == '-' || c == '_' || c == '=' || c == '—')
    {
        return true;
    }
    // The Outlook header block: `发件人:` followed by `发送时间:` / `时间:`.
    let header_start = lower.starts_with("发件人:")
        || lower.starts_with("发件人：")
        || lower.starts_with("from:")
        || lower.starts_with("from：");
    if header_start {
        if let Some(next) = next {
            let next = next.trim().to_lowercase();
            if next.starts_with("发送时间")
                || next.starts_with("时间:")
                || next.starts_with("时间：")
                || next.starts_with("date:")
                || next.starts_with("sent:")
                || next.starts_with("收件人")
            {
                return true;
            }
        }
    }
    false
}

/// The newest part of a plain-text body: everything before the quoted history.
///
/// Returns the whole text when nothing looks like a quote, so a caller can use
/// it unconditionally.
pub fn newest_part(text: &str) -> &str {
    let lines: Vec<(usize, &str)> = text
        .split_inclusive('\n')
        .scan(0usize, |offset, line| {
            let start = *offset;
            *offset += line.len();
            Some((start, line))
        })
        .collect();
    for (index, (start, line)) in lines.iter().enumerate() {
        let next = lines.get(index + 1).map(|(_, line)| *line);
        if opens_quote(line, next) {
            let head = text[..*start].trim_end();
            if !head.is_empty() {
                return head;
            }
        }
    }
    text
}

/// One-line list preview with the quoted tail removed.
pub fn clean_snippet(text: &str, max: usize) -> String {
    crate::util::snippet(newest_part(text), max)
}

/// `List-Unsubscribe` → (https target, mailto address).
///
/// The header is a comma-separated list of `<url>` entries; the first https and
/// the first mailto are the only ones the UI can act on.
pub fn unsubscribe_targets(header: &str) -> (Option<String>, Option<String>) {
    let mut url: Option<String> = None;
    let mut mail: Option<String> = None;
    for raw in header.split(',') {
        let entry = raw
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>')
            .trim();
        let lower = entry.to_lowercase();
        if lower.starts_with("https://") || lower.starts_with("http://") {
            if url.is_none() {
                url = Some(entry.to_string());
            }
        } else if lower.starts_with("mailto:") {
            let address = entry
                .split_once(':')
                .map(|(_, rest)| rest.split('?').next().unwrap_or_default())
                .unwrap_or_default()
                .trim()
                .to_string();
            if mail.is_none() && !address.is_empty() {
                mail = Some(address);
            }
        }
    }
    (url, mail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chinese_code_after_the_trigger_is_found() {
        assert_eq!(otp("登录", "您的验证码是 849201，5 分钟内有效。"), "849201");
        assert_eq!(otp("", "校验码：A1B2C3 请勿泄露"), "A1B2C3");
    }

    #[test]
    fn an_english_code_before_the_trigger_is_found() {
        assert_eq!(
            otp("Sign in", "G-849201 is your Google verification code."),
            "849201"
        );
    }

    #[test]
    fn codes_are_not_cut_out_of_urls_amounts_or_years() {
        // A URL path with eight digits, no trigger anywhere: nothing.
        assert_eq!(otp("", "Visit https://example.com/verify/84920123 now"), "");
        // A trigger next to a price and a year: neither is a code.
        assert_eq!(otp("发票", "验证码 请见发票，总额 ¥1999，2024 年度"), "");
    }

    #[test]
    fn a_year_is_not_a_code() {
        assert_eq!(otp("", "verification code for 2025"), "");
        // …but a real code next to the year still wins.
        assert_eq!(otp("", "2025 verification code: 8492"), "8492");
    }

    #[test]
    fn the_newest_part_drops_a_quoted_reply() {
        let text = "收到，明天给你。\n\n—— 原邮件 ——\n发件人：Ada\n时间：昨天\n\n原文正文";
        assert_eq!(newest_part(text).trim(), "收到，明天给你。");

        let english = "Sure thing.\n\nOn Mon, 1 Dec 2025 at 09:12, Ada <ada@x.com> wrote:\n> hello";
        assert_eq!(newest_part(english).trim(), "Sure thing.");

        let arrows = "好的\n> 之前的内容\n> 更多";
        assert_eq!(newest_part(arrows).trim(), "好的");
    }

    #[test]
    fn a_body_without_a_quote_is_returned_whole() {
        let text = "第一行\n第二行";
        assert_eq!(newest_part(text), text);
    }

    #[test]
    fn the_snippet_hides_the_quoted_tail() {
        let text = "请看附件里的报价单，有问题随时联系我。\n\n-------- Original Message --------\n旧的正文";
        let snip = clean_snippet(text, 80);
        assert!(snip.starts_with("请看附件"), "{snip}");
        assert!(!snip.contains("旧的正文"), "{snip}");
    }

    #[test]
    fn unsubscribe_targets_are_split_out_of_the_header() {
        let (url, mail) =
            unsubscribe_targets("<https://lists.example.com/u/1>, <mailto:leave@example.com>");
        assert_eq!(url.as_deref(), Some("https://lists.example.com/u/1"));
        assert_eq!(mail.as_deref(), Some("leave@example.com"));

        let (url, mail) = unsubscribe_targets("<mailto:leave@example.com?subject=unsub>");
        assert!(url.is_none());
        assert_eq!(mail.as_deref(), Some("leave@example.com"));

        let (url, mail) = unsubscribe_targets("");
        assert!(url.is_none() && mail.is_none());
    }

    #[test]
    fn message_ids_compare_without_brackets_or_case() {
        assert_eq!(
            normalize_message_id(" <ABC@Example.COM> "),
            "abc@example.com"
        );
        assert_eq!(normalize_message_id(""), "");
    }
}
