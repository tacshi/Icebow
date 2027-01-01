//! Resource-aware agent and computer routing based on live observed host signals:
//! provider sign-in state, quota headroom, active session concurrency, explicit failover
//! preferences, and paired-computer hardware capabilities and workload.

use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
pub(crate) use icebow_proto::routing::{HealthTier, LOW_QUOTA_PCT};
use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentOffer, AgentTeamAccess, Described, DescribedAgent, HostSettings, MachineInfo,
    MachineResources, MemoryPressure, SessionState, SessionSummary, find_provider,
    routing::{
        active_session_load, agent_active_load as shared_agent_active_load, agent_health_tier,
        glance_remaining_pct as shared_glance_remaining_pct, is_offer_spent, quota_headroom_bucket, signed_in_rank,
    },
};

/// Coarse live host resource pressure tier used by `computer: "auto"` routing and `list_computers`
/// so routing avoids flapping on small utilization ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ResourcePressure {
    Comfortable,
    Busy,
    Constrained,
    Critical,
}

impl ResourcePressure {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Comfortable => "comfortable",
            Self::Busy => "busy",
            Self::Constrained => "constrained",
            Self::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ResourceAssessment {
    pub(crate) pressure: ResourcePressure,
    pub(crate) reason: Option<String>,
}

const LOW_BATTERY_PCT: u8 = 20;

fn format_short_mb(mb: u64) -> String {
    if mb >= 10_240 {
        format!("{} GB", (mb + 512) / 1024)
    } else if mb >= 1024 {
        format!("{:.1} GB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MB")
    }
}

fn wants_gpu_capability(capability: Option<&str>) -> bool {
    capability.is_some_and(|cap| {
        let lower = cap.trim().to_ascii_lowercase();
        lower == "cuda" || lower == "gpu"
    })
}

/// Evaluates coarse live resource pressure for a computer.
///
/// Missing telemetry (`resources: None`, e.g. from older peers) returns `Comfortable` so
/// mixed-version fleets degrade gracefully without penalizing older hosts.
pub(crate) fn assess_resource_pressure(
    machine: &MachineInfo,
    resources: Option<&MachineResources>,
    wants_gpu: bool,
) -> ResourceAssessment {
    let Some(res) = resources else {
        return ResourceAssessment { pressure: ResourcePressure::Comfortable, reason: None };
    };
    let mut pressure = ResourcePressure::Comfortable;
    let mut reason: Option<String> = None;
    let mut elevate = |tier: ResourcePressure, why: String| {
        if tier > pressure {
            pressure = tier;
            reason = Some(why);
        }
    };

    // 1. OS-reported memory pressure (e.g. macOS kernel level)
    match res.memory_pressure {
        Some(MemoryPressure::Critical) => elevate(ResourcePressure::Critical, "memory pressure critical".to_owned()),
        Some(MemoryPressure::Warn) => elevate(ResourcePressure::Constrained, "memory pressure".to_owned()),
        _ => {}
    }

    // 2. Available RAM
    if let Some(avail_mb) = res.memory_avail_mb {
        let avail_pct = avail_mb.saturating_mul(100).checked_div(machine.memory_mb).map(|p| p.min(100));
        if avail_mb < 1024 || (avail_mb < 2048 && avail_pct.is_some_and(|p| p < 10)) {
            elevate(ResourcePressure::Critical, format!("low RAM ({} free)", format_short_mb(avail_mb)));
        } else if avail_mb < 4096 && avail_pct.is_none_or(|p| p < 20) {
            elevate(ResourcePressure::Constrained, format!("low RAM ({} free)", format_short_mb(avail_mb)));
        } else if avail_mb < 8192 && avail_pct.is_some_and(|p| p < 35) {
            elevate(ResourcePressure::Busy, format!("RAM tight ({} free)", format_short_mb(avail_mb)));
        }
    }

    // 3. Free disk space
    if let Some(disk_mb) = res.disk_avail_mb {
        if disk_mb < 2048 {
            elevate(ResourcePressure::Critical, format!("disk nearly full ({} free)", format_short_mb(disk_mb)));
        } else if disk_mb < 10_240 {
            elevate(ResourcePressure::Constrained, format!("low disk ({} free)", format_short_mb(disk_mb)));
        }
    }

    // 4. CPU utilization / normalized 1m load average
    let load_ratio_pct = match (res.load_avg_1m_x100, machine.cores) {
        (Some(load_x100), cores) if cores > 0 => Some(load_x100 / cores),
        _ => None,
    };
    if res.cpu_used_pct.is_some_and(|p| p >= 85) {
        elevate(ResourcePressure::Constrained, format!("CPU {}%", res.cpu_used_pct.unwrap_or(0)));
    } else if load_ratio_pct.is_some_and(|r| r >= 125) {
        let load = res.load_avg_1m_x100.unwrap_or(0) as f64 / 100.0;
        elevate(ResourcePressure::Constrained, format!("high load ({load:.1}/{})", machine.cores));
    } else if res.cpu_used_pct.is_some_and(|p| p >= 55) {
        elevate(ResourcePressure::Busy, format!("CPU {}%", res.cpu_used_pct.unwrap_or(0)));
    } else if load_ratio_pct.is_some_and(|r| r >= 75) {
        let load = res.load_avg_1m_x100.unwrap_or(0) as f64 / 100.0;
        elevate(ResourcePressure::Busy, format!("busy load ({load:.1}/{})", machine.cores));
    }

    // 5. Battery (demote only when unplugged AND low battery)
    if res.on_battery == Some(true)
        && let Some(pct) = res.battery_pct
        && pct <= LOW_BATTERY_PCT
    {
        elevate(ResourcePressure::Constrained, format!("low battery ({pct}%)"));
    }

    // 6. Discrete GPU utilization (considered when the caller requested GPU/CUDA)
    if wants_gpu && !res.gpus.is_empty() {
        let best_gpu_pressure = res
            .gpus
            .iter()
            .map(|gpu| {
                let vram_free_pct = gpu
                    .vram_free_mb
                    .zip(gpu.vram_total_mb)
                    .and_then(|(free, total)| free.saturating_mul(100).checked_div(total))
                    .map(|p| p.min(100));
                if gpu.vram_free_mb.is_some_and(|f| f < 512) || vram_free_pct.is_some_and(|p| p < 10) {
                    (ResourcePressure::Critical, "GPU VRAM full".to_owned())
                } else if gpu.util_pct.is_some_and(|u| u >= 85) || vram_free_pct.is_some_and(|p| p < 20) {
                    (ResourcePressure::Constrained, "GPU busy".to_owned())
                } else if gpu.util_pct.is_some_and(|u| u >= 55) {
                    (ResourcePressure::Busy, "GPU active".to_owned())
                } else {
                    (ResourcePressure::Comfortable, String::new())
                }
            })
            .min_by_key(|(p, _)| *p);
        if let Some((gpu_tier, gpu_why)) = best_gpu_pressure
            && !gpu_why.is_empty()
        {
            elevate(gpu_tier, gpu_why);
        }
    }

    ResourceAssessment { pressure, reason }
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
    active_session_load(sessions).1
}

pub(crate) fn agent_active_load(id: &str, name: &str, load: &HashMap<String, usize>) -> usize {
    shared_agent_active_load(id, name, load)
}

pub(crate) fn glance_remaining_pct(offer: &AgentOffer) -> Option<u8> {
    shared_glance_remaining_pct(offer)
}

pub(crate) fn is_spent(offer: &AgentOffer) -> bool {
    is_offer_spent(offer)
}

pub(crate) fn health_tier(offer: &AgentOffer) -> HealthTier {
    agent_health_tier(offer)
}

/// Coarse quota headroom bucket so routing prefers meaningful headroom differences without
/// jittering on 1-5% quota ticks.
fn headroom_bucket(remaining_pct: Option<u8>) -> u8 {
    quota_headroom_bucket(remaining_pct)
}

fn order_rank(id: &str, failover_order: &[String]) -> usize {
    failover_order.iter().position(|entry| entry == id).unwrap_or(usize::MAX)
}

/// Steady-state default agent for `AGENT_AUTO` (used for display and probing). Avoids signed-out,
/// spent, low-quota, and non-auto (`Ask` / `ManualOnly`) providers when an allowed healthy one
/// exists, falling back to any enabled provider only if none is allowed for automatic routing.
pub(crate) fn pick_steady_default<'a>(offers: &'a [AgentOffer], failover_order: &[String]) -> Option<&'a AgentOffer> {
    let pick_from = |only_auto: bool| {
        offers
            .iter()
            .enumerate()
            .filter(|(_, offer)| offer.found && !offer.disabled && (!only_auto || offer.team_access.allows_auto()))
            .min_by_key(|(idx, offer)| {
                (health_tier(offer), signed_in_rank(offer.signed_in), order_rank(&offer.id, failover_order), *idx)
            })
            .map(|(_, offer)| offer)
    };
    pick_from(true).or_else(|| pick_from(false))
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
    let enabled: Vec<(usize, &AgentOffer)> = offers
        .iter()
        .enumerate()
        .filter(|(_, offer)| offer.found && !offer.disabled && offer.team_access.allows_auto())
        .collect();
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
            && offer.team_access.allows_auto()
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

/// Outcome of routing an agent-started session when no concrete provider was requested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ErrandRoute {
    /// Routed to an installed, enabled provider.
    Chosen(AgentRoute),
    /// Host uses a custom command (`AGENT_CUSTOM`) or has no built-in providers installed; pass
    /// `Saying` through without pinning a built-in provider.
    Passthrough,
    /// Built-in providers are installed and enabled, but every eligible candidate is restricted in
    /// Teams settings (`Ask` or `ManualOnly`).
    AllRestricted,
    /// Target host has no usable provider for a non-team-access reason (e.g. turned-off default).
    Unavailable(String),
}

/// Host-level provider routing for agent-started sessions (`start_session`) and `list_agents`
/// recommendations: respects `AgentTeamAccess`, diverting away from a `ManualOnly` pinned default
/// onto an `Allowed` provider instead of picking it.
pub(crate) fn choose_for_errand(
    settings: &HostSettings,
    active_load: &HashMap<String, usize>,
    force_auto: bool,
) -> Option<AgentRoute> {
    match resolve_errand_route(settings, active_load, force_auto) {
        ErrandRoute::Chosen(route) => Some(route),
        ErrandRoute::Passthrough | ErrandRoute::AllRestricted | ErrandRoute::Unavailable(_) => None,
    }
}

/// Classifies how an agent-started session without an explicit concrete provider should route on
/// `settings`, distinguishing custom-command hosts and turned-off defaults from Teams restrictions.
pub(crate) fn resolve_errand_route(
    settings: &HostSettings,
    active_load: &HashMap<String, usize>,
    force_auto: bool,
) -> ErrandRoute {
    if !force_auto && settings.agent == AGENT_CUSTOM {
        return ErrandRoute::Passthrough;
    }
    let has_enabled = settings.agents.iter().any(|a| a.found && !a.disabled);
    if !has_enabled {
        return ErrandRoute::Passthrough;
    }
    if force_auto || settings.agent.is_empty() || settings.agent == AGENT_AUTO {
        return match choose_auto_agent(&settings.agents, &settings.failover_order, active_load) {
            Some(route) => ErrandRoute::Chosen(route),
            None => ErrandRoute::AllRestricted,
        };
    }
    let Some(pinned) =
        settings.agents.iter().find(|a| a.id == settings.agent || a.name.eq_ignore_ascii_case(&settings.agent))
    else {
        return match choose_auto_agent(&settings.agents, &settings.failover_order, active_load) {
            Some(route) => ErrandRoute::Chosen(route),
            None => ErrandRoute::Unavailable(format!("Default agent `{}` is not installed.", settings.agent)),
        };
    };
    if !pinned.found || pinned.disabled {
        let why = if !pinned.found { "is not installed" } else { "is turned off" };
        return match choose_auto_agent(&settings.agents, &settings.failover_order, active_load) {
            Some(route) => ErrandRoute::Chosen(route),
            None => ErrandRoute::Unavailable(format!("{} {why}.", pinned.name)),
        };
    }
    if pinned.team_access == AgentTeamAccess::ManualOnly {
        return match choose_auto_agent(&settings.agents, &settings.failover_order, active_load) {
            Some(mut route) => {
                route.diverted_from = Some(pinned.name.clone());
                route.degraded_baseline = true;
                route.reason = Some(format!("{} is manual-only", pinned.name));
                ErrandRoute::Chosen(route)
            }
            None => ErrandRoute::AllRestricted,
        };
    }
    match choose_for_host(settings, active_load, false) {
        Some(route) => ErrandRoute::Chosen(route),
        None => ErrandRoute::Unavailable(format!("{} is not available.", pinned.name)),
    }
}

/// Validates and routes an unattended `icebow.start_session` request arriving from Rex against
/// per-provider `AgentTeamAccess` settings. Returns `Ok(None)` to keep a custom default command.
pub(crate) fn resolve_rex_start_agent(
    settings: &HostSettings,
    active_load: &HashMap<String, usize>,
    requested_agent: Option<&str>,
) -> Result<Option<String>> {
    let explicit = requested_agent.map(str::trim).filter(|s| !s.is_empty());
    let explicit_auto = explicit.is_some_and(|s| s.eq_ignore_ascii_case(AGENT_AUTO));
    if let Some(wanted) = explicit.filter(|_| !explicit_auto) {
        if let Some(offer) = settings.agents.iter().find(|a| a.id == wanted || a.name.eq_ignore_ascii_case(wanted))
            && !offer.team_access.allows_auto()
        {
            bail!("{} is restricted in Teams settings and cannot be started unattended from Rex.", offer.name);
        }
        return Ok(Some(wanted.to_owned()));
    }
    match resolve_errand_route(settings, active_load, explicit_auto) {
        ErrandRoute::Passthrough => Ok(None),
        ErrandRoute::Chosen(route) => {
            if let Some(offer) = settings.agents.iter().find(|a| a.id == route.id)
                && !offer.team_access.allows_auto()
            {
                bail!("{} asks for approval in Teams settings and cannot be started unattended from Rex.", offer.name);
            }
            Ok(Some(route.id))
        }
        ErrandRoute::AllRestricted => bail!(
            "No provider is allowed for unattended team sessions on this computer. Allow a provider in Settings \u{2192} Teams."
        ),
        ErrandRoute::Unavailable(why) => bail!("{why}"),
    }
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
        || agent.quota.as_ref().is_some_and(icebow_proto::AgentQuota::is_spent)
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
        return find_provider(&computer.agent_details, wanted, |a| (&a.id, &a.name)).filter(|a| {
            a.team_access != AgentTeamAccess::ManualOnly && described_health(a) != HealthTier::Unavailable
        });
    }
    let host_auto = computer.config.as_ref().is_none_or(|c| c.auto_agent);
    if !explicit_auto
        && !host_auto
        && let Some(pinned) = computer.agent_details.iter().find(|a| a.usual)
        && pinned.team_access != AgentTeamAccess::ManualOnly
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
        .filter(|(_, a)| a.team_access.allows_auto() && described_health(a) != HealthTier::Unavailable)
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
        // On this computer (`here`), check the actual local filesystem first so Icebow worktrees
        // (`~/.icebow/worktrees/wN/<repo>`), symlinks, and unindexed local folders work directly.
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
#[cfg(test)]
pub(crate) fn rank_computers(
    computers: &[Described],
    capability: Option<&str>,
    requested_agent: Option<&str>,
    folders: &[String],
) -> Result<ComputerRoute> {
    rank_computers_with_in_flight(computers, capability, requested_agent, folders, &HashMap::new())
}

/// Picks the best online computer for `computer: "auto"`, incorporating any in-flight errand
/// dispatches (`computer_key -> count`) so concurrent `start_session(computer: "auto")` calls
/// balance across idle machines before sessions register.
pub(crate) fn rank_computers_with_in_flight(
    computers: &[Described],
    capability: Option<&str>,
    requested_agent: Option<&str>,
    folders: &[String],
    in_flight_by_computer: &HashMap<String, usize>,
) -> Result<ComputerRoute> {
    let cap = capability.map(str::trim).filter(|s| !s.is_empty());
    let wants_gpu = wants_gpu_capability(cap);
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
        let (tier, needs_ask, bucket, agent_note) = if computer.agent_details.is_empty()
            && requested_agent.is_none_or(|a| a.trim().is_empty() || a.eq_ignore_ascii_case(AGENT_AUTO))
        {
            (HealthTier::Healthy, false, 1u8, String::new())
        } else if let Some(best) = best_described_agent(computer, requested_agent, &load) {
            let pct = described_glance_pct(best);
            let note = match pct {
                Some(p) => format!("{} at {p}%", best.name),
                None => best.name.clone(),
            };
            (described_health(best), !best.team_access.allows_auto(), headroom_bucket(pct), note)
        } else {
            unhealthy.push(computer.name.clone());
            continue;
        };
        let key = computer.name.trim().to_ascii_lowercase();
        let in_flight = in_flight_by_computer.get(&key).copied().unwrap_or(0);
        let workload = active_workload(computer) + in_flight;
        let assessment = assess_resource_pressure(&computer.machine, computer.resources.as_ref(), wants_gpu);
        let auto_allow = computer.config.as_ref().is_some_and(|c| c.auto_allow);
        candidates.push((
            tier,
            needs_ask,
            assessment.pressure,
            workload,
            bucket,
            !computer.here,
            !auto_allow,
            idx,
            computer,
            assessment,
            agent_note,
            load,
        ));
    }

    candidates.sort_by_key(|(tier, needs_ask, pressure, workload, bucket, not_here, not_auto, idx, _, _, _, _)| {
        (*tier, *needs_ask, *pressure, *workload, *bucket, *not_here, *not_auto, *idx)
    });

    if let Some((_, _, _, workload, _, _, _, _, chosen, assessment, agent_note, load)) = candidates.first() {
        let mut parts = Vec::new();
        if let Some(cap) = cap {
            parts.push(cap.to_owned());
        }
        if *workload == 0 {
            parts.push("idle".to_owned());
        } else {
            parts.push(format!("{workload} active"));
        }
        if assessment.pressure >= ResourcePressure::Constrained {
            match assessment.reason.as_deref() {
                Some(why) => parts.push(format!("{}: {why}", assessment.pressure.label())),
                None => parts.push(assessment.pressure.label().to_owned()),
            }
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
    Some((host_auto, best.name.clone()))
}

struct RankedFleetComputer<'a> {
    tier: HealthTier,
    needs_ask: bool,
    pressure: ResourcePressure,
    pressure_reason: Option<String>,
    workload: usize,
    bucket: u8,
    not_here: bool,
    idx: usize,
    computer: &'a Described,
    note: Option<String>,
}

/// Ranks online computers into one line for multi-computer `list_computers`: with each, only what its
/// own lines do not show, as a shortage or an agent other than its usual one.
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
            let (tier, needs_ask, bucket, note) = match best {
                Some(agent) => {
                    let unusual = (!agent.usual).then(|| agent.name.clone());
                    let bucket = headroom_bucket(described_glance_pct(agent));
                    (described_health(agent), !agent.team_access.allows_auto(), bucket, unusual)
                }
                None if computer.agent_details.is_empty() => (HealthTier::Healthy, false, 1, None),
                None => (HealthTier::Unavailable, true, 3, Some("no healthy provider".to_owned())),
            };
            let assessment = assess_resource_pressure(&computer.machine, computer.resources.as_ref(), false);
            RankedFleetComputer {
                tier,
                needs_ask,
                pressure: assessment.pressure,
                pressure_reason: assessment.reason,
                workload: active_workload(computer),
                bucket,
                not_here: !computer.here,
                idx,
                computer,
                note,
            }
        })
        .collect();
    ranked.sort_by_key(|c| (c.tier, c.needs_ask, c.pressure, c.workload, c.bucket, c.not_here, c.idx));
    let items: Vec<String> = ranked
        .into_iter()
        .map(|entry| {
            let mut parts = Vec::new();
            if entry.pressure >= ResourcePressure::Constrained {
                match entry.pressure_reason.as_deref() {
                    Some(why) => parts.push(format!("{}: {why}", entry.pressure.label())),
                    None => parts.push(entry.pressure.label().to_owned()),
                }
            }
            if let Some(note) = entry.note {
                parts.push(note);
            }
            let name = &entry.computer.name;
            if parts.is_empty() { name.clone() } else { format!("{name} ({})", parts.join(", ")) }
        })
        .collect();
    Some(format!("Best first: {}", items.join(", ")))
}

#[cfg(test)]
mod tests {
    use icebow_proto::{AgentQuota, DescribedConfig, MachineInfo, Project, ProjectId, QuotaWindow};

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
                id: icebow_proto::SessionId(format!("w{i}")),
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
                moving: None,
                pr_watch: None,
                paused: None,
                from: None,
                role: None,
                team: None,
                pinned: false,
                context_usage: None,
                draft: None,
                recovery: None,
                stall_warning: None,
                prepare_failure: None,
                git_work: None,
                schedule: None,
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
                    github_repo: None,
                    forge: None,
                    forge_host: None,
                    forge_repo: None,
                    added_ms: 0,
                    logo: None,
                    managed: false,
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
            team_access: AgentTeamAccess::Allowed,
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
            &["/Users/me/Icebow"],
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
        let temp_dir = std::env::temp_dir().join(format!("icebow-routing-wt-{}", std::process::id()));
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

        // Unindexed local directory (like ~/.icebow/worktrees/wN/<repo>) succeeds on `here`.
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
        busy_computer.sessions[0].recovery = Some(icebow_proto::Recovery {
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

    #[test]
    fn a_computer_is_picked_for_an_agent_called_by_its_handle() {
        let with = |name: &str, id: &str, agent: &str| {
            let agents = vec![described_agent(id, agent, Some(true), Some(90))];
            described_computer(name, false, &["metal"], 0, agents, &[])
        };
        let computers = [with("QuillBox", "quill", "Quill"), with("ClaudeBox", "claude-agent-acp", "Claude Code")];
        for wanted in ["@claude", "claude", "Claude Code", "claude-agent-acp"] {
            let picked = rank_computers(&computers, None, Some(wanted), &[]).unwrap();
            assert_eq!(picked.name, "ClaudeBox", "{wanted}");
        }
    }

    #[test]
    fn resource_pressure_routing_avoids_saturated_or_low_ram_or_low_battery_hosts() {
        let mut local = described_computer(
            "LocalMac",
            true,
            &["metal"],
            0,
            vec![described_agent("claude", "Claude Code", Some(true), Some(85))],
            &[],
        );
        local.machine.cores = 10;
        local.machine.memory_mb = 16_384;
        local.resources = Some(MachineResources {
            cpu_used_pct: Some(15),
            load_avg_1m_x100: Some(150),
            memory_avail_mb: Some(10_240),
            memory_pressure: Some(MemoryPressure::Normal),
            disk_avail_mb: Some(120_000),
            on_battery: Some(true),
            battery_pct: Some(75),
            ..MachineResources::default()
        });

        let mut remote = described_computer(
            "StudioBox",
            false,
            &["metal"],
            0,
            vec![described_agent("claude", "Claude Code", Some(true), Some(85))],
            &[],
        );
        remote.machine.cores = 24;
        remote.machine.memory_mb = 131_072;
        remote.resources = Some(MachineResources {
            cpu_used_pct: Some(10),
            load_avg_1m_x100: Some(120),
            memory_avail_mb: Some(98_304),
            memory_pressure: Some(MemoryPressure::Normal),
            disk_avail_mb: Some(500_000),
            on_battery: Some(false),
            ..MachineResources::default()
        });

        // Both comfortable and idle (even though local is on healthy 75% battery) -> prefers local.
        let picked = rank_computers(&[local.clone(), remote.clone()], None, Some("auto"), &[]).unwrap();
        assert_eq!(picked.name, "LocalMac");

        // Local drops to low battery (18%) -> routes to StudioBox.
        local.resources.as_mut().unwrap().battery_pct = Some(18);
        let picked = rank_computers(&[local.clone(), remote.clone()], None, Some("auto"), &[]).unwrap();
        assert_eq!(picked.name, "StudioBox");

        // Local plugged back in, but pegged at 92% CPU (0 Icebow sessions) while StudioBox has 1 active session -> StudioBox wins.
        local.resources.as_mut().unwrap().on_battery = Some(false);
        local.resources.as_mut().unwrap().cpu_used_pct = Some(92);
        let mut busy_remote = described_computer(
            "StudioBox",
            false,
            &["metal"],
            1,
            vec![described_agent("claude", "Claude Code", Some(true), Some(85))],
            &[],
        );
        busy_remote.machine = remote.machine.clone();
        busy_remote.resources = remote.resources.clone();
        let picked = rank_computers(&[local.clone(), busy_remote.clone()], None, Some("auto"), &[]).unwrap();
        assert_eq!(picked.name, "StudioBox");

        // Fleet routing summary demotes the constrained host and states why.
        let summary = fleet_routing_summary(&[local, busy_remote]).unwrap();
        assert!(summary.starts_with("Best first: StudioBox"), "{summary}");
        assert!(summary.contains("LocalMac (constrained: CPU 92%"), "{summary}");
    }

    #[test]
    fn gpu_pressure_applies_to_gpu_capability_requests_and_in_flight_balances_concurrent_dispatches() {
        let mut gpu_busy = described_computer(
            "GpuA",
            true,
            &["cuda"],
            0,
            vec![described_agent("codex", "Codex", Some(true), Some(90))],
            &[],
        );
        gpu_busy.machine.cores = 16;
        gpu_busy.machine.memory_mb = 65_536;
        gpu_busy.resources = Some(MachineResources {
            cpu_used_pct: Some(20),
            memory_avail_mb: Some(40_000),
            disk_avail_mb: Some(200_000),
            gpus: vec![icebow_proto::GpuUtilization {
                util_pct: Some(96),
                vram_free_mb: Some(1_000),
                vram_total_mb: Some(24_576),
            }],
            ..MachineResources::default()
        });

        let mut gpu_free = described_computer(
            "GpuB",
            false,
            &["cuda"],
            0,
            vec![described_agent("codex", "Codex", Some(true), Some(90))],
            &[],
        );
        gpu_free.machine.cores = 16;
        gpu_free.machine.memory_mb = 65_536;
        gpu_free.resources = Some(MachineResources {
            cpu_used_pct: Some(20),
            memory_avail_mb: Some(40_000),
            disk_avail_mb: Some(200_000),
            gpus: vec![icebow_proto::GpuUtilization {
                util_pct: Some(5),
                vram_free_mb: Some(22_000),
                vram_total_mb: Some(24_576),
            }],
            ..MachineResources::default()
        });

        // Non-GPU request ignores GPU VRAM fullness -> prefers local GpuA.
        let non_gpu = rank_computers(&[gpu_busy.clone(), gpu_free.clone()], None, Some("auto"), &[]).unwrap();
        assert_eq!(non_gpu.name, "GpuA");

        // CUDA request respects GPU pressure -> picks GpuB.
        let cuda_pick = rank_computers(&[gpu_busy.clone(), gpu_free.clone()], Some("cuda"), Some("auto"), &[]).unwrap();
        assert_eq!(cuda_pick.name, "GpuB");

        // Concurrent in-flight dispatch on GpuA balances the second non-GPU call onto GpuB.
        let mut in_flight = HashMap::new();
        in_flight.insert("gpua".into(), 1);
        let balanced =
            rank_computers_with_in_flight(&[gpu_busy, gpu_free], None, Some("auto"), &[], &in_flight).unwrap();
        assert_eq!(balanced.name, "GpuB");
    }

    #[test]
    fn team_access_excludes_ask_and_manual_only_from_auto_routing_failover_and_computer_routing() {
        let claude = offer("claude-agent-acp", "Claude Code", Some(true), Some(60));
        let mut codex = offer("codex-acp", "Codex", Some(true), Some(100));
        codex.team_access = AgentTeamAccess::ManualOnly;
        let mut grok = offer("grok", "Grok Build", Some(true), Some(100));
        grok.team_access = AgentTeamAccess::Ask;

        let offers = vec![claude.clone(), codex.clone(), grok.clone()];

        // Even when Claude is busy and Codex/Grok are idle with 100% quota, auto picks Claude.
        let mut load = HashMap::new();
        load.insert("claude code".into(), 3);
        let picked = choose_auto_agent(&offers, &[], &load).unwrap();
        assert_eq!(picked.id, "claude-agent-acp");

        // Automatic failover skips Ask and ManualOnly even if explicitly listed in failover_order.
        let order = vec!["codex-acp".into(), "grok".into()];
        assert_eq!(
            choose_failover(&offers, &order, "claude-agent-acp", "Claude Code", &HashSet::new(), &HashMap::new()),
            None
        );

        // Pinned ManualOnly default diverts onto an Allowed provider for errands, while Ask stays
        // pinned so the caller can pause at the approval card.
        let pinned_manual =
            HostSettings { agent: "codex-acp".into(), agents: offers.clone(), ..HostSettings::default() };
        let diverted = choose_for_errand(&pinned_manual, &HashMap::new(), false).unwrap();
        assert_eq!(diverted.id, "claude-agent-acp");
        assert_eq!(diverted.diverted_from.as_deref(), Some("Codex"));
        assert!(diverted.reason.as_deref().is_some_and(|r| r.contains("manual-only")));

        let pinned_ask = HostSettings { agent: "grok".into(), agents: offers, ..HostSettings::default() };
        let asking = choose_for_errand(&pinned_ask, &HashMap::new(), false).unwrap();
        assert_eq!(asking.id, "grok");

        // Computer routing skips machines whose only provider is ManualOnly.
        let mut manual_only_agent = described_agent("codex-acp", "Codex", Some(true), Some(100));
        manual_only_agent.team_access = AgentTeamAccess::ManualOnly;
        let local_manual = described_computer("LocalMac", true, &[], 0, vec![manual_only_agent], &[]);
        let remote_allowed = described_computer(
            "StudioPC",
            false,
            &[],
            1,
            vec![described_agent("claude-agent-acp", "Claude Code", Some(true), Some(80))],
            &[],
        );
        let chosen = rank_computers(&[local_manual.clone(), remote_allowed.clone()], None, Some("auto"), &[]).unwrap();
        assert_eq!(chosen.name, "StudioPC");
        assert!(rank_computers(&[local_manual], None, Some("codex-acp"), &[]).is_err());

        // Spec #5: computer: "auto" prefers an Allowed computer over a local Ask pinned default.
        let mut ask_agent = described_agent("codex-acp", "Codex", Some(true), Some(100));
        ask_agent.usual = true;
        ask_agent.team_access = AgentTeamAccess::Ask;
        let mut local_ask = described_computer("LocalMac", true, &[], 0, vec![ask_agent], &[]);
        local_ask.config = Some(DescribedConfig { auto_agent: false, ..DescribedConfig::default() });
        let picked = rank_computers(&[local_ask, remote_allowed], None, None, &[]).unwrap();
        assert_eq!(picked.name, "StudioPC");

        // Spec #1: custom default agent passes through untouched even when other built-ins exist,
        // and a turned-off pinned default reports Unavailable rather than AllRestricted.
        let custom_default = HostSettings {
            agent: AGENT_CUSTOM.into(),
            command: "my-agent".into(),
            agents: vec![claude.clone(), codex.clone()],
            ..HostSettings::default()
        };
        assert_eq!(resolve_errand_route(&custom_default, &HashMap::new(), false), ErrandRoute::Passthrough);
        assert_eq!(resolve_rex_start_agent(&custom_default, &HashMap::new(), None).unwrap(), None);

        let mut off_default = claude;
        off_default.disabled = true;
        let turned_off = HostSettings {
            agent: "claude-agent-acp".into(),
            agents: vec![off_default, codex],
            ..HostSettings::default()
        };
        assert!(matches!(
            resolve_errand_route(&turned_off, &HashMap::new(), false),
            ErrandRoute::Unavailable(ref why) if why.contains("turned off")
        ));
    }
}
