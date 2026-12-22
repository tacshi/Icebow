//! Settings → Agents: agent discovery, default selection, install priority and source,
//! managed copy lifecycle, account sign-in/out, live quota, per-agent options, and failover order.

use std::rc::Rc;

use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, AgentOffer, AgentOption, AgentSource, Call, Fetched, HostSettings, SyncedAgentPrefs,
    SyncedBool, SyncedStringList, SyncedText, SyncedU64,
};
use nsh_base::theme;
use nsh_core::{element::IntoChild, prelude::*};

use super::{
    sync::{self, bump_ms, primary_connected_host},
    workspace::{Open, called, offline_sync_note},
};
use crate::{
    desk::Desk,
    host::Host,
    timeline,
    ui::{
        AgentRow, Corner, Icon, NavFocusable, Pick, PickStyle, STRONG, Type, UseTicketAction, agent_split, corner,
        file_size, group_of, kept_field, label, listed, note, pick, quota_details_with, row_button, rule, setting,
        small_icon_button, toggle,
    },
};

/// The agent new sessions start with: the one the person picked or, while they have picked none
/// and the host takes the first it finds, the one it takes.
/// One the host was given as it started, by a command, stands as another agent.
pub(super) fn usual_agent(settings: &HostSettings) -> String {
    if settings.agent != AGENT_AUTO {
        return settings.agent.clone();
    }
    let Some(taking) = settings.taking.as_ref() else { return String::new() };
    let agent = settings.agents.iter().find(|agent| agent.found && agent.name == *taking);
    agent.map_or_else(|| AGENT_CUSTOM.to_owned(), |agent| agent.id.clone())
}

/// Whether an agent waits to be signed in, with a way to do it here.
pub(super) fn signs_in(agent: &AgentOffer) -> bool {
    agent.found && agent.signed_in == Some(false) && !agent.sign_ins.is_empty()
}

const SIGN_IN: &str = "Sign in";

/// The model an agent runs, as it names it (`Gemini 4 Neon`), from its Model option.
fn model_named(options: &[AgentOption]) -> SharedString {
    let Some(model) = options.iter().find(|option| option.category.eq_ignore_ascii_case("model")) else {
        return SharedString::default();
    };
    let value = if model.chosen.is_empty() { &model.current } else { &model.chosen };
    let named = model.choices.iter().find(|choice| &choice.value == value).map(|choice| &choice.name);
    named.unwrap_or(value).clone().into()
}

pub(super) fn custom_agent_row(settings: &HostSettings) -> AgentRow {
    let usual = usual_agent(settings);
    AgentRow {
        key: AGENT_CUSTOM.into(),
        glyph: Icon::Terminal,
        name: "Another agent".into(),
        version: SharedString::default(),
        says: match (settings.command.trim(), settings.taking.as_deref()) {
            ("", Some(taking)) if usual == AGENT_CUSTOM => taking.to_owned().into(),
            ("", _) => "Any agent that speaks the Agent Client Protocol, started by a command you give.".into(),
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
    let usual = usual_agent(settings);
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
                _ if signs_in(agent) => SIGN_IN.into(),
                _ if !changes || !agent.installable => SharedString::default(),
                _ if !agent.found
                    && (agent.needs_adapter || matches!(agent.source, AgentSource::Auto | AgentSource::Managed)) =>
                {
                    "Install".into()
                }
                _ if active == AgentSource::Managed && !agent.latest.is_empty() => "Update".into(),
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
        (done, of) => format!("{} of {}", file_size(done), file_size(of)),
    }
}

/// What a row says of an agent: what is happening to it, or who it is signed in as, and where it
/// comes from.
fn agent_says(agent: &AgentOffer) -> String {
    let doing = match (agent.installing, agent.version.is_empty()) {
        (true, false) => Some("Updating\u{2026}"),
        (true, true) => Some("Installing\u{2026}"),
        _ => None,
    };
    if let Some(doing) = doing {
        let come = agent.fetched.as_ref().map(arrived).unwrap_or_default();
        return if come.is_empty() { doing.to_owned() } else { format!("{doing} {come}") };
    }
    if !agent.trouble.is_empty() {
        return agent.trouble.clone();
    }
    if !agent.found {
        if agent.needs_adapter {
            return format!("Needs {}", agent.id);
        }
        return match agent.source {
            AgentSource::Global => "Not found on PATH".to_owned(),
            AgentSource::Managed => "Icebow\u{2019}s copy not installed".to_owned(),
            AgentSource::Custom if agent.custom_path.trim().is_empty() => "No custom path set".to_owned(),
            AgentSource::Custom => "Custom path not found".to_owned(),
            AgentSource::Auto => "Not installed".to_owned(),
        };
    }
    if agent.disabled {
        return "Turned off".to_owned();
    }
    let signed = match agent.signed_in {
        Some(false) => Some("Not signed in".to_owned()),
        Some(true) if !agent.account.is_empty() => Some(agent.account.clone()),
        Some(true) => Some("Signed in".to_owned()),
        None => None,
    };
    let from = match effective_source(agent) {
        AgentSource::Global => "Your own install".to_owned(),
        AgentSource::Custom => "Custom path".to_owned(),
        AgentSource::Managed | AgentSource::Auto => match (agent.version.is_empty(), agent.latest.is_empty()) {
            (false, false) => format!("Icebow\u{2019}s own copy, {} is out", agent.latest),
            (false, true) => "Icebow\u{2019}s own copy".to_owned(),
            (true, _) => "Your own install".to_owned(),
        },
    };
    signed.into_iter().chain([from]).collect::<Vec<_>>().join(" \u{b7} ")
}

pub(super) fn agent(desk: Desk, open: Open) -> impl IntoElement {
    sync::look_all_settings(desk);
    agents_body(desk, open)
}

fn known_hosts(desk: Desk) -> Vec<Host> {
    desk.hosts().into_iter().filter(|h| h.has_host() || !h.elsewhere()).collect()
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
        return format!("Installing on {}", installing_names.join(", "));
    }
    if ready.len() == entries.len() && entries.len() > 1 {
        return format!("Ready on {} computers", ready.len());
    }
    if !ready.is_empty() {
        let base = if ready.len() == 1 {
            if entries.len() == 1 { "Ready".to_owned() } else { format!("Only on {}", ready[0]) }
        } else {
            format!("Ready on {}", ready.join(", "))
        };
        if !sign_in_names.is_empty() {
            return format!("{base} \u{00b7} Sign in on {}", sign_in_names.join(", "));
        }
        if !off_names.is_empty() {
            return format!("{base} \u{00b7} Off on {}", off_names.join(", "));
        }
        return base;
    }
    if !sign_in_names.is_empty() {
        return format!("Sign in on {}", sign_in_names.join(", "));
    }
    if !off_names.is_empty() {
        return format!("Turned off on {}", off_names.join(", "));
    }
    "Not installed".to_owned()
}

fn merged_catalog_rows(desk: Desk, hosts: &[Host]) -> Vec<AgentRow> {
    if hosts.len() == 1 {
        let host = hosts[0];
        let settings = host.settings().unwrap_or_default();
        return agent_rows(&settings, !host.elsewhere());
    }
    let prefs = desk.shared_config().agents;
    let primary_host = primary_connected_host(desk).or_else(|| hosts.first().copied());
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
        if !s.command.trim().is_empty() || usual_agent(&s) == AGENT_CUSTOM {
            rows.push(custom_agent_row(&s));
        }
    }
    rows
}

fn agents_body(desk: Desk, open: Open) -> impl IntoElement {
    let hosts = move || known_hosts(desk);
    let primary_host = move || primary_connected_host(desk).or_else(|| hosts().first().copied());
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
        || note("No agent is installed yet. Install one below to start working."),
    );
    let checked = move || {
        let list = hosts();
        let best = list.iter().filter_map(|h| h.settings().map(|s| (h.now_ms(), s.checked_ms))).max_by_key(|x| x.1);
        let ago = match best {
            Some((now, at)) if at > 0 => timeline::ago(now, at).to_lowercase(),
            _ => "not yet".to_owned(),
        };
        SharedString::from(format!("Checked {ago}"))
    };
    let check_all = move || {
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
        .child(row_button("Check again", false).on_press(check_all).nav_focus_in_trap(2, 10, false, move || {
            check_all();
            true
        }));
    let guardian_choices = move || {
        vec![
            Pick {
                key: "true".into(),
                name: "Auto-review".into(),
                about: "Approves safe local builds, tests, reads, and edits. Asks for everything else.".into(),
            },
            Pick {
                key: "false".into(),
                name: "Ask".into(),
                about: "Asks for every command the agent has not allowed.".into(),
            },
        ]
    };
    let guardian = setting(
        "Guardian",
        "Which commands new sessions run without asking. Merges, force-pushes, and deletions always ask.",
        pick(
            PickStyle::Standard,
            || "Guardian".into(),
            guardian_choices,
            move || {
                SharedString::from(if effective_guardian(&prefs(), primary_settings().as_ref()) {
                    "true"
                } else {
                    "false"
                })
            },
            || false,
            move |value: &SharedString| {
                let on = value.as_str() == "true";
                sync::update_agent_prefs(desk, |p| {
                    p.guardian = SyncedBool { updated_ms: bump_ms(p.guardian.updated_ms), value: on };
                });
            },
        ),
        false,
    );
    let failover_choices = move || {
        vec![
            Pick {
                key: "false".into(),
                name: "Ask".into(),
                about: "Pauses and offers to continue on another agent.".into(),
            },
            Pick { key: "true".into(), name: "Automatic".into(), about: "Continues on the next working agent.".into() },
        ]
    };
    let failover = setting(
        "Quota failover",
        "When an agent hits a usage limit or stops working. Resets under 5 minutes are waited out.",
        pick(
            PickStyle::Standard,
            || "Quota failover".into(),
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
                sync::update_agent_prefs(desk, |p| {
                    p.auto_failover = SyncedBool { updated_ms: bump_ms(p.auto_failover.updated_ms), value: on };
                });
            },
        ),
        false,
    );
    let compact_choices = move || {
        [
            ("0", "Agent\u{2019}s default", "Each agent decides. Icebow sets no limit."),
            ("500000", "500K tokens", "Limits only very long sessions."),
            ("300000", "300K tokens", "Can use less quota. Summarizes more often."),
            ("200000", "200K tokens", "Summarizes most often. Long tasks may lose detail and pause more."),
        ]
        .map(|(key, name, about)| Pick { key: key.into(), name: name.into(), about: about.into() })
        .to_vec()
    };
    let compaction = setting(
        "Compact sessions at",
        "Long Claude Code, Codex, and Antigravity sessions use up quota fast. A limit set in the agent itself or in a profile comes first. Applies when an agent next starts.",
        pick(
            PickStyle::Standard,
            || "Compact sessions at".into(),
            compact_choices,
            move || SharedString::from(effective_compact_at(&prefs(), primary_settings().as_ref()).to_string()),
            || false,
            move |value: &SharedString| {
                if let Ok(at) = value.parse::<u64>() {
                    sync::update_agent_prefs(desk, |p| {
                        p.compact_at = SyncedU64 { updated_ms: bump_ms(p.compact_at.updated_ms), value: at };
                    });
                }
            },
        ),
        false,
    );
    let fleet_synth_settings = move || {
        let mut agents: Vec<AgentOffer> = Vec::new();
        for h in hosts() {
            if let Some(s) = h.settings() {
                for a in s.agents.into_iter().filter(|a| a.found && !a.disabled) {
                    if !agents.iter().any(|existing| existing.id == a.id) {
                        agents.push(a);
                    }
                }
            }
        }
        let p = prefs();
        let prim = primary_settings();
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
        sync::update_agent_prefs(desk, |p| {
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
                                small_icon_button(Icon::ChevronUp, || "Move up".into())
                                    .on_press(move || set_order(move_in_order(&up_ids, index, -1)))
                                    .nav_focus_in_trap(2, 30, false, move || {
                                        set_order(move_in_order(&up_ids_nav, index, -1));
                                        true
                                    })
                            }))
                            .child((index + 1 < count).then(|| {
                                small_icon_button(Icon::ChevronDown, || "Move down".into())
                                    .on_press(move || set_order(move_in_order(&down_ids, index, 1)))
                                    .nav_focus_in_trap(2, 31, false, move || {
                                        set_order(move_in_order(&down_ids_nav, index, 1));
                                        true
                                    })
                            }))
                            .child((count > 1).then(|| {
                                small_icon_button(Icon::Close, || "Exclude from failover".into())
                                    .on_press(move || set_order(remove_from_order(&remove_ids, &remove_id)))
                                    .nav_focus_in_trap(2, 32, false, move || {
                                        set_order(remove_from_order(&remove_ids_nav, &remove_id_nav));
                                        true
                                    })
                            }));
                        let under = if index == 0 { "First choice".to_owned() } else { format!("Fallback {index}") };
                        listed(Icon::Agent, agent.name, under, || false, controls).into_element()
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
                            row_button(format!("Include {}", agent.name), false)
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
                group_of("Failover order", view().gap_1().children(rows).child(add_back)).into_element()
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
                        name: "Your own install".into(),
                        about: "Icebow\u{2019}s copy is used if there is none.".into(),
                    },
                    Pick {
                        key: "false".into(),
                        name: "Icebow\u{2019}s copy".into(),
                        about: "Your own install is used if there is none.".into(),
                    },
                ]
            };
            setting(
                "Install priority",
                "Which one Automatic uses on this computer when an agent has both.",
                pick(
                    PickStyle::Standard,
                    || "Install priority".into(),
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
    let rows = move || merged_catalog_rows(desk, &hosts());
    let add = move || {
        let s = desk.own().or_else(primary_host).and_then(|h| h.settings()).unwrap_or_default();
        custom_agent_row(&s)
    };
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
        .child(guardian)
        .child(compaction)
        .child(failover)
        .child(failover_order)
        .child(agent_split(rows, add, act, on_toggle, move |key| merged_agent_body(desk, open, key)))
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
    let primary_settings = move || primary_connected_host(desk).and_then(|h| h.settings());
    let agent_name = move || {
        known_hosts(desk)
            .into_iter()
            .filter_map(|h| h.settings())
            .flat_map(|s| s.agents)
            .find(|a| *a.id == *key.get())
            .map(|a| a.name)
            .unwrap_or_default()
    };
    let startable_anywhere = move || {
        known_hosts(desk).into_iter().any(|h| {
            h.connected()
                && h.settings().is_some_and(|s| s.agents.iter().any(|a| *a.id == *key.get() && a.found && !a.disabled))
        })
    };
    let set_default = move |value: String| {
        sync::update_agent_prefs(desk, |p| {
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
                    "New sessions",
                    "Pinned as the default across paired computers. Switch back to Automatic to route by health, load, and quota.",
                    row_button("Use automatic", false)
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
                    "Automatic routing picks the healthiest, least-loaded agent across paired computers."
                } else {
                    "Make this the synced default across paired computers. For one session, pick another in the line."
                };
                setting(
                    "New sessions",
                    copy,
                    row_button("Pin as default", false)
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
        let name = move || SharedString::from(option.with(|o| o.name.clone()));
        let about = move || SharedString::from(option.with(|o| o.about.clone()));
        let all = move || {
            option
                .with(|o| o.choices.clone())
                .into_iter()
                .map(|c| Pick { key: c.value.into(), name: c.name.into(), about: c.about.into() })
                .collect()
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
            sync::update_agent_prefs(desk, |p| {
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
                    label("Default settings", Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground),
                )
                .child(when(
                    move || options().is_empty(),
                    || {
                        view().pb_3().child(note(
                            "What it lets you choose, such as its model, shows here once Icebow has heard from it.",
                        ))
                    },
                ))
                .child(view().child(each(options, |o: &AgentOption| o.id.clone(), option_row))),
        )
    });
    let computers = view().child(when(startable_anywhere, rule)).child(
        view()
            .style_when(startable_anywhere, |s| s.pt_3())
            .gap_2()
            .child(label("Computers", Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground))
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
            return SharedString::from("Offline");
        }
        offer().map(|a| SharedString::from(agent_says(&a))).unwrap_or_else(|| SharedString::from("Not installed"))
    };
    let can_toggle = move || host.connected() && offer().is_some_and(|a| a.found);
    let enabled = move || offer().is_some_and(|a| !a.disabled);
    let toggle_ctrl = when(can_toggle, move || {
        toggle(format!("Enable on {}", called(host)), enabled, move |on| {
            host.set(&format!("agent-disabled:{}", key.get()), if on { "false" } else { "true" });
        })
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
                    row_button("Sign out", true)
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
                row_button("Install", false)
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
                .child(label(status, Type::Meta).text_color(|| theme().muted_foreground).number_of_lines(2)),
        )
        .child(toggle_ctrl);
    let top = view().py_3().gap_2p5().child(header).child(actions).child(quota);
    view()
        .px_3()
        .rounded(|| corner(Corner::Medium))
        .bg(|| theme().muted.opacity(0.35))
        .child(top)
        .child(when(move || host.connected(), move || install_source_section(host, key, changes)))
        .child(when(move || host.connected(), move || managed_copy_section(host, key, changes)))
}

/// Runs a way an agent signs in, in Icebow's terminal, out from Settings, which stands over it.
pub(super) fn sign_in(host: Host, open: Open, agent: &str, way: &str) {
    match host.connected() {
        true => host.shells().sign_in(agent.to_owned(), way.to_owned()),
        false => host.say("The host did not hear that."),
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
        return format!("Asking {agent} what it lets you choose\u{2026}");
    }
    if !why.is_empty() {
        let why = why.trim_end_matches('.');
        return format!("{agent} did not say what it lets you choose: {why}. Icebow asks again when this page opens.");
    }
    format!(
        "What {agent} lets you choose, such as its model and how much it asks before it acts, shows here once Icebow \
         has heard from it. Icebow asks it when this page opens."
    )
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
                "Follows install priority (your own install first)."
            } else {
                "Follows install priority (Icebow\u{2019}s copy first)."
            };
            let global_about = if agent.global_found && !agent.global_path.is_empty() {
                if agent.needs_adapter && agent.version.is_empty() {
                    format!("Uses {} (needs Icebow\u{2019}s {} adapter).", agent.global_path, agent.id)
                } else {
                    format!("Uses {}", agent.global_path)
                }
            } else if agent.global_found {
                "Uses your globally installed binary on PATH.".to_owned()
            } else {
                "Not currently found on PATH.".to_owned()
            };
            let managed_about = if !agent.version.is_empty() {
                format!("Version {}, managed by Icebow.", agent.version)
            } else {
                "Not installed yet. Install Icebow\u{2019}s copy below.".to_owned()
            };
            vec![
                Pick { key: AgentSource::Auto.as_str().into(), name: "Automatic".into(), about: auto_about.into() },
                Pick {
                    key: AgentSource::Global.as_str().into(),
                    name: "Your own install".into(),
                    about: global_about.into(),
                },
                Pick {
                    key: AgentSource::Managed.as_str().into(),
                    name: "Icebow\u{2019}s copy".into(),
                    about: managed_about.into(),
                },
                Pick {
                    key: AgentSource::Custom.as_str().into(),
                    name: "Custom path".into(),
                    about: "Run a specific binary path or wrapper command on this computer.".into(),
                },
            ]
        };
        let source_about = move || {
            let agent = offer().unwrap_or_default();
            if !agent.active_path.is_empty() {
                let kind = match effective_source(&agent) {
                    AgentSource::Global => "Using your own install",
                    AgentSource::Managed => "Using Icebow\u{2019}s copy",
                    AgentSource::Custom => "Using custom path",
                    AgentSource::Auto => "Active binary",
                };
                SharedString::from(format!("{kind}: {}", agent.active_path))
            } else if agent.needs_adapter {
                let found_path = if agent.source == AgentSource::Custom && !agent.custom_path.trim().is_empty() {
                    agent.custom_path.trim()
                } else {
                    agent.global_path.as_str()
                };
                if !found_path.is_empty() {
                    SharedString::from(format!(
                        "Found {found_path}. Install Icebow\u{2019}s {} adapter below to run it.",
                        agent.id
                    ))
                } else {
                    SharedString::from(format!(
                        "Install Icebow\u{2019}s {} adapter below to run your own install.",
                        agent.id
                    ))
                }
            } else if agent.source == AgentSource::Custom && !agent.custom_path.trim().is_empty() {
                SharedString::from(format!(
                    "No executable found at {}. Check the path or switch source.",
                    agent.custom_path.trim()
                ))
            } else if agent.source == AgentSource::Global {
                SharedString::from("Not found on PATH. Install it globally or switch to Automatic.")
            } else if agent.source == AgentSource::Managed {
                SharedString::from("Icebow\u{2019}s copy is not installed yet.")
            } else {
                SharedString::from("Your own install, Icebow\u{2019}s copy, or a path you choose.")
            }
        };
        let picker = when(
            move || changes,
            move || {
                setting(
                    "Install source",
                    source_about,
                    pick(
                        PickStyle::Standard,
                        || "Install source".into(),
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
                view().pb_3().child(kept_field("Binary path", current_path, "/path/to/agent", true, move |path| {
                    host.set(&format!("agent-path:{}", key.get()), &path);
                }))
            },
        );
        view().child(rule()).child(picker).child(remote_note).child(custom_path_field)
    });
    install_source.into_element()
}

fn managed_copy_section(host: Host, key: Stored<SharedString>, changes: bool) -> AnyElement {
    let settings = move || host.settings().unwrap_or_default();
    let offer = move || settings().agents.into_iter().find(|agent| *agent.id == *key.get());
    let named = move || offer().map(|agent| agent.name).unwrap_or_default();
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
    let managed_copy =
        when(show_managed_copy, move || {
            let about = move || {
                let agent = offer().unwrap_or_default();
                if agent.version.is_empty() {
                    if agent.needs_adapter {
                        return SharedString::from(format!(
                            "Not installed. Install Icebow\u{2019}s {} adapter to run your own install.",
                            agent.id
                        ));
                    }
                    return SharedString::from(
                        "Not installed. Install Icebow\u{2019}s managed copy to use or keep as a fallback.",
                    );
                }
                let ver = &agent.version;
                if effective_source(&agent) != AgentSource::Managed {
                    SharedString::from(format!("Version {ver}. Kept on disk while another source is active."))
                } else if !agent.latest.is_empty() {
                    SharedString::from(format!("Version {ver} ({} is available).", agent.latest))
                } else {
                    SharedString::from(format!("Version {ver}. Removes Icebow\u{2019}s copy from this computer."))
                }
            };
            let is_missing = move || offer().is_some_and(|agent| agent.version.is_empty());
            let has_installed = move || offer().is_some_and(|agent| !agent.version.is_empty());
            let has_update = move || offer().is_some_and(|agent| !agent.version.is_empty() && !agent.latest.is_empty());
            let controls =
                view()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(when(is_missing, move || {
                        row_button("Install", false)
                            .on_press(move || host.command(Call::InstallAgent { agent: key.get().to_string() }))
                            .nav_focus_in_trap(2, 90, false, move || {
                                host.command(Call::InstallAgent { agent: key.get().to_string() });
                                true
                            })
                    }))
                    .child(when(
                        move || has_update() && !confirming_uninstall.get(),
                        move || {
                            row_button("Update", false)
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
                            row_button("Uninstall", true)
                                .accessibility_label(move || Some(SharedString::from(format!("Uninstall {}", named()))))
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
                            row_button("Cancel", false)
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
                            row_button("Confirm uninstall", true)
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
            view().child(rule()).child(setting("Icebow\u{2019}s copy", about, controls, true)).child(pin(host, key))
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
        let field = kept_field("Claude Agent SDK release", asked, "latest or 0.3.354", true, move |release| {
            host.set(&format!("agent-pin:{}", key.get()), &release);
        });
        view().pb_3().child(field).child(note(says))
    });
    pin.into_element()
}

/// What the Claude Agent SDK release chosen for Icebow's copy of `agent` comes to.
fn pin_says(agent: &AgentOffer) -> String {
    let Some(pin) = &agent.pinned else { return String::new() };
    if pin.fetching {
        format!("Getting Claude Code from Claude Agent SDK {}\u{2026}", pin.asked)
    } else if !pin.trouble.is_empty() {
        pin.trouble.clone()
    } else if pin.asked.is_empty() {
        "Runs the Claude Code its adapter was built with. Name a release, or latest, to run that one instead."
            .to_owned()
    } else if !pin.running.is_empty() {
        format!("Runs Claude Code from Claude Agent SDK {}.", pin.running)
    } else {
        "Runs once Icebow\u{2019}s copy is the install source in use.".to_owned()
    }
}

/// What an agent's row opens on: whether new sessions start with it, the ways it signs in, and
/// what it lets the person choose.
fn agent_body(host: Host, open: Open, key: SharedString, changes: bool) -> impl IntoElement {
    let key = stored(key);
    let settings = move || host.settings().unwrap_or_default();
    let custom = key.with(|key| key == AGENT_CUSTOM);
    let offer = move || settings().agents.into_iter().find(|agent| *agent.id == *key.get());
    let usual = move || usual_agent(&settings()) == *key.get();
    let named = move || {
        if custom {
            settings().taking.filter(|_| usual()).unwrap_or_else(|| "It".to_owned())
        } else {
            offer().map(|agent| agent.name).unwrap_or_default()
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
            kept_field("Agent command", command, "node /path/to/agent.js", true, move |command| {
                host.set("command", &command);
            })
        },
    );
    let disabled_note =
        when(disabled, || note("Hidden from new sessions and the quota bar. Existing sessions keep their history."));
    let start =
        dynamic(move || {
            let s = settings();
            let (usual, startable, disabled) = (usual(), startable(), disabled());
            let is_auto = s.agent == AGENT_AUTO;
            let enabled_count = s.agents.iter().filter(|agent| agent.found && !agent.disabled).count();
            let multi = enabled_count >= 2;
            let can_return_auto = multi || (custom && enabled_count >= 1);
            untracked(|| {
                match () {
            _ if disabled => view().into_element(),
            _ if usual && is_auto && multi && !custom && changes => setting(
                "New sessions",
                SharedString::from(format!(
                    "Automatic routing on {} picks the healthiest, least-loaded agent with headroom (currently {}).",
                    called(host),
                    named()
                )),
                row_button("Pin as default", false)
                    .on_press(move || host.set("agent", &key.get()))
                    .nav_focus_in_trap(2, 70, false, move || {
                        host.set("agent", &key.get());
                        true
                    }),
                false,
            )
            .into_element(),
            _ if usual && is_auto && multi && !custom => note(SharedString::from(format!(
                "Automatic routing on {} currently starts with it, adjusting for quota and active load.",
                called(host)
            )))
            .into_element(),
            _ if usual && !is_auto && can_return_auto && changes => setting(
                "New sessions",
                SharedString::from(format!(
                    "Pinned as the default on {}. For one session, pick another in the line.",
                    called(host)
                )),
                row_button("Use automatic", false)
                    .on_press(move || host.set("agent", AGENT_AUTO))
                    .nav_focus_in_trap(2, 70, false, move || {
                        host.set("agent", AGENT_AUTO);
                        true
                    }),
                false,
            )
            .into_element(),
            _ if usual => note(SharedString::from(format!(
                "New sessions on {} start with it. For one session, pick another in the line.",
                called(host)
            )))
            .into_element(),
            _ if !changes => {
                note(SharedString::from(format!("This is chosen on the screen of {}.", called(host)))).into_element()
            }
            _ if startable => setting(
                "New sessions",
                "For one session, pick another in the line.",
                row_button("Make default", false)
                    .on_press(move || host.set("agent", &key.get()))
                    .nav_focus_in_trap(2, 70, false, move || {
                        host.set("agent", &key.get());
                        true
                    }),
                false,
            )
            .into_element(),
            _ if custom => note("Enter a command above to use it in new sessions.").into_element(),
            _ => view().into_element(),
        }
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
            let about = move || {
                SharedString::from(match offer().unwrap_or_default().signed_in {
                    Some(true) => "Signing in again can switch its account. It runs in Icebow\u{2019}s terminal.",
                    _ => "Its own sign-in runs in Icebow\u{2019}s terminal, so you can finish it from a phone.",
                })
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
                row_button("Sign out", true)
                    .accessibility_label(move || Some(SharedString::from(format!("Sign out of {}", named()))))
                    .on_press(move || host.command(Call::SignOutAgent { agent: key.get().to_string() }))
                    .nav_focus_in_trap(2, 81, false, move || {
                        host.command(Call::SignOutAgent { agent: key.get().to_string() });
                        true
                    })
            });
            let heading = move || -> SharedString {
                if offer().is_some_and(|agent| agent.signed_in == Some(true)) {
                    "Account".into()
                } else {
                    SIGN_IN.into()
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
        let name = move || SharedString::from(option.with(|option| option.name.clone()));
        let about = move || SharedString::from(option.with(|option| option.about.clone()));
        let all = move || {
            let offered = option.with(|option| option.choices.clone()).into_iter();
            offered
                .map(|choice| Pick { key: choice.value.into(), name: choice.name.into(), about: choice.about.into() })
                .collect()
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
                    None if agent.signed_in == Some(false) => {
                        note("Quota shows here once it is signed in.").into_element()
                    }
                    None if agent.quota_supported => {
                        note("Couldn\u{2019}t load quota yet. Check again to retry.").into_element()
                    }
                    None => note(SharedString::from(format!(
                        "{} does not share live quota here yet.",
                        if agent.name.is_empty() { "This agent" } else { &agent.name }
                    )))
                    .into_element(),
                })
            });
            view().gap_3().child(rule()).child(
                view()
                    .gap_1p5()
                    .child(label("Quota", Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground))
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
                        SharedString::from(match () {
                            _ if agent.signed_in == Some(false) => {
                                "What it lets you choose, such as its model, shows here once it is signed in."
                                    .to_owned()
                            }
                            _ if usual() => unheard(&named(), settings.asking, &settings.unheard),
                            _ => {
                                "What it lets you choose, such as its model, shows here once Icebow has heard from it."
                                    .to_owned()
                            }
                        })
                    })
                },
            );
            view().gap_3().child(rule()).child(
                view()
                    .gap_1()
                    .child(
                        label("Its own settings", Type::Meta)
                            .font_weight(STRONG)
                            .text_color(|| theme().muted_foreground),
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
