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

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Mutex, OnceLock};

use native_tls::TlsStream;

use crate::mail::imap::{Credential, RemoteMessage};
use crate::mail::mime;
use crate::model::{Account, Flags};

/// Both `TcpStream` and `TlsStream<TcpStream>` are `Read + Write`; POP3 doesn't
/// care which one it is talking to.
trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

type RawConn = Box<dyn Stream>;

struct ActiveSocket {
    account_id: String,
    id: u64,
}

impl Drop for ActiveSocket {
    fn drop(&mut self) {
        let mut sockets = active_sockets().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(account) = sockets.get_mut(&self.account_id) {
            account.remove(&self.id);
            if account.is_empty() {
                sockets.remove(&self.account_id);
            }
        }
    }
}

struct Conn {
    inner: RawConn,
    _active_socket: ActiveSocket,
}

impl std::ops::Deref for Conn {
    type Target = dyn Stream;

    fn deref(&self) -> &Self::Target {
        &*self.inner
    }
}

impl std::ops::DerefMut for Conn {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut *self.inner
    }
}

fn cancelled_accounts() -> &'static Mutex<std::collections::HashSet<String>> {
    static CANCELLED: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    CANCELLED.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

fn active_sockets() -> &'static Mutex<HashMap<String, HashMap<u64, TcpStream>>> {
    static ACTIVE: OnceLock<Mutex<HashMap<String, HashMap<u64, TcpStream>>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_cancelled(account_id: &str) -> bool {
    cancelled_accounts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(account_id)
}

fn track_active_socket(account_id: &str, socket: &TcpStream) -> Result<ActiveSocket, String> {
    if is_cancelled(account_id) {
        return Err("邮箱正在移除，已取消当前 POP3 操作".into());
    }
    let duplicate = socket
        .try_clone()
        .map_err(|e| format!("复制 POP3 取消句柄失败: {e}"))?;
    static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    active_sockets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(account_id.to_string())
        .or_default()
        .insert(id, duplicate);
    // Close the race where removal begins as the socket enters the registry.
    if is_cancelled(account_id) {
        if let Some(socket) = active_sockets()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(account_id)
            .and_then(|active| active.get(&id))
        {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
    Ok(ActiveSocket {
        account_id: account_id.to_string(),
        id,
    })
}

/// Interrupt active POP3 reads/writes and reject reconnects while removal is
/// waiting for the account's in-flight sync to release its lock.
pub fn cancel_account_sessions(account_id: &str) {
    cancelled_accounts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(account_id.to_string());
    if let Some(sockets) = active_sockets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(account_id)
    {
        for socket in sockets.values() {
            let _ = socket.shutdown(std::net::Shutdown::Both);
        }
    }
}

pub fn finish_account_session_cancellation(account_id: &str) {
    cancelled_accounts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(account_id);
}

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
    let active_socket = track_active_socket(&acc.id, &stream)?;

    let inner: RawConn = match mode_for(acc) {
        Mode::Tls => {
            let mut conn: RawConn = Box::new(tls_stream(acc, stream)?);
            expect_ok(&mut *conn, "POP3 欢迎语")?;
            conn
        }
        Mode::Plain => {
            let mut conn: RawConn = Box::new(stream);
            expect_ok(&mut *conn, "POP3 欢迎语")?;
            conn
        }
        Mode::StartTls => {
            let mut plain = stream;
            expect_ok(&mut plain, "POP3 欢迎语")?;
            send(&mut plain, "STLS")?;
            match expect_ok(&mut plain, "POP3 STLS") {
                Ok(_) => Box::new(tls_stream(acc, plain)?),
                Err(err) => {
                    return Err(format!(
                        "{err}。该服务器没有提供 STLS，若它是内网/本机中继，请在账号里把 POP3 设为「不加密」；否则改用 IMAP。"
                    ));
                }
            }
        }
    };
    Ok(Conn {
        inner,
        _active_socket: active_socket,
    })
}

fn send(conn: &mut dyn Stream, line: &str) -> Result<(), String> {
    if line.bytes().any(|byte| byte.is_ascii_control()) {
        return Err("POP3 命令包含无效控制字符".into());
    }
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
const MAX_POP3_DRAIN_BYTES: usize = MAX_POP3_RESPONSE_BYTES.saturating_mul(2);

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
    let mut wire_bytes = 0usize;
    loop {
        let line = read_line_bytes(conn)?;
        if line == b"." {
            break;
        }
        if line.len() > line_limit {
            return Err(format!("POP3 响应行超过 {line_limit} 字节限制"));
        }
        wire_bytes = wire_bytes.saturating_add(line.len()).saturating_add(2);
        if wire_bytes > response_limit.saturating_mul(2) {
            return Err("POP3 多行响应超过安全传输限制".into());
        }
        // RFC 1939 dot-stuffing adds one byte on the wire. Count the decoded
        // message size so an exactly-at-limit RFC822 message is not rejected
        // merely because one or more body lines start with a dot.
        let unescaped = if line.starts_with(b"..") {
            &line[1..]
        } else {
            &line[..]
        };
        total_bytes = total_bytes
            .saturating_add(unescaped.len())
            .saturating_add(2);
        if total_bytes > response_limit {
            return Err(format!("POP3 多行响应超过 {response_limit} 字节限制"));
        }
        lines.push(unescaped.to_vec());
    }
    Ok(lines)
}

enum RetrievedMessage {
    Complete(Vec<u8>),
    Oversized,
}

/// Read a RETR response into one bounded buffer. If LIST underreported size,
/// drain a limited amount through the terminator so the next RETR stays in
/// sync, but retain no bytes after the configured message cap.
fn read_message_limited(conn: &mut dyn Stream) -> Result<RetrievedMessage, String> {
    read_message_limited_with(conn, MAX_POP3_RESPONSE_BYTES, MAX_POP3_DRAIN_BYTES)
}

fn read_message_limited_with(
    conn: &mut dyn Stream,
    response_limit: usize,
    drain_limit: usize,
) -> Result<RetrievedMessage, String> {
    let mut bytes = Vec::new();
    let mut total_bytes = 0usize;
    let mut wire_bytes = 0usize;
    let mut oversized = false;
    loop {
        let line = read_line_bytes(conn)?;
        if line == b"." {
            return Ok(if oversized {
                RetrievedMessage::Oversized
            } else {
                RetrievedMessage::Complete(bytes)
            });
        }
        if line.len() > MAX_POP3_LINE_BYTES {
            return Err("POP3 邮件行超过大小限制".into());
        }
        wire_bytes = wire_bytes.saturating_add(line.len()).saturating_add(2);
        if wire_bytes > drain_limit {
            return Err("POP3 超大邮件超过安全排空限制，已关闭本次同步".into());
        }
        let unescaped = if line.starts_with(b"..") {
            &line[1..]
        } else {
            &line[..]
        };
        total_bytes = total_bytes
            .saturating_add(unescaped.len())
            .saturating_add(2);
        if total_bytes > response_limit {
            oversized = true;
            bytes.clear();
            continue;
        }
        if !oversized {
            bytes.extend_from_slice(unescaped);
            bytes.extend_from_slice(b"\r\n");
        }
    }
}

fn parse_list_sizes(lines: &[Vec<u8>]) -> HashMap<u32, usize> {
    lines
        .iter()
        .filter_map(|line| {
            let line = std::str::from_utf8(line).ok()?;
            let mut parts = line.split_ascii_whitespace();
            let seq = parts.next()?.parse::<u32>().ok()?;
            let size = parts.next()?.parse::<usize>().ok()?;
            (seq > 0).then_some((seq, size))
        })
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

fn hash_uidl_with_salt(uidl: &str, salt: u32) -> u32 {
    if salt == 0 {
        return hash_uidl(uidl);
    }
    hash_uidl(&format!("{uidl}\0{salt}"))
}

fn newest_unknown_entries(
    entries: &[(u32, u32, String)],
    known_uidls: &std::collections::HashSet<String>,
    known_uids: &std::collections::HashSet<u32>,
    legacy_uids: &std::collections::HashSet<u32>,
    limit: usize,
) -> Vec<(u32, u32, String)> {
    // A broken server can repeat one UIDL for multiple sequence numbers. Keep
    // only its newest occurrence so one stable local id cannot be overwritten
    // by a different RETR response later in the same batch.
    let mut seen_uidls = std::collections::HashSet::new();
    let mut unknown = Vec::new();
    for entry in entries.iter().rev() {
        let uidl = &entry.2;
        if !uidl.is_empty() && !known_uidls.contains(uidl) && seen_uidls.insert(uidl.clone()) {
            unknown.push(entry.clone());
        }
    }

    // Rows written by older versions did not persist UIDL. Reuse their local
    // number for one matching server UIDL so the first migration refreshes the
    // existing row instead of duplicating it. If two UIDLs hash to that same
    // number, only the newest one gets it; the rest are assigned free stable
    // numbers and are still fetched.
    let mut assigned_legacy = std::collections::HashSet::new();
    let mut resolved = std::collections::HashMap::<String, u32>::new();
    for (_, hash, uidl) in entries.iter().rev() {
        if known_uidls.contains(uidl) || !legacy_uids.contains(hash) {
            continue;
        }
        if assigned_legacy.insert(*hash) {
            resolved.insert(uidl.clone(), *hash);
        }
    }

    let mut occupied = known_uids.clone();
    occupied.extend(resolved.values().copied());
    let mut to_allocate = unknown
        .iter()
        .filter(|(_, _, uidl)| !resolved.contains_key(uidl))
        .map(|(_, _, uidl)| uidl.clone())
        .collect::<Vec<_>>();
    to_allocate.sort();
    to_allocate.dedup();
    for uidl in to_allocate {
        let mut salt = 0u32;
        let uid = loop {
            let candidate = hash_uidl_with_salt(&uidl, salt);
            if occupied.insert(candidate) {
                break candidate;
            }
            salt = salt.wrapping_add(1);
            if salt == 0 {
                // Exhausting the entire u32 space is not realistic, but fail
                // closed rather than loop forever if the assumption changes.
                return Vec::new();
            }
        };
        resolved.insert(uidl, uid);
    }

    unknown
        .into_iter()
        .filter_map(|(seq, _, uidl)| resolved.get(&uidl).map(|uid| (seq, *uid, uidl)))
        .take(limit)
        .collect()
}

pub struct FetchBatch {
    pub messages: Vec<(String, RemoteMessage)>,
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
    known_uidls: &std::collections::HashSet<String>,
    known_uids: &std::collections::HashSet<u32>,
    legacy_uids: &std::collections::HashSet<u32>,
) -> Result<FetchBatch, String> {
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
        if let Some(seq) = seq.filter(|seq| *seq > 0 && !uidl.is_empty()) {
            entries.push((seq, hash_uidl(&uidl), uidl));
        }
    }

    send(&mut *conn, "LIST")?;
    expect_ok(&mut *conn, "POP3 LIST")?;
    let sizes = parse_list_sizes(&read_multiline_bytes(&mut *conn)?);
    let mut skipped_uidls = std::collections::HashSet::new();
    let eligible: Vec<_> = entries
        .iter()
        .filter(|(seq, _, uidl)| {
            if known_uidls.contains(uidl) {
                return false;
            }
            match sizes.get(seq) {
                Some(size) if *size <= MAX_POP3_RESPONSE_BYTES => true,
                _ => {
                    skipped_uidls.insert(uidl.clone());
                    false
                }
            }
        })
        .cloned()
        .collect();

    // Filter known UIDLs before applying the batch limit. Otherwise a stable
    // newest window can permanently hide older, newly-arrived mail.
    let mut messages = Vec::new();
    let mut body_bytes = 0usize;
    let mut connection_usable = true;
    for (seq, uid, uidl) in newest_unknown_entries(
        &eligible,
        known_uidls,
        known_uids,
        legacy_uids,
        limit as usize,
    ) {
        let Some(size) = sizes.get(&seq).copied() else {
            skipped_uidls.insert(uidl);
            continue;
        };
        if size > MAX_POP3_RESPONSE_BYTES {
            skipped_uidls.insert(uidl);
            continue;
        }
        let remaining = MAX_POP3_RESPONSE_BYTES.saturating_sub(body_bytes);
        if remaining == 0 || size > remaining {
            break;
        }
        // Already stored and POP3 has no flags to refresh: skip the transfer
        // entirely instead of downloading the message again.
        send(&mut *conn, &format!("RETR {seq}"))?;
        match expect_ok(&mut *conn, "POP3 RETR") {
            Ok(_) => {}
            Err(error) if error.contains("失败: -ERR") => continue,
            Err(error) => return Err(error),
        }
        let bytes = match read_message_limited(&mut *conn) {
            Ok(RetrievedMessage::Complete(bytes)) => bytes,
            Ok(RetrievedMessage::Oversized) => {
                skipped_uidls.insert(uidl);
                continue;
            }
            Err(error) if error.contains("安全排空限制") => {
                skipped_uidls.insert(uidl);
                crate::trace::log("pop3 | 邮件大小与 LIST 不符，连接已关闭以避免协议错位");
                connection_usable = false;
                break;
            }
            Err(error) => return Err(error),
        };
        if bytes.len() > remaining {
            // LIST may be inaccurate. The whole response was drained safely,
            // and this UIDL remains unknown so the next bounded batch can retry.
            break;
        }
        body_bytes = body_bytes.saturating_add(bytes.len());
        messages.push((
            uidl,
            RemoteMessage {
                uid,
                flags: Flags::default(),
                parsed: mime::parse(&bytes),
                body_pending: false,
            },
        ));
    }

    if !skipped_uidls.is_empty() {
        crate::trace::log(&format!(
            "pop3 | 跳过 {} 封超过 48 MiB 或无法确认大小的邮件",
            skipped_uidls.len()
        ));
    }
    if connection_usable {
        let _ = send(&mut *conn, "QUIT");
    }
    Ok(FetchBatch { messages })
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
    fn account_removal_closes_pop3_socket_and_blocks_reconnects() {
        let account_id = format!(
            "pop3-cancel-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let peer = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut byte = [0u8; 1];
            match socket.read(&mut byte) {
                Ok(0) | Err(_) => true,
                Ok(_) => false,
            }
        });

        let socket = TcpStream::connect(address).unwrap();
        let active = track_active_socket(&account_id, &socket).unwrap();
        cancel_account_sessions(&account_id);

        assert!(peer.join().unwrap(), "peer should observe the socket close");
        assert!(track_active_socket(&account_id, &socket).is_err());
        drop(active);
        finish_account_session_cancellation(&account_id);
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
        let mut used_uids = std::collections::HashSet::new();
        let legacy = std::collections::HashSet::new();
        let first = newest_unknown_entries(&entries, &known, &used_uids, &legacy, 60);
        assert_eq!(first.len(), 60);
        for (_, uid, uidl) in &first {
            known.insert(uidl.clone());
            used_uids.insert(*uid);
        }
        let second = newest_unknown_entries(&entries, &known, &used_uids, &legacy, 60);
        assert_eq!(second.len(), 60);
        for (_, uid, uidl) in &second {
            known.insert(uidl.clone());
            used_uids.insert(*uid);
        }
        let third = newest_unknown_entries(&entries, &known, &used_uids, &legacy, 60);
        assert_eq!(third.len(), 5);
        for (_, uid, uidl) in third {
            known.insert(uidl);
            used_uids.insert(uid);
        }
        assert!(newest_unknown_entries(&entries, &known, &used_uids, &legacy, 60).is_empty());
    }

    #[test]
    fn colliding_short_uids_do_not_hide_distinct_uidls() {
        let entries = vec![(1, 42, "uidl-a".to_string()), (2, 42, "uidl-b".to_string())];
        let known = std::collections::HashSet::from(["uidl-a".to_string()]);
        let used_uids = std::collections::HashSet::from([42]);
        let legacy = std::collections::HashSet::new();
        let fetched = newest_unknown_entries(&entries, &known, &used_uids, &legacy, 60);
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].0, 2);
        assert_eq!(fetched[0].2, "uidl-b");
        assert_ne!(
            fetched[0].1, 42,
            "a collision must not overwrite the known row"
        );
    }

    #[test]
    fn legacy_uid_hash_collision_fetches_both_and_keeps_one_old_key() {
        let entries = vec![(1, 42, "uidl-a".to_string()), (2, 42, "uidl-b".to_string())];
        let known = std::collections::HashSet::new();
        let used_uids = std::collections::HashSet::from([42]);
        let legacy = std::collections::HashSet::from([42]);
        let fetched = newest_unknown_entries(&entries, &known, &used_uids, &legacy, 60);
        assert_eq!(fetched.len(), 2);
        assert_eq!(fetched[0].1, 42);
        assert_ne!(fetched[0].1, fetched[1].1);
    }

    #[test]
    fn repeated_server_uidls_fetch_only_the_newest_sequence() {
        let entries = vec![
            (1, hash_uidl("broken-uidl"), "broken-uidl".to_string()),
            (2, hash_uidl("broken-uidl"), "broken-uidl".to_string()),
        ];
        let fetched = newest_unknown_entries(
            &entries,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            60,
        );
        assert_eq!(fetched.len(), 1);
        assert_eq!(fetched[0].0, 2);
    }

    #[test]
    fn pop3_commands_reject_embedded_line_breaks_before_writing() {
        let mut wire = std::io::Cursor::new(Vec::<u8>::new());
        assert!(send(&mut wire, "USER alice\r\nDELE 1").is_err());
        assert!(wire.get_ref().is_empty());
    }

    #[test]
    fn oversized_pop_multiline_responses_are_rejected() {
        let mut line = std::io::Cursor::new(b"12345\r\n.\r\n".to_vec());
        assert!(read_multiline_bytes_limited(&mut line, 4, 100).is_err());

        let mut body = std::io::Cursor::new(b"123\r\n456\r\n.\r\n".to_vec());
        assert!(read_multiline_bytes_limited(&mut body, 100, 8).is_err());
    }

    #[test]
    fn list_sizes_are_parsed_per_sequence_number() {
        let lines = vec![b"1 123".to_vec(), b"2 456".to_vec(), b"bad size".to_vec()];
        assert_eq!(
            parse_list_sizes(&lines),
            HashMap::from([(1, 123), (2, 456)])
        );
    }

    #[test]
    fn retr_reader_unstuffs_before_counting_and_drains_oversized_messages() {
        let mut exact = std::io::Cursor::new(b"..\r\n.\r\nNEXT\r\n".to_vec());
        let RetrievedMessage::Complete(bytes) =
            read_message_limited_with(&mut exact, 3, 20).unwrap()
        else {
            panic!("dot-stuffed three-byte message must fit");
        };
        assert_eq!(bytes, b".\r\n");
        let mut next_line = Vec::new();
        exact.read_to_end(&mut next_line).unwrap();
        assert_eq!(next_line, b"NEXT\r\n");

        let mut too_large = std::io::Cursor::new(b"1234\r\n.\r\nNEXT\r\n".to_vec());
        assert!(matches!(
            read_message_limited_with(&mut too_large, 3, 20).unwrap(),
            RetrievedMessage::Oversized
        ));
        let mut next_line = Vec::new();
        too_large.read_to_end(&mut next_line).unwrap();
        assert_eq!(next_line, b"NEXT\r\n");
    }
}
