//! Settings → Teams: per-provider access for agent-started sessions, sidecar consults,
//! automatic routing, and quota failover, plus model choice guardrails and per-computer limits.

use icebow_proto::{AgentModelChoice, AgentTeamAccess, HostSettings, SyncedAgentPrefs, SyncedText};
use nsh_core::prelude::*;

use super::workspace::{called, offline_sync_note};
use crate::{
    desk::{Desk, shared::bump_ms},
    host::Host,
    i18n::{Tr, tr, tr_args},
    ui::{
        Icon, SegmentedStyle, Type, glyph_tile, group_footnote, group_of, group_of_with_footnote, grouped, label, note,
        rule, segmented, segmented_named, setting, spaced,
    },
};

pub(super) fn effective_team_access(
    prefs: &SyncedAgentPrefs,
    primary: Option<&HostSettings>,
    id: &str,
) -> AgentTeamAccess {
    if let Some(entry) = prefs.team_access.get(id).filter(|v| v.updated_ms > 0) {
        return AgentTeamAccess::parse(&entry.text).unwrap_or_default();
    }
    primary.map(|s| s.provider_team_access(id)).unwrap_or_default()
}

fn known_hosts(desk: Desk) -> Vec<Host> {
    desk.hosts().into_iter().filter(|h| h.has_host()).collect()
}

#[derive(Clone, PartialEq, Eq)]
struct TeamProvider {
    id: String,
    name: String,
}

fn fleet_providers(desk: Desk, hosts: &[Host], prefs: &SyncedAgentPrefs) -> Vec<TeamProvider> {
    let mut out: Vec<TeamProvider> = Vec::new();
    for &h in hosts {
        if let Some(s) = h.settings() {
            for agent in &s.agents {
                if agent.found && !agent.disabled && !out.iter().any(|p| p.id == agent.id) {
                    out.push(TeamProvider { id: agent.id.clone(), name: agent.name.clone() });
                }
            }
        }
    }
    for (id, entry) in &prefs.team_access {
        if entry.updated_ms == 0 || out.iter().any(|p| p.id == *id) {
            continue;
        }
        let access = AgentTeamAccess::parse(&entry.text).unwrap_or_default();
        if access.is_default() {
            continue;
        }
        let name = desk
            .hosts()
            .into_iter()
            .filter_map(|h| h.settings())
            .flat_map(|s| s.agents)
            .find(|a| a.id == *id)
            .map(|a| a.name)
            .unwrap_or_else(|| id.clone());
        out.push(TeamProvider { id: id.clone(), name });
    }
    out
}

/// Picks which models agents may start sessions with unasked, and says what the one chosen means.
pub(super) fn model_choice(
    chosen: impl Fn() -> AgentModelChoice + Copy + 'static,
    on_choose: impl Fn(AgentModelChoice) + Copy + 'static,
) -> impl IntoElement {
    let named = |choice: AgentModelChoice| {
        Tr(match choice {
            AgentModelChoice::Any => "settings.paired.any_enabled",
            AgentModelChoice::DefaultsOnly => "settings.paired.defaults_only",
            AgentModelChoice::PersonPicks => "settings.paired.let_me_pick",
        })
    };
    let control = segmented(
        "app.settings_paired.agent_model_choice",
        SegmentedStyle::Standard,
        AgentModelChoice::ALL.map(|choice| (choice.as_str(), None, named(choice))).into(),
        move || chosen().as_str(),
        move |value| AgentModelChoice::parse(value).into_iter().for_each(on_choose),
    );
    let about = move || match chosen() {
        AgentModelChoice::Any => tr("settings.paired.model_choice.about_any"),
        AgentModelChoice::DefaultsOnly => tr("settings.paired.model_choice.about_defaults"),
        AgentModelChoice::PersonPicks => tr("settings.paired.model_choice.about_pick"),
    };
    setting(Tr("settings.paired.model_choice.title"), about, control, crate::ui::compact())
}

/// Picks how agents and automatic routing may use one provider (`Allowed` / `Ask` / `Manual only`).
pub(super) fn provider_access_row(
    name: SharedString,
    chosen: impl Fn() -> AgentTeamAccess + Copy + 'static,
    on_choose: impl Fn(AgentTeamAccess) + Copy + 'static,
) -> impl IntoElement {
    let display = stored(name);
    let named = |access: AgentTeamAccess| {
        Tr(match access {
            AgentTeamAccess::Allowed => "settings.teams.providers.allowed",
            AgentTeamAccess::Ask => "settings.teams.providers.ask",
            AgentTeamAccess::ManualOnly => "settings.teams.providers.manual_only",
        })
    };
    let control = segmented_named(
        move || tr_args("settings.teams.providers.access_a11y", &[("name", &display.get())]),
        SegmentedStyle::Standard,
        AgentTeamAccess::ALL.map(|access| (access.as_str(), None, named(access))).into(),
        move || chosen().as_str(),
        move |value| AgentTeamAccess::parse(value).into_iter().for_each(on_choose),
    );
    let about = move || match chosen() {
        AgentTeamAccess::Allowed => tr("settings.teams.providers.about_allowed"),
        AgentTeamAccess::Ask => tr("settings.teams.providers.about_ask"),
        AgentTeamAccess::ManualOnly => tr("settings.teams.providers.about_manual_only"),
    };
    let glyph = Icon::of_agent(&display.get());
    let words = view().flex_row().items_center().gap_2p5().flex_1().min_w(px(0.0)).child(glyph_tile(glyph)).child(
        view()
            .flex_1()
            .min_w(px(0.0))
            .gap_0p5()
            .child(label(move || display.get(), Type::Body).font_weight(FontWeight::MEDIUM))
            .child(note(about)),
    );
    let stacked = crate::ui::compact() || grouped();
    if stacked {
        view().py_2p5().gap_2p5().child(words).child(control)
    } else {
        view().py_3().flex_row().items_center().gap_4().child(words).child(view().flex_shrink_0().child(control))
    }
}

fn providers_section(desk: Desk) -> impl IntoElement {
    let hosts = move || known_hosts(desk);
    let primary_settings =
        move || desk.primary_connected_host().or_else(|| hosts().first().copied()).and_then(|h| h.settings());
    let providers = computed(move || fleet_providers(desk, &hosts(), &desk.shared_config().agents));
    let rows = dynamic(move || {
        let list = providers.get();
        if list.is_empty() {
            return spaced(note(Tr("settings.teams.providers.empty"))).into_element();
        }
        let mut children: Vec<AnyElement> = Vec::with_capacity(list.len() * 2);
        for (idx, provider) in list.into_iter().enumerate() {
            if idx > 0 {
                children.push(rule().into_element());
            }
            let id = stored(provider.id);
            let name = SharedString::from(provider.name);
            let chosen = move || {
                let prefs = desk.shared_config().agents;
                effective_team_access(&prefs, primary_settings().as_ref(), &id.get())
            };
            let on_choose = move |access: AgentTeamAccess| {
                let provider_id = id.get();
                desk.update_agent_prefs(|p| {
                    let prev = p.team_access.get(&provider_id).map_or(0, |v| v.updated_ms);
                    p.team_access.insert(
                        provider_id,
                        SyncedText { updated_ms: bump_ms(prev), text: access.as_str().to_owned() },
                    );
                });
            };
            children.push(provider_access_row(name, chosen, on_choose).into_element());
        }
        view().children(children).into_element()
    });
    group_of_with_footnote(
        Tr("settings.teams.providers.title"),
        rows,
        group_footnote(Tr("settings.teams.providers.footnote")),
    )
}

fn host_sections(desk: Desk) -> impl IntoElement {
    let own = desk.own();
    match own {
        Some(host) => {
            let models = move || host.settings().map(|s| s.agent_model_choice()).unwrap_or_default();
            let keep = move |choice: AgentModelChoice| host.set("errand-defaults-only", choice.as_str());
            let approvals_foot = when(
                move || host.settings().is_some_and(|s| !s.unasked),
                || group_footnote(Tr("settings.teams.approvals.unasked_off_note")),
            );
            let approvals = group_of_with_footnote(
                Tr("settings.teams.approvals.title"),
                model_choice(models, keep),
                approvals_foot,
            );
            let limits = when(
                move || host.supports_board() && host.settings().is_some(),
                move || {
                    let max_live =
                        move || host.settings().map_or(icebow_proto::DEFAULT_TEAM_MAX_LIVE, |s| s.team_max_live);
                    let max_wakes =
                        move || host.settings().map_or(icebow_proto::DEFAULT_TEAM_MAX_WAKES, |s| s.team_max_wakes);
                    let live_control = segmented(
                        "app.settings_paired.max_live_sessions_per_team",
                        SegmentedStyle::Standard,
                        vec![("4", None, "4"), ("8", None, "8"), ("16", None, "16"), ("32", None, "32")],
                        move || match max_live() {
                            v if v <= 4 => "4",
                            v if v <= 8 => "8",
                            v if v <= 16 => "16",
                            _ => "32",
                        },
                        move |v| host.set("team_max_live", v),
                    );
                    let wakes_control = segmented(
                        "app.settings_paired.automatic_board_wakes_before_pause",
                        SegmentedStyle::Standard,
                        vec![("12", None, "12"), ("24", None, "24"), ("50", None, "50"), ("100", None, "100")],
                        move || match max_wakes() {
                            v if v <= 12 => "12",
                            v if v <= 24 => "24",
                            v if v <= 50 => "50",
                            _ => "100",
                        },
                        move |v| host.set("team_max_wakes", v),
                    );
                    group_of(
                        Tr("settings.teams.limits.title"),
                        view()
                            .child(setting(
                                Tr("settings.paired.team_live.title"),
                                Tr("settings.paired.team_live.about"),
                                live_control,
                                crate::ui::compact(),
                            ))
                            .child(rule())
                            .child(setting(
                                Tr("settings.paired.team_wakes.title"),
                                Tr("settings.paired.team_wakes.about"),
                                wakes_control,
                                crate::ui::compact(),
                            )),
                    )
                },
            );
            view().child(approvals).child(limits).into_element()
        }
        None => {
            let host_name = move || called(desk.current());
            note(move || tr_args("settings.teams.limits.host_only_note", &[("host", &host_name())])).into_element()
        }
    }
}

pub(super) fn teams(desk: Desk) -> impl IntoElement {
    desk.look_all_settings();
    view().gap_3().child(offline_sync_note(desk)).child(providers_section(desk)).child(host_sections(desk))
}
