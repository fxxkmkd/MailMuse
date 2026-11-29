//! IMAP transport (blocking; called from `spawn_blocking`).
//!
//! One session per operation keeps the flow readable: connect → authenticate →
//! optional ID → select → fetch. Servers like 163/126 reject clients that never
//! send `ID`, so we always send it and ignore failures.

use imap::types::Flag;

use crate::mail::mime;
use crate::mail::providers;
use crate::model::{Account, Flags};

pub enum Credential {
    Password(String),
    OAuth(String),
}

struct XOauth2 {
    user: String,
    token: String,
}

impl imap::Authenticator for XOauth2 {
    type Response = String;
    fn process(&self, _data: &[u8]) -> Self::Response {
        format!("user={}\x01auth=Bearer {}\x01\x01", self.user, self.token)
    }
}

/// `imap` 3.x erases the transport into a boxed trait object, so one alias
/// covers TLS, STARTTLS and plaintext sessions.
type Session = imap::Session<imap::Connection>;

/// Decide how to encrypt the connection *before* handing the socket over.
///
/// The usual convention is enough for the standard ports: 993 is implicit TLS,
/// 143 starts in clear text and upgrades with STARTTLS. In-house servers on odd
/// ports (1143, 1993…) break it, and guessing wrong is not a harmless error:
/// asking for STARTTLS on an implicit-TLS port leaves both sides waiting — the
/// client for a greeting, the server for a ClientHello — so the session hangs
/// instead of failing.
///
/// The tell is the greeting. A plaintext IMAP server always speaks first
/// (`* OK …`), while a TLS server waits for the client, so "silence on connect"
/// is exactly what implicit TLS looks like from the outside. One short read
/// separates the two.
fn connection_mode(host: &str, port: u16, insecure: bool) -> imap::ConnectionMode {
    use std::io::{ErrorKind, Read};

    // Conventions worth trusting without a probe.
    if port == 993 {
        return imap::ConnectionMode::Tls;
    }
    let clear = if insecure { imap::ConnectionMode::Auto } else { imap::ConnectionMode::AutoTls };
    if port == 143 {
        return clear;
    }

    let Ok(mut stream) = std::net::TcpStream::connect((host, port)) else {
        // Nothing to learn; let the real connect produce the error the user sees.
        return clear;
    };
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(1500)));
    let mut first = [0u8; 1];
    match stream.read(&mut first) {
        // A greeting in clear text: the server is not speaking TLS yet.
        Ok(1) if first[0] == b'*' || first[0] == b'+' => clear,
        // Anything else readable is still not a TLS record header.
        Ok(_) => clear,
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            imap::ConnectionMode::Tls
        }
        Err(_) => clear,
    }
}

pub(crate) fn open(acc: &Account, cred: &Credential) -> Result<Session, String> {
    if acc.imap.host.is_empty() {
        return Err("该账号没有配置 IMAP 服务器地址".into());
    }

    let mode = connection_mode(acc.imap.host.as_str(), acc.imap.port, acc.imap.insecure);

    let client = imap::ClientBuilder::new(acc.imap.host.as_str(), acc.imap.port)
        .mode(mode)
        // Self-signed certificates on in-house servers are common; the user has
        // to opt in per account for this.
        .danger_skip_tls_verify(acc.imap.insecure)
        .connect()
        .map_err(|e| {
            // Gmail's IMAP endpoints are unreachable directly from some
            // networks; the OAuth part succeeding while the mailbox connect
            // fails is a network shape, not a credential problem.
            let hint = if acc.imap.host.to_ascii_lowercase().contains("gmail") {
                "。Gmail 的 imap.gmail.com 需要可直连的网络（或全局/TUN 模式代理），\
                 仅浏览器代理时无法收取邮件"
            } else {
                ""
            };
            format!("连接 {}:{} 失败: {e}{}", acc.imap.host, acc.imap.port, hint)
        })?;

    let user = if acc.username.is_empty() { acc.email.clone() } else { acc.username.clone() };

    let session = match cred {
        Credential::Password(password) => client
            .login(user, password)
            .map_err(|(e, _)| format!("登录被拒绝（163/QQ 等需使用授权码）: {e}"))?,
        Credential::OAuth(token) => client
            .authenticate("XOAUTH2", &XOauth2 { user, token: token.clone() })
            .map_err(|(e, _)| format_xoauth2_error(&e))?,
    };

    Ok(session)
}

fn format_xoauth2_error(err: &imap::Error) -> String {
    format_xoauth2_message(&err.to_string())
}

fn format_xoauth2_message(detail: &str) -> String {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("user is authenticated but not connected") {
        return format!(
            "XOAUTH2 认证失败（{detail}）：微软已验证令牌，但拒绝建立 IMAP 会话。\
             请检查：① 登录 outlook.live.com 网页版「设置 → 邮件 → 转发和 IMAP」，确认已开启「允许设备和应用使用 IMAP」（若已开启，建议先关闭保存、等待几分钟后重新开启）；\
             ② 检查微软账号安全中心的「最近活动」是否有登录拦截；\
             ③ 关闭其他同时连接该邮箱的客户端以减少并发连接。"
        );
    }
    if lower.contains("authenticationfailed") && lower.contains("invalid credentials") {
        return format!(
            "XOAUTH2 认证失败（{detail}）：Gmail 拒绝了这个令牌。最常见原因是登录时 \
             Google 没有授予「Gmail 邮箱访问」权限（令牌里只有基本信息权限，读不了邮件）。\
             请在账号列表删除这个 Gmail 账号，重新点「使用 Google 登录」，\
             并在 Google 同意页确认勾选了「读取、撰写、发送和永久删除您的所有电子邮件」。"
        );
    }
    format!("XOAUTH2 认证失败: {detail}")
}

pub(crate) fn send_id(session: &mut Session) {
    // RFC 2971. Chinese providers use it to accept "third-party" clients.
    let _ = session.run_command_and_read_response(
        "ID (\"name\" \"MailMuse\" \"version\" \"0.1.0\" \"vendor\" \"mailmuse.dev\")",
    );
}

pub struct RemoteMessage {
    pub uid: u32,
    pub flags: Flags,
    pub parsed: mime::Parsed,
}

/// Fetch the newest `limit` messages of a mailbox.
pub fn fetch_recent(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    limit: u32,
) -> Result<(Vec<RemoteMessage>, u32), String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);

    let mailbox_info = session.select(mailbox).map_err(|e| format!("打开文件夹 {mailbox} 失败: {e}"))?;
    let total = mailbox_info.exists;
    if total == 0 {
        let _ = session.logout();
        return Ok((Vec::new(), 0));
    }

    let start = total.saturating_sub(limit).max(1);
    let range = format!("{start}:*");
    // `BODY.PEEK[]` is the whole RFC 822 message, fetched without the implicit
    // `\Seen` side effect of `RFC822`/`BODY[]`. That side effect was the reason
    // every message looked read after a sync; and pulling only `BODY[1]` (as
    // some clients do) drops the text/html alternative, which is what made
    // IMAP mail render as flat plain text while EWS looked fine.
    let fetches = session
        .fetch(range, "(UID FLAGS INTERNALDATE BODY.PEEK[])")
        .map_err(|e| format!("拉取邮件失败: {e}"))?;

    let mut out = Vec::with_capacity(fetches.len());
    for fetch in fetches.iter() {
        let Some(uid) = fetch.uid else { continue };
        let Some(body) = fetch.body() else { continue };

        let mut flags = Flags::default();
        for flag in fetch.flags() {
            match flag {
                Flag::Seen => flags.seen = true,
                Flag::Flagged => flags.flagged = true,
                Flag::Answered => flags.answered = true,
                Flag::Draft => flags.draft = true,
                _ => {}
            }
        }

        out.push(RemoteMessage { uid, flags, parsed: mime::parse(body) });
    }

    let _ = session.logout();
    Ok((out, total))
}

/// All folder names, so the sidebar can mirror the real account.
pub fn list_folders(acc: &Account, cred: &Credential) -> Result<Vec<String>, String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    let names = session
        .list(None, Some("*"))
        .map_err(|e| format!("读取文件夹列表失败: {e}"))?
        .iter()
        .map(|n| n.name().to_string())
        .filter(|n| !n.is_empty())
        .collect::<Vec<_>>();
    let _ = session.logout();
    Ok(names)
}

pub fn test(acc: &Account, cred: &Credential) -> Result<Vec<String>, String> {
    let folders = list_folders(acc, cred)?;
    if folders.is_empty() {
        return Err("连接成功但未读取到任何文件夹".into());
    }
    Ok(folders)
}

/// Resolve a role ("sent", "trash"…) to a folder that exists on this server.
pub fn resolve_folder(acc: &Account, cred: &Credential, role: &str) -> Result<String, String> {
    resolve_folder_on(&mut open(acc, cred)?, role)
}

/// Same as [`resolve_folder`] but reuses an already authenticated session so
/// callers that are about to write do not pay for a second login.
pub fn resolve_folder_on(session: &mut Session, role: &str) -> Result<String, String> {
    let folders = session
        .list(None, Some("*"))
        .map_err(|e| format!("读取文件夹列表失败: {e}"))?
        .iter()
        .map(|n| n.name().to_string())
        .filter(|n| !n.is_empty())
        .collect::<Vec<_>>();
    for alias in providers::folder_aliases(role) {
        if let Some(found) = folders.iter().find(|f| f.eq_ignore_ascii_case(alias)) {
            return Ok(found.clone());
        }
    }
    for alias in providers::folder_aliases(role) {
        if let Some(found) = folders
            .iter()
            .find(|f| f.to_ascii_lowercase().ends_with(&alias.to_ascii_lowercase()))
        {
            return Ok(found.clone());
        }
    }
    Err(format!("服务器上没有找到 {role} 文件夹"))
}

pub fn store_flags(acc: &Account, cred: &Credential, mailbox: &str, uid: u32, add: &[&str], remove: &[&str]) -> Result<(), String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    session.select(mailbox).map_err(|e| format!("打开文件夹失败: {e}"))?;

    if !add.is_empty() {
        let items = add.iter().map(|f| format!("\\{f}")).collect::<Vec<_>>().join(" ");
        session
            .uid_store(uid.to_string(), format!("+FLAGS ({items})"))
            .map_err(|e| format!("设置标记失败: {e}"))?;
    }
    if !remove.is_empty() {
        let items = remove.iter().map(|f| format!("\\{f}")).collect::<Vec<_>>().join(" ");
        session
            .uid_store(uid.to_string(), format!("-FLAGS ({items})"))
            .map_err(|e| format!("移除标记失败: {e}"))?;
    }
    let _ = session.logout();
    Ok(())
}

#[allow(dead_code)]
pub fn copy_message(acc: &Account, cred: &Credential, mailbox: &str, uid: u32, target: &str) -> Result<(), String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    session.select(mailbox).map_err(|e| format!("打开文件夹失败: {e}"))?;
    session
        .uid_copy(uid.to_string(), target)
        .map_err(|e| format!("复制到 {target} 失败: {e}"))?;
    let _ = session.logout();
    Ok(())
}

/// MOVE when the server advertises it, COPY + \Deleted otherwise.
pub fn move_message(acc: &Account, cred: &Credential, mailbox: &str, uid: u32, target: &str) -> Result<(), String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    session.select(mailbox).map_err(|e| format!("打开文件夹失败: {e}"))?;

    // Try MOVE first; servers without the extension fall back to COPY + \Deleted.
    if session.uid_mv(uid.to_string(), target).is_err() {
        session
            .uid_copy(uid.to_string(), target)
            .map_err(|e| format!("复制到 {target} 失败: {e}"))?;
        session
            .uid_store(uid.to_string(), "+FLAGS (\\Deleted)")
            .map_err(|e| format!("标记删除失败: {e}"))?;
        let _ = session.expunge();
    }
    let _ = session.logout();
    Ok(())
}

#[allow(dead_code)]
pub fn append_to_sent(acc: &Account, cred: &Credential, raw: &[u8]) -> Result<(), String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    let folder = resolve_folder_on(&mut session, "sent").unwrap_or_else(|_| "Sent".to_string());
    session
        .append(folder.as_str(), raw)
        .finish()
        .map_err(|e| format!("写入已发送文件夹失败: {e}"))?;
    let _ = session.logout();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn port_993_is_implicit_tls() {
        assert_eq!(connection_mode("127.0.0.1", 993, false), imap::ConnectionMode::Tls);
        assert_eq!(connection_mode("127.0.0.1", 993, true), imap::ConnectionMode::Tls);
    }

    #[test]
    fn port_143_starts_in_clear_text() {
        assert_eq!(connection_mode("127.0.0.1", 143, false), imap::ConnectionMode::AutoTls);
        assert_eq!(connection_mode("127.0.0.1", 143, true), imap::ConnectionMode::Auto);
    }

    #[test]
    fn unreachable_host_still_yields_a_mode() {
        // Port 1 is closed, so the probe fails; the caller must still get a mode
        // instead of an error constructed in the wrong place.
        assert_eq!(connection_mode("127.0.0.1", 1, false), imap::ConnectionMode::AutoTls);
        assert_eq!(connection_mode("127.0.0.1", 1, true), imap::ConnectionMode::Auto);
    }

    #[test]
    fn outlook_not_connected_error_includes_actionable_hint() {
        let msg = format_xoauth2_message("No Response: User is authenticated but not connected.");
        assert!(msg.contains("允许设备和应用使用 IMAP"));
        assert!(msg.contains("outlook.live.com"));
        let generic = format_xoauth2_message("Invalid credentials");
        assert_eq!(generic, "XOAUTH2 认证失败: Invalid credentials");
    }
}
