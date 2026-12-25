//! Session composer bar: voice dictation, the `Line` input, attachments, `@`/`/` offer menus,
//! project/branch/agent/model pickers, editing banner, role routing, context meter/nudge, and
//! pinned todos dock.

use crate::i18n::{l, plugin_source_label, plugin_source_placeholder, said};
use crate::i18n::{tr, tr_args, tr_string};
use std::rc::Rc;

use icebow_proto::{
    AgentCommand, ArtifactFile, Base, Branching, Call, HandedFile, OptionKind, ProjectId, SessionId, SessionState,
    SidecarContextMode, active_option_name,
};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::super::{github, settings, tray};
use super::{
    chrome::{WhereListed, link_note, other_computer},
    feed::Known,
    inbox::when_line,
};
use crate::{
    desk::{self, AttachKind, Desk, Offered, ProviderOffer},
    host::Host,
    keybindings::NavZone,
    timeline::{self, naming},
    ui::{
        AUTO_MACHINE_KEY, AgentMenu, BranchChoice, BranchMenu, Choosable, Choosing, Computer, ContextMeter,
        ContextNudgeBar, ContextSnapshot, FolderBrowser, Given, Icon, Ink, Line, LineField, Listing, MachinePicker,
        NavFocusable, Offer, PhoneComposerMenu, Pick, Place, SessionContextPicker, SessionPlace, SidecarOptionChoice,
        SidecarRouteBar, Size as ButtonSize, Stop, Taker, Type, Variant, WherePicker, add_menu, afloat, afloat_surface,
        branch_mark, button, compact, context_nudge_reason, file_size, icon_of, ink, label, offer_list, place_mark,
        quota_subtitle_for, quoted, session_place_chip, small_icon_button, todos_card, where_chip, where_chip_group,
        worktree_check,
    },
    voice,
};

mod attach;
mod places;
mod reply;

use attach::{add, attached_row, remote_files, ways_to_add};
use places::*;
pub(super) use reply::reply_bar;

fn scope(desk: Desk, gh: github::Open) -> impl IntoElement {
    let continuing = computed(move || desk.current().open_session().is_some());
    let shown = dynamic(move || {
        let continuing = continuing.get();
        untracked(|| if continuing { runs(desk).into_element() } else { where_to_work(desk, gh).into_element() })
    });
    let open = computed(move || desk.current().open_session().map(|session| (desk.current(), session.id)));
    let made = dynamic(move || match open.get() {
        Some((host, id)) => untracked(|| tray::running(host, gh, id)).into_element(),
        None => view().into_element(),
    });
    let meter = context_meter(desk);
    let place = view().flex_row().flex_shrink(1.0).min_w(px(0.0)).child(shown);
    let chosen = view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap(px(CHIP_GAP))
        .child(place)
        .child(branching(desk));
    // What runs goes to a second line when it does not fit beside where the session runs, on a
    // tablet as on a computer. On a phone it goes above the capsule: see `phone_running`.
    view()
        .test_id("line-scope")
        .flex_1()
        .flex_row()
        .flex_wrap()
        .min_w(px(0.0))
        .overflow_hidden()
        .items_center()
        .gap(px(CHIP_GAP))
        .child(chosen)
        .child(view().flex_1())
        .child(meter)
        .child(made)
}

/// Compact single-row workspace & branch chips shown above the phone capsule only while composing
/// a new session; disappears (`0pt`) once in an open session.
fn phone_new_session_scope(desk: Desk, gh: github::Open) -> impl IntoElement {
    let composing = computed(move || desk.current().open_session().is_none());
    when(
        move || composing.get(),
        move || {
            view()
                .flex_1()
                .flex_row()
                .min_w(px(0.0))
                .overflow_hidden()
                .items_center()
                .gap(px(CHIP_GAP))
                .child(where_to_work(desk, gh))
                .child(branching(desk))
        },
    )
}

/// Active PR, dev-server, or background-task chips tucked above the phone capsule only when
/// present so open sessions without running tray items keep zero extra chrome.
fn phone_running(desk: Desk, gh: github::Open) -> impl IntoElement {
    let open = computed(move || desk.current().open_session().map(|session| (desk.current(), session.id)));
    dynamic(move || match open.get() {
        Some((host, id)) => untracked(|| {
            view().flex_row().flex_wrap().items_center().gap(px(CHIP_GAP)).child(tray::running(host, gh, id))
        })
        .into_element(),
        None => view().into_element(),
    })
}

fn context_snapshot(desk: Desk) -> Option<ContextSnapshot> {
    let host = desk.current();
    let session = host.open_session()?;
    let usage = session.context_usage?;
    let working = matches!(session.state, SessionState::Running | SessionState::Waiting);
    Some(ContextSnapshot {
        used: usage.used,
        size: usage.size,
        cost_micro: usage.cost_micro,
        currency: usage.currency.map(SharedString::from),
        compactions: host.compactions_of(&session.id),
        working,
    })
}

fn context_meter(desk: Desk) -> impl IntoElement {
    let has_usage = computed(move || desk.current().open_session().and_then(|s| s.context_usage).is_some());
    when(
        move || has_usage.get(),
        move || {
            let snapshot = move || {
                context_snapshot(desk).unwrap_or(ContextSnapshot {
                    used: 0,
                    size: 0,
                    cost_micro: None,
                    currency: None,
                    compactions: 0,
                    working: false,
                })
            };
            ContextMeter {
                snapshot,
                on_compact: move |instructions, mode| {
                    let host = desk.current();
                    if let Some(session) = host.open_session() {
                        host.command(Call::Compact { session: session.id, instructions, mode });
                    }
                },
            }
            .build()
        },
    )
}

fn editing(desk: Desk) -> impl IntoElement {
    let editing = desk.drafts().editing();
    when(
        move || editing.with(Option::is_some),
        move || {
            let keep = small_icon_button(Icon::Close, || tr("app.sessions_composer.keep_what_you_said"))
                .on_press(move || {
                    desk.drafts().cancel_edit();
                })
                .nav_focus_scoped(NavZone::Session, 1, 70, false, move || {
                    desk.drafts().cancel_edit();
                    true
                });
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .pl_3()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(quoted(tr("app.sessions_composer.changing_what_you_said_sending_takes_its"))),
                )
                .child(keep)
        },
    )
}

/// What a session offer says under its id: its title first, so a narrow phone row truncates the
/// computer and age before the title, then the computer when there are several, then when it ran.
pub(super) fn session_offer_under(title: &str, computer: Option<&str>, when: &str) -> SharedString {
    let parts = [title.trim(), computer.unwrap_or_default().trim(), when.trim()];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{00b7} ").into()
}

fn goes_along(desk: Desk, field: LineField) -> impl IntoElement {
    let known = |offered: &Offered| match offered {
        Offered::Provider(offer) => match &offer.preset_model {
            Some((val, _)) => format!("provider {}:{}", offer.agent.id, val),
            None => format!("provider {}", offer.agent.id),
        },
        Offered::SourceTrigger(src) => format!("srctrig {}", src.prefix),
        Offered::SourceItem(item) => format!("srcitem {}:{}", item.prefix, item.id),
        Offered::Session(listed) => format!("{} {}", listed.host.place().home().display(), listed.session.id.0),
        Offered::File(file) => format!("file {}", file.path),
    };
    let offers = move || {
        let several = desk.several();
        let now = desk.current().now_ms();
        let offer = |offered: Offered| {
            let key = known(&offered).into();
            match offered {
                Offered::Provider(p) => {
                    let mut parts: Vec<String> = vec![p.agent.name.clone()];
                    if let Some(ref computer) = p.remote_computer {
                        parts.push(computer.clone());
                    }
                    let active_model = if let Some((_, ref matched_model)) = p.preset_model {
                        parts.push(matched_model.clone());
                        matched_model.clone()
                    } else {
                        if p.only_provider {
                            parts.push(tr_string("app.sessions_composer.fresh_sidecar"));
                        } else if p.is_main {
                            parts.push(tr_string("app.sessions_composer.main"));
                        }
                        let model_name = active_model_name(&p.agent.options, &[]);
                        if !model_name.is_empty() {
                            parts.push(model_name.clone());
                        }
                        model_name
                    };
                    if let Some(ref quota) = p.agent.quota {
                        let note = quota_subtitle_for(quota, &active_model, now);
                        if !note.is_empty() {
                            parts.push(note);
                        }
                    }
                    Offer {
                        key,
                        glyph: Icon::of_agent(&p.agent.name),
                        title: format!("@{}", p.handle).into(),
                        under: parts.join(" \u{00b7} ").into(),
                    }
                }
                Offered::SourceTrigger(src) => {
                    let label = plugin_source_label(&src.plugin, &src.prefix, &src.label);
                    let placeholder = plugin_source_placeholder(&src.plugin, &src.prefix, &src.placeholder);
                    let hint = if placeholder.is_empty() {
                        label
                    } else {
                        SharedString::from(format!("{label} \u{00b7} {placeholder}"))
                    };
                    Offer { key, glyph: Icon::Plugin, title: format!("@{}:", src.prefix).into(), under: hint }
                }
                Offered::SourceItem(item) => {
                    let under = if item.subtitle.is_empty() {
                        item.title
                    } else {
                        format!("{} \u{00b7} {}", item.title, item.subtitle)
                    };
                    Offer {
                        key,
                        glyph: Icon::Plugin,
                        title: format!("@{}:{}", item.prefix, item.id).into(),
                        under: under.into(),
                    }
                }
                Offered::Session(listed) => {
                    let when = when_line(&listed.session, listed.host.now_ms());
                    let computer = several.then(|| listed.host.computer_name());
                    let under = session_offer_under(&listed.session.title, computer.as_deref(), &when);
                    Offer { key, glyph: Icon::At, title: listed.session.id.0.into(), under }
                }
                Offered::File(file) => {
                    let glyph = Icon::of_file(&file.name);
                    Offer { key, glyph, title: file.name.into(), under: file.under.into() }
                }
            }
        };
        desk.offers().into_iter().map(offer).collect::<Vec<_>>()
    };
    let pick = move |key: &SharedString| {
        if let Some(offered) = desk.offers().into_iter().find(|offered| known(offered) == key.as_str()) {
            take_offered(desk, field, &offered);
        }
    };
    let commands = move || {
        let command = |command: AgentCommand| {
            let under = match (command.about.is_empty(), command.hint.is_empty()) {
                (_, true) => command.about,
                (true, false) => command.hint,
                (false, false) => format!("{} \u{00b7} {}", command.about, command.hint),
            };
            Offer {
                key: command.name.clone().into(),
                glyph: Icon::Terminal,
                title: format!("/{}", command.name).into(),
                under: under.into(),
            }
        };
        desk.commands().into_iter().map(command).collect::<Vec<_>>()
    };
    let using = move |name: &SharedString| desk.use_command(name);
    let last_artifact_load = stored(None::<(std::path::PathBuf, SessionId)>);
    let last_artifact_query = stored(None::<String>);
    effect(move || {
        let query = desk.drafts().draft().with(|draft| desk::artifact_asked(draft).map(str::to_owned));
        if last_artifact_query.replace(query.clone()) != query {
            desk.reset_offered();
        }
        let active = query.and_then(|_| {
            let host = desk.current();
            let session = host.open_session()?;
            Some((host, session.id))
        });
        let key = active.as_ref().map(|(h, id)| (h.place().home().clone(), id.clone()));
        let prev = last_artifact_load.replace(key);
        if let Some((host, id)) = active
            && prev != Some((host.place().home().clone(), id.clone()))
        {
            untracked(|| host.load_artifacts(&id));
        }
    });
    let artifacts = move || {
        let offer = |artifact: ArtifactFile| {
            let kind = match artifact.source.as_str() {
                "handed" => tr("app.sessions_composer.handed"),
                _ => tr("app.sessions_composer.artifact"),
            };
            let under = if artifact.bytes > 0 {
                format!("{kind} \u{00b7} {}", file_size(artifact.bytes))
            } else {
                kind.to_string()
            };
            Offer {
                key: artifact.path.into(),
                glyph: Icon::of_file(&artifact.name),
                title: artifact.name.into(),
                under: under.into(),
            }
        };
        desk.artifact_offers().into_iter().map(offer).collect::<Vec<_>>()
    };
    let pick_artifact = move |path: &SharedString| desk.open_offered_artifact(path);
    let (at, by) = (move || desk.offered(), move |step: isize| desk.step_offered(step));
    view()
        .gap_1p5()
        .child(offer_list(l("app.sessions_composer.use"), commands, Choosing { at, by, field }, using))
        .child(offer_list(l("app.sessions_composer.artifacts"), artifacts, Choosing { at, by, field }, pick_artifact))
        .child(offer_list(l("app.sessions_composer.point_at"), offers, Choosing { at, by, field }, pick))
        .child(attached_row(
            move || desk.current(),
            move || desk.drafts().attached(),
            move |key| desk.take_off(&desk.to_line(), key),
        ))
}

fn model_picks(options: &[icebow_proto::AgentOption]) -> (SharedString, Vec<Pick>) {
    let found = options.iter().find(|o| {
        o.category.eq_ignore_ascii_case("model")
            || o.id.eq_ignore_ascii_case("model")
            || o.name.eq_ignore_ascii_case("model")
    });
    match found {
        Some(opt) => (
            opt.id.clone().into(),
            opt.choices
                .iter()
                .map(|c| Pick { key: c.value.clone().into(), name: said(&c.name), about: said(&c.about) })
                .collect(),
        ),
        None => (SharedString::default(), Vec::new()),
    }
}

fn active_model_name(options: &[icebow_proto::AgentOption], chosen: &[icebow_proto::Chosen]) -> String {
    options
        .iter()
        .find(|o| o.kind() == Some(OptionKind::Model))
        .map(|o| active_option_name(o, chosen))
        .unwrap_or_default()
}

fn agent_takers(desk: Desk) -> Vec<Taker> {
    let host = desk.current();
    let now = host.now_ms();
    let preferred = host.preferred();
    let note_for = |agent: &icebow_proto::AgentOffer, chosen: bool| -> String {
        let model = active_model_name(&agent.options, if chosen { &preferred } else { &[] });
        agent.quota.as_ref().map(|q| quota_subtitle_for(q, &model, now)).unwrap_or_default()
    };
    // A session that is not working can go on with another agent, told what came before.
    if let Some(open) = host.open_session() {
        if matches!(open.state, SessionState::Running | SessionState::Waiting) {
            return Vec::new();
        }
        let taker = |agent: icebow_proto::AgentOffer| {
            let chosen = agent.name == open.agent;
            let quota_note = note_for(&agent, chosen).into();
            let (model_option, models) = model_picks(&agent.options);
            Taker {
                key: agent.id.into(),
                name: agent.name.into(),
                chosen,
                quota: agent.quota,
                quota_note,
                model_option,
                models,
            }
        };
        return host.agents().into_iter().map(taker).collect();
    }
    let auto_routing = desk.is_auto_routing();
    let local_agents = host.agents();
    let usual = host.settings().and_then(|settings| settings.taking);
    let next = host.next_agent().filter(|id| auto_routing || local_agents.iter().any(|agent| agent.id == *id));
    let synced_default = desk.synced_default_agent();
    let is_chosen = |agent: &icebow_proto::AgentOffer| -> bool {
        if let Some(next_id) = next.as_ref() {
            return *next_id == agent.id;
        }
        if let Some(default_id) = synced_default.as_ref()
            && auto_routing
        {
            return *default_id == agent.id;
        }
        usual.as_deref() == Some(agent.name.as_str())
    };
    let merged_fleet = if auto_routing {
        Some(desk.fleet_agents())
    } else if !host.chose_none() && desk.remote_attachment_host().is_none() {
        let fleet = desk.merged_project_fleet_agents();
        (!fleet.is_empty()).then_some(fleet)
    } else {
        None
    };
    if let Some(fleet) = merged_fleet {
        let current_home = host.place().home().clone();
        return fleet
            .into_iter()
            .map(|entry| {
                let agent = entry.offer;
                let chosen = (auto_routing || entry.best_home == current_home) && is_chosen(&agent);
                let base_quota = note_for(&agent, chosen);
                let quota_note = if entry.best_home != current_home {
                    if base_quota.is_empty() {
                        entry.best_name
                    } else {
                        SharedString::from(format!("{} \u{00b7} {base_quota}", entry.best_name))
                    }
                } else {
                    base_quota.into()
                };
                let (model_option, models) = model_picks(&agent.options);
                Taker {
                    key: agent.id.into(),
                    name: agent.name.into(),
                    chosen,
                    quota: agent.quota,
                    quota_note,
                    model_option,
                    models,
                }
            })
            .collect();
    }
    let taker = |agent: icebow_proto::AgentOffer| {
        let chosen = is_chosen(&agent);
        let quota_note = note_for(&agent, chosen).into();
        let (model_option, models) = model_picks(&agent.options);
        Taker {
            key: agent.id.into(),
            name: agent.name.into(),
            chosen,
            quota: agent.quota,
            quota_note,
            model_option,
            models,
        }
    };
    local_agents.into_iter().map(taker).collect()
}

fn take_agent(desk: Desk, key: &SharedString) -> bool {
    let mut host = desk.current();
    if host.open_session().is_some() {
        host.switch_agent(key);
        return true;
    }
    let auto_routing = untracked(|| desk.is_auto_routing());
    if auto_routing
        && let Some(target) = untracked(|| desk.routed_host_for(Some(key.as_str())))
        && target != host
    {
        desk.chat_on(&target);
        host = target;
    } else if untracked(|| !host.chose_none() && desk.remote_attachment_host().is_none()) {
        let target = untracked(|| {
            let fleet = desk.merged_project_fleet_agents();
            let entry = fleet.into_iter().find(|entry| entry.offer.id.eq_ignore_ascii_case(key.as_str()))?;
            (entry.best_home != *host.place().home())
                .then(|| desk.hosts().into_iter().find(|h| h.place().home() == &entry.best_home))
                .flatten()
        });
        if let Some(target) = target {
            if !desk.work_on_for_agent(&target) {
                return false;
            }
            host = target;
        }
    }
    let agents = untracked(|| host.agents());
    if !auto_routing && !agents.is_empty() && !agents.iter().any(|agent| agent.id == key.as_str()) {
        return false;
    }
    let usual = untracked(|| host.settings().and_then(|settings| settings.taking));
    let usual = agents.into_iter().find(|agent| Some(&agent.name) == usual.as_ref()).map(|agent| agent.id);
    host.choose_agent(Some(key.to_string()).filter(|key| Some(key) != usual.as_ref()));
    true
}

struct ActiveComposerAgent {
    id: Option<String>,
    name: SharedString,
    options: Vec<icebow_proto::AgentOption>,
    preferred: Vec<icebow_proto::Chosen>,
    needs_take_before_choose: bool,
}

/// Resolves the single active provider and its option catalog for the composer chip and menu so
/// the provider logo and displayed model/effort can never come from two different providers.
fn active_composer_agent(desk: Desk) -> ActiveComposerAgent {
    let host = desk.current();
    if let Some(session) = host.open_session() {
        return ActiveComposerAgent {
            id: None,
            name: SharedString::from(session.agent),
            options: host.agent_options(),
            preferred: session.chosen,
            needs_take_before_choose: false,
        };
    }
    let settings = host.settings();
    let usual = settings.as_ref().and_then(|s| s.taking.clone());
    let next = host.next_agent();
    if desk.is_auto_routing() {
        let fleet = desk.fleet_agents();
        let synced_default = desk.synced_default_agent();
        let chosen_entry = fleet
            .iter()
            .find(|entry| {
                if let Some(next_id) = next.as_ref() {
                    *next_id == entry.offer.id
                } else if let Some(default_id) = synced_default.as_ref() {
                    *default_id == entry.offer.id
                } else {
                    usual.as_deref() == Some(entry.offer.name.as_str())
                }
            })
            .or_else(|| (fleet.len() == 1).then(|| &fleet[0]));
        if let Some(entry) = chosen_entry {
            let on_current = entry.best_home == *host.place().home();
            let host_matches = on_current
                && (next.as_deref() == Some(entry.offer.id.as_str())
                    || (next.is_none() && usual.as_deref() == Some(entry.offer.name.as_str())));
            let options = if host_matches { host.agent_options() } else { entry.offer.options.clone() };
            let preferred = if host_matches { host.preferred() } else { Vec::new() };
            return ActiveComposerAgent {
                id: Some(entry.offer.id.clone()),
                name: SharedString::from(entry.offer.name.clone()),
                options,
                preferred,
                needs_take_before_choose: !host_matches,
            };
        }
    }
    let enabled = host.agents();
    if let Some(agent) = next.as_deref().and_then(|id| enabled.iter().find(|a| a.id == id)) {
        return ActiveComposerAgent {
            id: Some(agent.id.clone()),
            name: SharedString::from(agent.name.clone()),
            options: host.agent_options(),
            preferred: host.preferred(),
            needs_take_before_choose: false,
        };
    }
    if let Some(usual_name) = usual {
        let id = enabled.iter().find(|a| a.name == usual_name).map(|a| a.id.clone());
        return ActiveComposerAgent {
            id,
            name: SharedString::from(usual_name),
            options: host.agent_options(),
            preferred: host.preferred(),
            needs_take_before_choose: false,
        };
    }
    if enabled.len() == 1 {
        let only = &enabled[0];
        return ActiveComposerAgent {
            id: Some(only.id.clone()),
            name: SharedString::from(only.name.clone()),
            options: only.options.clone(),
            preferred: Vec::new(),
            needs_take_before_choose: true,
        };
    }
    ActiveComposerAgent {
        id: None,
        name: SharedString::default(),
        options: Vec::new(),
        preferred: Vec::new(),
        needs_take_before_choose: false,
    }
}

fn choosable_options(options: &[icebow_proto::AgentOption], preferred: &[icebow_proto::Chosen]) -> Vec<Choosable> {
    options
        .iter()
        .map(|option| {
            let valid = |value: &String| {
                option.choices.is_empty() || option.choices.iter().any(|choice| choice.value == *value)
            };
            let named =
                |value: &str| option.choices.iter().find(|choice| choice.value == value).map(|c| c.name.clone());
            let own =
                preferred.iter().find(|chosen| chosen.id == option.id).map(|chosen| chosen.value.clone()).filter(valid);
            let usual = Some(option.chosen.clone()).filter(|usual| !usual.is_empty()).filter(valid);
            let chosen = own.clone().or(usual).unwrap_or_else(|| option.current.clone());
            let choices = option
                .choices
                .iter()
                .map(|c| Pick { key: c.value.clone().into(), name: said(&c.name), about: said(&c.about) })
                .collect();
            Choosable {
                key: option.id.clone().into(),
                name: option.name.clone().into(),
                category: option.category.clone().into(),
                says: said(&named(&chosen).unwrap_or_else(|| chosen.clone())),
                own: own.is_some(),
                default_value: option.current.clone().into(),
                choices,
                chosen: chosen.into(),
            }
        })
        .collect()
}

fn agent_options(desk: Desk) -> Vec<Choosable> {
    let active = active_composer_agent(desk);
    choosable_options(&active.options, &active.preferred)
}

fn choose_agent_option(desk: Desk, option: &SharedString, value: &SharedString) {
    let active = untracked(|| active_composer_agent(desk));
    if active.needs_take_before_choose
        && let Some(id) = active.id
        && !take_agent(desk, &SharedString::from(id))
    {
        return;
    }
    desk.current().prefer(option, value);
}

fn agent_menu_title(desk: Desk) -> SharedString {
    if desk.current().open_session().is_some() {
        tr("app.sessions_composer.for_this_session")
    } else {
        tr("app.sessions_composer.for_the_next_session")
    }
}

fn phone_folders_subtitle(desk: Desk) -> Option<SharedString> {
    let session = desk.current().open_session()?;
    if session.archived {
        return None;
    }
    let summary = match session.projects.as_slice() {
        [] => tr_string("app.sessions_feed.no_folder"),
        [only] => only.clone(),
        [first, rest @ ..] => format!("{first} +{}", rest.len()),
    };
    Some(summary.into())
}

fn phone_menu(desk: Desk, remote_files_open: Signal<bool>) -> impl IntoElement {
    let host = move || desk.current();
    let folders_open = signal(false);
    let menu = PhoneComposerMenu {
        ways: move || ways_to_add(host()),
        on_add: move |way| add(desk, host(), desk.to_line(), way, remote_files_open),
        takers: move || agent_takers(desk),
        on_take: move |key: &SharedString| {
            take_agent(desk, key);
        },
        title: move || agent_menu_title(desk),
        options: move || agent_options(desk),
        on_open: move || host().look_settings(),
        on_choose: move |option: &SharedString, value: &SharedString| choose_agent_option(desk, option, value),
        folders: move || phone_folders_subtitle(desk),
        on_open_folders: move || folders_open.set(true),
        context: move || context_snapshot(desk),
        on_compact: move |instructions, mode| {
            let host = desk.current();
            if let Some(session) = host.open_session() {
                host.command(Call::Compact { session: session.id, instructions, mode });
            }
        },
    }
    .build();
    let sheet = session_folders_picker(desk, folders_open, None);
    view().flex_shrink_0().child(menu).child(sheet)
}

fn agent(desk: Desk) -> impl IntoElement {
    let host = move || desk.current();
    let prefs = desk.prefs();
    let takers = move || agent_takers(desk);
    let take = move |key: &SharedString| {
        take_agent(desk, key);
    };
    let all = move || agent_options(desk);
    let title = move || agent_menu_title(desk);
    let named = move || active_composer_agent(desk).name;
    let agent = move || match named() {
        name if name.is_empty() => tr("app.sessions_composer.agent"),
        name => name,
    };
    let pick_model = move |agent_key: &SharedString, option_key: &SharedString, model_key: &SharedString| {
        if take_agent(desk, agent_key) {
            host().prefer(option_key, model_key);
        }
    };
    let shows = move || !named().is_empty() || takers().len() > 1 || !all().is_empty();
    when(shows, move || {
        AgentMenu {
            takers,
            on_take: take,
            title,
            options: all,
            on_open: move || host().look_settings(),
            on_choose: move |option: &SharedString, value: &SharedString| choose_agent_option(desk, option, value),
            on_pick_model: pick_model,
            pinned: move || prefs.pinned(),
            on_pin: move |agent_key: &SharedString, model_key: &SharedString| prefs.toggle_pin(agent_key, model_key),
        }
        .build(agent)
    })
}

/// What the line asks for: `planned` when the open session waits on its agent's plan, which what
/// is said then changes.
fn placeholder(quoting: bool, open: bool, going: bool, planned: bool) -> String {
    let short = compact();
    let key = match (quoting, open, going) {
        (true, ..) if planned => "composer.placeholder.quote_plan",
        _ if planned && short => "composer.placeholder.plan_short",
        _ if planned => "composer.placeholder.plan",
        (true, ..) => "composer.placeholder.quote",
        (false, true, true) if short => "composer.placeholder.working_short",
        (false, true, true) => "composer.placeholder.working",
        (false, true, false) if short => "composer.placeholder.more_short",
        (false, true, false) => "composer.placeholder.more",
        (false, false, _) if short => "composer.placeholder.new_short",
        (false, false, _) => "composer.placeholder.new",
    };
    crate::i18n::tr_string(key)
}

fn dock(desk: Desk) -> impl IntoElement {
    let host = move || desk.current();
    let open = move || host().open_session();
    let todos = move || {
        let Some(session) = open() else { return Vec::new() };
        let turn = matches!(session.state, SessionState::Running | SessionState::Waiting);
        let pinned = turn || timeline::in_background(&session) > 0;
        if pinned { host().todos_of(&session.id, turn) } else { Vec::new() }
    };
    let listed = computed(move || !todos().is_empty());
    let shown = computed(move || listed.get().then(|| open().map(|session| session.id)));
    view().gap_1p5().pointer_events(PointerEvents::BoxNone).child(dynamic(move || {
        shown.get().map(|_| {
            untracked(|| view().gap_1p5().pointer_events(PointerEvents::BoxNone).child(todos_card(todos, true, true)))
        })
    }))
}

fn take_offered(desk: Desk, field: LineField, offered: &Offered) {
    let inserted = match offered {
        Offered::Provider(offer) => {
            if let Some((model_val, _)) = &offer.preset_model {
                let val = model_val.clone();
                desk.update_sidecar_draft(&offer.agent.id, |d| d.model = Some(val));
            }
            field.insert_role(&offer.handle)
        }
        Offered::SourceTrigger(src) => field.insert_source_prefix(&src.prefix),
        Offered::SourceItem(item) => field.insert_source(&item.prefix, &item.id),
        Offered::Session(listed) => {
            let on = untracked(|| desk.session_on(listed));
            field.insert_session(&listed.session.id.0, on.as_deref())
        }
        Offered::File(file) => field.insert_file(&file.name, &file.path),
    };
    if !inserted {
        desk.take(offered);
    }
}

/// Leading `@provider` currently typed in the draft (used to display the minimal sidecar route bar).
fn leading_provider_in_draft(desk: Desk) -> Option<ProviderOffer> {
    // Gathering the providers copies every agent and its options: only a draft that starts with
    // `@` can name one, so the rest of what is typed skips it.
    if !desk.drafts().draft().with(|draft| draft.trim_start().starts_with('@')) {
        return None;
    }
    let draft = desk.drafts().draft().get();
    let providers = desk.providers();
    let mut tokens: Vec<&str> = Vec::new();
    for p in &providers {
        tokens.push(p.handle.as_str());
        for alias in &p.aliases {
            if !tokens.contains(&alias.as_str()) {
                tokens.push(alias.as_str());
            }
        }
    }
    let matched = naming::leading_role(&draft, &tokens)?.0.to_owned();
    Desk::match_provider(&matched, &providers).cloned()
}

fn sidecar_option_choices(
    options: &[icebow_proto::AgentOption],
    kind: OptionKind,
    selected: Option<&str>,
) -> Vec<SidecarOptionChoice> {
    let Some(opt) = options.iter().find(|o| o.kind() == Some(kind) && !o.choices.is_empty()) else {
        return Vec::new();
    };
    let default_name = active_option_name(opt, &[]);
    let mut out = Vec::with_capacity(opt.choices.len() + 1);
    out.push(SidecarOptionChoice {
        key: SharedString::default(),
        name: tr("common.default"),
        about: SharedString::from(default_name),
        chosen: selected.is_none(),
    });
    for c in &opt.choices {
        let is_chosen = selected.is_some_and(|s| s == c.value || s.eq_ignore_ascii_case(&c.name));
        out.push(SidecarOptionChoice {
            key: SharedString::from(c.value.clone()),
            name: SharedString::from(c.name.clone()),
            about: SharedString::from(c.about.clone()),
            chosen: is_chosen,
        });
    }
    out
}

/// Quiet minimal 2-chip inline routing bar shown above the Line when the draft begins with
/// `@provider` (`Model` w/ Effort popover + `Context` popover).
fn sidecar_route_pill(desk: Desk) -> impl IntoElement {
    let active = computed(move || leading_provider_in_draft(desk));
    when(
        move || active.with(Option::is_some),
        move || {
            let handle =
                move || active.with(|p| p.as_ref().map(|p| SharedString::from(p.handle.clone())).unwrap_or_default());
            let agent_name = move || {
                active.with(|p| p.as_ref().map(|p| SharedString::from(p.agent.name.clone())).unwrap_or_default())
            };
            let agent_id = move || active.with(|p| p.as_ref().map(|p| p.agent.id.clone()).unwrap_or_default());
            let draft_cfg = computed(move || desk.sidecar_draft_for(&agent_id()));
            let models = computed(move || {
                let selected = draft_cfg.with(|d| d.model.clone());
                active.with(|p| {
                    p.as_ref()
                        .map(|p| sidecar_option_choices(&p.agent.options, OptionKind::Model, selected.as_deref()))
                        .unwrap_or_default()
                })
            });
            let efforts = computed(move || {
                let selected = draft_cfg.with(|d| d.effort.clone());
                active.with(|p| {
                    p.as_ref()
                        .map(|p| sidecar_option_choices(&p.agent.options, OptionKind::Effort, selected.as_deref()))
                        .unwrap_or_default()
                })
            });
            let model_label = move || {
                let (sel_model, sel_effort) = draft_cfg.with(|d| (d.model.clone(), d.effort.clone()));
                active.with(|p| {
                    let Some(p) = p.as_ref() else { return tr("common.default") };
                    let model_name = match sel_model.as_deref() {
                        Some(m) => OptionKind::Model.display_name(&p.agent.options, Some(m)),
                        None => p
                            .agent
                            .options
                            .iter()
                            .find(|o| o.kind() == Some(OptionKind::Model))
                            .map(|o| active_option_name(o, &[]))
                            .filter(|name| !name.is_empty())
                            .unwrap_or_else(|| tr_string("common.default")),
                    };
                    let effort_name = match sel_effort.as_deref() {
                        Some(e) => OptionKind::Effort.display_name(&p.agent.options, Some(e)),
                        None => p
                            .agent
                            .options
                            .iter()
                            .find(|o| o.kind() == Some(OptionKind::Effort))
                            .map(|o| active_option_name(o, &[]))
                            .unwrap_or_default(),
                    };
                    if effort_name.is_empty() {
                        SharedString::from(model_name)
                    } else {
                        SharedString::from(format!("{model_name} \u{00b7} {effort_name}"))
                    }
                })
            };
            let context_mode = move || draft_cfg.with(|d| d.context_mode);
            let remote = move || {
                active.with(|p| {
                    let comp = p.as_ref()?.remote_computer.as_ref()?;
                    Some(SharedString::from(comp.clone()))
                })
            };

            SidecarRouteBar {
                handle,
                agent_name,
                model_label,
                models: move || models.get(),
                efforts: move || efforts.get(),
                context_mode,
                remote,
                on_pick_model: move |val: Option<&str>| {
                    let id = untracked(agent_id);
                    if !id.is_empty() {
                        let next = val.map(str::to_owned);
                        desk.update_sidecar_draft(&id, |d| d.model = next);
                    }
                },
                on_pick_effort: move |val: Option<&str>| {
                    let id = untracked(agent_id);
                    if !id.is_empty() {
                        let next = val.map(str::to_owned);
                        desk.update_sidecar_draft(&id, |d| d.effort = next);
                    }
                },
                on_pick_context: move |next: SidecarContextMode| {
                    let id = untracked(agent_id);
                    if !id.is_empty() {
                        desk.update_sidecar_draft(&id, |d| d.context_mode = next);
                    }
                },
            }
            .build()
        },
    )
}

/// Dismissible inline offer bar above the Line when a resting session has high context
/// utilization (>= 80%) or warning-level idle utilization (>= 70% and >= 100k tokens, idle >= 5 min).
fn context_nudge_pill(desk: Desk) -> impl IntoElement {
    let dismissed: Signal<Option<(SessionId, u64)>> = signal(None);
    let now = signal(nsh_core::time::unix_ms());
    let pane_active = crate::keybindings::PaneActive::current();
    let should_tick = computed(move || {
        if lifecycle() == nsh_core::platform::Lifecycle::Background || !pane_active.is_none_or(|gate| gate.get()) {
            return false;
        }
        desk.current().open_session().is_some_and(|session| {
            matches!(session.state, SessionState::Done | SessionState::Stopped) && session.context_usage.is_some()
        })
    });
    effect(move || {
        if !should_tick.get() {
            return;
        }
        let _ = now.try_set(nsh_core::time::unix_ms());
        spawn(async move {
            loop {
                timer(std::time::Duration::from_secs(60)).await;
                if !now.try_set(nsh_core::time::unix_ms()) {
                    break;
                }
            }
        });
    });
    let nudge = computed(move || {
        let now_ms = now.get() as u64;
        let session = desk.current().open_session()?;
        let resting = matches!(session.state, SessionState::Done | SessionState::Stopped);
        let usage = session.context_usage?;
        let key = (session.id.clone(), usage.updated_ms);
        if dismissed.with(|d| d.as_ref() == Some(&key)) {
            return None;
        }
        let idle_ms = now_ms.saturating_sub(session.updated_ms);
        let reason = context_nudge_reason(usage.used, usage.size, resting, idle_ms)?;
        Some((session.id, usage.updated_ms, reason, usage.percent()))
    });
    when(
        move || nudge.with(Option::is_some),
        move || {
            let reason = move || nudge.with(|n| n.as_ref().map(|(_, _, r, _)| r.clone()).unwrap_or_default());
            let percent = move || nudge.with(|n| n.as_ref().and_then(|(_, _, _, p)| *p));
            ContextNudgeBar {
                reason,
                percent,
                on_compact: move || {
                    if let Some((session, updated_ms, _, _)) = nudge.get_untracked() {
                        dismissed.set(Some((session.clone(), updated_ms)));
                        desk.current().command(Call::Compact {
                            session,
                            instructions: None,
                            mode: icebow_proto::CompactMode::Auto,
                        });
                    }
                },
                on_dismiss: move || {
                    if let Some((session, updated_ms, _, _)) = nudge.get_untracked() {
                        dismissed.set(Some((session, updated_ms)));
                    }
                },
            }
            .build()
        },
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteDraftKind {
    Dictated,
    Predicted,
}

pub(super) fn bar(
    desk: Desk,
    field: LineField,
    gh: github::Open,
    composing: Signal<bool>,
    composer_blocked: impl Fn() -> bool + Copy + 'static,
    phone: bool,
    phone_dock: Option<impl IntoElement>,
) -> View {
    let host = move || desk.current();
    let going = move || {
        let host = host();
        host.open_session().is_some_and(|session| {
            matches!(session.state, SessionState::Running | SessionState::Waiting) || host.is_sending_to(&session.id)
        })
    };
    let voice_owner = Owner::current();
    let listening = signal(false);
    let starting = signal(false);
    let finishing = signal(false);
    let voice_level = signal(0.0_f32);
    let remote_holding = signal(false);
    let remote_hands_free = signal(false);
    let remote_source: Signal<Option<SharedString>> = signal(None);
    let remote_draft_ready: Signal<Option<RemoteDraftKind>> = signal(None);
    let auto_send_seq = signal(0_u64);
    let auto_send_pending = signal(false);
    let voice_run_id = stored(0_u64);
    let kb = desk.keybindings();

    let cancel_voice_all = move || {
        remote_holding.set(false);
        remote_hands_free.set(false);
        remote_source.set(None);
        auto_send_pending.set(false);
        auto_send_seq.update(|s| *s = s.wrapping_add(1));
        if listening.get_untracked() || starting.get_untracked() || finishing.get_untracked() {
            listening.set(false);
            starting.set(false);
            finishing.set(false);
            voice_level.set(0.0);
            kb.stop_external_mic_pcm();
            voice::stop();
        }
    };

    // Clear "draft ready" pill once the draft is sent, cleared, or when switching sessions.
    effect(move || {
        let empty = desk.drafts().draft().with(|t| t.trim().is_empty());
        if empty {
            if remote_draft_ready.get_untracked().is_some() {
                remote_draft_ready.set(None);
            }
            if auto_send_pending.get_untracked() {
                auto_send_pending.set(false);
                auto_send_seq.update(|s| *s = s.wrapping_add(1));
            }
        }
    });
    let active_session = computed(move || host().shown_session().map(|s| (host(), s.id)));
    let last_session = stored(untracked(|| active_session.get()));
    effect(move || {
        let cur = active_session.get();
        let changed = last_session.with(|prev| {
            if *prev != cur {
                *prev = cur;
                true
            } else {
                false
            }
        });
        if changed {
            if remote_draft_ready.get_untracked().is_some() {
                remote_draft_ready.set(None);
            }
            if auto_send_pending.get_untracked() {
                auto_send_pending.set(false);
                auto_send_seq.update(|s| *s = s.wrapping_add(1));
            }
        }
    });

    // Keep IME composition status synchronized with Drafts so incoming remote draft updates
    // never interrupt active composition, and flush any dirty draft immediately on blur.
    effect(move || {
        desk.drafts().set_composing(field.is_composing());
    });
    let was_focused = stored(false);
    effect(move || {
        let focused = field.is_focused();
        let blurred = was_focused.with(|prev| {
            let was = *prev;
            *prev = focused;
            was && !focused
        });
        if blurred {
            untracked(|| desk.flush_current_draft());
        }
    });
    let was_active = stored(untracked(|| lifecycle() == nsh_core::platform::Lifecycle::Active));
    effect(move || {
        let active = lifecycle() == nsh_core::platform::Lifecycle::Active;
        let leaving = was_active.with(|prev| {
            let was = *prev;
            *prev = active;
            was && !active
        });
        if leaving {
            untracked(|| {
                field.sync();
                desk.flush_current_draft();
            });
        }
    });

    // The signals made here are gone by the time a cleanup runs, so it reads this instead.
    let dictating = Rc::new(std::cell::Cell::new(false));
    let heard = Rc::clone(&dictating);
    effect(move || heard.set(listening.get() || starting.get() || finishing.get()));
    cleanup(move || {
        if dictating.get() {
            kb.stop_external_mic_pcm();
            voice::stop();
        }
        desk.drafts().set_composing(false);
        desk.flush_current_draft();
    });

    // Helper that consumes a `voice::Event` stream into the Line draft and handles post-dictation
    // Confirm-with-OK vs Auto-Send behavior for remote walkie-talkie sessions.
    let drive_voice = move |mut events: tokio::sync::mpsc::UnboundedReceiver<voice::Event>,
                            prefix: String,
                            from_remote: bool,
                            run_id: u64| {
        starting.set(true);
        finishing.set(false);
        voice_level.set(0.0);
        let draft = desk.drafts().draft();
        voice_owner.run(|| {
            drop(spawn(async move {
                let mut got_final = false;
                while let Some(event) = events.recv().await {
                    if voice_run_id.with(|cur| *cur != run_id) {
                        return;
                    }
                    match event {
                        voice::Event::Started => {
                            starting.set(false);
                            finishing.set(false);
                            listening.set(true);
                        }
                        voice::Event::Level(level) => {
                            if listening.get_untracked() && !finishing.get_untracked() {
                                voice_level.set(level);
                            }
                        }
                        voice::Event::Partial(spoken) => {
                            if listening.get_untracked() && !spoken.trim().is_empty() {
                                draft.set(voice::merge_dictation(&prefix, &spoken));
                            }
                        }
                        voice::Event::Final(spoken) => {
                            let merged = if spoken.trim().is_empty() {
                                draft.get_untracked()
                            } else {
                                let merged = voice::merge_dictation(&prefix, &spoken);
                                draft.set(merged.clone());
                                merged
                            };
                            listening.set(false);
                            starting.set(false);
                            finishing.set(false);
                            remote_hands_free.set(false);
                            voice_level.set(0.0);
                            remote_source.set(None);
                            got_final = true;
                            if from_remote && !merged.trim().is_empty() {
                                if kb.external_mic_auto_send() {
                                    let next_seq = auto_send_seq.get_untracked().wrapping_add(1);
                                    auto_send_seq.set(next_seq);
                                    auto_send_pending.set(true);
                                    voice_owner.run(|| {
                                        drop(spawn(async move {
                                            timer(std::time::Duration::from_millis(1200)).await;
                                            if auto_send_seq.get_untracked() != next_seq
                                                || !auto_send_pending.get_untracked()
                                            {
                                                return;
                                            }
                                            auto_send_pending.set(false);
                                            let to_send = desk.drafts().draft().get_untracked().trim().to_owned();
                                            if !to_send.is_empty() && untracked(|| host().can_send()) {
                                                desk.drafts().draft().set(String::new());
                                                desk.send(to_send);
                                            }
                                        }));
                                    });
                                } else {
                                    remote_draft_ready.set(Some(RemoteDraftKind::Dictated));
                                }
                            }
                            break;
                        }
                        voice::Event::Stopped => {
                            listening.set(false);
                            starting.set(false);
                            finishing.set(false);
                            remote_hands_free.set(false);
                            voice_level.set(0.0);
                            remote_source.set(None);
                            break;
                        }
                        voice::Event::Error(why) => {
                            listening.set(false);
                            starting.set(false);
                            finishing.set(false);
                            remote_hands_free.set(false);
                            voice_level.set(0.0);
                            remote_source.set(None);
                            host().say(why);
                            break;
                        }
                    }
                }
                if voice_run_id.with(|cur| *cur == run_id) {
                    listening.set(false);
                    starting.set(false);
                    finishing.set(false);
                    remote_hands_free.set(false);
                    voice_level.set(0.0);
                    remote_source.set(None);
                    if from_remote
                        && !got_final
                        && !draft.get_untracked().trim().is_empty()
                        && !kb.external_mic_auto_send()
                    {
                        remote_draft_ready.set(Some(RemoteDraftKind::Dictated));
                    }
                }
            }));
        });
    };

    if is_desktop() && voice::available() {
        let start_remote_voice = move |hands_free: bool| {
            auto_send_pending.set(false);
            auto_send_seq.update(|s| *s = s.wrapping_add(1));
            remote_draft_ready.set(None);
            remote_holding.set(!hands_free);
            remote_hands_free.set(hands_free);

            let prefix = desk.drafts().draft().get_untracked();
            let run_id = voice_run_id.with(|id| {
                *id = id.wrapping_add(1);
                *id
            });

            if let Some((mut ble_rx, mic_label)) = kb.start_external_mic_pcm() {
                let (fwd_tx, fwd_rx) = tokio::sync::mpsc::unbounded_channel();
                let got_audio = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let got_audio_pump = std::sync::Arc::clone(&got_audio);
                voice_owner.run(|| {
                    drop(spawn(async move {
                        while let Some(chunk) = ble_rx.recv().await {
                            got_audio_pump.store(true, std::sync::atomic::Ordering::Relaxed);
                            if fwd_tx.send(chunk).is_err() {
                                break;
                            }
                        }
                    }));
                });

                match voice::start_pcm_stream(16_000.0, fwd_rx) {
                    Ok(events) => {
                        remote_source.set(Some(said(mic_label)));
                        drive_voice(events, prefix.clone(), true, run_id);
                        voice_owner.run(|| {
                            drop(spawn(async move {
                                timer(std::time::Duration::from_millis(450)).await;
                                if got_audio.load(std::sync::atomic::Ordering::Relaxed)
                                    || (!remote_holding.get_untracked() && !remote_hands_free.get_untracked())
                                    || voice_run_id.with(|cur| *cur != run_id)
                                {
                                    return;
                                }
                                kb.stop_external_mic_pcm();
                                voice::stop();
                                let fallback_id = voice_run_id.with(|id| {
                                    *id = id.wrapping_add(1);
                                    *id
                                });
                                if let Ok(mac_events) = voice::start() {
                                    remote_source.set(Some(tr("app.sessions_composer.mac_mic")));
                                    drive_voice(mac_events, prefix, true, fallback_id);
                                }
                            }));
                        });
                        return;
                    }
                    Err(_) => {
                        kb.stop_external_mic_pcm();
                    }
                }
            }

            match voice::start() {
                Ok(events) => {
                    remote_source.set(Some(tr("app.sessions_composer.mac_mic")));
                    drive_voice(events, prefix, true, run_id);
                }
                Err(why) => {
                    remote_holding.set(false);
                    remote_hands_free.set(false);
                    host().say(why);
                }
            }
        };

        let on_mic_press = move || {
            if remote_hands_free.get_untracked() {
                remote_hands_free.set(false);
                kb.stop_external_mic_pcm();
                voice::finish();
                return;
            }
            if remote_holding.get_untracked() {
                return;
            }
            start_remote_voice(false);
        };

        let on_mic_release = move || {
            if !remote_holding.get_untracked() {
                return;
            }
            remote_holding.set(false);
            kb.stop_external_mic_pcm();
            voice::finish();
        };

        let on_mic_double_tap = move || {
            if remote_hands_free.get_untracked() {
                remote_hands_free.set(false);
                kb.stop_external_mic_pcm();
                voice::finish();
                return;
            }
            cancel_voice_all();
            start_remote_voice(true);
        };

        effect(move || {
            if lifecycle() != nsh_core::platform::Lifecycle::Active && remote_hands_free.get_untracked() {
                cancel_voice_all();
            }
        });

        kb.set_external_mic_handlers(on_mic_press, on_mic_release, on_mic_double_tap);
    }

    let remote_voice_pill = move || {
        when(
            move || remote_source.get().is_some() || auto_send_pending.get() || remote_draft_ready.get().is_some(),
            move || {
                let status_text = move || -> SharedString {
                    if let Some(src) = remote_source.get() {
                        if remote_hands_free.get() {
                            tr_args("app.sessions_composer.listening_src_tap_mic_to_finish", &[("src", &src)])
                        } else {
                            tr_args("app.sessions_composer.listening_src_release_mic_to_finish", &[("src", &src)])
                        }
                    } else if auto_send_pending.get() {
                        crate::i18n::tr("composer.dictation.sending")
                    } else if remote_draft_ready.get() == Some(RemoteDraftKind::Predicted) {
                        tr("app.sessions_composer.suggested_tap_ok_to_send")
                    } else {
                        tr("app.sessions_composer.dictated_tap_ok_to_send")
                    }
                };
                let is_live = move || remote_source.get().is_some() || auto_send_pending.get();
                let pill_icon = move || {
                    if !is_live() && remote_draft_ready.get() == Some(RemoteDraftKind::Predicted) {
                        Icon::Remote
                    } else {
                        Icon::Talk
                    }
                };
                let pill = view().flex_row().items_center().justify_between().gap_2().px_3().py_1p5().rounded_full();
                // Over the timeline on a phone the pill is of glass, and its glyph alone shows it live.
                let pill = if afloat() {
                    afloat_surface(pill)
                } else {
                    pill.border_1()
                        .border_color(move || if is_live() { ink(Ink::Live).opacity(0.45) } else { theme().border })
                        .bg(move || if is_live() { ink(Ink::LiveWash) } else { theme().card })
                };
                pill.test_id("remote-voice-pill")
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(
                                view()
                                    .text_color(
                                        move || {
                                            if is_live() { ink(Ink::Live) } else { theme().muted_foreground }
                                        },
                                    )
                                    .child(icon_of(pill_icon, 12.0)),
                            )
                            .child(
                                label(status_text, Type::Meta)
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(crate::ui::paint::FOREGROUND),
                            ),
                    )
                    .child(when(
                        move || auto_send_pending.get() || remote_draft_ready.get().is_some(),
                        move || {
                            let cancel_voice = move || {
                                auto_send_pending.set(false);
                                auto_send_seq.update(|s| *s = s.wrapping_add(1));
                                remote_draft_ready.set(None);
                                desk.drafts().draft().set(String::new());
                            };
                            button(Variant::Ghost, ButtonSize::Xs, move || {
                                if auto_send_pending.get() {
                                    tr("common.cancel")
                                } else {
                                    tr("app.sessions_composer.discard")
                                }
                            })
                            .on_press(cancel_voice)
                            .nav_focus_scoped(NavZone::Session, 1, 80, false, move || {
                                cancel_voice();
                                true
                            })
                        },
                    ))
            },
        )
    };

    let welcoming =
        move || host().shown_session().is_none() && !composing.get() && settings::welcome_step(desk).is_some();
    let show_line =
        move || host().has_host() && !welcoming() && (!phone || host().shown_session().is_some() || composing.get());
    let line = when(show_line, move || {
        let talk_rc: Option<Rc<dyn Fn()>> = voice::available().then(|| {
            Rc::new(move || {
                if listening.get_untracked() {
                    if finishing.get_untracked() {
                        cancel_voice_all();
                    } else {
                        finishing.set(true);
                        voice_level.set(0.0);
                        kb.stop_external_mic_pcm();
                        voice::finish();
                    }
                    return;
                }
                if starting.get_untracked() || finishing.get_untracked() {
                    cancel_voice_all();
                    return;
                }
                let prefix = desk.drafts().draft().get_untracked();
                let run_id = voice_run_id.with(|id| {
                    *id = id.wrapping_add(1);
                    *id
                });
                match voice::start() {
                    Ok(events) => drive_voice(events, prefix, false, run_id),
                    Err(why) => host().say(why),
                }
            }) as Rc<dyn Fn()>
        });
        if let Some(talk_action) = talk_rc.clone() {
            desk.keybindings().register_action(crate::keybindings::ActionId::ComposerTalk, move || {
                talk_action();
                true
            });
        }
        // Tap Right (or custom binding) accepts the current ghost prompt prediction into the draft.
        desk.keybindings().register_action(crate::keybindings::ActionId::ComposerAcceptPrediction, move || {
            if untracked(composer_blocked) || untracked(|| field.is_composing()) {
                return false;
            }
            field.sync();
            if !desk.drafts().draft().with_untracked(|t| t.is_empty()) {
                return false;
            }
            let Some(predicted) = untracked(|| host().prediction()) else {
                return false;
            };
            auto_send_pending.set(false);
            auto_send_seq.update(|s| *s = s.wrapping_add(1));
            desk.drafts().draft().set(predicted.to_string());
            let from_remote = untracked(|| kb.has_active_input_plugin());
            if from_remote {
                remote_draft_ready.set(Some(RemoteDraftKind::Predicted));
            } else {
                field.focus();
            }
            true
        });
        // Double-tap Right accepts and immediately sends the current ghost prompt prediction.
        desk.keybindings().register_action(crate::keybindings::ActionId::ComposerSendPrediction, move || {
            if untracked(composer_blocked) || untracked(|| field.is_composing()) || !untracked(|| host().can_send()) {
                return false;
            }
            field.sync();
            if !desk.drafts().draft().with_untracked(|t| t.is_empty()) {
                return false;
            }
            let Some(predicted) = untracked(|| host().prediction()) else {
                return false;
            };
            let text = predicted.trim().to_owned();
            if text.is_empty() {
                return false;
            }
            remote_draft_ready.set(None);
            cancel_voice_all();
            desk.send(text);
            true
        });
        let send_current_draft = move || -> bool {
            if untracked(composer_blocked) || untracked(|| field.is_composing()) {
                return false;
            }
            field.sync();
            let text = desk.drafts().draft().get_untracked().trim().to_owned();
            let has_extra = untracked(|| {
                desk.drafts().has_attached()
                    || desk.drafts().quotes().with_untracked(|quotes| {
                        quotes.iter().any(|q| !q.reply.trim().is_empty() || q.quoted_sidecar().is_some())
                    })
            });
            if (text.is_empty() && !has_extra) || !untracked(|| host().can_send()) {
                return false;
            }
            batch(|| {
                remote_draft_ready.set(None);
                cancel_voice_all();
                desk.drafts().draft().set(String::new());
                desk.send(text);
            });
            true
        };
        let dismiss_remote_composer = move || -> bool {
            if untracked(composer_blocked) {
                return false;
            }
            if remote_hands_free.get_untracked() {
                cancel_voice_all();
                return true;
            }
            if auto_send_pending.get_untracked() {
                auto_send_pending.set(false);
                auto_send_seq.update(|s| *s = s.wrapping_add(1));
                return true;
            }
            if remote_draft_ready.get_untracked().is_some() {
                remote_draft_ready.set(None);
                desk.drafts().draft().set(String::new());
                return true;
            }
            false
        };
        effect(move || {
            let active = kb.nav().mode() == crate::keybindings::NavMode::Session
                && !composer_blocked()
                && (remote_draft_ready.get().is_some() || auto_send_pending.get());
            kb.set_composer_confirm_active(active);
        });
        cleanup(move || {
            kb.set_composer_confirm_active(false);
        });
        kb.nav().register_nav(
            crate::keybindings::NavPriority::Composer,
            move || {
                kb.nav().mode() == crate::keybindings::NavMode::Session
                    && !composer_blocked()
                    && (remote_draft_ready.get().is_some()
                        || auto_send_pending.get()
                        || remote_hands_free.get()
                        || field.is_focused())
            },
            crate::keybindings::NavHandlers {
                ok: Some(Rc::new(move || {
                    if remote_draft_ready.get_untracked().is_some()
                        || auto_send_pending.get_untracked()
                        || (untracked(|| field.is_focused()) && !listening.get_untracked() && !starting.get_untracked())
                    {
                        send_current_draft()
                    } else {
                        false
                    }
                })),
                back: Some(Rc::new(dismiss_remote_composer)),
                ..crate::keybindings::NavHandlers::default()
            },
        );
        kb.register_action(crate::keybindings::ActionId::ComposerSend, send_current_draft);
        // Back (<) cancels hands-free dictation, pending auto-send, or a freshly dictated/accepted draft.
        kb.register_action(crate::keybindings::ActionId::NavDismiss, dismiss_remote_composer);
        let on_talk: Option<Box<dyn Fn()>> = talk_rc.map(|rc| Box::new(move || rc()) as Box<dyn Fn()>);
        let built = Line {
            draft: desk.drafts().draft(),
            quotes: desk.drafts().quotes(),
            predicts: move || host().prediction(),
            asks: move || {
                let host = host();
                let open = host.shown_session();
                let planned =
                    open.as_ref().and_then(|open| open.request.as_ref()).is_some_and(|asks| asks.plan.is_some());
                let working = open.as_ref().is_some_and(|session| {
                    matches!(session.state, SessionState::Running | SessionState::Waiting)
                        || host.is_sending_to(&session.id)
                });
                placeholder(desk.drafts().quotes().with(|quotes| !quotes.is_empty()), open.is_some(), working, planned)
            },
            field,
            ready: move || host().can_send(),
            on_send: move |text: String| {
                remote_draft_ready.set(None);
                cancel_voice_all();
                desk.send(text);
            },
            on_talk,
            talking: voice::available().then_some(listening),
            voice_level: voice::available().then_some(voice_level),
            stop: Some(Stop {
                going: Box::new(going),
                on_stop: Box::new(move || {
                    let host = host();
                    if let Some(session) = host.open_session() {
                        host.stop(&session.id);
                    }
                }),
            }),
            over: Some(
                view()
                    .gap_1()
                    .child(remote_voice_pill())
                    .child(context_nudge_pill(desk))
                    .child(sidecar_route_pill(desk))
                    .child(editing(desk))
                    .child(phone.then(|| phone_running(desk, gh)))
                    .child(goes_along(desk, field))
                    .into_element(),
            ),
            has_files: Some(Box::new(move || desk.drafts().has_attached())),
            on_files: Some(Box::new(move |given: Given| desk.attach_given(desk.to_line(), given))),
            on_choose_files: Some(Box::new(move || desk.choose_attachment(desk.to_line(), AttachKind::Files))),
            takes_return: Some(Box::new(move || desk.take_offered(|offered| take_offered(desk, field, offered)))),
            naming: Some(Rc::new(Known::for_composer(desk))),
            spell_check: Some(Rc::new(move || desk.prefs().spell_check())),
            picture_at: Some(Rc::new(move |address: &str| {
                if HandedFile::from_words(address).is_some() {
                    let host = host();
                    let open = host.open_session()?;
                    let from = host.attached_from(&open.id)?;
                    timeline::loads_at(&from, address).map(SharedString::from)
                } else {
                    Some(SharedString::from(address.to_owned()))
                }
            })),
        };
        let remote_files_open = signal(false);
        let remote_file_picker = remote_files(host, remote_files_open, move |items| desk.attach_remote(items));
        let composer_el = if phone {
            built.build_capsule(Some(phone_menu(desk, remote_files_open)), Some(phone_new_session_scope(desk, gh)))
        } else {
            built.build(
                Some(add_menu(
                    move || ways_to_add(host()),
                    move |way| add(desk, host(), desk.to_line(), way, remote_files_open),
                )),
                Some(agent(desk)),
                Some(scope(desk, gh)),
            )
        };
        view().child(composer_el).child(remote_file_picker).into_element()
    });
    view()
        .gap(px(if phone { 6.0 } else { 8.0 }))
        .pointer_events(PointerEvents::BoxNone)
        .child(when(move || host().open_session().is_some(), move || dock(desk)))
        .child(line)
        .child(phone_dock)
}

#[cfg(test)]
mod tests {
    use icebow_proto::{AgentOption, Chosen, OptionChoice};

    use super::choosable_options;

    #[test]
    fn choosable_options_ignores_foreign_model_override_from_another_provider() {
        let options = vec![
            AgentOption {
                id: "model".into(),
                name: "Model".into(),
                about: String::new(),
                category: "model".into(),
                choices: vec![
                    OptionChoice { value: "gemini-neon".into(), name: "Gemini Neon".into(), about: String::new() },
                    OptionChoice { value: "gemini-carbon".into(), name: "Gemini Carbon".into(), about: String::new() },
                ],
                current: "gemini-neon".into(),
                chosen: "gemini-carbon".into(),
            },
            AgentOption {
                id: "thought_level".into(),
                name: "Thinking".into(),
                about: String::new(),
                category: "thought_level".into(),
                choices: vec![OptionChoice { value: "high".into(), name: "High".into(), about: String::new() }],
                current: "high".into(),
                chosen: String::new(),
            },
        ];
        let stale_claude = vec![
            Chosen { id: "model".into(), value: "sonnet".into() },
            Chosen { id: "thought_level".into(), value: "high".into() },
        ];

        let built = choosable_options(&options, &stale_claude);
        assert_eq!(built[0].chosen.as_str(), "gemini-carbon");
        assert_eq!(built[0].says.as_str(), "Gemini Carbon");
        assert!(!built[0].own);
        assert_eq!(built[1].says.as_str(), "High");
        assert!(built[1].own);
    }

    #[test]
    fn changing_model_branch_or_repo_does_not_cancel_unrelated_composer_selections() -> Result<(), String> {
        use std::sync::{Mutex, OnceLock};

        use icebow_client::{Link, Update};
        use icebow_proto::{AgentOffer, Branching, ForgeKind, ForgeRemote, HostSettings, Project, ProjectId};
        use nsh_core::prelude::*;
        use nsh_engine::{EngineConfig, Points, Root};
        use nsh_testing::Headless;

        use super::{agent_takers, choose_agent_option, take_agent};
        use crate::desk::Desk;

        type BenchOutcome = Mutex<Option<Result<(), String>>>;
        static RESULT: OnceLock<BenchOutcome> = OnceLock::new();
        let result = RESULT.get_or_init(|| Mutex::new(None));
        *result.lock().unwrap() = None;

        fn make_project(id: &str, name: &str, slug: Option<&str>, branch: Option<&str>) -> Project {
            Project {
                id: ProjectId(id.into()),
                name: name.into(),
                path: format!("/code/{name}"),
                repository: true,
                branch: branch.map(str::to_owned),
                github: slug.is_some(),
                github_repo: slug.map(str::to_owned),
                forge: slug.map(|_| ForgeKind::GitHub),
                forge_host: slug.map(|_| "github.com".into()),
                forge_repo: slug.map(str::to_owned),
                added_ms: 0,
                logo: None,
                managed: false,
            }
        }

        fn make_option(id: &str, category: &str, choices: &[(&str, &str)], current: &str, chosen: &str) -> AgentOption {
            AgentOption {
                id: id.into(),
                name: id.into(),
                about: String::new(),
                category: category.into(),
                choices: choices
                    .iter()
                    .map(|(v, n)| OptionChoice { value: (*v).into(), name: (*n).into(), about: String::new() })
                    .collect(),
                current: current.into(),
                chosen: chosen.into(),
            }
        }

        #[component]
        fn ComposerIsolationBench() -> impl IntoElement {
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let root = std::env::temp_dir().join(format!("icebow-composer-isolation-{}", std::process::id()));
                let mac_home = root.join("mac");
                let pc_home = root.join("pc");
                let _ = std::fs::remove_dir_all(&root);
                let _ = std::fs::create_dir_all(&mac_home);
                let _ = std::fs::create_dir_all(&pc_home);

                let desk = Desk::test_with_homes(&[mac_home.clone(), pc_home.clone()]);
                let hosts = desk.hosts();
                let (mac, pc) = (hosts[0], hosts[1]);

                let codex_mac_opts = vec![
                    make_option("model", "model", &[("gpt-5.2", "GPT 5.2"), ("gpt-5.4", "GPT 5.4")], "gpt-5.2", ""),
                    make_option("effort", "effort", &[("medium", "Medium"), ("high", "High")], "medium", ""),
                ];
                let codex_pc_opts = vec![
                    make_option(
                        "model",
                        "model",
                        &[("gpt-5.2", "GPT 5.2"), ("gpt-5.4", "GPT 5.4")],
                        "gpt-5.2",
                        "gpt-5.4",
                    ),
                    make_option("effort", "effort", &[("medium", "Medium"), ("high", "High")], "medium", "high"),
                ];
                let agy_opts = vec![make_option(
                    "model",
                    "model",
                    &[("gemini-neon", "Gemini Neon"), ("gemini-carbon", "Gemini Carbon")],
                    "gemini-neon",
                    "",
                )];
                let claude_opts =
                    vec![make_option("model", "model", &[("sonnet", "Sonnet 5.6"), ("opus", "Opus")], "sonnet", "")];

                mac.hear_for_test(Update::Link(Link::Connected));
                pc.hear_for_test(Update::Link(Link::Connected));
                mac.hear_for_test(Update::ChoosesBranches(true));
                pc.hear_for_test(Update::ChoosesBranches(true));
                mac.hear_for_test(Update::SupportsManagedRepos(true));
                pc.hear_for_test(Update::SupportsManagedRepos(false));

                mac.hear_for_test(Update::Settings(Box::new(HostSettings {
                    taking: Some("Antigravity".into()),
                    options: agy_opts.clone(),
                    agents: vec![
                        AgentOffer {
                            id: "agy".into(),
                            name: "Antigravity".into(),
                            found: true,
                            signed_in: Some(true),
                            options: agy_opts,
                            ..AgentOffer::default()
                        },
                        AgentOffer {
                            id: "codex-acp".into(),
                            name: "Codex".into(),
                            found: true,
                            signed_in: Some(true),
                            options: codex_mac_opts,
                            ..AgentOffer::default()
                        },
                    ],
                    ..HostSettings::default()
                })));
                pc.hear_for_test(Update::Settings(Box::new(HostSettings {
                    taking: Some("Claude Code".into()),
                    options: claude_opts.clone(),
                    agents: vec![
                        AgentOffer {
                            id: "claude".into(),
                            name: "Claude Code".into(),
                            found: true,
                            signed_in: Some(true),
                            options: claude_opts,
                            ..AgentOffer::default()
                        },
                        AgentOffer {
                            id: "codex-acp".into(),
                            name: "Codex".into(),
                            found: true,
                            signed_in: Some(true),
                            options: codex_pc_opts,
                            ..AgentOffer::default()
                        },
                    ],
                    ..HostSettings::default()
                })));

                let mac_115 = make_project("m-115", "115Lab", Some("tacshi/115Lab"), Some("main"));
                let mac_115_go = make_project("m-115-go", "115Lab (go)", None, Some("main"));
                let pc_115 = make_project("p-115", "115Lab", Some("tacshi/115Lab"), Some("main"));

                mac.hear_for_test(Update::Projects(vec![mac_115.clone(), mac_115_go.clone()]));
                pc.hear_for_test(Update::Projects(vec![pc_115.clone()]));
                pc.work_in(&pc_115.id);

                let outcome = (|| -> Result<(), String> {
                    // 1. Multi-project selection on Mac (`115Lab` + `115Lab (go)`): PC lacks `115Lab (go)`,
                    //    so Claude Code on PC must NOT be offered and attempting to take it must not
                    //    drop `115Lab (go)` or switch to PC.
                    desk.start_in(&mac, &mac_115.id);
                    mac.toggle_project(&mac_115_go.id);
                    mac.choose_branching(Branching::Here);
                    let takers = untracked(|| agent_takers(desk));
                    if takers.iter().any(|t| t.key.as_str() == "claude") {
                        return Err("PC-only Claude must not be offered when PC lacks one of the chosen repos".into());
                    }
                    if take_agent(desk, &SharedString::from("claude")) {
                        return Err(
                            "take_agent must refuse a remote provider that cannot host every chosen repo".into()
                        );
                    }
                    if untracked(|| desk.current()) != mac {
                        return Err("refused remote provider must not switch hosts".into());
                    }
                    if untracked(|| mac.chosen_ids()) != vec![mac_115.id.clone(), mac_115_go.id.clone()] {
                        return Err("refused remote provider must keep all selected repos".into());
                    }
                    if untracked(|| mac.branching()) != Branching::Here {
                        return Err("branch selection must stay intact".into());
                    }

                    // 2. Changing model on Mac keeps both repos and the branch selection.
                    if !take_agent(desk, &SharedString::from("codex-acp")) {
                        return Err("selecting local Codex should succeed".into());
                    }
                    choose_agent_option(desk, &SharedString::from("model"), &SharedString::from("gpt-5.4"));
                    if untracked(|| mac.chosen_ids()) != vec![mac_115.id.clone(), mac_115_go.id.clone()] {
                        return Err("changing model on local host must keep both repos".into());
                    }
                    if untracked(|| mac.branching()) != Branching::Here {
                        return Err("changing model on local host must keep branch".into());
                    }

                    // 3. Changing branch never affects repo or model selection; background project
                    //    metadata refresh on the same repo must not clear `Branching::Existing`.
                    desk.start_in(&mac, &mac_115.id);
                    mac.choose_branching(Branching::Existing { branch: "feat-port".into() });
                    if untracked(|| mac.chosen_ids()) != vec![mac_115.id.clone()]
                        || untracked(|| mac.next_agent()).as_deref() != Some("codex-acp")
                    {
                        return Err("changing branch must not affect repo or agent".into());
                    }
                    let mac_115_refreshed = make_project("m-115", "115Lab", Some("tacshi/115Lab"), Some("dev"));
                    mac.hear_for_test(Update::Projects(vec![mac_115_refreshed, mac_115_go.clone()]));
                    if untracked(|| mac.branching()) != (Branching::Existing { branch: "feat-port".into() }) {
                        return Err("same-repo project refresh must not clear Existing branch choice".into());
                    }

                    // 4. Single shared git repo (`115Lab` on Mac & PC): switching to PC-only Claude
                    //    switches to PC's `115Lab` and preserves `Branching::Existing`.
                    if !take_agent(desk, &SharedString::from("claude")) {
                        return Err("Claude should be available when both hosts have 115Lab".into());
                    }
                    if untracked(|| desk.current()) != pc {
                        return Err("picking PC-only Claude on shared 115Lab should switch to PC".into());
                    }
                    if untracked(|| pc.chosen_ids()) != vec![pc_115.id.clone()] {
                        return Err("switching to PC for Claude must keep 115Lab selected".into());
                    }
                    if untracked(|| pc.branching()) != (Branching::Existing { branch: "feat-port".into() }) {
                        return Err("switching to PC for Claude must preserve branch selection".into());
                    }

                    // 5. Cloud repo selected on Mac while PC lacks ManagedRepos: changing model must
                    //    stay on Mac and never cancel the cloud repo.
                    let cloud = ForgeRemote {
                        kind: ForgeKind::GitHub,
                        host: "github.com".into(),
                        repo: "nsgo-dev/nsgo".into(),
                    };
                    desk.start_in_cloud_repo(&mac, cloud.clone());
                    if untracked(|| agent_takers(desk)).iter().any(|t| t.key.as_str() == "claude") {
                        return Err("PC without ManagedRepos must not be offered for a cloud repo".into());
                    }
                    if take_agent(desk, &SharedString::from("claude")) {
                        return Err("take_agent must not switch to a host that drops the cloud repo".into());
                    }
                    if untracked(|| desk.current()) != mac
                        || untracked(|| mac.chosen_cloud_repo()) != Some(cloud.clone())
                    {
                        return Err("cloud repo selection must stay intact after refused remote model".into());
                    }
                    if !take_agent(desk, &SharedString::from("codex-acp")) {
                        return Err("switching to local Codex on cloud repo should succeed".into());
                    }
                    if untracked(|| desk.current()) != mac || untracked(|| mac.chosen_cloud_repo()) != Some(cloud) {
                        return Err("changing local provider must keep cloud repo selection".into());
                    }

                    // 6. Selecting a repo on another computer carries compatible provider/model and
                    //    portable branch (`Here`), while clearing repo-specific `Existing` on a different repo.
                    desk.start_in(&pc, &pc_115.id);
                    if untracked(|| pc.next_agent()).as_deref() != Some("codex-acp") {
                        return Err("start_in(&pc) should preserve Mac's compatible Codex provider".into());
                    }
                    choose_agent_option(desk, &SharedString::from("effort"), &SharedString::from("high"));
                    pc.choose_branching(Branching::Here);
                    desk.start_in(&mac, &mac_115_go.id);
                    if untracked(|| desk.current()) != mac
                        || untracked(|| mac.chosen_ids()) != vec![mac_115_go.id.clone()]
                    {
                        return Err("start_in on Mac should select 115Lab (go)".into());
                    }
                    if untracked(|| mac.branching()) != Branching::Here {
                        return Err("portable branch (Here) must be preserved when switching repos across hosts".into());
                    }
                    if untracked(|| mac.next_agent()).as_deref() != Some("codex-acp") {
                        return Err(
                            "compatible agent (Codex) must be preserved when switching repos across hosts".into()
                        );
                    }
                    let carried = untracked(|| mac.preferred());
                    if !carried.iter().any(|c| c.id == "model" && c.value == "gpt-5.4") {
                        return Err(format!("compatible model (gpt-5.4) must carry across hosts, got {carried:?}"));
                    }
                    if !carried.iter().any(|c| c.id == "effort" && c.value == "high") {
                        return Err(format!("compatible effort (high) must carry across hosts, got {carried:?}"));
                    }

                    Ok(())
                })();

                let dir_to_clean = root.clone();
                cleanup(move || {
                    for host in untracked(|| desk.hosts()) {
                        host.end();
                    }
                    let _ = std::fs::remove_dir_all(&dir_to_clean);
                });

                *RESULT.get().unwrap().lock().unwrap() = Some(outcome);
                view().w(px(40.0)).h(px(20.0)).test_id("composer-isolation-done").child(text("done"))
            })
        }

        let mut cfg = EngineConfig::new(Root::of::<ComposerIsolationBench>());
        cfg.viewport = nsh_core::Size::new(Points(400.0), Points(200.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:composer-isolation-done")?;
        drop(app);
        result.lock().unwrap().take().ok_or_else(|| "bench did not record a result".to_owned())?
    }
}
