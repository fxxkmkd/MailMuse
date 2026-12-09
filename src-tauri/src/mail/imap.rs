//! IMAP transport (blocking; called from `spawn_blocking`).
//!
//! Connections are **pooled per account** ([`with_session`]): the TLS/TCP
//! handshake plus `LOGIN`/`XOAUTH2` costs several round-trips against providers
//! that are an ocean away, so a client that dials a fresh session for every
//! `LIST`, `SELECT` or `UID STORE` feels like molasses. One warm session is
//! reused for the next operation on the same account and only dropped when it
//! has been idle long enough that the server probably closed it.
//!
//! Fetching is header-first and decoupled (see [`fetch_window`] /
//! [`fetch_bodies`]): the message window is read as flags, sizes, and bounded
//! headers for new UIDs; full MIME bodies are fetched later by the background
//! queue. A routine re-sync therefore transfers only metadata.
//!
//! Servers like 163/126 reject clients that never send `ID`, so every session
//! sends it once and ignores failures.
//!
//! The socket comes from [`transport::dial`] (proxy tunnel or direct), which
//! means the `imap` crate's own `ClientBuilder` cannot be used — it dials
//! `TcpStream::connect` internally with no way to inject a stream. The small
//! builder flow it would perform (greeting → optional STARTTLS upgrade →
//! login) is reproduced here on top of the public `imap::Client` API.

use imap::types::Flag;
use imap_proto::types::UidSetMember;
use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::mail::mime;
use crate::mail::providers;
use crate::mail::transport;
use crate::model::{Account, Flags};

const MAX_IMAP_LINE_BYTES: usize = 64 * 1024;
const MAX_IMAP_HANDSHAKE_BYTES: usize = 256 * 1024;
const MAX_IMAP_HANDSHAKE_LINES: usize = 1024;
const MAX_IMAP_BODY_BATCH_BYTES: usize = crate::blob::MAX_BLOB;
const MAX_IMAP_HEADER_BYTES: usize = 32 * 1024;
const MAX_IMAP_HEADER_BATCH_BYTES: usize = 1024 * 1024;
const MAX_IMAP_SUMMARY_HEADER_BYTES: usize = 16 * 1024;
const IMAP_SUMMARY_HEADER_COMMAND_SIZE: usize = 50;
const MAX_IMAP_SUMMARY_BATCH_BYTES: usize = 8 * 1024 * 1024;
const IMAP_BODY_CONTINUATION_BYTES: usize = 1024 * 1024;
pub(crate) const OVERSIZED_BODY_NOTICE: &str =
    "MailMuse did not download this body because it exceeds 48 MiB or the server reported an inconsistent size. / 正文超过 48 MiB 或服务器报告的大小不一致，MailMuse 未下载正文。";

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

/* ---------------------------------------------------------- session pool */

/// How long a session may sit unused before the pool throws it away.
///
/// Every provider drops a silent IMAP connection somewhere between five
/// minutes and half an hour, and reusing a socket the server already closed
/// costs a command round-trip that hangs until the 30 s read timeout. Three
/// minutes of idle is short enough that a warm session is almost always still
/// alive, long enough to cover a burst of clicks.
const POOL_MAX_IDLE: Duration = Duration::from_secs(180);

/// Hard cap on the lifetime of one session, so a server-side capability or
/// policy change is eventually picked up instead of being masked forever.
const POOL_MAX_AGE: Duration = Duration::from_secs(30 * 60);

/// At most this many idle sessions per account. Two covers "a sync is running
/// while the user clicks a message" without tripping Gmail's ~15-connection
/// per-account limit once several clients are open.
const POOL_PER_ACCOUNT: usize = 2;

struct Pooled {
    session: Session,
    shutdown: TcpStream,
    born: Instant,
    used: Instant,
    /// The RFC 2971 `ID` command was already sent on this session.
    id_sent: bool,
}

fn cancelled_accounts() -> &'static Mutex<std::collections::HashSet<String>> {
    static CANCELLED: OnceLock<Mutex<std::collections::HashSet<String>>> = OnceLock::new();
    CANCELLED.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

fn active_sockets() -> &'static Mutex<HashMap<String, HashMap<u64, TcpStream>>> {
    static ACTIVE: OnceLock<Mutex<HashMap<String, HashMap<u64, TcpStream>>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_active_socket_id() -> u64 {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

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

fn track_active_socket(account_id: &str, socket: &TcpStream) -> Result<ActiveSocket, String> {
    if is_cancelled(account_id) {
        return Err("邮箱正在移除，已取消当前 IMAP 操作".into());
    }
    let duplicate = socket
        .try_clone()
        .map_err(|e| format!("复制 IMAP 取消句柄失败: {e}"))?;
    let id = next_active_socket_id();
    active_sockets()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(account_id.to_string())
        .or_default()
        .insert(id, duplicate);
    // Close the race where deletion began while the socket was being added.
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

fn is_cancelled(account_id: &str) -> bool {
    cancelled_accounts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(account_id)
}

/// Abort all active IMAP commands for an account and prevent those commands
/// from reconnecting while its removal waits for the per-account sync lock.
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

/// Clear the transient removal marker after the account has been deleted.
pub fn finish_account_session_cancellation(account_id: &str) {
    cancelled_accounts()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(account_id);
}

fn pool() -> &'static Mutex<HashMap<String, Vec<Pooled>>> {
    static POOL: OnceLock<Mutex<HashMap<String, Vec<Pooled>>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Whether a pooled session is too old to hand back: idle past
/// [`POOL_MAX_IDLE`] (the server probably reaped it) or older than
/// [`POOL_MAX_AGE`] (time for a fresh capability/auth exchange either way).
fn entry_expired(born: Instant, used: Instant, now: Instant) -> bool {
    now.duration_since(used) > POOL_MAX_IDLE || now.duration_since(born) > POOL_MAX_AGE
}

/// Take one warm session, discarding anything the server has probably reaped.
fn take_pooled(account_id: &str) -> Option<Pooled> {
    let mut map = pool().lock().unwrap_or_else(|e| e.into_inner());
    let entries = map.get_mut(account_id)?;
    let now = Instant::now();
    while let Some(entry) = entries.pop() {
        if entry_expired(entry.born, entry.used, now) {
            // Dropping closes the socket; `Session` has no blocking Drop.
            continue;
        }
        return Some(entry);
    }
    None
}

fn give_back(account_id: &str, entry: Pooled) {
    let mut map = pool().lock().unwrap_or_else(|e| e.into_inner());
    let entries = map.entry(account_id.to_string()).or_default();
    if entries.len() < POOL_PER_ACCOUNT {
        entries.push(entry);
    }
}

/// Close every pooled session of an account.
///
/// Called when the account is edited or removed: the credentials, host and
/// proxy may all have changed, and a session authenticated with the old secret
/// must not be handed to the next operation.
pub fn forget(account_id: &str) {
    let mut map = pool().lock().unwrap_or_else(|e| e.into_inner());
    map.remove(account_id);
}

/// Run `body` on a reused session, dialing (and authenticating) only when the
/// pool is cold.
///
/// A pooled socket can be dead even inside the idle window — a proxy restarted,
/// a laptop slept, the server reaped it early. The first command then fails
/// with a read error instead of a protocol error, so a failed attempt on a
/// *reused* session is retried once on a fresh one. An attempt that already
/// started from a fresh session reports its error unchanged: retrying a
/// rejected password or a missing mailbox would only double the wait.
pub(crate) fn with_session<T>(
    acc: &Account,
    cred: &Credential,
    mut body: impl FnMut(&mut Session) -> Result<T, String>,
) -> Result<T, String> {
    if is_cancelled(&acc.id) {
        return Err("邮箱正在移除，已取消当前 IMAP 操作".into());
    }
    let mut reused = true;
    let mut entry = match take_pooled(&acc.id) {
        Some(entry) => entry,
        None => {
            reused = false;
            let (session, shutdown) = open_with_shutdown(acc, cred)?;
            Pooled {
                session,
                shutdown,
                born: Instant::now(),
                used: Instant::now(),
                id_sent: false,
            }
        }
    };
    loop {
        if is_cancelled(&acc.id) {
            return Err("邮箱正在移除，已取消当前 IMAP 操作".into());
        }
        if !entry.id_sent {
            send_id(&mut entry.session);
            entry.id_sent = true;
        }
        let active = track_active_socket(&acc.id, &entry.shutdown)?;
        let outcome = body(&mut entry.session);
        drop(active);
        match outcome {
            Ok(value) => {
                entry.used = Instant::now();
                give_back(&acc.id, entry);
                return Ok(value);
            }
            Err(err) => {
                if !reused || is_cancelled(&acc.id) {
                    return Err(err);
                }
                crate::trace::log(&format!(
                    "imap | {} 的复用会话已失效，改用新连接重试: {err}",
                    acc.email
                ));
                drop(entry);
                reused = false;
                let (session, shutdown) = open_with_shutdown(acc, cred)?;
                entry = Pooled {
                    session,
                    shutdown,
                    born: Instant::now(),
                    used: Instant::now(),
                    id_sent: false,
                };
            }
        }
    }
}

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

fn require_starttls(host: &str, has_starttls: bool) -> Result<(), String> {
    if has_starttls {
        Ok(())
    } else {
        Err(format!(
            "{host} 没有提供 STARTTLS。为保护邮箱凭据，MailMuse 不会在明文 IMAP 上继续连接；\
             请改用 993 端口（隐式 TLS）或联系服务商启用 STARTTLS。"
        ))
    }
}

/// `shutdown` is a duplicate handle to the same TCP socket. IDLE keeps it so
/// deleting an account can interrupt the blocking read without waiting for the
/// server's four-minute keepalive timeout.
fn connect_inner(
    acc: &Account,
) -> Result<(imap::Client<imap::Connection>, std::net::TcpStream), String> {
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
    let shutdown = stream
        .try_clone()
        .map_err(|e| format!("复制 IMAP 取消句柄失败: {e}"))?;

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
            require_starttls(host, has_starttls)?;

            imap_exchange(&mut stream, "MM2", "STARTTLS")?;
            let tls = transport::tls(host, acc.imap.insecure, stream)?;
            // The greeting and the pre-TLS exchange were consumed above;
            // the crate must not try to read a (nonexistent) second one.
            let mut client = imap::Client::new(Box::new(tls) as imap::Connection);
            client.greeting_read = true;
            client
        }
    };
    Ok((client, shutdown))
}

/// Read one CRLF-terminated protocol line (greeting, tagged replies).
fn imap_read_line(stream: &mut impl Read) -> Result<String, String> {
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
        if buf.len() >= MAX_IMAP_LINE_BYTES {
            return Err(format!(
                "IMAP 握手响应行超过 {} 字节限制",
                MAX_IMAP_LINE_BYTES
            ));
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
    let mut total_bytes = 0usize;
    loop {
        let line = imap_read_line(stream)?;
        total_bytes = total_bytes.saturating_add(line.len());
        if total_bytes > MAX_IMAP_HANDSHAKE_BYTES || untagged.len() >= MAX_IMAP_HANDSHAKE_LINES {
            return Err("IMAP 握手多行响应超过安全限制".into());
        }
        if let Some(rest) = line.strip_prefix(tag) {
            if rest.trim_start().starts_with("OK") {
                return Ok(untagged);
            }
            return Err(format!("{command} 被服务器拒绝: {line}"));
        }
        untagged.push(line);
    }
}

fn open_with_shutdown(acc: &Account, cred: &Credential) -> Result<(Session, TcpStream), String> {
    let user = auth_username(
        &acc.email,
        &acc.username,
        matches!(cred, Credential::OAuth(_)),
    )
    .to_string();
    let (client, shutdown) = connect_inner(acc)?;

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

    Ok((session, shutdown))
}

/// Open an authenticated session together with a socket clone that can abort
/// its blocking IDLE read from the account-removal path.
pub(crate) fn open_cancellable(
    acc: &Account,
    cred: &Credential,
) -> Result<(Session, std::net::TcpStream), String> {
    let user = auth_username(
        &acc.email,
        &acc.username,
        matches!(cred, Credential::OAuth(_)),
    )
    .to_string();
    let (client, shutdown) = connect_inner(acc)?;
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
    Ok((session, shutdown))
}

fn format_xoauth2_error(err: &imap::Error) -> String {
    format_xoauth2_message(&err.to_string())
}

fn format_xoauth2_message(detail: &str) -> String {
    let lower = detail.to_ascii_lowercase();
    if lower.contains("user is authenticated but not connected") {
        return format!(
            "XOAUTH2 认证失败（{detail}）：微软接受了令牌，但没有建立邮箱会话。\
             MailMuse 已使用账号邮箱作为 OAuth 登录标识。请确认该邮箱已启用 IMAP，且邮箱服务策略允许 IMAP。\
             Outlook.com 可在网页版「设置 → 邮件 → 转发和 IMAP」检查 IMAP 开关；\
             Microsoft 365 工作或学校邮箱需由管理员确认 IMAP 未被组织策略禁用。策略刚有变更时，请稍后重试。"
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

fn auth_username<'a>(email: &'a str, username: &'a str, oauth: bool) -> &'a str {
    if oauth || username.is_empty() {
        email
    } else {
        username
    }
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
    /// True when `parsed` contains only headers and the durable body queue
    /// still needs to fetch this message's full MIME content.
    pub body_pending: bool,
}

/// One row of a metadata/header window fetch.
pub struct WindowRow {
    pub uid: u32,
    pub flags: Flags,
    pub size: Option<u32>,
    /// Parsed list headers for new messages; none for rows already in the store.
    pub parsed: Option<mime::Parsed>,
}

fn fetch_window_flags(
    session: &mut Session,
    total: u32,
    limit: u32,
) -> Result<Vec<WindowRow>, String> {
    let fetches = session
        .fetch(recency_range(total, limit), "(UID FLAGS RFC822.SIZE)")
        .map_err(|e| format!("读取邮件列表失败: {e}"))?;
    let mut rows = fetches
        .iter()
        .filter_map(|fetch| {
            Some(WindowRow {
                uid: fetch.uid?,
                flags: flags_of(fetch),
                size: fetch.size,
                parsed: None,
            })
        })
        .collect::<Vec<_>>();
    rows.sort_unstable_by_key(|row| row.uid);
    Ok(rows)
}

/// Read bounded headers for new UIDs so the list can be committed without
/// waiting for full MIME bodies. Each command is capped at about 800 KiB even
/// when a server returns unusually large headers.
fn fetch_window_headers(
    session: &mut Session,
    rows: &mut [WindowRow],
    known: &HashSet<u32>,
) -> Result<(), String> {
    let missing = rows
        .iter()
        .filter(|row| !known.contains(&row.uid))
        .map(|row| row.uid)
        .collect::<Vec<_>>();
    for chunk in missing.chunks(IMAP_SUMMARY_HEADER_COMMAND_SIZE) {
        let uid_set = chunk
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let fetches = session
            .uid_fetch(
                uid_set,
                format!(
                    "(UID FLAGS INTERNALDATE RFC822.SIZE {})",
                    partial_body_peek("HEADER", MAX_IMAP_SUMMARY_HEADER_BYTES)
                ),
            )
            .map_err(|e| format!("读取邮件列表头失败: {e}"))?;
        for fetch in fetches.iter() {
            let Some(uid) = fetch.uid else { continue };
            let Some(row) = rows.iter_mut().find(|row| row.uid == uid) else {
                continue;
            };
            let Some(header) = fetch.header() else {
                continue;
            };
            let size = fetch.size.or(row.size).unwrap_or(header.len() as u32);
            row.flags = flags_of(fetch);
            row.size = Some(size);
            row.parsed = Some(mime::parse_headers(header, size as u64));
        }
    }
    Ok(())
}

/// The newest visible page of a mailbox, described without downloading a
/// single message body.
pub struct Window {
    /// Wire name of the mailbox (`[Gmail]/&V4NXPpCuTvY-`), what `SELECT`,
    /// `UID STORE` and `UID COPY` need later.
    pub mailbox: String,
    /// RFC 3501 `UIDVALIDITY`. UIDs are only stable *within* one validity, so
    /// a change means every stored UID for this mailbox is meaningless.
    pub uid_validity: u32,
    /// `EXISTS` for the mailbox.
    pub total: u32,
    pub rows: Vec<WindowRow>,
}

/// Resolve a folder, read the newest page's flags, and read bounded headers
/// for UIDs that the local store does not yet know.
///
/// This is phase 1: flags are refreshed for the visible window, then bounded
/// headers are read only for UIDs not already in the store. The caller saves
/// those rows immediately and queues their full bodies separately.
pub fn fetch_window(
    acc: &Account,
    cred: &Credential,
    wanted: &str,
    limit: u32,
    known_by_mailbox: &HashMap<String, (Option<u32>, HashSet<u32>)>,
) -> Result<Window, String> {
    with_session(acc, cred, |session| {
        let (wire, mirror) = resolve_wire(session, wanted)?;
        if mirror {
            // `[Gmail]/All Mail` and friends re-list mail that already has a
            // real folder: opening them is what produced two rows per message.
            // Report an empty window so the caller records nothing instead of
            // downloading the whole mailbox again.
            return Ok(Window {
                mailbox: wire,
                uid_validity: 0,
                total: 0,
                rows: Vec::new(),
            });
        }
        let info = session
            .select(&wire)
            .map_err(|e| format!("打开文件夹 {wire} 失败: {e}"))?;
        let total = info.exists;
        let uid_validity = info.uid_validity.unwrap_or(0);
        if total == 0 {
            return Ok(Window {
                mailbox: wire,
                uid_validity,
                total: 0,
                rows: Vec::new(),
            });
        }
        let mut rows = fetch_window_flags(session, total, limit)?;
        let empty = HashSet::new();
        let known = known_by_mailbox
            .get(&wire.to_lowercase())
            .filter(|(stored_validity, _)| match stored_validity {
                Some(stored) if uid_validity != 0 => *stored == uid_validity,
                _ => true,
            })
            .map(|(_, uids)| uids)
            .unwrap_or(&empty);
        fetch_window_headers(session, &mut rows, known)?;
        Ok(Window {
            mailbox: wire,
            uid_validity,
            total,
            rows,
        })
    })
}

/// Phase 2: download the full RFC 822 body of the given UIDs of one mailbox.
///
/// Only UIDs marked pending by the summary phase enter this queue. A routine
/// poll of an unchanged mailbox therefore transfers no message bodies.
pub fn fetch_bodies(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    uids: &[u32],
    expected_uid_validity: Option<u32>,
) -> Result<Vec<RemoteMessage>, String> {
    if uids.is_empty() {
        return Ok(Vec::new());
    }
    with_session(acc, cred, |session| {
        let info = session
            .select(mailbox)
            .map_err(|e| format!("打开文件夹 {mailbox} 失败: {e}"))?;
        if !uid_validity_compatible(expected_uid_validity, info.uid_validity) {
            return Err(format!("文件夹 {mailbox} 已重建，取消旧 UID 的正文下载"));
        }
        // Chunked so a first sync of a large window does not turn into one
        // gigantic command the server is allowed to answer with `BAD`.
        let mut metadata = Vec::with_capacity(uids.len());
        for chunk in uids.chunks(120) {
            let set = chunk
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            let fetches = session
                .uid_fetch(set, "(UID FLAGS INTERNALDATE RFC822.SIZE)")
                .map_err(|e| format!("读取邮件大小失败: {e}"))?;
            metadata.extend(body_metadata(fetches.iter()));
        }
        fetch_sized_bodies(session, metadata).map(|result| result.messages)
    })
}

fn uid_validity_compatible(expected: Option<u32>, actual: Option<u32>) -> bool {
    match (
        expected.filter(|validity| *validity != 0),
        actual.filter(|validity| *validity != 0),
    ) {
        (Some(expected), Some(actual)) => expected == actual,
        _ => true,
    }
}

/// Resolve the mailbox to open: `INBOX` is always selectable, everything else
/// goes through one `LIST` so a role (`spam`) or a decoded label (垃圾邮件) maps
/// to the wire name the server actually knows.
fn resolve_entry(session: &mut Session, wanted: &str) -> Result<FolderEntry, String> {
    if wanted.eq_ignore_ascii_case("inbox") {
        return Ok(FolderEntry {
            wire: "INBOX".to_string(),
            name: "INBOX".to_string(),
            role: "inbox".to_string(),
            selectable: true,
            mirror: false,
        });
    }
    let entries = folder_entries(session)?;
    match_folder(&entries, wanted)
        .cloned()
        .ok_or_else(|| format!("服务器上没有找到 {wanted} 文件夹"))
}

/// The wire name to `SELECT`, plus whether it is a mirror we refuse to fetch.
fn resolve_wire(session: &mut Session, wanted: &str) -> Result<(String, bool), String> {
    let entry = resolve_entry(session, wanted)?;
    Ok((entry.wire, entry.mirror))
}

/// `EXISTS` for INBOX without downloading anything.
///
/// One SELECT round-trip, used at startup to notice that the local copy holds
/// fewer messages than the server does (a truncated window from an older
/// build) and that a refresh is warranted.
pub fn inbox_total(acc: &Account, cred: &Credential) -> Result<u32, String> {
    with_session(acc, cred, |session| {
        session
            .select("INBOX")
            .map(|info| info.exists)
            .map_err(|e| format!("打开收件箱失败: {e}"))
    })
}

/// Fetch mail older than `before_uid` in the given folder — the paging
/// backfill that lets a user scroll past the newest window.
///
/// Returns the wire name as well, because the caller persists it as
/// `Message.mailbox` and later replays it into `SELECT` / `UID STORE`.
pub fn fetch_before(
    acc: &Account,
    cred: &Credential,
    wanted: &str,
    before_uid: u32,
    limit: u32,
) -> Result<(Vec<RemoteMessage>, String), String> {
    if before_uid <= 1 {
        return Ok((Vec::new(), String::new()));
    }
    with_session(acc, cred, |session| {
        let (wire, mirror) = resolve_wire(session, wanted)?;
        if mirror {
            return Ok((Vec::new(), wire));
        }
        session
            .select(&wire)
            .map_err(|e| format!("打开文件夹 {wire} 失败: {e}"))?;
        // `UID 1:n` is the set *older* than the oldest message we already have.
        // Servers keep UIDs monotonically increasing per mailbox, so this is
        // stable even when messages were expunged in between.
        let mut uids = session
            .uid_search(format!("UID 1:{}", before_uid - 1))
            .map_err(|e| format!("检索更早邮件失败: {e}"))?
            .into_iter()
            .filter(|uid| *uid < before_uid)
            .collect::<Vec<_>>();
        uids.sort_unstable();
        if uids.is_empty() {
            return Ok((Vec::new(), wire));
        }
        let start = uids.len().saturating_sub(limit.max(1) as usize);
        let set = uids[start..]
            .iter()
            .map(|u| u.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let fetches = session
            .uid_fetch(set, "(UID FLAGS INTERNALDATE RFC822.SIZE)")
            .map_err(|e| format!("读取更早邮件大小失败: {e}"))?;
        // Prefer the newest members of this older page first. If the body
        // budget ends mid-page, the next backfill starts before the oldest
        // stored UID and can still reach the deferred, lower UIDs.
        let mut metadata = body_metadata(fetches.iter());
        metadata.reverse();
        Ok((fetch_sized_bodies(session, metadata)?.messages, wire))
    })
}

/// Inclusive message-sequence range covering the newest `limit` messages.
///
/// IMAP sequence ranges include both endpoints, so `total - limit` would ask
/// for `limit + 1` messages. Getting this wrong is how the background poll
/// earned its "every mailbox only ever has 31 messages" reputation.
fn recency_range(total: u32, limit: u32) -> String {
    let start = (total + 1).saturating_sub(limit.max(1)).max(1);
    format!("{start}:{total}")
}

pub struct IncrementalFetch {
    pub messages: Vec<RemoteMessage>,
    pub recent_flags: Vec<WindowRow>,
    pub highest_uid: u32,
    pub uid_validity: u32,
}

/// Fetch summaries only for messages with a UID greater than `after_uid`.
///
/// This is the header-first fast path for the IDLE watcher: when the server
/// says the mailbox moved, most wake-ups are one or two new messages, and
/// re-downloading the last 30 full bodies for each of them is what made a
/// notification arrive tens of seconds after the push. The caller usually
/// learns `after_uid` from the previous sync of the same mailbox.
///
/// Use a numeric upper bound so a range above the last assigned UID is empty.
///
/// A quiet poll can request a bounded flag refresh on the same connection.
pub fn fetch_new_since(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    after_uid: u32,
    quiet_flag_limit: Option<u32>,
) -> Result<IncrementalFetch, String> {
    if after_uid == 0 {
        // No baseline yet: seed a bounded header window. Full bodies are
        // completed by the same durable queue as a normal first sync.
        let window = fetch_window(acc, cred, mailbox, 120, &HashMap::new())?;
        let mut messages = Vec::new();
        let mut highest_uid = 0;
        for row in window.rows {
            let Some(parsed) = row.parsed else { break };
            highest_uid = row.uid;
            messages.push(RemoteMessage {
                uid: row.uid,
                flags: row.flags,
                parsed,
                body_pending: true,
            });
        }
        return Ok(IncrementalFetch {
            messages,
            recent_flags: Vec::new(),
            highest_uid,
            uid_validity: window.uid_validity,
        });
    }
    with_session(acc, cred, |session| {
        let info = session
            .select(mailbox)
            .map_err(|e| format!("打开文件夹 {mailbox} 失败: {e}"))?;
        let total = info.exists;
        let uid_validity = info.uid_validity.unwrap_or(0);
        let mut messages = Vec::new();
        let mut highest_uid = after_uid;
        if let Some(first) = first_new_uid(after_uid, info.uid_next).filter(|_| total > 0) {
            let fetches = session
                .uid_fetch(
                    format!("{first}:{}", u32::MAX),
                    "(UID FLAGS INTERNALDATE RFC822.SIZE)",
                )
                .map_err(|e| format!("读取新邮件大小失败: {e}"))?;
            let result = fetch_sized_headers(session, body_metadata(fetches.iter()))?;
            messages = result.messages;
            highest_uid = result.highest_uid;
        }
        let recent_flags = match quiet_flag_limit {
            Some(limit) if messages.is_empty() && total > 0 => {
                fetch_window_flags(session, total, limit)?
            }
            _ => Vec::new(),
        };
        Ok(IncrementalFetch {
            highest_uid: highest_uid.max(after_uid),
            messages,
            recent_flags,
            uid_validity,
        })
    })
}

fn first_new_uid(after_uid: u32, uid_next: Option<u32>) -> Option<u32> {
    let first = after_uid.checked_add(1)?;
    (!matches!(uid_next, Some(next) if next != 0 && next <= first)).then_some(first)
}

#[cfg(test)]
#[test]
fn incremental_fetch_skips_quiet_mailboxes_and_handles_missing_uidnext() {
    assert_eq!(first_new_uid(40, Some(41)), None);
    assert_eq!(first_new_uid(40, Some(43)), Some(41));
    assert_eq!(first_new_uid(40, None), Some(41));
    assert_eq!(first_new_uid(u32::MAX, None), None);
}

/// Flags of one fetch item, shared by the metadata and body paths.
fn flags_of(fetch: &imap::types::Fetch<'_>) -> Flags {
    let mut flags = Flags::default();
    for flag in fetch.flags() {
        match flag {
            Flag::Seen => flags.seen = true,
            Flag::Flagged => flags.flagged = true,
            Flag::Answered => flags.answered = true,
            Flag::Draft => flags.draft = true,
            Flag::Deleted => flags.deleted = true,
            _ => {}
        }
    }
    flags
}

#[derive(Clone)]
struct BodyMetadata {
    uid: u32,
    size: Option<u32>,
}

struct BodyFetchResult {
    messages: Vec<RemoteMessage>,
    /// Highest UID whose body was fetched or deliberately replaced by a
    /// bounded oversized-message stub. UIDs after this remain eligible for the
    /// next incremental poll when the batch byte budget is exhausted.
    highest_uid: u32,
}

fn body_metadata<'a, I: Iterator<Item = &'a imap::types::Fetch<'a>>>(
    fetches: I,
) -> Vec<BodyMetadata> {
    let mut metadata = fetches
        .filter_map(|fetch| {
            Some(BodyMetadata {
                uid: fetch.uid?,
                size: fetch.size,
            })
        })
        .collect::<Vec<_>>();
    metadata.sort_unstable_by_key(|item| item.uid);
    metadata.dedup_by_key(|item| item.uid);
    metadata
}

/// Fetch bounded headers for a UID-ordered delta. Stop at the first UID whose
/// headers are unavailable so the caller cannot advance its cursor past a row
/// that was never made visible locally.
fn fetch_sized_headers(
    session: &mut Session,
    metadata: Vec<BodyMetadata>,
) -> Result<BodyFetchResult, String> {
    let mut messages = Vec::new();
    let mut header_bytes = 0usize;
    let mut index = 0usize;
    while index < metadata.len() {
        let remaining = MAX_IMAP_SUMMARY_BATCH_BYTES.saturating_sub(header_bytes);
        let count_by_budget = remaining / MAX_IMAP_SUMMARY_HEADER_BYTES.max(1);
        if count_by_budget == 0 {
            break;
        }
        let count = (metadata.len() - index)
            .min(IMAP_SUMMARY_HEADER_COMMAND_SIZE)
            .min(count_by_budget);
        let group = &metadata[index..index + count];
        let uid_set = group
            .iter()
            .map(|item| item.uid.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let fetches = session
            .uid_fetch(
                uid_set,
                format!(
                    "(UID FLAGS INTERNALDATE RFC822.SIZE {})",
                    partial_body_peek("HEADER", MAX_IMAP_SUMMARY_HEADER_BYTES)
                ),
            )
            .map_err(|e| format!("读取邮件列表头失败: {e}"))?;

        let mut complete = true;
        for item in group {
            let Some(fetch) = fetches.iter().find(|fetch| fetch.uid == Some(item.uid)) else {
                complete = false;
                break;
            };
            let Some(header) = fetch.header() else {
                complete = false;
                break;
            };
            header_bytes = header_bytes.saturating_add(header.len());
            let size = item.size.unwrap_or(header.len() as u32);
            messages.push(RemoteMessage {
                uid: item.uid,
                flags: flags_of(fetch),
                parsed: mime::parse_headers(header, size as u64),
                body_pending: true,
            });
        }
        drop(fetches);
        if !complete {
            break;
        }
        index += count;
    }
    let highest_uid = messages.last().map(|message| message.uid).unwrap_or(0);
    Ok(BodyFetchResult {
        messages,
        highest_uid,
    })
}

/// Fetch bodies in UID order. RFC822.SIZE is a request-size hint only; bounded
/// partial FETCH reads verify discrepancies against actual bytes, while the
/// aggregate budget limits memory retained in a single sync result.
fn fetch_sized_bodies(
    session: &mut Session,
    mut metadata: Vec<BodyMetadata>,
) -> Result<BodyFetchResult, String> {
    let mut messages = Vec::new();
    let mut body_bytes = 0usize;
    let mut header_bytes = 0usize;
    let mut highest_uid = 0;
    let mut oversized = 0usize;
    let mut index = 0usize;

    while index < metadata.len() {
        let item = metadata[index].clone();
        if item
            .size
            .is_some_and(|size| size as usize > crate::blob::MAX_BLOB)
        {
            // Outlook and hosted Exchange servers sometimes return an
            // inaccurate RFC822.SIZE. Probe exactly one octet beyond the
            // storage limit instead of trusting the hint and discarding the
            // body without checking it.
            let probe = fetch_body_chunk(session, item.uid, crate::blob::MAX_BLOB, 1)?;
            let Some(probe) = probe else { break };
            if probe.is_empty() {
                metadata[index].size = None;
                continue;
            }
            let message = match fetch_oversized_stub(session, &item, &mut header_bytes) {
                Ok(Some(message)) => message,
                Ok(None) => break,
                Err(error) => {
                    crate::trace::log(&format!(
                        "imap | 超大邮件头读取失败，将在下次同步重试: {error}"
                    ));
                    break;
                }
            };
            highest_uid = item.uid;
            oversized += 1;
            messages.push(message);
            index += 1;
            continue;
        }

        let remaining = MAX_IMAP_BODY_BATCH_BYTES.saturating_sub(body_bytes);
        if remaining == 0 || item.size.is_some_and(|size| size as usize > remaining) {
            break;
        }
        let group_end = body_group_end(&metadata, index, remaining);
        let group = &metadata[index..group_end];
        let request_bytes = group
            .iter()
            .filter_map(|item| item.size.map(|size| size as usize))
            .max()
            .map(|size| size.saturating_add(1))
            .unwrap_or_else(|| (remaining + 1).min(crate::blob::MAX_BLOB.saturating_add(1)));
        let uid_set = group
            .iter()
            .map(|item| item.uid.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let query = format!(
            "(UID FLAGS INTERNALDATE {})",
            partial_body_peek("", request_bytes)
        );
        let fetches = session
            .uid_fetch(uid_set, query)
            .map_err(|e| format!("拉取邮件正文失败: {e}"))?;
        let mut initial_bodies = Vec::new();
        let mut fetched_messages = Vec::new();
        let mut fetched_bytes = 0usize;
        let mut oversized_position = None;
        let mut incomplete = false;
        for (position, item) in group.iter().enumerate() {
            let Some(fetch) = fetches.iter().find(|fetch| fetch.uid == Some(item.uid)) else {
                incomplete = true;
                break;
            };
            let Some(body) = fetch.body() else {
                incomplete = true;
                break;
            };
            initial_bodies.push((position, flags_of(fetch), body.to_vec()));
        }
        drop(fetches);

        for (position, flags, body) in initial_bodies {
            let item = &group[position];
            let needs_completion_check =
                body_needs_reconciliation(item.size, body.len(), request_bytes);
            let body = if body.len() > crate::blob::MAX_BLOB {
                None
            } else if needs_completion_check {
                complete_bounded_body(session, item.uid, &body)?
            } else {
                Some(body)
            };
            let Some(body) = body else {
                oversized_position = Some(position);
                break;
            };
            if fetched_bytes.saturating_add(body.len()) > remaining {
                incomplete = true;
                break;
            }
            fetched_bytes = fetched_bytes.saturating_add(body.len());
            fetched_messages.push(RemoteMessage {
                uid: item.uid,
                flags,
                parsed: mime::parse(&body),
                body_pending: false,
            });
        }

        body_bytes = body_bytes.saturating_add(fetched_bytes);
        if let Some(last) = fetched_messages.last() {
            highest_uid = last.uid;
        }
        messages.extend(fetched_messages);

        if let Some(position) = oversized_position {
            let item = &group[position];
            let message = match fetch_oversized_stub(session, item, &mut header_bytes) {
                Ok(Some(message)) => message,
                Ok(None) => break,
                Err(error) => {
                    crate::trace::log(&format!(
                        "imap | 超大邮件头读取失败，将在下次同步重试: {error}"
                    ));
                    break;
                }
            };
            highest_uid = item.uid;
            oversized += 1;
            messages.push(message);
            index += position + 1;
            continue;
        }
        if incomplete {
            break;
        }
        index = group_end;
    }

    if oversized > 0 {
        crate::trace::log(&format!(
            "imap | 已跳过 {oversized} 封超过 48 MiB 的正文，保留邮件头和提示"
        ));
    }
    Ok(BodyFetchResult {
        messages,
        highest_uid,
    })
}

fn body_group_end(metadata: &[BodyMetadata], start: usize, remaining: usize) -> usize {
    let Some(first_size) = metadata[start].size.map(|size| size as usize) else {
        return start + 1;
    };
    let mut max_size = first_size;
    let mut end = start + 1;
    while end < metadata.len() && end - start < 16 {
        let Some(next_size) = metadata[end].size.map(|size| size as usize) else {
            break;
        };
        if next_size > crate::blob::MAX_BLOB {
            break;
        }
        let candidate_max = max_size.max(next_size);
        let worst_case = candidate_max
            .saturating_add(1)
            .saturating_mul(end - start + 1);
        if worst_case > remaining.saturating_add(1) {
            break;
        }
        max_size = candidate_max;
        end += 1;
    }
    end
}

/// Build an RFC 3501 partial BODY.PEEK item. The origin and octet count are
/// separated by a period, e.g. `<0.32768>`.
fn partial_body_peek(section: &str, max_bytes: usize) -> String {
    partial_body_peek_at(section, 0, max_bytes)
}

fn partial_body_peek_at(section: &str, offset: usize, max_bytes: usize) -> String {
    format!("BODY.PEEK[{section}]<{offset}.{max_bytes}>")
}

fn body_needs_reconciliation(
    reported_size: Option<u32>,
    body_len: usize,
    requested_bytes: usize,
) -> bool {
    reported_size.is_some_and(|size| size as usize != body_len) || body_len == requested_bytes
}

/// Fetch one bounded section range for a UID. `None` means the server omitted
/// the requested UID/body section; an empty vector is a valid EOF response.
fn fetch_body_chunk(
    session: &mut Session,
    uid: u32,
    offset: usize,
    max_bytes: usize,
) -> Result<Option<Vec<u8>>, String> {
    let fetches = session
        .uid_fetch(
            uid.to_string(),
            format!("(UID {})", partial_body_peek_at("", offset, max_bytes)),
        )
        .map_err(|e| format!("续拉邮件正文失败: {e}"))?;
    Ok(fetches
        .iter()
        .find(|fetch| fetch.uid == Some(uid))
        .and_then(|fetch| fetch.body())
        .map(<[u8]>::to_vec))
}

/// Complete a response when RFC822.SIZE disagrees with the fetched byte
/// count. The size hint is advisory; continuation reads stop at EOF or one
/// byte past the existing storage cap.
fn complete_bounded_body(
    session: &mut Session,
    uid: u32,
    body: &[u8],
) -> Result<Option<Vec<u8>>, String> {
    let mut completed = body.to_vec();
    if completed.len() > crate::blob::MAX_BLOB {
        return Ok(None);
    }
    loop {
        let remaining = crate::blob::MAX_BLOB + 1 - completed.len();
        if remaining == 0 {
            return Ok(None);
        }
        let requested = remaining.min(IMAP_BODY_CONTINUATION_BYTES);
        let Some(chunk) = fetch_body_chunk(session, uid, completed.len(), requested)? else {
            return Err(format!("UID {uid} 的续拉响应缺少正文"));
        };
        if chunk.len() > requested {
            return Err(format!("UID {uid} 的续拉正文超过请求长度"));
        }
        if chunk.is_empty() {
            return Ok(Some(completed));
        }
        completed.extend_from_slice(&chunk);
        if completed.len() > crate::blob::MAX_BLOB {
            return Ok(None);
        }
        if chunk.len() < requested {
            return Ok(Some(completed));
        }
    }
}

fn fetch_oversized_stub(
    session: &mut Session,
    item: &BodyMetadata,
    header_bytes: &mut usize,
) -> Result<Option<RemoteMessage>, String> {
    if header_bytes.saturating_add(MAX_IMAP_HEADER_BYTES) > MAX_IMAP_HEADER_BATCH_BYTES {
        return Ok(None);
    }
    let fetches = session
        .uid_fetch(
            item.uid.to_string(),
            format!(
                "(UID FLAGS INTERNALDATE {})",
                partial_body_peek("HEADER", MAX_IMAP_HEADER_BYTES)
            ),
        )
        .map_err(|e| format!("读取超大邮件头失败: {e}"))?;
    let Some(fetch) = fetches.iter().find(|fetch| fetch.uid == Some(item.uid)) else {
        return Ok(None);
    };
    let Some(header) = fetch.header() else {
        return Ok(None);
    };
    *header_bytes = (*header_bytes).saturating_add(header.len());
    Ok(Some(oversized_message_from_header(
        item.uid,
        item.size,
        flags_of(fetch),
        header,
    )))
}

fn oversized_message_from_header(
    uid: u32,
    size: Option<u32>,
    flags: Flags,
    header: &[u8],
) -> RemoteMessage {
    let mut parsed = mime::parse(header);
    parsed.raw = None;
    parsed.size = size
        .filter(|size| *size as usize > crate::blob::MAX_BLOB)
        .unwrap_or((crate::blob::MAX_BLOB + 1) as u32) as u64;
    parsed.text = OVERSIZED_BODY_NOTICE.to_string();
    parsed.html = None;
    parsed.attachments.clear();
    RemoteMessage {
        uid,
        flags,
        parsed,
        body_pending: false,
    }
}

/// A folder as the sidebar needs it: decoded name + canonical role.
#[derive(Debug, Clone)]
pub struct FolderRow {
    pub name: String,
    pub role: String,
}

/// One `LIST` entry, keeping the wire name (what `SELECT`/`COPY` need), the
/// decoded name (what the user reads), the role and selectability.
#[derive(Debug, Clone)]
pub(crate) struct FolderEntry {
    pub wire: String,
    pub name: String,
    pub role: String,
    pub selectable: bool,
    /// A whole-mailbox mirror (Gmail's `All Mail` / `Important` / `Starred`).
    /// Its mail already exists in a real folder, so fetching it would store
    /// every message twice.
    pub mirror: bool,
}

/// RFC 6154 `SPECIAL-USE` flags win over name matching: a server that marks
/// `\Junk` on `[Gmail]/&V4NXPpCuTvY-` (or on a completely custom label) tells
/// us exactly which mailbox is the spam folder, no guessing required.
fn role_from_attrs(attrs: &[imap_proto::NameAttribute<'_>]) -> Option<&'static str> {
    use imap_proto::NameAttribute as A;
    for attr in attrs {
        match attr {
            A::Junk => return Some("spam"),
            A::Sent => return Some("sent"),
            A::Drafts => return Some("drafts"),
            A::Trash => return Some("trash"),
            A::Archive | A::All => return Some("archive"),
            A::Flagged => return Some("starred"),
            A::Extension(raw) => {
                // `\Spam`, `\SentMail`, `\Important`… arrive as extensions
                // because RFC 6154 only standardized a subset.
                match raw.trim_start_matches('\\').to_ascii_lowercase().as_str() {
                    "junk" | "spam" => return Some("spam"),
                    "sent" | "sentmail" | "sent items" => return Some("sent"),
                    "drafts" => return Some("drafts"),
                    "trash" => return Some("trash"),
                    "all" | "archive" => return Some("archive"),
                    "flagged" | "starred" => return Some("starred"),
                    "important" => return Some("important"),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    None
}

/// Is this mailbox only a view over mail that lives somewhere else?
///
/// Gmail exports the same message through INBOX, one folder per label, and the
/// three pseudo-folders `All Mail`, `Important` and `Starred`. The first two
/// are the expensive ones: a client that fetches them stores every message
/// twice and shows two rows for it.
///
/// `\All` and `\Flagged` are the reliable markers (RFC 6154 for `\All`,
/// widely used for `\Flagged`); the name check catches servers that omit them.
fn is_mirror_mailbox(name: &str, attrs: &[imap_proto::NameAttribute<'_>]) -> bool {
    use imap_proto::NameAttribute as A;
    let virtual_attr = attrs.iter().any(|attr| match attr {
        A::All | A::Flagged => true,
        A::Extension(raw) => matches!(
            raw.trim_start_matches('\\').to_ascii_lowercase().as_str(),
            "all" | "flagged" | "starred" | "important"
        ),
        _ => false,
    });
    if virtual_attr {
        return true;
    }
    let lower = name.trim().to_lowercase();
    let tail = lower.rsplit('/').next().unwrap_or_default();
    if tail == "all mail" || tail == "所有邮件" {
        return true;
    }
    let gmail = lower.starts_with("[gmail]") || lower.starts_with("[google mail]");
    gmail && matches!(tail, "important" | "重要" | "starred" | "已加星标")
}

/// Run `LIST *` once and describe every mailbox the server has.
fn list_entries(session: &mut Session) -> Result<Vec<FolderEntry>, String> {
    let list = session
        .list(None, Some("*"))
        .map_err(|e| format!("读取文件夹列表失败: {e}"))?;
    let mut out = Vec::with_capacity(list.len());
    for name in list.iter() {
        let wire = name.name().to_string();
        let decoded = providers::decode_modified_utf7(&wire);
        if decoded.is_empty() {
            continue;
        }
        if out.iter().any(|e: &FolderEntry| e.wire == wire) {
            continue;
        }
        let selectable = !name
            .attributes()
            .iter()
            .any(|a| matches!(a, imap_proto::NameAttribute::NoSelect));
        let role = role_from_attrs(name.attributes())
            .map(str::to_string)
            .unwrap_or_else(|| providers::role_for_folder(&decoded));
        let mirror = is_mirror_mailbox(&decoded, name.attributes());
        out.push(FolderEntry {
            wire,
            name: decoded,
            role,
            selectable,
            mirror,
        });
    }
    Ok(out)
}

/// Folders the sidebar should show: selectable, and neither a server-internal
/// mailbox nor one that already has a fixed top-level row.
pub fn list_folders(acc: &Account, cred: &Credential) -> Result<Vec<FolderRow>, String> {
    with_session(acc, cred, |session| {
        list_entries(session).map(visible_folders)
    })
}

fn visible_folders(entries: Vec<FolderEntry>) -> Vec<FolderRow> {
    entries
        .into_iter()
        .filter(|e| e.selectable && !e.mirror && !providers::is_hidden_folder(&e.name, &e.role))
        .map(|e| FolderRow {
            name: e.name,
            role: e.role,
        })
        .collect()
}

pub fn test(acc: &Account, cred: &Credential) -> Result<Vec<String>, String> {
    let (mut session, shutdown) = open_with_shutdown(acc, cred)?;
    let _active = track_active_socket(&acc.id, &shutdown)?;
    send_id(&mut session);
    let result = test_inbox(&mut session);
    let _ = session.logout();
    result
}

fn test_inbox(session: &mut Session) -> Result<Vec<String>, String> {
    session
        .examine("INBOX")
        .map_err(|e| format!("已登录，但无法打开收件箱 INBOX: {e}"))?;
    let mut folders = vec!["INBOX".to_string()];
    if session
        .capabilities()
        .is_ok_and(|caps| caps.has_str("IDLE"))
    {
        folders.push("IDLE: 支持实时推送".to_string());
    }
    Ok(folders)
}

/// Every `LIST` entry, hidden ones included, so role/name resolution still
/// finds mailboxes the sidebar deliberately does not show.
fn folder_entries(session: &mut Session) -> Result<Vec<FolderEntry>, String> {
    list_entries(session)
}

/// Match a role (`spam`) or a decoded folder name against the LIST output.
///
/// The `SPECIAL-USE` attribute is the strongest signal, then the alias table
/// (so 垃圾邮件 finds a folder the server reports as `&V4NXPpCuTvY-`), then a
/// literal name match for custom labels clicked in the tree.
fn match_folder<'a>(entries: &'a [FolderEntry], wanted: &str) -> Option<&'a FolderEntry> {
    let role = providers::role_for_folder(wanted);
    if role != "custom" {
        // Only selectable mailboxes can be opened; a `\Noselect` container that
        // happens to carry `\All` must not shadow the real archive folder.
        if let Some(found) = entries.iter().find(|e| e.role == role && e.selectable) {
            return Some(found);
        }
        for alias in providers::folder_aliases(&role) {
            if let Some(found) = entries
                .iter()
                .find(|e| e.name.eq_ignore_ascii_case(alias) && e.selectable)
            {
                return Some(found);
            }
        }
        for alias in providers::folder_aliases(&role) {
            if let Some(found) = entries
                .iter()
                .find(|e| e.selectable && e.name.to_lowercase().ends_with(&alias.to_lowercase()))
            {
                return Some(found);
            }
        }
    }
    entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(wanted) || e.wire.eq_ignore_ascii_case(wanted))
}

/// Resolve a role ("sent", "trash"…) to a folder that exists on this server.
///
/// Returns the **wire** name: callers hand it straight to `SELECT` / `COPY`,
/// and those commands speak modified UTF-7 — a decoded `草稿` would be rejected.
pub fn resolve_folder(acc: &Account, cred: &Credential, role: &str) -> Result<String, String> {
    with_session(acc, cred, |session| {
        resolve_folder_on(session, role).map(|(wire, _)| wire)
    })
}

/// Same as [`resolve_folder`] but reuses an already authenticated session so
/// callers that are about to write do not pay for a second login.
pub fn resolve_folder_on(session: &mut Session, role: &str) -> Result<(String, String), String> {
    let entries = folder_entries(session)?;
    match_folder(&entries, role)
        .map(|e| (e.wire.clone(), e.name.clone()))
        .ok_or_else(|| format!("服务器上没有找到 {role} 文件夹"))
}

/// Replace one IMAP draft only after its new copy has been accepted by the
/// server. UID EXPUNGE is scoped to the old UID; if the server lacks UIDPLUS,
/// keep the old draft rather than risk expunging another client's deletions.
pub fn save_draft(
    acc: &Account,
    cred: &Credential,
    mailbox: Option<&str>,
    old_uid: u32,
    message_id: &str,
    raw: &[u8],
) -> Result<(String, u32), String> {
    let key = message_id_search_key(message_id)
        .ok_or_else(|| "草稿邮件 Message-ID 无效，无法安全定位邮件".to_string())?;
    with_session(acc, cred, |session| {
        let mailbox = match mailbox {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => resolve_folder_on(session, "drafts")?.0,
        };
        session
            .select(&mailbox)
            .map_err(|e| format!("打开草稿箱失败: {e}"))?;
        let appended = session
            .append(&mailbox, raw)
            .flag(Flag::Draft)
            .finish()
            .map_err(|e| format!("保存云端草稿失败: {e}"))?;
        let matches = session
            .uid_search(format!("HEADER Message-ID \"<{key}>\""))
            .ok();
        let new_uid = appended
            .uids
            .and_then(|set| {
                set.into_iter()
                    .map(|member| match member {
                        UidSetMember::Uid(uid) => uid,
                        UidSetMember::UidRange(range) => *range.start(),
                    })
                    .next()
            })
            .or_else(|| matches.as_ref().and_then(|uids| uids.iter().max().copied()));
        let Some(new_uid) = new_uid else {
            return Err(
                "云端已接收草稿，但服务器未返回可识别的邮件编号；旧草稿已保留，请稍后同步草稿箱"
                    .into(),
            );
        };
        if old_uid > 0
            && old_uid != new_uid
            && matches.as_ref().is_some_and(|uids| uids.contains(&old_uid))
        {
            // UID EXPUNGE is safe; if UIDPLUS is unavailable, expunge_one
            // clears the Deleted flag again and leaves the previous draft.
            if let Err(error) = expunge_one(session, old_uid) {
                crate::trace::log(&format!("draft | 新草稿已保存，旧草稿清理失败: {error}"));
            }
        }
        Ok((mailbox.clone(), new_uid))
    })
}

pub fn delete_draft(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    uid: u32,
    message_id: &str,
) -> Result<(), String> {
    if mailbox.is_empty() || uid == 0 {
        return Ok(());
    }
    let key = message_id_search_key(message_id)
        .ok_or_else(|| "草稿邮件 Message-ID 无效，无法安全定位邮件".to_string())?;
    with_session(acc, cred, |session| {
        session
            .select(mailbox)
            .map_err(|e| format!("打开草稿箱失败: {e}"))?;
        let Some(found_uid) = session
            .uid_search(format!("HEADER Message-ID \"<{key}>\""))
            .ok()
            .and_then(|matches| matches.into_iter().find(|candidate| *candidate == uid))
        else {
            // The server may already have removed it, or UIDVALIDITY may have
            // changed. Never trust the stale numeric UID alone for deletion.
            return Ok(());
        };
        // Never issue unscoped EXPUNGE here: it could remove another client's
        // messages that happen to be marked deleted.
        expunge_one(session, found_uid)
    })
}

/// Set/clear flags on several UIDs of one mailbox in a single SELECT + UID
/// STORE. Opening one connection per message (the old `store_flags` loop) made
/// "mark this whole thread read" cost one IMAP login per child message.
pub fn store_flags_many(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    uids: &[u32],
    add: &[&str],
    remove: &[&str],
) -> Result<(), String> {
    let uids: Vec<u32> = uids.iter().copied().filter(|uid| *uid > 0).collect();
    if uids.is_empty() {
        return Ok(());
    }
    with_session(acc, cred, |session| {
        session
            .select(mailbox)
            .map_err(|e| format!("打开文件夹失败: {e}"))?;

        // UID STORE accepts a comma-separated sequence set: one round-trip for
        // the whole batch instead of one per message.
        let set = uids
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        if !add.is_empty() {
            let items = add
                .iter()
                .map(|f| format!("\\{f}"))
                .collect::<Vec<_>>()
                .join(" ");
            session
                .uid_store(set.as_str(), format!("+FLAGS ({items})"))
                .map_err(|e| format!("设置标记失败: {e}"))?;
        }
        if !remove.is_empty() {
            let items = remove
                .iter()
                .map(|f| format!("\\{f}"))
                .collect::<Vec<_>>()
                .join(" ");
            session
                .uid_store(set.as_str(), format!("-FLAGS ({items})"))
                .map_err(|e| format!("移除标记失败: {e}"))?;
        }
        Ok(())
    })
}

/// MOVE when the server advertises it, COPY + \Deleted otherwise.
pub fn move_message(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    uid: u32,
    message_id: &str,
    target: &str,
) -> Result<(), String> {
    with_session(acc, cred, |session| {
        session
            .select(mailbox)
            .map_err(|e| format!("打开文件夹失败: {e}"))?;
        let Some(uid) = live_uid(session, uid, message_id)? else {
            // A successful Message-ID search with no result means the prior
            // attempt or another client already moved/deleted this message.
            return Ok(());
        };

        // Try MOVE first; servers without the extension fall back to
        // COPY + \Deleted.
        if session.uid_mv(uid.to_string(), target).is_err() {
            let target = quote_imap_mailbox(target)?;
            session
                .uid_copy(uid.to_string(), &target)
                .map_err(|e| format!("复制到 {target} 失败: {e}"))?;
            // COPY + `\\Deleted` is only safe when the server supports
            // UIDPLUS. A bare EXPUNGE applies to every deleted message in the
            // mailbox, including another client's pending deletions.
            expunge_one(session, uid)?;
        }
        Ok(())
    })
}

/// How this server models 「归档」.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArchivePlan {
    /// A real archive folder exists (`Archive`, `Archives`, …): `MOVE` into it.
    Folder(String),
    /// The server files mail by *label*, not by folder (Gmail). There is no
    /// `Archive` mailbox to move to — a message is archived exactly when its
    /// `INBOX` label is gone, i.e. when it is expunged from `INBOX`. It stays in
    /// `All Mail`.
    DropInboxLabel,
    /// Neither exists. The move stays local and the cloud copy is left alone.
    LocalOnly,
}

/// Decide [`ArchivePlan`] from a `LIST` snapshot. Split out so the rule can be
/// tested without a server.
fn plan_from_entries(entries: &[FolderEntry], mailbox: &str) -> ArchivePlan {
    // A mirror `All Mail` (\All) is the tell-tale of a label server: mail lives
    // in one pool and "folders" are labels on top of it. Moving into it would
    // be a no-op that leaves the Inbox label in place — which is exactly why
    // 归档 looked broken on Gmail: the row moved locally, the server never did.
    if entries.iter().any(|e| e.mirror && e.role == "archive") {
        return ArchivePlan::DropInboxLabel;
    }
    match entries
        .iter()
        .find(|e| e.role == "archive" && e.selectable && !e.mirror)
    {
        Some(folder) if !folder.name.eq_ignore_ascii_case(mailbox) => {
            ArchivePlan::Folder(folder.wire.clone())
        }
        _ => ArchivePlan::LocalOnly,
    }
}

/// Archive one message: `uid` in `mailbox`.
///
/// Returns the plan that was applied so the caller can log what the server
/// actually did. Addresses the message by `Message-ID` when we have one — the
/// stored UID goes stale as soon as the message is re-filed by another client,
/// and a UID that no longer exists makes `MOVE` succeed while doing nothing.
pub fn archive_message(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    uid: u32,
    message_id: &str,
) -> Result<ArchivePlan, String> {
    with_session(acc, cred, |session| {
        session
            .select(mailbox)
            .map_err(|e| format!("打开文件夹失败: {e}"))?;
        let entities = folder_entries(session)?;
        let plan = plan_from_entries(&entities, mailbox);
        let Some(uid) = live_uid(session, uid, message_id)? else {
            // Already gone from this mailbox: the goal state is reached.
            return Ok(plan);
        };
        match &plan {
            ArchivePlan::Folder(target) => move_in_session(session, uid, target)?,
            ArchivePlan::DropInboxLabel => expunge_one(session, uid)?,
            ArchivePlan::LocalOnly => {}
        }
        Ok(plan)
    })
}

/// Permanently remove one message from `mailbox` (the trash view's 彻底删除).
pub fn purge_message(
    acc: &Account,
    cred: &Credential,
    mailbox: &str,
    uid: u32,
    message_id: &str,
) -> Result<(), String> {
    with_session(acc, cred, |session| {
        session
            .select(mailbox)
            .map_err(|e| format!("打开文件夹失败: {e}"))?;
        match live_uid(session, uid, message_id)? {
            Some(uid) => expunge_one(session, uid),
            // Not there any more — the message is already gone.
            None => Ok(()),
        }
    })
}

/// The UID this message still has in the selected mailbox, if any.
///
/// Uses `HEADER Message-ID` when available, which survives re-filing by another
/// client and `UIDVALIDITY` churn. A successful empty search means the message
/// is already gone from this mailbox. If the search itself fails, return an
/// error for retry rather than risk applying a stale UID to unrelated mail.
fn live_uid(session: &mut Session, stored: u32, message_id: &str) -> Result<Option<u32>, String> {
    if !message_id.trim().is_empty() {
        let needle = message_id_search_key(message_id)
            .ok_or_else(|| "邮件 Message-ID 无效，无法安全定位邮件".to_string())?;
        let found = session
            .uid_search(format!("HEADER Message-ID \"<{needle}>\""))
            .map_err(|error| format!("按 Message-ID 定位邮件失败: {error}"))?;
        return Ok(found.into_iter().min());
    }
    if stored == 0 {
        Ok(None)
    } else {
        Ok(Some(stored))
    }
}

fn message_id_search_key(message_id: &str) -> Option<String> {
    let id = message_id.trim().trim_matches(['<', '>']);
    if id.is_empty()
        || !id.is_ascii()
        || id.bytes().any(|byte| {
            byte.is_ascii_whitespace()
                || byte.is_ascii_control()
                || matches!(byte, b'<' | b'>' | b'"' | b'\\')
        })
    {
        return None;
    }
    Some(id.to_string())
}

fn move_in_session(session: &mut Session, uid: u32, target: &str) -> Result<(), String> {
    if session.uid_mv(uid.to_string(), target).is_err() {
        let target = quote_imap_mailbox(target)?;
        session
            .uid_copy(uid.to_string(), &target)
            .map_err(|e| format!("复制到 {target} 失败: {e}"))?;
        expunge_one(session, uid)?;
    }
    Ok(())
}

/// `imap::Session::uid_copy` interpolates its mailbox argument verbatim, so
/// quote it here before using the fallback path. This is idempotent with the
/// server-wire mailbox strings returned by folder resolution and rejects the
/// controls that could terminate an IMAP command.
fn quote_imap_mailbox(mailbox: &str) -> Result<String, String> {
    if mailbox.bytes().any(|byte| byte.is_ascii_control()) {
        return Err("IMAP 文件夹名称包含无效控制字符".into());
    }
    Ok(format!(
        "\"{}\"",
        mailbox.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// `\Deleted` + `UID EXPUNGE` for exactly one message.
///
/// A bare `EXPUNGE` would also drop every other message somebody else flagged
/// in this mailbox. If UIDPLUS is unavailable, leave the copied source in
/// place and report that cleanup could not be completed.
fn expunge_one(session: &mut Session, uid: u32) -> Result<(), String> {
    session
        .uid_store(uid.to_string(), "+FLAGS (\\Deleted)")
        .map_err(|e| format!("标记删除失败: {e}"))?;
    match session.uid_expunge(uid.to_string()) {
        Ok(_) => Ok(()),
        Err(error) => {
            // Keep the source visible if UIDPLUS is unavailable. Never fall
            // back to unscoped EXPUNGE, which could delete another client's
            // pending messages in this mailbox.
            let rollback = session.uid_store(uid.to_string(), "-FLAGS (\\Deleted)");
            let detail = rollback
                .err()
                .map(|rollback| format!("；撤销删除标记也失败: {rollback}"))
                .unwrap_or_default();
            Err(format!(
                "服务器不支持安全 UID EXPUNGE；未执行普通 EXPUNGE: {error}{detail}"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn connection_test_uses_inbox_even_when_list_is_unavailable() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .unwrap();
            socket.write_all(b"* OK IMAP4rev1 ready\r\n").unwrap();
            let mut socket = BufReader::new(socket);
            for (expected, response) in [
                ("LOGIN ", ""),
                ("EXAMINE INBOX", "* 0 EXISTS\r\n* 0 RECENT\r\n"),
                ("CAPABILITY", "* CAPABILITY IMAP4rev1\r\n"),
                ("LOGOUT", "* BYE closing\r\n"),
            ] {
                let mut command = String::new();
                socket.read_line(&mut command).unwrap();
                let (tag, command) = command.split_once(' ').unwrap();
                assert!(command.replace('"', "").starts_with(expected), "{command}");
                write!(socket.get_mut(), "{response}{tag} OK done\r\n").unwrap();
            }
        });
        let socket = std::net::TcpStream::connect(address).unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(3)))
            .unwrap();
        let mut client = imap::Client::new(Box::new(socket) as imap::Connection);
        client.read_greeting().unwrap();
        let mut session = client
            .login("person", "password")
            .map_err(|(err, _)| err)
            .unwrap();
        assert_eq!(test_inbox(&mut session).unwrap(), vec!["INBOX"]);
        session.logout().unwrap();
        server.join().unwrap();
    }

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
        assert!(msg.contains("IMAP 开关"));
        assert!(msg.contains("管理员"));
        assert!(!msg.contains("关闭其他同时连接"));
        let generic = format_xoauth2_message("Invalid credentials");
        assert_eq!(generic, "XOAUTH2 认证失败: Invalid credentials");
    }

    #[test]
    fn imap_without_starttls_fails_closed_even_when_certificate_checks_are_skipped() {
        // `insecure` only changes certificate validation for an encrypted
        // connection; it must never opt an account into sending credentials in
        // plaintext.
        assert!(require_starttls("mail.example.com", false)
            .unwrap_err()
            .contains("不会在明文 IMAP 上继续连接"));
        assert!(require_starttls("mail.example.com", true).is_ok());
    }

    #[test]
    fn message_id_search_keys_reject_command_injection_characters() {
        assert_eq!(
            message_id_search_key("<stable@example.com>"),
            Some("stable@example.com".into())
        );
        assert!(
            message_id_search_key("id@example.com\r\nUID STORE 1 +FLAGS (\\Deleted)").is_none()
        );
        assert!(message_id_search_key("bad\"quoted@example.com").is_none());
    }

    #[test]
    fn uid_copy_fallback_quotes_mailboxes_and_rejects_line_breaks() {
        assert_eq!(
            quote_imap_mailbox("Archive \"2026\""),
            Ok("\"Archive \\\"2026\\\"\"".into())
        );
        assert!(quote_imap_mailbox("Archive\r\nUID STORE 1 +FLAGS (\\Deleted)").is_err());
    }

    #[test]
    fn oauth_uses_mailbox_email_as_imap_identity() {
        assert_eq!(
            auth_username("mailbox@example.com", "custom-user", true),
            "mailbox@example.com"
        );
        assert_eq!(
            auth_username("mailbox@example.com", "custom-user", false),
            "custom-user"
        );
        assert_eq!(
            auth_username("mailbox@example.com", "", false),
            "mailbox@example.com"
        );
    }

    fn entry(wire: &str, name: &str, role: &str) -> FolderEntry {
        FolderEntry {
            wire: wire.to_string(),
            name: name.to_string(),
            role: role.to_string(),
            selectable: true,
            mirror: false,
        }
    }

    /// Gmail exports the same mail through INBOX, one folder per label and
    /// `All Mail` / `Important` / `Starred`. Fetching the last three stores
    /// every message twice, which is what this rule exists to stop.
    /// 归档 means different things on a folder server and on a label server.
    ///
    /// Gmail has no `Archive` mailbox — `[Gmail]/All Mail` is a mirror of the
    /// whole account, so "moving into it" changes nothing and the message keeps
    /// its Inbox label. On those servers archive is "drop the Inbox label",
    /// which is what `DropInboxLabel` tells the caller to do.
    #[test]
    fn archive_plan_matches_the_server_model() {
        // Gmail: an \All mirror exists → expunge from INBOX.
        let gmail = vec![
            entry("INBOX", "INBOX", "inbox"),
            FolderEntry {
                mirror: true,
                ..entry("[Gmail]/All Mail", "[Gmail]/All Mail", "archive")
            },
        ];
        assert_eq!(
            plan_from_entries(&gmail, "INBOX"),
            ArchivePlan::DropInboxLabel
        );

        // Dovecot / Exchange / iCloud: a real Archive folder → MOVE into it.
        let folder_server = vec![
            entry("INBOX", "INBOX", "inbox"),
            entry("Archive", "Archive", "archive"),
        ];
        assert_eq!(
            plan_from_entries(&folder_server, "INBOX"),
            ArchivePlan::Folder("Archive".into())
        );

        // Custom label only, no archive anywhere: keep the move local.
        let plain = vec![entry("INBOX", "INBOX", "inbox")];
        assert_eq!(plan_from_entries(&plain, "INBOX"), ArchivePlan::LocalOnly);
    }

    #[test]
    fn whole_mailbox_mirrors_are_recognised() {
        use imap_proto::NameAttribute as A;
        assert!(is_mirror_mailbox("[Gmail]/All Mail", &[A::All]));
        assert!(is_mirror_mailbox("[Gmail]/所有邮件", &[]));
        assert!(is_mirror_mailbox("[Gmail]/Important", &[]));
        assert!(is_mirror_mailbox("[Gmail]/重要", &[]));
        assert!(is_mirror_mailbox("[Gmail]/Starred", &[A::Flagged]));
        // A real folder, a label and the inbox are all fetched normally.
        assert!(!is_mirror_mailbox("INBOX", &[]));
        assert!(!is_mirror_mailbox("[Gmail]/Work", &[]));
        assert!(!is_mirror_mailbox("[Gmail]/Sent Mail", &[A::Sent]));
        assert!(!is_mirror_mailbox("Archive", &[A::Archive]));
    }

    /// The sidebar sends a role or a *decoded* label; IMAP commands need the
    /// wire name. This is the mapping that used to be missing, so 垃圾邮件
    /// opened an empty list and moving to a Chinese folder failed outright.
    #[test]
    fn resolves_roles_and_decoded_names_to_wire_names() {
        let entries = vec![
            entry("[Gmail]/&V4NXPpCuTvY-", "[Gmail]/垃圾邮件", "spam"),
            entry("[Gmail]/&XfJSIJZkkK5O9g-", "[Gmail]/已删除邮件", "trash"),
            entry("Sent", "Sent", "sent"),
            entry("&g0l6Pw-", "草稿", "drafts"),
        ];
        let wire = |wanted: &str| match_folder(&entries, wanted).map(|e| e.wire.clone());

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

    /// The window math behind "each mailbox only shows 31 messages".
    #[test]
    fn recency_window_asks_for_exactly_limit_messages() {
        // 30-message window over 31 messages: 2..=31, not 1..=31.
        assert_eq!(recency_range(31, 30), "2:31");
        assert_eq!(recency_range(372, 300), "73:372");
        // A small mailbox is fetched whole, never with a negative/zero start.
        assert_eq!(recency_range(5, 100), "1:5");
        assert_eq!(recency_range(1, 1), "1:1");
        // Sanity: the range size always equals min(total, limit).
        for (total, limit) in [(31u32, 30u32), (120, 300), (4000, 300), (7, 7)] {
            let range = recency_range(total, limit);
            let (start, end) = range.split_once(':').expect("start:end");
            let count = end.parse::<u32>().unwrap() - start.parse::<u32>().unwrap() + 1;
            assert_eq!(count, total.min(limit), "{total}/{limit}");
        }
    }

    #[test]
    fn background_body_fetch_rejects_a_rebuilt_mailbox_generation() {
        assert!(!uid_validity_compatible(Some(10), Some(11)));
        assert!(uid_validity_compatible(Some(10), Some(10)));
        assert!(uid_validity_compatible(Some(0), Some(11)));
        assert!(uid_validity_compatible(Some(10), None));
    }

    #[test]
    fn oversized_imap_handshake_line_is_rejected() {
        let mut wire = std::io::Cursor::new(vec![b'x'; MAX_IMAP_LINE_BYTES + 1]);
        assert!(imap_read_line(&mut wire)
            .unwrap_err()
            .contains("握手响应行超过"));
    }

    #[test]
    fn oversized_imap_message_keeps_bounded_headers_and_discloses_missing_body() {
        let message = oversized_message_from_header(
            9,
            Some(12),
            Flags::default(),
            b"From: sender@example.com\r\nSubject: Large report\r\n\r\n",
        );
        assert_eq!(message.uid, 9);
        assert_eq!(message.parsed.subject, "Large report");
        assert_eq!(message.parsed.size, (crate::blob::MAX_BLOB + 1) as u64);
        assert_eq!(message.parsed.raw, None);
        assert!(message.parsed.text.contains("48 MiB"));
    }

    #[test]
    fn imap_body_groups_bound_response_bytes_and_message_count() {
        let metadata = [8, 12, 7, 100, 5]
            .into_iter()
            .enumerate()
            .map(|(index, size)| BodyMetadata {
                uid: index as u32 + 1,
                size: Some(size),
            })
            .collect::<Vec<_>>();
        assert_eq!(body_group_end(&metadata, 0, 100), 3);
        assert_eq!(body_group_end(&metadata, 3, 100), 4);

        let unknown_size = vec![BodyMetadata { uid: 1, size: None }];
        assert_eq!(body_group_end(&unknown_size, 0, 100), 1);
    }

    #[test]
    fn partial_body_peek_uses_rfc3501_dot_separator() {
        assert_eq!(partial_body_peek("", 32 * 1024), "BODY.PEEK[]<0.32768>");
        assert_eq!(
            partial_body_peek_at("", crate::blob::MAX_BLOB, 1),
            format!("BODY.PEEK[]<{}.1>", crate::blob::MAX_BLOB)
        );
        assert_eq!(
            partial_body_peek("HEADER", MAX_IMAP_HEADER_BYTES),
            "BODY.PEEK[HEADER]<0.32768>"
        );
    }

    #[test]
    fn inconsistent_server_sizes_are_reconciled_instead_of_discarding_the_body() {
        assert!(body_needs_reconciliation(Some(200), 180, 201));
        assert!(body_needs_reconciliation(Some(180), 181, 201));
        assert!(!body_needs_reconciliation(Some(180), 180, 201));
        assert!(body_needs_reconciliation(None, 201, 201));
    }

    #[test]
    fn account_removal_cancels_active_imap_socket_and_blocks_new_commands() {
        let account_id = format!("remove-test-{}", next_active_socket_id());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut remote = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (local, _) = listener.accept().unwrap();
        local
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();

        let active = track_active_socket(&account_id, &local).unwrap();
        cancel_account_sessions(&account_id);
        let mut byte = [0u8; 1];
        assert_eq!(remote.read(&mut byte).unwrap(), 0);
        assert!(track_active_socket(&account_id, &local).is_err());
        drop(active);
        finish_account_session_cancellation(&account_id);
        assert!(track_active_socket(&account_id, &local).is_ok());
        forget(&account_id);
    }

    /// RFC 6154: an attribute-marked folder wins over its display name, so a
    /// server that labels spam `ABC123` (or in any language) still resolves.
    #[test]
    fn special_use_flags_override_folder_names() {
        use imap_proto::NameAttribute as A;
        use std::borrow::Cow;
        assert_eq!(role_from_attrs(&[A::Junk]), Some("spam"));
        assert_eq!(role_from_attrs(&[A::Sent]), Some("sent"));
        assert_eq!(role_from_attrs(&[A::Drafts]), Some("drafts"));
        assert_eq!(role_from_attrs(&[A::Trash]), Some("trash"));
        assert_eq!(role_from_attrs(&[A::All]), Some("archive"));
        assert_eq!(role_from_attrs(&[A::Flagged]), Some("starred"));
        // Vendors publish their own spellings as extensions.
        assert_eq!(
            role_from_attrs(&[A::Extension(Cow::Borrowed("\\Spam"))]),
            Some("spam")
        );
        assert_eq!(
            role_from_attrs(&[A::Extension(Cow::Borrowed("\\Junk"))]),
            Some("spam")
        );
        assert_eq!(role_from_attrs(&[A::NoSelect]), None);
    }

    /// Reuse is what makes a second operation on the same account cost one
    /// round-trip instead of a TLS handshake + LOGIN.
    #[test]
    fn a_warm_session_is_reused_and_a_stale_one_is_dropped() {
        let now = Instant::now();
        // Used 10 s ago, created a minute ago: still good.
        assert!(!entry_expired(
            now - Duration::from_secs(60),
            now - Duration::from_secs(10),
            now
        ));
        // Idle past the idle window: the server has probably closed it.
        assert!(entry_expired(
            now - Duration::from_secs(600),
            now - Duration::from_secs(POOL_MAX_IDLE.as_secs() + 1),
            now
        ));
        // Busy but ancient: past the hard age cap.
        assert!(entry_expired(
            now - Duration::from_secs(POOL_MAX_AGE.as_secs() + 1),
            now - Duration::from_secs(5),
            now
        ));
    }
}
