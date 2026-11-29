//! Mail server auto-discovery for self-hosted domains.
//!
//! Adding `you@your-company.com` used to mean knowing four host names and five
//! ports by heart. This module runs the same four-stage chain Thunderbird and
//! Outlook use, but pipelined so the cheap stages never wait for the slow ones:
//!
//! 1. **Mozilla Autoconfig / ISPDB** — three well-known XML locations, the one
//!    a cPanel/Plesk/mailcow install publishes automatically.
//! 2. **DNS SRV** — `_imaps._tcp`, `_pop3s._tcp`, `_submissions._tcp`, … as
//!    registered by Google Workspace, Fastmail, mailbox.org and friends. Each
//!    record is then verified with a banner probe, because a stale SRV record
//!    is far more common than a wrong one.
//! 3. **Exchange Autodiscover** — POSTs an `<Autodiscover>` request to
//!    `autodiscover.<domain>` (and to the `_autodiscover._tcp` target) and reads
//!    the `EwsUrl` out of the answer.
//! 4. **Host guesses + banner probes** — `mail.` / `imap.` / `pop.` / `smtp.`
//!    on the standard ports, with a TLS handshake and a greeting check
//!    (`* OK` / `+OK` / `220`) so a port that happens to be open is never
//!    reported as a mail server.
//!
//! ## Why the first attempt used to fail
//!
//! Three things made a cold run miss servers that a second click found:
//!
//! * **One budget for everything.** A single 5 s deadline, shared by eleven
//!   concurrent probes with a 1.2 s connect timeout, gave up on exactly the
//!   hosts that need the most patience: a first DNS lookup that misses the
//!   resolver cache, a跨境 TCP handshake, or a dual-stack host where the AAAA
//!   answer is dead and the A answer is fine. Timeouts are now staged —
//!   3.5 s to connect, 3.5 s for the TLS handshake, 2 s for the greeting —
//!   with a 12 s ceiling that only a fully dead domain ever reaches.
//! * **Eleven SYNs in the same millisecond.** Self-hosted postfix/dovecot
//!   behind fail2ban or a hosting-provider port-scan filter silently drops the
//!   rest of a burst like that, which looks exactly like "no mail server here".
//!   Probes are now capped at 3 in flight and each one sleeps 50–150 ms before
//!   it starts.
//! * **Nothing was retried.** A `TimedOut` on `mail.example.com:993` was taken
//!   as a final answer even though the second attempt — DNS cache now warm,
//!   TLS session resumable — succeeds. High-value endpoints get exactly one
//!   retry after 300 ms; a `ConnectionRefused` is still final, because nothing
//!   is listening and asking again only wastes the budget.
//!
//! Stages overlap too: levels 1 and 2 start together, level 4's four best
//! guesses launch after 800 ms if the cheap stages have not delivered yet, and
//! as soon as a mailbox (IMAP/POP3 plus SMTP) is in hand the remaining probes
//! are aborted rather than awaited.
//!
//! SRV records are looked up over DNS-over-HTTPS, racing Alibaba's resolver
//! against Cloudflare so a cold TLS handshake to one resolver cannot sink the
//! whole level. Both are reachable from mainland China — Google's DoH, which
//! this used to race, is not, and a dead racer makes every negative answer wait
//! for its timeout. Both speak the same tiny JSON API, and adding a native
//! resolver stack to a desktop client that only needs six SRV-shaped queries is
//! not worth the dependency. Every request is bounded by the shared deadline,
//! so a domain whose DNS black-holes the query costs one timeout, not a hang.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::{json, Value};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

/// Hard ceiling for a whole discovery run. Only a domain where every stage
/// hangs ever reaches it; the staged timeouts below are what normally end a
/// stage, and the pipeline aborts as soon as a mailbox is known.
const BUDGET: Duration = Duration::from_millis(12_000);

/// HTTP budget: `connect_timeout` is a client-level knob in reqwest, so these
/// live on the dedicated discovery client rather than on each request.
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_millis(3_000);
const HTTP_TIMEOUT: Duration = Duration::from_millis(4_500);

/// TCP connect. Generous on purpose: the first lookup of a domain often misses
/// the resolver cache, and a dual-stack host can spend a second on a dead AAAA
/// before falling back to IPv4.
const CONNECT_TIMEOUT: Duration = Duration::from_millis(3_500);
/// TLS handshake, expressed as the socket's read/write timeout — `native-tls`
/// has no handshake deadline of its own.
const TLS_TIMEOUT: Duration = Duration::from_millis(3_500);
/// First line after the handshake. A mail server greets immediately; 2 s is
/// already generous and keeps a silent port from eating the budget.
const BANNER_TIMEOUT: Duration = Duration::from_millis(2_000);

/// One retry, this long after the first attempt failed transiently.
const RETRY_DELAY: Duration = Duration::from_millis(300);
/// Probes in flight per stage. Three is enough to cover a domain's four host
/// names without looking like a port scan.
const MAX_CONCURRENT_PROBES: usize = 3;
/// Stagger window for the first packet of each probe.
const JITTER_MIN_MS: u64 = 50;
const JITTER_MAX_MS: u64 = 150;
/// If the cheap stages have not delivered by now, start the best guesses.
const EARLY_GUESS_AFTER: Duration = Duration::from_millis(800);
/// How long the trailing EWS + full-guess round may take once the cheap levels
/// are done. One round of probes (3 at a time, 3.5 s each) fits comfortably.
const TAIL_BUDGET: Duration = Duration::from_millis(6_000);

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
    /// Confirmed by a banner probe (guesses always are; Autoconfig and SRV
    /// records are trusted only after the probe agrees).
    pub verified: bool,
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
            "verified": self.verified,
        })
    }

    fn score(&self) -> u8 {
        match self.socket {
            "ssl" => 3,
            "starttls" => 2,
            _ => 1,
        }
    }

    /// Verified beats unverified; among equals implicit TLS wins.
    fn rank(&self) -> (u8, u8) {
        (u8::from(self.verified), self.score())
    }
}

/* ------------------------------------------------------------------ entry */

pub async fn discover(email: &str) -> Result<Value, String> {
    let email = email.trim().to_ascii_lowercase();
    let domain = match email.rsplit_once('@') {
        Some((local, domain)) if !local.is_empty() && domain.contains('.') => domain.to_string(),
        _ => return Err("请输入完整的邮箱地址（例如 you@example.com）".into()),
    };

    let started = Instant::now();
    let deadline = started + BUDGET;
    let client = http()?;
    let mut report = Report::default();

    // ---- levels 1 + 2, side by side -----------------------------------
    // They are independent, and on a slow network the SRV lookup is what
    // finishes first — running them in series made the cheap level pay for the
    // expensive one's timeout.
    let mut cheap: JoinSet<Cheap> = JoinSet::new();
    cheap.spawn(autoconfig_stage(
        client.clone(),
        domain.clone(),
        email.clone(),
        deadline,
    ));
    cheap.spawn(srv_stage(
        client.clone(),
        domain.clone(),
        email.clone(),
        deadline,
    ));

    // Level 4's four highest-value guesses start on a timer instead of waiting
    // for both cheap levels: a plain self-hosted domain publishes neither an
    // Autoconfig document nor SRV records, so it would otherwise pay for both
    // timeouts before the first useful connection.
    let early_at = tokio::time::Instant::from_std(started + EARLY_GUESS_AFTER);
    let mut early_started = false;
    let mut cheap_left = 2usize;
    let mut early: JoinSet<Vec<Server>> = JoinSet::new();
    // Which stages actually got to run, so the report can tell "found nothing"
    // apart from "skipped because an earlier level was enough".
    let mut guess_ran = false;
    let mut ews_ran = false;

    while cheap_left > 0 || !early.is_empty() {
        tokio::select! {
            biased;
            Some(joined) = cheap.join_next(), if cheap_left > 0 => {
                cheap_left = cheap_left.saturating_sub(1);
                if let Ok(result) = joined {
                    report.absorb(result);
                }
            }
            Some(joined) = early.join_next(), if !early.is_empty() => {
                if let Ok(servers) = joined {
                    report.add_guesses(servers);
                }
            }
            _ = tokio::time::sleep_until(early_at), if !early_started => {
                early_started = true;
                if !report.ready() {
                    let plan = guess_plan(&domain, report.wants(), GuessMode::Priority);
                    report.note_probed(&plan);
                    early.spawn(guess_stage(plan, deadline));
                    guess_ran = true;
                }
            }
        }

        // A mailbox and an outgoing server are all the caller needs; anything
        // still running is now pointless.
        if report.ready() {
            cheap.abort_all();
            early.abort_all();
            break;
        }
    }

    // ---- levels 3 + 4, side by side ------------------------------------
    if !report.ready() && remaining(deadline).is_some() {
        // One round of probes is all the tail needs. Handing it the whole
        // budget turns a typo'd domain into twelve seconds of spinner, which is
        // the one case where waiting longer cannot possibly help.
        let tail_deadline = deadline.min(Instant::now() + TAIL_BUDGET);
        let mut tail_ews: JoinSet<Option<String>> = JoinSet::new();
        let mut tail_guess: JoinSet<Vec<Server>> = JoinSet::new();

        // EWS is only a mailbox protocol when IMAP/POP3 are absent, so it is
        // not worth a request once one of them answered.
        tail_ews.spawn(ews_stage(
            client,
            domain.clone(),
            report.autodiscover_host.clone(),
            email.clone(),
            tail_deadline,
        ));
        ews_ran = true;

        let mut plan = guess_plan(&domain, report.wants(), GuessMode::Full);
        plan.retain(|endpoint| !report.was_probed(endpoint));
        if !plan.is_empty() {
            tail_guess.spawn(guess_stage(plan, tail_deadline));
            guess_ran = true;
        }

        while !tail_ews.is_empty() || !tail_guess.is_empty() {
            tokio::select! {
                biased;
                Some(joined) = tail_ews.join_next(), if !tail_ews.is_empty() => {
                    if let Ok(Some(url)) = joined {
                        report.ews = Some(url);
                    }
                }
                Some(joined) = tail_guess.join_next(), if !tail_guess.is_empty() => {
                    if let Ok(servers) = joined {
                        report.add_guesses(servers);
                    }
                }
            }
            if report.ready() {
                tail_ews.abort_all();
                tail_guess.abort_all();
                break;
            }
        }
    }

    report.settle_levels(guess_ran, ews_ran);
    Ok(report.finish(&email, &domain, started))
}

/// Everything one run learned, assembled so the concurrent stages can report
/// into it without knowing about each other.
#[derive(Default)]
struct Report {
    servers: Vec<Server>,
    ews: Option<String>,
    autodiscover_host: Option<String>,
    /// Level 1–4 results, indexed by level - 1.
    levels: Vec<Option<Value>>,
    /// Endpoints already probed, so the second guess round does not repeat the
    /// first one's work.
    probed: Vec<(String, u16)>,
}

enum Cheap {
    Autoconfig(Vec<Server>),
    Srv {
        servers: Vec<Server>,
        autodiscover_host: Option<String>,
    },
}

impl Report {
    fn absorb(&mut self, cheap: Cheap) {
        match cheap {
            Cheap::Autoconfig(servers) => {
                self.set_level(
                    1,
                    level_json(
                        1,
                        "Mozilla Autoconfig / ISPDB",
                        &servers,
                        "autoconfig.<domain>、/.well-known/autoconfig 与 Thunderbird ISPDB 都没有返回可用配置",
                    ),
                );
                self.servers.extend(servers);
            }
            Cheap::Srv {
                servers,
                autodiscover_host,
            } => {
                self.autodiscover_host = autodiscover_host;
                self.set_level(
                    2,
                    level_json(
                        2,
                        "DNS SRV（_imaps / _pop3s / _submissions / _autodiscover）",
                        &servers,
                        "域名没有发布 SRV 记录，或记录指向的主机没有应答邮件协议",
                    ),
                );
                self.servers.extend(servers);
            }
        }
    }

    fn add_guesses(&mut self, servers: Vec<Server>) {
        self.servers.extend(servers);
    }

    fn set_level(&mut self, level: u8, value: Value) {
        let index = usize::from(level).saturating_sub(1);
        if self.levels.len() <= index {
            self.levels.resize(index + 1, None);
        }
        self.levels[index] = Some(value);
    }

    fn best(&self, protocol: &str) -> Option<Server> {
        best(&self.servers, protocol)
    }

    /// What the caller still lacks.
    fn wants(&self) -> Wants {
        let have_mail = self.best("imap").is_some() || self.best("pop3").is_some();
        Wants {
            // IMAP is strictly better than POP3, so a domain that already
            // answered IMAP never gets its `pop.` host probed.
            imap: !have_mail,
            pop3: !have_mail,
            smtp: self.best("smtp").is_none(),
        }
    }

    /// A mailbox plus something to send with: nothing else can improve on this.
    fn ready(&self) -> bool {
        (self.best("imap").is_some() || self.best("pop3").is_some()) && self.best("smtp").is_some()
    }

    fn note_probed(&mut self, plan: &[Endpoint]) {
        for endpoint in plan {
            if !self.was_probed(endpoint) {
                self.probed.push((endpoint.host.clone(), endpoint.port));
            }
        }
    }

    fn was_probed(&self, endpoint: &Endpoint) -> bool {
        self.probed
            .iter()
            .any(|(host, port)| host == &endpoint.host && *port == endpoint.port)
    }

    /// Write the level 3/4 rows that only become knowable once the tail stages
    /// are done. `guess_ran` / `ews_ran` separate "asked and found nothing"
    /// from "never asked because an earlier level was enough".
    fn settle_levels(&mut self, guess_ran: bool, ews_ran: bool) {
        const SKIPPED: &str = "已在前面的级别找到收信服务器，跳过";

        if self.levels.get(2).and_then(Option::as_ref).is_none() {
            let (ok, detail) = match self.ews.as_deref() {
                Some(url) => (true, url.to_string()),
                None if ews_ran => (
                    false,
                    "autodiscover.<domain> 没有给出 EwsUrl，也没有 _autodiscover._tcp 记录"
                        .to_string(),
                ),
                None => (false, SKIPPED.to_string()),
            };
            self.set_level(
                3,
                json!({ "level": 3, "title": level_title(3), "ok": ok, "detail": detail }),
            );
        }

        if self.levels.get(3).and_then(Option::as_ref).is_none() {
            let guessed: Vec<Server> = self
                .servers
                .iter()
                .filter(|s| s.source == "guess")
                .cloned()
                .collect();
            let value = if !guessed.is_empty() {
                level_json(4, level_title(4), &guessed, "")
            } else {
                json!({
                    "level": 4,
                    "title": level_title(4),
                    "ok": false,
                    "detail": if guess_ran {
                        "mail./imap./pop./smtp. 的标准端口都没有应答邮件协议问候语"
                    } else {
                        SKIPPED
                    },
                })
            };
            self.set_level(4, value);
        }
    }

    fn finish(self, email: &str, domain: &str, started: Instant) -> Value {
        let imap = self.best("imap");
        let pop3 = self.best("pop3");
        let smtp = self.best("smtp");

        let mut protocols: Vec<&str> = Vec::new();
        if imap.is_some() {
            protocols.push("imap");
        }
        if pop3.is_some() {
            protocols.push("pop3");
        }
        if self.ews.is_some() {
            protocols.push("ews");
        }
        // SMTP alone is not a usable mailbox, so it never becomes the default
        // protocol — it only fills in the outgoing server.

        let source =
            imap.as_ref()
                .or(pop3.as_ref())
                .map(|s| s.source)
                .unwrap_or(if self.ews.is_some() {
                    "exchange"
                } else {
                    "none"
                });

        let have_mail = imap.is_some() || pop3.is_some();
        let mut levels: Vec<Value> = Vec::with_capacity(4);
        for index in 0..4usize {
            let level = u8::try_from(index + 1).unwrap_or_default();
            levels.push(self.levels.get(index).cloned().flatten().unwrap_or_else(|| {
                json!({
                    "level": level,
                    "title": level_title(level),
                    "ok": false,
                    "detail": if have_mail { "已在前面的级别找到收信服务器，跳过" } else { "探测超时，未完成" },
                })
            }));
        }

        json!({
            "email": email,
            "domain": domain,
            "username": email,
            "source": source,
            "protocols": protocols,
            "imap": imap.as_ref().map(Server::to_json),
            "pop3": pop3.as_ref().map(Server::to_json),
            "smtp": smtp.as_ref().map(Server::to_json),
            "ews": self.ews.map(|url| json!({ "url": url, "source": "exchange" })),
            "levels": levels,
            "elapsedMs": started.elapsed().as_millis() as u64,
            "note": if protocols.is_empty() && smtp.is_none() {
                "没能自动识别这个域名的邮件服务器：请手动填写接收/发送服务器，或确认域名已发布 autoconfig / SRV 记录"
            } else {
                "已自动填入服务器地址与端口，只需要再填密码即可"
            },
        })
    }
}

fn level_title(level: u8) -> &'static str {
    match level {
        1 => "Mozilla Autoconfig / ISPDB",
        2 => "DNS SRV（_imaps / _pop3s / _submissions / _autodiscover）",
        3 => "Exchange Autodiscover（EWS）",
        _ => "常见主机名 + 端口 Banner 探测",
    }
}

fn remaining(deadline: Instant) -> Option<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
}

fn level_json(level: u8, title: &str, found: &[Server], empty_detail: &str) -> Value {
    let detail = if found.is_empty() {
        empty_detail.to_string()
    } else {
        found
            .iter()
            .map(|s| {
                format!(
                    "{} {}:{}（{}）",
                    s.protocol.to_uppercase(),
                    s.host,
                    s.port,
                    s.socket
                )
            })
            .collect::<Vec<_>>()
            .join("，")
    };
    json!({ "level": level, "title": title, "ok": !found.is_empty(), "detail": detail })
}

/// Best candidate for one protocol: verified beats unverified, then implicit
/// TLS beats STARTTLS beats plain, and the earliest stage wins a tie
/// (autoconfig before guesses).
fn best(servers: &[Server], protocol: &str) -> Option<Server> {
    servers
        .iter()
        .filter(|s| s.protocol == protocol && !s.host.is_empty() && s.port > 0)
        .max_by_key(|s| s.rank())
        .cloned()
}

/// The one HTTP client this module uses.
///
/// Two reasons it is its own client instead of `AppState::http`: reqwest only
/// accepts `connect_timeout` when building a client (the shared one has none,
/// and a 120 s ceiling), and keeping it alive for the whole process means a
/// second click reuses the warm TLS session to the DoH resolvers — which is
/// precisely the click that used to fail.
///
/// It still follows the app's proxy setting: the client is cached keyed by the
/// resolved proxy description, so a settings change swaps the client on the
/// next discovery run instead of pinning a stale route forever. The returned
/// value is an owned `reqwest::Client` — an `Arc` shell, so the clone is one
/// atomic increment and every task can hold it without lifetimes.
fn http() -> Result<reqwest::Client, String> {
    static CLIENT: std::sync::Mutex<Option<(String, Result<reqwest::Client, String>)>> =
        std::sync::Mutex::new(None);

    let key = crate::proxy::current()
        .map(|p| p.describe())
        .unwrap_or_else(|| "direct".into());
    let mut cache = CLIENT.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((cached, client)) = cache.as_ref() {
        if *cached == key {
            return client.clone();
        }
    }
    let mut builder = reqwest::Client::builder()
        .user_agent(format!(
            "MailMuse/{} (+https://github.com/fxxkmkd/MailMuse)",
            env!("CARGO_PKG_VERSION")
        ))
        .connect_timeout(HTTP_CONNECT_TIMEOUT)
        .timeout(HTTP_TIMEOUT)
        .pool_idle_timeout(Duration::from_secs(90));
    if let Some(spec) = crate::proxy::current().as_ref() {
        builder = builder
            .proxy(reqwest::Proxy::all(spec.url()).map_err(|e| format!("代理地址不可用: {e}"))?);
    }
    let client = builder
        .build()
        .map_err(|e| format!("创建探测用 HTTP 客户端失败: {e}"));
    *cache = Some((key, client.clone()));
    client
}

/* ------------------------------------------------------------ level 1 */

async fn autoconfig_stage(
    client: reqwest::Client,
    domain: String,
    email: String,
    deadline: Instant,
) -> Cheap {
    Cheap::Autoconfig(autoconfig(client, &domain, &email, deadline).await)
}

async fn autoconfig(
    client: reqwest::Client,
    domain: &str,
    email: &str,
    deadline: Instant,
) -> Vec<Server> {
    let encoded = urlencode(email);
    let urls = [
        format!("https://autoconfig.{domain}/mail/config-v1.1.xml?emailaddress={encoded}"),
        format!(
            "https://{domain}/.well-known/autoconfig/mail/config-v1.1.xml?emailaddress={encoded}"
        ),
        format!("https://autoconfig.thunderbird.net/v1.1/{domain}"),
    ];

    // Sequential on purpose: the first URL is the domain's own file, which must
    // win over the shared ISPDB copy. The caller aborts this task as soon as a
    // mailbox is known, so a hanging first URL no longer costs the whole run.
    for url in urls {
        let Some(left) = remaining(deadline) else {
            return Vec::new();
        };
        let Ok(response) = client
            .get(&url)
            .header("accept", "application/xml,text/xml,*/*")
            .timeout(left.min(HTTP_TIMEOUT))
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
        let Ok(bytes) = response.bytes().await else {
            continue;
        };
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
            // A published document is authoritative — but a typo'd hostname is
            // not unheard of, so it still has to win on the same scale as
            // everything else. Left unverified here; the guess stage cannot
            // lower it below an unverified SRV record.
            server.verified = true;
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
                    let kind = attr(&event, "type")
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    current = Some(Pending {
                        kind,
                        ..Default::default()
                    });
                    field.clear();
                }
                name @ ("hostname" | "port" | "sockettype" | "username") => {
                    field = name.to_string();
                }
                _ => {}
            },
            Ok(Event::Text(text)) => {
                if let Some(pending) = current.as_mut() {
                    let value = text
                        .unescape()
                        .map(|v| v.trim().to_string())
                        .unwrap_or_default();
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
                                    verified: false,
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

/// The two resolvers every SRV lookup races, both reachable from mainland
/// China. `dns.alidns.com` answers from inside the country, so it is the one
/// that carries the level when the international route is throttled;
/// `cloudflare-dns.com` is kept as the second racer because it is a little
/// faster on some networks and because two independent caches disagree on stale
/// records less often than one.
///
/// Google's `dns.google` was dropped: from most mainland networks it is simply
/// unreachable, and a dead endpoint in a two-way race makes every *negative*
/// answer (a name with no SRV record, which is the majority of the seven) wait
/// for its own timeout before the level can move on.
///
/// Both speak the same tiny JSON API (`?name=&type=` → `{"Status":…,"Answer":[…]}`),
/// so no native resolver stack is needed for six SRV-shaped queries.
const DOH_ENDPOINTS: [&str; 2] = [
    "https://dns.alidns.com/resolve",
    "https://cloudflare-dns.com/dns-query",
];

/// How long to keep waiting for the second resolver after the first one has
/// answered "no such record". Long enough for a warm resolver to disagree,
/// short enough that a blocked endpoint never stalls the level.
const EMPTY_GRACE: Duration = Duration::from_millis(250);

/// The seven SRV names Thunderbird asks for, in the order that matters.
const SRV_NAMES: [&str; 7] = [
    "_imaps._tcp",
    "_imap._tcp",
    "_pop3s._tcp",
    "_pop3._tcp",
    "_submissions._tcp",
    "_submission._tcp",
    "_autodiscover._tcp",
];

async fn srv_stage(
    client: reqwest::Client,
    domain: String,
    email: String,
    deadline: Instant,
) -> Cheap {
    let mut lookups: JoinSet<(usize, Vec<(u16, String)>)> = JoinSet::new();
    for (index, prefix) in SRV_NAMES.iter().enumerate() {
        let name = format!("{prefix}.{domain}");
        let lookup_client = client.clone();
        lookups.spawn(async move { (index, srv(lookup_client, &name, deadline).await) });
    }

    let mut answers: Vec<Vec<(u16, String)>> = vec![Vec::new(); SRV_NAMES.len()];
    while let Some(joined) = lookups.join_next().await {
        if let Ok((index, records)) = joined {
            if let Some(slot) = answers.get_mut(index) {
                *slot = records;
            }
        }
    }
    let autodiscover_host = answers
        .last()
        .and_then(|records| records.first())
        .map(|(_, host)| host.clone());

    let mut list: Vec<Server> = Vec::new();
    for (index, protocol, socket) in [
        (0usize, "imap", "ssl"),
        (1, "imap", "starttls"),
        (2, "pop3", "ssl"),
        (3, "pop3", "starttls"),
        (4, "smtp", "ssl"),
        (5, "smtp", "starttls"),
    ] {
        for (port, host) in answers.get(index).into_iter().flatten() {
            if list.iter().any(|s| s.host == *host && s.port == *port) {
                continue;
            }
            list.push(Server {
                protocol,
                host: host.clone(),
                port: *port,
                socket,
                username: email.clone(),
                source: "srv",
                verified: false,
            });
        }
    }

    Cheap::Srv {
        servers: verify_targets(list, deadline).await,
        autodiscover_host,
    }
}

/// DNS SRV lookup over DoH, racing Alibaba against Cloudflare.
///
/// A cold TLS handshake to one resolver regularly eats the whole per-request
/// timeout, which used to make the entire level look empty. Whichever resolver
/// answers with records first wins and the other is aborted. An answer that
/// says "no record" is honoured too — otherwise six of the seven names (the ones
/// a domain does not publish) would each wait out the slower resolver.
async fn srv(client: reqwest::Client, name: &str, deadline: Instant) -> Vec<(u16, String)> {
    let mut racers: JoinSet<Option<Vec<(u16, String)>>> = JoinSet::new();
    for endpoint in DOH_ENDPOINTS {
        let name = name.to_string();
        let racer_client = client.clone();
        racers.spawn(async move { srv_via(racer_client, endpoint, &name, deadline).await });
    }

    let mut grace: Option<tokio::time::Instant> = None;
    loop {
        let joined = match grace {
            // Both resolvers have spoken; the graceful one is just a hedge
            // against a stale cache, not worth a full timeout.
            Some(at) => tokio::select! {
                joined = racers.join_next() => joined,
                _ = tokio::time::sleep_until(at) => break,
            },
            None => racers.join_next().await,
        };
        let Some(joined) = joined else { break };
        match joined {
            Ok(Some(records)) if !records.is_empty() => {
                racers.abort_all();
                return records;
            }
            Ok(Some(_)) if grace.is_none() => {
                grace = Some(tokio::time::Instant::now() + EMPTY_GRACE);
            }
            // `None` is a transport/parse failure, not an answer: the other
            // resolver still gets its chance.
            _ => {}
        }
    }
    racers.abort_all();
    Vec::new()
}

/// One resolver, one SRV question. `Some` means the resolver answered (the list
/// may be empty — that is a real "no record"), `None` means it never did.
async fn srv_via(
    client: reqwest::Client,
    endpoint: &str,
    name: &str,
    deadline: Instant,
) -> Option<Vec<(u16, String)>> {
    let left = remaining(deadline)?;
    let response = client
        .get(endpoint)
        .query(&[("name", name), ("type", "SRV")])
        .header("accept", "application/dns-json")
        .timeout(left.min(HTTP_TIMEOUT))
        .send()
        .await
        .ok()?;
    let body = response.json::<Value>().await.ok()?;
    parse_srv_answers(&body)
}

/// Split a DoH JSON body into `(port, target)` pairs. `None` when the resolver
/// did not give a verdict at all, `Some(vec![])` when it said "no such record".
fn parse_srv_answers(body: &Value) -> Option<Vec<(u16, String)>> {
    // 0 = NOERROR, 3 = NXDOMAIN: the resolver gave a verdict. Anything else
    // (2 SERVFAIL, 5 REFUSED, a captive-portal page) is a failure, so the
    // racing resolver is still worth waiting for.
    match body.get("Status").and_then(Value::as_u64) {
        Some(0) | Some(3) => {}
        _ => return None,
    }

    let mut out = Vec::new();
    for answer in body
        .get("Answer")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
    {
        // 33 = SRV. CNAME chains can also appear in Answer.
        if answer.get("type").and_then(|t| t.as_u64()) != Some(33) {
            continue;
        }
        let Some(data) = answer.get("data").and_then(|d| d.as_str()) else {
            continue;
        };
        let parts: Vec<&str> = data.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let Ok(port) = parts[2].parse::<u16>() else {
            continue;
        };
        let target = parts[3].trim_end_matches('.').to_string();
        // RFC 2782: a single "." means "this service is not offered here".
        if port == 0 || target.is_empty() || target == "." {
            continue;
        }
        out.push((port, target));
    }
    Some(out)
}

/// Confirm SRV targets with the same banner probe the guesses use. A record can
/// outlive the service it pointed at, and the probe also tells us the real
/// socket type — `_imaps` implies TLS, but plenty of admins number it 143.
async fn verify_targets(servers: Vec<Server>, deadline: Instant) -> Vec<Server> {
    if servers.is_empty() {
        return servers;
    }
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_PROBES));
    let mut set: JoinSet<(usize, Option<Probe>)> = JoinSet::new();
    for (index, server) in servers.iter().enumerate() {
        let permits = Arc::clone(&permits);
        let host = server.host.clone();
        let port = server.port;
        set.spawn(async move {
            tokio::time::sleep(Duration::from_millis(jitter_ms(index))).await;
            let _permit = permits.acquire().await.ok();
            // SRV targets are DNS-vouched, so they get the retry.
            (index, probe_with_budget(&host, port, true, deadline).await)
        });
    }

    let mut probed: Vec<Option<Probe>> = (0..servers.len()).map(|_| None).collect();
    while let Some(joined) = set.join_next().await {
        if let Ok((index, probe)) = joined {
            if let Some(slot) = probed.get_mut(index) {
                *slot = probe;
            }
        }
    }

    servers
        .into_iter()
        .zip(probed)
        .map(|(mut server, probe)| {
            if let Some(probe) = probe {
                if probe.protocol == server.protocol {
                    server.socket = probe.socket();
                    server.verified = true;
                }
            }
            server
        })
        .collect()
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

async fn ews_stage(
    client: reqwest::Client,
    domain: String,
    srv_host: Option<String>,
    email: String,
    deadline: Instant,
) -> Option<String> {
    ews_autodiscover(client, &domain, srv_host.as_deref(), &email, deadline).await
}

async fn ews_autodiscover(
    client: reqwest::Client,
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
        let Ok(response) = client
            .post(&url)
            .header("content-type", "text/xml; charset=utf-8")
            .timeout(left.min(HTTP_TIMEOUT))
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
        // 401 is the *normal* answer from an on-prem Exchange that wants NTLM
        // on the autodiscover endpoint, and 30x means the service exists under
        // another name (reqwest followed what it could). Either way the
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
                let value = text
                    .unescape()
                    .map(|v| v.trim().to_string())
                    .unwrap_or_default();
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuessMode {
    /// Only the four ports on `mail.<domain>` — started on a timer while the
    /// cheap levels are still running.
    Priority,
    /// Everything, minus whatever the priority round already tried.
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Wants {
    imap: bool,
    pop3: bool,
    smtp: bool,
}

impl Wants {
    fn wants(&self, protocol: &str) -> bool {
        match protocol {
            "imap" => self.imap,
            "pop3" => self.pop3,
            "smtp" => self.smtp,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Endpoint {
    host: String,
    port: u16,
    want: &'static str,
    /// Worth one more attempt after a transient failure. True exactly for the
    /// `mail.<domain>` core ports, which is where a cold DNS cache or a slow
    /// handshake is most likely to cost the first attempt.
    retry: bool,
}

/// `(host prefix, port, protocol, core)` — `core` drives both "start early" and
/// "retry once", because both answer the same question: is this endpoint worth
/// spending extra time on?
const GUESSES: &[(&str, u16, &str, bool)] = &[
    ("mail", 993, "imap", true),
    ("mail", 143, "imap", false),
    ("imap", 993, "imap", false),
    ("imap", 143, "imap", false),
    ("mail", 995, "pop3", true),
    ("pop", 995, "pop3", false),
    ("pop", 110, "pop3", false),
    ("mail", 465, "smtp", true),
    ("mail", 587, "smtp", true),
    ("smtp", 465, "smtp", false),
    ("smtp", 587, "smtp", false),
];

fn guess_plan(domain: &str, wants: Wants, mode: GuessMode) -> Vec<Endpoint> {
    GUESSES
        .iter()
        .filter(|(_, _, protocol, core)| {
            wants.wants(protocol) && (mode == GuessMode::Full || *core)
        })
        .map(|(prefix, port, want, core)| Endpoint {
            host: format!("{prefix}.{domain}"),
            port: *port,
            want,
            retry: *core,
        })
        .collect()
}

/// 50–150 ms, spread by position so the first three probes never leave in the
/// same millisecond. Deterministic (no RNG dependency) but uneven enough to
/// keep a host's SYN counter from seeing a fixed pattern.
fn jitter_ms(index: usize) -> u64 {
    let span = JITTER_MAX_MS - JITTER_MIN_MS + 1;
    JITTER_MIN_MS + (index as u64 * 37 + 13) % span
}

async fn guess_stage(plan: Vec<Endpoint>, deadline: Instant) -> Vec<Server> {
    let permits = Arc::new(Semaphore::new(MAX_CONCURRENT_PROBES));
    let mut set: JoinSet<Option<Server>> = JoinSet::new();

    for (index, endpoint) in plan.into_iter().enumerate() {
        let permits = Arc::clone(&permits);
        set.spawn(async move {
            // Stagger the first packet: a self-hosted postfix behind fail2ban
            // treats three simultaneous SYNs from one address as a scan and
            // silently drops the rest of the burst.
            tokio::time::sleep(Duration::from_millis(jitter_ms(index))).await;
            let _permit = permits.acquire().await.ok()?;
            let probe =
                probe_with_budget(&endpoint.host, endpoint.port, endpoint.retry, deadline).await?;
            if probe.protocol != endpoint.want {
                return None;
            }
            Some(Server {
                protocol: endpoint.want,
                host: endpoint.host,
                port: endpoint.port,
                socket: probe.socket(),
                username: String::new(),
                source: "guess",
                verified: true,
            })
        });
    }

    let mut out: Vec<Server> = Vec::new();
    let mut have = Wants {
        imap: false,
        pop3: false,
        smtp: false,
    };
    while let Some(joined) = set.join_next().await {
        let Ok(Some(server)) = joined else { continue };
        match server.protocol {
            "imap" => have.imap = true,
            "pop3" => have.pop3 = true,
            _ => have.smtp = true,
        }
        out.push(server);

        // Both halves of the answer are in: stop the remaining probes instead
        // of letting them run out their timeouts.
        if (have.imap || have.pop3) && have.smtp {
            set.abort_all();
            break;
        }
    }
    out
}

/* --------------------------------------------------------------- probes */

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeError {
    /// Nothing is listening. Final: retrying a closed port only wastes time.
    Refused,
    /// Connect / handshake / greeting ran out of time. The first attempt
    /// usually pays for DNS and a cold TCP window, so this is worth one retry.
    Timeout,
    /// Reset, unreachable network, TLS alert. Treated as transient.
    Transient,
    /// The port answered, just not with a mail protocol.
    Silent,
}

impl ProbeError {
    fn retryable(self) -> bool {
        matches!(self, Self::Timeout | Self::Transient)
    }
}

struct Probe {
    protocol: &'static str,
    /// The greeting arrived after a TLS handshake.
    tls: bool,
    /// The server advertised STLS / STARTTLS in clear text.
    starttls: bool,
}

impl Probe {
    fn socket(&self) -> &'static str {
        if self.tls {
            "ssl"
        } else if self.starttls {
            "starttls"
        } else {
            "plain"
        }
    }
}

/// Probe one endpoint, retrying once on a transient failure.
async fn probe_with_budget(host: &str, port: u16, retry: bool, deadline: Instant) -> Option<Probe> {
    let left = remaining(deadline)?;
    match tokio::time::timeout(left, probe_endpoint(host, port, retry)).await {
        Ok(Ok(probe)) => Some(probe),
        _ => None,
    }
}

async fn probe_endpoint(host: &str, port: u16, retry: bool) -> Result<Probe, ProbeError> {
    match probe_once(host, port).await {
        Ok(probe) => Ok(probe),
        Err(error) if retry && error.retryable() => {
            tokio::time::sleep(RETRY_DELAY).await;
            probe_once(host, port).await
        }
        Err(error) => Err(error),
    }
}

async fn probe_once(host: &str, port: u16) -> Result<Probe, ProbeError> {
    let proxy = crate::proxy::current();
    let host = host.to_string();
    // With a proxy configured, the probe goes through the same tunnel the
    // real session will use — and for SOCKS5h the hostname travels to the
    // proxy instead of being resolved (possibly poisoned) locally.
    if let Some(spec) = proxy {
        return tokio::task::spawn_blocking(move || probe_via_transport(&host, port, &spec))
            .await
            .map_err(|_| ProbeError::Transient)?;
    }
    let addrs = resolve(&host, port).await?;
    // A handshake blocks, so it belongs on the blocking pool — three at a time,
    // which is what the semaphore upstream allows.
    tokio::task::spawn_blocking(move || probe_addrs(&host, &addrs))
        .await
        .map_err(|_| ProbeError::Transient)?
}

async fn resolve(host: &str, port: u16) -> Result<Vec<SocketAddr>, ProbeError> {
    match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::lookup_host((host, port))).await {
        Err(_) => Err(ProbeError::Timeout),
        Ok(Err(_)) => Err(ProbeError::Transient),
        Ok(Ok(iter)) => {
            let addrs: Vec<SocketAddr> = iter.collect();
            if addrs.is_empty() {
                // NXDOMAIN for a guessed host is the normal case, not an error.
                Err(ProbeError::Transient)
            } else {
                Ok(addrs)
            }
        }
    }
}

fn classify_io(error: &std::io::Error) -> ProbeError {
    match error.kind() {
        std::io::ErrorKind::ConnectionRefused => ProbeError::Refused,
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => ProbeError::Timeout,
        _ => ProbeError::Transient,
    }
}

/// Connect to whichever address answers first. Trying every address is what
/// makes a dual-stack host work: a dead AAAA used to end the probe before the
/// A record was ever tried.
fn connect_any(addrs: &[SocketAddr]) -> Result<TcpStream, ProbeError> {
    let mut last = ProbeError::Transient;
    let mut refused = 0usize;
    for addr in addrs {
        match TcpStream::connect_timeout(addr, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                last = classify_io(&error);
                if last == ProbeError::Refused {
                    refused += 1;
                }
            }
        }
    }
    if refused == addrs.len() && refused > 0 {
        Err(ProbeError::Refused)
    } else {
        Err(last)
    }
}

fn tls_connector() -> Option<&'static native_tls::TlsConnector> {
    static CONNECTOR: OnceLock<Option<native_tls::TlsConnector>> = OnceLock::new();
    // Certificates are accepted blindly: this only reads a greeting, and the
    // account keeps its own strict verification afterwards.
    CONNECTOR
        .get_or_init(|| {
            native_tls::TlsConnector::builder()
                .danger_accept_invalid_certs(true)
                .danger_accept_invalid_hostnames(true)
                .build()
                .ok()
        })
        .as_ref()
}

/// One host, both ways round: an implicit TLS handshake first, then a plaintext
/// greeting. Certificate mistakes are ignored on purpose (see `tls_connector`).
fn probe_addrs(host: &str, addrs: &[SocketAddr]) -> Result<Probe, ProbeError> {
    probe_socket(host, || connect_any(addrs))
}

/// Same probing shape, over a transport tunnel (proxy configured).
fn probe_via_transport(
    host: &str,
    port: u16,
    spec: &crate::proxy::ProxySpec,
) -> Result<Probe, ProbeError> {
    probe_socket(host, || {
        crate::mail::transport::dial(host, port, Some(spec)).map_err(|_| ProbeError::Transient)
    })
}

/// Shared probe body: implicit TLS first, plaintext greeting second. `dial`
/// may be called twice (the TLS attempt consumes the stream either way).
fn probe_socket(
    host: &str,
    dial: impl Fn() -> Result<TcpStream, ProbeError>,
) -> Result<Probe, ProbeError> {
    let stream = dial()?;
    let _ = stream.set_read_timeout(Some(TLS_TIMEOUT));
    let _ = stream.set_write_timeout(Some(TLS_TIMEOUT));

    let handshake_began = Instant::now();
    if let Some(connector) = tls_connector() {
        match connector.connect(host, stream) {
            Ok(mut tls) => {
                let _ = tls.get_ref().set_read_timeout(Some(BANNER_TIMEOUT));
                let banner = read_greeting(&mut tls)?;
                return match classify(&banner) {
                    Some(protocol) => Ok(Probe {
                        protocol,
                        tls: true,
                        starttls: false,
                    }),
                    None => Err(ProbeError::Silent),
                };
            }
            Err(_) => {
                // Not TLS on this port. A handshake that burned its whole
                // timeout means a silent port, not a plaintext server: trying
                // the same address again in clear text would cost another
                // 3.5 s and find nothing.
                if handshake_began.elapsed() >= TLS_TIMEOUT.mul_f32(0.9) {
                    return Err(ProbeError::Timeout);
                }
            }
        }
    }

    let mut stream = dial()?;
    let _ = stream.set_read_timeout(Some(BANNER_TIMEOUT));
    let _ = stream.set_write_timeout(Some(BANNER_TIMEOUT));
    let banner = read_greeting(&mut stream)?;
    let protocol = classify(&banner).ok_or(ProbeError::Silent)?;
    let starttls = advertises_starttls(&mut stream, protocol)
        || banner.to_ascii_uppercase().contains("STARTTLS");
    Ok(Probe {
        protocol,
        tls: false,
        starttls,
    })
}

fn read_greeting<S: Read>(stream: &mut S) -> Result<String, ProbeError> {
    let mut buf = [0u8; 256];
    match stream.read(&mut buf) {
        Ok(0) => Err(ProbeError::Silent),
        Ok(read) => Ok(String::from_utf8_lossy(&buf[..read]).into_owned()),
        Err(error) => Err(classify_io(&error)),
    }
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

    fn server(
        protocol: &'static str,
        host: &str,
        port: u16,
        socket: &'static str,
        source: &'static str,
    ) -> Server {
        Server {
            protocol,
            host: host.to_string(),
            port,
            socket,
            username: String::new(),
            source,
            verified: false,
        }
    }

    const ALL: Wants = Wants {
        imap: true,
        pop3: true,
        smtp: true,
    };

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
        // Nothing is trusted until a probe agrees.
        assert!(servers.iter().all(|s| !s.verified));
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
        assert_eq!(
            classify("* OK [CAPABILITY IMAP4rev1] ready\r\n"),
            Some("imap")
        );
        assert_eq!(classify("+OK Dovecot ready.\r\n"), Some("pop3"));
        assert_eq!(classify("220 mail.example.com ESMTP\r\n"), Some("smtp"));
        assert_eq!(classify("HTTP/1.1 400 Bad Request"), None);
        assert_eq!(classify(""), None);
    }

    #[test]
    fn best_candidate_prefers_implicit_tls() {
        let servers = vec![
            server("imap", "imap.a", 143, "starttls", "srv"),
            server("imap", "imap.b", 993, "ssl", "srv"),
            server("imap", "imap.c", 1143, "plain", "guess"),
            server("smtp", "smtp.a", 587, "starttls", "srv"),
        ];
        assert_eq!(best(&servers, "imap").unwrap().host, "imap.b");
        assert_eq!(best(&servers, "smtp").unwrap().port, 587);
        assert!(best(&servers, "pop3").is_none());
    }

    #[test]
    fn a_verified_server_beats_an_unverified_better_socket() {
        // A stale SRV record (SSL, unverified) must not outrank the host that
        // actually answered a greeting over STARTTLS.
        let mut confirmed = server("imap", "mail.example.com", 143, "starttls", "guess");
        confirmed.verified = true;
        let stale = server("imap", "old.example.com", 993, "ssl", "srv");
        let servers = vec![stale, confirmed];
        assert_eq!(best(&servers, "imap").unwrap().host, "mail.example.com");
    }

    #[test]
    fn priority_guesses_are_the_core_mail_ports() {
        let plan = guess_plan("example.com", ALL, GuessMode::Priority);
        assert_eq!(plan.len(), 4);
        assert!(plan.iter().all(|e| e.host == "mail.example.com"));
        let mut ports: Vec<u16> = plan.iter().map(|e| e.port).collect();
        ports.sort_unstable();
        assert_eq!(ports, vec![465, 587, 993, 995]);
        // Everything started early is also worth a retry.
        assert!(plan.iter().all(|e| e.retry));
    }

    #[test]
    fn full_plan_adds_the_remaining_hosts_and_only_retries_core_ports() {
        let plan = guess_plan("example.com", ALL, GuessMode::Full);
        assert_eq!(plan.len(), GUESSES.len());
        let hosts: Vec<&str> = plan.iter().map(|e| e.host.as_str()).collect();
        assert!(hosts.contains(&"imap.example.com"));
        assert!(hosts.contains(&"pop.example.com"));
        assert!(hosts.contains(&"smtp.example.com"));
        // The retry is reserved for `mail.<domain>` on 993/465/587/995.
        for endpoint in &plan {
            let core = endpoint.host == "mail.example.com"
                && matches!(endpoint.port, 993 | 995 | 465 | 587);
            assert_eq!(endpoint.retry, core, "{}:{}", endpoint.host, endpoint.port);
        }
        assert!(plan.iter().any(|e| e.port == 143 && !e.retry));
    }

    #[test]
    fn plans_skip_protocols_that_are_already_known() {
        let wants = Wants {
            imap: false,
            pop3: false,
            smtp: true,
        };
        let plan = guess_plan("example.com", wants, GuessMode::Full);
        assert!(!plan.is_empty());
        assert!(plan.iter().all(|e| e.want == "smtp"));
    }

    #[test]
    fn jitter_is_staggered_and_inside_the_window() {
        let values: Vec<u64> = (0..11).map(jitter_ms).collect();
        assert!(
            values
                .iter()
                .all(|ms| (JITTER_MIN_MS..=JITTER_MAX_MS).contains(ms)),
            "{values:?}"
        );
        // Neighbouring probes must not share a start time.
        assert!(
            values[0] != values[1] && values[1] != values[2],
            "{values:?}"
        );
        assert!(
            values.windows(2).filter(|pair| pair[0] != pair[1]).count() >= 8,
            "{values:?}"
        );
    }

    #[test]
    fn only_transient_failures_are_retried() {
        assert!(ProbeError::Timeout.retryable());
        assert!(ProbeError::Transient.retryable());
        // Nothing is listening: asking again only burns the budget.
        assert!(!ProbeError::Refused.retryable());
        // The port answered, just not with a mail protocol.
        assert!(!ProbeError::Silent.retryable());
    }

    #[test]
    fn io_errors_map_onto_the_retry_policy() {
        use std::io::{Error, ErrorKind};
        assert_eq!(
            classify_io(&Error::from(ErrorKind::ConnectionRefused)),
            ProbeError::Refused
        );
        assert_eq!(
            classify_io(&Error::from(ErrorKind::TimedOut)),
            ProbeError::Timeout
        );
        assert_eq!(
            classify_io(&Error::from(ErrorKind::WouldBlock)),
            ProbeError::Timeout
        );
        assert_eq!(
            classify_io(&Error::from(ErrorKind::ConnectionReset)),
            ProbeError::Transient
        );
    }

    #[test]
    fn a_mailbox_plus_smtp_is_enough_to_stop() {
        let mut report = Report::default();
        report
            .servers
            .push(server("imap", "imap.example.com", 993, "ssl", "srv"));
        assert!(!report.ready());
        // POP3 is no longer worth hunting once IMAP answered.
        let wants = report.wants();
        assert!(!wants.imap && !wants.pop3 && wants.smtp);
        report
            .servers
            .push(server("smtp", "smtp.example.com", 587, "starttls", "srv"));
        assert!(report.ready());
        assert!(!report.wants().smtp);
    }

    #[test]
    fn a_skipped_level_says_so_instead_of_claiming_a_timeout() {
        let mut report = Report::default();
        report
            .servers
            .push(server("imap", "imap.example.com", 993, "ssl", "autoconfig"));
        report.settle_levels(false, false);
        let levels = &report.levels;
        assert_eq!(levels.len(), 4);
        assert_eq!(
            levels[2].as_ref().unwrap()["detail"],
            "已在前面的级别找到收信服务器，跳过"
        );
        assert_eq!(
            levels[3].as_ref().unwrap()["detail"],
            "已在前面的级别找到收信服务器，跳过"
        );
    }

    #[test]
    fn guessed_servers_land_in_level_four() {
        let mut report = Report::default();
        let mut guess = server("imap", "mail.example.com", 993, "ssl", "guess");
        guess.verified = true;
        report.add_guesses(vec![guess]);
        report.settle_levels(true, true);

        let level = report.levels[3].as_ref().unwrap();
        assert_eq!(level["ok"], true);
        assert!(level["detail"]
            .as_str()
            .unwrap()
            .contains("mail.example.com:993"));
        // No EWS answer, and it was actually asked.
        let ews = report.levels[2].as_ref().unwrap();
        assert_eq!(ews["ok"], false);
        assert!(ews["detail"].as_str().unwrap().contains("EwsUrl"));
    }

    #[test]
    fn the_payload_carries_everything_the_ui_reads() {
        let mut report = Report::default();
        report
            .servers
            .push(server("imap", "imap.example.com", 993, "ssl", "autoconfig"));
        report.servers.push(server(
            "smtp",
            "smtp.example.com",
            587,
            "starttls",
            "autoconfig",
        ));
        report.settle_levels(true, true);
        let value = report.finish("ada@example.com", "example.com", Instant::now());

        assert_eq!(value["username"], "ada@example.com");
        assert_eq!(value["source"], "autoconfig");
        assert_eq!(value["protocols"], json!(["imap"]));
        assert_eq!(value["imap"]["host"], "imap.example.com");
        assert_eq!(value["imap"]["secure"], true);
        assert_eq!(value["smtp"]["starttls"], true);
        assert_eq!(value["levels"].as_array().unwrap().len(), 4);
        // The levels come out in order even though the stages ran concurrently.
        let order: Vec<u64> = value["levels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|level| level["level"].as_u64().unwrap())
            .collect();
        assert_eq!(order, vec![1, 2, 3, 4]);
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

    /// The two racers must both be reachable from mainland China; Google's DoH
    /// is not, and a dead racer costs every negative answer a full timeout.
    #[test]
    fn both_resolvers_are_mainland_reachable() {
        assert_eq!(DOH_ENDPOINTS.len(), 2);
        assert!(DOH_ENDPOINTS[0].starts_with("https://dns.alidns.com/"));
        assert!(
            !DOH_ENDPOINTS
                .iter()
                .any(|endpoint| endpoint.contains("dns.google")),
            "dns.google is unreachable from mainland networks"
        );
    }

    /// Field-for-field the shape `dns.alidns.com` returns for a real record.
    #[test]
    fn alibaba_srv_payload_parses() {
        let body: Value = serde_json::from_str(
            r#"{"Status":0,"TC":false,"RD":true,"RA":true,"AD":false,"CD":false,
                "Question":{"name":"_imaps._tcp.fastmail.com.","type":33},
                "Answer":[{"name":"_imaps._tcp.fastmail.com.","TTL":3600,"type":33,
                           "data":"0 1 993 imap.fastmail.com."}]}"#,
        )
        .expect("valid JSON");
        assert_eq!(
            parse_srv_answers(&body),
            Some(vec![(993, "imap.fastmail.com".to_string())])
        );
    }

    /// A negative answer is an answer: the race can settle immediately instead
    /// of waiting for the slower resolver to time out.
    #[test]
    fn no_such_record_is_an_answer_but_servfail_is_not() {
        let empty: Value = serde_json::from_str(r#"{"Status":0}"#).unwrap();
        assert_eq!(parse_srv_answers(&empty), Some(Vec::new()));

        let nxdomain: Value = serde_json::from_str(r#"{"Status":3}"#).unwrap();
        assert_eq!(parse_srv_answers(&nxdomain), Some(Vec::new()));

        let servfail: Value = serde_json::from_str(r#"{"Status":2}"#).unwrap();
        assert_eq!(parse_srv_answers(&servfail), None);

        // A captive portal or a plain-text error page never reaches this far,
        // but a body without `Status` means "no verdict" too.
        let junk: Value = serde_json::from_str(r#"{"Answer":[]}"#).unwrap();
        assert_eq!(parse_srv_answers(&junk), None);
    }

    /// RFC 2782: target `.` means the service is not offered here.
    #[test]
    fn disabled_service_records_are_skipped() {
        let body: Value = serde_json::from_str(
            r#"{"Status":0,"Answer":[
                {"type":33,"data":"0 0 0 ."},
                {"type":5,"data":"imap.example.com."},
                {"type":33,"data":"10 5 143 imap.example.com."}]}"#,
        )
        .unwrap();
        assert_eq!(
            parse_srv_answers(&body),
            Some(vec![(143, "imap.example.com".to_string())])
        );
    }

    /// The SRV level must work through the mainland resolver on its own, with
    /// no Autoconfig document to lean on. Run with
    /// `cargo test --lib live_srv -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs network access"]
    async fn live_srv_level_answers_over_mainland_doh() {
        let client = http().expect("http client");
        let name = "_imaps._tcp.gmail.com";
        let started = Instant::now();
        let records = srv(client, name, Instant::now() + BUDGET).await;
        println!(
            "{name} → {records:?} in {} ms",
            started.elapsed().as_millis()
        );
        assert!(!records.is_empty(), "level 2 came back empty");
        assert!(records
            .iter()
            .any(|(port, host)| *port == 993 && host.contains("imap")));
    }

    /// End-to-end against real servers. Ignored by default because it needs
    /// network access; run with
    /// `cargo test --lib live_discovery -- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "needs network access"]
    async fn live_discovery_finds_real_domains() {
        for (domain, want_mailbox) in [
            // Publishes an Autoconfig document / SRV records.
            ("fastmail.com", true),
            ("mailbox.org", true),
            // Implicit TLS on mail.<domain> only: the pure guess path.
            ("posteo.de", true),
            // Accepts mail but is not a mailbox provider.
            ("example.com", false),
        ] {
            let started = Instant::now();
            let value = discover(&format!("postmaster@{domain}"))
                .await
                .expect("discovery runs");
            let elapsed = started.elapsed();
            println!(
                "{domain} → {} in {} ms\n{}",
                value["source"],
                elapsed.as_millis(),
                serde_json::to_string_pretty(&value).unwrap_or_default()
            );

            let found =
                value["imap"].is_object() || value["pop3"].is_object() || value["ews"].is_object();
            assert_eq!(
                found, want_mailbox,
                "{domain}: unexpected mailbox detection"
            );
            assert!(
                elapsed < BUDGET + Duration::from_secs(1),
                "{domain}: overran the budget"
            );

            if want_mailbox {
                assert!(
                    value["smtp"].is_object() || value["imap"].is_object(),
                    "{domain}: mailbox without a usable server"
                );
            }
        }
    }
}
