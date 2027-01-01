//! Which provider, model and effort an errand starts with, and when that is the person's to say.

use std::collections::{HashMap, HashSet};

use anyhow::{Result, bail};
use icebow_proto::{
    AGENT_AUTO, AgentModelChoice, AgentOffer, AgentTeamAccess, Chosen, ErrandOffer, HostSettings, OptionKind,
    active_option_name, find_provider, match_option_choice,
};

use super::{Aim, Place, folder_name};
use crate::agent::routing;

/// The provider and options an errand starts with.
#[derive(Debug, Clone)]
pub(super) struct Launch {
    agent_id: String,
    agent_name: String,
    chosen: Vec<Chosen>,
    model_name: String,
    effort_name: String,
    default_model: String,
    non_default: bool,
    low_quota: Option<(String, u8)>,
    team_access: AgentTeamAccess,
    explicit_request: bool,
    enabled_agents: Vec<AgentOffer>,
    routed_provider: bool,
    routing_note: Option<String>,
}

fn caller_access_for(caller_access: &HashMap<String, AgentTeamAccess>, agent_id: &str) -> Option<AgentTeamAccess> {
    if let Some(&access) = caller_access.get(agent_id) {
        return Some(access);
    }
    let canonical = crate::agent::KnownAgent::canonical_id(agent_id)?;
    caller_access.get(canonical).copied()
}

fn global_team_access(target: AgentTeamAccess, caller: Option<AgentTeamAccess>) -> AgentTeamAccess {
    caller.map_or(target, |c| target.max(c))
}

/// Whether `target_id` is explicitly granted by `team_allowed`, matching both canonical IDs and
/// built-in/advertised aliases (e.g. `"codex"` matching `"codex-acp"` on a remote host).
fn is_team_allowed_pairs(pairs: &[(String, String)], target_id: &str, team_allowed: &HashSet<String>) -> bool {
    if team_allowed.is_empty() {
        return false;
    }
    let target_canonical = crate::agent::KnownAgent::canonical_id(target_id).unwrap_or(target_id);
    team_allowed.iter().any(|entry| {
        let entry = entry.trim();
        if entry.is_empty() {
            return false;
        }
        if entry.eq_ignore_ascii_case(target_id) || entry.eq_ignore_ascii_case(target_canonical) {
            return true;
        }
        if let Some(entry_canonical) = crate::agent::KnownAgent::canonical_id(entry)
            && (entry_canonical.eq_ignore_ascii_case(target_id)
                || entry_canonical.eq_ignore_ascii_case(target_canonical))
        {
            return true;
        }
        find_provider(pairs, entry, |(id, name)| (id.as_str(), name.as_str()))
            .is_some_and(|(id, _)| id.eq_ignore_ascii_case(target_id))
    })
}

fn is_team_allowed(agents: &[AgentOffer], target_id: &str, team_allowed: &HashSet<String>) -> bool {
    if team_allowed.is_empty() {
        return false;
    }
    let pairs: Vec<(String, String)> = agents.iter().map(|a| (a.id.clone(), a.name.clone())).collect();
    is_team_allowed_pairs(&pairs, target_id, team_allowed)
}

/// Effective team access for an explicitly requested concrete provider.
///
/// When `in_team_roster` is true, relaxes ONLY `ManualOnly` -> `Allowed` on each side BEFORE
/// taking `.max()` so `Ask` approval pauses on either computer are always preserved.
pub(super) fn explicit_team_access(
    target: AgentTeamAccess,
    caller: Option<AgentTeamAccess>,
    in_team_roster: bool,
) -> AgentTeamAccess {
    if !in_team_roster {
        return global_team_access(target, caller);
    }
    let relax_manual_only = |access: AgentTeamAccess| match access {
        AgentTeamAccess::ManualOnly => AgentTeamAccess::Allowed,
        other => other,
    };
    let target = relax_manual_only(target);
    match caller {
        Some(c) => target.max(relax_manual_only(c)),
        None => target,
    }
}

fn merge_caller_team_access(agents: &mut [AgentOffer], caller_access: &HashMap<String, AgentTeamAccess>) {
    for agent in agents {
        agent.team_access = global_team_access(agent.team_access, caller_access_for(caller_access, &agent.id));
    }
}

/// Applies caller policy and, ONLY when a concrete provider was explicitly named (never for
/// `None` or `"auto"`), relaxes `ManualOnly` -> `Allowed` for providers in `team_allowed` while
/// preserving `Ask` on both caller and target computers.
pub(super) fn apply_survey_team_access(
    computers: &mut [icebow_proto::Described],
    requested_agent: Option<&str>,
    caller_access: &HashMap<String, AgentTeamAccess>,
    team_allowed: &HashSet<String>,
) {
    let explicit_concrete =
        requested_agent.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case(AGENT_AUTO)).is_some();
    for comp in computers {
        let pairs: Vec<(String, String)> = comp.agent_details.iter().map(|a| (a.id.clone(), a.name.clone())).collect();
        for agent in &mut comp.agent_details {
            let caller = caller_access_for(caller_access, &agent.id);
            let in_roster = explicit_concrete && is_team_allowed_pairs(&pairs, &agent.id, team_allowed);
            agent.team_access = explicit_team_access(agent.team_access, caller, in_roster);
        }
    }
}

/// Revalidates team roster grants and global access policy immediately before launch (after any
/// approval pause or computer selection), failing closed if a grant was removed or policy
/// tightened while waiting.
pub(super) fn revalidate_prelaunch_access(
    launch: Option<&Launch>,
    settings: &HostSettings,
    caller_access: &HashMap<String, AgentTeamAccess>,
    team_allowed: &HashSet<String>,
    asked_person: bool,
) -> Result<()> {
    let Some(launch) = launch else { return Ok(()) };
    let Some(offer) = settings.agents.iter().find(|a| a.id.eq_ignore_ascii_case(&launch.agent_id)) else {
        bail!("{} is no longer available on this computer.", launch.agent_name);
    };
    if !offer.found || offer.disabled {
        bail!("{} is no longer available on this computer.", offer.name);
    }
    let caller = caller_access_for(caller_access, &offer.id);
    let access = if launch.explicit_request {
        let in_roster = is_team_allowed(&settings.agents, &offer.id, team_allowed);
        explicit_team_access(offer.team_access, caller, in_roster)
    } else {
        global_team_access(offer.team_access, caller)
    };
    if access == AgentTeamAccess::ManualOnly {
        bail!("{} is set to manual-only and cannot be started by agents.", offer.name);
    }
    if access == AgentTeamAccess::Ask && !asked_person {
        bail!("{} asks for your approval in Teams before starting; try again.", offer.name);
    }
    Ok(())
}

fn healthy_alternatives(enabled: &[&AgentOffer], skip_id: &str) -> String {
    let mut allowed: Vec<String> = Vec::new();
    let mut asking: Vec<String> = Vec::new();
    for a in enabled {
        if a.id == skip_id
            || a.signed_in == Some(false)
            || a.quota.as_ref().is_some_and(icebow_proto::AgentQuota::is_spent)
            || a.team_access == AgentTeamAccess::ManualOnly
        {
            continue;
        }
        let model = OptionKind::Model.chosen_name(&a.options);
        let desc = match (model.is_empty(), a.team_access == AgentTeamAccess::Ask) {
            (true, false) => format!("{} ({})", a.name, a.id),
            (false, false) => format!("{} ({}, {model})", a.name, a.id),
            (true, true) => format!("{} ({}, asks first)", a.name, a.id),
            (false, true) => format!("{} ({}, {model}, asks first)", a.name, a.id),
        };
        if a.team_access == AgentTeamAccess::Allowed {
            allowed.push(desc);
        } else {
            asking.push(desc);
        }
    }
    allowed.extend(asking);
    if allowed.is_empty() {
        "No other healthy allowed provider is enabled on that computer.".to_owned()
    } else {
        format!("Healthy alternatives: {}.", allowed.join(", "))
    }
}

/// What `aim` would start with on a computer with these settings, or nothing when that is left to it.
/// The stricter of its and the asking computer's (`caller_access`) say on a provider holds, except
/// for canonical provider IDs in `team_allowed` that the person explicitly chose for this team.
pub(super) fn resolve(
    aim: &Aim,
    settings: &HostSettings,
    active_load: &HashMap<String, usize>,
    caller_access: &HashMap<String, AgentTeamAccess>,
    team_allowed: &HashSet<String>,
) -> Result<Option<Launch>> {
    let mut effective_settings = settings.clone();
    merge_caller_team_access(&mut effective_settings.agents, caller_access);
    let enabled: Vec<&AgentOffer> = effective_settings.agents.iter().filter(|a| a.found && !a.disabled).collect();
    let explicit_agent = aim.agent.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let explicit_auto = explicit_agent.is_some_and(|s| s.eq_ignore_ascii_case(AGENT_AUTO));
    let has_option_request = aim.model.is_some() || aim.effort.is_some() || !aim.chosen.is_empty();

    if explicit_auto && has_option_request {
        bail!(
            "Cannot combine agent \"auto\" with model, effort, or provider-specific options; omit options or name a \
             provider."
        );
    }

    // When a host runs a custom/scripted agent (`AGENT_CUSTOM` or no built-in agents detected)
    // and the caller didn't specify a concrete provider or model, let `Saying` pass through.
    if !has_option_request
        && ((explicit_agent.is_none() && effective_settings.agent == icebow_proto::AGENT_CUSTOM)
            || (enabled.is_empty() && (explicit_agent.is_none() || explicit_auto)))
    {
        return Ok(None);
    }

    let (offer, effective_access, explicit_request, routed_provider, routing_note) = match explicit_agent {
        Some(wanted) if !explicit_auto => {
            if let Some(found) = find_provider(enabled.iter().copied(), wanted, |a| (&a.id, &a.name)) {
                let target_access =
                    settings.agents.iter().find(|a| a.id == found.id).map_or(found.team_access, |a| a.team_access);
                let caller = caller_access_for(caller_access, &found.id);
                let in_roster = is_team_allowed(&settings.agents, &found.id, team_allowed);
                let access = explicit_team_access(target_access, caller, in_roster);
                if access == AgentTeamAccess::ManualOnly {
                    bail!(
                        "{} is set to manual-only and cannot be started by agents. {}",
                        found.name,
                        healthy_alternatives(&enabled, &found.id)
                    );
                }
                (found, access, true, false, None)
            } else if let Some(known) = find_provider(&effective_settings.agents, wanted, |a| (&a.id, &a.name))
                // Counted among all, a handle can be that of one which can be used under another.
                .filter(|a| !a.found || a.disabled)
            {
                let why = if !known.found { "is not installed" } else { "is turned off" };
                bail!("{} {why} on {}. {}", known.name, aim.computer, healthy_alternatives(&enabled, &known.id));
            } else {
                bail!("No enabled agent called `{wanted}` on {}. {}", aim.computer, healthy_alternatives(&enabled, ""));
            }
        }
        _ if explicit_auto || !has_option_request => {
            match routing::resolve_errand_route(&effective_settings, active_load, explicit_auto) {
                routing::ErrandRoute::Passthrough => return Ok(None),
                routing::ErrandRoute::Chosen(route) => {
                    let Some(found) = enabled.iter().copied().find(|a| a.id == route.id) else {
                        bail!("No enabled agent is installed on {}.", aim.computer);
                    };
                    let routed =
                        explicit_auto || route.diverted_from.is_some() || effective_settings.agent == AGENT_AUTO;
                    let note = routing::diversion_moment(&route);
                    (found, found.team_access, false, routed, note)
                }
                routing::ErrandRoute::AllRestricted => bail!(
                    "No provider is allowed for automatic or agent-started sessions on {}. Allow a provider in \
                     Settings \u{2192} Teams.",
                    aim.computer
                ),
                routing::ErrandRoute::Unavailable(why) => {
                    bail!("{why} {}", healthy_alternatives(&enabled, ""))
                }
            }
        }
        _ => {
            let fallback = effective_settings
                .taking
                .as_deref()
                .and_then(|taking| enabled.iter().copied().find(|a| a.name == taking || a.id == taking))
                .or_else(|| enabled.iter().copied().find(|a| a.team_access != AgentTeamAccess::ManualOnly))
                .or_else(|| enabled.first().copied())
                .ok_or_else(|| anyhow::anyhow!("No enabled agent is installed on {}.", aim.computer))?;
            if fallback.team_access == AgentTeamAccess::ManualOnly {
                bail!(
                    "{} is set to manual-only and cannot be started by agents. {}",
                    fallback.name,
                    healthy_alternatives(&enabled, &fallback.id)
                );
            }
            (fallback, fallback.team_access, false, true, None)
        }
    };

    // Fail fast (no dead approval card, no silent downgrade) when the target provider is signed out.
    if offer.signed_in == Some(false) {
        bail!("{} is signed out on {}. {}", offer.name, aim.computer, healthy_alternatives(&enabled, &offer.id));
    }

    // Resolve requested options (`chosen`, `model`, `effort`) against cached `offer.options`.
    let mut resolved_chosen: Vec<Chosen> = Vec::new();
    for given in &aim.chosen {
        let Some(opt) = offer.options.iter().find(|o| o.id == given.id || o.name.eq_ignore_ascii_case(&given.id))
        else {
            let valid: Vec<&str> = offer.options.iter().map(|o| o.id.as_str()).collect();
            let hint = if valid.is_empty() {
                "Call list_agents(refresh: true) first or omit options.".to_owned()
            } else {
                format!("Valid option IDs: {}.", valid.join(", "))
            };
            bail!("{} does not offer an option called `{}`. {hint}", offer.name, given.id);
        };
        let Some(choice) = match_option_choice(opt, &given.value) else {
            let valid: Vec<String> = opt.choices.iter().map(|c| format!("{} ({})", c.name, c.value)).collect();
            bail!(
                "Unknown value `{}` for {} on {}. Available: {}.",
                given.value,
                opt.name,
                offer.name,
                valid.join(", ")
            );
        };
        resolved_chosen.retain(|c| c.id != opt.id);
        resolved_chosen.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
    }

    if let Some(wanted_model) = aim.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let Some(opt) = offer.options.iter().find(|o| o.kind() == Some(OptionKind::Model)) else {
            bail!(
                "{} has no cached model list on {}. Call list_agents(refresh: true) or omit model to use its default.",
                offer.name,
                aim.computer
            );
        };
        let Some(choice) = match_option_choice(opt, wanted_model) else {
            let valid: Vec<String> = opt.choices.iter().map(|c| format!("{} ({})", c.name, c.value)).collect();
            bail!(
                "Unknown model `{wanted_model}` for {} on {}. Available: {}.",
                offer.name,
                aim.computer,
                valid.join(", ")
            );
        };
        resolved_chosen.retain(|c| c.id != opt.id);
        resolved_chosen.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
    }

    if let Some(wanted_effort) = aim.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let Some(opt) = offer.options.iter().find(|o| o.kind() == Some(OptionKind::Effort)) else {
            bail!("{} does not advertise a reasoning/effort option on {}.", offer.name, aim.computer);
        };
        let Some(choice) = match_option_choice(opt, wanted_effort) else {
            let valid: Vec<String> = opt.choices.iter().map(|c| format!("{} ({})", c.name, c.value)).collect();
            bail!(
                "Unknown effort `{wanted_effort}` for {} on {}. Available: {}.",
                offer.name,
                aim.computer,
                valid.join(", ")
            );
        };
        resolved_chosen.retain(|c| c.id != opt.id);
        resolved_chosen.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
    }

    let model_name = offer
        .options
        .iter()
        .find(|o| o.kind() == Some(OptionKind::Model))
        .map(|o| active_option_name(o, &resolved_chosen))
        .unwrap_or_default();
    let effort_name = offer
        .options
        .iter()
        .find(|o| o.kind() == Some(OptionKind::Effort))
        .map(|o| active_option_name(o, &resolved_chosen))
        .unwrap_or_default();
    let default_model = OptionKind::Model.chosen_name(&offer.options);

    // Check whether any chosen option deviates from the host's default for this provider.
    let non_default = resolved_chosen.iter().any(|c| {
        offer.options.iter().find(|o| o.id == c.id).is_some_and(|o| {
            let default_val = if !o.chosen.is_empty() { o.chosen.as_str() } else { o.current.as_str() };
            !default_val.is_empty() && c.value != default_val
        })
    });

    // Fail fast if the requested provider/model quota pool is completely spent (0%).
    let glance = offer.quota.as_ref().and_then(|q| q.glance_window((!model_name.is_empty()).then_some(&model_name)));
    let spent = offer.quota.as_ref().is_some_and(|q| q.spent) || glance.is_some_and(|w| w.remaining_pct == 0);
    if spent {
        bail!("{} has no quota left on {}. {}", offer.name, aim.computer, healthy_alternatives(&enabled, &offer.id));
    }
    let low_quota = glance.filter(|w| w.remaining_pct > 0 && w.remaining_pct <= routing::LOW_QUOTA_PCT).map(|w| {
        let label = if w.label.is_empty() { "quota".to_owned() } else { w.label.clone() };
        (label, w.remaining_pct)
    });

    Ok(Some(Launch {
        agent_id: offer.id.clone(),
        agent_name: offer.name.clone(),
        chosen: resolved_chosen,
        model_name,
        effort_name,
        default_model,
        non_default,
        low_quota,
        team_access: effective_access,
        explicit_request,
        enabled_agents: enabled.into_iter().cloned().collect(),
        routed_provider,
        routing_note,
    }))
}

impl Launch {
    pub(super) fn agent_id(&self) -> &str {
        &self.agent_id
    }

    pub(super) fn agent_name(&self) -> &str {
        &self.agent_name
    }

    /// What to tell the person when another provider was taken than the usual one.
    pub(super) fn routing_note(&self) -> Option<&str> {
        self.routing_note.as_deref()
    }

    /// Makes `aim` name what was resolved.
    pub(super) fn settle(&self, aim: &mut Aim) {
        aim.agent_name = self.agent_name.clone();
        aim.chosen = self.chosen.clone();
        aim.model_name = self.model_name.clone();
        aim.effort_name = self.effort_name.clone();
        if aim.agent.is_some() || self.routed_provider {
            aim.agent = Some(self.agent_id.clone());
        }
    }

    /// Why the person is asked first even where agents may start sessions unasked, if they are.
    pub(super) fn pause_reason(&self, models: AgentModelChoice) -> Option<String> {
        let mut parts = Vec::new();
        if self.team_access == AgentTeamAccess::Ask {
            parts.push(format!("{} asks for your approval in Teams", self.agent_name));
        }
        if let Some((label, pct)) = &self.low_quota {
            parts.push(format!("{} {label} quota is at {pct}%", self.agent_name));
        }
        if models >= AgentModelChoice::DefaultsOnly && self.non_default {
            if !self.model_name.is_empty() && !self.default_model.is_empty() && self.model_name != self.default_model {
                parts.push(format!("Requested {} instead of default {}", self.model_name, self.default_model));
            } else if !self.effort_name.is_empty() {
                parts.push(format!("Requested non-default option ({})", self.effort_name));
            } else {
                parts.push("Requested a non-default model or option".to_owned());
            }
        }
        (!parts.is_empty()).then(|| parts.join(" \u{00b7} "))
    }

    /// What the person is shown, and can change, when asked.
    pub(super) fn offer(&self, aim: &Aim, reason: String) -> ErrandOffer {
        let folders = aim.folders.iter().map(|folder| folder_name(folder).to_owned()).collect();
        ErrandOffer {
            computer: aim.computer.clone(),
            here: matches!(aim.place, Place::Here),
            folders,
            agent_id: self.agent_id.clone(),
            agent_name: self.agent_name.clone(),
            chosen: self.chosen.clone(),
            model_name: self.model_name.clone(),
            effort_name: self.effort_name.clone(),
            default_model: self.default_model.clone(),
            non_default: self.non_default,
            pause_reason: reason,
            agents: self.enabled_agents.clone(),
        }
    }
}

/// Changes `aim` to what the person picked instead, if they did.
pub(super) fn apply_override(
    aim: &mut Aim,
    launch: Option<&Launch>,
    override_agent: Option<String>,
    override_chosen: Vec<Chosen>,
) {
    let has_override = override_agent.as_deref().is_some_and(|a| !a.trim().is_empty()) || !override_chosen.is_empty();
    if !has_override {
        return;
    }
    let orig_agent = aim.resolved_agent_name();
    let orig_model = aim.model_name.clone();
    let orig_label = match (orig_agent.is_empty(), orig_model.is_empty()) {
        (false, false) => format!("{orig_agent} \u{00b7} {orig_model}"),
        (false, true) => orig_agent.clone(),
        (true, false) => orig_model.clone(),
        (true, true) => String::new(),
    };

    if let Some(new_agent) = override_agent.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
        aim.agent = Some(new_agent.clone());
        if let Some(found) = launch.and_then(|l| {
            l.enabled_agents.iter().find(|a| a.id == new_agent || a.name.eq_ignore_ascii_case(&new_agent))
        }) {
            aim.agent_name = found.name.clone();
        } else {
            aim.agent_name = new_agent;
        }
    }
    if !override_chosen.is_empty() {
        aim.chosen = override_chosen;
    } else if launch.is_some_and(|l| aim.agent.as_deref() != Some(l.agent_id.as_str())) {
        // When the person switched providers without picking specific options, clear stale option
        // overrides from the previous provider so the new provider uses its own defaults.
        aim.chosen.clear();
    }

    // Recompute resolved display names from the selected provider's cached options.
    if let Some(offer) = launch.and_then(|l| {
        let key = aim.agent.as_deref().unwrap_or(&l.agent_id);
        l.enabled_agents.iter().find(|a| a.id == key || a.name.eq_ignore_ascii_case(key))
    }) {
        aim.agent_name = offer.name.clone();
        aim.model_name = offer
            .options
            .iter()
            .find(|o| o.kind() == Some(OptionKind::Model))
            .map(|o| active_option_name(o, &aim.chosen))
            .unwrap_or_default();
        aim.effort_name = offer
            .options
            .iter()
            .find(|o| o.kind() == Some(OptionKind::Effort))
            .map(|o| active_option_name(o, &aim.chosen))
            .unwrap_or_default();
    }

    let same_agent = aim.resolved_agent_name() == orig_agent;
    let same_model = aim.model_name == orig_model;
    if !same_agent {
        aim.swapped_from = orig_label;
    } else if !same_model && !orig_model.is_empty() {
        aim.swapped_from = orig_model;
    }
}

#[cfg(test)]
mod tests {
    use super::{super::tests::aim, *};

    fn resolve_launch(aim: &Aim, settings: &HostSettings, load: &HashMap<String, usize>) -> Result<Option<Launch>> {
        resolve(aim, settings, load, &HashMap::new(), &HashSet::new())
    }

    fn sample_settings() -> HostSettings {
        use icebow_proto::{AgentOption, AgentQuota, OptionChoice, QuotaWindow};
        HostSettings {
            taking: Some("Claude Code".into()),
            agents: vec![
                AgentOffer {
                    id: "claude-agent-acp".into(),
                    name: "Claude Code".into(),
                    found: true,
                    signed_in: Some(true),
                    options: vec![
                        AgentOption {
                            id: "model".into(),
                            name: "Model".into(),
                            category: "model".into(),
                            current: "claude-sonnet-4-6".into(),
                            chosen: "claude-sonnet-4-6".into(),
                            choices: vec![
                                OptionChoice {
                                    value: "claude-sonnet-4-6".into(),
                                    name: "Sonnet 4.6".into(),
                                    about: String::new(),
                                },
                                OptionChoice {
                                    value: "claude-opus-4-6".into(),
                                    name: "Opus 4.6".into(),
                                    about: String::new(),
                                },
                            ],
                            ..AgentOption::default()
                        },
                        AgentOption {
                            id: "effort".into(),
                            name: "Effort".into(),
                            category: "effort".into(),
                            current: "medium".into(),
                            chosen: String::new(),
                            choices: vec![
                                OptionChoice { value: "low".into(), name: "Low".into(), about: String::new() },
                                OptionChoice { value: "medium".into(), name: "Medium".into(), about: String::new() },
                                OptionChoice { value: "high".into(), name: "High".into(), about: String::new() },
                            ],
                            ..AgentOption::default()
                        },
                    ],
                    quota: Some(AgentQuota {
                        windows: vec![QuotaWindow {
                            id: "5h".into(),
                            label: "5h".into(),
                            remaining_pct: 60,
                            window_mins: 300,
                            ..QuotaWindow::default()
                        }],
                        ..AgentQuota::default()
                    }),
                    ..AgentOffer::default()
                },
                AgentOffer {
                    id: "codex".into(),
                    name: "Codex".into(),
                    found: true,
                    signed_in: Some(false),
                    ..AgentOffer::default()
                },
                AgentOffer {
                    id: "agy".into(),
                    name: "agy".into(),
                    found: true,
                    disabled: true,
                    ..AgentOffer::default()
                },
            ],
            ..HostSettings::default()
        }
    }

    #[test]
    fn a_handle_nobody_has_now_is_not_said_to_be_of_an_agent_that_is_turned_off() {
        let codex = |id: &str, disabled| AgentOffer {
            id: id.into(),
            name: "Codex".into(),
            found: true,
            disabled,
            ..AgentOffer::default()
        };
        let settings = HostSettings {
            agents: vec![codex("codex-acp", true), codex("w-4k9m2x", false), codex("w-7p3q8r", false)],
            ..HostSettings::default()
        };
        let launched = |wanted: &str| {
            let mut aim = aim(Place::Here, None);
            aim.agent = Some(wanted.into());
            resolve_launch(&aim, &settings, &HashMap::new()).map(|launch| launch.unwrap().agent_id)
        };
        assert_eq!(launched("@codex").unwrap(), "w-4k9m2x");
        assert_eq!(launched("@codex-2").unwrap(), "w-7p3q8r");
        let err = launched("@codex-3").unwrap_err().to_string();
        assert!(err.contains("No enabled agent called `@codex-3`") && !err.contains("turned off"), "{err}");
        assert!(launched("codex-acp").unwrap_err().to_string().contains("Codex is turned off"));
    }

    #[test]
    fn resolve_launch_validates_models_effort_disabled_and_signed_out_honestly() {
        let settings = sample_settings();

        // Matches model by display name and effort by value; marks non-default.
        let mut req = aim(Place::Here, None);
        req.agent = Some("Claude Code".into());
        req.model = Some("Opus 4.6".into());
        req.effort = Some("high".into());
        let empty = HashMap::new();
        let resolved = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
        assert_eq!(resolved.agent_id, "claude-agent-acp");
        assert_eq!(resolved.model_name, "Opus 4.6");
        assert_eq!(resolved.effort_name, "High");
        assert_eq!(resolved.default_model, "Sonnet 4.6");
        assert!(resolved.non_default);
        assert!(resolved.low_quota.is_none());

        // Its handle, as agents are told it, names it too, also when it cannot be started.
        for handle in ["@claude", "claude"] {
            req.agent = Some(handle.into());
            let called = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
            assert_eq!(called.agent_id, "claude-agent-acp", "{handle}");
        }
        let mut off = aim(Place::Here, None);
        off.agent = Some("@agy".into());
        let err = resolve_launch(&off, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("agy is turned off"), "{err}");

        // Trigger 2 fires only when agents are kept to the defaults.
        assert!(resolved.pause_reason(AgentModelChoice::Any).is_none());
        let reason = resolved.pause_reason(AgentModelChoice::DefaultsOnly).unwrap();
        assert!(reason.contains("Opus 4.6") && reason.contains("Sonnet 4.6"), "{reason}");

        // Unknown model fails with available choices.
        let mut bad_model = aim(Place::Here, None);
        bad_model.model = Some("gpt-99".into());
        let err = resolve_launch(&bad_model, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("Sonnet 4.6") && err.contains("Opus 4.6"), "{err}");

        // Disabled provider is rejected with healthy alternatives.
        let mut disabled = aim(Place::Here, None);
        disabled.agent = Some("antigravity".into());
        let err = resolve_launch(&disabled, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("turned off") && err.contains("Claude Code"), "{err}");

        // Signed-out provider fails fast without silently downgrading.
        let mut signed_out = aim(Place::Here, None);
        signed_out.agent = Some("codex".into());
        let err = resolve_launch(&signed_out, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("signed out") && err.contains("Claude Code"), "{err}");
    }

    #[test]
    fn low_quota_triggers_pause_and_spent_quota_fails_fast() {
        let empty = HashMap::new();
        let mut settings = sample_settings();
        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 12;
        let req = aim(Place::Here, None);
        let resolved = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
        assert_eq!(resolved.low_quota, Some(("5h".into(), 12)));
        let reason = resolved.pause_reason(AgentModelChoice::Any).unwrap();
        assert!(reason.contains("12%"), "{reason}");

        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 0;
        let err = resolve_launch(&req, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("no quota left"), "{err}");
    }

    #[test]
    fn auto_agent_routes_around_spent_and_busy_providers_and_rejects_provider_options() {
        use icebow_proto::{AgentQuota, QuotaWindow};
        let mut settings = sample_settings();
        settings.agent = AGENT_AUTO.into();
        // Make Codex healthy with 90% quota.
        settings.agents[1].signed_in = Some(true);
        settings.agents[1].quota = Some(AgentQuota {
            windows: vec![QuotaWindow {
                id: "5h".into(),
                label: "5h".into(),
                remaining_pct: 90,
                window_mins: 300,
                ..QuotaWindow::default()
            }],
            ..AgentQuota::default()
        });
        // Claude at 0% -> omitted agent routes automatically to Codex instead of failing fast.
        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 0;
        settings.agents[0].quota.as_mut().unwrap().spent = true;
        let empty = HashMap::new();
        let req = aim(Place::Here, None);
        let resolved = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
        assert_eq!(resolved.agent_id, "codex");
        assert!(resolved.routed_provider);
        assert!(resolved.routing_note.as_deref().is_some_and(|n| n.contains("no quota left")));

        // Both healthy, Claude busy -> explicit agent "auto" picks idle Codex.
        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 85;
        settings.agents[0].quota.as_mut().unwrap().spent = false;
        let mut busy = HashMap::new();
        busy.insert("claude code".into(), 2);
        let mut auto_req = aim(Place::Here, None);
        auto_req.agent = Some("auto".into());
        let balanced = resolve_launch(&auto_req, &settings, &busy).unwrap().unwrap();
        assert_eq!(balanced.agent_id, "codex");
        assert!(balanced.routed_provider);

        // Combining agent "auto" with provider-specific model fails clearly.
        auto_req.model = Some("Opus 4.6".into());
        let err = resolve_launch(&auto_req, &settings, &empty).unwrap_err().to_string();
        assert!(err.contains("Cannot combine agent \"auto\""), "{err}");

        // Requesting `model` or `effort` without an explicit `agent` pins the validated provider
        // (`routed_provider == true`) so `Saying.agent` cannot drift under load at send time.
        let mut model_only = aim(Place::Here, None);
        model_only.model = Some("Opus 4.6".into());
        let pinned = resolve_launch(&model_only, &settings, &busy).unwrap().unwrap();
        assert_eq!(pinned.agent_id, "claude-agent-acp");
        assert!(pinned.routed_provider, "option-validated launch must pin provider");
    }

    #[test]
    fn inline_override_updates_model_and_records_swapped_from() {
        let empty = HashMap::new();
        let settings = sample_settings();
        let mut req = aim(Place::Here, None);
        req.agent = Some("claude-agent-acp".into());
        req.model = Some("Opus 4.6".into());
        let resolved = resolve_launch(&req, &settings, &empty).unwrap().unwrap();
        req.agent_name = resolved.agent_name.clone();
        req.model_name = resolved.model_name.clone();
        req.chosen = resolved.chosen.clone();

        apply_override(
            &mut req,
            Some(&resolved),
            Some("claude-agent-acp".into()),
            vec![Chosen { id: "model".into(), value: "claude-sonnet-4-6".into() }],
        );
        assert_eq!(req.model_name, "Sonnet 4.6");
        assert_eq!(req.swapped_from, "Opus 4.6");
    }

    #[test]
    fn team_access_blocks_manual_only_pauses_ask_and_honors_stricter_caller_policy() {
        let mut settings = sample_settings();
        settings.agents[1].signed_in = Some(true);
        settings.agents[1].team_access = AgentTeamAccess::ManualOnly;

        let empty = HashMap::new();
        let no_caller = HashMap::new();
        let no_team = HashSet::new();
        let mut req_codex = aim(Place::Here, None);
        req_codex.agent = Some("codex".into());
        let err = resolve(&req_codex, &settings, &empty, &no_caller, &no_team).unwrap_err().to_string();
        assert!(err.contains("manual-only") && err.contains("Claude Code"), "{err}");

        // Ask succeeds launch resolution and triggers a non-bypassable pause reason.
        settings.agents[1].team_access = AgentTeamAccess::Ask;
        let resolved = resolve(&req_codex, &settings, &empty, &no_caller, &no_team).unwrap().unwrap();
        assert_eq!(resolved.team_access, AgentTeamAccess::Ask);
        let reason = resolved.pause_reason(AgentModelChoice::Any).unwrap();
        assert!(reason.contains("Codex") && reason.contains("approval"), "{reason}");

        // Caller's stricter ManualOnly policy overrides target's Ask/Allowed policy.
        let mut caller_access = HashMap::new();
        caller_access.insert("codex".into(), AgentTeamAccess::ManualOnly);
        let err = resolve(&req_codex, &settings, &empty, &caller_access, &no_team).unwrap_err().to_string();
        assert!(err.contains("manual-only"), "{err}");

        // Auto routing refuses cleanly when every enabled provider is restricted.
        settings.agent = AGENT_AUTO.into();
        settings.agents[0].team_access = AgentTeamAccess::ManualOnly;
        settings.agents[1].team_access = AgentTeamAccess::Ask;
        let mut auto_req = aim(Place::Here, None);
        auto_req.agent = Some("auto".into());
        let err = resolve(&auto_req, &settings, &empty, &no_caller, &no_team).unwrap_err().to_string();
        assert!(err.contains("Settings \u{2192} Teams"), "{err}");

        // Custom default agent passes through untouched even when other built-in providers exist.
        let mut custom = sample_settings();
        custom.agent = icebow_proto::AGENT_CUSTOM.into();
        custom.command = "my-custom-agent".into();
        let req_default = aim(Place::Here, None);
        assert!(resolve(&req_default, &custom, &empty, &no_caller, &no_team).unwrap().is_none());
    }

    #[test]
    fn team_allowed_agents_override_manual_only_for_listed_providers_only() {
        let mut settings = sample_settings();
        settings.agents[0].team_access = AgentTeamAccess::ManualOnly;
        settings.agents[1].signed_in = Some(true);
        settings.agents[1].team_access = AgentTeamAccess::ManualOnly;

        let empty = HashMap::new();
        let mut caller_access = HashMap::new();
        caller_access.insert("codex".into(), AgentTeamAccess::ManualOnly);
        caller_access.insert("claude-agent-acp".into(), AgentTeamAccess::ManualOnly);

        let team_allowed = HashSet::from(["codex".to_owned()]);

        // Listed provider is treated as Allowed even when both target and caller mark it ManualOnly.
        let mut req_codex = aim(Place::Here, None);
        req_codex.agent = Some("codex".into());
        let resolved = resolve(&req_codex, &settings, &empty, &caller_access, &team_allowed).unwrap().unwrap();
        assert_eq!(resolved.agent_id, "codex");
        assert_eq!(resolved.team_access, AgentTeamAccess::Allowed);
        assert!(resolved.pause_reason(AgentModelChoice::Any).is_none());

        // Non-listed ManualOnly provider remains strictly blocked even within the same team.
        let mut req_claude = aim(Place::Here, None);
        req_claude.agent = Some("claude-agent-acp".into());
        let err = resolve(&req_claude, &settings, &empty, &caller_access, &team_allowed).unwrap_err().to_string();
        assert!(err.contains("manual-only"), "{err}");

        // Without team_allowed (solo / non-team session), codex stays strictly blocked.
        let err_solo = resolve(&req_codex, &settings, &empty, &caller_access, &HashSet::new()).unwrap_err().to_string();
        assert!(err_solo.contains("manual-only"), "{err_solo}");

        // Signed-out safety still holds even when listed in team_allowed.
        settings.agents[1].signed_in = Some(false);
        let err_signed_out =
            resolve(&req_codex, &settings, &empty, &caller_access, &team_allowed).unwrap_err().to_string();
        assert!(err_signed_out.contains("signed out"), "{err_signed_out}");
    }

    #[test]
    fn team_allowed_preserves_ask_and_excludes_manual_only_from_auto_routing_and_failover() {
        let mut settings = sample_settings();
        settings.agent = AGENT_AUTO.into();
        settings.agents[0].team_access = AgentTeamAccess::ManualOnly;
        settings.agents[1].signed_in = Some(true);
        settings.agents[1].team_access = AgentTeamAccess::Ask;

        let empty = HashMap::new();
        let no_caller = HashMap::new();
        let team_allowed = HashSet::from(["claude-agent-acp".to_owned(), "codex-acp".to_owned()]);

        // 1. Listed Ask provider still requires mandatory approval pause.
        let mut req_codex = aim(Place::Here, None);
        req_codex.agent = Some("codex".into());
        let resolved = resolve(&req_codex, &settings, &empty, &no_caller, &team_allowed).unwrap().unwrap();
        assert_eq!(resolved.team_access, AgentTeamAccess::Ask);
        assert!(resolved.pause_reason(AgentModelChoice::Any).is_some_and(|r| r.contains("approval")));

        // 2. Mixed caller/target policies: Ask on either side MUST be preserved even when the
        //    other side is ManualOnly and the provider is in team_allowed.
        let mut caller_manual = HashMap::new();
        caller_manual.insert("codex-acp".into(), AgentTeamAccess::ManualOnly);
        let resolved_target_ask =
            resolve(&req_codex, &settings, &empty, &caller_manual, &team_allowed).unwrap().unwrap();
        assert_eq!(resolved_target_ask.team_access, AgentTeamAccess::Ask);

        settings.agents[1].team_access = AgentTeamAccess::ManualOnly;
        let mut caller_ask = HashMap::new();
        caller_ask.insert("codex-acp".into(), AgentTeamAccess::Ask);
        let resolved_caller_ask = resolve(&req_codex, &settings, &empty, &caller_ask, &team_allowed).unwrap().unwrap();
        assert_eq!(resolved_caller_ask.team_access, AgentTeamAccess::Ask);

        // 3. `agent: "auto"` and omitted `agent` MUST NOT unlock listed ManualOnly or Ask providers!
        settings.agents[0].team_access = AgentTeamAccess::ManualOnly;
        settings.agents[1].team_access = AgentTeamAccess::ManualOnly;
        let mut auto_req = aim(Place::Here, None);
        auto_req.agent = Some("auto".into());
        let err_auto = resolve(&auto_req, &settings, &empty, &no_caller, &team_allowed).unwrap_err().to_string();
        assert!(err_auto.contains("Settings \u{2192} Teams"), "auto must exclude listed ManualOnly: {err_auto}");

        let omitted_req = aim(Place::Here, None);
        let err_omitted = resolve(&omitted_req, &settings, &empty, &no_caller, &team_allowed).unwrap_err().to_string();
        assert!(
            err_omitted.contains("Settings \u{2192} Teams"),
            "omitted must exclude listed ManualOnly: {err_omitted}"
        );

        // 4. Automatic failover from a spent Allowed provider must NOT fail over to a listed ManualOnly provider.
        settings.agents[0].team_access = AgentTeamAccess::Allowed;
        settings.agents[0].quota.as_mut().unwrap().windows[0].remaining_pct = 0;
        settings.agents[0].quota.as_mut().unwrap().spent = true;
        settings.agents[1].team_access = AgentTeamAccess::ManualOnly;
        let err_failover = resolve(&omitted_req, &settings, &empty, &no_caller, &team_allowed).unwrap_err().to_string();
        assert!(err_failover.contains("no quota left"), "must not fail over to listed ManualOnly: {err_failover}");
    }

    #[test]
    fn team_allowed_matches_canonical_remote_aliases_and_revalidates_before_launch() {
        let mut settings = sample_settings();
        settings.agents[1].id = "codex-acp".into();
        settings.agents[1].signed_in = Some(true);
        settings.agents[1].team_access = AgentTeamAccess::ManualOnly;

        let empty = HashMap::new();
        let no_caller = HashMap::new();
        // Saved alias "codex" matches remote canonical ID "codex-acp".
        let alias_allowed = HashSet::from(["codex".to_owned()]);
        let mut req_codex = aim(Place::Here, None);
        req_codex.agent = Some("codex".into());
        let resolved = resolve(&req_codex, &settings, &empty, &no_caller, &alias_allowed).unwrap().unwrap();
        assert_eq!(resolved.agent_id, "codex-acp");
        assert_eq!(resolved.team_access, AgentTeamAccess::Allowed);

        // Pre-launch revalidation succeeds while the grant still exists.
        assert!(revalidate_prelaunch_access(Some(&resolved), &settings, &no_caller, &alias_allowed, false).is_ok());

        // If the roster grant is removed before launch, pre-launch revalidation fails closed!
        let err = revalidate_prelaunch_access(Some(&resolved), &settings, &no_caller, &HashSet::new(), false)
            .unwrap_err()
            .to_string();
        assert!(err.contains("manual-only"), "{err}");

        // If global policy tightened to Ask without an approval pause, pre-launch revalidation fails closed!
        settings.agents[1].team_access = AgentTeamAccess::Ask;
        let err_ask = revalidate_prelaunch_access(Some(&resolved), &settings, &no_caller, &alias_allowed, false)
            .unwrap_err()
            .to_string();
        assert!(err_ask.contains("approval"), "{err_ask}");
        // If the person already answered the approval prompt, Ask passes revalidation.
        assert!(revalidate_prelaunch_access(Some(&resolved), &settings, &no_caller, &alias_allowed, true).is_ok());

        // If the provider disappeared from fresh settings altogether, revalidation MUST fail closed!
        let mut vanished = settings.clone();
        vanished.agents.retain(|a| !a.id.eq_ignore_ascii_case("codex-acp"));
        let err_vanished = revalidate_prelaunch_access(Some(&resolved), &vanished, &no_caller, &alias_allowed, true)
            .unwrap_err()
            .to_string();
        assert!(err_vanished.contains("no longer available"), "{err_vanished}");
    }

    #[test]
    fn survey_team_access_only_relaxes_manual_only_for_explicit_concrete_requests() {
        let make_described = |access: AgentTeamAccess| icebow_proto::Described {
            name: "Peer".into(),
            here: false,
            agent_details: vec![icebow_proto::DescribedAgent {
                id: "codex-acp".into(),
                name: "Codex".into(),
                team_access: access,
                ..Default::default()
            }],
            ..Default::default()
        };
        let team_allowed = HashSet::from(["codex".to_owned()]);
        let no_caller = HashMap::new();

        // Explicit concrete request relaxes ManualOnly -> Allowed (via alias match).
        let mut explicit = vec![make_described(AgentTeamAccess::ManualOnly)];
        apply_survey_team_access(&mut explicit, Some("codex"), &no_caller, &team_allowed);
        assert_eq!(explicit[0].agent_details[0].team_access, AgentTeamAccess::Allowed);

        // Explicit concrete request preserves Ask on target or caller.
        let mut explicit_ask = vec![make_described(AgentTeamAccess::Ask)];
        apply_survey_team_access(&mut explicit_ask, Some("codex"), &no_caller, &team_allowed);
        assert_eq!(explicit_ask[0].agent_details[0].team_access, AgentTeamAccess::Ask);

        let mut caller_ask = HashMap::new();
        caller_ask.insert("codex-acp".into(), AgentTeamAccess::Ask);
        let mut mixed = vec![make_described(AgentTeamAccess::ManualOnly)];
        apply_survey_team_access(&mut mixed, Some("codex"), &caller_ask, &team_allowed);
        assert_eq!(mixed[0].agent_details[0].team_access, AgentTeamAccess::Ask);

        // `agent: "auto"` and `None` do NOT relax ManualOnly even when listed in team_allowed!
        for auto_req in [None, Some("auto")] {
            let mut auto_comps = vec![make_described(AgentTeamAccess::ManualOnly)];
            apply_survey_team_access(&mut auto_comps, auto_req, &no_caller, &team_allowed);
            assert_eq!(auto_comps[0].agent_details[0].team_access, AgentTeamAccess::ManualOnly);
        }
    }
}
