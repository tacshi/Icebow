//! Cross-host Rex server deduplication.
//!
//! When multiple paired Icebow computers (for example a local Mac and a paired Windows PC) connect
//! to the same physical Rex server over Tailscale or SSH, each host's `RexListSnapshot` reports
//! that server independently. This module collapses duplicate server entries into a single
//! canonical `(Host, RexServerGroup)` (preferring connected local hosts and direct endpoints) so
//! the sidebar, badge counts, Glance, Command Palette, and Activity show each Rex server once.

use icebow_proto::{RexHostState, RexListSnapshot};

use super::{
    RexServerGroup, rex_host_presentation, rex_host_presentation_untracked, server_group_from_detail_with,
    sort_server_groups,
};
use crate::{
    desk::Desk,
    host::{Host, RexServerIdentity, is_local_rex_endpoint},
};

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
        if seen.iter().any(|existing| existing.same_server(&cand.identity)) {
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
        if seen.iter().any(|existing| existing.same_server(&cand.identity)) {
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
    desk: Desk,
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
                desk,
                host,
                &detail.host,
                &detail.label,
                detail.icon.as_deref(),
                detail.discovered_from.as_deref(),
                detail.is_local,
            )
        } else {
            rex_host_presentation(
                desk,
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
                    desk,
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
                    desk,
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
                    desk,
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
