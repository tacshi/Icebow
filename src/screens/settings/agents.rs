//! Settings → Agents: agent discovery, default selection, install priority and source,
//! managed copy lifecycle, account sign-in/out, live quota, per-agent options, and failover order.

use crate::i18n::said;
use std::rc::Rc;

use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentOffer, AgentOption, AgentSource, AgentTeamAccess, Call, Fetched, HostSettings,
    SyncedAgentPrefs, SyncedBool, SyncedStringList, SyncedText, SyncedU64,
};
use nsh_base::theme;
use nsh_core::{element::IntoChild, prelude::*};

use super::workspace::{Open, called, known_hosts, offline_sync_note};
use crate::{
    desk::{Desk, shared::bump_ms},
    host::Host,
    i18n::{Tr, l, tr, tr_args, tr_args_string, tr_string},
    timeline,
    ui::{
        AgentRow, Icon, NavFocusable, Pick, PickStyle, STRONG, Type, UseTicketAction, agent_split, dialog_frame,
        file_size, glyph_tile, group_of, icon, introduced, kept_field, label, listed, note, pick, product_name,
        quota_details_with, refresh_spin, row_button, rule, setting, settings_input, small_icon_button,
        small_refresh_button, tile_row, toggle,
    },
};

/// Whether an agent waits to be signed in, with a way to do it here.
pub(super) fn signs_in(agent: &AgentOffer) -> bool {
    agent.found && agent.signed_in == Some(false) && !agent.sign_ins.is_empty()
}

/// The model an agent runs, as it names it (`Gemini 4 Neon`), from its Model option.
fn model_named(options: &[AgentOption]) -> SharedString {
    let Some(model) = options.iter().find(|option| option.category.eq_ignore_ascii_case("model")) else {
        return SharedString::default();
    };
    let value = if model.chosen.is_empty() { &model.current } else { &model.chosen };
    let named = model.choices.iter().find(|choice| &choice.value == value).map(|choice| &choice.name);
    said(named.unwrap_or(value))
}

pub(super) fn custom_agent_row(settings: &HostSettings) -> AgentRow {
    let usual = settings.usual_agent();
    AgentRow {
        key: AGENT_CUSTOM.into(),
        glyph: Icon::Terminal,
        name: tr("settings.agents.another_agent"),
        version: SharedString::default(),
        says: match (settings.command.trim(), settings.taking.as_deref()) {
            ("", Some(taking)) if usual == AGENT_CUSTOM => taking.to_owned().into(),
            ("", _) => tr("settings.agents.another_agent_about"),
            (command, _) => command.to_owned().into(),
        },
        usual: usual == AGENT_CUSTOM,
        disabled: false,
        toggleable: false,
        act: SharedString::default(),
        quota: None,
        model: SharedString::default(),
    }
}

fn effective_source(agent: &AgentOffer) -> AgentSource {
    match agent.active_source {
        AgentSource::Auto if !agent.found => AgentSource::Auto,
        AgentSource::Auto if !agent.version.is_empty() => AgentSource::Managed,
        AgentSource::Auto => AgentSource::Global,
        other => other,
    }
}

pub(super) fn agent_rows(settings: &HostSettings, changes: bool) -> Vec<AgentRow> {
    let usual = settings.usual_agent();
    let known = settings.agents.iter().map(|agent| {
        let is_usual = agent.found && !agent.disabled && agent.id == usual;
        let options = if is_usual && !settings.options.is_empty() { &settings.options } else { &agent.options };
        let active = effective_source(agent);
        AgentRow {
            key: agent.id.clone().into(),
            glyph: Icon::of_agent(&agent.name),
            name: agent.name.clone().into(),
            version: if active == AgentSource::Managed {
                agent.version.clone().into()
            } else {
                SharedString::default()
            },
            says: agent_says(agent).into(),
            usual: is_usual,
            disabled: agent.found && agent.disabled,
            toggleable: agent.found,
            act: match () {
                _ if agent.installing => SharedString::default(),
                _ if agent.disabled => SharedString::default(),
                _ if signs_in(agent) => tr("common.sign_in"),
                _ if !changes || !agent.installable => SharedString::default(),
                _ if !agent.found
                    && (agent.needs_adapter || matches!(agent.source, AgentSource::Auto | AgentSource::Managed)) =>
                {
                    tr("common.install")
                }
                _ if active == AgentSource::Managed && !agent.latest.is_empty() => tr("common.update"),
                _ => SharedString::default(),
            },
            quota: if agent.disabled { None } else { agent.quota.clone() },
            model: model_named(options),
        }
    });
    let has_custom = !settings.command.trim().is_empty() || usual == AGENT_CUSTOM;
    known.chain(has_custom.then(|| custom_agent_row(settings))).collect()
}

/// How much of a download has come, as "23.1 MB of 48.2 MB" once its size is known; nothing
/// before any of it has.
pub(in crate::screens) fn arrived(fetched: &Fetched) -> String {
    match (fetched.done, fetched.of) {
        (0, _) => String::new(),
        (done, 0) => file_size(done),
        (done, of) => tr_args_string("common.size_of", &[("done", &file_size(done)), ("total", &file_size(of))]),
    }
}

/// What a row says of an agent: what is happening to it, or who it is signed in as, and where it
/// comes from.
fn agent_says(agent: &AgentOffer) -> String {
    let doing = match (agent.installing, agent.version.is_empty()) {
        (true, false) => Some(tr_string("settings.agents.updating")),
        (true, true) => Some(tr_string("settings.agents.installing")),
        _ => None,
    };
    if let Some(doing) = doing {
        let come = agent.fetched.as_ref().map(arrived).unwrap_or_default();
        return if come.is_empty() { doing } else { format!("{doing} {come}") };
    }
    if !agent.trouble.is_empty() {
        return agent.trouble.clone();
    }
    if !agent.found {
        if agent.needs_adapter {
            return tr_args_string("settings.agents.needs_adapter", &[("id", &agent.id)]);
        }
        return match agent.source {
            AgentSource::Global => tr_string("settings.agents.not_on_path"),
            AgentSource::Managed => tr_string("settings.agents.managed_not_installed"),
            AgentSource::Custom if agent.custom_path.trim().is_empty() => tr_string("settings.agents.no_custom_path"),
            AgentSource::Custom => tr_string("settings.agents.custom_path_missing"),
            AgentSource::Auto => tr_string("settings.agents.not_installed"),
        };
    }
    if agent.disabled {
        return tr_string("settings.agents.turned_off");
    }
    let signed = match agent.signed_in {
        Some(false) => Some(tr_string("settings.agents.not_signed_in")),
        Some(true) if !agent.account.is_empty() => Some(agent.account.clone()),
        Some(true) => Some(tr_string("settings.agents.signed_in")),
        None => None,
    };
    let from = match effective_source(agent) {
        AgentSource::Global => tr_string("settings.agents.source.global"),
        AgentSource::Custom => tr_string("settings.agents.source.custom"),
        AgentSource::Managed | AgentSource::Auto => match (agent.version.is_empty(), agent.latest.is_empty()) {
            (false, false) => tr_args_string("settings.agents.own_copy_update", &[("version", &agent.latest)]),
            (false, true) => tr_string("settings.agents.own_copy"),
            (true, _) => tr_string("settings.agents.source.global"),
        },
    };
    signed.into_iter().chain([from]).collect::<Vec<_>>().join(" \u{b7} ")
}

pub(super) fn agent(desk: Desk, open: Open) -> impl IntoElement {
    desk.look_all_settings();
    agents_body(desk, open)
}

fn effective_default_agent(prefs: &SyncedAgentPrefs, primary: Option<&HostSettings>) -> String {
    if prefs.default_agent.updated_ms > 0 {
        let trimmed = prefs.default_agent.text.trim();
        if trimmed.is_empty() { AGENT_AUTO.to_owned() } else { trimmed.to_owned() }
    } else {
        primary.map(|s| s.agent.clone()).filter(|s| !s.is_empty()).unwrap_or_else(|| AGENT_AUTO.to_owned())
    }
}

fn effective_guardian(prefs: &SyncedAgentPrefs, primary: Option<&HostSettings>) -> bool {
    if prefs.guardian.updated_ms > 0 { prefs.guardian.value } else { primary.is_none_or(|s| s.guardian) }
}

fn effective_auto_failover(prefs: &SyncedAgentPrefs, primary: Option<&HostSettings>) -> bool {
    if prefs.auto_failover.updated_ms > 0 {
        prefs.auto_failover.value
    } else {
        primary.is_some_and(|s| s.auto_failover)
    }
}

fn effective_compact_at(prefs: &SyncedAgentPrefs, primary: Option<&HostSettings>) -> u64 {
    if prefs.compact_at.updated_ms > 0 { prefs.compact_at.value } else { primary.map_or(0, |s| s.compact_at) }
}

fn effective_failover_order(prefs: &SyncedAgentPrefs, primary: Option<&HostSettings>) -> Vec<String> {
    if prefs.failover_order.updated_ms > 0 {
        prefs.failover_order.items.clone()
    } else {
        primary.map(|s| s.failover_order.clone()).unwrap_or_default()
    }
}

fn merged_agent_says(entries: &[(String, bool, Option<&AgentOffer>)]) -> String {
    let mut ready = Vec::new();
    let mut sign_in_names = Vec::new();
    let mut off_names = Vec::new();
    let mut installing_names = Vec::new();
    for (name, connected, offer) in entries {
        if !*connected {
            continue;
        }
        let Some(agent) = offer else { continue };
        if agent.installing {
            installing_names.push(name.as_str());
        } else if !agent.found {
            continue;
        } else if agent.disabled {
            off_names.push(name.as_str());
        } else if agent.signed_in == Some(false) {
            sign_in_names.push(name.as_str());
        } else {
            ready.push(name.as_str());
        }
    }
    if !installing_names.is_empty() {
        let hosts = installing_names.join(", ");
        return tr_args_string("settings.agents.merged.installing_on", &[("hosts", &hosts)]);
    }
    if ready.len() == entries.len() && entries.len() > 1 {
        return tr_args_string("settings.agents.merged.ready_on_count", &[("count", &ready.len())]);
    }
    if !ready.is_empty() {
        let base = if ready.len() == 1 {
            if entries.len() == 1 {
                tr_string("settings.agents.merged.ready")
            } else {
                tr_args_string("settings.agents.merged.only_on", &[("host", &ready[0])])
            }
        } else {
            let hosts = ready.join(", ");
            tr_args_string("settings.agents.merged.ready_on", &[("hosts", &hosts)])
        };
        if !sign_in_names.is_empty() {
            let hosts = sign_in_names.join(", ");
            let extra = tr_args_string("settings.agents.merged.sign_in_on", &[("hosts", &hosts)]);
            return format!("{base} \u{00b7} {extra}");
        }
        if !off_names.is_empty() {
            let hosts = off_names.join(", ");
            let extra = tr_args_string("settings.agents.merged.off_on", &[("hosts", &hosts)]);
            return format!("{base} \u{00b7} {extra}");
        }
        return base;
    }
    if !sign_in_names.is_empty() {
        let hosts = sign_in_names.join(", ");
        return tr_args_string("settings.agents.merged.sign_in_on", &[("hosts", &hosts)]);
    }
    if !off_names.is_empty() {
        let hosts = off_names.join(", ");
        return tr_args_string("settings.agents.merged.turned_off_on", &[("hosts", &hosts)]);
    }
    tr_string("settings.agents.not_installed")
}

fn merged_catalog_rows(desk: Desk, hosts: &[Host]) -> Vec<AgentRow> {
    if hosts.len() == 1 {
        let host = hosts[0];
        let settings = host.settings().unwrap_or_default();
        return agent_rows(&settings, !host.elsewhere());
    }
    let prefs = desk.shared_config().agents;
    let primary_host = desk.primary_connected_host().or_else(|| hosts.first().copied());
    let primary_settings = primary_host.and_then(|h| h.settings());
    let default_id = effective_default_agent(&prefs, primary_settings.as_ref());
    let snapshots: Vec<(Host, String, bool, HostSettings)> =
        hosts.iter().map(|&h| (h, called(h).to_string(), h.connected(), h.settings().unwrap_or_default())).collect();
    let mut ids: Vec<String> = Vec::new();
    for (_, _, _, s) in &snapshots {
        for agent in &s.agents {
            if !ids.iter().any(|id| id == &agent.id) {
                ids.push(agent.id.clone());
            }
        }
    }
    let mut rows: Vec<AgentRow> = ids
        .into_iter()
        .filter_map(|id| {
            let entries: Vec<(String, bool, Option<&AgentOffer>)> = snapshots
                .iter()
                .map(|(_, name, connected, s)| (name.clone(), *connected, s.agents.iter().find(|a| a.id == id)))
                .collect();
            let rep = entries
                .iter()
                .filter_map(|(_, connected, o)| (*connected).then_some(*o).flatten())
                .find(|a| a.found && !a.disabled && a.signed_in != Some(false))
                .or_else(|| entries.iter().filter_map(|(_, _, o)| *o).find(|a| a.found && !a.disabled))
                .or_else(|| entries.iter().filter_map(|(_, _, o)| *o).next())?;
            let model_opt = entries
                .iter()
                .filter_map(|(_, _, o)| *o)
                .find(|a| !a.options.is_empty())
                .map(|a| a.options.as_slice())
                .unwrap_or(&[]);
            let synced_model = prefs
                .options
                .get(&format!("{}:model", rep.name))
                .filter(|v| v.updated_ms > 0 && !v.text.is_empty())
                .map(|v| {
                    model_opt
                        .iter()
                        .find(|o| o.category.eq_ignore_ascii_case("model") || o.id.eq_ignore_ascii_case("model"))
                        .and_then(|o| o.choices.iter().find(|c| c.value == v.text))
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| v.text.clone())
                })
                .map(SharedString::from)
                .unwrap_or_else(|| model_named(model_opt));
            let any_found_enabled = entries.iter().any(|(_, c, o)| *c && o.is_some_and(|a| a.found && !a.disabled));
            let any_found = entries.iter().any(|(_, c, o)| *c && o.is_some_and(|a| a.found));
            let quota = entries
                .iter()
                .filter_map(|(_, c, o)| (*c).then_some(*o).flatten())
                .find(|a| a.found && !a.disabled && a.quota.is_some())
                .and_then(|a| a.quota.clone());
            Some(AgentRow {
                key: id.clone().into(),
                glyph: Icon::of_agent(&rep.name),
                name: rep.name.clone().into(),
                version: SharedString::default(),
                says: merged_agent_says(&entries).into(),
                usual: default_id == id && any_found_enabled,
                disabled: any_found && !any_found_enabled,
                toggleable: false,
                act: SharedString::default(),
                quota,
                model: synced_model,
            })
        })
        .collect();
    if let Some(own) = desk.own() {
        let s = own.settings().unwrap_or_default();
        if !s.command.trim().is_empty() || s.usual_agent() == AGENT_CUSTOM {
            rows.push(custom_agent_row(&s));
        }
    }
    rows
}

/// Which commands new sessions run without asking, for every computer paired.
pub(super) fn guardian_setting(desk: Desk) -> impl IntoElement {
    let settings = move || {
        desk.primary_connected_host().or_else(|| known_hosts(desk).first().copied()).and_then(|host| host.settings())
    };
    let choices = move || {
        vec![
            Pick {
                key: "true".into(),
                name: tr("settings.agents.guardian.auto_review"),
                about: tr("settings.agents.guardian.auto_review_about"),
            },
            Pick {
                key: "false".into(),
                name: tr("settings.agents.guardian.ask"),
                about: tr("settings.agents.guardian.ask_about"),
            },
        ]
    };
    setting(
        Tr("settings.agents.guardian.title"),
        Tr("settings.agents.guardian.about"),
        pick(
            PickStyle::Standard,
            l("settings.agents.guardian.title"),
            choices,
            move || {
                SharedString::from(if effective_guardian(&desk.shared_config().agents, settings().as_ref()) {
                    "true"
                } else {
                    "false"
                })
            },
            || false,
            move |value: &SharedString| {
                let on = value.as_str() == "true";
                desk.update_agent_prefs(|p| {
                    p.guardian = SyncedBool { updated_ms: bump_ms(p.guardian.updated_ms), value: on };
                });
            },
        ),
        false,
    )
}

fn agents_body(desk: Desk, open: Open) -> impl IntoElement {
    let hosts = move || known_hosts(desk);
    let primary_host = move || desk.primary_connected_host().or_else(|| hosts().first().copied());
    let primary_settings = move || primary_host().and_then(|h| h.settings());
    let prefs = move || desk.shared_config().agents;
    let none = when(
        move || {
            let list = hosts();
            !list.is_empty()
                && list.iter().all(|h| {
                    h.settings().is_some_and(|s| s.agents.iter().all(|a| !a.found || a.disabled) && s.taking.is_none())
                })
        },
        || note(Tr("settings.agents.none_installed")),
    );
    let checked = move || {
        let list = hosts();
        let checks = list.iter().filter_map(|h| h.settings().map(|s| (h.now_ms(), s.checked_ms)));
        // Each by its own computer's clock, so the latest is the one the least time ago.
        let best = checks.filter(|(_, at)| *at > 0).min_by(|a, b| (a.0 - a.1 as f64).total_cmp(&(b.0 - b.1 as f64)));
        match best {
            Some((now, at)) => {
                let ago = timeline::ago(now, at).to_lowercase();
                tr_args("settings.agents.checked_ago", &[("ago", &ago)])
            }
            _ => tr("settings.agents.checked_not_yet"),
        }
    };
    let spin = refresh_spin(move || hosts().iter().any(Host::checking_agents));
    let check_all = move || {
        spin.trigger();
        for h in untracked(hosts) {
            if h.connected() {
                h.check_agents();
            }
        }
    };
    let head = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(view().flex_1().min_w(px(0.0)).child(note(checked).number_of_lines(1)))
        .child(small_refresh_button(|| tr("settings.agents.check_again"), spin).on_press(check_all).nav_focus_in_trap(
            2,
            10,
            false,
            move || {
                check_all();
                true
            },
        ));
    let failover_choices = move || {
        vec![
            Pick {
                key: "false".into(),
                name: tr("settings.agents.failover.ask"),
                about: tr("settings.agents.failover.ask_about"),
            },
            Pick {
                key: "true".into(),
                name: tr("settings.agents.failover.automatic"),
                about: tr("settings.agents.failover.automatic_about"),
            },
        ]
    };
    let failover = setting(
        Tr("settings.agents.failover.title"),
        Tr("settings.agents.failover.about"),
        pick(
            PickStyle::Standard,
            l("settings.agents.failover.title"),
            failover_choices,
            move || {
                SharedString::from(if effective_auto_failover(&prefs(), primary_settings().as_ref()) {
                    "true"
                } else {
                    "false"
                })
            },
            || false,
            move |value: &SharedString| {
                let on = value.as_str() == "true";
                desk.update_agent_prefs(|p| {
                    p.auto_failover = SyncedBool { updated_ms: bump_ms(p.auto_failover.updated_ms), value: on };
                });
            },
        ),
        false,
    );
    let compact_choices = move || {
        [
            ("0", "settings.agents.compact.default", "settings.agents.compact.default_about"),
            ("500000", "settings.agents.compact.500k", "settings.agents.compact.500k_about"),
            ("300000", "settings.agents.compact.300k", "settings.agents.compact.300k_about"),
            ("200000", "settings.agents.compact.200k", "settings.agents.compact.200k_about"),
        ]
        .map(|(key, name, about)| Pick { key: key.into(), name: tr(name), about: tr(about) })
        .to_vec()
    };
    let compaction = setting(
        Tr("settings.agents.compact.title"),
        Tr("settings.agents.compact.about"),
        pick(
            PickStyle::Standard,
            l("settings.agents.compact.title"),
            compact_choices,
            move || SharedString::from(effective_compact_at(&prefs(), primary_settings().as_ref()).to_string()),
            || false,
            move |value: &SharedString| {
                if let Ok(at) = value.parse::<u64>() {
                    desk.update_agent_prefs(|p| {
                        p.compact_at = SyncedU64 { updated_ms: bump_ms(p.compact_at.updated_ms), value: at };
                    });
                }
            },
        ),
        false,
    );
    let fleet_synth_settings = move || {
        let p = prefs();
        let prim = primary_settings();
        let mut agents: Vec<AgentOffer> = Vec::new();
        for h in hosts() {
            if let Some(s) = h.settings() {
                for mut a in s.agents.into_iter().filter(|a| a.found && !a.disabled) {
                    if !agents.iter().any(|existing| existing.id == a.id) {
                        a.team_access = super::teams::effective_team_access(&p, prim.as_ref(), &a.id);
                        agents.push(a);
                    }
                }
            }
        }
        HostSettings {
            agents,
            auto_failover: effective_auto_failover(&p, prim.as_ref()),
            failover_order: effective_failover_order(&p, prim.as_ref()),
            ..HostSettings::default()
        }
    };
    let show_order = computed(move || {
        let s = fleet_synth_settings();
        s.auto_failover && s.agents.len() >= 2
    });
    let set_order = move |csv: String| {
        let items: Vec<String> = csv.split(',').map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
        desk.update_agent_prefs(|p| {
            p.failover_order = SyncedStringList { updated_ms: bump_ms(p.failover_order.updated_ms), items };
        });
    };
    let failover_order = when(
        move || show_order.get(),
        move || {
            let resolved = computed(move || resolved_failover_order(&fleet_synth_settings()));
            dynamic(move || {
                let (included, excluded) = resolved.get();
                let current_ids: Vec<String> = included.iter().map(|agent| agent.id.clone()).collect();
                let count = included.len();
                let mut active_rank = 0usize;
                let rows: Vec<AnyElement> = included
                    .into_iter()
                    .enumerate()
                    .map(|(index, agent)| {
                        let up_ids = current_ids.clone();
                        let down_ids = current_ids.clone();
                        let remove_ids = current_ids.clone();
                        let remove_id = agent.id.clone();
                        let up_ids_nav = up_ids.clone();
                        let down_ids_nav = down_ids.clone();
                        let remove_ids_nav = remove_ids.clone();
                        let remove_id_nav = remove_id.clone();
                        let controls = view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .child((index > 0).then(|| {
                                small_icon_button(Icon::ChevronUp, l("settings.agents.failover.move_up"))
                                    .on_press(move || set_order(move_in_order(&up_ids, index, -1)))
                                    .nav_focus_in_trap(2, 30, false, move || {
                                        set_order(move_in_order(&up_ids_nav, index, -1));
                                        true
                                    })
                            }))
                            .child((index + 1 < count).then(|| {
                                small_icon_button(Icon::ChevronDown, l("settings.agents.failover.move_down"))
                                    .on_press(move || set_order(move_in_order(&down_ids, index, 1)))
                                    .nav_focus_in_trap(2, 31, false, move || {
                                        set_order(move_in_order(&down_ids_nav, index, 1));
                                        true
                                    })
                            }))
                            .child((count > 1).then(|| {
                                small_icon_button(Icon::Close, l("settings.agents.failover.exclude"))
                                    .on_press(move || set_order(remove_from_order(&remove_ids, &remove_id)))
                                    .nav_focus_in_trap(2, 32, false, move || {
                                        set_order(remove_from_order(&remove_ids_nav, &remove_id_nav));
                                        true
                                    })
                            }));
                        let under = match agent.team_access {
                            AgentTeamAccess::Allowed => {
                                let label = if active_rank == 0 {
                                    tr("settings.agents.failover.first_choice")
                                } else {
                                    tr_args("settings.agents.failover.fallback_n", &[("index", &active_rank)])
                                };
                                active_rank += 1;
                                label
                            }
                            AgentTeamAccess::Ask => tr("settings.agents.failover.skipped_ask"),
                            AgentTeamAccess::ManualOnly => tr("settings.agents.failover.skipped_manual_only"),
                        };
                        listed(Icon::of_agent(&agent.name), agent.name.clone(), under, || false, controls)
                            .into_element()
                    })
                    .collect();
                let add_back = (!excluded.is_empty()).then(|| {
                    let add_buttons: Vec<AnyElement> = excluded
                        .into_iter()
                        .map(|agent| {
                            let ids = current_ids.clone();
                            let id = agent.id.clone();
                            let ids_nav = ids.clone();
                            let id_nav = id.clone();
                            let name = agent.name.clone();
                            row_button(move || tr_args("settings.agents.failover.include", &[("name", &name)]), false)
                                .on_press(move || set_order(add_to_order(&ids, &id)))
                                .nav_focus_in_trap(2, 35, false, move || {
                                    set_order(add_to_order(&ids_nav, &id_nav));
                                    true
                                })
                                .into_element()
                        })
                        .collect();
                    view().flex_row().flex_wrap().gap_2().pt_1().children(add_buttons)
                });
                let has_restricted = fleet_synth_settings().agents.iter().any(|a| !a.team_access.allows_auto());
                let restricted_note =
                    has_restricted.then(|| view().pt_1().child(note(Tr("settings.agents.failover.restricted_note"))));
                group_of(
                    Tr("settings.agents.failover.order_title"),
                    view().gap_1().children(rows).child(add_back).child(restricted_note),
                )
                .into_element()
            })
        },
    );
    let install_priority = when(
        move || desk.own().is_some(),
        move || {
            let priority_choices = move || {
                vec![
                    Pick {
                        key: "true".into(),
                        name: tr("settings.agents.source.global"),
                        about: tr("settings.agents.priority.global_about"),
                    },
                    Pick {
                        key: "false".into(),
                        name: tr("settings.agents.source.managed"),
                        about: tr("settings.agents.priority.managed_about"),
                    },
                ]
            };
            setting(
                Tr("settings.agents.priority.title"),
                Tr("settings.agents.priority.about"),
                pick(
                    PickStyle::Standard,
                    l("settings.agents.priority.title"),
                    priority_choices,
                    move || {
                        SharedString::from(
                            if desk.own().and_then(|h| h.settings()).is_none_or(|s| s.prefers_global_agents()) {
                                "true"
                            } else {
                                "false"
                            },
                        )
                    },
                    || false,
                    move |value: &SharedString| {
                        if let Some(own) = desk.own() {
                            own.set("prefer_global_agents", value);
                        }
                    },
                ),
                false,
            )
        },
    );
    let picked: Signal<SharedString> = signal(SharedString::default());
    let pinned: Signal<Vec<String>> = signal(Vec::new());
    let add_open = signal(false);
    let add_query = signal(String::new());
    let open_add = move || {
        add_query.set(String::new());
        add_open.set(true);
    };
    let close_add = move || {
        add_open.set(false);
        add_query.set(String::new());
    };
    let pin_and_select = move |id: String| {
        pinned.update(|list| {
            if !list.iter().any(|existing| existing == &id) {
                list.push(id.clone());
            }
        });
        picked.set(SharedString::from(id));
        close_add();
    };
    let rows = move || configured_catalog_rows(desk, &hosts(), &pinned.get());
    let act = move |key: &SharedString| {
        let Some(host) = untracked(|| {
            let list = hosts();
            if list.len() == 1 { list.first().copied() } else { desk.own() }
        }) else {
            return;
        };
        let agent = host.settings().unwrap_or_default().agents.into_iter().find(|agent| *agent.id == **key);
        match agent.filter(signs_in).and_then(|agent| agent.sign_ins.first().cloned()) {
            Some(way) => sign_in(host, open, key, &way.id),
            None => host.command(Call::InstallAgent { agent: key.to_string() }),
        }
    };
    let on_toggle = move |key: &SharedString, enabled: bool| {
        let list = untracked(hosts);
        if list.len() == 1 {
            list[0].set(&format!("agent-disabled:{key}"), if enabled { "false" } else { "true" });
        }
    };
    view()
        .gap_3()
        .child(offline_sync_note(desk))
        .child(none)
        .child(head)
        .child(install_priority)
        .child(guardian_setting(desk))
        .child(compaction)
        .child(failover)
        .child(failover_order)
        .child(agent_split(rows, picked, open_add, act, on_toggle, move |key| merged_agent_body(desk, open, key)))
        .child(when(
            move || add_open.get(),
            move || add_agent_modal(desk, hosts, pinned, add_query, close_add, pin_and_select),
        ))
}

/// Whether an agent has presence or configuration on a host and therefore belongs directly in the
/// Settings → Agents rail rather than the Add Agent catalog.
pub(super) fn is_configured_agent(agent: &AgentOffer) -> bool {
    agent.found
        || agent.installing
        || !agent.trouble.is_empty()
        || agent.needs_adapter
        || !agent.version.is_empty()
        || agent.source != AgentSource::Auto
        || !agent.custom_path.trim().is_empty()
}

fn configured_catalog_rows(desk: Desk, hosts: &[Host], pinned: &[String]) -> Vec<AgentRow> {
    let mut active_ids: Vec<String> = Vec::new();
    for &h in hosts {
        if let Some(s) = h.settings() {
            for agent in &s.agents {
                if is_configured_agent(agent) && !active_ids.iter().any(|id| id == &agent.id) {
                    active_ids.push(agent.id.clone());
                }
            }
        }
    }
    let all = merged_catalog_rows(desk, hosts);
    let mut kept: Vec<AgentRow> = all
        .into_iter()
        .filter(|row| {
            row.key.as_str() == AGENT_CUSTOM
                || active_ids.iter().any(|id| id == row.key.as_str())
                || pinned.iter().any(|id| id == row.key.as_str())
        })
        .collect();
    if pinned.iter().any(|id| id == AGENT_CUSTOM) && !kept.iter().any(|row| row.key.as_str() == AGENT_CUSTOM) {
        let s = desk
            .own()
            .or_else(|| desk.primary_connected_host())
            .or_else(|| hosts.first().copied())
            .and_then(|h| h.settings())
            .unwrap_or_default();
        kept.push(custom_agent_row(&s));
    }
    kept
}

#[derive(Clone, PartialEq)]
struct AvailableAgent {
    id: String,
    name: String,
    install_host: Option<Host>,
    installable_anywhere: bool,
}

fn available_to_add(desk: Desk, hosts: &[Host], pinned: &[String]) -> Vec<AvailableAgent> {
    let mut configured_ids: Vec<String> = pinned.to_vec();
    let snapshots: Vec<(Host, HostSettings)> = hosts.iter().map(|&h| (h, h.settings().unwrap_or_default())).collect();
    for (_, s) in &snapshots {
        for agent in &s.agents {
            if is_configured_agent(agent) && !configured_ids.iter().any(|id| id == &agent.id) {
                configured_ids.push(agent.id.clone());
            }
        }
    }
    let local_host = if hosts.len() == 1 {
        hosts.first().copied().filter(|h| !h.elsewhere() && h.connected())
    } else {
        desk.own().filter(|h| h.connected())
    };
    let mut out = Vec::new();
    for (_, s) in &snapshots {
        for agent in &s.agents {
            if configured_ids.iter().any(|id| id == &agent.id) || out.iter().any(|a: &AvailableAgent| a.id == agent.id)
            {
                continue;
            }
            let install_host = local_host.filter(|h| {
                h.settings().is_some_and(|hs| {
                    hs.agents.iter().any(|a| a.id == agent.id && a.installable && !a.installing && !a.found)
                })
            });
            let installable_anywhere = snapshots
                .iter()
                .any(|(h, hs)| h.connected() && hs.agents.iter().any(|a| a.id == agent.id && a.installable));
            out.push(AvailableAgent {
                id: agent.id.clone(),
                name: agent.name.clone(),
                install_host,
                installable_anywhere,
            });
        }
    }
    out
}

fn matches_agent_query(query: &str, name: &str, id: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let hay = format!("{} {}", name.to_lowercase(), id.to_lowercase());
    q.split_whitespace().all(|word| hay.contains(word))
}

fn add_agent_modal(
    desk: Desk,
    hosts: impl Fn() -> Vec<Host> + Copy + 'static,
    pinned: Signal<Vec<String>>,
    query: Signal<String>,
    on_close: impl Fn() + Copy + 'static,
    on_pick: impl Fn(String) + Copy + 'static,
) -> AnyElement {
    let search =
        settings_input(Tr("settings.agents.search_placeholder"), tr("settings.agents.search_placeholder"), false)
            .test_id("agents-add-search")
            .auto_capitalize(AutoCapitalize::None)
            .auto_correct(false)
            .value(move || query.get())
            .on_change(move |v: &str| query.set(v.to_owned()));

    // Rows made again lose a press already on its way to them, so they are only when what they show
    // changes, not whenever a host says anything of its settings (as when it has checked its agents).
    let offered = computed(move || {
        let q = query.get();
        let available: Vec<AvailableAgent> = available_to_add(desk, &hosts(), &pinned.get())
            .into_iter()
            .filter(|a| {
                let product = product_name(&a.id).unwrap_or_default();
                matches_agent_query(&q, &format!("{} {product}", a.name), &a.id)
            })
            .collect();
        let custom_title = tr("settings.agents.another_agent");
        let show_custom = matches_agent_query(&q, &format!("{custom_title} custom acp command"), AGENT_CUSTOM);
        (available, show_custom)
    });
    let list = dynamic(move || {
        let (available, show_custom) = offered.get();
        let custom_title = tr("settings.agents.another_agent");
        let custom_about = tr("settings.agents.another_agent_about");
        untracked(move || {
            let mut col = view().gap_4().test_id("agents-add-picker");
            let mut focus = 100u16;
            let has_available = !available.is_empty();
            if has_available {
                let mut rows = view();
                for agent in available {
                    let id_pick = agent.id.clone();
                    let id_nav = agent.id.clone();
                    let name = SharedString::from(agent.name.clone());
                    let comes = if agent.install_host.is_some() || agent.installable_anywhere {
                        tr("settings.agents.picker_installable")
                    } else {
                        tr("settings.agents.picker_local_only")
                    };
                    let subtitle = introduced(&agent.id, comes);
                    let lead = glyph_tile(Icon::of_agent(&agent.name));
                    let tid = format!("agents-add-{}", agent.id);
                    if let Some(host) = agent.install_host {
                        let id_install = agent.id.clone();
                        let id_install_nav = agent.id.clone();
                        let install_spoken = SharedString::from(format!("{} {}", tr("common.install"), agent.name));
                        let pick_row = tile_row(lead, name, note(subtitle).number_of_lines(2), view())
                            .test_id(&tid)
                            .on_press(move || on_pick(id_pick.clone()))
                            .nav_focus_in_trap(0, focus, false, move || {
                                on_pick(id_nav.clone());
                                true
                            });
                        let install_btn = row_button(Tr("common.install"), false)
                            .test_id(&format!("agents-install-{}", agent.id))
                            .accessibility_label(move || Some(install_spoken.clone()))
                            .on_press(move || {
                                host.command(Call::InstallAgent { agent: id_install.clone() });
                                on_pick(id_install.clone());
                            })
                            .nav_focus_in_trap(0, focus + 1, false, move || {
                                host.command(Call::InstallAgent { agent: id_install_nav.clone() });
                                on_pick(id_install_nav.clone());
                                true
                            });
                        rows = rows.child(
                            view()
                                .mx(px(-6.0))
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(pick_row)
                                .child(view().flex_shrink_0().pr_1p5().child(install_btn)),
                        );
                        focus += 2;
                    } else {
                        let end = view()
                            .flex_shrink_0()
                            .text_color(crate::ui::paint::MUTED_FG)
                            .child(icon(Icon::ChevronRight, 14.0));
                        let pick_row = tile_row(lead, name, note(subtitle).number_of_lines(2), end)
                            .test_id(&tid)
                            .on_press(move || on_pick(id_pick.clone()))
                            .nav_focus_in_trap(0, focus, false, move || {
                                on_pick(id_nav.clone());
                                true
                            });
                        rows = rows.child(view().mx(px(-6.0)).child(pick_row));
                        focus += 1;
                    }
                }
                col = col.child(
                    view()
                        .gap_1()
                        .child(
                            label(Tr("settings.agents.picker_available"), Type::Meta)
                                .px_1()
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(rows),
                );
            }
            if show_custom {
                let end =
                    view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronRight, 14.0));
                let custom_row =
                    tile_row(glyph_tile(Icon::Terminal), custom_title, note(custom_about).number_of_lines(2), end)
                        .test_id("agents-add-custom")
                        .on_press(move || on_pick(AGENT_CUSTOM.to_owned()))
                        .nav_focus_in_trap(0, focus, false, move || {
                            on_pick(AGENT_CUSTOM.to_owned());
                            true
                        });
                col = col.child(
                    view()
                        .gap_1()
                        .child(
                            label(Tr("settings.agents.picker_custom"), Type::Meta)
                                .px_1()
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(view().mx(px(-6.0)).child(custom_row)),
                );
            } else if !has_available {
                col = col.child(note(Tr("settings.search_empty")));
            }
            col.into_element()
        })
    });

    let body = view().p_4().gap_4().child(search).child(list);
    dialog_frame(tr("settings.agents.add_title"), "", on_close, body)
}

fn merged_agent_body(desk: Desk, open: Open, key: SharedString) -> AnyElement {
    let list = known_hosts(desk);
    if key.as_str() == AGENT_CUSTOM {
        if let Some(host) = desk.own().or_else(|| list.first().copied()) {
            return agent_body(host, open, key, !host.elsewhere()).into_element();
        }
        return view().into_element();
    }
    if list.len() == 1 {
        let host = list[0];
        return agent_body(host, open, key, !host.elsewhere()).into_element();
    }
    let key = stored(key);
    let prefs = move || desk.shared_config().agents;
    let primary_settings = move || desk.primary_connected_host().and_then(|h| h.settings());
    let agent_name = move || {
        known_hosts(desk)
            .into_iter()
            .filter_map(|h| h.settings())
            .flat_map(|s| s.agents)
            .find(|a| *a.id == *key.get())
            .map(|a| a.name.clone())
            .unwrap_or_default()
    };
    let startable_anywhere = move || {
        known_hosts(desk).into_iter().any(|h| {
            h.connected()
                && h.settings().is_some_and(|s| s.agents.iter().any(|a| *a.id == *key.get() && a.found && !a.disabled))
        })
    };
    let set_default = move |value: String| {
        desk.update_agent_prefs(|p| {
            p.default_agent = SyncedText { updated_ms: bump_ms(p.default_agent.updated_ms), text: value };
        });
    };
    let start = dynamic(move || {
        let default_id = effective_default_agent(&prefs(), primary_settings().as_ref());
        let id = key.get();
        let is_pinned = default_id == id.as_str();
        let is_auto = default_id == AGENT_AUTO;
        if !startable_anywhere() {
            return None::<AnyElement>;
        }
        Some(untracked(move || {
            if is_pinned {
                setting(
                    Tr("settings.agents.new_sessions"),
                    Tr("settings.agents.pinned_fleet_about"),
                    row_button(Tr("settings.agents.use_automatic"), false)
                        .on_press(move || set_default(AGENT_AUTO.to_owned()))
                        .nav_focus_in_trap(2, 70, false, move || {
                            set_default(AGENT_AUTO.to_owned());
                            true
                        }),
                    false,
                )
                .into_element()
            } else {
                let copy = if is_auto {
                    Tr("settings.agents.auto_fleet_about")
                } else {
                    Tr("settings.agents.pin_fleet_about")
                };
                setting(
                    Tr("settings.agents.new_sessions"),
                    copy,
                    row_button(Tr("settings.agents.pin_as_default"), false)
                        .on_press(move || set_default(key.get().to_string()))
                        .nav_focus_in_trap(2, 70, false, move || {
                            set_default(key.get().to_string());
                            true
                        }),
                    false,
                )
                .into_element()
            }
        }))
    });
    let options = move || {
        known_hosts(desk)
            .into_iter()
            .filter_map(|h| h.settings())
            .filter_map(|s| s.agents.into_iter().find(|a| *a.id == *key.get() && !a.options.is_empty()))
            .map(|a| a.options)
            .next()
            .unwrap_or_default()
    };
    let option_row = move |option: ReadSignal<AgentOption>, _| {
        let id = stored(option.with_untracked(|o| o.id.clone()));
        let name = move || option.with(|o| said(&o.name));
        let about = move || option.with(|o| said(&o.about));
        let all = move || {
            option.with(|o| {
                o.choices
                    .iter()
                    .map(|c| Pick {
                        key: c.value.clone().into(),
                        name: said(o.choice_display_name(c)),
                        about: said(&c.about),
                    })
                    .collect()
            })
        };
        let chosen = move || {
            let opt_key = format!("{}:{}", agent_name(), id.get());
            if let Some(synced) = prefs().options.get(&opt_key).filter(|v| v.updated_ms > 0 && !v.text.is_empty()) {
                return SharedString::from(synced.text.clone());
            }
            let at = option.with(|o| if o.chosen.is_empty() { o.current.clone() } else { o.chosen.clone() });
            SharedString::from(at)
        };
        let choose = move |value: &SharedString| {
            let opt_key = format!("{}:{}", agent_name(), id.get());
            let next_val = value.to_string();
            desk.update_agent_prefs(|p| {
                let prev = p.options.get(&opt_key).map_or(0, |v| v.updated_ms);
                p.options.insert(opt_key, SyncedText { updated_ms: bump_ms(prev), text: next_val });
            });
        };
        setting(name, about, pick(PickStyle::Standard, name, all, chosen, || false, choose), false)
    };
    let own_settings = when(startable_anywhere, move || {
        view().child(rule()).child(
            view()
                .pt_3()
                .gap_1()
                .child(
                    label(Tr("settings.agents.default_settings"), Type::Meta)
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(when(
                    move || options().is_empty(),
                    || view().pb_3().child(note(Tr("settings.agents.unheard_short"))),
                ))
                .child(view().child(each(options, |o: &AgentOption| o.id.clone(), option_row))),
        )
    });
    let computers = view().child(when(startable_anywhere, rule)).child(
        view()
            .style_when(startable_anywhere, |s| s.pt_3())
            .gap_2()
            .child(
                label(Tr("settings.agents.computers"), Type::Meta)
                    .font_weight(STRONG)
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .child(view().gap_2p5().child(each(
                move || known_hosts(desk),
                |h: &Host| h.key(),
                move |host: ReadSignal<Host>, _| {
                    let h = host.get_untracked();
                    host_agent_section(h, open, key.get())
                },
            ))),
    );
    view().child(start).child(own_settings).child(computers).into_element()
}

fn host_agent_section(host: Host, open: Open, agent_key: SharedString) -> impl IntoElement {
    let key = stored(agent_key);
    let changes = !host.elsewhere();
    let offer = move || host.settings().unwrap_or_default().agents.into_iter().find(|a| *a.id == *key.get());
    let host_name = move || host.computer_name();
    let status = move || {
        if !host.connected() {
            return tr("common.offline");
        }
        offer().map(|a| SharedString::from(agent_says(&a))).unwrap_or_else(|| tr("settings.agents.not_installed"))
    };
    let can_toggle = move || host.connected() && offer().is_some_and(|a| a.found);
    let enabled = move || offer().is_some_and(|a| !a.disabled);
    let toggle_ctrl = when(can_toggle, move || {
        toggle(
            move || tr_args("settings.agents.enable_on_a11y", &[("host", &called(host))]),
            enabled,
            move |on| {
                host.set(&format!("agent-disabled:{}", key.get()), if on { "false" } else { "true" });
            },
        )
    });
    let actions = dynamic(move || {
        if !host.connected() {
            return None::<AnyElement>;
        }
        let agent = offer()?;
        let mut buttons: Vec<AnyElement> = Vec::new();
        if agent.found && !agent.disabled {
            for way in &agent.sign_ins {
                let way_id = way.id.clone();
                let way_id_nav = way_id.clone();
                buttons.push(
                    row_button(way.name.clone(), false)
                        .on_press(move || sign_in(host, open, &key.get(), &way_id))
                        .nav_focus_in_trap(2, 80, false, move || {
                            sign_in(host, open, &key.get(), &way_id_nav);
                            true
                        })
                        .into_element(),
                );
            }
            if agent.can_sign_out && agent.signed_in != Some(false) {
                buttons.push(
                    row_button(Tr("common.sign_out"), true)
                        .on_press(move || host.command(Call::SignOutAgent { agent: key.get().to_string() }))
                        .nav_focus_in_trap(2, 81, false, move || {
                            host.command(Call::SignOutAgent { agent: key.get().to_string() });
                            true
                        })
                        .into_element(),
                );
            }
        }
        if changes
            && agent.installable
            && !agent.installing
            && !agent.found
            && !agent.needs_adapter
            && agent.version.is_empty()
            && agent.source == AgentSource::Auto
        {
            buttons.push(
                row_button(Tr("common.install"), false)
                    .on_press(move || host.command(Call::InstallAgent { agent: key.get().to_string() }))
                    .nav_focus_in_trap(2, 82, false, move || {
                        host.command(Call::InstallAgent { agent: key.get().to_string() });
                        true
                    })
                    .into_element(),
            );
        }
        (!buttons.is_empty())
            .then(|| view().flex_row().flex_wrap().items_center().gap_2().children(buttons).into_element())
    });
    let confirming_ticket: Signal<Option<String>> = signal(None);
    let quota = dynamic(move || {
        if !host.connected() {
            return None::<AnyElement>;
        }
        let agent = offer().filter(|a| a.found && !a.disabled)?;
        let q = agent.quota?;
        let now = host.now_ms();
        let use_ticket = UseTicketAction {
            confirming: confirming_ticket,
            on_use: Rc::new(move |ticket_id| {
                host.command(Call::UseResetTicket { agent: key.get().to_string(), ticket_id })
            }),
        };
        Some(untracked(move || quota_details_with(&q, now, Some(use_ticket)).into_element()))
    });
    let header = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(label(host_name, Type::Step).font_weight(STRONG).number_of_lines(1))
                .child(label(status, Type::Meta).text_color(crate::ui::paint::MUTED_FG).number_of_lines(2)),
        )
        .child(toggle_ctrl);
    let top = view().py_3().gap_2p5().child(header).child(actions).child(quota);
    view()
        .px_3()
        .rounded(crate::ui::paint::CORNER_MD)
        .bg(|| theme().muted.opacity(0.35))
        .child(top)
        .child(when(move || host.connected(), move || install_source_section(host, key, changes)))
        .child(when(move || host.connected(), move || managed_copy_section(host, key, changes)))
}

/// Runs a way an agent signs in, in Icebow's terminal, out from Settings, which stands over it.
pub(super) fn sign_in(host: Host, open: Open, agent: &str, way: &str) {
    match host.connected() {
        true => host.shells().sign_in(agent.to_owned(), way.to_owned()),
        false => host.say(tr_string("common.host_did_not_hear")),
    }
    open.set(None);
}

pub(super) fn resolved_failover_order(settings: &HostSettings) -> (Vec<AgentOffer>, Vec<AgentOffer>) {
    let available: Vec<AgentOffer> =
        settings.agents.iter().filter(|agent| agent.found && !agent.disabled).cloned().collect();
    if settings.failover_order.is_empty() {
        return (available, Vec::new());
    }
    let mut included = Vec::new();
    for id in &settings.failover_order {
        if let Some(agent) = available.iter().find(|agent| agent.id == *id)
            && !included.iter().any(|kept: &AgentOffer| kept.id == agent.id)
        {
            included.push(agent.clone());
        }
    }
    let excluded = available.into_iter().filter(|agent| !included.iter().any(|kept| kept.id == agent.id)).collect();
    if included.is_empty() { (excluded, Vec::new()) } else { (included, excluded) }
}

pub(super) fn move_in_order(ids: &[String], index: usize, delta: isize) -> String {
    let mut next = ids.to_vec();
    let target = index as isize + delta;
    if target >= 0 && (target as usize) < next.len() {
        next.swap(index, target as usize);
    }
    next.join(",")
}

pub(super) fn remove_from_order(ids: &[String], id: &str) -> String {
    ids.iter().filter(|kept| kept.as_str() != id).cloned().collect::<Vec<_>>().join(",")
}

pub(super) fn add_to_order(ids: &[String], id: &str) -> String {
    let mut next = ids.to_vec();
    if !next.iter().any(|kept| kept == id) {
        next.push(id.to_owned());
    }
    next.join(",")
}

pub(super) fn unheard(agent: &str, asking: bool, why: &str) -> String {
    if asking {
        return tr_args_string("settings.agents.asking_choices", &[("agent", &agent)]);
    }
    if !why.is_empty() {
        let why = why.trim_end_matches('.');
        return tr_args_string("settings.agents.unheard_error", &[("agent", &agent), ("why", &why)]);
    }
    tr_args_string("settings.agents.unheard_full", &[("agent", &agent)])
}

/// Wrapping row of sign-in / sign-out buttons placed below an agent's Account heading and note.
pub(super) fn account_actions<B, S>(buttons: impl IntoChild<B>, sign_out: impl IntoChild<S>) -> View {
    view().flex_row().flex_wrap().items_center().gap_2().child(buttons).child(sign_out)
}

fn install_source_section(host: Host, key: Stored<SharedString>, changes: bool) -> AnyElement {
    let settings = move || host.settings().unwrap_or_default();
    let offer = move || settings().agents.into_iter().find(|agent| *agent.id == *key.get());
    let has_install_source = move || {
        offer().is_some_and(|agent| {
            agent.installable || agent.global_found || !agent.version.is_empty() || agent.source != AgentSource::Auto
        })
    };
    let install_source = when(has_install_source, move || {
        let source_choices = move || {
            let s = settings();
            let agent = offer().unwrap_or_default();
            let auto_about = if s.prefers_global_agents() {
                tr("settings.agents.source.auto_global_about")
            } else {
                tr("settings.agents.source.auto_managed_about")
            };
            let global_about = if agent.global_found && !agent.global_path.is_empty() {
                if agent.needs_adapter && agent.version.is_empty() {
                    tr_args(
                        "settings.agents.source.global_needs_adapter",
                        &[("path", &agent.global_path), ("id", &agent.id)],
                    )
                } else {
                    tr_args("settings.agents.source.global_uses", &[("path", &agent.global_path)])
                }
            } else if agent.global_found {
                tr("settings.agents.source.global_on_path")
            } else {
                tr("settings.agents.source.global_missing")
            };
            let managed_about = if !agent.version.is_empty() {
                tr_args("settings.agents.source.managed_version", &[("version", &agent.version)])
            } else {
                tr("settings.agents.source.managed_missing")
            };
            vec![
                Pick {
                    key: AgentSource::Auto.as_str().into(),
                    name: tr("settings.agents.source.auto"),
                    about: auto_about,
                },
                Pick {
                    key: AgentSource::Global.as_str().into(),
                    name: tr("settings.agents.source.global"),
                    about: global_about,
                },
                Pick {
                    key: AgentSource::Managed.as_str().into(),
                    name: tr("settings.agents.source.managed"),
                    about: managed_about,
                },
                Pick {
                    key: AgentSource::Custom.as_str().into(),
                    name: tr("settings.agents.source.custom"),
                    about: tr("settings.agents.source.custom_about"),
                },
            ]
        };
        let source_about = move || {
            let agent = offer().unwrap_or_default();
            if !agent.active_path.is_empty() {
                let kind = match effective_source(&agent) {
                    AgentSource::Global => tr_string("settings.agents.source.using_global"),
                    AgentSource::Managed => tr_string("settings.agents.source.using_managed"),
                    AgentSource::Custom => tr_string("settings.agents.source.using_custom"),
                    AgentSource::Auto => tr_string("settings.agents.source.active_binary"),
                };
                SharedString::from(format!("{kind}: {}", agent.active_path))
            } else if agent.needs_adapter {
                let found_path = if agent.source == AgentSource::Custom && !agent.custom_path.trim().is_empty() {
                    agent.custom_path.trim()
                } else {
                    agent.global_path.as_str()
                };
                if !found_path.is_empty() {
                    tr_args("settings.agents.source.found_needs_adapter", &[("path", &found_path), ("id", &agent.id)])
                } else {
                    tr_args("settings.agents.source.install_adapter", &[("id", &agent.id)])
                }
            } else if agent.source == AgentSource::Custom && !agent.custom_path.trim().is_empty() {
                let path = agent.custom_path.trim();
                tr_args("settings.agents.source.custom_not_executable", &[("path", &path)])
            } else if agent.source == AgentSource::Global {
                tr("settings.agents.source.global_not_found_hint")
            } else if agent.source == AgentSource::Managed {
                tr("settings.agents.source.managed_not_installed_hint")
            } else {
                tr("settings.agents.source.summary_default")
            }
        };
        let picker = when(
            move || changes,
            move || {
                setting(
                    Tr("settings.agents.source.title"),
                    source_about,
                    pick(
                        PickStyle::Standard,
                        l("settings.agents.source.title"),
                        source_choices,
                        move || SharedString::from(offer().map_or(AgentSource::Auto, |a| a.source).as_str()),
                        || false,
                        move |value: &SharedString| host.set(&format!("agent-source:{}", key.get()), value),
                    ),
                    false,
                )
            },
        );
        let remote_note = when(move || !changes, move || view().py_2p5().child(note(source_about)));
        let custom_path_field = when(
            move || changes && offer().is_some_and(|agent| agent.source == AgentSource::Custom),
            move || {
                let current_path = move || SharedString::from(offer().map(|a| a.custom_path).unwrap_or_default());
                view().pb_3().child(kept_field(
                    tr("settings.agents.source.binary_path"),
                    current_path,
                    "/path/to/agent",
                    true,
                    move |path| {
                        host.set(&format!("agent-path:{}", key.get()), &path);
                    },
                ))
            },
        );
        view().child(rule()).child(picker).child(remote_note).child(custom_path_field)
    });
    install_source.into_element()
}

fn managed_copy_section(host: Host, key: Stored<SharedString>, changes: bool) -> AnyElement {
    let settings = move || host.settings().unwrap_or_default();
    let offer = move || settings().agents.into_iter().find(|agent| *agent.id == *key.get());
    let named = move || offer().map(|agent| agent.name.clone()).unwrap_or_default();
    let confirming_uninstall = signal(false);
    let show_managed_copy = move || {
        changes
            && offer().is_some_and(|agent| {
                agent.installable
                    && !agent.installing
                    && (!agent.version.is_empty()
                        || agent.found
                        || agent.needs_adapter
                        || agent.source == AgentSource::Managed)
            })
    };
    let managed_copy = when(show_managed_copy, move || {
        let about = move || {
            let agent = offer().unwrap_or_default();
            if agent.version.is_empty() {
                if agent.needs_adapter {
                    return tr_args("settings.agents.managed.needs_adapter", &[("id", &agent.id)]);
                }
                return tr("settings.agents.managed.not_installed");
            }
            let ver = &agent.version;
            if effective_source(&agent) != AgentSource::Managed {
                tr_args("settings.agents.managed.kept_on_disk", &[("version", &ver)])
            } else if !agent.latest.is_empty() {
                tr_args("settings.agents.managed.update_available", &[("version", &ver), ("latest", &agent.latest)])
            } else {
                tr_args("settings.agents.managed.installed_remove_hint", &[("version", &ver)])
            }
        };
        let is_missing = move || offer().is_some_and(|agent| agent.version.is_empty());
        let has_installed = move || offer().is_some_and(|agent| !agent.version.is_empty());
        let has_update = move || offer().is_some_and(|agent| !agent.version.is_empty() && !agent.latest.is_empty());
        let controls = view()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(when(is_missing, move || {
                row_button(Tr("common.install"), false)
                    .on_press(move || host.command(Call::InstallAgent { agent: key.get().to_string() }))
                    .nav_focus_in_trap(2, 90, false, move || {
                        host.command(Call::InstallAgent { agent: key.get().to_string() });
                        true
                    })
            }))
            .child(when(
                move || has_update() && !confirming_uninstall.get(),
                move || {
                    row_button(Tr("common.update"), false)
                        .on_press(move || host.command(Call::InstallAgent { agent: key.get().to_string() }))
                        .nav_focus_in_trap(2, 91, false, move || {
                            host.command(Call::InstallAgent { agent: key.get().to_string() });
                            true
                        })
                },
            ))
            .child(when(
                move || has_installed() && !confirming_uninstall.get(),
                move || {
                    row_button(Tr("settings.agents.uninstall"), true)
                        .accessibility_label(move || {
                            Some(tr_args("settings.agents.uninstall_a11y", &[("name", &named())]))
                        })
                        .on_press(move || confirming_uninstall.set(true))
                        .nav_focus_in_trap(2, 92, false, move || {
                            confirming_uninstall.set(true);
                            true
                        })
                },
            ))
            .child(when(
                move || has_installed() && confirming_uninstall.get(),
                move || {
                    row_button(Tr("common.cancel"), false)
                        .on_press(move || confirming_uninstall.set(false))
                        .nav_focus_in_trap(2, 92, false, move || {
                            confirming_uninstall.set(false);
                            true
                        })
                },
            ))
            .child(when(
                move || has_installed() && confirming_uninstall.get(),
                move || {
                    row_button(Tr("settings.agents.confirm_uninstall"), true)
                        .on_press(move || {
                            confirming_uninstall.set(false);
                            host.command(Call::UninstallAgent { agent: key.get().to_string() });
                        })
                        .nav_focus_in_trap(2, 93, false, move || {
                            confirming_uninstall.set(false);
                            host.command(Call::UninstallAgent { agent: key.get().to_string() });
                            true
                        })
                },
            ));
        view()
            .child(rule())
            .child(setting(Tr("settings.agents.source.managed"), about, controls, true))
            .child(pin(host, key))
    });
    managed_copy.into_element()
}

/// The Claude Agent SDK release whose Claude Code Icebow's copy runs, for an agent that lets the
/// person choose one, once Icebow's copy is installed.
fn pin(host: Host, key: Stored<SharedString>) -> AnyElement {
    let offer = move || host.settings().unwrap_or_default().agents.into_iter().find(|agent| *agent.id == *key.get());
    let pins = move || offer().is_some_and(|agent| agent.pinned.is_some() && !agent.version.is_empty());
    let pin = when(pins, move || {
        let asked =
            move || SharedString::from(offer().and_then(|agent| agent.pinned).map(|pin| pin.asked).unwrap_or_default());
        let says = move || SharedString::from(pin_says(&offer().unwrap_or_default()));
        let field = kept_field(
            tr("settings.agents.pin.label"),
            asked,
            Tr("settings.agents.pin.placeholder"),
            true,
            move |release| {
                host.set(&format!("agent-pin:{}", key.get()), &release);
            },
        );
        view().pb_3().child(field).child(note(says))
    });
    pin.into_element()
}

/// What the Claude Agent SDK release chosen for Icebow's copy of `agent` comes to.
fn pin_says(agent: &AgentOffer) -> String {
    let Some(pin) = &agent.pinned else { return String::new() };
    if pin.fetching {
        tr_args_string("settings.agents.pin.fetching", &[("release", &pin.asked)])
    } else if !pin.trouble.is_empty() {
        pin.trouble.clone()
    } else if pin.asked.is_empty() {
        tr_string("settings.agents.pin.default")
    } else if !pin.running.is_empty() {
        tr_args_string("settings.agents.pin.running", &[("release", &pin.running)])
    } else {
        tr_string("settings.agents.pin.waiting_source")
    }
}

/// What an agent's row opens on: whether new sessions start with it, the ways it signs in, and
/// what it lets the person choose.
fn agent_body(host: Host, open: Open, key: SharedString, changes: bool) -> impl IntoElement {
    let key = stored(key);
    let settings = move || host.settings().unwrap_or_default();
    let custom = key.with(|key| key == AGENT_CUSTOM);
    let offer = move || settings().agents.into_iter().find(|agent| *agent.id == *key.get());
    let usual = move || settings().usual_agent() == *key.get();
    let named = move || {
        if custom {
            settings().taking.filter(|_| usual()).unwrap_or_else(|| tr_string("app.settings_sessions.it"))
        } else {
            offer().map(|agent| agent.name.clone()).unwrap_or_default()
        }
    };
    let disabled = move || !custom && offer().is_some_and(|agent| agent.disabled);
    let startable = move || {
        if custom {
            !settings().command.trim().is_empty()
        } else {
            offer().is_some_and(|agent| agent.found && !agent.disabled)
        }
    };
    let command = when(
        move || custom && changes,
        move || {
            let command = move || SharedString::from(settings().command);
            kept_field(tr("settings.agents.command_label"), command, "node /path/to/agent.js", true, move |command| {
                host.set("command", &command);
            })
        },
    );
    let disabled_note = when(disabled, || note(Tr("settings.agents.disabled_note")));
    let start = dynamic(move || {
        let s = settings();
        let (usual, startable, disabled) = (usual(), startable(), disabled());
        let is_auto = s.agent == AGENT_AUTO;
        let enabled_count = s.agents.iter().filter(|agent| agent.found && !agent.disabled).count();
        let multi = enabled_count >= 2;
        let can_return_auto = multi || (custom && enabled_count >= 1);
        untracked(|| match () {
            _ if disabled => view().into_element(),
            _ if usual && is_auto && multi && !custom && changes => setting(
                Tr("settings.agents.new_sessions"),
                move || tr_args("settings.agents.auto_host_about", &[("host", &called(host)), ("name", &named())]),
                row_button(Tr("settings.agents.pin_as_default"), false)
                    .on_press(move || host.set("agent", &key.get()))
                    .nav_focus_in_trap(2, 70, false, move || {
                        host.set("agent", &key.get());
                        true
                    }),
                false,
            )
            .into_element(),
            _ if usual && is_auto && multi && !custom => {
                note(move || tr_args("settings.agents.auto_host_readonly", &[("host", &called(host))])).into_element()
            }
            _ if usual && !is_auto && can_return_auto && changes => setting(
                Tr("settings.agents.new_sessions"),
                move || tr_args("settings.agents.pinned_host_about", &[("host", &called(host))]),
                row_button(Tr("settings.agents.use_automatic"), false)
                    .on_press(move || host.set("agent", AGENT_AUTO))
                    .nav_focus_in_trap(2, 70, false, move || {
                        host.set("agent", AGENT_AUTO);
                        true
                    }),
                false,
            )
            .into_element(),
            _ if usual => {
                note(move || tr_args("settings.agents.usual_host_note", &[("host", &called(host))])).into_element()
            }
            _ if !changes => note(move || tr_args("settings.agents.chosen_on_host_screen", &[("host", &called(host))]))
                .into_element(),
            _ if startable => setting(
                Tr("settings.agents.new_sessions"),
                Tr("settings.agents.make_default_about"),
                row_button(Tr("settings.agents.make_default"), false)
                    .on_press(move || host.set("agent", &key.get()))
                    .nav_focus_in_trap(2, 70, false, move || {
                        host.set("agent", &key.get());
                        true
                    }),
                false,
            )
            .into_element(),
            _ if custom => note(Tr("settings.agents.enter_command_note")).into_element(),
            _ => view().into_element(),
        })
    });
    let ways =
        move || offer().filter(|agent| agent.found && !agent.disabled).map(|agent| agent.sign_ins).unwrap_or_default();
    let can_sign_out = move || {
        !custom
            && offer().is_some_and(|agent| {
                agent.found && !agent.disabled && agent.can_sign_out && agent.signed_in != Some(false)
            })
    };
    let signing = when(
        move || !ways().is_empty() || can_sign_out(),
        move || {
            let about = move || match offer().unwrap_or_default().signed_in {
                Some(true) => tr("settings.agents.account.switch_about"),
                _ => tr("settings.agents.account.sign_in_about"),
            };
            let buttons =
                each(
                    ways,
                    |way: &icebow_proto::SignIn| way.id.clone(),
                    move |way, _| {
                        let (id, name) = way.with_untracked(|way| (way.id.clone(), way.name.clone()));
                        let id_nav = id.clone();
                        row_button(name, false)
                            .on_press(move || sign_in(host, open, &key.get(), &id))
                            .nav_focus_in_trap(2, 80, false, move || {
                                sign_in(host, open, &key.get(), &id_nav);
                                true
                            })
                    },
                );
            let sign_out = when(can_sign_out, move || {
                row_button(Tr("common.sign_out"), true)
                    .accessibility_label(move || Some(tr_args("settings.agents.sign_out_a11y", &[("name", &named())])))
                    .on_press(move || host.command(Call::SignOutAgent { agent: key.get().to_string() }))
                    .nav_focus_in_trap(2, 81, false, move || {
                        host.command(Call::SignOutAgent { agent: key.get().to_string() });
                        true
                    })
            });
            let heading = move || -> SharedString {
                if offer().is_some_and(|agent| agent.signed_in == Some(true)) {
                    tr("settings.agents.account.title")
                } else {
                    tr("common.sign_in")
                }
            };
            view().child(rule()).child(setting(heading, about, account_actions(buttons, sign_out), true))
        },
    );
    let install_source = when(move || !custom, move || install_source_section(host, key, changes));
    let managed_copy = when(move || !custom, move || managed_copy_section(host, key, changes));
    let options = move || {
        let settings = settings();
        if usual() { settings.options } else { offer().map(|agent| agent.options).unwrap_or_default() }
    };
    let row = move |option: ReadSignal<AgentOption>, _| {
        let id = stored(option.with_untracked(|option| option.id.clone()));
        let name = move || option.with(|option| said(&option.name));
        let about = move || option.with(|option| said(&option.about));
        let all = move || {
            option.with(|option| {
                option
                    .choices
                    .iter()
                    .map(|choice| Pick {
                        key: choice.value.clone().into(),
                        name: said(option.choice_display_name(choice)),
                        about: said(&choice.about),
                    })
                    .collect()
            })
        };
        let chosen = move || {
            let at = option
                .with(|option| if option.chosen.is_empty() { option.current.clone() } else { option.chosen.clone() });
            SharedString::from(at)
        };
        let choose = move |value: &SharedString| {
            let of = if usual() { id.get() } else { format!("{}:{}", key.get(), id.get()) };
            host.set(&format!("option:{of}"), value);
        };
        setting(name, about, pick(PickStyle::Standard, name, all, chosen, || false, choose), false)
    };
    let confirming_ticket: Signal<Option<String>> = signal(None);
    let quota = when(
        move || !custom && startable(),
        move || {
            let block = dynamic(move || {
                let agent = offer().unwrap_or_default();
                let now = host.now_ms();
                let use_ticket = UseTicketAction {
                    confirming: confirming_ticket,
                    on_use: Rc::new(move |ticket_id| {
                        host.command(Call::UseResetTicket { agent: key.get().to_string(), ticket_id })
                    }),
                };
                untracked(move || match &agent.quota {
                    Some(quota) => view().pt_1().child(quota_details_with(quota, now, Some(use_ticket))).into_element(),
                    None if agent.signed_in == Some(false) => note(Tr("settings.agents.quota.sign_in")).into_element(),
                    None if agent.quota_supported => note(Tr("settings.agents.quota.load_error")).into_element(),
                    None => {
                        let name = if agent.name.is_empty() {
                            tr_string("settings.agents.this_agent")
                        } else {
                            agent.name.clone()
                        };
                        note(move || tr_args("settings.agents.quota.unsupported", &[("name", &name)])).into_element()
                    }
                })
            });
            view().gap_3().child(rule()).child(
                view()
                    .gap_1p5()
                    .child(
                        label(Tr("widgets.quota.title"), Type::Meta)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(block),
            )
        },
    );
    let own_settings = when(
        move || startable() || (usual() && !disabled()),
        move || {
            let unheard_yet = when(
                move || options().is_empty() && (startable() || usual()),
                move || {
                    note(move || {
                        let settings = settings();
                        let agent = offer().unwrap_or_default();
                        match () {
                            _ if agent.signed_in == Some(false) => tr("settings.agents.unheard_sign_in"),
                            _ if usual() => SharedString::from(unheard(&named(), settings.asking, &settings.unheard)),
                            _ => tr("settings.agents.unheard_short"),
                        }
                    })
                },
            );
            view().gap_3().child(rule()).child(
                view()
                    .gap_1()
                    .child(
                        label(Tr("settings.agents.own_settings"), Type::Meta)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(unheard_yet)
                    .child(view().child(each(options, |option: &AgentOption| option.id.clone(), row))),
            )
        },
    );
    view()
        .gap_3()
        .child(command)
        .child(disabled_note)
        .child(start)
        .child(signing)
        .child(quota)
        .child(own_settings)
        .child(install_source)
        .child(managed_copy)
}
