//! Outbound proxy resolution for every HTTP client the app builds.
//!
//! The browser opens the OAuth consent page through the system proxy, but a
//! reqwest client built without proxy support connects directly — which is
//! exactly the split that made Google sign-ins fail ("the browser reaches
//! accounts.google.com fine, the token exchange to oauth2.googleapis.com
//! never comes back") while Microsoft, whose endpoints are reachable without
//! a proxy, kept working. Routing the app's own traffic through the same
//! proxy the browser uses closes that gap; Thunderbird behaves the same way.
//!
//! Resolution order: the user's explicit setting (it also covers PAC setups,
//! where the OS only publishes a script URL we cannot evaluate), then the
//! OS-configured proxy, then the conventional environment variables.

/// Resolve the proxy the app should dial through, if any.
///
/// The returned string is a URL `reqwest::Proxy::all` accepts: `http://…`
/// (covers both `http://` and the odd `https://` proxy spelling — a proxy is
/// always reached over plain HTTP and asked to CONNECT) or `socks5(h)://…`.
pub fn resolve(explicit: &str) -> Option<String> {
    if let Some(url) = parse(explicit) {
        return Some(url);
    }
    if let Some(sys) = system_proxy() {
        return Some(sys);
    }
    env_proxy()
}

/// Parse one user-supplied proxy spec.
///
/// Accepted: `host:port` (bare — assumed HTTP CONNECT), `http://…`,
/// `https://…`, `socks5://…`, `socks5h://…` (remote DNS, the right default
/// behind a resolver that returns poisoned addresses), optional
/// `user:pass@host:port` userinfo. `None` for empty or unknown schemes — an
/// unparsable setting must fall through to auto-detection, never abort it.
pub fn parse(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let (scheme, rest) = match raw.split_once("://") {
        Some((scheme, rest)) => (scheme, rest),
        None => ("http", raw),
    };
    let rest = rest.trim_matches('/');
    if rest.is_empty() {
        return None;
    }
    // The host part after optional userinfo must contain either a port or a
    // dot; `127.0.0.1` and `proxy.lan` both qualify, `http://` alone does not.
    let host = rest.rsplit('@').next().unwrap_or(rest);
    if host.is_empty() || (!host.contains(':') && !host.contains('.')) {
        return None;
    }
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => Some(format!("http://{rest}")),
        "socks5" => Some(format!("socks5://{rest}")),
        "socks5h" => Some(format!("socks5h://{rest}")),
        _ => None,
    }
}

/// The proxy configured at the OS level, if the user turned it on.
///
/// PAC-only setups return `None` here by design: the OS hands out a script
/// URL, not an endpoint, and fetching + evaluating PAC scripts is out of
/// scope — the manual setting is the answer for those.
fn system_proxy() -> Option<String> {
    let proxy = sysproxy::Sysproxy::get_system_proxy().ok()?;
    if !proxy.enable {
        return None;
    }
    let host = proxy.host.trim();
    if host.is_empty() || proxy.port == 0 {
        return None;
    }
    // Local proxy tools (Clash, v2rayN, Shadowsocks…) all answer HTTP CONNECT
    // on the port they publish; a SOCKS-only port can be entered manually as
    // `socks5://…` in settings.
    Some(format!("http://{host}:{}", proxy.port))
}

/// `HTTPS_PROXY` / `ALL_PROXY`, lowercase variants included.
fn env_proxy() -> Option<String> {
    for key in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(value) = std::env::var(key) {
            if let Some(url) = parse(&value) {
                return Some(url);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_accepts_the_shapes_users_actually_type() {
        assert_eq!(parse("http://127.0.0.1:7890").as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parse("https://127.0.0.1:7890").as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parse("127.0.0.1:7890").as_deref(), Some("http://127.0.0.1:7890"));
        assert_eq!(parse("socks5://127.0.0.1:7891").as_deref(), Some("socks5://127.0.0.1:7891"));
        assert_eq!(
            parse("socks5h://user:pw@[::1]:7891").as_deref(),
            Some("socks5h://user:pw@[::1]:7891")
        );
        // Whitespace and trailing slashes are cosmetic.
        assert_eq!(parse("  http://p.lan:8080/  ").as_deref(), Some("http://p.lan:8080"));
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
    fn resolve_prefers_explicit_then_env() {
        assert_eq!(resolve("127.0.0.1:7890").as_deref(), Some("http://127.0.0.1:7890"));
        // With no explicit setting and no OS proxy in the test environment,
        // whatever env vars the runner has must still parse or be ignored —
        // the function never panics and never returns a malformed URL.
        if let Some(url) = resolve("") {
            assert!(url.starts_with("http://") || url.starts_with("socks5"));
        }
    }
}
