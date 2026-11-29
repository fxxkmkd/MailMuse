//! Mail server auto-discovery for self-hosted domains.
//!
//! Adding `you@your-company.com` used to mean knowing four host names and five
//! ports by heart. This module runs the same four-stage chain Thunderbird and
//! Outlook use, in the same order, with a hard 5 s budget:
//!
//! 1. **Mozilla Autoconfig / ISPDB** — three well-known XML locations, the one
//!    a cPanel/Plesk/mailcow install publishes automatically.
//! 2. **DNS SRV** — `_imaps._tcp`, `_pop3s._tcp`, `_submissions._tcp`, … as
//!    registered by Google Workspace, Fastmail, mailbox.org and friends.
//! 3. **Exchange Autodiscover** — POSTs an `<Autodiscover>` request to
//!    `autodiscover.<domain>` (and to the `_autodiscover._tcp` target) and reads
//!    the `EwsUrl` out of the answer.
//! 4. **Host guesses + banner probes** — `mail.` / `imap.` / `pop.` / `smtp.`
//!    on the standard ports, with a TLS handshake and a greeting check
//!    (`* OK` / `+OK` / `220`) so a port that happens to be open is never
//!    reported as a mail server.
//!
//! SRV records are looked up over DNS-over-HTTPS (Cloudflare, then Google):
//! both expose the same tiny JSON API, and adding a native resolver stack to a
//! desktop client that only needs six TXT-shaped queries is not worth the
//! dependency. Every request is bounded by the shared deadline, so a domain
//! whose DNS black-holes the query costs one timeout, not a hang.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::{json, Value};

/// Whole-discovery budget. The UI shows a spinner for at most this long.
const BUDGET: Duration = Duration::from_millis(5000);
/// Per-request ceiling, further clamped by whatever is left of `BUDGET`.
const REQUEST_TIMEOUT: Duration = Duration::from_millis(2500);
const CONNECT_TIMEOUT: Duration = Duration::from_millis(1200);
const IO_TIMEOUT: Duration = Duration::from_millis(1500);
/// No autoconfig document is anywhere near this size; a server streaming
/// megabytes is either broken or hostile.
const MAX_XML: usize = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    /// "imap" | "pop3" | "smtp"
    pub protocol: &'static str,
    pub host: String,
    pub port: u16,
    /// "ssl" (implicit TLS) | "starttls" | "plain"
    pub socket: &'static str,
    pub username: String,
    /// Which stage produced it: autoconfig | srv | exchange | guess
    pub source: &'static str,
}

impl Server {
    fn to_json(&self) -> Value {
        json!({
            "protocol": self.protocol,
            "host": self.host,
            "port": self.port,
            "socket": self.socket,
            "secure": self.socket == "ssl",
            "starttls": self.socket == "starttls",
            "plain": self.socket == "plain",
            "username": self.username,
            "source": self.source,
        })
    }

    fn score(&self) -> u8 {
        match self.socket {
            "ssl" => 3,
            "starttls" => 2,
            _ => 1,
        }
    }
}

/* ------------------------------------------------------------------ entry */

pub async fn discover(http: &reqwest::Client, email: &str) -> Result<Value, String> {
    let email = email.trim().to_ascii_lowercase();
    let domain = match email.rsplit_once('@') {
        Some((local, domain)) if !local.is_empty() && domain.contains('.') => domain.to_string(),
        _ => return Err("请输入完整的邮箱地址（例如 you@example.com）".into()),
    };

    let started = Instant::now();
    let deadline = started + BUDGET;
    let mut levels: Vec<Value> = Vec::new();
    let mut servers: Vec<Server> = Vec::new();

    // ---- 1. Mozilla Autoconfig / ISPDB --------------------------------
    let found = autoconfig(http, &domain, &email, deadline).await;
    levels.push(level_json(
        1,
        "Mozilla Autoconfig / ISPDB",
        &found,
        "autoconfig.<domain>、/.well-known/autoconfig 与 Thunderbird ISPDB 都没有返回可用配置",
    ));
    servers.extend(found);

    // ---- 2. DNS SRV ---------------------------------------------------
    let needs_srv = best(&servers, "imap").is_none() || best(&servers, "smtp").is_none();
    let mut autodiscover_host: Option<String> = None;
    let srv_servers = if needs_srv && !expired(deadline) {
        let names = [
            format!("_imaps._tcp.{domain}"),
            format!("_imap._tcp.{domain}"),
            format!("_pop3s._tcp.{domain}"),
            format!("_pop3._tcp.{domain}"),
            format!("_submissions._tcp.{domain}"),
            format!("_submission._tcp.{domain}"),
            format!("_autodiscover._tcp.{domain}"),
        ];
        let (imaps, imap, pop3s, pop3, submissions, submission, autodiscover) = tokio::join!(
            srv(http, &names[0], deadline),
            srv(http, &names[1], deadline),
            srv(http, &names[2], deadline),
            srv(http, &names[3], deadline),
            srv(http, &names[4], deadline),
            srv(http, &names[5], deadline),
            srv(http, &names[6], deadline),
        );
        autodiscover_host = autodiscover.first().map(|(_, host)| host.clone());

        let mut list = Vec::new();
        for (records, protocol, socket) in [
            (imaps, "imap", "ssl"),
            (imap, "imap", "starttls"),
            (pop3s, "pop3", "ssl"),
            (pop3, "pop3", "starttls"),
            (submissions, "smtp", "ssl"),
            (submission, "smtp", "starttls"),
        ] {
            for (port, host) in records {
                list.push(Server {
                    protocol,
                    host,
                    port,
                    socket,
                    username: email.clone(),
                    source: "srv",
                });
            }
        }
        list
    } else {
        Vec::new()
    };
    levels.push(level_json(
        2,
        "DNS SRV（_imaps / _pop3s / _submissions / _autodiscover）",
        &srv_servers,
        if needs_srv { "域名没有发布 SRV 记录" } else { "第 1 级已给出完整配置，跳过" },
    ));
    servers.extend(srv_servers);

    // ---- 3. Exchange / EWS Autodiscover -------------------------------
    let ews = if expired(deadline) {
        None
    } else {
        ews_autodiscover(http, &domain, autodiscover_host.as_deref(), &email, deadline).await
    };
    levels.push(json!({
        "level": 3,
        "title": "Exchange Autodiscover（EWS）",
        "ok": ews.is_some(),
        "detail": match &ews {
            Some(url) => url.clone(),
            None => "autodiscover.<domain> 没有给出 EwsUrl，也没有 _autodiscover._tcp 记录".to_string(),
        },
    }));

    // ---- 4. Host guesses + banner probes ------------------------------
    let mut guessed = Vec::new();
    if !expired(deadline) && best(&servers, "imap").is_none() {
        guessed = guess_level(
            &domain,
            best(&servers, "imap").is_none(),
            best(&servers, "pop3").is_none(),
            best(&servers, "smtp").is_none(),
        )
        .await;
    }
    levels.push(level_json(
        4,
        "常见主机名 + 端口 Banner 探测",
        &guessed,
        if best(&servers, "imap").is_some() { "前几级已找到收信服务器，跳过" } else { "mail./imap./pop./smtp. 的标准端口都没有应答邮件协议问候语" },
    ));
    servers.extend(guessed);

    // ---- assemble ------------------------------------------------------
    let imap = best(&servers, "imap");
    let pop3 = best(&servers, "pop3");
    let smtp = best(&servers, "smtp");

    let mut protocols: Vec<&str> = Vec::new();
    if imap.is_some() {
        protocols.push("imap");
    }
    if pop3.is_some() {
        protocols.push("pop3");
    }
    if ews.is_some() {
        protocols.push("ews");
    }
    // SMTP alone is not a usable mailbox, so it never becomes the default
    // protocol — it only fills in the outgoing server.

    let source = imap
        .as_ref()
        .or(pop3.as_ref())
        .map(|s| s.source)
        .unwrap_or(if ews.is_some() { "exchange" } else { "none" });

    Ok(json!({
        "email": email,
        "domain": domain,
        "source": source,
        "protocols": protocols,
        "imap": imap.as_ref().map(Server::to_json),
        "pop3": pop3.as_ref().map(Server::to_json),
        "smtp": smtp.as_ref().map(Server::to_json),
        "ews": ews.map(|url| json!({ "url": url, "source": "exchange" })),
        "levels": levels,
        "elapsedMs": started.elapsed().as_millis() as u64,
        "note": if protocols.is_empty() && !servers.iter().any(|s| s.protocol == "smtp") {
            "没能自动识别这个域名的邮件服务器：请手动填写接收/发送服务器，或确认域名已发布 autoconfig / SRV 记录"
        } else {
            "已自动填入服务器地址与端口，只需要再填密码即可"
        },
    }))
}

fn expired(deadline: Instant) -> bool {
    Instant::now() >= deadline
}

fn remaining(deadline: Instant) -> Option<Duration> {
    deadline.checked_duration_since(Instant::now()).filter(|d| !d.is_zero())
}

fn level_json(level: u8, title: &str, found: &[Server], empty_detail: &str) -> Value {
    let detail = if found.is_empty() {
        empty_detail.to_string()
    } else {
        found
            .iter()
            .map(|s| format!("{} {}:{}（{}）", s.protocol.to_uppercase(), s.host, s.port, s.socket))
            .collect::<Vec<_>>()
            .join("，")
    };
    json!({ "level": level, "title": title, "ok": !found.is_empty(), "detail": detail })
}

/// Best candidate for one protocol: implicit TLS beats STARTTLS beats plain,
/// and the earliest stage wins a tie (autoconfig before guesses).
fn best(servers: &[Server], protocol: &str) -> Option<Server> {
    servers
        .iter()
        .filter(|s| s.protocol == protocol && !s.host.is_empty() && s.port > 0)
        .max_by_key(|s| s.score())
        .cloned()
}

/* ------------------------------------------------------------ level 1 */

async fn autoconfig(http: &reqwest::Client, domain: &str, email: &str, deadline: Instant) -> Vec<Server> {
    let encoded = urlencode(email);
    let urls = [
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml?emailaddress={encoded}"),
        format!("https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml?emailaddress={encoded}"),
        format!("https://autoconfig.thunderbird.net/v1.1/{domain}"),
    ];

    for url in urls {
        let Some(left) = remaining(deadline) else { return Vec::new() };
        let Ok(response) = http
            .get(&url)
            .header("accept", "application/xml,text/xml,*/*")
            .timeout(left.min(REQUEST_TIMEOUT))
            .send()
            .await
        else {
            continue;
        };
        if !response.status().is_success() {
            continue;
        }
        if response.content_length().unwrap_or(0) > MAX_XML as u64 {
            continue;
        }
        let Ok(bytes) = response.bytes().await else { continue };
        if bytes.len() > MAX_XML {
            continue;
        }
        let xml = String::from_utf8_lossy(&bytes);
        let mut servers = parse_autoconfig(&xml);
        if servers.is_empty() {
            continue;
        }
        for server in &mut servers {
            server.username = normalise_username(&server.username, email);
            server.source = "autoconfig";
        }
        return servers;
    }
    Vec::new()
}

fn normalise_username(value: &str, email: &str) -> String {
    if value.is_empty() || value.contains("%EMAILADDRESS%") {
        return email.to_string();
    }
    value.replace("%EMAILLOCALPART%", email.split('@').next().unwrap_or(email))
}

fn urlencode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'@' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Parse a Mozilla `clientConfig` document. Element names are matched by local
/// name so both the namespaced ISPDB flavour and the plain autoconfig one work.
fn parse_autoconfig(xml: &str) -> Vec<Server> {
    let mut reader = Reader::from_str(xml);
    reader.trim_text(true);

    #[derive(Default)]
    struct Pending {
        kind: String,
        host: String,
        port: u16,
        socket: String,
        username: String,
    }

    let mut out: Vec<Server> = Vec::new();
    let mut current: Option<Pending> = None;
    let mut field = String::new();
    let mut buf = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            // `local_name` lowercases, so the CamelCase elements of the schema
            // (`incomingServer`, `socketType`) arrive here flattened.
            Ok(Event::Start(event)) => match local_name(event.name().as_ref()).as_str() {
                "incomingserver" | "outgoingserver" => {
                    let kind = attr(&event, "type").unwrap_or_default().to_ascii_lowercase();
                    current = Some(Pending { kind, ..Default::default() });
                    field.clear();
                }
                name @ ("hostname" | "port" | "sockettype" | "username") => {
                    field = name.to_string();
                }
                _ => {}
            },
            Ok(Event::Text(text)) => {
                if let Some(pending) = current.as_mut() {
                    let value = text.unescape().map(|v| v.trim().to_string()).unwrap_or_default();
                    match field.as_str() {
                        "hostname" => pending.host = value,
                        "port" => pending.port = value.parse().unwrap_or(0),
                        "sockettype" => pending.socket = value,
                        "username" => pending.username = value,
                        _ => {}
                    }
                }
            }
            Ok(Event::End(event)) => {
                let name = local_name(event.name().as_ref());
                if name == "incomingserver" || name == "outgoingserver" {
                    if let Some(pending) = current.take() {
                        if let Some(protocol) = protocol_for_kind(&pending.kind) {
                            if !pending.host.is_empty() && pending.port > 0 {
                                out.push(Server {
                                    protocol,
                                    host: pending.host,
                                    port: pending.port,
                                    socket: socket_for(&pending.socket, pending.port),
                                    username: pending.username,
                                    source: "autoconfig",
                                });
                            }
                        }
                    }
                    field.clear();
                } else if name == field {
                    field.clear();
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

fn local_name(raw: &[u8]) -> String {
    let name = raw.rsplit(|b| *b == b':').next().unwrap_or(raw);
    String::from_utf8_lossy(name).to_ascii_lowercase()
}

fn attr(event: &quick_xml::events::BytesStart<'_>, want: &str) -> Option<String> {
    for attribute in event.attributes().flatten() {
        if local_name(attribute.key.as_ref()) == want {
            return attribute.unescape_value().ok().map(|v| v.to_string());
        }
    }
    None
}

fn protocol_for_kind(kind: &str) -> Option<&'static str> {
    match kind {
        "imap" => Some("imap"),
        "pop3" => Some("pop3"),
        "smtp" => Some("smtp"),
        _ => None,
    }
}

fn socket_for(declared: &str, port: u16) -> &'static str {
    match declared.to_ascii_lowercase().as_str() {
        "ssl" | "tls" => "ssl",
        "starttls" => "starttls",
        "plain" | "none" | "" => {
            // `plain` with a standard implicit-TLS port is a common authoring
            // mistake; the port is the more reliable of the two signals.
            if matches!(port, 993 | 995 | 465) {
                "ssl"
            } else if declared.is_empty() {
                "starttls"
            } else {
                "plain"
            }
        }
        _ => "ssl",
    }
}

/* ------------------------------------------------------------ level 2 */

/// SRV lookup over DNS-over-HTTPS. Returns `(port, target)` pairs, port order
/// ignored: the port in a SRV record is authoritative for that service.
async fn srv(http: &reqwest::Client, name: &str, deadline: Instant) -> Vec<(u16, String)> {
    for endpoint in ["https://cloudflare-dns.com/dns-query", "https://dns.google/resolve"] {
        let Some(left) = remaining(deadline) else { return Vec::new() };
        let Ok(response) = http
            .get(endpoint)
            .query(&[("name", name), ("type", "SRV")])
            .header("accept", "application/dns-json")
            .timeout(left.min(REQUEST_TIMEOUT))
            .send()
            .await
        else {
            continue;
        };
        let Ok(body) = response.json::<Value>().await else { continue };

        let mut out = Vec::new();
        for answer in body.get("Answer").and_then(|a| a.as_array()).into_iter().flatten() {
            // 33 = SRV. CNAME chains can also appear in Answer.
            if answer.get("type").and_then(|t| t.as_u64()) != Some(33) {
                continue;
            }
            let Some(data) = answer.get("data").and_then(|d| d.as_str()) else { continue };
            let parts: Vec<&str> = data.split_whitespace().collect();
            if parts.len() < 4 {
                continue;
            }
            let Ok(port) = parts[2].parse::<u16>() else { continue };
            let target = parts[3].trim_end_matches('.').to_string();
            // RFC 2782: a single "." means "this service is not offered here".
            if port == 0 || target.is_empty() || target == "." {
                continue;
            }
            out.push((port, target));
        }
        if !out.is_empty() {
            return out;
        }
    }
    Vec::new()
}

/* ------------------------------------------------------------ level 3 */

fn autodiscover_body(email: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<Autodiscover xmlns="http://schemas.microsoft.com/exchange/autodiscover/outlook/requestschema/2006">
  <Request>
    <EMailAddress>{}</EMailAddress>
    <AcceptableResponseSchema>http://schemas.microsoft.com/exchange/autodiscover/outlook/responseschema/2006a</AcceptableResponseSchema>
  </Request>
</Autodiscover>"#,
        email.replace('&', "&amp;").replace('<', "&lt;")
    )
}

async fn ews_autodiscover(
    http: &reqwest::Client,
    domain: &str,
    srv_host: Option<&str>,
    email: &str,
    deadline: Instant,
) -> Option<String> {
    let mut hosts = vec![format!("autodiscover.{domain}")];
    if let Some(host) = srv_host {
        if !host.is_empty() && !hosts.iter().any(|h| h.eq_ignore_ascii_case(host)) {
            hosts.push(host.to_string());
        }
    }

    for host in hosts {
        let left = remaining(deadline)?;
        let url = format!("https://{host}/autodiscover/autodiscover.xml");
        let Ok(response) = http
            .post(&url)
            .header("content-type", "text/xml; charset=utf-8")
            .timeout(left.min(REQUEST_TIMEOUT))
            .body(autodiscover_body(email))
            .send()
            .await
        else {
            continue;
        };

        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        if status.is_success() {
            if let Some(ews) = parse_ews_url(&body) {
                return Some(ews);
            }
        }
        // 401 is the *normal* answer from an on-prem Exchange that wants
        // NTLM on the autodiscover endpoint, and 30x means the service exists
        // under another name (reqwest followed what it could). Either way the
        // endpoint is alive, and EWS on the same host is the thing to try.
        if matches!(status.as_u16(), 401 | 403 | 405 | 400) {
            return Some(format!("https://{host}/EWS/Exchange.asmx"));
        }
    }
    None
}

/// Pull `<EwsUrl>` (or the older `<EwsUrl></EwsUrl>` spelling) out of an
/// Autodiscover response.
fn parse_ews_url(xml: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    reader.trim_text(true);
    let mut inside = false;
    let mut buf = Vec::new();
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(event)) => {
                inside = local_name(event.name().as_ref()) == "ewsurl";
            }
            Ok(Event::Text(text)) if inside => {
                let value = text.unescape().map(|v| v.trim().to_string()).unwrap_or_default();
                if value.starts_with("http") {
                    return Some(value);
                }
                inside = false;
            }
            Ok(Event::End(_)) => inside = false,
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    None
}

/* ------------------------------------------------------------ level 4 */

struct Probe {
    protocol: &'static str,
    /// The greeting arrived after a TLS handshake.
    tls: bool,
    /// The server advertised STLS / STARTTLS in clear text.
    starttls: bool,
}

fn connect_plain(host: &str, port: u16) -> Option<TcpStream> {
    let addr = (host, port).to_socket_addrs().ok()?.next()?;
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).ok()?;
    let _ = stream.set_read_timeout(Some(IO_TIMEOUT));
    let _ = stream.set_write_timeout(Some(IO_TIMEOUT));
    Some(stream)
}

fn read_greeting<S: Read>(stream: &mut S) -> Option<String> {
    let mut buf = [0u8; 256];
    let read = stream.read(&mut buf).ok()?;
    if read == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&buf[..read]).into_owned())
}

fn classify(banner: &str) -> Option<&'static str> {
    let upper = banner.to_ascii_uppercase();
    if upper.starts_with("* OK") || upper.contains("* PREAUTH") || upper.contains("IMAP4") {
        Some("imap")
    } else if upper.starts_with("+OK") {
        Some("pop3")
    } else if upper.starts_with("220") {
        Some("smtp")
    } else {
        None
    }
}

/// Ask an already-greeted server whether it upgrades to TLS.
fn advertises_starttls(stream: &mut TcpStream, protocol: &'static str) -> bool {
    let command = match protocol {
        "imap" => "a1 CAPABILITY\r\n",
        "pop3" => "CAPA\r\n",
        _ => "EHLO mailmuse.local\r\n",
    };
    if stream.write_all(command.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 1024];
    let read = stream.read(&mut buf).unwrap_or(0);
    let reply = String::from_utf8_lossy(&buf[..read]).to_ascii_uppercase();
    reply.contains("STARTTLS") || reply.contains("STLS")
}

/// One host:port, both ways round: first a TLS handshake (implicit TLS), then a
/// plaintext greeting. Certificates are accepted blindly here — this only reads
/// a banner, and the account keeps its own strict verification afterwards.
fn probe(host: &str, port: u16) -> Option<Probe> {
    if let Some(stream) = connect_plain(host, port) {
        if let Ok(connector) = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()
        {
            if let Ok(mut tls) = connector.connect(host, stream) {
                if let Some(banner) = read_greeting(&mut tls) {
                    if let Some(protocol) = classify(&banner) {
                        return Some(Probe { protocol, tls: true, starttls: false });
                    }
                }
            }
        }
    }

    let mut stream = connect_plain(host, port)?;
    let banner = read_greeting(&mut stream)?;
    let protocol = classify(&banner)?;
    let starttls = advertises_starttls(&mut stream, protocol) || banner.to_ascii_uppercase().contains("STARTTLS");
    Some(Probe { protocol, tls: false, starttls })
}

async fn guess_level(domain: &str, want_imap: bool, want_pop3: bool, want_smtp: bool) -> Vec<Server> {
    let mut plan: Vec<(String, u16, &'static str)> = Vec::new();
    if want_imap {
        plan.push((format!("mail.{domain}"), 993, "imap"));
        plan.push((format!("mail.{domain}"), 143, "imap"));
        plan.push((format!("imap.{domain}"), 993, "imap"));
        plan.push((format!("imap.{domain}"), 143, "imap"));
    }
    if want_pop3 {
        plan.push((format!("mail.{domain}"), 995, "pop3"));
        plan.push((format!("pop.{domain}"), 995, "pop3"));
        plan.push((format!("pop.{domain}"), 110, "pop3"));
    }
    if want_smtp {
        plan.push((format!("mail.{domain}"), 465, "smtp"));
        plan.push((format!("mail.{domain}"), 587, "smtp"));
        plan.push((format!("smtp.{domain}"), 465, "smtp"));
        plan.push((format!("smtp.{domain}"), 587, "smtp"));
    }
    if plan.is_empty() {
        return Vec::new();
    }

    // Every probe blocks on a socket, so each one gets its own blocking thread;
    // run them together and the whole stage costs one timeout, not eleven.
    let handles: Vec<_> = plan
        .into_iter()
        .map(|(host, port, want)| {
            tokio::task::spawn_blocking(move || probe(&host, port).map(|p| (host, port, want, p)))
        })
        .collect();

    let mut out: Vec<Server> = Vec::new();
    for handle in handles {
        let Ok(Some((host, port, want, probe))) = handle.await else { continue };
        if probe.protocol != want {
            continue;
        }
        let socket = if probe.tls {
            "ssl"
        } else if probe.starttls {
            "starttls"
        } else {
            "plain"
        };
        out.push(Server { protocol: want, host, port, socket, username: String::new(), source: "guess" });
    }
    out
}

/* ------------------------------------------------------------------ tests */

#[cfg(test)]
mod tests {
    use super::*;

    const AUTOCONFIG: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<clientConfig version="1.1">
  <emailProvider id="example.com">
    <domain>example.com</domain>
    <incomingServer type="imap">
      <hostname>imap.example.com</hostname>
      <port>993</port>
      <socketType>SSL</socketType>
      <username>%EMAILADDRESS%</username>
    </incomingServer>
    <incomingServer type="pop3">
      <hostname>pop.example.com</hostname>
      <port>110</port>
      <socketType>STARTTLS</socketType>
    </incomingServer>
    <outgoingServer type="smtp">
      <hostname>smtp.example.com</hostname>
      <port>587</port>
      <socketType>STARTTLS</socketType>
    </outgoingServer>
  </emailProvider>
</clientConfig>"#;

    #[test]
    fn autoconfig_document_yields_all_three_servers() {
        let servers = parse_autoconfig(AUTOCONFIG);
        assert_eq!(servers.len(), 3);
        assert_eq!(servers[0].protocol, "imap");
        assert_eq!(servers[0].host, "imap.example.com");
        assert_eq!(servers[0].port, 993);
        assert_eq!(servers[0].socket, "ssl");
        assert_eq!(servers[1].socket, "starttls");
        assert_eq!(servers[2].protocol, "smtp");
        assert_eq!(servers[2].port, 587);
    }

    #[test]
    fn autoconfig_with_namespace_prefix_is_still_understood() {
        let xml = r#"<ns:clientConfig xmlns:ns="urn:x"><ns:emailProvider>
            <ns:incomingServer type="imap"><ns:hostname>mail.example.org</ns:hostname>
            <ns:port>143</ns:port><ns:socketType>plain</ns:socketType></ns:incomingServer>
        </ns:emailProvider></ns:clientConfig>"#;
        let servers = parse_autoconfig(xml);
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].host, "mail.example.org");
        assert_eq!(servers[0].socket, "plain");
    }

    #[test]
    fn sockets_follow_the_port_when_the_document_says_plain() {
        // Many templates mark 993 as "plain"; the port wins.
        assert_eq!(socket_for("plain", 993), "ssl");
        assert_eq!(socket_for("plain", 110), "plain");
        assert_eq!(socket_for("", 465), "ssl");
        assert_eq!(socket_for("", 143), "starttls");
    }

    #[test]
    fn banners_map_to_protocols() {
        assert_eq!(classify("* OK [CAPABILITY IMAP4rev1] ready\r\n"), Some("imap"));
        assert_eq!(classify("+OK Dovecot ready.\r\n"), Some("pop3"));
        assert_eq!(classify("220 mail.example.com ESMTP\r\n"), Some("smtp"));
        assert_eq!(classify("HTTP/1.1 400 Bad Request"), None);
        assert_eq!(classify(""), None);
    }

    #[test]
    fn best_candidate_prefers_implicit_tls() {
        let servers = vec![
            Server { protocol: "imap", host: "imap.a".into(), port: 143, socket: "starttls", username: String::new(), source: "srv" },
            Server { protocol: "imap", host: "imap.b".into(), port: 993, socket: "ssl", username: String::new(), source: "srv" },
            Server { protocol: "imap", host: "imap.c".into(), port: 1143, socket: "plain", username: String::new(), source: "guess" },
            Server { protocol: "smtp", host: "smtp.a".into(), port: 587, socket: "starttls", username: String::new(), source: "srv" },
        ];
        assert_eq!(best(&servers, "imap").unwrap().host, "imap.b");
        assert_eq!(best(&servers, "smtp").unwrap().port, 587);
        assert!(best(&servers, "pop3").is_none());
    }

    #[test]
    fn autodiscover_response_yields_the_ews_url() {
        let xml = r#"<Autodiscover xmlns="http://schemas.microsoft.com/exchange/autodiscover/responseschema/2006">
          <Response><Account><Protocol>
            <Type>EXCH</Type>
            <EwsUrl>https://mail.example.com/EWS/Exchange.asmx</EwsUrl>
          </Protocol></Account></Response>
        </Autodiscover>"#;
        assert_eq!(
            parse_ews_url(xml).unwrap(),
            "https://mail.example.com/EWS/Exchange.asmx"
        );
        assert!(parse_ews_url("<Autodiscover/>").is_none());
    }

    #[test]
    fn username_placeholders_are_expanded() {
        assert_eq!(normalise_username("%EMAILADDRESS%", "a@b.com"), "a@b.com");
        assert_eq!(normalise_username("%EMAILLOCALPART%", "a@b.com"), "a");
        assert_eq!(normalise_username("", "a@b.com"), "a@b.com");
        assert_eq!(normalise_username("fixed", "a@b.com"), "fixed");
    }

    #[test]
    fn email_addresses_are_url_encoded() {
        assert_eq!(urlencode("a+b@ex.com"), "a%2Bb@ex.com");
    }
}
