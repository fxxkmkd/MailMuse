//! Built-in provider presets: everything needed to render a login form and to
//! open a socket. Users can override any host/port in the UI.

use crate::model::{EwsConfig, ServerConfig};

#[derive(Debug, Clone)]
pub struct Provider {
    pub id: String,
    pub name: String,
    /// "oauth2" | "password"
    pub auth: String,
    pub oauth: Option<String>,
    pub color: String,
    pub imap: ServerConfig,
    pub smtp: ServerConfig,
    pub pop3: ServerConfig,
    pub ews: EwsConfig,
    pub capabilities: Vec<String>,
    pub hint: String,
}

fn server(host: &str, port: u16, secure: bool) -> ServerConfig {
    ServerConfig {
        host: host.into(),
        port,
        secure,
        plain: false,
        insecure: false,
    }
}

fn empty_server() -> ServerConfig {
    ServerConfig {
        host: String::new(),
        port: 0,
        secure: true,
        plain: false,
        insecure: false,
    }
}

impl Provider {
    pub fn to_value(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "name": self.name,
            "auth": self.auth,
            "oauth": self.oauth,
            "color": self.color,
            "capabilities": self.capabilities,
            "hint": self.hint,
            "imap": { "host": self.imap.host, "port": self.imap.port, "secure": self.imap.secure },
            "smtp": { "host": self.smtp.host, "port": self.smtp.port, "secure": self.smtp.secure, "plain": self.smtp.plain, "insecure": self.smtp.insecure },
            "pop3": { "host": self.pop3.host, "port": self.pop3.port, "secure": self.pop3.secure },
            "ews": { "url": self.ews.url },
        })
    }
}

pub fn all() -> Vec<Provider> {
    vec![
        Provider {
            id: "gmail".into(),
            name: "Gmail / Google Workspace".into(),
            auth: "oauth2".into(),
            oauth: Some("google".into()),
            color: "#ea4335".into(),
            imap: server("imap.gmail.com", 993, true),
            smtp: server("smtp.gmail.com", 465, true),
            pop3: server("pop.gmail.com", 995, true),
            ews: EwsConfig::default(),
            capabilities: vec!["oauth2".into(), "imap".into(), "smtp".into(), "pop3".into()],
            hint: "需要 Google Cloud 项目中的 OAuth 客户端（桌面应用类型），回调地址填 http://127.0.0.1:8787/api/oauth/callback".into(),
        },
        Provider {
            id: "microsoft".into(),
            name: "Outlook / Microsoft 365".into(),
            auth: "oauth2".into(),
            oauth: Some("microsoft".into()),
            color: "#0f6cbd".into(),
            imap: server("outlook.office365.com", 993, true),
            smtp: server("smtp.office365.com", 587, false),
            pop3: empty_server(),
            ews: EwsConfig { url: "https://outlook.office365.com/EWS/Exchange.asmx".into() },
            capabilities: vec!["oauth2".into(), "imap".into(), "smtp".into(), "ews".into()],
            hint: "需在 Azure AD 注册应用并授予 IMAP.AccessAsUser.All / SMTP.Send。".into(),
        },
        Provider {
            id: "exchange".into(),
            name: "Exchange Server (EWS)".into(),
            auth: "password".into(),
            oauth: None,
            color: "#0f6cbd".into(),
            imap: empty_server(),
            smtp: empty_server(),
            pop3: empty_server(),
            ews: EwsConfig { url: String::new() },
            capabilities: vec!["ews".into()],
            hint: "本地 Exchange 走 EWS（SOAP + Basic 认证）。地址形如 https://mail.corp.com/EWS/Exchange.asmx".into(),
        },
        Provider {
            id: "icloud".into(),
            name: "iCloud Mail".into(),
            auth: "password".into(),
            oauth: None,
            color: "#3b82f6".into(),
            imap: server("imap.mail.me.com", 993, true),
            smtp: server("smtp.mail.me.com", 587, false),
            pop3: empty_server(),
            ews: EwsConfig::default(),
            capabilities: vec!["imap".into(), "smtp".into()],
            hint: "在 appleid.apple.com 生成「App 专用密码」后填入。".into(),
        },
        Provider {
            id: "qq".into(),
            name: "QQ 邮箱".into(),
            auth: "password".into(),
            oauth: None,
            color: "#12b7f5".into(),
            imap: server("imap.qq.com", 993, true),
            smtp: server("smtp.qq.com", 465, true),
            pop3: server("pop.qq.com", 995, true),
            ews: EwsConfig::default(),
            capabilities: vec!["imap".into(), "smtp".into(), "pop3".into()],
            hint: "设置 → 账号 → 开启 IMAP/SMTP，使用授权码而不是登录密码。".into(),
        },
        Provider {
            id: "163".into(),
            name: "网易 163 邮箱".into(),
            auth: "password".into(),
            oauth: None,
            color: "#d92b2b".into(),
            imap: server("imap.163.com", 993, true),
            smtp: server("smtp.163.com", 465, true),
            pop3: server("pop.163.com", 995, true),
            ews: EwsConfig::default(),
            capabilities: vec!["imap".into(), "smtp".into(), "pop3".into()],
            hint: "开启 IMAP 服务并使用客户端授权码；本客户端会先发送 ID 命令，避免 Unsafe Login 报错。".into(),
        },
        Provider {
            id: "126".into(),
            name: "网易 126 邮箱".into(),
            auth: "password".into(),
            oauth: None,
            color: "#d92b2b".into(),
            imap: server("imap.126.com", 993, true),
            smtp: server("smtp.126.com", 465, true),
            pop3: server("pop.126.com", 995, true),
            ews: EwsConfig::default(),
            capabilities: vec!["imap".into(), "smtp".into(), "pop3".into()],
            hint: "同 163：需开启 IMAP 并使用授权码。".into(),
        },
        Provider {
            id: "aliyun".into(),
            name: "阿里云企业邮箱".into(),
            auth: "password".into(),
            oauth: None,
            color: "#ff6a00".into(),
            imap: server("imap.qiye.aliyun.com", 993, true),
            smtp: server("smtp.qiye.aliyun.com", 465, true),
            pop3: empty_server(),
            ews: EwsConfig::default(),
            capabilities: vec!["imap".into(), "smtp".into()],
            hint: "使用邮箱密码或客户端专用密码。".into(),
        },
        Provider {
            id: "zoho".into(),
            name: "Zoho Mail".into(),
            auth: "password".into(),
            oauth: None,
            color: "#e42527".into(),
            imap: server("imap.zoho.com", 993, true),
            smtp: server("smtp.zoho.com", 465, true),
            pop3: empty_server(),
            ews: EwsConfig::default(),
            capabilities: vec!["imap".into(), "smtp".into()],
            hint: "需要在 Zoho 账号中开启 IMAP 并生成应用专用密码。".into(),
        },
        Provider {
            id: "fastmail".into(),
            name: "Fastmail".into(),
            auth: "password".into(),
            oauth: None,
            color: "#0067b9".into(),
            imap: server("imap.fastmail.com", 993, true),
            smtp: server("smtp.fastmail.com", 465, true),
            pop3: empty_server(),
            ews: EwsConfig::default(),
            capabilities: vec!["imap".into(), "smtp".into()],
            hint: "Settings → Privacy & Security → App passwords".into(),
        },
        Provider {
            id: "gmx".into(),
            name: "GMX".into(),
            auth: "password".into(),
            oauth: None,
            color: "#1c4b82".into(),
            imap: server("imap.gmx.com", 993, true),
            smtp: server("mail.gmx.com", 587, false),
            pop3: empty_server(),
            ews: EwsConfig::default(),
            capabilities: vec!["imap".into(), "smtp".into()],
            hint: "需在 GMX 设置中启用 IMAP/POP3。".into(),
        },
        Provider {
            id: "custom".into(),
            name: "自定义 IMAP / POP3 / SMTP".into(),
            auth: "password".into(),
            oauth: None,
            color: "#5f6368".into(),
            imap: server("", 993, true),
            smtp: server("", 465, true),
            pop3: server("", 995, true),
            ews: EwsConfig::default(),
            capabilities: vec!["imap".into(), "smtp".into(), "pop3".into(), "ews".into()],
            hint: "手动填写服务器地址与端口；TLS 直连（993/465/995）或 STARTTLS（143/587）。".into(),
        },
    ]
}

pub fn provider_by_id(id: &str) -> Provider {
    all()
        .into_iter()
        .find(|p| p.id == id)
        .unwrap_or_else(|| all().pop().expect("at least one provider"))
}

/// Decode an IMAP folder name from RFC 3501 "modified UTF-7" into plain
/// UTF-8. Servers report non-ASCII mailbox names (Gmail's `&V4NXPpCuTvY-` for
/// 垃圾邮件, 163's `&XfJT0ZAB-` for 待办…) in this wire format, and showing the
/// raw sequence in the sidebar is unreadable.
///
/// The encoding is UTF-16-BE code units in a shifted-base64 alphabet where
/// `/` is replaced by `,`, and `&-` is a literal ampersand. Anything that does
/// not decode cleanly is passed through untouched — a wrong guess must never
/// hide a folder the server really has.
pub fn decode_modified_utf7(name: &str) -> String {
    if !name.contains('&') {
        return name.to_string();
    }
    let bytes = name.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            // `&-` is the escaped ampersand itself.
            b'&' if i + 1 < bytes.len() && bytes[i + 1] == b'-' => {
                out.push(b'&');
                i += 2;
            }
            b'&' => {
                // Collect the base64 run up to its `-` terminator.
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'-' {
                    end += 1;
                }
                if end == start || end == bytes.len() {
                    // Unterminated or empty sequence: not a valid encoding.
                    return name.to_string();
                }
                let encoded = &bytes[start..end];
                match decode_base64_modified(encoded) {
                    Some(units) => match String::from_utf16(&units) {
                        // Surrogate pairs (rare emoji folder names) decode too.
                        Ok(decoded) => out.extend_from_slice(decoded.as_bytes()),
                        // A lone surrogate is an invalid sequence: keep the
                        // original wire name rather than guessing.
                        Err(_) => return name.to_string(),
                    },
                    None => return name.to_string(),
                }
                i = end + 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| name.to_string())
}

/// Base64 (modified alphabet: `,` stands in for `/`) → UTF-16-BE code units.
/// Rejects truncated bit streams instead of guessing.
fn decode_base64_modified(encoded: &[u8]) -> Option<Vec<u16>> {
    fn value(b: u8) -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some((b - b'A') as u32),
            b'a'..=b'z' => Some((b - b'a') as u32 + 26),
            b'0'..=b'9' => Some((b - b'0') as u32 + 52),
            b'+' => Some(62),
            b',' => Some(63),
            _ => None,
        }
    }
    // The encoded length of a UTF-16 sequence is always a multiple of the
    // 16-bit quantum: 2 bytes → 3 chars, 4 bytes → 6 chars, 6 bytes → 8 chars.
    let mut bits: u32 = 0;
    let mut nbits: u32 = 0;
    let mut out: Vec<u16> = Vec::with_capacity(encoded.len() / 4 * 3);
    let mut pending: Vec<u8> = Vec::new();
    for &b in encoded {
        bits = (bits << 6) | value(b)?;
        nbits += 6;
        while nbits >= 8 {
            nbits -= 8;
            pending.push((bits >> nbits) as u8);
        }
    }
    // Leftover bits (< 8) are zero padding; a partial byte is a bad sequence.
    if (bits & ((1 << nbits) - 1)) != 0 {
        return None;
    }
    // Pair the bytes directly instead of testing parity: `% 2` trips
    // `manual_is_multiple_of`, `is_multiple_of` is newer than the declared
    // MSRV of 1.78, and `chunks_exact` trips `chunks_exact_to_as_chunks`.
    let mut bytes = pending.iter().copied();
    loop {
        match (bytes.next(), bytes.next()) {
            (Some(hi), Some(lo)) => out.push(((hi as u16) << 8) | lo as u16),
            (None, None) => break,
            // A trailing byte without its partner is a malformed sequence.
            _ => return None,
        }
    }
    // `String::from_utf16` at the call site rejects lone surrogates.
    Some(out)
}

/// Canonical folder roles ↔ the names servers actually use.
///
/// Chinese entries cover the localized mailbox names Chinese providers and a
/// localized Gmail web UI expose (they are matched against the *decoded* name,
/// see [`decode_modified_utf7`]).
pub fn folder_aliases(role: &str) -> Vec<&'static str> {
    match role {
        "inbox" => vec!["INBOX", "Inbox"],
        "sent" => vec![
            "Sent",
            "Sent Items",
            "Sent Messages",
            "Sent Mail",
            "[Gmail]/Sent Mail",
            "[Gmail]/已发邮件",
            "已发送",
            "已发送邮件",
            "已发邮件",
        ],
        "drafts" => vec!["Drafts", "[Gmail]/Drafts", "草稿箱", "草稿"],
        "trash" => vec![
            "Trash",
            "Deleted Items",
            "Deleted Messages",
            "Deleted",
            "[Gmail]/Trash",
            "[Gmail]/已删除邮件",
            "已删除",
            "已删除邮件",
        ],
        "spam" => vec![
            "Junk",
            "Spam",
            "Junk Email",
            "Junk E-mail",
            "Junk Folder",
            "Bulk Mail",
            "[Gmail]/Spam",
            "[Gmail]/垃圾邮件",
            "垃圾邮件",
            "垃圾箱",
        ],
        "archive" => vec![
            "Archive",
            "Archives",
            "All Mail",
            "[Gmail]/All Mail",
            "存档",
            "归档",
            "所有邮件",
        ],
        // Gmail exposes these two as real IMAP folders in localized builds;
        // they duplicate the top-level virtual views, so they map to a role
        // and are kept out of the custom-folder tree.
        "starred" => vec!["Starred", "[Gmail]/Starred", "已加星标"],
        "important" => vec!["Important", "[Gmail]/Important", "重要", "重要邮件"],
        _ => vec![],
    }
}

/// Mailboxes that exist only for the server's own bookkeeping.
///
/// Outlook/Exchange in particular publishes a dozen of them over IMAP —
/// `Sync Issues/Conflict` journals, `Conversation History`, the scheduling
/// `Outbox`, `Notes`, `Calendar`, … — and Gmail leaves an empty `[Gmail]`
/// container behind. None of them holds mail a user wants to read, and they
/// used to fill the sidebar with noise.
///
/// Matching is done on the decoded name, lowercased, against both the leaf
/// segment and the whole path so `Sync Issues/Server Failures` (and its
/// localized equivalents) disappear with its parent.
const RESERVED_MAILBOXES: &[&str] = &[
    "sync issues",
    "同步问题",
    "conflicts",
    "冲突",
    "local failures",
    "本地故障",
    "server failures",
    "服务器故障",
    "conversation history",
    "对话历史记录",
    "outbox",
    "发件箱",
    "notes",
    "便笺",
    "calendar",
    "日历",
    "contacts",
    "联系人",
    "tasks",
    "任务",
    "journal",
    "日记",
    "recoverable items",
    "可恢复的项目",
    "deletions",
    "purges",
    "versions",
    "substratehint",
    "peoplecentrichistory",
    "freebusy data",
    "free/busy",
];

/// True for servers' internal plumbing mailboxes. See [`RESERVED_MAILBOXES`].
pub fn is_reserved_folder(name: &str) -> bool {
    let decoded = decode_modified_utf7(name);
    let lower = decoded.trim().to_lowercase();
    if lower.is_empty() {
        return true;
    }
    // The bare Gmail root is a structural container, never a real mailbox.
    if lower == "[gmail]" || lower == "gmail" {
        return true;
    }
    let leaf = lower.rsplit('/').next().unwrap_or(&lower).trim();
    if RESERVED_MAILBOXES.contains(&leaf) {
        return true;
    }
    // `Sync Issues/Conflicts`, `同步问题/服务器故障`: hide the whole subtree
    // even when the child's leaf name is not in the list.
    if RESERVED_MAILBOXES
        .iter()
        .any(|reserved| lower.starts_with(&format!("{reserved}/")))
    {
        return true;
    }

    // Outlook can list generated numeric children under its deleted folder.
    // Keep named subfolders and numeric folders outside the trash visible.
    let Some((parent, child)) = lower.rsplit_once('/') else {
        return false;
    };
    matches!(
        parent,
        "deleted" | "deleted items" | "已删除" | "已删除邮件"
    ) && !child.is_empty()
        && child.bytes().all(|byte| byte.is_ascii_digit())
}

/// Whether a listed folder should be offered in the sidebar's custom-folder
/// section. Anything that maps onto a fixed top-level row (收件箱 / 已发送 /
/// 垃圾邮件 …) is already represented there, so repeating it as a raw server
/// name would render the same mailbox twice.
pub fn is_hidden_folder(name: &str, role: &str) -> bool {
    role != "custom" || is_reserved_folder(name)
}

/// Map a server folder name back to a role the UI understands. Modified UTF-7
/// names are decoded first so localized aliases (`&g0l6Pw-` → 草稿) match.
pub fn role_for_folder(name: &str) -> String {
    let decoded = decode_modified_utf7(name);
    let lower = decoded.to_lowercase();
    for role in [
        "inbox",
        "sent",
        "drafts",
        "trash",
        "spam",
        "archive",
        "starred",
        "important",
    ] {
        for alias in folder_aliases(role) {
            let alias_lower = alias.to_lowercase();
            if lower == alias_lower || lower.ends_with(&format!("/{alias_lower}")) {
                return role.to_string();
            }
        }
    }
    "custom".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_modified_utf7_folder_names() {
        // 草稿 (drafts), verified against Gmail/163 wire format.
        assert_eq!(decode_modified_utf7("&g0l6Pw-"), "草稿");
        assert_eq!(decode_modified_utf7("&V4NXPpCuTvY-"), "垃圾邮件");
        // Plain names pass through untouched.
        assert_eq!(decode_modified_utf7("INBOX"), "INBOX");
        assert_eq!(
            decode_modified_utf7("[Gmail]/Sent Mail"),
            "[Gmail]/Sent Mail"
        );
        // `&-` is an escaped literal ampersand.
        assert_eq!(decode_modified_utf7("Ben &- Jerry"), "Ben & Jerry");
        // Mixed ASCII + shifted run (QQ 邮箱 style).
        assert_eq!(decode_modified_utf7("[Gmail]/&g0l6Pw-"), "[Gmail]/草稿");
    }

    #[test]
    fn broken_sequences_pass_through() {
        // Unterminated / invalid sequences must never swallow a folder.
        assert_eq!(decode_modified_utf7("&unterminated"), "&unterminated");
        assert_eq!(decode_modified_utf7("&@#$%-"), "&@#$%-");
        assert_eq!(decode_modified_utf7("&"), "&");
    }

    #[test]
    fn role_detection_works_on_encoded_names() {
        // Verified vectors (UTF-16-BE → modified base64).
        assert_eq!(decode_modified_utf7("&XfJSIJZkkK5O9g-"), "已删除邮件");
        assert_eq!(decode_modified_utf7("&YkBnCZCuTvY-"), "所有邮件");
        assert_eq!(decode_modified_utf7("&XfJSoGYfaAc-"), "已加星标");
        assert_eq!(decode_modified_utf7("&XfJT0ZABkK5O9g-"), "已发送邮件");
        assert_eq!(role_for_folder("[Gmail]/&g0l6Pw-"), "drafts");
        assert_eq!(role_for_folder("&V4NXPpCuTvY-"), "spam");
        assert_eq!(role_for_folder("[Gmail]/Sent Mail"), "sent");
        assert_eq!(role_for_folder("已发送邮件"), "sent");
        assert_eq!(role_for_folder("我的自定义文件夹"), "custom");
    }

    #[test]
    fn localized_gmail_system_folders_map_to_roles() {
        assert_eq!(role_for_folder("[Gmail]/Starred"), "starred");
        assert_eq!(role_for_folder("[Gmail]/Important"), "important");
        assert_eq!(role_for_folder("[Gmail]/All Mail"), "archive");
        // Localized labels decoded then matched.
        assert_eq!(role_for_folder("[Gmail]/&XfJSoGYfaAc-"), "starred"); // 已加星标
        assert_eq!(role_for_folder("&YkBnCZCuTvY-"), "archive"); // 所有邮件
        assert_eq!(role_for_folder("&XfJSIJZkkK5O9g-"), "trash"); // 已删除邮件
        assert_eq!(role_for_folder("[Gmail]/已发邮件"), "sent");
        assert_eq!(role_for_folder("Deleted"), "trash");
    }

    #[test]
    fn reserved_server_mailboxes_are_hidden() {
        for name in [
            "Sync Issues",
            "Sync Issues/Conflicts",
            "Sync Issues/Local Failures",
            "Sync Issues/Server Failures",
            "Deleted/668666",
            "Deleted Items/123",
            "已删除邮件/123",
            "同步问题",
            "同步问题/服务器故障",
            "Conversation History",
            "对话历史记录",
            "Outbox",
            "发件箱",
            "Notes",
            "便笺",
            "Calendar",
            "日历",
            "Contacts",
            "联系人",
            "Tasks",
            "任务",
            "Journal",
            "日记",
            "[Gmail]",
        ] {
            assert!(is_reserved_folder(name), "{name} should be reserved");
        }
        // Real folders must never be swallowed — a wrong guess hides mail.
        for name in [
            "INBOX",
            "[Gmail]/All Mail",
            "工作",
            "Receipts/2026",
            "Deleted/Receipts",
            "Projects/Deleted/668666",
            "Draft notes",
            "My Calendar Archive",
        ] {
            assert!(!is_reserved_folder(name), "{name} must stay visible");
        }
    }

    #[test]
    fn only_custom_folders_reach_the_sidebar() {
        assert!(is_hidden_folder("[Gmail]/已发邮件", "sent"));
        assert!(is_hidden_folder("Deleted", "trash"));
        assert!(is_hidden_folder("Sync Issues", "custom"));
        assert!(!is_hidden_folder("工作/2026", "custom"));
    }
}
