//! Client-side fleet agent routing and provider merging for `No project` sessions.
//!
//! Mirrors `icebowd::agent::catalog::routing` health, quota headroom, and active load tiers so the
//! composer previews and routes new folderless sessions without an extra RPC round-trip.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use icebow_proto::{AGENT_AUTO, AgentOffer, OptionKind, SessionState, SessionSummary};
use nsh_core::prelude::SharedString;

const LOW_QUOTA_PCT: u8 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum HealthTier {
    Healthy,
    LowQuota,
    Unavailable,
}

#[derive(Debug, Clone)]
pub(crate) struct CandidateHost {
    pub(crate) home: PathBuf,
    pub(crate) name: SharedString,
    pub(crate) is_own: bool,
    pub(crate) connected: bool,
    pub(crate) agents: Vec<AgentOffer>,
    pub(crate) sessions: Vec<SessionSummary>,
    pub(crate) failover_order: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct FleetAgent {
    pub(crate) offer: AgentOffer,
    pub(crate) best_home: PathBuf,
    pub(crate) best_name: SharedString,
}

pub(crate) fn active_load(sessions: &[SessionSummary]) -> (usize, HashMap<String, usize>) {
    let mut total = 0usize;
    let mut per_agent = HashMap::new();
    for session in sessions {
        if session.archived || session.settled {
            continue;
        }
        if !matches!(session.state, SessionState::Running | SessionState::Waiting) && !session.retrying() {
            continue;
        }
        total += 1;
        let key = session.agent.trim().to_ascii_lowercase();
        if !key.is_empty() {
            *per_agent.entry(key).or_insert(0) += 1;
        }
    }
    (total, per_agent)
}

fn agent_load(id: &str, name: &str, per_agent: &HashMap<String, usize>) -> usize {
    let name_key = name.trim().to_ascii_lowercase();
    let id_key = id.trim().to_ascii_lowercase();
    let by_name = if name_key.is_empty() { 0 } else { per_agent.get(&name_key).copied().unwrap_or(0) };
    if id_key.is_empty() || id_key == name_key {
        by_name
    } else {
        by_name + per_agent.get(&id_key).copied().unwrap_or(0)
    }
}

fn glance_remaining_pct(offer: &AgentOffer) -> Option<u8> {
    let quota = offer.quota.as_ref()?;
    let model = OptionKind::Model.chosen_name(&offer.options);
    let win = quota.glance_window((!model.is_empty()).then_some(model.as_str())).or_else(|| quota.binding_window())?;
    Some(win.remaining_pct)
}

pub(crate) fn health_tier(offer: &AgentOffer) -> HealthTier {
    let spent =
        offer.quota.as_ref().is_some_and(icebow_proto::AgentQuota::is_spent) || glance_remaining_pct(offer) == Some(0);
    if !offer.found || offer.disabled || offer.signed_in == Some(false) || spent {
        return HealthTier::Unavailable;
    }
    if glance_remaining_pct(offer).is_some_and(|pct| pct <= LOW_QUOTA_PCT) {
        return HealthTier::LowQuota;
    }
    HealthTier::Healthy
}

fn headroom_bucket(remaining_pct: Option<u8>) -> u8 {
    match remaining_pct {
        Some(pct) if pct >= 75 => 0,
        Some(pct) if pct >= 50 => 1,
        None => 1,
        Some(pct) if pct >= 25 => 2,
        Some(_) => 3,
    }
}

fn signed_in_rank(signed_in: Option<bool>) -> u8 {
    match signed_in {
        Some(true) => 0,
        None => 1,
        Some(false) => 2,
    }
}

fn order_rank(id: &str, failover_order: &[String]) -> usize {
    failover_order.iter().position(|entry| entry == id).unwrap_or(usize::MAX)
}

fn best_agent_on<'a>(host: &'a CandidateHost, per_agent: &HashMap<String, usize>) -> Option<&'a AgentOffer> {
    host.agents
        .iter()
        .enumerate()
        .filter(|(_, a)| a.found && !a.disabled)
        .min_by_key(|(idx, a)| {
            (
                health_tier(a),
                order_rank(&a.id, &host.failover_order),
                agent_load(&a.id, &a.name, per_agent),
                headroom_bucket(glance_remaining_pct(a)),
                signed_in_rank(a.signed_in),
                *idx,
            )
        })
        .map(|(_, a)| a)
}

/// Picks the index of the best host for `requested_agent` (or any provider when `None` / `"auto"`).
///
/// If `pinned_home` is set, returns that host directly (even when offline) so explicit pins and
/// remote attachments are always respected. Otherwise ranks connected hosts by:
/// health tier -> active agent load -> total host workload -> quota headroom bucket ->
/// prefer local (`is_own`) -> prefer `prefer_home` -> sign-in state -> stable index.
pub(crate) fn pick_host_for_agent(
    candidates: &[CandidateHost],
    requested_agent: Option<&str>,
    pinned_home: Option<&Path>,
    prefer_home: Option<&Path>,
) -> Option<usize> {
    if let Some(pinned) = pinned_home {
        return candidates.iter().position(|c| c.home == pinned);
    }
    let concrete = requested_agent.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(AGENT_AUTO));
    let ranked = candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.connected)
        .filter_map(|(idx, c)| {
            let (total, per_agent) = active_load(&c.sessions);
            let offer = match concrete {
                Some(id) => c.agents.iter().find(|a| a.id == id && a.found && !a.disabled)?,
                None => best_agent_on(c, &per_agent)?,
            };
            let key = (
                health_tier(offer),
                agent_load(&offer.id, &offer.name, &per_agent),
                total,
                headroom_bucket(glance_remaining_pct(offer)),
                !c.is_own,
                prefer_home != Some(c.home.as_path()),
                signed_in_rank(offer.signed_in),
                idx,
            );
            Some((key, idx))
        })
        .min_by_key(|(key, _)| *key)
        .map(|(_, idx)| idx);

    if ranked.is_some() || concrete.is_some() {
        return ranked;
    }
    // Fallback when no connected host reports any enabled agent yet: prefer own or prefer_home.
    candidates
        .iter()
        .enumerate()
        .filter(|(_, c)| c.connected)
        .min_by_key(|(idx, c)| (!c.is_own, prefer_home != Some(c.home.as_path()), *idx))
        .map(|(idx, _)| idx)
}

/// Merges enabled providers across all connected hosts, taking each provider's offer (options,
/// models, quota) from the host that would win auto-routing for it.
pub(crate) fn merge_fleet_agents(candidates: &[CandidateHost], prefer_home: Option<&Path>) -> Vec<FleetAgent> {
    let mut seen: Vec<String> = Vec::new();
    for host in candidates.iter().filter(|c| c.connected) {
        for agent in host.agents.iter().filter(|a| a.found && !a.disabled) {
            if !seen.iter().any(|id| id == &agent.id) {
                seen.push(agent.id.clone());
            }
        }
    }
    let mut out = Vec::with_capacity(seen.len());
    for id in seen {
        let Some(best_idx) = pick_host_for_agent(candidates, Some(&id), None, prefer_home) else { continue };
        let best = &candidates[best_idx];
        let Some(offer) = best.agents.iter().find(|a| a.id == id && a.found && !a.disabled) else { continue };
        out.push(FleetAgent { offer: offer.clone(), best_home: best.home.clone(), best_name: best.name.clone() });
    }
    out
}

/// Merges enabled providers for a chosen project across connected hosts that share that repo.
///
/// Unlike [`merge_fleet_agents`], this never steers away from `current_home` due to host load:
/// whenever the agent is installed, enabled, and not [`HealthTier::Unavailable`] on `current_home`,
/// `current_home` wins unconditionally. A peer is chosen only for remote-only providers or when
/// the local copy is [`HealthTier::Unavailable`] (signed out or spent quota) and a peer is better.
pub(crate) fn merge_project_agents(candidates: &[CandidateHost], current_home: &Path) -> Vec<FleetAgent> {
    let mut seen: Vec<String> = Vec::new();
    let current = candidates.iter().find(|c| c.home == current_home);
    if let Some(local) = current {
        for agent in local.agents.iter().filter(|a| a.found && !a.disabled) {
            if !seen.iter().any(|id| id == &agent.id) {
                seen.push(agent.id.clone());
            }
        }
    }
    for host in candidates.iter().filter(|c| c.connected && c.home != current_home) {
        for agent in host.agents.iter().filter(|a| a.found && !a.disabled) {
            if !seen.iter().any(|id| id == &agent.id) {
                seen.push(agent.id.clone());
            }
        }
    }
    let mut out = Vec::with_capacity(seen.len());
    for id in seen {
        let local_offer = current.and_then(|c| c.agents.iter().find(|a| a.id == id && a.found && !a.disabled));
        if let (Some(local), Some(offer)) = (current, local_offer)
            && health_tier(offer) != HealthTier::Unavailable
        {
            out.push(FleetAgent { offer: offer.clone(), best_home: local.home.clone(), best_name: local.name.clone() });
            continue;
        }
        let remote_pick = pick_host_for_agent(candidates, Some(&id), None, Some(current_home))
            .map(|idx| &candidates[idx])
            .and_then(|best| {
                let offer = best.agents.iter().find(|a| a.id == id && a.found && !a.disabled)?;
                Some((best, offer))
            });
        match (current, local_offer, remote_pick) {
            (Some(local), Some(local_offer), Some((best, remote_offer)))
                if health_tier(remote_offer) >= health_tier(local_offer) =>
            {
                let _ = best;
                out.push(FleetAgent {
                    offer: local_offer.clone(),
                    best_home: local.home.clone(),
                    best_name: local.name.clone(),
                });
            }
            (_, _, Some((best, remote_offer))) => {
                out.push(FleetAgent {
                    offer: remote_offer.clone(),
                    best_home: best.home.clone(),
                    best_name: best.name.clone(),
                });
            }
            (Some(local), Some(local_offer), None) => {
                out.push(FleetAgent {
                    offer: local_offer.clone(),
                    best_home: local.home.clone(),
                    best_name: local.name.clone(),
                });
            }
            _ => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use icebow_proto::{AgentQuota, QuotaWindow};

    use super::*;

    fn offer(id: &str, name: &str, signed_in: Option<bool>, pct: Option<u8>) -> AgentOffer {
        AgentOffer {
            id: id.into(),
            name: name.into(),
            found: true,
            signed_in,
            quota: pct.map(|remaining_pct| AgentQuota {
                windows: vec![QuotaWindow { remaining_pct, ..Default::default() }],
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn running_session(agent: &str) -> SessionSummary {
        serde_json::from_value(serde_json::json!({
            "id": "w1",
            "title": "t",
            "state": "running",
            "says": "",
            "agent": agent,
        }))
        .unwrap()
    }

    #[test]
    fn prefers_local_on_tie_and_routes_to_remote_only_provider() {
        let mac = CandidateHost {
            home: PathBuf::from("/mac"),
            name: "This Mac".into(),
            is_own: true,
            connected: true,
            agents: vec![offer("agy", "Antigravity", Some(true), Some(80))],
            sessions: vec![],
            failover_order: vec![],
        };
        let pc = CandidateHost {
            home: PathBuf::from("/pc"),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: true,
            agents: vec![
                offer("agy", "Antigravity", Some(true), Some(82)),
                offer("claude", "Claude Code", Some(true), Some(90)),
            ],
            sessions: vec![],
            failover_order: vec![],
        };
        let all = [mac, pc];
        assert_eq!(pick_host_for_agent(&all, Some("agy"), None, None), Some(0));
        assert_eq!(pick_host_for_agent(&all, Some("claude"), None, None), Some(1));
        assert_eq!(pick_host_for_agent(&all, None, None, None), Some(0));
    }

    #[test]
    fn prefers_healthy_and_less_loaded_host_over_busy_or_low_quota_local() {
        let mac = CandidateHost {
            home: PathBuf::from("/mac"),
            name: "This Mac".into(),
            is_own: true,
            connected: true,
            agents: vec![offer("claude", "Claude Code", Some(true), Some(90))],
            sessions: vec![running_session("Claude Code")],
            failover_order: vec![],
        };
        let pc = CandidateHost {
            home: PathBuf::from("/pc"),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: true,
            agents: vec![offer("claude", "Claude Code", Some(true), Some(80))],
            sessions: vec![],
            failover_order: vec![],
        };
        assert_eq!(pick_host_for_agent(&[mac, pc], Some("claude"), None, None), Some(1));

        let mac_low = CandidateHost {
            home: PathBuf::from("/mac"),
            name: "This Mac".into(),
            is_own: true,
            connected: true,
            agents: vec![offer("claude", "Claude Code", Some(true), Some(10))],
            sessions: vec![],
            failover_order: vec![],
        };
        let pc_ok = CandidateHost {
            home: PathBuf::from("/pc"),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: true,
            agents: vec![offer("claude", "Claude Code", Some(true), Some(60))],
            sessions: vec![running_session("Claude Code")],
            failover_order: vec![],
        };
        assert_eq!(pick_host_for_agent(&[mac_low, pc_ok], Some("claude"), None, None), Some(1));
    }

    #[test]
    fn respects_pin_even_when_offline_and_merges_fleet_agents() {
        let mac = CandidateHost {
            home: PathBuf::from("/mac"),
            name: "This Mac".into(),
            is_own: true,
            connected: true,
            agents: vec![offer("agy", "Antigravity", Some(true), Some(80))],
            sessions: vec![],
            failover_order: vec![],
        };
        let pc = CandidateHost {
            home: PathBuf::from("/pc"),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: false,
            agents: vec![offer("claude", "Claude Code", Some(true), Some(90))],
            sessions: vec![],
            failover_order: vec![],
        };
        assert_eq!(pick_host_for_agent(&[mac.clone(), pc.clone()], Some("agy"), Some(Path::new("/pc")), None), Some(1));
        assert_eq!(merge_fleet_agents(&[mac, pc], None).len(), 1);
    }

    #[test]
    fn project_agent_merging_stays_on_current_host_even_when_busier_unless_unavailable() {
        let mac_busy = CandidateHost {
            home: PathBuf::from("/mac"),
            name: "RockyMac".into(),
            is_own: true,
            connected: true,
            agents: vec![
                offer("claude", "Claude Code", Some(true), Some(60)),
                offer("codex", "Codex", Some(true), Some(10)),
                offer("gemini", "Gemini CLI", Some(false), Some(80)),
            ],
            sessions: vec![running_session("Claude Code"), running_session("Codex"), running_session("Claude Code")],
            failover_order: vec![],
        };
        let pc_idle = CandidateHost {
            home: PathBuf::from("/pc"),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: true,
            agents: vec![
                offer("claude", "Claude Code", Some(true), Some(95)),
                offer("codex", "Codex", Some(true), Some(95)),
                offer("gemini", "Gemini CLI", Some(true), Some(95)),
                offer("opencode", "OpenCode", Some(true), Some(90)),
            ],
            sessions: vec![],
            failover_order: vec![],
        };

        let merged = merge_project_agents(&[mac_busy, pc_idle], Path::new("/mac"));
        let by_id = |id: &str| merged.iter().find(|e| e.offer.id == id).unwrap();

        // Healthy local agent stays on current computer even though this computer is much busier.
        assert_eq!(by_id("claude").best_home, Path::new("/mac"));
        // Low-quota (still available) local agent also stays on current computer.
        assert_eq!(by_id("codex").best_home, Path::new("/mac"));
        // Locally Unavailable (signed out) upgrades to healthy peer.
        assert_eq!(by_id("gemini").best_home, Path::new("/pc"));
        // Remote-only provider routes to peer.
        assert_eq!(by_id("opencode").best_home, Path::new("/pc"));
    }
}
