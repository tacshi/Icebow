//! Settings → Agents: agent discovery, default selection, install priority and source,
//! managed copy lifecycle, account sign-in/out, live quota, per-agent options, and failover order.

use std::rc::Rc;

use icebow_proto::{AGENT_AUTO, AGENT_CUSTOM, AgentOffer, AgentOption, AgentSource, Call, Fetched, HostSettings};
use nsh_base::theme;
use nsh_core::{element::IntoChild, prelude::*};

use super::workspace::{Open, called, per_computer};
use crate::{
    desk::Desk,
    host::Host,
    timeline,
    ui::{
        AgentRow, Corner, Icon, NavFocusable, Pick, PickStyle, STRONG, Type, UseTicketAction, agent_split, corner,
        file_size, group_of, kept_field, label, listed, note, pick, quota_details_with, row_button, rule, setting,
        small_icon_button,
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
    per_computer(desk, open, |host, open| agent_on(host, open).into_element())
}

/// Runs a way an agent signs in, in Icebow's terminal, out from Settings, which stands over it.
pub(super) fn sign_in(host: Host, open: Open, agent: &str, way: &str) {
    match host.connected() {
        true => host.shells().sign_in(agent.to_owned(), way.to_owned()),
        false => host.say("The host did not hear that."),
    }
    open.set(None);
}

fn agent_on(host: Host, open: Open) -> impl IntoElement {
    host.look_settings();
    let changes = !host.elsewhere();
    let settings = move || host.settings().unwrap_or_default();
    let none = when(
        move || settings().taking.is_none(),
        move || {
            note(move || {
                SharedString::from(format!(
                    "No agent would start on {} now. Until one is installed, Icebow only says back what it heard.",
                    called(host)
                ))
            })
        },
    );
    let checked = move || {
        let at = settings().checked_ms;
        let ago = if at == 0 { "not yet".to_owned() } else { timeline::ago(host.now_ms(), at).to_lowercase() };
        SharedString::from(format!("Checked {ago}"))
    };
    let head = view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(view().flex_1().min_w(px(0.0)).child(note(checked).number_of_lines(1)))
        .child(row_button("Check again", false).on_press(move || host.check_agents()).nav_focus_in_trap(
            2,
            10,
            false,
            move || {
                host.check_agents();
                true
            },
        ));
    let act = move |key: &SharedString| {
        let agent = settings().agents.into_iter().find(|agent| *agent.id == **key);
        match agent.filter(signs_in).and_then(|agent| agent.sign_ins.first().cloned()) {
            Some(way) => sign_in(host, open, key, &way.id),
            None => host.command(Call::InstallAgent { agent: key.to_string() }),
        }
    };
    let guardian_choices = move || {
        vec![
            Pick {
                key: "true".into(),
                name: "Auto-review".into(),
                about: "Auto-approve safe local builds, tests, reads and workspace edits; always ask on destructive or outward actions.".into(),
            },
            Pick {
                key: "false".into(),
                name: "Ask".into(),
                about: "Ask on your devices for commands the agent has not allowed.".into(),
            },
        ]
    };
    let guardian = setting(
        "Guardian",
        "Auto-approve low-risk local dev commands on new sessions so mobile runs stay unblocked, while keeping hard gates on merges, force-pushes, and deletions.",
        pick(
            PickStyle::Standard,
            || "Guardian".into(),
            guardian_choices,
            move || SharedString::from(if host.settings().is_none_or(|s| s.guardian) { "true" } else { "false" }),
            || false,
            move |value: &SharedString| host.set("guardian", value),
        ),
        false,
    );
    let failover_choices = move || {
        vec![
            Pick {
                key: "false".into(),
                name: "Ask".into(),
                about: "Pause and offer a one-tap continue button on the session.".into(),
            },
            Pick {
                key: "true".into(),
                name: "Automatic".into(),
                about: "Hand over automatically to the next healthy agent in order.".into(),
            },
        ]
    };
    let failover = setting(
        "Quota failover",
        "Automatically continue on another installed agent when the current one hits a usage limit or stops working. Short resets under 5 minutes wait instead.",
        pick(
            PickStyle::Standard,
            || "Quota failover".into(),
            failover_choices,
            move || SharedString::from(if settings().auto_failover { "true" } else { "false" }),
            || false,
            move |value: &SharedString| host.set("auto_failover", value),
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
        "Each agent summarizes a long session when it needs room. Set a limit to make Claude Code, Codex and Antigravity do it sooner. Claude Code compacts a little before the limit. A limit set in the agent itself or in a profile comes first. Applies when an agent next starts.",
        pick(
            PickStyle::Standard,
            || "Compact sessions at".into(),
            compact_choices,
            move || SharedString::from(settings().compact_at.to_string()),
            || false,
            move |value: &SharedString| host.set("compact_at", value),
        ),
        false,
    );
    let show_order = computed(move || {
        let s = settings();
        s.auto_failover && s.agents.iter().filter(|agent| agent.found && !agent.disabled).count() >= 2
    });
    let failover_order = when(
        move || show_order.get(),
        move || {
            let resolved = computed(move || resolved_failover_order(&settings()));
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
                                    .on_press(move || {
                                        host.set("failover_order", &move_in_order(&up_ids, index, -1));
                                    })
                                    .nav_focus_in_trap(2, 30, false, move || {
                                        host.set("failover_order", &move_in_order(&up_ids_nav, index, -1));
                                        true
                                    })
                            }))
                            .child((index + 1 < count).then(|| {
                                small_icon_button(Icon::ChevronDown, || "Move down".into())
                                    .on_press(move || {
                                        host.set("failover_order", &move_in_order(&down_ids, index, 1));
                                    })
                                    .nav_focus_in_trap(2, 31, false, move || {
                                        host.set("failover_order", &move_in_order(&down_ids_nav, index, 1));
                                        true
                                    })
                            }))
                            .child((count > 1).then(|| {
                                small_icon_button(Icon::Close, || "Exclude from failover".into())
                                    .on_press(move || {
                                        host.set("failover_order", &remove_from_order(&remove_ids, &remove_id));
                                    })
                                    .nav_focus_in_trap(2, 32, false, move || {
                                        host.set("failover_order", &remove_from_order(&remove_ids_nav, &remove_id_nav));
                                        true
                                    })
                            }));
                        let under = if index == 0 { "First choice" } else { "Fallback" };
                        listed(Icon::Agent, format!("{}. {}", index + 1, agent.name), under, || false, controls)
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
                            row_button(format!("Include {}", agent.name), false)
                                .on_press(move || host.set("failover_order", &add_to_order(&ids, &id)))
                                .nav_focus_in_trap(2, 35, false, move || {
                                    host.set("failover_order", &add_to_order(&ids_nav, &id_nav));
                                    true
                                })
                                .into_element()
                        })
                        .collect();
                    view().flex_row().flex_wrap().gap_2().pt_1().children(add_buttons)
                });
                group_of("Fallback order", view().gap_1().children(rows).child(add_back)).into_element()
            })
        },
    );
    let install_priority = when(
        move || changes,
        move || {
            let priority_choices = move || {
                vec![
                    Pick {
                        key: "true".into(),
                        name: "Your own install".into(),
                        about: "Use your globally installed agent on PATH first, falling back to Icebow\u{2019}s copy."
                            .into(),
                    },
                    Pick {
                        key: "false".into(),
                        name: "Icebow\u{2019}s copy".into(),
                        about: "Use Icebow\u{2019}s managed copy first, falling back to your global install.".into(),
                    },
                ]
            };
            setting(
                "Install priority",
                "When an agent is installed both globally on PATH and by Icebow, choose which copy Automatic uses first.",
                pick(
                    PickStyle::Standard,
                    || "Install priority".into(),
                    priority_choices,
                    move || SharedString::from(if settings().prefers_global_agents() { "true" } else { "false" }),
                    || false,
                    move |value: &SharedString| host.set("prefer_global_agents", value),
                ),
                false,
            )
        },
    );
    let rows = move || agent_rows(&settings(), changes);
    let add = move || custom_agent_row(&settings());
    let on_toggle = move |key: &SharedString, enabled: bool| {
        host.set(&format!("agent-disabled:{key}"), if enabled { "false" } else { "true" });
    };
    view()
        .gap_3()
        .child(none)
        .child(head)
        .child(install_priority)
        .child(guardian)
        .child(compaction)
        .child(failover)
        .child(failover_order)
        .child(agent_split(rows, add, act, on_toggle, move |key| agent_body(host, open, key, changes)))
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
            _ if custom => note("Give the command that starts it, and new sessions can start with it.").into_element(),
            _ => note("Once it is installed, new sessions can start with it.").into_element(),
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
            view().gap_3().child(rule()).child(setting(heading, about, account_actions(buttons, sign_out), true))
        },
    );
    let has_install_source = move || {
        !custom
            && offer().is_some_and(|agent| {
                agent.installable
                    || agent.global_found
                    || !agent.version.is_empty()
                    || agent.source != AgentSource::Auto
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
                SharedString::from("Choose whether Icebow runs your global install, its own copy, or a custom path.")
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
        let remote_note = when(move || !changes, move || note(source_about));
        let custom_path_field = when(
            move || changes && offer().is_some_and(|agent| agent.source == AgentSource::Custom),
            move || {
                let current_path = move || SharedString::from(offer().map(|a| a.custom_path).unwrap_or_default());
                kept_field("Binary path", current_path, "/path/to/agent", true, move |path| {
                    host.set(&format!("agent-path:{}", key.get()), &path);
                })
            },
        );
        view().gap_3().child(rule()).child(picker).child(remote_note).child(custom_path_field)
    });
    let confirming_uninstall = signal(false);
    let show_managed_copy = move || {
        !custom
            && changes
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
            view().gap_3().child(rule()).child(setting("Icebow\u{2019}s copy", about, controls, true))
        });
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
    let unheard_yet = when(
        move || options().is_empty() && (startable() || usual()),
        move || {
            note(move || {
                let settings = settings();
                let agent = offer().unwrap_or_default();
                SharedString::from(match () {
                    _ if agent.signed_in == Some(false) => {
                        "What it lets you choose, such as its model, shows here once it is signed in.".to_owned()
                    }
                    _ if usual() => unheard(&named(), settings.asking, &settings.unheard),
                    _ => "What it lets you choose, such as its model, shows here once Icebow has heard from it."
                        .to_owned(),
                })
            })
        },
    );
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
                    Some(quota) => view()
                        .p_3()
                        .rounded(|| corner(Corner::Medium))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().muted.opacity(0.3))
                        .child(quota_details_with(quota, now, Some(use_ticket)))
                        .into_element(),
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
    let own = view().gap_3().child(rule()).child(
        view()
            .gap_1()
            .child(label("Its own settings", Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground))
            .child(unheard_yet)
            .child(view().child(each(options, |option: &AgentOption| option.id.clone(), row))),
    );
    view()
        .gap_3()
        .child(command)
        .child(disabled_note)
        .child(start)
        .child(signing)
        .child(quota)
        .child(when(move || startable() || (usual() && !disabled()), move || own.clone()))
        .child(install_source)
        .child(managed_copy)
}
