//! New Session inline Team controls wired to [`Desk`]: toggle chip beside the agent picker,
//! multi-computer provider/model/effort catalog, inline Team strip above the Line, and phone `+`
//! menu state.

use icebow_proto::{AgentOffer, AgentTeamAccess, OptionKind, TeamStartMember};
use nsh_core::prelude::*;

use super::agent::{active_composer_agent, active_model_name};
use crate::{
    desk::{Desk, TeamDraft, TeamDraftMember},
    host::Host,
    i18n::{said, tr},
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
    manual_only: bool,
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
        manual_only,
    }
}

/// All enabled providers across the current host and every connected paired computer, preserving
/// each host's full model list, reasoning effort options, and quota note.
pub(in crate::screens::sessions) fn team_provider_choices(desk: Desk) -> Vec<TeamProviderChoice> {
    let current = desk.current();
    let current_settings = current.settings();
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
            let manual_only = agent.team_access == AgentTeamAccess::ManualOnly
                || current_settings
                    .as_ref()
                    .is_some_and(|s| s.provider_team_access(&agent.id) == AgentTeamAccess::ManualOnly);
            let host_entry =
                provider_host_from_offer(&agent, computer.clone(), comp_label.clone(), now_ms, manual_only);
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

/// The rows of `draft`, as the New Session strip and the mid-session setup panel show them.
pub(in crate::screens::sessions) fn team_rows(draft: Signal<TeamDraft>) -> Vec<TeamRow> {
    let row = |m: &TeamDraftMember| TeamRow {
        uid: m.uid,
        pick: TeamMemberPick {
            agent_id: SharedString::from(m.spec.agent.clone()),
            agent_name: SharedString::from(m.spec.agent_name.clone()),
            model: m.spec.model.clone().map(SharedString::from),
            model_name: m.model_name.clone().map(SharedString::from),
            effort: m.spec.effort.clone().map(SharedString::from),
            effort_name: m.effort_name.clone().map(SharedString::from),
            computer: m.spec.computer.clone().map(SharedString::from),
        },
        focus: SharedString::from(m.spec.focus.clone()),
    };
    draft.with(|d| d.members.iter().map(row).collect())
}

/// Adds the model picked to `draft`.
pub(in crate::screens::sessions) fn add_team_model(desk: Desk, draft: Signal<TeamDraft>, pick: TeamMemberPick) {
    change_team_model(desk, draft, desk.next_team_member_uid(), pick);
}

/// Makes the model picked that of the row `uid` in `draft`, unless another row has it: the lead can
/// use one row's model for several teammates, so a second would offer it nothing new.
pub(in crate::screens::sessions) fn change_team_model(
    desk: Desk,
    draft: Signal<TeamDraft>,
    uid: u64,
    pick: TeamMemberPick,
) {
    let taken = |row: &TeamRow| row.uid != uid && row.pick.same_model(&pick);
    if untracked(|| team_rows(draft)).iter().any(taken) {
        desk.current().say(tr("app.line_team.model_already_there"));
        return;
    }
    let own = |s: SharedString| s.to_string();
    let spec = TeamStartMember {
        agent: own(pick.agent_id),
        agent_name: own(pick.agent_name),
        model: pick.model.map(own),
        effort: pick.effort.map(own),
        computer: pick.computer.map(own),
        ..TeamStartMember::default()
    };
    let member =
        TeamDraftMember { uid, spec, model_name: pick.model_name.map(own), effort_name: pick.effort_name.map(own) };
    draft.update(|d| d.put(member));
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
                move || desk.team_draft().with(|d| d.members.len()),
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
            let draft = desk.team_draft();
            TeamDraftBar {
                lead: move || lead_summary(desk),
                rows: move || team_rows(draft),
                providers: move || team_provider_choices(desk),
                on_close: move || desk.set_team_mode(false),
                on_add: move |pick: TeamMemberPick| add_team_model(desk, draft, pick),
                on_change: move |uid: u64, pick: TeamMemberPick| change_team_model(desk, draft, uid, pick),
                on_focus: move |uid: u64, focus: String| draft.update(|d| d.set_focus(uid, &focus)),
                on_remove: move |uid: u64| draft.update(|d| d.remove(uid)),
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
    let (enabled, model_count) = desk.team_draft().with(|d| (d.enabled, d.members.len()));
    Some(PhoneTeamState {
        enabled,
        model_count,
        providers: if enabled { team_provider_choices(desk) } else { Vec::new() },
    })
}
