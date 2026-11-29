//! Outbound proxy resolution for everything the app connects to.
//!
//! The browser opens the OAuth consent page through the system proxy, but a
//! client built without proxy support connects directly — which is exactly the
//! split that made Google sign-ins fail ("the browser reaches
//! accounts.google.com fine, the token exchange to oauth2.googleapis.com never
//! comes back") while Microsoft, whose endpoints are reachable without a
//! proxy, kept working. Routing the app's own traffic through the same proxy
//! the browser uses closes that gap; Thunderbird behaves the same way.
//!
//! The resolved proxy is a structured [`ProxySpec`], not a URL string, because
//! it has two consumers with different needs:
//!
//! * `state.rs` turns it into a `reqwest::Proxy` URL for every HTTP client;
//! * `mail/transport.rs` hand-walks the HTTP CONNECT / SOCKS5 handshake for
//!   the raw-TCP protocols (IMAP, POP3, SMTP) that no HTTP library touches.
//!
//! Resolution follows the setting's mode: *direct* means never proxy, *custom*
//! uses the fields entered in the settings UI, and *system* (the default)
//! auto-detects the OS-configured proxy first, then the conventional
//! environment variables. The resolved spec is also published into a
//! process-wide slot so the blocking mail transports — which run on
//! `spawn_blocking` threads and never see `AppState` — can read it (same
//! pattern as `auth::apply_settings`).

use crate::settings::NetworkSettings;
use std::sync::RwLock;

/* ------------------------------------------------------------------- shape */

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    /// HTTP CONNECT — the proxy answers plain HTTP on its port and opens a
    /// raw tunnel to `host:port`. Every mainstream local proxy tool (Clash,
    /// v2rayN, Shadowsocks mixed ports) accepts CONNECT.
    Http,
    /// SOCKS5 with **remote DNS** (`socks5h`): the target hostname travels to
    /// the proxy as a string and is resolved there. Resolving locally first
    /// would leak DNS queries and break behind a poisoned resolver.
    Socks5,
}

/// One resolved proxy endpoint, ready to dial through.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxySpec {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    /// Optional Basic credentials for HTTP CONNECT or the SOCKS5
    /// username/password subnegotiation.
    pub auth: Option<(String, String)>,
}

impl ProxySpec {
    /// The URL form `reqwest::Proxy::all` accepts. A proxy is always reached
    /// over plain TCP and asked to CONNECT — the odd `https://` proxy spelling
    /// is folded into `http://` the same way `parse` does.
    pub fn url(&self) -> String {
        let scheme = match self.kind {
            ProxyKind::Http => "http",
            // Always `socks5h` regardless of how the setting was spelled:
            // remote DNS is the behaviour we want everywhere.
            ProxyKind::Socks5 => "socks5h",
        };
        match &self.auth {
            None => format!("{scheme}://{}:{}", self.host, self.port),
            Some((user, pass)) => {
                format!("{scheme}://{}:{}@{}:{}", user, pass, self.host, self.port)
            }
        }
    }

    /// One-line description for logs: never includes the password.
    pub fn describe(&self) -> String {
        let kind = match self.kind {
            ProxyKind::Http => "http-connect",
            ProxyKind::Socks5 => "socks5h",
        };
        let auth = if self.auth.is_some() { " (auth)" } else { "" };
        format!("{kind}://{}:{}{auth}", self.host, self.port)
    }
}

/* ------------------------------------------------------- process-wide slot */

static CURRENT: RwLock<Option<ProxySpec>> = RwLock::new(None);

/// Publish the spec transports should dial through. Called on startup and on
/// every settings save, so a corrected proxy applies to the next connection
/// without a restart.
pub fn publish(spec: Option<ProxySpec>) {
    if let Ok(mut guard) = CURRENT.write() {
        *guard = spec;
    }
}

/// The proxy the raw-TCP transports should use right now.
pub fn current() -> Option<ProxySpec> {
    CURRENT.read().map(|g| g.clone()).unwrap_or_default()
}

/* ---------------------------------------------------------------- resolution */

/// Resolve the proxy from the saved network settings.
///
/// An unparsable *custom* setting resolves to `None` (direct): the user asked
/// for a specific endpoint that does not parse, so guessing another route
/// behind their back would be worse than failing visibly on the next connect.
pub fn resolve(net: &NetworkSettings) -> Option<ProxySpec> {
    match net.mode.as_str() {
        "direct" => None,
        "custom" => custom_spec(net),
        // "system" and anything unknown: auto-detect.
        _ => system_proxy().or_else(env_proxy),
    }
}

/// The proxy built from the settings-UI fields (custom mode).
fn custom_spec(net: &NetworkSettings) -> Option<ProxySpec> {
    let host = net.host.trim();
    if host.is_empty() || net.port == 0 {
        return None;
    }
    let kind = match net.protocol.trim().to_ascii_lowercase().as_str() {
        "socks5" | "socks5h" => ProxyKind::Socks5,
        _ => ProxyKind::Http,
    };
    let auth = if net.username.trim().is_empty() {
        None
    } else {
        Some((net.username.trim().to_string(), net.password.clone()))
    };
    Some(ProxySpec {
        kind,
        host: host.to_string(),
        port: net.port,
        auth,
    })
}

/// Parse one user-supplied proxy spec string.
///
/// Accepted: `host:port` (bare — assumed HTTP CONNECT), `http://…`,
/// `https://…`, `socks5://…`, `socks5h://…`, optional `user:pass@host:port`
/// userinfo. Used for the legacy single-string setting, environment variables
/// and tests. `None` for empty or unknown schemes.
pub fn parse(raw: &str) -> Option<ProxySpec> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let (kind, rest) = match raw.split_once("://") {
        Some((scheme, rest)) => (
            match scheme.to_ascii_lowercase().as_str() {
                "socks5" | "socks5h" => ProxyKind::Socks5,
                "http" | "https" => ProxyKind::Http,
                _ => return None,
            },
            rest,
        ),
        None => (ProxyKind::Http, raw),
    };
    let rest = rest.trim_matches('/');
    if rest.is_empty() {
        return None;
    }
    // The host part after optional userinfo must contain either a port or a
    // dot; `127.0.0.1` and `proxy.lan` both qualify, `http://` alone does not.
    let host_part = rest.rsplit('@').next().unwrap_or(rest);
    if host_part.is_empty() || (!host_part.contains(':') && !host_part.contains('.')) {
        return None;
    }

    // Optional userinfo: everything before the *last* `@` (a password may
    // itself contain an `@`).
    let (auth, host_port) = match rest.rsplit_once('@') {
        Some((userinfo, hp)) => {
            let (user, pass) = userinfo.split_once(':').unwrap_or((userinfo, ""));
            if user.is_empty() {
                (None, hp)
            } else {
                (Some((user.to_string(), pass.to_string())), hp)
            }
        }
        None => (None, rest),
    };

    let (host, port) = host_port.rsplit_once(':')?;
    let host = host.trim_matches(['[', ']']);
    let port: u16 = port.trim().parse().ok()?;
    if host.is_empty() || port == 0 {
        return None;
    }
    Some(ProxySpec {
        kind,
        host: host.to_string(),
        port,
        auth,
    })
}

/// The proxy configured at the OS level, if the user turned it on.
///
/// PAC-only setups return `None` here by design: the OS hands out a script
/// URL, not an endpoint, and fetching + evaluating PAC scripts is out of
/// scope — the manual setting is the answer for those.
fn system_proxy() -> Option<ProxySpec> {
    let proxy = sysproxy::Sysproxy::get_system_proxy().ok()?;
    if !proxy.enable {
        return None;
    }
    let host = proxy.host.trim();
    if host.is_empty() || proxy.port == 0 {
        return None;
    }
    // Local proxy tools (Clash, v2rayN, Shadowsocks…) all answer HTTP CONNECT
    // on the port they publish; a SOCKS-only port can be entered in settings.
    Some(ProxySpec {
        kind: ProxyKind::Http,
        host: host.to_string(),
        port: proxy.port,
        auth: None,
    })
}

/// `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY`, lowercase variants included.
fn env_proxy() -> Option<ProxySpec> {
    for key in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(value) = std::env::var(key) {
            if let Some(spec) = parse(&value) {
                return Some(spec);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(kind: ProxyKind, host: &str, port: u16) -> ProxySpec {
        ProxySpec {
            kind,
            host: host.into(),
            port,
            auth: None,
        }
    }

    #[test]
    fn parse_accepts_the_shapes_users_actually_type() {
        assert_eq!(
            parse("http://127.0.0.1:7890"),
            Some(spec(ProxyKind::Http, "127.0.0.1", 7890))
        );
        // The odd `https://` spelling folds into HTTP CONNECT.
        assert_eq!(
            parse("https://127.0.0.1:7890"),
            Some(spec(ProxyKind::Http, "127.0.0.1", 7890))
        );
        assert_eq!(
            parse("127.0.0.1:7890"),
            Some(spec(ProxyKind::Http, "127.0.0.1", 7890))
        );
        assert_eq!(
            parse("socks5://127.0.0.1:7891"),
            Some(spec(ProxyKind::Socks5, "127.0.0.1", 7891))
        );
        // Whitespace and trailing slashes are cosmetic.
        assert_eq!(
            parse("  http://p.lan:8080/  "),
            Some(spec(ProxyKind::Http, "p.lan", 8080))
        );
    }

    #[test]
    fn parse_carries_userinfo_and_ipv6_hosts() {
        let parsed = parse("socks5h://user:pw@[::1]:7891").expect("parses");
        assert_eq!(parsed.kind, ProxyKind::Socks5);
        assert_eq!(parsed.host, "::1");
        assert_eq!(parsed.port, 7891);
        assert_eq!(
            parsed.auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str())),
            Some(("user", "pw"))
        );
        // A password containing `@` — split at the *last* one.
        let parsed = parse("http://user:p@ss@proxy.lan:3128").expect("parses");
        assert_eq!(
            parsed.auth.as_ref().map(|(u, p)| (u.as_str(), p.as_str())),
            Some(("user", "p@ss"))
        );
    }

    #[test]
    fn parse_rejects_unusable_input_instead_of_guessing() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("   "), None);
        assert_eq!(parse("http://"), None);
        assert_eq!(parse("ftp://host:21"), None);
        // No dot and no port: not a host.
        assert_eq!(parse("http://garbage"), None);
    }

    #[test]
    fn url_round_trips_for_reqwest() {
        assert_eq!(
            spec(ProxyKind::Http, "127.0.0.1", 7890).url(),
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            spec(ProxyKind::Socks5, "127.0.0.1", 7891).url(),
            "socks5h://127.0.0.1:7891",
            "reqwest must always get remote DNS for SOCKS"
        );
        let with_auth = ProxySpec {
            kind: ProxyKind::Http,
            host: "p.lan".into(),
            port: 3128,
            auth: Some(("u".into(), "p".into())),
        };
        assert_eq!(with_auth.url(), "http://u:p@p.lan:3128");
    }

    #[test]
    fn describe_never_leaks_the_password() {
        let s = ProxySpec {
            kind: ProxyKind::Http,
            host: "p.lan".into(),
            port: 3128,
            auth: Some(("u".into(), "topsecret".into())),
        };
        assert!(!s.describe().contains("topsecret"));
        assert!(s.describe().contains("p.lan:3128"));
    }

    #[test]
    fn resolve_honours_the_mode() {
        let mut net = NetworkSettings::default();
        assert_eq!(net.mode, "system");

        net.mode = "direct".into();
        assert_eq!(resolve(&net), None, "direct must never proxy");

        net.mode = "custom".into();
        net.protocol = "socks5h".into();
        net.host = "proxy.lan".into();
        net.port = 1080;
        net.username = "u".into();
        net.password = "p".into();
        let resolved = resolve(&net).expect("custom resolves");
        assert_eq!(resolved.kind, ProxyKind::Socks5);
        assert_eq!(
            resolved
                .auth
                .as_ref()
                .map(|(u, p)| (u.as_str(), p.as_str())),
            Some(("u", "p"))
        );

        // An unparsable custom endpoint resolves to None rather than silently
        // falling back to the system proxy.
        net.host = " ".into();
        assert_eq!(resolve(&net), None);

        // "system" (and unknown modes) auto-detect; in the test environment
        // that may find nothing, which is a valid outcome.
        net.mode = "system".into();
        let _ = resolve(&net);
    }
}
