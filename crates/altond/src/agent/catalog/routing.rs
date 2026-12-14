//! Resource-aware agent and computer routing based on live observed host signals:
//! provider sign-in state, quota headroom, active session concurrency, explicit failover
//! preferences, and paired-computer hardware capabilities and workload.

use std::collections::{HashMap, HashSet};

use alton_proto::{
    AGENT_AUTO, AgentOffer, Described, DescribedAgent, HostSettings, MachineInfo, OptionKind, SessionState,
    SessionSummary,
};
use anyhow::{Result, bail};

/// Remaining quota percentage at or below which a provider is considered low on headroom.
pub(crate) const LOW_QUOTA_PCT: u8 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum HealthTier {
    Healthy,
    LowQuota,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AgentRoute {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) diverted_from: Option<String>,
    /// True when routing avoided a degraded/unavailable default (signed out, spent, or low quota),
    /// warranting a visible timeline moment on the new session.
    pub(crate) degraded_baseline: bool,
    pub(crate) reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ComputerRoute {
    pub(crate) name: String,
    pub(crate) here: bool,
    pub(crate) reason: String,
    pub(crate) active_load: HashMap<String, usize>,
}

/// Counts active (`Running`, `Waiting`, or scheduled retry backoff `retrying()`, non-archived,
/// non-settled) sessions per normalized agent identifier/display name.
pub(crate) fn active_load_from_sessions(sessions: &[SessionSummary]) -> HashMap<String, usize> {
    let mut load = HashMap::new();
    for session in sessions {
        if session.archived || session.settled {
            continue;
        }
        if !matches!(session.state, SessionState::Running | SessionState::Waiting) && !session.retrying() {
            continue;
        }
        let key = session.agent.trim().to_ascii_lowercase();
        if !key.is_empty() {
            *load.entry(key).or_insert(0) += 1;
        }
    }
    load
}

pub(crate) fn agent_active_load(id: &str, name: &str, load: &HashMap<String, usize>) -> usize {
    let name_key = name.trim().to_ascii_lowercase();
    let id_key = id.trim().to_ascii_lowercase();
    let by_name = if name_key.is_empty() { 0 } else { load.get(&name_key).copied().unwrap_or(0) };
    if id_key.is_empty() || id_key == name_key { by_name } else { by_name + load.get(&id_key).copied().unwrap_or(0) }
}

pub(crate) fn glance_remaining_pct(offer: &AgentOffer) -> Option<u8> {
    let quota = offer.quota.as_ref()?;
    let model = OptionKind::Model.chosen_name(&offer.options);
    let win = quota.glance_window((!model.is_empty()).then_some(model.as_str())).or_else(|| quota.binding_window())?;
    Some(win.remaining_pct)
}

pub(crate) fn is_spent(offer: &AgentOffer) -> bool {
    offer.quota.as_ref().is_some_and(alton_proto::AgentQuota::is_spent) || glance_remaining_pct(offer) == Some(0)
}

pub(crate) fn health_tier(offer: &AgentOffer) -> HealthTier {
    if !offer.found || offer.disabled || offer.signed_in == Some(false) || is_spent(offer) {
        return HealthTier::Unavailable;
    }
    if glance_remaining_pct(offer).is_some_and(|pct| pct <= LOW_QUOTA_PCT) {
        return HealthTier::LowQuota;
    }
    HealthTier::Healthy
}

/// Coarse quota headroom bucket so routing prefers meaningful headroom differences without
/// jittering on 1-5% quota ticks.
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

/// Steady-state default agent for `AGENT_AUTO` (used for display and probing). Avoids signed-out,
/// spent, and low-quota providers when a healthy one exists, without jittering on transient load.
pub(crate) fn pick_steady_default<'a>(offers: &'a [AgentOffer], failover_order: &[String]) -> Option<&'a AgentOffer> {
    offers
        .iter()
        .enumerate()
        .filter(|(_, offer)| offer.found && !offer.disabled)
        .min_by_key(|(idx, offer)| {
            (health_tier(offer), signed_in_rank(offer.signed_in), order_rank(&offer.id, failover_order), *idx)
        })
        .map(|(_, offer)| offer)
}

fn describe_chosen(offer: &AgentOffer, active: usize) -> String {
    let mut parts = Vec::new();
    if active == 0 {
        parts.push("idle".to_owned());
    } else if active == 1 {
        parts.push("1 active session".to_owned());
    } else {
        parts.push(format!("{active} active sessions"));
    }
    if let Some(pct) = glance_remaining_pct(offer) {
        parts.push(format!("{pct}% quota left"));
    }
    parts.join(", ")
}

fn diversion_reason(baseline: &AgentOffer, baseline_load: usize, chosen: &AgentOffer, chosen_load: usize) -> String {
    if baseline.signed_in == Some(false) {
        return format!("{} is signed out", baseline.name);
    }
    if is_spent(baseline) {
        return format!("{} has no quota left", baseline.name);
    }
    if health_tier(baseline) == HealthTier::LowQuota {
        if let Some(pct) = glance_remaining_pct(baseline) {
            return format!("{} is low on quota ({pct}%)", baseline.name);
        }
        return format!("{} is low on quota", baseline.name);
    }
    if chosen_load < baseline_load {
        let word = if baseline_load == 1 { "active session" } else { "active sessions" };
        return format!("{} has {baseline_load} {word}", baseline.name);
    }
    if let (Some(chosen_pct), Some(base_pct)) = (glance_remaining_pct(chosen), glance_remaining_pct(baseline))
        && chosen_pct > base_pct
    {
        return format!("{chosen_pct}% quota left vs {} at {base_pct}%", baseline.name);
    }
    describe_chosen(chosen, chosen_load)
}

/// Resource-aware provider selection for `AGENT_AUTO` and `start_session(agent: "auto")`.
///
/// Ranks enabled installed agents by:
/// 1. Health tier (`Healthy` > `LowQuota` > `Unavailable`)
/// 2. Active session load on this host (ascending)
/// 3. Coarse quota headroom bucket (higher headroom first, no 1% jitter)
/// 4. Confirmed sign-in over unknown
/// 5. Explicit `failover_order` preference
/// 6. Catalog order
pub(crate) fn choose_auto_agent(
    offers: &[AgentOffer],
    failover_order: &[String],
    active_load: &HashMap<String, usize>,
) -> Option<AgentRoute> {
    let enabled: Vec<(usize, &AgentOffer)> =
        offers.iter().enumerate().filter(|(_, offer)| offer.found && !offer.disabled).collect();
    if enabled.is_empty() {
        return None;
    }
    let baseline = enabled
        .iter()
        .copied()
        .min_by_key(|(idx, offer)| (order_rank(&offer.id, failover_order), *idx))
        .map(|(_, offer)| offer)?;
    let (_, chosen) = enabled.iter().copied().min_by_key(|(idx, offer)| {
        let load = agent_active_load(&offer.id, &offer.name, active_load);
        let pct = glance_remaining_pct(offer);
        (
            health_tier(offer),
            load,
            headroom_bucket(pct),
            signed_in_rank(offer.signed_in),
            order_rank(&offer.id, failover_order),
            *idx,
        )
    })?;

    // Never divert away from `baseline` to an unavailable (spent or signed-out) alternative.
    let chosen = if health_tier(chosen) == HealthTier::Unavailable { baseline } else { chosen };
    let chosen_load = agent_active_load(&chosen.id, &chosen.name, active_load);
    if chosen.id == baseline.id {
        return Some(AgentRoute {
            id: chosen.id.clone(),
            name: chosen.name.clone(),
            diverted_from: None,
            degraded_baseline: false,
            reason: Some(describe_chosen(chosen, chosen_load)),
        });
    }
    let base_load = agent_active_load(&baseline.id, &baseline.name, active_load);
    let reason = diversion_reason(baseline, base_load, chosen, chosen_load);
    let degraded_baseline = health_tier(baseline) != HealthTier::Healthy;
    Some(AgentRoute {
        id: chosen.id.clone(),
        name: chosen.name.clone(),
        diverted_from: Some(baseline.name.clone()),
        degraded_baseline,
        reason: Some(reason),
    })
}

/// Picks the next healthy agent for automatic failover (on runtime failure/limit OR pre-launch
/// diversion when a pinned default is already spent or signed out).
///
/// When `failover_order` is non-empty, restricts strictly to agents listed in `failover_order`
/// (preserving explicit exclusions), preferring `Healthy` over `LowQuota` while keeping the user's
/// order within each tier. When `failover_order` is empty, ranks all eligible agents by health
/// tier, lowest active load, quota headroom, sign-in confirmation, and catalog order.
pub(crate) fn choose_failover(
    offers: &[AgentOffer],
    failover_order: &[String],
    failed_choice: &str,
    failed_name: &str,
    tried: &HashSet<String>,
    active_load: &HashMap<String, usize>,
) -> Option<(String, String)> {
    let eligible = |offer: &AgentOffer| {
        offer.found
            && !offer.disabled
            && offer.id != failed_choice
            && offer.name != failed_name
            && !tried.contains(&offer.id)
            && !tried.contains(&offer.name)
            && health_tier(offer) != HealthTier::Unavailable
    };
    if !failover_order.is_empty() {
        return offers
            .iter()
            .filter(|offer| eligible(offer) && failover_order.iter().any(|id| id == &offer.id))
            .min_by_key(|offer| {
                (
                    health_tier(offer),
                    order_rank(&offer.id, failover_order),
                    agent_active_load(&offer.id, &offer.name, active_load),
                    headroom_bucket(glance_remaining_pct(offer)),
                )
            })
            .map(|offer| (offer.id.clone(), offer.name.clone()));
    }
    offers
        .iter()
        .enumerate()
        .filter(|(_, offer)| eligible(offer))
        .min_by_key(|(idx, offer)| {
            (
                health_tier(offer),
                agent_active_load(&offer.id, &offer.name, active_load),
                headroom_bucket(glance_remaining_pct(offer)),
                signed_in_rank(offer.signed_in),
                *idx,
            )
        })
        .map(|(_, offer)| (offer.id.clone(), offer.name.clone()))
}

/// Unified host-level provider routing used for new local sessions, delegated errands without an
/// explicit concrete provider, and `list_agents` recommendations.
pub(crate) fn choose_for_host(
    settings: &HostSettings,
    active_load: &HashMap<String, usize>,
    force_auto: bool,
) -> Option<AgentRoute> {
    if force_auto || settings.agent.is_empty() || settings.agent == AGENT_AUTO {
        return choose_auto_agent(&settings.agents, &settings.failover_order, active_load);
    }
    let pinned =
        settings.agents.iter().find(|a| a.id == settings.agent || a.name.eq_ignore_ascii_case(&settings.agent))?;
    if !pinned.found || pinned.disabled {
        return None;
    }

    // Only divert a pinned default on hard unavailability (signed out or spent) when auto_failover
    // is enabled; never silently switch a healthy pinned default for load or moderate quota.
    if settings.auto_failover
        && health_tier(pinned) == HealthTier::Unavailable
        && let Some((next_id, next_name)) = choose_failover(
            &settings.agents,
            &settings.failover_order,
            &pinned.id,
            &pinned.name,
            &HashSet::new(),
            active_load,
        )
    {
        let why = if pinned.signed_in == Some(false) {
            format!("{} is signed out", pinned.name)
        } else {
            format!("{} has no quota left", pinned.name)
        };
        return Some(AgentRoute {
            id: next_id,
            name: next_name,
            diverted_from: Some(pinned.name.clone()),
            degraded_baseline: true,
            reason: Some(why),
        });
    }

    let load = agent_active_load(&pinned.id, &pinned.name, active_load);
    Some(AgentRoute {
        id: pinned.id.clone(),
        name: pinned.name.clone(),
        diverted_from: None,
        degraded_baseline: false,
        reason: Some(describe_chosen(pinned, load)),
    })
}

/// Formats a user-facing timeline note when routing diverted a new session away from an
/// unavailable or low-quota default agent. Quietly returns `None` for routine healthy load
/// balancing so parallel sessions stay uncluttered.
pub(crate) fn diversion_moment(route: &AgentRoute) -> Option<String> {
    if !route.degraded_baseline {
        return None;
    }
    route.diverted_from.as_ref()?;
    match route.reason.as_deref() {
        Some(reason) if !reason.is_empty() => Some(format!("Started with {} ({reason})", route.name)),
        _ => Some(format!("Started with {}", route.name)),
    }
}

fn described_glance_pct(agent: &DescribedAgent) -> Option<u8> {
    let quota = agent.quota.as_ref()?;
    let win = quota
        .glance_window((!agent.default_model.is_empty()).then_some(agent.default_model.as_str()))
        .or_else(|| quota.binding_window())?;
    Some(win.remaining_pct)
}

fn described_health(agent: &DescribedAgent) -> HealthTier {
    if agent.signed_in == Some(false)
        || agent.quota.as_ref().is_some_and(alton_proto::AgentQuota::is_spent)
        || described_glance_pct(agent) == Some(0)
    {
        return HealthTier::Unavailable;
    }
    if described_glance_pct(agent).is_some_and(|pct| pct <= LOW_QUOTA_PCT) {
        return HealthTier::LowQuota;
    }
    HealthTier::Healthy
}

/// Whether `machine` / `system` satisfies a requested capability tag (matched case-insensitively
/// against `machine.capabilities`, plus OS/arch/GPU aliases).
pub(crate) fn machine_matches_capability(machine: &MachineInfo, system: &str, capability: &str) -> bool {
    let want = capability.trim().to_ascii_lowercase();
    if want.is_empty() {
        return true;
    }
    if machine.capabilities.iter().any(|cap| cap.eq_ignore_ascii_case(&want)) {
        return true;
    }
    let os = machine.os_version.to_ascii_lowercase();
    let sys = system.to_ascii_lowercase();
    let arch = machine.arch.to_ascii_lowercase();
    match want.as_str() {
        "macos" | "mac" | "darwin" => os.contains("mac") || sys.contains("mac"),
        "linux" => os.contains("linux") || sys.contains("linux"),
        "windows" | "win" => os.contains("windows") || sys.contains("windows"),
        "arm64" | "aarch64" => arch == "arm64" || arch == "aarch64",
        "x86_64" | "amd64" | "x64" => arch == "x86_64" || arch == "amd64" || arch == "x64",
        "gpu" => !machine.gpus.is_empty(),
        _ => false,
    }
}

pub(crate) fn computer_matches_capability(computer: &Described, capability: &str) -> bool {
    machine_matches_capability(&computer.machine, &computer.system, capability)
}

pub(crate) fn settings_matches_capability(settings: &HostSettings, capability: &str) -> bool {
    machine_matches_capability(&settings.machine, &settings.system, capability)
}

fn best_described_agent<'a>(
    computer: &'a Described,
    requested_agent: Option<&str>,
    load: &HashMap<String, usize>,
) -> Option<&'a DescribedAgent> {
    let trimmed = requested_agent.map(str::trim).filter(|s| !s.is_empty());
    let explicit_auto = trimmed.is_some_and(|s| s.eq_ignore_ascii_case(AGENT_AUTO));
    if let Some(wanted) = trimmed.filter(|_| !explicit_auto) {
        return computer.agent_details.iter().find(|a| {
            (a.id == wanted || a.name.eq_ignore_ascii_case(wanted)) && described_health(a) != HealthTier::Unavailable
        });
    }
    let host_auto = computer.config.as_ref().is_none_or(|c| c.auto_agent);
    if !explicit_auto
        && !host_auto
        && let Some(pinned) = computer.agent_details.iter().find(|a| a.usual)
    {
        if described_health(pinned) != HealthTier::Unavailable {
            return Some(pinned);
        }
        if !computer.config.as_ref().is_some_and(|c| c.auto_failover) {
            return None;
        }
    }
    computer
        .agent_details
        .iter()
        .enumerate()
        .filter(|(_, a)| described_health(a) != HealthTier::Unavailable)
        .min_by_key(|(idx, a)| {
            (
                described_health(a),
                agent_active_load(&a.id, &a.name, load),
                headroom_bucket(described_glance_pct(a)),
                signed_in_rank(a.signed_in),
                !a.usual,
                *idx,
            )
        })
        .map(|(_, a)| a)
}

fn normalize_path_key(path: &str, case_insensitive: bool) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    while normalized.len() > 1 && normalized.ends_with('/') {
        normalized.pop();
    }
    if let Some(rest) = normalized.strip_prefix("/private/var/") {
        normalized = format!("/var/{rest}");
    } else if normalized == "/private/var" {
        normalized = "/var".to_owned();
    }
    if case_insensitive { normalized.to_ascii_lowercase() } else { normalized }
}

fn computer_has_folders(computer: &Described, folders: &[String]) -> bool {
    if folders.is_empty() {
        return true;
    }
    let case_insensitive =
        computer_matches_capability(computer, "windows") || computer_matches_capability(computer, "macos");
    folders.iter().all(|folder| {
        let trimmed = folder.trim();
        if trimmed.is_empty() {
            return true;
        }
        // On this computer (`here`), check the actual local filesystem first so Alton worktrees
        // (`~/.alton/worktrees/wN/<repo>`), symlinks, and unindexed local folders work directly.
        if computer.here && std::path::Path::new(trimmed).is_dir() {
            return true;
        }
        let want = normalize_path_key(trimmed, case_insensitive);
        computer.projects.iter().any(|project| {
            let root = normalize_path_key(&project.path, case_insensitive);
            !root.is_empty() && (want == root || want.starts_with(&format!("{root}/")))
        })
    })
}

fn active_workload(computer: &Described) -> usize {
    let sessions = computer
        .sessions
        .iter()
        .filter(|s| {
            !s.archived
                && !s.settled
                && (matches!(s.state, SessionState::Running | SessionState::Waiting) || s.retrying())
        })
        .count();
    sessions + computer.jobs.len()
}

/// Picks the best online computer for `computer: "auto"` or capability-targeted errands.
pub(crate) fn rank_computers(
    computers: &[Described],
    capability: Option<&str>,
    requested_agent: Option<&str>,
    folders: &[String],
) -> Result<ComputerRoute> {
    let cap = capability.map(str::trim).filter(|s| !s.is_empty());
    let mut cap_matches_offline = Vec::new();
    let mut folder_mismatch = Vec::new();
    let mut unhealthy = Vec::new();
    let mut candidates = Vec::new();

    for (idx, computer) in computers.iter().enumerate() {
        if let Some(cap) = cap
            && !computer_matches_capability(computer, cap)
        {
            continue;
        }
        if computer.unreached.is_some() {
            cap_matches_offline.push(computer.name.clone());
            continue;
        }
        if !computer_has_folders(computer, folders) {
            folder_mismatch.push(computer.name.clone());
            continue;
        }
        let load = active_load_from_sessions(&computer.sessions);
        // When a computer reports no built-in agent_details (e.g. a custom/scripted agent host)
        // and no concrete provider was requested, still treat it as eligible.
        let (tier, bucket, agent_note) = if computer.agent_details.is_empty()
            && requested_agent.is_none_or(|a| a.trim().is_empty() || a.eq_ignore_ascii_case(AGENT_AUTO))
        {
            (HealthTier::Healthy, 1u8, String::new())
        } else if let Some(best) = best_described_agent(computer, requested_agent, &load) {
            let pct = described_glance_pct(best);
            let note = match pct {
                Some(p) => format!("{} at {p}%", best.name),
                None => best.name.clone(),
            };
            (described_health(best), headroom_bucket(pct), note)
        } else {
            unhealthy.push(computer.name.clone());
            continue;
        };
        let workload = active_workload(computer);
        let auto_allow = computer.config.as_ref().is_some_and(|c| c.auto_allow);
        candidates.push((tier, workload, bucket, !computer.here, !auto_allow, idx, computer, agent_note, load));
    }

    candidates.sort_by_key(|(tier, workload, bucket, not_here, not_auto, idx, _, _, _)| {
        (*tier, *workload, *bucket, *not_here, *not_auto, *idx)
    });

    if let Some((_, workload, _, _, _, _, chosen, agent_note, load)) = candidates.first() {
        let mut parts = Vec::new();
        if let Some(cap) = cap {
            parts.push(cap.to_owned());
        }
        if *workload == 0 {
            parts.push("idle".to_owned());
        } else {
            parts.push(format!("{workload} active"));
        }
        if !agent_note.is_empty() {
            parts.push(agent_note.clone());
        }
        return Ok(ComputerRoute {
            name: chosen.name.clone(),
            here: chosen.here,
            reason: parts.join(", "),
            active_load: load.clone(),
        });
    }

    let mut details = Vec::new();
    if !cap_matches_offline.is_empty() {
        details.push(format!("Offline matches: {}.", cap_matches_offline.join(", ")));
    }
    if !folder_mismatch.is_empty() {
        details.push(format!(
            "Folders are machine-specific and did not match registered projects on: {}.",
            folder_mismatch.join(", ")
        ));
    }
    if !unhealthy.is_empty() {
        details.push(format!("No healthy matching provider on: {}.", unhealthy.join(", ")));
    }
    let why = match cap {
        Some(cap) => format!("No online computer can run capability `{cap}` right now."),
        None => "No online computer is available to run this session right now.".to_owned(),
    };
    if details.is_empty() { bail!("{why}") } else { bail!("{why} {}", details.join(" ")) }
}

/// Concise per-computer auto-route hint for `list_computers`.
/// Returns `(host_is_auto, hint)` where `host_is_auto == false` indicates the host currently has a
/// pinned default and the hint requires passing `agent: "auto"`.
pub(crate) fn computer_auto_route_hint(computer: &Described) -> Option<(bool, String)> {
    if computer.unreached.is_some() || computer.agent_details.len() < 2 {
        return None;
    }
    let load = active_load_from_sessions(&computer.sessions);
    let best = best_described_agent(computer, Some(AGENT_AUTO), &load)?;
    let host_auto = computer.config.as_ref().is_none_or(|c| c.auto_agent);
    if !host_auto && best.usual {
        return None;
    }
    let active = agent_active_load(&best.id, &best.name, &load);
    let mut parts = Vec::new();
    if active == 0 {
        parts.push("idle".to_owned());
    } else if active == 1 {
        parts.push("1 active".to_owned());
    } else {
        parts.push(format!("{active} active"));
    }
    if let Some(pct) = described_glance_pct(best) {
        parts.push(format!("{pct}% quota left"));
    }
    Some((host_auto, format!("{} ({})", best.name, parts.join(", "))))
}

struct RankedFleetComputer<'a> {
    tier: HealthTier,
    workload: usize,
    bucket: u8,
    not_here: bool,
    idx: usize,
    computer: &'a Described,
    note: Option<String>,
}

/// Ranks online computers into a one-line readiness summary for multi-computer `list_computers`.
pub(crate) fn fleet_routing_summary(computers: &[Described]) -> Option<String> {
    let online: Vec<&Described> = computers.iter().filter(|c| c.unreached.is_none()).collect();
    if online.len() < 2 {
        return None;
    }
    let mut ranked: Vec<RankedFleetComputer<'_>> = online
        .iter()
        .enumerate()
        .map(|(idx, computer)| {
            let load = active_load_from_sessions(&computer.sessions);
            let best = best_described_agent(computer, None, &load);
            let (tier, bucket, note) = match best {
                Some(agent) => {
                    let pct = described_glance_pct(agent);
                    let desc = match pct {
                        Some(p) => format!("{} {p}%", agent.name),
                        None => agent.name.clone(),
                    };
                    (described_health(agent), headroom_bucket(pct), Some(desc))
                }
                None if computer.agent_details.is_empty() => (HealthTier::Healthy, 1, None),
                None => (HealthTier::Unavailable, 3, Some("no healthy provider".to_owned())),
            };
            RankedFleetComputer {
                tier,
                workload: active_workload(computer),
                bucket,
                not_here: !computer.here,
                idx,
                computer,
                note,
            }
        })
        .collect();
    ranked.sort_by_key(|c| (c.tier, c.workload, c.bucket, c.not_here, c.idx));
    let items: Vec<String> = ranked
        .into_iter()
        .map(|entry| {
            let load_text = if entry.workload == 0 { "idle".to_owned() } else { format!("{} active", entry.workload) };
            match entry.note {
                Some(note) => format!("{} ({load_text}, {note})", entry.computer.name),
                None => format!("{} ({load_text})", entry.computer.name),
            }
        })
        .collect();
    Some(format!("Routing order (best available first): {}", items.join(" > ")))
}

#[cfg(test)]
mod tests {
    use alton_proto::{AgentQuota, DescribedConfig, MachineInfo, Project, ProjectId, QuotaWindow};

    use super::*;

    fn offer(id: &str, name: &str, signed_in: Option<bool>, remaining_pct: Option<u8>) -> AgentOffer {
        AgentOffer {
            id: id.into(),
            name: name.into(),
            found: true,
            signed_in,
            quota: remaining_pct.map(|pct| AgentQuota {
                spent: pct == 0,
                windows: vec![QuotaWindow {
                    id: "5h".into(),
                    label: "5h".into(),
                    remaining_pct: pct,
                    window_mins: 300,
                    ..QuotaWindow::default()
                }],
                ..AgentQuota::default()
            }),
            ..AgentOffer::default()
        }
    }

    fn described_computer(
        name: &str,
        here: bool,
        caps: &[&str],
        active_sessions: usize,
        agents: Vec<DescribedAgent>,
        projects: &[&str],
    ) -> Described {
        let sessions = (0..active_sessions)
            .map(|i| SessionSummary {
                id: alton_proto::SessionId(format!("w{i}")),
                title: String::new(),
                asked: None,
                projects: Vec::new(),
                state: SessionState::Running,
                says: String::new(),
                updated_ms: 0,
                settled: false,
                next: None,
                request: None,
                changes: None,
                handed: None,
                attached: None,
                chosen: Vec::new(),
                held: Vec::new(),
                agent: agents.first().map(|a| a.name.clone()).unwrap_or_default(),
                agents: Vec::new(),
                since_ms: 0,
                turns: 1,
                archived: false,
                created_ms: 0,
                tasks: Vec::new(),
                ci: None,
                forks: false,
                worktree_branch: None,
                claims: Vec::new(),
                links: Vec::new(),
                plugin_links: Vec::new(),
                pr_watch: None,
                paused: None,
                from: None,
                role: None,
                pinned: false,
                context_usage: None,
                draft: None,
                recovery: None,
                project_paths: Vec::new(),
            })
            .collect();
        Described {
            name: name.into(),
            here,
            machine: MachineInfo {
                os_version: if caps.contains(&"ios-sim") { "macOS 15".into() } else { "Linux".into() },
                arch: "arm64".into(),
                capabilities: caps.iter().map(|s| (*s).to_owned()).collect(),
                ..MachineInfo::default()
            },
            config: Some(DescribedConfig { auto_allow: true, auto_agent: true, ..DescribedConfig::default() }),
            agent_details: agents,
            sessions,
            projects: projects
                .iter()
                .enumerate()
                .map(|(i, p)| Project {
                    id: ProjectId(format!("p{}", i + 1)),
                    name: p.rsplit('/').next().unwrap_or(p).to_owned(),
                    path: (*p).to_owned(),
                    repository: true,
                    branch: None,
                    github: false,
                    goals: Vec::new(),
                    github_repo: None,
                    added_ms: 0,
                })
                .collect(),
            ..Described::default()
        }
    }

    fn described_agent(id: &str, name: &str, signed_in: Option<bool>, remaining_pct: Option<u8>) -> DescribedAgent {
        DescribedAgent {
            id: id.into(),
            name: name.into(),
            usual: false,
            signed_in,
            default_model: String::new(),
            quota: remaining_pct.map(|pct| AgentQuota {
                spent: pct == 0,
                windows: vec![QuotaWindow {
                    id: "5h".into(),
                    label: "5h".into(),
                    remaining_pct: pct,
                    window_mins: 300,
                    ..QuotaWindow::default()
                }],
                ..AgentQuota::default()
            }),
            options: Vec::new(),
        }
    }

    #[test]
    fn steady_default_skips_signed_out_spent_and_low_quota() {
        let offers = vec![
            offer("claude", "Claude Code", Some(false), Some(90)),
            offer("codex", "Codex", Some(true), Some(0)),
            offer("gemini", "Gemini", Some(true), Some(10)),
            offer("opencode", "OpenCode", Some(true), Some(70)),
        ];
        assert_eq!(pick_steady_default(&offers, &[]).unwrap().id, "opencode");

        // When only low-quota exists, prefer low-quota over spent/signed-out.
        let degraded =
            vec![offer("claude", "Claude Code", Some(true), Some(0)), offer("gemini", "Gemini", Some(true), Some(12))];
        assert_eq!(pick_steady_default(&degraded, &[]).unwrap().id, "gemini");
    }

    #[test]
    fn auto_routing_avoids_spent_low_quota_and_balances_active_load() {
        let offers =
            vec![offer("claude", "Claude Code", Some(true), Some(85)), offer("codex", "Codex", Some(true), Some(80))];
        // Both healthy & ample (>=75%) & idle -> stays with first (no 5% jitter).
        let idle = HashMap::new();
        let first = choose_auto_agent(&offers, &[], &idle).unwrap();
        assert_eq!(first.id, "claude");
        assert!(first.diverted_from.is_none());

        // When Claude has 1 active session and Codex is idle -> balances onto Codex.
        let mut busy = HashMap::new();
        busy.insert("claude code".into(), 1);
        let balanced = choose_auto_agent(&offers, &[], &busy).unwrap();
        assert_eq!(balanced.id, "codex");
        assert_eq!(balanced.diverted_from.as_deref(), Some("Claude Code"));
        assert!(!balanced.degraded_baseline);
        assert!(diversion_moment(&balanced).is_none());
        assert!(balanced.reason.as_deref().unwrap().contains("1 active session"));

        // When Claude has 20% headroom and Codex has 90% -> prefers Codex.
        let lopsided =
            vec![offer("claude", "Claude Code", Some(true), Some(20)), offer("codex", "Codex", Some(true), Some(90))];
        let roomy = choose_auto_agent(&lopsided, &[], &idle).unwrap();
        assert_eq!(roomy.id, "codex");
        assert_eq!(roomy.diverted_from.as_deref(), Some("Claude Code"));
    }

    #[test]
    fn pinned_default_only_diverts_when_unavailable_and_auto_failover_enabled() {
        let mut settings = HostSettings {
            agent: "claude".into(),
            auto_failover: false,
            agents: vec![
                offer("claude", "Claude Code", Some(true), Some(0)),
                offer("codex", "Codex", Some(true), Some(85)),
            ],
            ..HostSettings::default()
        };
        let idle = HashMap::new();
        // With auto_failover off, pinned default stays pinned.
        let stayed = choose_for_host(&settings, &idle, false).unwrap();
        assert_eq!(stayed.id, "claude");
        assert!(stayed.diverted_from.is_none());

        // With auto_failover on and pinned default spent, diverts immediately to Codex.
        settings.auto_failover = true;
        let diverted = choose_for_host(&settings, &idle, false).unwrap();
        assert_eq!(diverted.id, "codex");
        assert_eq!(diverted.diverted_from.as_deref(), Some("Claude Code"));
        assert_eq!(diversion_moment(&diverted).as_deref(), Some("Started with Codex (Claude Code has no quota left)"));

        // Healthy pinned default is NEVER silently diverted just because another provider is idle.
        settings.agents[0].quota.as_mut().unwrap().spent = false;
        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 40;
        let mut busy = HashMap::new();
        busy.insert("claude code".into(), 3);
        let respected = choose_for_host(&settings, &busy, false).unwrap();
        assert_eq!(respected.id, "claude");
        assert!(respected.diverted_from.is_none());

        // Pinned but uninstalled agent must never silently fall back to another installed agent.
        settings.agent = "absent-acp".into();
        assert!(choose_for_host(&settings, &idle, false).is_none());
    }

    #[test]
    fn failover_prefers_healthy_over_low_quota_and_respects_explicit_exclusions() {
        let offers = vec![
            offer("claude", "Claude Code", Some(true), Some(0)),
            offer("gemini", "Gemini", Some(true), Some(8)),
            offer("codex", "Codex", Some(true), Some(80)),
        ];
        let idle = HashMap::new();
        // No explicit failover_order: picks healthy Codex over low-quota Gemini.
        assert_eq!(choose_failover(&offers, &[], "claude", "Claude Code", &HashSet::new(), &idle).unwrap().0, "codex");
        // Explicit failover_order with both: prefers healthy Codex over low-quota Gemini.
        let order = vec!["claude".into(), "gemini".into(), "codex".into()];
        assert_eq!(
            choose_failover(&offers, &order, "claude", "Claude Code", &HashSet::new(), &idle).unwrap().0,
            "codex"
        );
        // Explicit failover_order excluding Codex: falls back to Gemini (only included option).
        let narrow = vec!["claude".into(), "gemini".into()];
        assert_eq!(
            choose_failover(&offers, &narrow, "claude", "Claude Code", &HashSet::new(), &idle).unwrap().0,
            "gemini"
        );
    }

    #[test]
    fn computer_routing_filters_by_capability_prefers_idle_and_reports_offline_matches() {
        let mac = described_computer(
            "MacBook",
            true,
            &["metal", "ios-sim", "docker"],
            2,
            vec![described_agent("claude", "Claude Code", Some(true), Some(80))],
            &["/Users/me/Alton"],
        );
        let linux = described_computer(
            "GPU Box",
            false,
            &["cuda", "docker"],
            0,
            vec![described_agent("codex", "Codex", Some(true), Some(90))],
            &["/home/me/ml"],
        );
        let route = rank_computers(&[mac.clone(), linux.clone()], Some("docker"), None, &[]).unwrap();
        assert_eq!(route.name, "GPU Box");
        assert!(!route.here);

        let ios = rank_computers(&[mac.clone(), linux.clone()], Some("ios-sim"), None, &[]).unwrap();
        assert_eq!(ios.name, "MacBook");
        assert!(ios.here);

        let mut offline_gpu = linux;
        offline_gpu.unreached = Some("Asleep".into());
        let err = rank_computers(&[mac, offline_gpu], Some("cuda"), None, &[]).unwrap_err().to_string();
        assert!(err.contains("GPU Box") && err.contains("Offline"), "{err}");
    }

    #[test]
    fn computer_routing_accepts_local_unindexed_dirs_and_respects_pinned_host_defaults() {
        let temp_dir = std::env::temp_dir().join(format!("alton-routing-wt-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&temp_dir);
        let wt_str = temp_dir.to_string_lossy().into_owned();

        let mut claude = described_agent("claude", "Claude Code", Some(true), Some(20));
        claude.usual = true;
        let codex = described_agent("codex", "Codex", Some(true), Some(95));

        let mut pinned_mac = described_computer("MacBook", true, &["metal"], 0, vec![claude, codex], &[]);
        pinned_mac.config = Some(DescribedConfig {
            auto_allow: true,
            auto_agent: false,
            auto_failover: false,
            ..DescribedConfig::default()
        });

        // Unindexed local directory (like ~/.alton/worktrees/wN/<repo>) succeeds on `here`.
        let local_route = rank_computers(std::slice::from_ref(&pinned_mac), None, None, &[wt_str]).unwrap();
        assert_eq!(local_route.name, "MacBook");
        // With `requested_agent: None` on a pinned-default host, scores the pinned default (Claude at 20%).
        assert!(local_route.reason.contains("Claude Code at 20%"), "{}", local_route.reason);
        // With `requested_agent: Some("auto")`, scores the best auto candidate (Codex at 95%).
        let auto_route = rank_computers(std::slice::from_ref(&pinned_mac), None, Some("auto"), &[]).unwrap();
        assert!(auto_route.reason.contains("Codex at 95%"), "{}", auto_route.reason);

        // `computer_auto_route_hint` flags `host_is_auto == false` when pinned default differs from best auto.
        let (is_auto, hint) = computer_auto_route_hint(&pinned_mac).unwrap();
        assert!(!is_auto);
        assert!(hint.contains("Codex"), "{hint}");

        // `/private/var` <-> `/var` and case-insensitive paths match on remote macOS/Windows peers.
        let mut remote_mac = described_computer(
            "RemoteMac",
            false,
            &["metal"],
            0,
            vec![described_agent("codex", "Codex", Some(true), Some(90))],
            &["/var/folders/ab/Repo"],
        );
        remote_mac.system = "macOS".into();
        let matched = rank_computers(&[remote_mac], None, None, &["/private/var/folders/ab/repo/sub".into()]).unwrap();
        assert_eq!(matched.name, "RemoteMac");

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn retry_backoff_sessions_count_toward_agent_and_computer_active_load() {
        let mut busy_computer = described_computer(
            "RetryingBox",
            true,
            &["metal"],
            1,
            vec![described_agent("quill", "Quill", Some(true), Some(90))],
            &[],
        );
        busy_computer.sessions[0].agent = "Quill".into();
        busy_computer.sessions[0].state = SessionState::Stopped;
        busy_computer.sessions[0].recovery = Some(alton_proto::Recovery {
            turn: 1,
            attempts: 1,
            limit: 2,
            why: "Rate limited".into(),
            retry_ms: 60_000,
            given_up: false,
        });
        assert!(busy_computer.sessions[0].retrying());
        let load = active_load_from_sessions(&busy_computer.sessions);
        assert_eq!(agent_active_load("quill", "Quill", &load), 1);

        let idle_computer = described_computer(
            "IdleBox",
            false,
            &["metal"],
            0,
            vec![described_agent("quill", "Quill", Some(true), Some(90))],
            &[],
        );
        let picked = rank_computers(&[busy_computer, idle_computer], None, Some("auto"), &[]).unwrap();
        assert_eq!(picked.name, "IdleBox");
    }
}
