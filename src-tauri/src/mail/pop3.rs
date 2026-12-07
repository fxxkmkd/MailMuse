//! POP3 transport, hand-rolled on top of `native-tls`.
//!
//! Only ~200 lines of protocol, and the alternative (a short-lived crate with
//! its own TLS stack) would drag in a second TLS implementation for no gain.
//! POP3 cannot report flags or folders, so results are mapped onto a single
//! synthetic inbox.
//!
//! Three encryption modes are supported, because auto-discovery finds all of
//! them in the wild: implicit TLS (995), STARTTLS (110, or any port when the
//! server advertises `STLS`), and no TLS at all (a relay on localhost or a
//! trusted LAN, where the account explicitly opts in).

use std::io::{Read, Write};
use std::net::TcpStream;

use native_tls::TlsStream;

use crate::mail::imap::{Credential, RemoteMessage};
use crate::mail::mime;
use crate::model::{Account, Flags};

/// Both `TcpStream` and `TlsStream<TcpStream>` are `Read + Write`; POP3 doesn't
/// care which one it is talking to.
trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

type Conn = Box<dyn Stream>;

enum Mode {
    Tls,
    StartTls,
    Plain,
}

/// Implicit TLS on the standard port, STARTTLS everywhere else — unless the
/// account pins either behaviour explicitly (`secure` / `plain`).
fn mode_for(acc: &Account) -> Mode {
    if acc.pop3.plain {
        return Mode::Plain;
    }
    if acc.pop3.secure || acc.pop3.port == 995 {
        return Mode::Tls;
    }
    Mode::StartTls
}

fn tls_stream(acc: &Account, stream: TcpStream) -> Result<TlsStream<TcpStream>, String> {
    // SNI stays the original domain; the tunnel (if any) carried only bytes.
    crate::mail::transport::tls(acc.pop3.host.as_str(), acc.pop3.insecure, stream)
}

fn tcp(acc: &Account) -> Result<TcpStream, String> {
    let stream = crate::mail::transport::dial(
        acc.pop3.host.as_str(),
        acc.pop3.port,
        crate::proxy::current().as_ref(),
    )
    .map_err(|e| format!("连接 {}:{} 失败: {e}", acc.pop3.host, acc.pop3.port))?;
    // 30s per round-trip; `transport::dial` already applied its default
    // timeouts, tightened here for POP3's one-shot session shape.
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(30)));
    Ok(stream)
}

/// Connect, negotiate encryption, and consume the `+OK` greeting. Callers get
/// a session ready for `USER` / `PASS`.
fn connect(acc: &Account) -> Result<Conn, String> {
    if acc.pop3.host.is_empty() {
        return Err("该账号没有配置 POP3 服务器地址".into());
    }
    let stream = tcp(acc)?;

    match mode_for(acc) {
        Mode::Tls => {
            let mut conn: Conn = Box::new(tls_stream(acc, stream)?);
            expect_ok(&mut *conn, "POP3 欢迎语")?;
            Ok(conn)
        }
        Mode::Plain => {
            let mut conn: Conn = Box::new(stream);
            expect_ok(&mut *conn, "POP3 欢迎语")?;
            Ok(conn)
        }
        Mode::StartTls => {
            let mut plain = stream;
            expect_ok(&mut plain, "POP3 欢迎语")?;
            send(&mut plain, "STLS")?;
            match expect_ok(&mut plain, "POP3 STLS") {
                Ok(_) => Ok(Box::new(tls_stream(acc, plain)?)),
                Err(err) => Err(format!(
                    "{err}。该服务器没有提供 STLS，若它是内网/本机中继，请在账号里把 POP3 设为「不加密」；否则改用 IMAP。"
                )),
            }
        }
    }
}

fn send(conn: &mut dyn Stream, line: &str) -> Result<(), String> {
    conn.write_all(format!("{line}\r\n").as_bytes())
        .map_err(|e| format!("POP3 写入失败: {e}"))?;
    conn.flush().map_err(|e| format!("POP3 写入失败: {e}"))
}

/// Read one line as raw bytes. POP3 control lines are ASCII, but a RETR
/// response carries the full RFC 822 message which may contain non-UTF-8
/// bytes (legacy charsets, binary attachment boundaries). Decoding to
/// `String` would fail on the first non-UTF-8 byte and lose the whole message;
/// reading bytes sidesteps that entirely.
const MAX_POP3_LINE_BYTES: usize = 8 * 1024 * 1024;
const MAX_POP3_RESPONSE_BYTES: usize = crate::blob::MAX_BLOB;

fn read_line_bytes(conn: &mut dyn Stream) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    loop {
        let mut one = [0u8; 1];
        let read = conn
            .read(&mut one)
            .map_err(|e| format!("POP3 读取失败: {e}"))?;
        if read == 0 {
            return Err("POP3 连接被服务器关闭".into());
        }
        if one[0] == b'\n' {
            break;
        }
        if buf.len() >= MAX_POP3_LINE_BYTES {
            return Err("POP3 响应行超过 8 MiB 大小限制".into());
        }
        buf.push(one[0]);
    }
    // Strip a trailing CR if present.
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(buf)
}

/// Read a multi-line response (RETR / UIDL / LIST) until the lone `.`
/// terminator, as raw bytes per line so message bodies survive intact.
fn read_multiline_bytes(conn: &mut dyn Stream) -> Result<Vec<Vec<u8>>, String> {
    read_multiline_bytes_limited(conn, MAX_POP3_LINE_BYTES, MAX_POP3_RESPONSE_BYTES)
}

fn read_multiline_bytes_limited(
    conn: &mut dyn Stream,
    line_limit: usize,
    response_limit: usize,
) -> Result<Vec<Vec<u8>>, String> {
    let mut lines = Vec::new();
    let mut total_bytes = 0usize;
    loop {
        let line = read_line_bytes(conn)?;
        if line == b"." {
            break;
        }
        if line.len() > line_limit {
            return Err(format!("POP3 响应行超过 {line_limit} 字节限制"));
        }
        total_bytes = total_bytes.saturating_add(line.len()).saturating_add(2);
        if total_bytes > response_limit {
            return Err(format!("POP3 多行响应超过 {response_limit} 字节限制"));
        }
        // RFC 1939 dot-stuffing: a leading `..` in a line represents a single
        // `.` in the original. Strip exactly one leading dot.
        let unescaped = if line.starts_with(b"..") {
            &line[1..]
        } else {
            &line[..]
        };
        lines.push(unescaped.to_vec());
    }
    Ok(lines)
}

fn newest_unknown_entries(
    entries: &[(u32, u32, String)],
    known: &std::collections::HashSet<u32>,
    limit: usize,
) -> Vec<(u32, u32)> {
    entries
        .iter()
        .rev()
        .filter(|(_, uid, _)| !known.contains(uid))
        .take(limit)
        .map(|(seq, uid, _)| (*seq, *uid))
        .collect()
}

fn expect_ok<S: Read + ?Sized>(conn: &mut S, what: &str) -> Result<String, String> {
    let mut buf = Vec::new();
    loop {
        let mut one = [0u8; 1];
        let read = conn
            .read(&mut one)
            .map_err(|e| format!("POP3 读取失败: {e}"))?;
        if read == 0 {
            return Err(format!("{what} 失败: 连接被服务器关闭"));
        }
        if one[0] == b'\n' {
            break;
        }
        if one[0] != b'\r' {
            if buf.len() >= 4 * 1024 {
                return Err(format!("{what} 失败: POP3 状态行超过 4 KiB 限制"));
            }
            buf.push(one[0]);
        }
    }
    let line = String::from_utf8_lossy(&buf).to_string();
    if line.starts_with("+OK") {
        Ok(line)
    } else {
        Err(format!("{what} 失败: {line}"))
    }
}

fn hash_uidl(uidl: &str) -> u32 {
    // FNV-1a, stable across runs; POP3 has no numeric UID so we synthesise one.
    let mut hash: u32 = 2_166_136_261;
    for byte in uidl.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(16_777_619);
    }
    hash
}

/// Download the newest `limit` messages, skipping any UID in `known`.
///
/// `UIDL` is one cheap command that lists every message on the server, so the
/// poll can decide what to `RETR` before transferring anything. The old
/// all-or-nothing version re-downloaded the last 60 whole messages on every
/// 20-second tick, which on a 5 MB-per-message mailbox is a quarter of a
/// gigabyte per hour of pure waste.
pub fn fetch_recent(
    acc: &Account,
    cred: &Credential,
    limit: u32,
    known: &std::collections::HashSet<u32>,
) -> Result<Vec<RemoteMessage>, String> {
    let password = match cred {
        Credential::Password(p) => p.clone(),
        Credential::OAuth(_) => return Err("POP3 仅支持密码/授权码登录，请改用 IMAP".into()),
    };

    let mut conn = connect(acc)?;

    let user = if acc.username.is_empty() {
        acc.email.clone()
    } else {
        acc.username.clone()
    };
    send(&mut *conn, &format!("USER {user}"))?;
    expect_ok(&mut *conn, "POP3 USER")?;
    send(&mut *conn, &format!("PASS {password}"))?;
    expect_ok(&mut *conn, "POP3 登录")?;

    send(&mut *conn, "UIDL")?;
    expect_ok(&mut *conn, "POP3 UIDL")?;
    let uidl_lines = read_multiline_bytes(&mut *conn)?;

    let mut entries: Vec<(u32, u32, String)> = Vec::new(); // (seq, uid, uidl)
    for line in uidl_lines {
        // UIDL lines are server-generated ASCII; lossy conversion is safe and
        // never rejects a message over a stray high byte.
        let text = String::from_utf8_lossy(&line);
        let mut parts = text.split_whitespace();
        let seq = parts.next().and_then(|s| s.parse::<u32>().ok());
        let uidl = parts.next().unwrap_or_default().to_string();
        if let Some(seq) = seq {
            entries.push((seq, hash_uidl(&uidl), uidl));
        }
    }

    let mut out = Vec::new();
    // Filter known UIDs before applying the batch limit. Otherwise a stable
    // newest window can permanently hide older, newly-arrived mail.
    for (seq, uid) in newest_unknown_entries(&entries, known, limit as usize) {
        // Already stored and POP3 has no flags to refresh: skip the transfer
        // entirely instead of downloading the message again.
        send(&mut *conn, &format!("RETR {seq}"))?;
        match expect_ok(&mut *conn, "POP3 RETR") {
            Ok(_) => {}
            Err(_) => continue,
        }
        // Assemble the message as raw bytes — the body may be in a legacy
        // charset or contain binary attachment boundaries that are not valid
        // UTF-8. `mime::parse` takes `&[u8]` and handles decoding itself.
        let mut bytes: Vec<u8> = Vec::new();
        for line in read_multiline_bytes(&mut *conn)? {
            bytes.extend_from_slice(&line);
            bytes.extend_from_slice(b"\r\n");
        }
        out.push(RemoteMessage {
            uid,
            flags: Flags::default(),
            parsed: mime::parse(&bytes),
        });
    }

    let _ = send(&mut *conn, "QUIT");
    Ok(out)
}

pub fn test(acc: &Account, cred: &Credential) -> Result<(), String> {
    let password = match cred {
        Credential::Password(p) => p.clone(),
        Credential::OAuth(_) => return Err("POP3 仅支持密码登录".into()),
    };
    let mut conn = connect(acc)?;
    let user = if acc.username.is_empty() {
        acc.email.clone()
    } else {
        acc.username.clone()
    };
    send(&mut *conn, &format!("USER {user}"))?;
    expect_ok(&mut *conn, "POP3 USER")?;
    send(&mut *conn, &format!("PASS {password}"))?;
    expect_ok(&mut *conn, "POP3 登录")?;
    let _ = send(&mut *conn, "QUIT");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(port: u16, secure: bool, plain: bool) -> Account {
        let mut acc: Account = serde_json::from_value(serde_json::json!({
            "id": "acc_1",
            "providerId": "custom",
            "email": "ada@example.com"
        }))
        .expect("account fixture");
        acc.pop3.host = "pop.example.com".into();
        acc.pop3.port = port;
        acc.pop3.secure = secure;
        acc.pop3.plain = plain;
        acc
    }

    fn mode_name(mode: Mode) -> &'static str {
        match mode {
            Mode::Tls => "tls",
            Mode::StartTls => "starttls",
            Mode::Plain => "plain",
        }
    }

    #[test]
    fn implicit_tls_on_995() {
        assert_eq!(mode_name(mode_for(&account(995, false, false))), "tls");
    }

    #[test]
    fn port_110_starts_in_clear_text() {
        assert_eq!(mode_name(mode_for(&account(110, false, false))), "starttls");
    }

    #[test]
    fn explicit_flags_win_over_the_port_convention() {
        assert_eq!(mode_name(mode_for(&account(110, true, false))), "tls");
        assert_eq!(mode_name(mode_for(&account(995, true, true))), "plain");
    }

    #[test]
    fn expect_ok_accepts_and_rejects() {
        let mut ok: &[u8] = b"+OK ready\r\n";
        assert!(expect_ok(&mut ok, "greeting").is_ok());
        let mut err: &[u8] = b"-ERR nope\r\n";
        assert!(expect_ok(&mut err, "greeting").is_err());
    }

    #[test]
    fn unknown_uidls_are_filtered_before_the_batch_limit() {
        let entries: Vec<_> = (1..=125)
            .map(|seq| (seq, seq, format!("uid-{seq}")))
            .collect();
        let mut known = std::collections::HashSet::new();
        let first = newest_unknown_entries(&entries, &known, 60);
        assert_eq!(first.len(), 60);
        for (_, uid) in &first {
            known.insert(*uid);
        }
        let second = newest_unknown_entries(&entries, &known, 60);
        assert_eq!(second.len(), 60);
        for (_, uid) in &second {
            known.insert(*uid);
        }
        let third = newest_unknown_entries(&entries, &known, 60);
        assert_eq!(third.len(), 5);
        for (_, uid) in third {
            known.insert(uid);
        }
        assert!(newest_unknown_entries(&entries, &known, 60).is_empty());
    }

    #[test]
    fn oversized_pop_multiline_responses_are_rejected() {
        let mut line = std::io::Cursor::new(b"12345\r\n.\r\n".to_vec());
        assert!(read_multiline_bytes_limited(&mut line, 4, 100).is_err());

        let mut body = std::io::Cursor::new(b"123\r\n456\r\n.\r\n".to_vec());
        assert!(read_multiline_bytes_limited(&mut body, 100, 8).is_err());
    }
}
