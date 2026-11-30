//! IMAP transport (blocking; called from `spawn_blocking`).
//!
//! One session per operation keeps the flow readable: connect → authenticate →
//! optional ID → select → fetch. Servers like 163/126 reject clients that never
//! send `ID`, so we always send it and ignore failures.
//!
//! The socket comes from [`transport::dial`] (proxy tunnel or direct), which
//! means the `imap` crate's own `ClientBuilder` cannot be used — it dials
//! `TcpStream::connect` internally with no way to inject a stream. The small
//! builder flow it would perform (greeting → optional STARTTLS upgrade →
//! login) is reproduced here on top of the public `imap::Client` API.

use imap::types::Flag;
use std::io::{ErrorKind, Read, Write};

use crate::mail::mime;
use crate::mail::providers;
use crate::mail::transport;
use crate::model::{Account, Flags};

#[derive(Clone)]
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

/// One short read separates implicit TLS from a plaintext server that speaks
/// first (`* OK …`).
///
/// Runs on a **throwaway** connection: the peek consumes bytes, so the real
/// session must be dialed afterwards with its greeting intact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Tls,
    /// Plaintext now; upgrade with STARTTLS when the server offers it. An
    /// account with `insecure` still upgrades — the flag skips certificate
    /// verification, it does not mean "no TLS".
    StartTls,
}

fn probe_mode(_insecure: bool, stream: &mut std::net::TcpStream) -> Mode {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(1500)));
    let mut first = [0u8; 1];
    match stream.read(&mut first) {
        // A greeting in clear text: the server is not speaking TLS yet.
        Ok(_) => Mode::StartTls,
        // Silence: a TLS server waiting for the ClientHello.
        Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => Mode::Tls,
        // Broken probe: let the real session surface the error; STARTTLS is
        // the safer default either way.
        Err(_) => Mode::StartTls,
    }
}

/// Dial (through the proxy when one is published), negotiate encryption, and
/// return an unauthenticated client with the greeting consumed.
fn connect(acc: &Account) -> Result<imap::Client<imap::Connection>, String> {
    if acc.imap.host.is_empty() {
        return Err("该账号没有配置 IMAP 服务器地址".into());
    }
    let host = acc.imap.host.as_str();
    let port = acc.imap.port;
    let proxy = crate::proxy::current();
    let dial_err = |e: String| {
        // Gmail's IMAP endpoints are unreachable directly from some networks;
        // the OAuth part succeeding while the mailbox connect fails is a
        // network shape, not a credential problem.
        let hint = if host.to_ascii_lowercase().contains("gmail") {
            "。Gmail 的 imap.gmail.com 需要可直连的网络、全局/TUN 模式代理，\
             或在「设置 → 账号与协议 → 网络代理」里填写可用代理"
        } else {
            ""
        };
        format!("{e}{hint}")
    };

    // Standard ports carry the convention without a probe; odd ports need one
    // short peek on a throwaway connection (asking for STARTTLS on an
    // implicit-TLS port leaves both sides waiting — the client for a greeting,
    // the server for a ClientHello — so guessing wrong hangs instead of
    // failing).
    let mode = match port {
        993 => Mode::Tls,
        143 => Mode::StartTls,
        _ => {
            let mut probe = transport::dial(host, port, proxy.as_ref()).map_err(&dial_err)?;
            let mode = probe_mode(acc.imap.insecure, &mut probe);
            drop(probe);
            mode
        }
    };

    let mut stream = transport::dial(host, port, proxy.as_ref()).map_err(dial_err)?;

    let client = match mode {
        Mode::Tls => {
            let tls = transport::tls(host, acc.imap.insecure, stream)?;
            let mut client = imap::Client::new(Box::new(tls) as imap::Connection);
            client
                .read_greeting()
                .map_err(|e| format!("读取 {host} 欢迎语失败: {e}"))?;
            client
        }
        Mode::StartTls => {
            // The `imap` crate exposes no command runner on an
            // unauthenticated `Client` (its own builder does the STARTTLS
            // dance through pub(crate) methods), so the pre-TLS exchange is
            // walked manually here: greeting → CAPABILITY → STARTTLS. After
            // the upgrade the authenticated flow continues through the crate
            // as usual.
            let greeting = imap_read_line(&mut stream)?;
            if !greeting.starts_with("* ") && !greeting.starts_with("+ ") {
                return Err(format!("{host} 的欢迎语无法识别: {greeting}"));
            }
            let caps = imap_exchange(&mut stream, "MM1", "CAPABILITY")?;
            let has_starttls = caps.iter().any(|l| {
                l.split_whitespace()
                    .any(|t| t.eq_ignore_ascii_case("STARTTLS"))
            });
            if !has_starttls && !acc.imap.insecure {
                return Err(format!(
                    "{host} 没有提供 STARTTLS。若它是内网/本机中继，请在账号里开启「跳过 TLS 验证」；\
                     否则请改用 993 端口（隐式 TLS）"
                ));
            }

            if has_starttls {
                imap_exchange(&mut stream, "MM2", "STARTTLS")?;
                let tls = transport::tls(host, acc.imap.insecure, stream)?;
                // The greeting and the pre-TLS exchange were consumed above;
                // the crate must not try to read a (nonexistent) second one.
                let mut client = imap::Client::new(Box::new(tls) as imap::Connection);
                client.greeting_read = true;
                client
            } else {
                // Insecure account on a server without STARTTLS: continue in
                // the clear (Auto mode semantics — the flag skips
                // verification, not encryption, but there is nothing to
                // negotiate here).
                let mut client = imap::Client::new(Box::new(stream) as imap::Connection);
                client.greeting_read = true;
                client
            }
        }
    };
    Ok(client)
}

/// Read one CRLF-terminated protocol line (greeting, tagged replies).
fn imap_read_line(stream: &mut std::net::TcpStream) -> Result<String, String> {
    let mut buf = Vec::new();
    let mut one = [0u8; 1];
    loop {
        let read = stream
            .read(&mut one)
            .map_err(|e| format!("读取服务器响应失败: {e}"))?;
        if read == 0 {
            return Err("连接被服务器关闭".into());
        }
        if one[0] == b'\n' {
            break;
        }
        buf.push(one[0]);
    }
    while buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf).map_err(|_| "服务器响应不是合法的 UTF-8".to_string())
}

/// Send one tagged command and collect the untagged response lines until the
/// tagged completion. `NO`/`BAD` completions become errors.
fn imap_exchange(
    stream: &mut std::net::TcpStream,
    tag: &str,
    command: &str,
) -> Result<Vec<String>, String> {
    stream
        .write_all(format!("{tag} {command}\r\n").as_bytes())
        .and_then(|_| stream.flush())
        .map_err(|e| format!("发送 {command} 失败: {e}"))?;
    let mut untagged = Vec::new();
    loop {
        let line = imap_read_line(stream)?;
        if let Some(rest) = line.strip_prefix(tag) {
            if rest.trim_start().starts_with("OK") {
                return Ok(untagged);
            }
            return Err(format!("{command} 被服务器拒绝: {line}"));
        }
        untagged.push(line);
    }
}

pub(crate) fn open(acc: &Account, cred: &Credential) -> Result<Session, String> {
    let client = connect(acc)?;

    let user = if acc.username.is_empty() {
        acc.email.clone()
    } else {
        acc.username.clone()
    };

    let session = match cred {
        Credential::Password(password) => client
            .login(user, password)
            .map_err(|(e, _)| format!("登录被拒绝（163/QQ 等需使用授权码）: {e}"))?,
        Credential::OAuth(token) => client
            .authenticate(
                "XOAUTH2",
                &XOauth2 {
                    user,
                    token: token.clone(),
                },
            )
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
    let out = fetch_from(&mut session, mailbox, limit);
    let _ = session.logout();
    out
}

/// Fetch a system folder by role — or any folder by its decoded name — in one
/// session: LIST once, resolve, then select and pull.
///
/// Returns the **wire** name (`[Gmail]/&V4NXPpCuTvY-`), which is what the
/// caller must persist: `Message.mailbox` is later fed back into `SELECT` /
/// `UID STORE` / `UID COPY`, and those commands speak modified UTF-7.
pub fn fetch_folder(
    acc: &Account,
    cred: &Credential,
    wanted: &str,
    limit: u32,
) -> Result<(Vec<RemoteMessage>, u32, String), String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    let out = folder_pairs(&mut session).and_then(|pairs| {
        let (wire, _) = match_folder(&pairs, wanted)
            .cloned()
            .ok_or_else(|| format!("服务器上没有找到 {wanted} 文件夹"))?;
        fetch_from(&mut session, &wire, limit).map(|(rows, total)| (rows, total, wire))
    });
    let _ = session.logout();
    out
}

/// Select `mailbox` and pull the last `limit` full messages from it.
fn fetch_from(
    session: &mut Session,
    mailbox: &str,
    limit: u32,
) -> Result<(Vec<RemoteMessage>, u32), String> {
    let mailbox_info = session
        .select(mailbox)
        .map_err(|e| format!("打开文件夹 {mailbox} 失败: {e}"))?;
    let total = mailbox_info.exists;
    if total == 0 {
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

    Ok((parse_fetches(fetches.iter()), total))
}

/// Fetch only the messages with a UID greater than `after_uid`.
///
/// This is the header-first fast path for the IDLE watcher: when the server
/// says the mailbox moved, most wake-ups are one or two new messages, and
/// re-downloading the last 30 full bodies for each of them is what made a
/// notification arrive tens of seconds after the push. The caller usually
/// learns `after_uid` from the previous sync of the same mailbox.
///
/// IMAP's `UID x:*` range has one famous wrinkle: when `x` is above the last
/// message, the server still answers with the highest message, so the result
/// is filtered to UIDs strictly above `after_uid`.
pub fn fetch_new_since(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    after_uid: u32,
) -> Result<(Vec<RemoteMessage>, u32), String> {
    if after_uid == 0 {
        // No baseline yet: the caller must do a full (recent) sync first.
        return fetch_recent(acc, cred, mailbox, 30);
    }
    let mut session = open(acc, cred)?;
    send_id(&mut session);

    let mailbox_info = session
        .select(mailbox)
        .map_err(|e| format!("打开文件夹 {mailbox} 失败: {e}"))?;
    let total = mailbox_info.exists;
    if total == 0 {
        let _ = session.logout();
        return Ok((Vec::new(), 0));
    }

    let uids: Vec<u32> = session
        .uid_search(format!("UID {}:*", after_uid + 1))
        .map_err(|e| format!("检索新 UID 失败: {e}"))?
        .into_iter()
        .filter(|uid| *uid > after_uid)
        .collect();

    let mut out = Vec::new();
    let mut highest = after_uid;
    if !uids.is_empty() {
        let set = uids
            .iter()
            .map(|u| u.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let fetches = session
            .uid_fetch(set, "(UID FLAGS INTERNALDATE BODY.PEEK[])")
            .map_err(|e| format!("拉取新邮件失败: {e}"))?;
        out = parse_fetches(fetches.iter());
        highest = out.iter().map(|m| m.uid).max().unwrap_or(after_uid);
    }

    let _ = session.logout();
    Ok((out, highest))
}

/// Shared body of the two fetch paths: flags + MIME parse per fetch item.
fn parse_fetches<'a, I: Iterator<Item = &'a imap::types::Fetch<'a>>>(
    fetches: I,
) -> Vec<RemoteMessage> {
    fetches
        .filter_map(|fetch| {
            let uid = fetch.uid?;
            let body = fetch.body()?;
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
            Some(RemoteMessage {
                uid,
                flags,
                parsed: mime::parse(body),
            })
        })
        .collect()
}

/// All folder names, so the sidebar can mirror the real account. Names are
/// decoded from the wire's modified UTF-7 (`&g0l6Pw-` → 草稿) — the sidebar
/// should never print raw base64.
pub fn list_folders(acc: &Account, cred: &Credential) -> Result<Vec<String>, String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    let names = session
        .list(None, Some("*"))
        .map_err(|e| format!("读取文件夹列表失败: {e}"))?
        .iter()
        .map(|n| providers::decode_modified_utf7(n.name()))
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

/// `(wire name, decoded name)` for every folder on the server.
///
/// The two differ for anything non-ASCII: the wire name is RFC 3501 modified
/// UTF-7 (`&g0l6Pw-`), which is what `SELECT` / `UID COPY` / `APPEND` must
/// send, while the decoded form (`草稿`) is what the user reads.
fn folder_pairs(session: &mut Session) -> Result<Vec<(String, String)>, String> {
    let list = session
        .list(None, Some("*"))
        .map_err(|e| format!("读取文件夹列表失败: {e}"))?;
    Ok(list
        .iter()
        .map(|n| {
            let wire = n.name().to_string();
            let decoded = providers::decode_modified_utf7(&wire);
            (wire, decoded)
        })
        .filter(|(_, decoded)| !decoded.is_empty())
        .collect())
}

/// Match a role (`spam`) or a decoded folder name against the LIST output.
///
/// Aliases are matched on the decoded form, so 垃圾邮件 finds a folder the
/// server reports as `&V4NXPpCuTvY-`. A raw name — a custom label clicked in
/// the tree — matches either form.
fn match_folder<'a>(pairs: &'a [(String, String)], wanted: &str) -> Option<&'a (String, String)> {
    let role = providers::role_for_folder(wanted);
    let aliases = providers::folder_aliases(&role);
    if !aliases.is_empty() {
        for alias in &aliases {
            if let Some(pair) = pairs.iter().find(|(_, d)| d.eq_ignore_ascii_case(alias)) {
                return Some(pair);
            }
        }
        for alias in &aliases {
            if let Some(pair) = pairs
                .iter()
                .find(|(_, d)| d.to_lowercase().ends_with(&alias.to_lowercase()))
            {
                return Some(pair);
            }
        }
    }
    pairs
        .iter()
        .find(|(wire, decoded)| decoded.eq_ignore_ascii_case(wanted) || wire.eq_ignore_ascii_case(wanted))
}

/// Resolve a role ("sent", "trash"…) to a folder that exists on this server.
///
/// Returns the **wire** name: callers hand it straight to `SELECT` / `COPY`,
/// and those commands speak modified UTF-7 — a decoded `草稿` would be rejected.
pub fn resolve_folder(acc: &Account, cred: &Credential, role: &str) -> Result<String, String> {
    let mut session = open(acc, cred)?;
    let out = resolve_folder_on(&mut session, role).map(|(wire, _)| wire);
    let _ = session.logout();
    out
}

/// Same as [`resolve_folder`] but reuses an already authenticated session so
/// callers that are about to write do not pay for a second login.
pub fn resolve_folder_on(session: &mut Session, role: &str) -> Result<(String, String), String> {
    let pairs = folder_pairs(session)?;
    match_folder(&pairs, role)
        .cloned()
        .ok_or_else(|| format!("服务器上没有找到 {role} 文件夹"))
}

pub fn store_flags(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    uid: u32,
    add: &[&str],
    remove: &[&str],
) -> Result<(), String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    session
        .select(mailbox)
        .map_err(|e| format!("打开文件夹失败: {e}"))?;

    if !add.is_empty() {
        let items = add
            .iter()
            .map(|f| format!("\\{f}"))
            .collect::<Vec<_>>()
            .join(" ");
        session
            .uid_store(uid.to_string(), format!("+FLAGS ({items})"))
            .map_err(|e| format!("设置标记失败: {e}"))?;
    }
    if !remove.is_empty() {
        let items = remove
            .iter()
            .map(|f| format!("\\{f}"))
            .collect::<Vec<_>>()
            .join(" ");
        session
            .uid_store(uid.to_string(), format!("-FLAGS ({items})"))
            .map_err(|e| format!("移除标记失败: {e}"))?;
    }
    let _ = session.logout();
    Ok(())
}

#[allow(dead_code)]
pub fn copy_message(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    uid: u32,
    target: &str,
) -> Result<(), String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    session
        .select(mailbox)
        .map_err(|e| format!("打开文件夹失败: {e}"))?;
    session
        .uid_copy(uid.to_string(), target)
        .map_err(|e| format!("复制到 {target} 失败: {e}"))?;
    let _ = session.logout();
    Ok(())
}

/// MOVE when the server advertises it, COPY + \Deleted otherwise.
pub fn move_message(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    uid: u32,
    target: &str,
) -> Result<(), String> {
    let mut session = open(acc, cred)?;
    send_id(&mut session);
    session
        .select(mailbox)
        .map_err(|e| format!("打开文件夹失败: {e}"))?;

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
    // APPEND needs the wire name, same as SELECT.
    let folder = resolve_folder_on(&mut session, "sent")
        .map(|(wire, _)| wire)
        .unwrap_or_else(|_| "Sent".to_string());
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
    use std::io::Write;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn a_greeting_on_an_odd_port_means_starttls() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let _ = sock.write_all(b"* OK IMAP4rev1 ready\r\n");
            // Hold the connection open until the assert side has read.
            thread::sleep(std::time::Duration::from_millis(200));
        });
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        assert_eq!(probe_mode(false, &mut stream), Mode::StartTls);
    }

    #[test]
    fn silence_on_an_odd_port_means_implicit_tls() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        // Nobody speaks: the 1.5 s peek times out, which is what an implicit
        // TLS server looks like from the outside.
        let _guard = thread::spawn(move || {
            let (sock, _) = listener.accept().expect("accept");
            thread::sleep(std::time::Duration::from_millis(2000));
            drop(sock);
        });
        let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).expect("connect");
        assert_eq!(probe_mode(false, &mut stream), Mode::Tls);
    }

    #[test]
    fn outlook_not_connected_error_includes_actionable_hint() {
        let msg = format_xoauth2_message("No Response: User is authenticated but not connected.");
        assert!(msg.contains("允许设备和应用使用 IMAP"));
        assert!(msg.contains("outlook.live.com"));
        let generic = format_xoauth2_message("Invalid credentials");
        assert_eq!(generic, "XOAUTH2 认证失败: Invalid credentials");
    }

    /// The sidebar sends a role or a *decoded* label; IMAP commands need the
    /// wire name. This is the mapping that used to be missing, so 垃圾邮件
    /// opened an empty list and moving to a Chinese folder failed outright.
    #[test]
    fn resolves_roles_and_decoded_names_to_wire_names() {
        let pairs = vec![
            (
                "[Gmail]/&V4NXPpCuTvY-".to_string(),
                "[Gmail]/垃圾邮件".to_string(),
            ),
            (
                "[Gmail]/&XfJSIJZkkK5O9g-".to_string(),
                "[Gmail]/已删除邮件".to_string(),
            ),
            ("Sent".to_string(), "Sent".to_string()),
            ("&g0l6Pw-".to_string(), "草稿".to_string()),
        ];
        let wire = |wanted: &str| match_folder(&pairs, wanted).map(|(wire, _)| wire.clone());

        // Role names.
        assert_eq!(wire("spam").as_deref(), Some("[Gmail]/&V4NXPpCuTvY-"));
        assert_eq!(wire("sent").as_deref(), Some("Sent"));
        assert_eq!(wire("drafts").as_deref(), Some("&g0l6Pw-"));
        // Decoded labels, exactly as the tree passes them back.
        assert_eq!(
            wire("[Gmail]/垃圾邮件").as_deref(),
            Some("[Gmail]/&V4NXPpCuTvY-")
        );
        assert_eq!(wire("已删除").as_deref(), Some("[Gmail]/&XfJSIJZkkK5O9g-"));
        // A name the server does not have resolves to nothing (caller falls
        // back to an error instead of selecting a made-up mailbox).
        assert!(wire("不存在的文件夹").is_none());
    }
}
