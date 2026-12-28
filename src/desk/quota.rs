//! Fleet-wide provider quota aggregation and deduplication across paired computers.
//!
//! Combines available agents from all connected computers (falling back to cached peers only when
//! every computer is offline) and deduplicates by provider and account, picking the freshest live quota
//! reading so the sidebar strip, phone quota sheet, desktop tray, and iOS widgets stay consistent.

use std::collections::{BTreeSet, HashMap, HashSet};

use icebow_proto::AgentOffer;
use nsh_core::prelude::SharedString;

/// One host's contribution to fleet-wide quota aggregation.
#[derive(Debug, Clone)]
pub(crate) struct QuotaHost {
    pub(crate) name: SharedString,
    pub(crate) is_current: bool,
    pub(crate) is_own: bool,
    pub(crate) connected: bool,
    pub(crate) agents: Vec<AgentOffer>,
}

/// A deduplicated provider offer chosen across the fleet, with attribution metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FleetQuotaAgent {
    pub(crate) offer: AgentOffer,
    /// Name of the computer whose snapshot won deduplication.
    pub(crate) source_host: SharedString,
    /// True when the current computer also has this provider signed in or reporting quota.
    pub(crate) on_current_host: bool,
    /// True when the computers are signed in to this provider as different people, each with a
    /// quota of its own.
    pub(crate) several_accounts: bool,
}

/// The `agents` of a computer whose clock is `ahead_ms` ahead of the current one's, with their quotas
/// checked at the times the current one's showed: only then can it be told which is the freshest.
pub(crate) fn by_current_clock(mut agents: Vec<AgentOffer>, ahead_ms: f64) -> Vec<AgentOffer> {
    for quota in agents.iter_mut().filter_map(|agent| agent.quota.as_mut()).filter(|quota| quota.checked_ms > 0) {
        quota.checked_ms = (quota.checked_ms as f64 - ahead_ms).max(1.0) as u64;
    }
    agents
}

/// Who `offer` is signed in as, the same however its plan is written beside it (an email and a
/// plan). Empty when it does not say.
fn who(offer: &AgentOffer) -> String {
    let account = offer.account.trim().to_lowercase();
    let email = account.split_whitespace().find(|word| word.contains('@')).map(str::to_owned);
    email.unwrap_or(account)
}

fn is_available(agent: &AgentOffer) -> bool {
    agent.found && !agent.disabled && agent.signed_in != Some(false)
}

fn has_live_presence(agent: &AgentOffer) -> bool {
    is_available(agent) && (agent.quota.is_some() || agent.signed_in == Some(true))
}

fn canonical_order(id: &str) -> usize {
    match id {
        "claude-agent-acp" | "claude" => 0,
        "codex-acp" | "codex" => 1,
        "agy" => 2,
        "opencode" => 3,
        "grok" => 4,
        "copilot" => 5,
        "pi-acp" | "pi" => 6,
        "droid" => 7,
        "amp-acp" | "amp" => 8,
        "traecli" | "trae" => 9,
        "omp" => 10,
        "gemini" => 11,
        "kiro-cli" => 12,
        "qwen" => 13,
        "kimi" => 14,
        "cline" => 15,
        "auggie" => 16,
        "kilo" => 17,
        "junie" => 18,
        "vibe-acp" => 19,
        "devin" => 20,
        _ => usize::MAX,
    }
}

fn has_quota_content(offer: &AgentOffer) -> bool {
    offer.quota.as_ref().is_some_and(|q| !q.windows.is_empty() || q.credits.is_some() || q.spent)
}

/// Higher rank wins when deduplicating the same provider and account across computers.
fn candidate_rank(
    host: &QuotaHost,
    host_idx: usize,
    offer: &AgentOffer,
) -> (bool, u64, bool, bool, bool, bool, bool, usize) {
    (
        offer.quota.is_some(),
        offer.quota.as_ref().map_or(0, |q| q.checked_ms),
        has_quota_content(offer),
        offer.quota_supported,
        offer.signed_in == Some(true),
        host.is_current,
        host.is_own,
        usize::MAX - host_idx,
    )
}

/// Merges available providers across connected computers (falling back to cached hosts when none
/// are connected), deduplicating by provider and account with the freshest `checked_ms` winning. One
/// that does not say its account is taken for the others' where any does.
///
/// Results are ordered canonically (`Claude Code`, `Codex`, `Antigravity`, …, custom/plugin
/// providers alphabetically) so slots never jump when switching computers or reconnecting peers.
pub(crate) fn merge_fleet_quota_agents(hosts: &[QuotaHost]) -> Vec<FleetQuotaAgent> {
    let any_connected = hosts.iter().any(|h| h.connected);
    let active_hosts: Vec<(usize, &QuotaHost)> =
        hosts.iter().enumerate().filter(|(_, h)| !any_connected || h.connected).collect();

    let mut accounts: HashMap<&str, BTreeSet<String>> = HashMap::new();
    for (_, host) in &active_hosts {
        for agent in host.agents.iter().filter(|agent| is_available(agent)) {
            accounts.entry(&agent.id).or_default().insert(who(agent));
        }
    }
    for known in accounts.values_mut().filter(|known| known.len() > 1) {
        known.remove("");
    }
    let of = |agent: &AgentOffer| {
        let said = who(agent);
        let first = || accounts.get(agent.id.as_str()).and_then(|known| known.first().cloned());
        let account = if said.is_empty() { first().unwrap_or_default() } else { said };
        (agent.id.clone(), account)
    };

    let mut on_current: HashSet<(String, String)> = HashSet::new();
    for (_, host) in &active_hosts {
        if host.is_current {
            for agent in &host.agents {
                if has_live_presence(agent) {
                    on_current.insert(of(agent));
                }
            }
        }
    }

    let mut winners = HashMap::new();

    for &(host_idx, host) in &active_hosts {
        for (agent_idx, agent) in host.agents.iter().enumerate() {
            if !is_available(agent) || agent.id.trim().is_empty() {
                continue;
            }
            let rank = candidate_rank(host, host_idx, agent);
            let key = of(agent);
            match winners.get(&key) {
                Some(&(best_rank, _, _, _)) if best_rank >= rank => {}
                _ => {
                    winners.insert(key, (rank, host_idx, agent_idx, agent));
                }
            }
        }
    }

    let mut entries: Vec<(usize, String, (String, String), FleetQuotaAgent)> = winners
        .into_iter()
        .map(|(key, (_, host_idx, _, offer))| {
            let host = &hosts[host_idx];
            let order = canonical_order(&offer.id);
            let name_key = offer.name.to_ascii_lowercase();
            let entry = FleetQuotaAgent {
                offer: offer.clone(),
                source_host: host.name.clone(),
                on_current_host: on_current.contains(&key),
                several_accounts: accounts.get(offer.id.as_str()).is_some_and(|known| known.len() > 1),
            };
            (order, name_key, key, entry)
        })
        .collect();

    entries.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
    entries.into_iter().map(|(_, _, _, entry)| entry).collect()
}

#[cfg(test)]
mod tests {
    use icebow_proto::{AgentQuota, QuotaWindow};

    use super::*;

    fn quota(pct: u8, checked_ms: u64) -> AgentQuota {
        AgentQuota {
            checked_ms,
            windows: vec![QuotaWindow {
                id: "5h".into(),
                label: "5-hour".into(),
                remaining_pct: pct,
                window_mins: 300,
                ..Default::default()
            }],
            ..AgentQuota::default()
        }
    }

    fn offer(
        id: &str,
        name: &str,
        found: bool,
        disabled: bool,
        signed_in: Option<bool>,
        quota_supported: bool,
        quota: Option<AgentQuota>,
    ) -> AgentOffer {
        AgentOffer {
            id: id.into(),
            name: name.into(),
            found,
            disabled,
            signed_in,
            quota_supported,
            quota,
            ..Default::default()
        }
    }

    #[test]
    fn dedups_by_provider_id_picking_freshest_checked_ms_and_canonical_order() {
        let mac = QuotaHost {
            name: "RockyMac".into(),
            is_current: true,
            is_own: true,
            connected: true,
            agents: vec![
                offer("agy", "Antigravity", true, false, Some(true), true, Some(quota(40, 1_000))),
                offer("opencode", "OpenCode", true, false, Some(true), false, None),
            ],
        };
        let pc = QuotaHost {
            name: "ROCKYPC".into(),
            is_current: false,
            is_own: false,
            connected: true,
            agents: vec![
                offer("codex-acp", "Codex", true, false, Some(true), true, Some(quota(82, 2_500))),
                offer("agy", "Antigravity", true, false, Some(true), true, Some(quota(95, 3_000))),
                offer("claude-agent-acp", "Claude Code", true, false, Some(true), true, Some(quota(64, 2_000))),
            ],
        };

        let merged = merge_fleet_quota_agents(&[mac, pc]);
        let ids: Vec<&str> = merged.iter().map(|e| e.offer.id.as_str()).collect();
        assert_eq!(ids, vec!["claude-agent-acp", "codex-acp", "agy", "opencode"]);

        // Antigravity existed on both: PC's fresher checked_ms (3_000 > 1_000) wins even with higher pct (e.g. post-reset).
        let agy = &merged[2];
        assert_eq!(agy.offer.quota.as_ref().unwrap().windows[0].remaining_pct, 95);
        assert_eq!(agy.source_host, "ROCKYPC");
        assert!(agy.on_current_host, "Antigravity is also active on the current computer");

        // Claude and Codex exist only on ROCKYPC.
        assert_eq!(merged[0].source_host, "ROCKYPC");
        assert!(!merged[0].on_current_host);
        assert_eq!(merged[1].source_host, "ROCKYPC");
        assert!(!merged[1].on_current_host);
        assert!(merged[3].on_current_host);
    }

    #[test]
    fn prefers_live_quota_and_signed_in_over_failed_or_unsigned_local_copy() {
        let mac = QuotaHost {
            name: "RockyMac".into(),
            is_current: true,
            is_own: true,
            connected: true,
            agents: vec![
                // Signed in on Mac, but fetch failed (`quota: None`).
                offer("agy", "Antigravity", true, false, Some(true), true, None),
                // Installed on Mac, never signed in.
                offer("claude-agent-acp", "Claude Code", true, false, None, true, None),
                // Signed out on Mac.
                offer("codex-acp", "Codex", true, false, Some(false), true, Some(quota(10, 9_999))),
            ],
        };
        let pc = QuotaHost {
            name: "ROCKYPC".into(),
            is_current: false,
            is_own: false,
            connected: true,
            agents: vec![
                offer("agy", "Antigravity", true, false, Some(true), true, Some(quota(77, 2_000))),
                offer("claude-agent-acp", "Claude Code", true, false, Some(true), true, None),
                offer("codex-acp", "Codex", true, false, Some(true), true, Some(quota(50, 1_500))),
            ],
        };

        let merged = merge_fleet_quota_agents(&[mac, pc]);
        assert_eq!(merged.len(), 3);

        // Claude: PC's signed-in copy wins over Mac's unsigned copy, and is not live on Mac.
        assert_eq!(merged[0].offer.id, "claude-agent-acp");
        assert_eq!(merged[0].offer.signed_in, Some(true));
        assert!(!merged[0].on_current_host);

        // Codex: Mac's signed-out copy is ignored even though it had a higher checked_ms.
        assert_eq!(merged[1].offer.id, "codex-acp");
        assert_eq!(merged[1].offer.quota.as_ref().unwrap().windows[0].remaining_pct, 50);
        assert!(!merged[1].on_current_host);

        // Antigravity: PC's live reading wins over Mac's None, while Mac is still signed in.
        assert_eq!(merged[2].offer.id, "agy");
        assert_eq!(merged[2].offer.quota.as_ref().unwrap().windows[0].remaining_pct, 77);
        assert!(merged[2].on_current_host);
    }

    #[test]
    fn skips_offline_peers_while_online_but_falls_back_when_all_offline() {
        let mac = QuotaHost {
            name: "RockyMac".into(),
            is_current: true,
            is_own: true,
            connected: true,
            agents: vec![offer("agy", "Antigravity", true, false, Some(true), true, Some(quota(80, 1_000)))],
        };
        let pc_offline = QuotaHost {
            name: "ROCKYPC".into(),
            is_current: false,
            is_own: false,
            connected: false,
            agents: vec![
                offer("agy", "Antigravity", true, false, Some(true), true, Some(quota(10, 9_000))),
                offer("claude-agent-acp", "Claude Code", true, false, Some(true), true, Some(quota(55, 9_000))),
            ],
        };

        let online = merge_fleet_quota_agents(&[mac.clone(), pc_offline.clone()]);
        assert_eq!(online.len(), 1);
        assert_eq!(online[0].offer.id, "agy");
        assert_eq!(online[0].offer.quota.as_ref().unwrap().windows[0].remaining_pct, 80);

        let all_offline = merge_fleet_quota_agents(&[QuotaHost { connected: false, ..mac }, pc_offline]);
        assert_eq!(all_offline.len(), 2);
        assert_eq!(all_offline[0].offer.id, "claude-agent-acp");
        assert_eq!(all_offline[1].offer.id, "agy");
        assert_eq!(all_offline[1].offer.quota.as_ref().unwrap().windows[0].remaining_pct, 10);
    }

    #[test]
    fn two_accounts_of_one_provider_keep_a_quota_each() {
        let signed_in = |account: &str, pct: u8, checked: u64| AgentOffer {
            account: account.into(),
            ..offer("codex-acp", "Codex", true, false, Some(true), true, Some(quota(pct, checked)))
        };
        let host = |name: &'static str, is_current: bool, agent: AgentOffer| QuotaHost {
            name: name.into(),
            is_current,
            is_own: is_current,
            connected: true,
            agents: vec![agent],
        };
        let merged = merge_fleet_quota_agents(&[
            host("Mac", true, signed_in("a@x.dev \u{b7} Pro", 40, 1_000)),
            host("PC", false, signed_in("b@x.dev \u{b7} Plus", 90, 3_000)),
            host("Mini", false, signed_in("A@x.dev", 38, 2_000)),
        ]);
        let seen: Vec<_> = merged
            .iter()
            .map(|e| {
                (e.offer.quota.as_ref().unwrap().windows[0].remaining_pct, e.source_host.as_ref(), e.on_current_host)
            })
            .collect();
        assert_eq!(seen, [(38, "Mini", true), (90, "PC", false)]);
        assert!(merged.iter().all(|e| e.several_accounts));

        let one = merge_fleet_quota_agents(&[
            host("Mac", true, signed_in("", 40, 1_000)),
            host("PC", false, signed_in("b@x.dev", 90, 3_000)),
        ]);
        assert_eq!(one.len(), 1);
        assert!(!one[0].several_accounts);
    }

    #[test]
    fn a_reading_does_not_win_because_the_clock_of_its_computer_is_ahead() {
        let host = |name: &'static str, is_current: bool, ahead_ms: f64, reading: AgentQuota| QuotaHost {
            name: name.into(),
            is_current,
            is_own: is_current,
            connected: true,
            agents: by_current_clock(
                vec![offer("agy", "Antigravity", true, false, Some(true), true, Some(reading))],
                ahead_ms,
            ),
        };
        // Taken five minutes before the Mac's, by a clock ten minutes ahead of it.
        let merged = merge_fleet_quota_agents(&[
            host("Mac", true, 0.0, quota(10, 1_000_000)),
            host("PC", false, 600_000.0, quota(40, 1_300_000)),
        ]);
        assert_eq!(merged[0].source_host, "Mac");

        // The same when the Mac's own is the older one, told by the time it was on the Mac.
        let merged = merge_fleet_quota_agents(&[
            host("Mac", true, 0.0, quota(40, 1_000_000)),
            host("PC", false, -600_000.0, quota(10, 700_000)),
        ]);
        assert_eq!(merged[0].source_host, "PC");
        assert_eq!(merged[0].offer.quota.as_ref().unwrap().checked_ms, 1_300_000);
        let unread = by_current_clock(vec![offer("agy", "", true, false, None, true, Some(quota(1, 0)))], -5.0);
        assert_eq!(unread[0].quota.as_ref().unwrap().checked_ms, 0, "never checked stays so");
    }

    #[test]
    fn breaks_checked_ms_ties_in_favor_of_current_then_own_host() {
        let peer = QuotaHost {
            name: "Peer".into(),
            is_current: false,
            is_own: false,
            connected: true,
            agents: vec![offer("agy", "Antigravity", true, false, Some(true), true, Some(quota(50, 2_000)))],
        };
        let current = QuotaHost {
            name: "Current".into(),
            is_current: true,
            is_own: false,
            connected: true,
            agents: vec![offer("agy", "Antigravity", true, false, Some(true), true, Some(quota(51, 2_000)))],
        };
        let merged = merge_fleet_quota_agents(&[peer, current]);
        assert_eq!(merged[0].source_host, "Current");
        assert_eq!(merged[0].offer.quota.as_ref().unwrap().windows[0].remaining_pct, 51);
    }
}
