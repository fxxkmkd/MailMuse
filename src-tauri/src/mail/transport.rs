//! Unified TCP/TLS transport for every raw-socket protocol in this app:
//! IMAP, POP3, SMTP (and the autodiscover probes). One place owns the two
//! proxy tunnel dialects and the TLS handshake, so all protocols get the
//! same proxy support Thunderbird has.
//!
//! Why hand-written tunnels instead of a library? The transports here are
//! blocking `std::net` code driven by crates (imap) or hand-rolled protocol
//! loops (POP3, SMTP) that want a plain `TcpStream`/`TlsStream`. The tunnel
//! is two short handshakes:
//!
//! * **HTTP CONNECT** — `CONNECT host:port HTTP/1.1`, optional Basic auth,
//!   proceed on `200`. Every mainstream local proxy (Clash, v2rayN,
//!   Shadowsocks mixed ports, Squid, corporate proxies) answers it.
//! * **SOCKS5 with remote DNS** (`socks5h`) — the target hostname travels to
//!   the proxy as a string (ATYP=0x03) and is resolved *there*. Resolving
//!   locally first would leak DNS queries past the tunnel and break behind a
//!   poisoned resolver — which is exactly the environment that makes proxies
//!   necessary.
//!
//! TLS always uses the **original domain** as the SNI server name, whether
//! the socket underneath came from a direct dial or a tunnel: the proxy only
//! carries bytes, and certificate identity belongs to the endpoint.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

use native_tls::TlsStream;

use crate::proxy::{ProxyKind, ProxySpec};

/// Budget for dialing a mail endpoint or proxy and for the tunnel handshake.
const TUNNEL_TIMEOUT: Duration = Duration::from_secs(10);

/// Dial `host:port`, through `proxy` when one is set.
///
/// `host` stays a hostname until the selected transport resolves it: direct
/// dials use the system resolver, while tunnels send the name to the proxy
/// (SOCKS5 remote DNS or HTTP CONNECT).
pub fn dial(host: &str, port: u16, proxy: Option<&ProxySpec>) -> Result<TcpStream, String> {
    match proxy {
        None => {
            let stream = connect_direct(host, port)?;
            set_timeouts(&stream);
            Ok(stream)
        }
        Some(spec) => {
            let stream = tunnel(spec, host, port)?;
            set_timeouts(&stream);
            Ok(stream)
        }
    }
}

/// Resolve a direct endpoint and bound each TCP connect attempt. The previous
/// `TcpStream::connect((host, port))` used the OS's potentially long SYN retry
/// window, so a filtered mail endpoint could hold a sync task (and its
/// per-account lock) long enough to make both Sync and Remove look frozen.
fn connect_direct(host: &str, port: u16) -> Result<TcpStream, String> {
    let target = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let addresses = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("解析邮件服务器 {target} 失败: {e}"))?;
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect_timeout(&address, TUNNEL_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(error) => last_error = Some(error),
        }
    }
    Err(format!(
        "连接邮件服务器 {target} 失败（每个地址最多等待 {} 秒）: {}",
        TUNNEL_TIMEOUT.as_secs(),
        last_error
            .map(|error| error.to_string())
            .unwrap_or_else(|| "服务器地址没有解析到可连接的 IP".into())
    ))
}

/// Establish the tunnel and return the raw stream that now behaves as a
/// direct connection to `host:port`.
fn tunnel(spec: &ProxySpec, host: &str, port: u16) -> Result<TcpStream, String> {
    match spec.kind {
        ProxyKind::Http => http_connect(spec, host, port),
        ProxyKind::Socks5 => socks5_connect(spec, host, port),
    }
}

/// Dial the proxy endpoint itself (shared by both tunnel dialects).
fn connect_to_proxy(spec: &ProxySpec) -> Result<TcpStream, String> {
    let mut last = None;
    for addr in (spec.host.as_str(), spec.port)
        .to_socket_addrs()
        .map_err(|e| format!("解析代理地址 {} 失败: {e}", spec.host))?
    {
        match std::net::TcpStream::connect_timeout(&addr, TUNNEL_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(e) => last = Some(e),
        }
    }
    Err(format!(
        "连接代理 {}:{} 失败: {}",
        spec.host,
        spec.port,
        last.map(|e| e.to_string())
            .unwrap_or_else(|| "没有可用地址".into())
    ))
}

/// Without a read timeout a hung server (or a proxy that accepts CONNECT but
/// never answers) blocks the spawn_blocking thread forever.
///
/// The OS-level keepalive matters as much as the timeouts: an IDLE connection
/// that sits quietly for minutes gets silently dropped by home routers, CGNAT
/// gateways and proxy software that forgets the mapping. Without keepalive the
/// next `DONE` write hangs until the 30 s timeout, the watcher reconnects, and
/// the mail that arrived in between is late by a full reconnect cycle. The
/// Thunderbird stack (nsSocketTransport) keeps the same budget: probe after
/// 30 s of silence, then every 10 s, give up after 3 misses.
fn set_timeouts(stream: &TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_nodelay(true);
    enable_keepalive(stream);
}

fn enable_keepalive(stream: &TcpStream) {
    let mut ka = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(30))
        .with_interval(Duration::from_secs(10));
    // The retry count is a Windows extension (SIO_KEEPALIVE_VALS); on other
    // platforms the OS default count applies, which is fine.
    #[cfg(windows)]
    {
        ka = ka.with_retries(3);
    }
    let _ = socket2::SockRef::from(stream).set_tcp_keepalive(&ka);
}

/* --------------------------------------------------------------- HTTP CONNECT */

/// `CONNECT host:port` through an HTTP proxy, Basic auth when configured.
fn http_connect(spec: &ProxySpec, host: &str, port: u16) -> Result<TcpStream, String> {
    let mut stream = connect_to_proxy(spec)?;
    let _ = stream.set_read_timeout(Some(TUNNEL_TIMEOUT));
    let _ = stream.set_write_timeout(Some(TUNNEL_TIMEOUT));

    let target = format!("{host}:{port}");
    // `Connection: close` keeps the proxy from treating the tunnel as a
    // keep-alive request it may re-route after the handshake.
    let request = match &spec.auth {
        Some((user, pass)) => format!(
            "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Authorization: Basic {}\r\nUser-Agent: MailMuse\r\nConnection: close\r\n\r\n",
            basic_auth(user, pass)
        ),
        None => format!(
            "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nUser-Agent: MailMuse\r\nConnection: close\r\n\r\n"
        ),
    };
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("向代理 {}:{} 发送 CONNECT 失败: {e}", spec.host, spec.port))?;

    // Read only the header block; for a CONNECT the proxy sends no body, so
    // nothing of value can be sitting in the BufReader's buffer afterwards.
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("代理 {}:{} 未响应 CONNECT: {e}", spec.host, spec.port))?;
    let (status, reason) = parse_connect_status(line.trim_end()).ok_or_else(|| {
        format!(
            "代理 {}:{} 返回了无法理解的响应: {line:?}",
            spec.host, spec.port
        )
    })?;
    if status != 200 {
        return Err(format!(
            "代理 {}:{} 拒绝了到 {host}:{port} 的隧道 (HTTP {status} {reason})",
            spec.host, spec.port
        ));
    }
    // Drain the remaining headers up to the blank line.
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) if line == "\r\n" || line == "\n" => break,
            Ok(_) => continue,
            Err(_) => break,
        }
    }

    // The BufReader only ever buffered CONNECT response headers; the tunnel
    // payload is untouched.
    Ok(reader.into_inner())
}

/// Parse the CONNECT status line: `HTTP/1.1 200 Connection established`.
fn parse_connect_status(line: &str) -> Option<(u16, &str)> {
    let rest = line.strip_prefix("HTTP/")?;
    let mut parts = rest.splitn(3, ' ');
    let _version = parts.next()?;
    let status = parts.next()?;
    let reason = parts.next().unwrap_or("");
    Some((status.parse().ok()?, reason))
}

fn basic_auth(user: &str, pass: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"))
}

/* ---------------------------------------------------------------------- SOCKS5 */

/// SOCKS5 connect with remote DNS: the hostname goes to the proxy verbatim.
fn socks5_connect(spec: &ProxySpec, host: &str, port: u16) -> Result<TcpStream, String> {
    let mut stream = connect_to_proxy(spec)?;
    let _ = stream.set_read_timeout(Some(TUNNEL_TIMEOUT));
    let _ = stream.set_write_timeout(Some(TUNNEL_TIMEOUT));

    // Greeting: offer no-auth, plus username/password when we have credentials.
    let wants_auth = spec.auth.is_some();
    let greeting: &[u8] = if wants_auth {
        &[0x05, 0x02, 0x00, 0x02]
    } else {
        &[0x05, 0x01, 0x00]
    };
    stream
        .write_all(greeting)
        .map_err(socks_io("发送 SOCKS5 握手失败", spec))?;

    let mut reply = [0u8; 2];
    stream
        .read_exact(&mut reply)
        .map_err(socks_io("读取 SOCKS5 方法选择失败", spec))?;
    if reply[0] != 0x05 {
        return Err(format!(
            "{} 不是 SOCKS5 代理（协议版本 0x{:02x}）",
            spec.host, reply[0]
        ));
    }
    match reply[1] {
        0x00 => {}
        0x02 if wants_auth => {
            let (user, pass) = spec.auth.as_ref().expect("checked above");
            let mut auth_req = vec![0x01u8, user.len().min(255) as u8];
            auth_req.extend_from_slice(&user.as_bytes()[..user.len().min(255)]);
            auth_req.push(pass.len().min(255) as u8);
            auth_req.extend_from_slice(&pass.as_bytes()[..pass.len().min(255)]);
            stream
                .write_all(&auth_req)
                .map_err(socks_io("发送 SOCKS5 认证失败", spec))?;
            let mut auth_reply = [0u8; 2];
            stream
                .read_exact(&mut auth_reply)
                .map_err(socks_io("读取 SOCKS5 认证结果失败", spec))?;
            if auth_reply[1] != 0x00 {
                return Err(format!(
                    "代理 {}:{} 的账号或密码被拒绝",
                    spec.host, spec.port
                ));
            }
        }
        0xFF => {
            return Err(format!(
                "代理 {}:{} 不支持任何可用的认证方式{}",
                spec.host,
                spec.port,
                if wants_auth {
                    "（含用户名/密码）"
                } else {
                    ""
                }
            ))
        }
        other => {
            return Err(format!(
                "代理 {}:{} 选择了未知认证方式 0x{other:02x}",
                spec.host, spec.port
            ))
        }
    }

    // CONNECT with a domain name (ATYP=0x03): the proxy resolves it, we never
    // see or choose an IP.
    let host_bytes = host.as_bytes();
    if host_bytes.len() > 255 {
        return Err(format!("主机名过长，无法通过 SOCKS5 隧道: {host}"));
    }
    let mut request = Vec::with_capacity(7 + host_bytes.len());
    request.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    request.extend_from_slice(host_bytes);
    request.extend_from_slice(&port.to_be_bytes());
    stream
        .write_all(&request)
        .map_err(socks_io("发送 SOCKS5 连接请求失败", spec))?;

    let mut head = [0u8; 4];
    stream
        .read_exact(&mut head)
        .map_err(socks_io("读取 SOCKS5 连接结果失败", spec))?;
    if head[0] != 0x05 {
        return Err(format!(
            "代理 {}:{} 的响应不是 SOCKS5",
            spec.host, spec.port
        ));
    }
    if head[1] != 0x00 {
        return Err(format!(
            "SOCKS5 代理 {}:{} 无法连接 {host}:{port}: {}",
            spec.host,
            spec.port,
            socks_error(head[1])
        ));
    }
    // Skip BND.ADDR (length depends on ATYP) and BND.PORT — we do not need
    // them, but leaving them unread would corrupt any later reply.
    let skip = match head[3] {
        0x01 => 4 + 2,
        0x03 => {
            let mut len = [0u8; 1];
            stream
                .read_exact(&mut len)
                .map_err(socks_io("读取 SOCKS5 绑定地址失败", spec))?;
            len[0] as usize + 2
        }
        0x04 => 16 + 2,
        _ => 6,
    };
    let mut bound = vec![0u8; skip];
    stream
        .read_exact(&mut bound)
        .map_err(socks_io("读取 SOCKS5 绑定地址失败", spec))?;
    Ok(stream)
}

fn socks_io<'a>(
    context: &'static str,
    spec: &'a ProxySpec,
) -> impl Fn(std::io::Error) -> String + 'a {
    move |e| format!("{context}（代理 {}:{}）: {e}", spec.host, spec.port)
}

/// RFC 1928 reply codes, in words the user can act on.
fn socks_error(rep: u8) -> &'static str {
    match rep {
        0x01 => "代理发生一般性故障",
        0x02 => "代理不允许该连接（规则拦截）",
        0x03 => "代理无法访问目标网络",
        0x04 => "代理无法访问目标主机",
        0x05 => "代理拒绝了该连接",
        0x06 => "TTL 过期",
        0x07 => "代理不支持该地址类型",
        _ => "未知错误",
    }
}

/* ------------------------------------------------------------------------- TLS */

/// Wrap a plaintext stream in TLS, with `host` as the SNI / verification name.
///
/// `host` is always the original domain the user (or autodiscovery) asked
/// for — never a proxy IP: the certificate must identify the mail server,
/// and schannel/OpenSSL derive the ClientHello SNI from exactly this string.
pub fn tls(host: &str, insecure: bool, stream: TcpStream) -> Result<TlsStream<TcpStream>, String> {
    let mut builder = native_tls::TlsConnector::builder();
    if insecure {
        // Private CA / self-signed certificate: only when the user opted in
        // per account.
        builder.danger_accept_invalid_certs(true);
        builder.danger_accept_invalid_hostnames(true);
    }
    let connector = builder
        .build()
        .map_err(|e| format!("TLS 初始化失败: {e}"))?;
    connector
        .connect(host, stream)
        .map_err(|e| format!("TLS 握手失败（{host}）: {e}"))
}

/* ---------------------------------------------------------------------- tests */

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn connect_status_line_is_parsed() {
        assert_eq!(
            parse_connect_status("HTTP/1.1 200 Connection established"),
            Some((200, "Connection established"))
        );
        assert_eq!(parse_connect_status("HTTP/1.0 200 ok"), Some((200, "ok")));
        assert_eq!(
            parse_connect_status("HTTP/1.1 407 Proxy Authentication Required"),
            Some((407, "Proxy Authentication Required"))
        );
        assert_eq!(parse_connect_status("garbage"), None);
        assert_eq!(parse_connect_status("HTTP/1.1 six"), None);
    }

    #[test]
    fn socks_errors_are_translated() {
        assert_eq!(socks_error(0x05), "代理拒绝了该连接");
        assert_eq!(socks_error(0x07), "代理不支持该地址类型");
        assert_eq!(socks_error(0x63), "未知错误");
    }

    fn free_listener() -> (TcpListener, u16) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        (listener, port)
    }

    #[test]
    fn direct_connection_uses_resolved_socket_address() {
        let (listener, port) = free_listener();
        let peer = thread::spawn(move || listener.accept().expect("accept").0.peer_addr());

        let stream = connect_direct("127.0.0.1", port).expect("direct connection");
        assert_eq!(stream.peer_addr().expect("peer address").port(), port);
        let accepted_peer = peer
            .join()
            .expect("listener thread")
            .expect("accepted peer");
        assert_eq!(
            accepted_peer.ip(),
            stream.local_addr().expect("local address").ip()
        );
    }

    fn http_proxy_spec(port: u16, auth: Option<(&str, &str)>) -> ProxySpec {
        ProxySpec {
            kind: ProxyKind::Http,
            host: "127.0.0.1".into(),
            port,
            auth: auth.map(|(u, p)| (u.into(), p.into())),
        }
    }

    #[test]
    fn http_connect_tunnel_carries_the_target_and_basic_auth() {
        let (listener, port) = free_listener();
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut buf = Vec::new();
            let mut one = [0u8; 1];
            // Read until the end of the request headers.
            loop {
                if sock.read(&mut one).unwrap_or(0) == 0 {
                    break;
                }
                buf.push(one[0]);
                if buf.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            let request = String::from_utf8_lossy(&buf).to_string();
            assert!(
                request.starts_with("CONNECT mail.example.org:993 HTTP/1.1\r\n"),
                "{request}"
            );
            assert!(request.contains("Host: mail.example.org:993"));
            // RFC 7617 Basic: base64("user:pass").
            assert!(
                request.contains("Proxy-Authorization: Basic dXNlcjpwYXNz"),
                "{request}"
            );
            sock.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
                .unwrap();
            // Whatever the client says after the tunnel must reach us.
            let mut echo = [0u8; 4];
            sock.read_exact(&mut echo).unwrap();
            assert_eq!(&echo, b"PING");
            sock.write_all(b"PONG").unwrap();
        });

        let spec = http_proxy_spec(port, Some(("user", "pass")));
        let mut stream = tunnel(&spec, "mail.example.org", 993).expect("tunnel");
        stream.write_all(b"PING").expect("write through tunnel");
        let mut back = [0u8; 4];
        stream.read_exact(&mut back).expect("read through tunnel");
        assert_eq!(&back, b"PONG");
    }

    #[test]
    fn http_connect_surfaces_the_proxy_rejection() {
        let (listener, port) = free_listener();
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut drain = [0u8; 1024];
            let _ = sock.read(&mut drain);
            sock.write_all(b"HTTP/1.1 403 Forbidden\r\n\r\n").unwrap();
        });
        let err = tunnel(&http_proxy_spec(port, None), "mail.example.org", 993).unwrap_err();
        assert!(err.contains("403"), "{err}");
        assert!(err.contains("mail.example.org:993"), "{err}");
    }

    #[test]
    fn socks5_tunnel_sends_the_hostname_and_never_resolves_it_locally() {
        let (listener, port) = free_listener();
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut greeting = [0u8; 3];
            sock.read_exact(&mut greeting).unwrap();
            assert_eq!(&greeting, &[0x05, 0x01, 0x00], "client offers no-auth only");
            sock.write_all(&[0x05, 0x00]).unwrap();

            // VER REP RSV ATYP LEN + domain + port.
            let mut head = [0u8; 5];
            sock.read_exact(&mut head).unwrap();
            assert_eq!(head[3], 0x03, "the target must travel as a domain name");
            let mut domain = vec![0u8; head[4] as usize];
            sock.read_exact(&mut domain).unwrap();
            assert_eq!(domain, b"imap.example.net", "the raw hostname, not an IP");
            let mut port_bytes = [0u8; 2];
            sock.read_exact(&mut port_bytes).unwrap();
            assert_eq!(u16::from_be_bytes(port_bytes), 993);

            // Success + BND.ADDR(4) + BND.PORT(2).
            sock.write_all(&[0x05, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .unwrap();
            let mut echo = [0u8; 4];
            sock.read_exact(&mut echo).unwrap();
            assert_eq!(&echo, b"PING");
            sock.write_all(b"PONG").unwrap();
        });

        let spec = ProxySpec {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port,
            auth: None,
        };
        let mut stream = tunnel(&spec, "imap.example.net", 993).expect("tunnel");
        stream.write_all(b"PING").expect("write through tunnel");
        let mut back = [0u8; 4];
        stream.read_exact(&mut back).expect("read through tunnel");
        assert_eq!(&back, b"PONG");
    }

    #[test]
    fn socks5_refusal_names_the_target() {
        let (listener, port) = free_listener();
        thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut greeting = [0u8; 3];
            sock.read_exact(&mut greeting).unwrap();
            sock.write_all(&[0x05, 0x00]).unwrap();
            // Consume the request, then refuse with "host unreachable".
            let mut head = [0u8; 5];
            sock.read_exact(&mut head).unwrap();
            let mut domain = vec![0u8; head[4] as usize];
            sock.read_exact(&mut domain).unwrap();
            let mut port_bytes = [0u8; 2];
            sock.read_exact(&mut port_bytes).unwrap();
            sock.write_all(&[0x05, 0x04, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .unwrap();
        });
        let spec = ProxySpec {
            kind: ProxyKind::Socks5,
            host: "127.0.0.1".into(),
            port,
            auth: None,
        };
        let err = tunnel(&spec, "dead.example.net", 993).unwrap_err();
        assert!(err.contains("dead.example.net:993"), "{err}");
        assert!(err.contains("无法访问目标主机"), "{err}");
    }
}
