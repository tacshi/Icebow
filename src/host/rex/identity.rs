//! Which physical Rex server an entry stands for. Several computers can each report the same one,
//! over Tailscale, SSH or a socket of their own.

use icebow_proto::{RexHostDetail, RexHostStatus};

/// Identity attributes used to determine whether two Rex server entries (potentially reported by
/// different Icebow hosts) refer to the same physical Rex server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RexServerIdentity {
    pub server_host_id: Option<String>,
    pub host: String,
    pub port: u16,
    pub magic_dns_suffix: Option<String>,
    pub session_ids: Vec<String>,
}

impl RexServerIdentity {
    pub(crate) fn from_detail(detail: &RexHostDetail, magic_dns_suffix: Option<String>) -> Self {
        Self {
            server_host_id: detail
                .server_host_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            host: detail.host.clone(),
            port: detail.port,
            magic_dns_suffix,
            session_ids: detail
                .sessions
                .iter()
                .map(|s| s.session_id.trim())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .collect(),
        }
    }

    pub(crate) fn from_status(status: &RexHostStatus, magic_dns_suffix: Option<String>) -> Self {
        Self {
            server_host_id: status
                .server_host_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned),
            host: status.host.clone(),
            port: status.port,
            magic_dns_suffix,
            session_ids: Vec::new(),
        }
    }

    /// Whether both stand for the same physical Rex server.
    pub(crate) fn same_server(&self, other: &Self) -> bool {
        if let (Some(id_a), Some(id_b)) = (self.server_host_id.as_deref(), other.server_host_id.as_deref()) {
            return id_a == id_b;
        }
        if !self.session_ids.is_empty()
            && !other.session_ids.is_empty()
            && self.session_ids.iter().any(|sid| other.session_ids.iter().any(|theirs| theirs == sid))
        {
            return true;
        }
        if let (Some(ep_a), Some(ep_b)) = (
            canonical_remote_endpoint(&self.host, self.port, self.magic_dns_suffix.as_deref()),
            canonical_remote_endpoint(&other.host, other.port, other.magic_dns_suffix.as_deref()),
        ) {
            return remote_endpoints_match(&ep_a, &ep_b);
        }
        false
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RemoteEndpointKey {
    Exact(String),
    HostPort { host: String, port: u16, is_fqdn: bool },
}

fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']').trim_end_matches('.');
    trimmed.eq_ignore_ascii_case("localhost")
        || trimmed == "::1"
        || trimmed == "::"
        || trimmed == "0.0.0.0"
        || trimmed.starts_with("127.")
}

/// True when `raw_host` points to a machine-local transport (`unix://` socket or loopback TCP)
/// whose meaning depends on which Icebow computer is dialing it.
pub(crate) fn is_local_rex_endpoint(raw_host: &str) -> bool {
    let s = raw_host.trim();
    if s.is_empty() {
        return false;
    }
    if s.starts_with('/') || s.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("unix://")) {
        return true;
    }
    if let Some(rest) = strip_scheme(s, "http://").or_else(|| strip_scheme(s, "https://")) {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_part = split_host_port(authority).0;
        return is_loopback_host(host_part);
    }
    if let Some(rest) = strip_scheme(s, "ssh://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        let host_part = split_host_port(host_port).0;
        return is_loopback_host(host_part);
    }
    let authority = s.split(['/', '?', '#']).next().unwrap_or("");
    let host_part = split_host_port(authority).0;
    is_loopback_host(host_part)
}

fn strip_scheme<'a>(s: &'a str, scheme: &str) -> Option<&'a str> {
    s.get(..scheme.len()).filter(|prefix| prefix.eq_ignore_ascii_case(scheme)).map(|_| &s[scheme.len()..])
}

fn split_host_port(authority: &str) -> (&str, Option<u16>) {
    if let Some(rest) = authority.strip_prefix('[')
        && let Some((host, after)) = rest.split_once(']')
    {
        let port = after.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (host, port);
    }
    if let Some((host, port_str)) = authority.rsplit_once(':')
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
    {
        return (host, Some(port));
    }
    (authority, None)
}

fn canonical_remote_endpoint(
    raw_host: &str,
    default_port: u16,
    magic_dns_suffix: Option<&str>,
) -> Option<RemoteEndpointKey> {
    let s = raw_host.trim();
    if s.is_empty() || is_local_rex_endpoint(s) {
        return None;
    }
    if let Some(rest) = strip_scheme(s, "ssh://") {
        let normalized = rest.trim_end_matches('/').to_ascii_lowercase();
        if normalized.is_empty() {
            return None;
        }
        return Some(RemoteEndpointKey::Exact(format!("ssh://{normalized}")));
    }
    if let Some((scheme, rest, scheme_default_port)) = strip_scheme(s, "https://")
        .map(|r| ("https", r, 443_u16))
        .or_else(|| strip_scheme(s, "http://").map(|r| ("http", r, 80_u16)))
    {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let (host_raw, explicit_port) = split_host_port(authority);
        let host = host_raw.trim().trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() || is_loopback_host(&host) {
            return None;
        }
        let port = explicit_port.unwrap_or(scheme_default_port);
        return Some(RemoteEndpointKey::Exact(format!("{scheme}://{host}:{port}")));
    }

    let authority = s.split(['/', '?', '#']).next().unwrap_or("");
    let (host_raw, explicit_port) = split_host_port(authority);
    let host = host_raw.trim().trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() || is_loopback_host(&host) {
        return None;
    }
    let port = explicit_port.unwrap_or(default_port);
    if host.contains('.') {
        Some(RemoteEndpointKey::HostPort { host, port, is_fqdn: true })
    } else if let Some(suffix) =
        magic_dns_suffix.map(|v| v.trim().trim_matches('.').to_ascii_lowercase()).filter(|v| !v.is_empty())
    {
        Some(RemoteEndpointKey::HostPort { host: format!("{host}.{suffix}"), port, is_fqdn: true })
    } else {
        Some(RemoteEndpointKey::HostPort { host, port, is_fqdn: false })
    }
}

fn remote_endpoints_match(a: &RemoteEndpointKey, b: &RemoteEndpointKey) -> bool {
    match (a, b) {
        (RemoteEndpointKey::Exact(x), RemoteEndpointKey::Exact(y)) => x == y,
        (
            RemoteEndpointKey::HostPort { host: ha, port: pa, is_fqdn: fa },
            RemoteEndpointKey::HostPort { host: hb, port: pb, is_fqdn: fb },
        ) => {
            if pa != pb {
                return false;
            }
            if ha == hb {
                return true;
            }
            if !fa && *fb && hb.ends_with(".ts.net") {
                return hb.split('.').next() == Some(ha.as_str());
            }
            if *fa && !fb && ha.ends_with(".ts.net") {
                return ha.split('.').next() == Some(hb.as_str());
            }
            false
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rex_endpoint_helpers_handle_multibyte_utf8_without_panicking() {
        for raw in ["日本語", "🚀", "äöü.example.com", "http://日本語:8080", "ssh://user@äöü.ts.net"] {
            assert!(!is_local_rex_endpoint(raw), "{raw}");
            assert!(canonical_remote_endpoint(raw, 4096, None).is_some(), "{raw}");
        }
        assert!(is_local_rex_endpoint("unix:///tmp/rex.sock"));
        assert!(is_local_rex_endpoint("http://127.0.0.1:4096"));
    }
}
