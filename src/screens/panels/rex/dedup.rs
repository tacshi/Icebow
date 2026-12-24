//! Cross-host Rex server deduplication.
//!
//! When multiple paired Icebow computers (for example a local Mac and a paired Windows PC) connect
//! to the same physical Rex server over Tailscale or SSH, each host's `RexListSnapshot` reports
//! that server independently. This module collapses duplicate server entries into a single
//! canonical `(Host, RexServerGroup)` (preferring connected local hosts and direct endpoints) so
//! the sidebar, badge counts, Glance, Command Palette, and Activity show each Rex server once.

use icebow_proto::{RexHostDetail, RexHostState, RexHostStatus, RexListSnapshot};

use super::{
    RexServerGroup, rex_host_presentation, rex_host_presentation_untracked, server_group_from_detail_with,
    sort_server_groups,
};
use crate::{desk::Desk, host::Host};

/// Identity attributes used to determine whether two Rex server entries (potentially reported by
/// different Icebow hosts) refer to the same physical Rex server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::screens) struct RexServerIdentity {
    pub server_host_id: Option<String>,
    pub host: String,
    pub port: u16,
    pub magic_dns_suffix: Option<String>,
    pub session_ids: Vec<String>,
}

impl RexServerIdentity {
    pub(super) fn from_detail(detail: &RexHostDetail, magic_dns_suffix: Option<String>) -> Self {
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

    pub(in crate::screens) fn from_status(status: &RexHostStatus, magic_dns_suffix: Option<String>) -> Self {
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
pub(super) fn is_local_rex_endpoint(raw_host: &str) -> bool {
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

/// Returns true when two Rex server identities refer to the same physical Rex server.
pub(in crate::screens) fn same_rex_server(a: &RexServerIdentity, b: &RexServerIdentity) -> bool {
    if let (Some(id_a), Some(id_b)) = (a.server_host_id.as_deref(), b.server_host_id.as_deref()) {
        return id_a == id_b;
    }
    if !a.session_ids.is_empty()
        && !b.session_ids.is_empty()
        && a.session_ids.iter().any(|sid| b.session_ids.iter().any(|other| other == sid))
    {
        return true;
    }
    if let (Some(ep_a), Some(ep_b)) = (
        canonical_remote_endpoint(&a.host, a.port, a.magic_dns_suffix.as_deref()),
        canonical_remote_endpoint(&b.host, b.port, b.magic_dns_suffix.as_deref()),
    ) {
        return remote_endpoints_match(&ep_a, &ep_b);
    }
    false
}

/// Priority tuple ordering which Icebow host owns a deduplicated Rex server (smaller wins):
/// 1. Connected Icebow host before disconnected/stale host.
/// 2. Local Icebow host (`!elsewhere`) before remote paired computer.
/// 3. Direct local Rex endpoint (`unix://` / loopback) before remote transport.
/// 4. Directly configured Rex server before auto-discovered (`hosts.list`) child.
/// 5. Stable Icebow host order, then Rex detail order.
pub(super) type CandidatePriority = (bool, bool, bool, bool, usize, usize);

pub(super) struct DedupCandidate<T> {
    pub priority: CandidatePriority,
    pub identity: RexServerIdentity,
    pub value: T,
}

pub(super) fn dedup_candidates<T>(mut candidates: Vec<DedupCandidate<T>>) -> (Vec<T>, Vec<RexServerIdentity>) {
    candidates.sort_by_key(|c| c.priority);
    let mut kept = Vec::with_capacity(candidates.len());
    let mut seen: Vec<RexServerIdentity> = Vec::with_capacity(candidates.len());
    for cand in candidates {
        if seen.iter().any(|existing| same_rex_server(existing, &cand.identity)) {
            continue;
        }
        seen.push(cand.identity);
        kept.push(cand.value);
    }
    (kept, seen)
}

pub(super) fn dedup_blocked_fallback(
    already_seen: &[RexServerIdentity],
    mut candidates: Vec<DedupCandidate<usize>>,
) -> usize {
    candidates.sort_by_key(|c| c.priority);
    let mut seen: Vec<RexServerIdentity> = already_seen.to_vec();
    let mut blocked = 0_usize;
    for cand in candidates {
        if seen.iter().any(|existing| same_rex_server(existing, &cand.identity)) {
            continue;
        }
        seen.push(cand.identity);
        blocked += cand.value;
    }
    blocked
}

fn candidate_priority(
    host_connected: bool,
    host_elsewhere: bool,
    raw_endpoint: &str,
    discovered: bool,
    host_idx: usize,
    detail_idx: usize,
) -> CandidatePriority {
    (!host_connected, host_elsewhere, !is_local_rex_endpoint(raw_endpoint), discovered, host_idx, detail_idx)
}

#[allow(clippy::too_many_arguments)]
fn collect_list_candidates(
    host: Host,
    host_idx: usize,
    host_connected: bool,
    suffix: Option<String>,
    list: &RexListSnapshot,
    untracked_read: bool,
    allowed_ids: Option<&[String]>,
    out: &mut Vec<DedupCandidate<(Host, RexServerGroup)>>,
) {
    let host_elsewhere = host.elsewhere();
    for (detail_idx, detail) in list.hosts.iter().enumerate() {
        if detail.state != RexHostState::Connected {
            continue;
        }
        if let Some(allowed) = allowed_ids
            && !allowed.iter().any(|id| id == &detail.id)
        {
            continue;
        }
        let identity = RexServerIdentity::from_detail(detail, suffix.clone());
        let priority = candidate_priority(
            host_connected,
            host_elsewhere,
            &detail.host,
            detail.discovered_from.is_some(),
            host_idx,
            detail_idx,
        );
        let (display_label, effective_icon, is_local) = if untracked_read {
            rex_host_presentation_untracked(
                host,
                &detail.host,
                &detail.label,
                detail.icon.as_deref(),
                detail.discovered_from.as_deref(),
                detail.is_local,
            )
        } else {
            rex_host_presentation(
                host,
                &detail.host,
                &detail.label,
                detail.icon.as_deref(),
                detail.discovered_from.as_deref(),
                detail.is_local,
            )
        };
        let group = server_group_from_detail_with(detail, &display_label, effective_icon, is_local);
        out.push(DedupCandidate { priority, identity, value: (host, group) });
    }
}

/// Collects connected Rex servers across all Icebow hosts, collapsing duplicates that point to the
/// same physical Rex server and preferring the local/connected Icebow host.
pub(in crate::screens) fn collect_rex_servers(desk: Desk) -> Vec<(Host, RexServerGroup)> {
    let mut candidates = Vec::new();
    for (host_idx, host) in desk.hosts().into_iter().enumerate() {
        let host_connected = host.connected();
        let allowed_ids: Option<Vec<String>> =
            (!host_connected).then(|| desk.effective_rex_statuses(host).into_iter().map(|s| s.id).collect());
        let suffix = host.rex_magic_dns_suffix();
        host.rex_list().with(|list| {
            if let Some(l) = list.as_ref() {
                collect_list_candidates(
                    host,
                    host_idx,
                    host_connected,
                    suffix,
                    l,
                    false,
                    allowed_ids.as_deref(),
                    &mut candidates,
                );
            }
        });
    }
    let (mut servers, _) = dedup_candidates(candidates);
    sort_server_groups(&mut servers);
    servers
}

/// Untracked equivalent of [`collect_rex_servers`] for imperative keyboard actions such as
/// stepping to the next/previous Rex session.
pub(in crate::screens) fn collect_rex_servers_untracked(desk: Desk) -> Vec<(Host, RexServerGroup)> {
    let mut candidates = Vec::new();
    for (host_idx, host) in desk.hosts().into_iter().enumerate() {
        let host_connected = host.connected();
        let allowed_ids: Option<Vec<String>> = (!host_connected).then(|| {
            nsh_core::prelude::untracked(|| desk.effective_rex_statuses(host)).into_iter().map(|s| s.id).collect()
        });
        let suffix = host.rex_magic_dns_suffix_untracked();
        host.rex_list().with_untracked(|list| {
            if let Some(l) = list.as_ref() {
                collect_list_candidates(
                    host,
                    host_idx,
                    host_connected,
                    suffix,
                    l,
                    true,
                    allowed_ids.as_deref(),
                    &mut candidates,
                );
            }
        });
    }
    let (mut servers, _) = dedup_candidates(candidates);
    sort_server_groups(&mut servers);
    servers
}

/// Collects deduplicated connected Rex servers together with a deduplicated fallback count of
/// blocked panes from Icebow hosts whose initial `rex_list` snapshot has not arrived yet.
pub(in crate::screens) fn collect_rex_servers_with_fallback(desk: Desk) -> (Vec<(Host, RexServerGroup)>, usize) {
    let mut list_candidates = Vec::new();
    let mut fallback_candidates = Vec::new();
    for (host_idx, host) in desk.hosts().into_iter().enumerate() {
        let host_connected = host.connected();
        let host_elsewhere = host.elsewhere();
        let allowed_ids: Option<Vec<String>> =
            (!host_connected).then(|| desk.effective_rex_statuses(host).into_iter().map(|s| s.id).collect());
        let suffix = host.rex_magic_dns_suffix();
        let mut had_list = false;
        host.rex_list().with(|list| {
            if let Some(l) = list.as_ref() {
                had_list = true;
                collect_list_candidates(
                    host,
                    host_idx,
                    host_connected,
                    suffix.clone(),
                    l,
                    false,
                    allowed_ids.as_deref(),
                    &mut list_candidates,
                );
            }
        });
        if !had_list {
            for (detail_idx, status) in desk.effective_rex_statuses(host).into_iter().enumerate() {
                if !status.enabled || status.blocked_count == 0 {
                    continue;
                }
                let priority = candidate_priority(
                    host_connected,
                    host_elsewhere,
                    &status.host,
                    status.discovered_from.is_some(),
                    host_idx,
                    detail_idx,
                );
                let identity = RexServerIdentity::from_status(&status, suffix.clone());
                fallback_candidates.push(DedupCandidate { priority, identity, value: status.blocked_count });
            }
        }
    }
    let (mut servers, seen) = dedup_candidates(list_candidates);
    sort_server_groups(&mut servers);
    let fallback_blocked = dedup_blocked_fallback(&seen, fallback_candidates);
    (servers, fallback_blocked)
}

/// Deduplicated total count of blocked Rex terminal panes across all Icebow hosts.
pub(in crate::screens) fn collect_rex_blocked_count(desk: Desk) -> usize {
    let mut candidates = Vec::new();
    for (host_idx, host) in desk.hosts().into_iter().enumerate() {
        let host_connected = host.connected();
        let host_elsewhere = host.elsewhere();
        let suffix = host.rex_magic_dns_suffix();
        for (detail_idx, status) in host.rex_statuses().into_iter().enumerate() {
            if !status.enabled || status.blocked_count == 0 {
                continue;
            }
            let priority = candidate_priority(
                host_connected,
                host_elsewhere,
                &status.host,
                status.discovered_from.is_some(),
                host_idx,
                detail_idx,
            );
            let identity = RexServerIdentity::from_status(&status, suffix.clone());
            candidates.push(DedupCandidate { priority, identity, value: status.blocked_count });
        }
    }
    dedup_blocked_fallback(&[], candidates)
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
