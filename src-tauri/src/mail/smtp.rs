//! SMTP send (blocking), hand-rolled on the shared transport.
//!
//! We hand-build the RFC 5322 message (see `mime::render`) *and* now the SMTP
//! session itself. Why not lettre: its `SmtpConnection` has no way to start
//! from an existing stream (private fields, `NetworkStream::connect` dials
//! `ToSocketAddrs` internally), so a proxy tunnel could never be injected.
//! The protocol is ~150 lines, mirrors what lettre did (EHLO → optional
//! STARTTLS → AUTH → MAIL/RCPT/DATA → QUIT) and — like POP3 — keeps one TLS
//! stack (native-tls) and one dial path (`transport::dial`) for every
//! protocol.
//!
//! Encryption modes, matching the old lettre wiring: `smtp.secure` is
//! implicit TLS (lettre `relay`/`Tls::Wrapper`, 465), `smtp.plain` is no TLS
//! (localhost relays, MailHog-style servers, opted in per account), anything
//! else is STARTTLS required (lettre `Tls::Required`, 587/2525).
//!
//! One `BufReader` owns the connection for the whole session — reads come
//! from its buffer, writes go through `get_mut()`. A STARTTLS upgrade is the
//! one moment the concrete stream type changes, which is what the [`Wire`]
//! enum is for: the raw `TcpStream` must come back out to be wrapped in TLS,
//! and a boxed trait object would never give it back.

use std::io::{BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

use base64::Engine;
use native_tls::TlsStream;

use crate::mail::imap::Credential;
use crate::mail::transport;
use crate::model::Account;

/// Per-command budget. Matches the 45 s lettre used; a slow relay queue must
/// not block the spawn_blocking thread forever.
const TIMEOUT: Duration = Duration::from_secs(45);
const MAX_REPLY_LINE_BYTES: usize = 8 * 1024;
const MAX_REPLY_BYTES: usize = 64 * 1024;
const MAX_REPLY_LINES: usize = 256;

/// The session's transport: plaintext before a STARTTLS upgrade, TLS after.
/// Boxed (`TlsStream` dwarfs `TcpStream`, so clippy wants the indirection) and
/// still convertible back to the raw `TcpStream` for the STARTTLS upgrade —
/// which is exactly why this is an enum rather than a trait object.
enum Wire {
    Plain(TcpStream),
    Tls(Box<TlsStream<TcpStream>>),
}

impl Read for Wire {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Wire::Plain(s) => s.read(buf),
            Wire::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Wire {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Wire::Plain(s) => s.write(buf),
            Wire::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Wire::Plain(s) => s.flush(),
            Wire::Tls(s) => s.flush(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Implicit TLS from the first byte (465).
    Tls,
    /// Plaintext, then `STARTTLS` before any credential or message.
    StartTls,
    /// No TLS at all (account opted in; LAN relay).
    Plain,
}

fn mode_for(acc: &Account) -> Mode {
    if acc.smtp.plain {
        Mode::Plain
    } else if acc.smtp.secure {
        Mode::Tls
    } else {
        Mode::StartTls
    }
}

/* -------------------------------------------------------------- wire helpers */

/// One SMTP reply: 3-digit code plus the text lines. A reply whose final line
/// has a space after the code is complete; `-` means "more lines follow".
struct Reply {
    code: u16,
    lines: Vec<String>,
}

impl Reply {
    fn ok(&self, expected: &[u16], what: &str) -> Result<(), String> {
        if expected.contains(&self.code) {
            Ok(())
        } else {
            Err(format!("{what} 失败 ({}): {}", self.code, self.text()))
        }
    }

    fn text(&self) -> String {
        self.lines.join(" ")
    }
}

/// Read a possibly-multiline reply. The BufReader owns the connection for the
/// whole session; a second reader would swallow buffered bytes and hang the
/// next command.
fn read_line_limited<R: std::io::BufRead>(reader: &mut R) -> Result<Option<Vec<u8>>, String> {
    let mut line = Vec::new();
    loop {
        let available = reader
            .fill_buf()
            .map_err(|e| format!("SMTP 读取失败: {e}"))?;
        if available.is_empty() {
            return if line.is_empty() {
                Ok(None)
            } else {
                Err("SMTP 响应行未完整结束".into())
            };
        }
        let newline = available.iter().position(|byte| *byte == b'\n');
        let take = newline.map_or(available.len(), |index| index + 1);
        if line.len().saturating_add(take) > MAX_REPLY_LINE_BYTES {
            return Err(format!("SMTP 响应行超过 {} 字节限制", MAX_REPLY_LINE_BYTES));
        }
        line.extend_from_slice(&available[..take]);
        reader.consume(take);
        if newline.is_some() {
            return Ok(Some(line));
        }
    }
}

fn read_reply<S: Read>(reader: &mut BufReader<S>) -> Result<Reply, String> {
    let mut lines = Vec::new();
    let mut total_bytes = 0usize;
    loop {
        let raw = read_line_limited(reader)?;
        let Some(raw) = raw else {
            return Err("SMTP 连接被服务器关闭".into());
        };
        total_bytes = total_bytes.saturating_add(raw.len());
        if total_bytes > MAX_REPLY_BYTES || lines.len() >= MAX_REPLY_LINES {
            return Err("SMTP 多行响应超过安全限制".into());
        }
        let line = raw.strip_suffix(b"\n").unwrap_or(&raw);
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.len() < 4 || !line[..3].iter().all(u8::is_ascii_digit) {
            return Err(format!(
                "SMTP 响应无法解析: {:?}",
                String::from_utf8_lossy(line)
            ));
        }
        let code = u16::from(line[0] - b'0') * 100
            + u16::from(line[1] - b'0') * 10
            + u16::from(line[2] - b'0');
        if line[3] != b'-' && line[3] != b' ' {
            return Err(format!(
                "SMTP 响应无法解析: {:?}",
                String::from_utf8_lossy(line)
            ));
        }
        let more = line[3] == b'-';
        lines.push(String::from_utf8_lossy(&line[4..]).into_owned());
        if !more {
            return Ok(Reply { code, lines });
        }
    }
}

fn command<S: Read + Write>(
    reader: &mut BufReader<S>,
    line: &str,
    what: &str,
    expect: &[u16],
) -> Result<Reply, String> {
    reader
        .get_mut()
        .write_all(format!("{line}\r\n").as_bytes())
        .and_then(|_| reader.get_mut().flush())
        .map_err(|e| format!("SMTP 写入失败: {e}"))?;
    let reply = read_reply(reader)?;
    reply.ok(expect, what)?;
    Ok(reply)
}

/// EHLO, used twice (before and after a STARTTLS upgrade).
fn ehlo<S: Read + Write>(reader: &mut BufReader<S>) -> Result<Reply, String> {
    // `localhost` is accepted everywhere; the client machine's hostname would
    // leak more than it buys.
    command(reader, "EHLO localhost", "EHLO", &[250])
}

/* -------------------------------------------------------------------- session */

/// Connect, negotiate encryption, EHLO, authenticate. Returns the session
/// ready for `MAIL FROM`.
fn open(acc: &Account, cred: &Credential) -> Result<BufReader<Wire>, String> {
    if acc.smtp.host.is_empty() {
        return Err("该账号没有配置 SMTP 服务器地址".into());
    }
    let host = acc.smtp.host.as_str();
    let stream = transport::dial(host, acc.smtp.port, crate::proxy::current().as_ref())
        .map_err(|e| format!("连接 {host}:{} 失败: {e}", acc.smtp.port))?;
    let _ = stream.set_read_timeout(Some(TIMEOUT));
    let _ = stream.set_write_timeout(Some(TIMEOUT));

    let reader = match mode_for(acc) {
        Mode::Tls => {
            let tls = transport::tls(host, acc.smtp.insecure, stream)
                .map_err(|e| format!("SMTP TLS 握手失败: {e}"))?;
            BufReader::new(Wire::Tls(Box::new(tls)))
        }
        Mode::Plain | Mode::StartTls => BufReader::new(Wire::Plain(stream)),
    };

    let mut reader = reader;
    read_reply(&mut reader)?.ok(&[220], "SMTP 欢迎语")?;

    if mode_for(acc) == Mode::StartTls {
        let ehlo_reply = ehlo(&mut reader)?;
        let offers = ehlo_reply
            .lines
            .iter()
            .any(|l| l.trim().eq_ignore_ascii_case("STARTTLS"));
        if !offers {
            return Err(format!(
                "{host} 没有提供 STARTTLS。若它是内网/本机中继，请在账号里把 SMTP 设为「不加密」；\
                 否则请改用 465 端口（隐式 TLS）"
            ));
        }
        command(&mut reader, "STARTTLS", "STARTTLS", &[220])?;
        // Recover the raw TCP stream and wrap it — this is why the transport
        // is an enum, not a boxed trait object.
        let Wire::Plain(plain) = reader.into_inner() else {
            unreachable!("a STARTTLS session starts in the clear");
        };
        let tls = transport::tls(host, acc.smtp.insecure, plain)
            .map_err(|e| format!("SMTP TLS 握手失败: {e}"))?;
        reader = BufReader::new(Wire::Tls(Box::new(tls)));
    }

    // First EHLO on Tls/Plain paths; second (mandatory per RFC 3207 §4) on the
    // STARTTLS path after the upgrade.
    ehlo(&mut reader)?;

    authenticate(acc, cred, &mut reader)?;
    Ok(reader)
}

fn authenticate<S: Read + Write>(
    acc: &Account,
    cred: &Credential,
    reader: &mut BufReader<S>,
) -> Result<(), String> {
    let user = if acc.username.is_empty() {
        acc.email.clone()
    } else {
        acc.username.clone()
    };
    match cred {
        Credential::OAuth(token) => auth_xoauth2(reader, &user, token),
        Credential::Password(password) => auth_password(reader, &user, password),
    }
}

fn auth_xoauth2<S: Read + Write>(
    reader: &mut BufReader<S>,
    user: &str,
    token: &str,
) -> Result<(), String> {
    let initial = base64::engine::general_purpose::STANDARD
        .encode(format!("user={user}\x01auth=Bearer {token}\x01\x01"));
    reader
        .get_mut()
        .write_all(format!("AUTH XOAUTH2 {initial}\r\n").as_bytes())
        .and_then(|_| reader.get_mut().flush())
        .map_err(|e| format!("SMTP 写入失败: {e}"))?;
    match read_reply(reader)? {
        Reply { code: 235, .. } => Ok(()),
        // SASL failure: the server sends the error as a 334 challenge; an
        // empty response makes it emit the final rejection we can quote.
        reply @ Reply { code: 334, .. } => {
            let detail = reply
                .lines
                .first()
                .and_then(|l| base64::engine::general_purpose::STANDARD.decode(l).ok())
                .map(|b| String::from_utf8_lossy(&b).to_string())
                .unwrap_or_default();
            let _ = reader.get_mut().write_all(b"\r\n");
            let _ = reader.get_mut().flush();
            let _ = read_reply(reader);
            Err(format!(
                "XOAUTH2 认证失败: {detail}（与 IMAP 同源：多数是令牌缺少邮件读写权限，请删除账号重新登录）"
            ))
        }
        reply => Err(format!(
            "XOAUTH2 认证失败 ({}): {}",
            reply.code,
            reply.text()
        )),
    }
}

fn auth_password<S: Read + Write>(
    reader: &mut BufReader<S>,
    user: &str,
    password: &str,
) -> Result<(), String> {
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    // AUTH PLAIN with the initial response, the shape every server supports.
    let plain = b64(&format!("\x00{user}\x00{password}"));
    reader
        .get_mut()
        .write_all(format!("AUTH PLAIN {plain}\r\n").as_bytes())
        .and_then(|_| reader.get_mut().flush())
        .map_err(|e| format!("SMTP 写入失败: {e}"))?;
    if let Reply { code: 235, .. } = read_reply(reader)? {
        return Ok(());
    }
    // Some servers only advertise LOGIN. Two steps: user, then password.
    command(reader, "AUTH LOGIN", "AUTH LOGIN", &[334])?;
    command(reader, &b64(user), "AUTH LOGIN 用户名", &[334])?;
    command(reader, &b64(password), "AUTH LOGIN 密码", &[235])?;
    Ok(())
}

/* ------------------------------------------------------------------- sending */

/// RFC 5321 §4.5.2 dot-stuffing over the whole rendered message.
///
/// The renderer emits CRLF endings, so a scan for `\r\n.` (plus a leading-dot
/// check) covers every line start. `mime::render` returns the raw bytes and
/// the message may carry legacy charsets, so this stays byte-level: UTF-8
/// multibyte sequences never match the ASCII pattern and are copied verbatim.
fn dot_stuff(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + 64);
    if raw.first() == Some(&b'.') {
        out.push(b'.');
    }
    let mut i = 0;
    while i < raw.len() {
        if raw[i..].starts_with(b"\r\n.") {
            out.extend_from_slice(b"\r\n..");
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    out
}

pub(crate) fn validate_address(email: &str, what: &str) -> Result<(), String> {
    if crate::util::is_valid_smtp_addr_spec(email) {
        Ok(())
    } else {
        Err(format!("{what}地址无效"))
    }
}

/// Send a rendered message. Returns the server's queue response text.
pub fn send(
    acc: &Account,
    cred: &Credential,
    outgoing: &crate::mail::mime::Outgoing,
) -> Result<String, String> {
    let raw = crate::mail::mime::render(outgoing);

    validate_address(&outgoing.from.email, "发件人")?;
    let mut recipients = Vec::new();
    for email in outgoing.envelope_recipients() {
        validate_address(email.as_str(), "收件人")?;
        recipients.push(email);
    }
    if recipients.is_empty() {
        return Err("至少需要一个收件人".into());
    }

    let mut reader = open(acc, cred)?;

    command(
        &mut reader,
        &format!("MAIL FROM:<{}>", outgoing.from.email),
        "MAIL FROM",
        &[250],
    )?;
    for email in &recipients {
        command(
            &mut reader,
            &format!("RCPT TO:<{email}>"),
            &format!("RCPT TO <{email}>"),
            &[250, 251],
        )?;
    }

    command(&mut reader, "DATA", "DATA", &[354])?;
    let mut payload = dot_stuff(&raw);
    if !payload.ends_with(b"\r\n") {
        payload.extend_from_slice(b"\r\n");
    }
    payload.extend_from_slice(b".\r\n");
    reader
        .get_mut()
        .write_all(&payload)
        .and_then(|_| reader.get_mut().flush())
        .map_err(|e| format!("SMTP 写入失败: {e}"))?;
    let reply = read_reply(&mut reader)?;
    reply.ok(&[250], "邮件提交")?;

    // QUIT is courtesy; the message is already accepted.
    let _ = reader.get_mut().write_all(b"QUIT\r\n");
    let _ = reader.get_mut().flush();

    Ok(reply.text())
}

/* --------------------------------------------------------------------- tests */

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_flags_win_over_the_port() {
        let mut acc: Account = serde_json::from_value(serde_json::json!({
            "id": "acc_1",
            "providerId": "custom",
            "email": "ada@example.com"
        }))
        .expect("account fixture");
        acc.smtp.port = 587;
        assert_eq!(mode_for(&acc), Mode::StartTls);
        acc.smtp.secure = true;
        assert_eq!(mode_for(&acc), Mode::Tls);
        acc.smtp.plain = true;
        assert_eq!(mode_for(&acc), Mode::Plain);
    }

    #[test]
    fn replies_are_parsed_multiline() {
        let wire: &[u8] = b"250-mail.example.org\r\n250-PIPELINING\r\n250 8BITMIME\r\n";
        let mut reader = BufReader::new(wire);
        let reply = read_reply(&mut reader).expect("reply");
        assert_eq!(reply.code, 250);
        assert_eq!(
            reply.lines,
            vec!["mail.example.org", "PIPELINING", "8BITMIME"]
        );
        assert_eq!(reply.text(), "mail.example.org PIPELINING 8BITMIME");
    }

    #[test]
    fn replies_fail_on_garbage_or_eof() {
        let wire: &[u8] = b"oops\r\n";
        let mut reader = BufReader::new(wire);
        assert!(read_reply(&mut reader).is_err());
        let empty: &[u8] = b"";
        let mut reader = BufReader::new(empty);
        assert!(read_reply(&mut reader).is_err());
    }

    #[test]
    fn oversized_smtp_lines_and_multiline_replies_are_rejected() {
        let mut long_line = b"250 ".to_vec();
        long_line.extend(std::iter::repeat_n(b'x', MAX_REPLY_LINE_BYTES));
        long_line.extend_from_slice(b"\r\n");
        let mut reader = BufReader::new(long_line.as_slice());
        assert!(read_reply(&mut reader)
            .err()
            .unwrap()
            .contains("响应行超过"));

        let mut many_lines = Vec::new();
        for _ in 0..=MAX_REPLY_LINES {
            many_lines.extend_from_slice(b"250-more\r\n");
        }
        let mut reader = BufReader::new(many_lines.as_slice());
        assert!(read_reply(&mut reader).err().unwrap().contains("多行响应"));
    }

    #[test]
    fn non_ascii_smtp_status_prefix_is_rejected_without_panicking() {
        let wire: &[u8] = "é50 nope\r\n".as_bytes();
        let mut reader = BufReader::new(wire);
        assert!(read_reply(&mut reader).is_err());
    }

    #[test]
    fn dot_stuffing_escapes_leading_dots_and_keeps_utf8() {
        assert_eq!(dot_stuff(b"hello\r\n.world\r\n"), b"hello\r\n..world\r\n");
        assert_eq!(dot_stuff(b".first"), b"..first");
        assert_eq!(dot_stuff(b"plain"), b"plain");
        assert_eq!(
            dot_stuff("中文\r\n.点".as_bytes()),
            "中文\r\n..点".as_bytes()
        );
    }

    #[test]
    fn addresses_are_rejected_before_any_network_io() {
        assert!(validate_address("ada@example.com", "收件人").is_ok());
        assert!(validate_address("\"a@b\"@example.com", "收件人").is_ok());
        assert!(validate_address("ada@[IPv6:2001:db8::1]", "收件人").is_ok());
        assert!(validate_address("", "收件人").is_err());
        assert!(validate_address("ada@ example.com", "收件人").is_err());
        assert!(validate_address("<a@b>", "发件人").is_err());
        assert!(validate_address("ada@example.com\r\nBCC: x@y", "发件人").is_err());
    }

    #[test]
    fn xoauth2_initial_response_round_trips() {
        use base64::Engine;
        let raw = "user=a\x01auth=Bearer t\x01\x01";
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw);
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .expect("decode");
        assert_eq!(decoded, raw.as_bytes());
    }
}
