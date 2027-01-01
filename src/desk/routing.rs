//! Client-side fleet agent routing and provider merging for `No project` sessions.
//!
//! Mirrors `icebowd::agent::catalog::routing` health, quota headroom, and active load tiers so the
//! composer previews and routes new folderless sessions without an extra RPC round-trip.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use super::{Desk, FleetQuotaAgent, SwitchedTarget, projects, projects::resolve_switched_target, quota};
use crate::host::{Host, HostLoad};
pub(crate) use icebow_proto::routing::HealthTier;
use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentOffer, AgentTeamAccess, Project, ProjectId,
    routing::{agent_active_load, agent_health_tier, glance_remaining_pct, quota_headroom_bucket, signed_in_rank},
};
use nsh_core::prelude::*;

#[derive(Debug, Clone)]
pub(crate) struct CandidateHost {
    pub(crate) home: PathBuf,
    pub(crate) name: SharedString,
    pub(crate) is_own: bool,
    pub(crate) connected: bool,
    pub(crate) agents: Vec<AgentOffer>,
    pub(crate) load: HostLoad,
    pub(crate) failover_order: Vec<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct FleetAgent {
    pub(crate) offer: AgentOffer,
    pub(crate) best_home: PathBuf,
    pub(crate) best_name: SharedString,
}

fn agent_load(id: &str, name: &str, per_agent: &HashMap<String, usize>) -> usize {
    agent_active_load(id, name, per_agent)
}

pub(crate) fn health_tier(offer: &AgentOffer) -> HealthTier {
    agent_health_tier(offer)
}

fn headroom_bucket(remaining_pct: Option<u8>) -> u8 {
    quota_headroom_bucket(remaining_pct)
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
                !a.team_access.allows_auto(),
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
/// team auto-eligibility (when auto-routing) -> health tier -> active agent load -> total host
/// workload -> quota headroom bucket -> prefer local (`is_own`) -> prefer `prefer_home` ->
/// sign-in state -> stable index.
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
            let total = c.load.total;
            let per_agent = &c.load.per_agent;
            let offer = match concrete {
                Some(id) => c.agents.iter().find(|a| a.id == id && a.found && !a.disabled)?,
                None => best_agent_on(c, per_agent)?,
            };
            let restricted_auto = concrete.is_none() && !offer.team_access.allows_auto();
            let key = (
                restricted_auto,
                health_tier(offer),
                agent_load(&offer.id, &offer.name, per_agent),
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

impl Desk {
    /// Switches the active computer to `host` for composing a new session, preserving matching
    /// projects on `host`, else keeping `host`'s last active or most recent project selection
    /// rather than jumping to `No project` (unless `before` was explicitly in `No project`).
    /// Also carries compatible branching and agent/option choices across the switch.
    pub(crate) fn work_on(&self, host: &Host) {
        let _ = self.switch_work_host(host, true, false);
    }

    /// Switches to `host` when picking a provider/model that only runs on `host`. Refuses the
    /// switch (returning `false`) unless `host` can preserve every chosen project or cloud repo
    /// without dropping any selection, and carries the composer's branch choice across.
    pub(crate) fn work_on_for_agent(&self, host: &Host) -> bool {
        self.switch_work_host(host, false, true)
    }

    fn switch_work_host(&self, host: &Host, carry_agent: bool, require_exact_target: bool) -> bool {
        let before = untracked(|| self.current());
        if before == *host {
            if untracked(|| !host.connected()) {
                self.pinned_offline.replace(Some(host.place().home().clone()));
            } else {
                self.pinned_offline.replace(None);
            }
            return true;
        }
        let resolved = untracked(|| {
            let chosen = before.chosen_projects();
            let cloud = before.chosen_cloud_repo();
            let explicit_none = chosen.is_empty() && cloud.is_none() && before.chose_none_explicit();
            let target: Vec<Project> = host.projects_by_recent().into_iter().map(|(project, _)| project).collect();
            let existing = host.chosen_ids();
            let next = if require_exact_target {
                if !chosen.is_empty() {
                    SwitchedTarget::Projects(projects::matching_canonical_projects(&chosen, &target)?)
                } else if let Some(remote) = cloud.as_ref() {
                    if let Some(id) = projects::match_remote_project(remote, &target) {
                        SwitchedTarget::Projects(vec![id])
                    } else if host.supports_managed_repos() && host.has_forge_host(&remote.host) {
                        SwitchedTarget::CloudRepo(remote.clone())
                    } else {
                        return None;
                    }
                } else if explicit_none {
                    SwitchedTarget::NoFolder
                } else {
                    return None;
                }
            } else {
                resolve_switched_target(
                    explicit_none,
                    &chosen,
                    cloud.as_ref(),
                    &existing,
                    &target,
                    host.supports_managed_repos(),
                    |forge_host| host.has_forge_host(forge_host),
                )
            };
            let next_primary_project = match &next {
                SwitchedTarget::Projects(ids) => ids.first().and_then(|id| target.iter().find(|p| &p.id == id)),
                _ => None,
            };
            let next_primary_cloud = match &next {
                SwitchedTarget::CloudRepo(remote) => Some(remote),
                _ => None,
            };
            let same_primary = projects::same_primary_project(
                chosen.first(),
                cloud.as_ref(),
                next_primary_project,
                next_primary_cloud,
            );
            let before_branching = before.explicit_branching();
            let carried_branching =
                if same_primary { before_branching } else { Host::portable_branching(before_branching) };
            let before_agent = carry_agent.then(|| before.effective_new_session_agent_id()).flatten();
            let before_options =
                if before_agent.is_some() { before.effective_new_session_options() } else { Vec::new() };
            Some((next, carried_branching, before_agent, before_options))
        });
        let Some((next, carried_branching, before_agent, before_options)) = resolved else {
            return false;
        };
        if untracked(|| !host.connected()) {
            self.pinned_offline.replace(Some(host.place().home().clone()));
        } else {
            self.pinned_offline.replace(None);
        }
        batch(|| {
            host.close_session();
            match next {
                SwitchedTarget::NoFolder => host.work_in_no_folder(),
                SwitchedTarget::Projects(projects) => host.work_in_projects(projects),
                SwitchedTarget::CloudRepo(remote) => host.pick_cloud_repo(remote),
            }
            host.set_explicit_branching(carried_branching);
            self.show(host);
            self.reconcile_sidecars();
        });
        self.sync_draft_target();
        if let Some(agent_id) = before_agent {
            host.apply_carried_agent(&agent_id, &before_options);
        }
        true
    }

    /// Readies the Line for a folderless ("No project") session on `host`, closing whatever was open
    /// there even when `host` is already the current computer.
    pub(crate) fn chat_on(&self, host: &Host) {
        if untracked(|| !host.connected()) {
            self.pinned_offline.replace(Some(host.place().home().clone()));
        } else {
            self.pinned_offline.replace(None);
        }
        batch(|| {
            host.close_session();
            host.work_in_no_folder();
            self.show(host);
            self.reconcile_sidecars();
        });
        self.sync_draft_target();
    }

    /// Readies the Line for a new session in `project` on `host`, closing whatever was open there.
    pub(crate) fn start_in(&self, host: &Host, project: &ProjectId) {
        self.pinned_machine.set(None);
        let carried = untracked(|| {
            let before = self.current();
            if before == *host {
                return None;
            }
            let before_chosen = before.chosen_projects();
            let before_cloud = before.chosen_cloud_repo();
            let target_project = host.projects_added().into_iter().find(|p| &p.id == project);
            let same_primary = projects::same_primary_project(
                before_chosen.first(),
                before_cloud.as_ref(),
                target_project.as_ref(),
                None,
            );
            let before_branching = before.explicit_branching();
            let carried_branching =
                if same_primary { before_branching } else { Host::portable_branching(before_branching) };
            let before_agent = before.effective_new_session_agent_id();
            let before_options =
                if before_agent.is_some() { before.effective_new_session_options() } else { Vec::new() };
            Some((carried_branching, before_agent, before_options))
        });
        batch(|| {
            host.close_session();
            host.work_in(project);
            if let Some((carried_branching, ..)) = &carried {
                host.set_explicit_branching(carried_branching.clone());
            }
            self.show(host);
            self.reconcile_sidecars();
        });
        self.sync_draft_target();
        if let Some((_, Some(agent_id), before_options)) = carried {
            host.apply_carried_agent(&agent_id, &before_options);
        }
    }

    /// Readies the Line for a new session on a connected-forge cloud repository on `host`.
    pub(crate) fn start_in_cloud_repo(&self, host: &Host, remote: icebow_proto::ForgeRemote) {
        self.pinned_machine.set(None);
        let carried = untracked(|| {
            let before = self.current();
            if before == *host {
                return None;
            }
            let before_chosen = before.chosen_projects();
            let before_cloud = before.chosen_cloud_repo();
            let same_primary =
                projects::same_primary_project(before_chosen.first(), before_cloud.as_ref(), None, Some(&remote));
            let before_branching = before.explicit_branching();
            let carried_branching =
                if same_primary { before_branching } else { Host::portable_branching(before_branching) };
            let before_agent = before.effective_new_session_agent_id();
            let before_options =
                if before_agent.is_some() { before.effective_new_session_options() } else { Vec::new() };
            Some((carried_branching, before_agent, before_options))
        });
        batch(|| {
            host.close_session();
            host.pick_cloud_repo(remote);
            if let Some((carried_branching, ..)) = &carried {
                host.set_explicit_branching(carried_branching.clone());
            }
            self.show(host);
            self.reconcile_sidecars();
        });
        self.sync_draft_target();
        if let Some((_, Some(agent_id), before_options)) = carried {
            host.apply_carried_agent(&agent_id, &before_options);
        }
    }

    /// Host home directory of the first host-local attachment in the composer, if any.
    pub(crate) fn remote_attachment_host(&self) -> Option<PathBuf> {
        self.drafts.attached().into_iter().find_map(|item| match item {
            crate::drafts::DraftAttachment::Remote(remote) => Some(remote.host),
            crate::drafts::DraftAttachment::Local(_) => None,
        })
    }

    /// The host home currently pinning routing, or `None` when `No project` auto-routing is active.
    pub(crate) fn effective_pinned_home(&self) -> Option<PathBuf> {
        let current = self.current();
        if current.open_session().is_some() || !current.chose_none() {
            return Some(current.place().home().clone());
        }
        if let Some(home) = self.remote_attachment_host() {
            return Some(home);
        }
        self.pinned_machine.get()
    }

    /// Whether the composer is currently in `No project` fleet auto-routing mode.
    pub(crate) fn is_auto_routing(&self) -> bool {
        let current = self.current();
        if current.open_session().is_some() || !current.chose_none() || self.effective_pinned_home().is_some() {
            return false;
        }
        self.hosts().into_iter().filter(|h| h.has_host() || *h == current).count() > 1
    }

    /// Synced concrete default agent id (`None` when automatic or unset).
    pub(crate) fn synced_default_agent(&self) -> Option<String> {
        let text = self.shared_config.get().agents.default_agent.text;
        let trimmed = text.trim();
        (!trimmed.is_empty() && !trimmed.eq_ignore_ascii_case(AGENT_AUTO) && trimmed != AGENT_CUSTOM)
            .then(|| trimmed.to_owned())
    }

    fn routing_candidates(&self) -> (Vec<Host>, Vec<CandidateHost>) {
        let current = self.current();
        let own_home = self.own().map(|h| h.place().home().clone());
        let shared_agents = self.shared_config.get().agents;
        let shared_order = shared_agents.failover_order;
        let shared_access = shared_agents.team_access;
        let hosts: Vec<Host> = self.hosts().into_iter().filter(|h| h.has_host() || *h == current).collect();
        let candidates = hosts
            .iter()
            .map(|h| {
                let (failover_order, mut agents) = h.with_settings(|settings| {
                    let failover_order = if shared_order.updated_ms > 0 {
                        shared_order.items.clone()
                    } else {
                        settings.map(|s| s.failover_order.clone()).unwrap_or_default()
                    };
                    let agents = settings.map(|s| s.agents.clone()).unwrap_or_default();
                    (failover_order, agents)
                });
                for agent in &mut agents {
                    if let Some(entry) = shared_access.get(&agent.id).filter(|v| v.updated_ms > 0)
                        && let Some(access) = AgentTeamAccess::parse(&entry.text)
                    {
                        agent.team_access = access;
                    }
                }
                CandidateHost {
                    home: h.with_home(Path::to_path_buf),
                    name: h.computer_name(),
                    is_own: own_home.as_ref() == Some(h.place().home()),
                    connected: h.connected(),
                    agents,
                    load: h.load(),
                    failover_order,
                }
            })
            .collect();
        (hosts, candidates)
    }

    /// Resolves the best host for `requested_agent` under the current pin/auto-routing state.
    pub(crate) fn routed_host_for(&self, requested_agent: Option<&str>) -> Option<Host> {
        let current = self.current();
        let pinned = self.effective_pinned_home();
        let (hosts, candidates) = self.routing_candidates();
        pick_host_for_agent(&candidates, requested_agent, pinned.as_deref(), Some(current.place().home()))
            .and_then(|idx| hosts.get(idx).copied())
    }

    /// Merged enabled providers across all connected computers (used for `No project` auto-routing).
    pub(crate) fn fleet_agents(&self) -> Vec<FleetAgent> {
        let current = self.current();
        let (_, candidates) = self.routing_candidates();
        merge_fleet_agents(&candidates, Some(current.place().home()))
    }

    /// Deduplicated provider offers and quotas across all connected computers (falling back to
    /// cached peers when every computer is offline). Reads only host connection/settings/clock signals
    /// so streaming session updates never recompute quota views.
    pub(crate) fn fleet_quota_agents(&self) -> Vec<FleetQuotaAgent> {
        let current = self.current();
        let own_home = self.own().map(|h| h.place().home().clone());
        let hosts: Vec<quota::QuotaHost> = self
            .hosts()
            .into_iter()
            .filter(|h| h.has_host() || *h == current)
            .map(|h| quota::QuotaHost {
                name: h.computer_name(),
                is_current: h == current,
                is_own: own_home.as_ref() == Some(h.place().home()),
                connected: h.connected(),
                agents: quota::by_current_clock(
                    h.with_settings(|s| s.map(|s| s.agents.clone()).unwrap_or_default()),
                    h.clock().ahead_of(current.clock()),
                ),
            })
            .collect();
        quota::merge_fleet_quota_agents(&hosts)
    }

    /// One `AgentOffer` per provider for presence surfaces (tray, iOS widgets), which key them by
    /// provider: the current computer's account where there are several.
    pub(crate) fn fleet_quota_offers(&self) -> Vec<icebow_proto::AgentOffer> {
        let mut offers: Vec<icebow_proto::AgentOffer> = Vec::new();
        for entry in self.fleet_quota_agents() {
            match offers.iter_mut().find(|offer| offer.id == entry.offer.id) {
                Some(offer) if entry.on_current_host => *offer = entry.offer,
                Some(_) => {}
                None => offers.push(entry.offer),
            }
        }
        offers
    }

    /// True while any connected computer (or `current` when all are offline) is refreshing agents.
    pub(crate) fn checking_fleet_agents(&self) -> bool {
        let current = self.current();
        let hosts: Vec<Host> = self.hosts().into_iter().filter(|h| h.has_host() || *h == current).collect();
        let any_connected = hosts.iter().any(Host::connected);
        hosts.into_iter().filter(|h| !any_connected || h.connected()).any(|h| h.checking_agents())
    }

    /// Refreshes agents and quotas on every connected computer (or `current` when all are offline).
    pub(crate) fn check_fleet_agents(&self) {
        let current = self.current();
        let hosts: Vec<Host> = self.hosts().into_iter().filter(|h| h.has_host() || *h == current).collect();
        let any_connected = hosts.iter().any(Host::connected);
        for host in hosts.into_iter().filter(|h| !any_connected || h.connected()) {
            host.check_agents();
        }
    }

    /// Merged enabled providers across connected computers that can host the exact chosen
    /// project(s) or cloud repository without dropping any selection.
    pub(crate) fn merged_project_fleet_agents(&self) -> Vec<FleetAgent> {
        let current = self.current();
        let chosen = current.chosen_projects();
        let cloud = current.chosen_cloud_repo();
        if chosen.is_empty() && cloud.is_none() {
            if !current.chosen_ids().is_empty() {
                let (_, candidates) = self.routing_candidates();
                let eligible: Vec<CandidateHost> =
                    candidates.into_iter().filter(|c| c.home == *current.place().home()).collect();
                return merge_project_agents(&eligible, current.place().home());
            }
            return self.fleet_agents();
        }
        let (hosts, candidates) = self.routing_candidates();
        let eligible: Vec<CandidateHost> = hosts
            .into_iter()
            .zip(candidates)
            .filter(|(host, _)| {
                if *host == current {
                    return true;
                }
                if !host.connected() {
                    return false;
                }
                let target: Vec<Project> = host.projects().into_iter().map(|(p, _)| p).collect();
                if !chosen.is_empty() {
                    projects::matching_canonical_projects(&chosen, &target).is_some()
                } else if let Some(remote) = cloud.as_ref() {
                    projects::host_can_host_cloud_repo(remote, &target, host.supports_managed_repos(), |forge_host| {
                        host.has_forge_host(forge_host)
                    })
                } else {
                    false
                }
            })
            .map(|(_, candidate)| candidate)
            .collect();
        merge_project_agents(&eligible, current.place().home())
    }

    /// Enters `No project` mode with automatic fleet routing (unless a remote attachment pins a host).
    pub(crate) fn chat_auto(&self) {
        self.pinned_machine.set(None);
        let (before, target, before_agent, before_options) = untracked(|| {
            let current = self.current();
            let before_agent = current.effective_new_session_agent_id();
            let before_options =
                if before_agent.is_some() { current.effective_new_session_options() } else { Vec::new() };
            let target = if let Some(remote_home) = self.remote_attachment_host()
                && let Some(host) = self.hosts().into_iter().find(|h| h.place().home() == &remote_home)
            {
                host
            } else {
                let requested = current.next_agent().or_else(|| self.synced_default_agent());
                let (hosts, candidates) = self.routing_candidates();
                pick_host_for_agent(&candidates, requested.as_deref(), None, Some(current.place().home()))
                    .and_then(|idx| hosts.get(idx).copied())
                    .unwrap_or(current)
            };
            (current, target, before_agent, before_options)
        });
        self.chat_on(&target);
        if target != before
            && let Some(agent_id) = before_agent
        {
            target.apply_carried_agent(&agent_id, &before_options);
        }
    }

    /// Explicitly switches the composer to `host` and pins it while in `No project` mode.
    pub(crate) fn pin_machine(&self, host: &Host) {
        batch(|| {
            self.work_on(host);
            if untracked(|| self.current().chose_none() && self.current().open_session().is_none()) {
                self.pinned_machine.set(Some(host.place().home().clone()));
            } else {
                self.pinned_machine.set(None);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{AgentQuota, QuotaWindow, SessionSummary};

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
            load: HostLoad::default(),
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
            load: HostLoad::default(),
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
            load: HostLoad::from_sessions(&[running_session("Claude Code")]),
            failover_order: vec![],
        };
        let pc = CandidateHost {
            home: PathBuf::from("/pc"),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: true,
            agents: vec![offer("claude", "Claude Code", Some(true), Some(80))],
            load: HostLoad::default(),
            failover_order: vec![],
        };
        assert_eq!(pick_host_for_agent(&[mac, pc], Some("claude"), None, None), Some(1));

        let mac_low = CandidateHost {
            home: PathBuf::from("/mac"),
            name: "This Mac".into(),
            is_own: true,
            connected: true,
            agents: vec![offer("claude", "Claude Code", Some(true), Some(10))],
            load: HostLoad::default(),
            failover_order: vec![],
        };
        let pc_ok = CandidateHost {
            home: PathBuf::from("/pc"),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: true,
            agents: vec![offer("claude", "Claude Code", Some(true), Some(60))],
            load: HostLoad::from_sessions(&[running_session("Claude Code")]),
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
            load: HostLoad::default(),
            failover_order: vec![],
        };
        let pc = CandidateHost {
            home: PathBuf::from("/pc"),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: false,
            agents: vec![offer("claude", "Claude Code", Some(true), Some(90))],
            load: HostLoad::default(),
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
            load: HostLoad::from_sessions(&[
                running_session("Claude Code"),
                running_session("Codex"),
                running_session("Claude Code"),
            ]),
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
            load: HostLoad::default(),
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

    #[test]
    fn auto_host_routing_skips_hosts_with_only_manual_only_providers() {
        let mut codex_manual = offer("codex-acp", "Codex", Some(true), Some(100));
        codex_manual.team_access = AgentTeamAccess::ManualOnly;
        let mac = CandidateHost {
            home: PathBuf::from("/mac"),
            name: "RockyMac".into(),
            is_own: true,
            connected: true,
            agents: vec![codex_manual],
            load: HostLoad::default(),
            failover_order: vec![],
        };
        let pc = CandidateHost {
            home: PathBuf::from("/pc"),
            name: "ROCKYPC".into(),
            is_own: false,
            connected: true,
            agents: vec![offer("claude-agent-acp", "Claude Code", Some(true), Some(80))],
            load: HostLoad::from_sessions(&[running_session("Claude Code")]),
            failover_order: vec![],
        };
        // Auto skips local Mac (only ManualOnly Codex) and picks PC (Allowed Claude).
        assert_eq!(pick_host_for_agent(&[mac.clone(), pc.clone()], None, None, None), Some(1));
        assert_eq!(pick_host_for_agent(&[mac.clone(), pc.clone()], Some("auto"), None, None), Some(1));
        // Explicitly choosing Codex still routes to Mac.
        assert_eq!(pick_host_for_agent(&[mac, pc], Some("codex-acp"), None, None), Some(0));
    }

    #[test]
    #[ignore]
    fn bench_desk_routing_candidates() {
        use nsh_engine::{EngineConfig, Points, Root};
        use nsh_testing::Headless;

        #[component]
        fn RoutingBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let base = std::env::temp_dir().join(format!(
                    "icebow-bench-routing-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())
                ));
                let homes: Vec<PathBuf> = (0..4).map(|i| base.join(format!("h{i}"))).collect();
                for h in &homes {
                    let _ = std::fs::create_dir_all(h);
                }
                let desk = Desk::test_with_homes(&homes);
                let hosts = untracked(|| desk.hosts());
                for (idx, host) in hosts.iter().copied().enumerate() {
                    host.hear_for_test(icebow_client::Update::Link(icebow_client::Link::Connected));
                    let settings = icebow_proto::HostSettings {
                        name: format!("Host-{idx}"),
                        agents: vec![
                            offer("claude", "Claude Code", Some(true), Some(80)),
                            offer("codex", "Codex", Some(true), Some(70)),
                            offer("agy", "agy", Some(true), Some(90)),
                        ],
                        ..icebow_proto::HostSettings::default()
                    };
                    host.hear_for_test(icebow_client::Update::Settings(Box::new(settings)));
                    let sessions: Vec<SessionSummary> = (0..100)
                        .map(|j| {
                            let mut s = running_session(if j % 3 == 0 { "Claude Code" } else { "Codex" });
                            s.id = icebow_proto::SessionId(format!("w-{idx:02x}{j:04x}"));
                            s.title = format!("Session {idx}-{j} with some realistic title text");
                            s.says = "Running cargo test across workspace crates".into();
                            s.state = if j < 3 {
                                icebow_proto::SessionState::Running
                            } else {
                                icebow_proto::SessionState::Done
                            };
                            s
                        })
                        .collect();
                    host.hear_for_test(icebow_client::Update::Sessions(sessions));
                }

                let start = std::time::Instant::now();
                let mut routed = 0_usize;
                for _ in 0..500 {
                    if untracked(|| desk.routed_host_for(Some("claude"))).is_some() {
                        routed += 1;
                    }
                    routed += untracked(|| desk.fleet_agents()).len();
                }
                let elapsed = start.elapsed();
                eprintln!(
                    "BENCH desk_routing_candidates: 500 calls x 4 hosts x 100 sessions = {:?} (sum={routed})",
                    elapsed
                );
                cleanup(move || {
                    for h in hosts {
                        h.end();
                    }
                    let _ = std::fs::remove_dir_all(&base);
                });
                view().child(text("bench-done"))
            })
        }

        let mut cfg = EngineConfig::new(Root::of::<RoutingBench>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.viewport = nsh_core::Size::new(Points(640.0), Points(480.0));
        let mut app = Headless::start(cfg).expect("start routing bench");
        app.wait_for("bench-done").expect("wait routing bench");
    }
}
