//! New Session inline Team controls wired to [`Desk`]: toggle chip beside the agent picker,
//! multi-computer provider/model/effort catalog, inline Team strip above the Line, and phone `+`
//! menu state.

use icebow_proto::{AgentOffer, OptionKind, TeamStartMember};
use nsh_core::prelude::*;

use super::agent::{active_composer_agent, active_model_name};
use crate::{
    desk::Desk,
    host::Host,
    i18n::said,
    ui::{
        PhoneTeamState, Pick, TeamDraftBar, TeamMemberPick, TeamProviderChoice, TeamProviderHost, TeamRow,
        quota_subtitle_for, team_toggle_chip,
    },
};

fn extract_option(options: &[icebow_proto::AgentOption], kind: OptionKind) -> (Vec<Pick>, SharedString, SharedString) {
    let Some(opt) = options.iter().find(|o| o.kind() == Some(kind)) else {
        return (Vec::new(), SharedString::default(), SharedString::default());
    };
    let picks: Vec<Pick> = opt
        .choices
        .iter()
        .map(|c| Pick {
            key: SharedString::from(c.value.clone()),
            name: said(opt.choice_display_name(c)),
            about: said(&c.about),
        })
        .collect();
    let default_val = if !opt.chosen.is_empty() { opt.chosen.as_str() } else { opt.current.as_str() };
    let default_name = opt
        .choices
        .iter()
        .find(|c| c.value == default_val)
        .map(|c| said(opt.choice_display_name(c)))
        .or_else(|| (!default_val.is_empty()).then(|| said(default_val)))
        .unwrap_or_default();
    (picks, SharedString::from(default_val.to_owned()), default_name)
}

fn provider_host_from_offer(
    agent: &AgentOffer,
    computer: Option<SharedString>,
    computer_label: SharedString,
    now_ms: f64,
) -> TeamProviderHost {
    let (models, default_model, default_model_name) = extract_option(&agent.options, OptionKind::Model);
    let (efforts, default_effort, default_effort_name) = extract_option(&agent.options, OptionKind::Effort);
    let quota_note =
        agent.quota.as_ref().map(|q| quota_subtitle_for(q, &default_model_name, now_ms)).unwrap_or_default();
    TeamProviderHost {
        computer,
        computer_label,
        models,
        default_model,
        default_model_name,
        efforts,
        default_effort,
        default_effort_name,
        quota_note: SharedString::from(quota_note),
    }
}

/// All enabled providers across the current host and every connected paired computer, preserving
/// each host's full model list, reasoning effort options, and quota note.
pub(in crate::screens::sessions) fn team_provider_choices(desk: Desk) -> Vec<TeamProviderChoice> {
    let current = desk.current();
    let mut ordered_hosts: Vec<(Host, bool)> = Vec::new();
    ordered_hosts.push((current, true));
    for peer in desk.hosts() {
        if peer != current && peer.connected() {
            ordered_hosts.push((peer, false));
        }
    }

    let mut providers: Vec<(TeamProviderChoice, bool)> = Vec::new();
    for (host, is_current) in ordered_hosts {
        let comp_label = host.computer_name();
        let computer = (!is_current).then(|| comp_label.clone());
        let now_ms = host.now_ms();
        for agent in host.agents().into_iter().filter(|a| a.found && !a.disabled) {
            let signed_out = agent.signed_in == Some(false);
            let host_entry = provider_host_from_offer(&agent, computer.clone(), comp_label.clone(), now_ms);
            if let Some((existing, existing_signed_out)) =
                providers.iter_mut().find(|(p, _)| p.agent_id.eq_ignore_ascii_case(&agent.id))
            {
                if !existing.hosts.iter().any(|h| h.computer == host_entry.computer) {
                    existing.hosts.push(host_entry);
                }
                if !signed_out {
                    *existing_signed_out = false;
                }
            } else {
                providers.push((
                    TeamProviderChoice {
                        agent_id: SharedString::from(agent.id),
                        agent_name: SharedString::from(agent.name),
                        hosts: vec![host_entry],
                    },
                    signed_out,
                ));
            }
        }
    }

    providers.sort_by_key(|(_, signed_out)| usize::from(*signed_out));
    providers.into_iter().map(|(p, _)| p).collect()
}

fn pick_to_start_member(pick: &TeamMemberPick) -> TeamStartMember {
    TeamStartMember {
        agent: pick.agent_id.to_string(),
        agent_name: pick.agent_name.to_string(),
        model: pick.model.as_ref().map(|s| s.to_string()),
        effort: pick.effort.as_ref().map(|s| s.to_string()),
        computer: pick.computer.as_ref().map(|s| s.to_string()),
        worktree: false,
        focus: String::new(),
    }
}

pub(super) fn add_team_member_pick(desk: Desk, pick: TeamMemberPick) {
    let spec = pick_to_start_member(&pick);
    desk.add_team_member(spec, pick.model_name.map(|s| s.to_string()), pick.effort_name.map(|s| s.to_string()));
}

fn change_team_member_pick(desk: Desk, uid: u64, pick: TeamMemberPick) {
    let spec = pick_to_start_member(&pick);
    desk.update_team_member(uid, spec, pick.model_name.map(|s| s.to_string()), pick.effort_name.map(|s| s.to_string()));
}

fn lead_summary(desk: Desk) -> SharedString {
    let active = active_composer_agent(desk);
    let model = active_model_name(&active.options, &active.preferred);
    match (active.name.trim(), model.trim()) {
        ("", "") => SharedString::default(),
        (agent, "") => SharedString::from(agent.to_owned()),
        ("", model) => SharedString::from(model.to_owned()),
        (agent, model) => SharedString::from(format!("{agent} \u{00b7} {model}")),
    }
}

/// Quiet `Team` toggle chip beside the agent picker when composing a new session.
pub(in crate::screens::sessions) fn team_toggle(desk: Desk) -> impl IntoElement {
    let shown = computed(move || {
        let host = desk.current();
        host.open_session().is_none() && host.supports_board()
    });
    when(
        move || shown.get(),
        move || {
            team_toggle_chip(
                move || desk.team_mode_enabled(),
                move || desk.team_draft().members.len(),
                move || desk.set_team_mode(!untracked(|| desk.team_mode_enabled())),
            )
        },
    )
}

/// Inline Team draft strip shown inside `Line.over` (and frosted above the phone capsule) while
/// composing a new session in Team mode.
pub(in crate::screens::sessions) fn team_draft_strip(desk: Desk) -> impl IntoElement {
    let shown = computed(move || {
        let host = desk.current();
        host.open_session().is_none() && desk.team_mode_enabled() && super::leading_provider_in_draft(desk).is_none()
    });
    when(
        move || shown.get(),
        move || {
            TeamDraftBar {
                lead: move || lead_summary(desk),
                can_branch: move || desk.current().can_branch(),
                rows: move || {
                    desk.team_draft()
                        .members
                        .into_iter()
                        .map(|m| TeamRow {
                            uid: m.uid,
                            pick: TeamMemberPick {
                                agent_id: SharedString::from(m.spec.agent),
                                agent_name: SharedString::from(m.spec.agent_name),
                                model: m.spec.model.map(SharedString::from),
                                model_name: m.model_name.map(SharedString::from),
                                effort: m.spec.effort.map(SharedString::from),
                                effort_name: m.effort_name.map(SharedString::from),
                                computer: m.spec.computer.map(SharedString::from),
                            },
                            worktree: m.spec.worktree,
                            focus: SharedString::from(m.spec.focus),
                        })
                        .collect()
                },
                providers: move || team_provider_choices(desk),
                on_close: move || desk.set_team_mode(false),
                on_add: move |pick: TeamMemberPick| add_team_member_pick(desk, pick),
                on_change: move |uid: u64, pick: TeamMemberPick| change_team_member_pick(desk, uid, pick),
                on_toggle_worktree: move |uid: u64| desk.toggle_team_member_worktree(uid),
                on_focus: move |uid: u64, focus: String| desk.set_team_member_focus(uid, focus),
                on_remove: move |uid: u64| desk.remove_team_member(uid),
            }
            .build()
        },
    )
}

/// Optional New Session team state surfaced inside [`PhoneComposerMenu`].
pub(super) fn phone_team_state(desk: Desk) -> Option<PhoneTeamState> {
    let host = desk.current();
    if host.open_session().is_some() || !host.supports_board() {
        return None;
    }
    let draft = desk.team_draft();
    Some(PhoneTeamState {
        enabled: draft.enabled,
        member_count: draft.members.len(),
        providers: if draft.enabled { team_provider_choices(desk) } else { Vec::new() },
    })
}
