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
    ServerConfig { host: host.into(), port, secure, plain: false, insecure: false }
}

fn empty_server() -> ServerConfig {
    ServerConfig { host: String::new(), port: 0, secure: true, plain: false, insecure: false }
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
            hint: "需在 Azure AD 注册应用并授予 IMAP.AccessAsUser.All / SMTP.Send / Mail.ReadWrite。".into(),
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

/// Canonical folder roles ↔ the names servers actually use.
pub fn folder_aliases(role: &str) -> Vec<&'static str> {
    match role {
        "inbox" => vec!["INBOX", "Inbox"],
        "sent" => vec!["Sent", "Sent Items", "Sent Mail", "[Gmail]/Sent Mail", "已发送", "已发送邮件"],
        "drafts" => vec!["Drafts", "[Gmail]/Drafts", "草稿箱", "草稿"],
        "trash" => vec!["Trash", "Deleted Items", "[Gmail]/Trash", "已删除", "已删除邮件"],
        "spam" => vec!["Junk", "Spam", "Junk Email", "[Gmail]/Spam", "垃圾邮件"],
        "archive" => vec!["Archive", "Archives", "[Gmail]/All Mail", "存档", "归档"],
        _ => vec![],
    }
}

/// Map a server folder name back to a role the UI understands.
pub fn role_for_folder(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    for role in ["inbox", "sent", "drafts", "trash", "spam", "archive"] {
        for alias in folder_aliases(role) {
            if lower == alias.to_ascii_lowercase() || lower.ends_with(&format!("/{}", alias.to_ascii_lowercase())) {
                return role.to_string();
            }
        }
    }
    "custom".to_string()
}
