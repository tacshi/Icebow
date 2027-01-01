//! Session composer bar: voice dictation, the `Line` input, attachments, `@`/`/` offer menus,
//! project/branch/agent/model pickers, editing banner, role routing, context meter/nudge, and
//! pinned todos dock.

use crate::i18n::{l, plugin_source_label, plugin_source_placeholder, said};
use crate::i18n::{tr, tr_args, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::{
    AgentCommand, ArtifactFile, Base, Branching, Call, HandedFile, OptionKind, ProjectId, Quote, SessionId,
    SessionState, SidecarContextMode, active_option_name, valid_pinned_spell,
};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::super::{github, settings, tray};
use super::{
    chrome::{WhereListed, link_note, other_computer},
    feed::Known,
    inbox::when_line,
    moving,
};
use crate::{
    desk::{self, AttachKind, Desk, ForAnother, Listed, Offered, ProviderOffer},
    host::Host,
    keybindings::{ActionId, LastInput, NavMode, NavZone},
    timeline,
    ui::{
        AUTO_MACHINE_KEY, BranchChoice, BranchMenu, Choosing, Computer, ContextMeter, ContextNudgeBar, ContextSnapshot,
        Dictating, Emblem, FolderBrowser, Given, Icon, Ink, Line, LineField, Listing, MachinePicker, NavFocusable,
        Offer, OfferPin, PhoneComposerMenu, Place, ReplyNames, SessionContextPicker, SessionOffer, SessionPlace,
        SidecarOptionChoice, SidecarRouteBar, Size as ButtonSize, Stop, Talk, Type, Variant, WherePicker, add_menu,
        afloat, afloat_surface, branch_mark, button, compact, context_nudge_reason, docked_todos, file_size, icon_of,
        ink, label, line_glider, merge_dictation, offer_list, offer_list_pinnable, place_mark, quota_subtitle_for,
        quoted, scope_divider, session_place_chip, short_touch, small_icon_button, where_chip, where_chip_group,
        worktree_check,
    },
    voice,
};

mod agent;
mod attach;
mod places;
mod quick_actions;
mod reply;
mod send_to;
pub(in crate::screens::sessions) mod team;

use self::agent::{
    active_model_name, agent, agent_menu_title, agent_options, agent_takers, choose_agent_option, take_agent,
    take_agent_with_model,
};
use attach::{add, attached_row, remote_files, ways_to_add};
use places::*;
pub(super) use reply::reply_bar;
use send_to::SendTo;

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
        .gap_0p5()
        .child(place)
        .child(when(move || desk.current().can_branch(), scope_divider))
        .child(branching(desk));
    // What runs goes to a second line when it does not fit beside where the session runs, on a
    // tablet as on a computer. On a phone it goes under the capsule: see `phone_running`.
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
                .flex_row()
                .min_w(px(0.0))
                .px_1()
                .overflow_hidden()
                .items_center()
                .gap_0p5()
                .child(where_to_work(desk, gh))
                .child(when(move || desk.current().can_branch(), scope_divider))
                .child(branching(desk))
        },
    )
}

/// Active sidecar, dev-server, background-task, or pull-request chips tucked under the phone
/// capsule only when present and the software keyboard is closed, gliding the Line when chips
/// appear, disappear, or wrap while reading.
fn phone_running(desk: Desk, gh: github::Open) -> impl IntoElement {
    let glide = line_glider();
    let open = computed(move || {
        if keyboard_height().0 > 0.0 {
            return None;
        }
        let host = desk.current();
        let session = host.open_session()?;
        Some((host, session.id))
    });
    dynamic(move || {
        open.get().map(|(host, id)| {
            untracked(|| {
                tray::running_under_line(desk, host, gh, id, move || {
                    if !untracked(|| keyboard_height().0 > 0.0) {
                        glide();
                    }
                })
            })
        })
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
        tokens: usage.tokens,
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
                    tokens: None,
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

/// Quiet composer strip for plugin-generated drafts: waiting indicator while `/spell` drafts,
/// tappable insert bar when the person typed meanwhile, and one-step Undo after placing a draft.
fn plugin_draft_bar(desk: Desk, field: LineField) -> impl IntoElement {
    let drafts = desk.drafts();
    let waiting = drafts.waiting();
    let offered = drafts.offered();
    let undo = drafts.undo();
    let show = move || waiting.with(Option::is_some) || offered.with(Option::is_some) || undo.with(Option::is_some);
    when(show, move || {
        let waiting_row = when(
            move || waiting.with(Option::is_some),
            move || {
                let text = move || {
                    waiting
                        .with(|w| w.as_ref().map(|w| w.label.clone()))
                        .map(|label| tr_args("app.sessions_composer.drafting_label", &[("label", &label)]))
                        .unwrap_or_default()
                };
                view()
                    .test_id("plugin-draft-waiting")
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .px_3()
                    .py_1()
                    .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Sparkles, 12.0)))
                    .child(label(text, Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
            },
        );
        let offered_row =
            when(
                move || offered.with(Option::is_some),
                move || {
                    let text = move || {
                        offered
                            .with(|o| o.as_ref().map(|o| (o.label.clone(), o.place)))
                            .map(|(label, place)| match place {
                                crate::drafts::DraftPlace::Replace => {
                                    tr_args("app.sessions_composer.draft_ready_replace", &[("label", &label)])
                                }
                                crate::drafts::DraftPlace::Append => {
                                    tr_args("app.sessions_composer.draft_ready_append", &[("label", &label)])
                                }
                            })
                            .unwrap_or_default()
                    };
                    let accept = move || {
                        if drafts.accept_offered_draft() {
                            field.focus();
                        }
                    };
                    let dismiss = move || drafts.dismiss_offered_draft();
                    let tap = nsh_base::button()
                        .test_id("plugin-draft-offer")
                        .flex_1()
                        .min_w(px(0.0))
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .px_2p5()
                        .py_1p5()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .hover(|s| s.bg(crate::ui::paint::MUTED))
                        .active(|s| s.bg(|| theme().muted.opacity(0.75)))
                        .focus_visible(crate::ui::focus_ring)
                        .accessibility_label(move || Some(text()))
                        .on_press(accept)
                        .nav_focus_scoped(NavZone::Session, 1, 72, false, move || {
                            accept();
                            true
                        })
                        .child(view().text_color(crate::ui::paint::PRIMARY).child(icon_of(|| Icon::Sparkles, 13.0)))
                        .child(
                            label(text, Type::Meta)
                                .font_weight(FontWeight::MEDIUM)
                                .number_of_lines(1)
                                .flex_1()
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::FOREGROUND),
                        );
                    let close = small_icon_button(Icon::Close, || tr("common.dismiss"))
                        .on_press(dismiss)
                        .nav_focus_scoped(NavZone::Session, 1, 73, false, move || {
                            dismiss();
                            true
                        });
                    let pill =
                        view().flex_row().items_center().gap_1().px_1().py_0p5().rounded(crate::ui::paint::CORNER_MD);
                    let pill = if afloat() {
                        afloat_surface(pill)
                    } else {
                        pill.border_1().border_color(crate::ui::paint::BORDER).bg(crate::ui::paint::CARD)
                    };
                    pill.child(tap).child(close)
                },
            );
        let undo_row =
            when(
                move || undo.with(Option::is_some) && offered.with(Option::is_none),
                move || {
                    let caption = move || {
                        undo.with(|u| u.as_ref().map(|u| u.label.clone()))
                            .map(|label| tr_args("app.sessions_composer.draft_from_label", &[("label", &label)]))
                            .unwrap_or_default()
                    };
                    let do_undo = move || {
                        if drafts.undo_plugin_draft() {
                            field.focus();
                        }
                    };
                    let dismiss = move || drafts.dismiss_undo();
                    let undo_btn = button(Variant::Soft, ButtonSize::Xs, || tr("common.undo"))
                        .test_id("plugin-draft-undo-btn")
                        .on_press(do_undo)
                        .nav_focus_scoped(NavZone::Session, 1, 74, false, move || {
                            do_undo();
                            true
                        });
                    let close = small_icon_button(Icon::Close, || tr("common.dismiss"))
                        .on_press(dismiss)
                        .nav_focus_scoped(NavZone::Session, 1, 75, false, move || {
                            dismiss();
                            true
                        });
                    let row = view()
                        .test_id("plugin-draft-undo")
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .px_2p5()
                        .py_1()
                        .rounded(crate::ui::paint::CORNER_MD);
                    let row = if afloat() {
                        afloat_surface(row)
                    } else {
                        row.border_1().border_color(crate::ui::paint::BORDER).bg(crate::ui::paint::CARD)
                    };
                    row.child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Sparkles, 12.0)))
                        .child(
                            label(caption, Type::Meta)
                                .number_of_lines(1)
                                .flex_1()
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(undo_btn)
                        .child(close)
                },
            );
        view().gap_1().child(waiting_row).child(offered_row).child(undo_row)
    })
}

/// What a session offer says under its id: its title first, so a narrow phone row truncates the
/// computer and age before the title, then the computer when there are several, then when it ran.
pub(super) fn session_offer_under(title: &str, computer: Option<&str>, when: &str) -> SharedString {
    let parts = [title.trim(), computer.unwrap_or_default().trim(), when.trim()];
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{00b7} ").into()
}

/// What a session offer says under its id, as [`session_offer_under`] puts it.
fn session_offer_details(desk: Desk, listed: &Listed) -> SharedString {
    let computer = desk.several().then(|| listed.host.computer_name());
    session_offer_under(
        listed.session.clean_title(),
        computer.as_deref(),
        &when_line(&listed.session, listed.host.now_ms()),
    )
}

/// Tells a session offered from the others, which on another computer may have the same id.
fn session_offer_key(listed: &Listed) -> String {
    format!("{} {}", listed.host.place().home().display(), listed.session.id.0)
}

/// What the replies to quotes can name: the sessions the Line can, which they are sent from.
pub(super) fn reply_names(desk: Desk) -> ReplyNames {
    let offer = move |listed: Listed| SessionOffer {
        key: session_offer_key(&listed).into(),
        under: session_offer_details(desk, &listed),
        on: desk.session_on(&listed),
        id: listed.session.id.0.into(),
    };
    ReplyNames {
        naming: Rc::new(Known::for_composer(desk)),
        offers: Rc::new(move |asked, written| desk.session_offers(written, asked).into_iter().map(offer).collect()),
    }
}

/// What is said under a provider's name where one is picked: its agent, the computer it is on when
/// not this one, what sets it apart, the `model` it would run, and what is left of its quota.
fn provider_about(p: &ProviderOffer, apart: Option<String>, model: &str, now: f64) -> String {
    let left = p.agent.quota.as_ref().map(|quota| quota_subtitle_for(quota, model, now)).unwrap_or_default();
    let parts = [Some(p.agent.name.clone()), p.remote_computer.clone(), apart, Some(model.to_owned()), Some(left)];
    parts.into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{00b7} ")
}

/// What sets a provider apart from the others: that it is the one the session runs on, or the only
/// one there is.
fn provider_apart(p: &ProviderOffer) -> Option<String> {
    if p.only_provider {
        Some(tr_string("app.sessions_composer.fresh_sidecar"))
    } else {
        p.is_main.then(|| tr_string("app.sessions_composer.main"))
    }
}

fn goes_along(desk: Desk, field: LineField) -> [AnyElement; 4] {
    let known = |offered: &Offered| match offered {
        Offered::Provider(offer) => match &offer.preset_model {
            Some((val, _)) => format!("provider {}:{}", offer.agent.id, val),
            None => format!("provider {}", offer.agent.id),
        },
        Offered::SourceTrigger(src) => format!("srctrig {}", src.prefix),
        Offered::SourceItem(item) => format!("srcitem {}:{}", item.prefix, item.id),
        Offered::Session(listed) => session_offer_key(listed),
        Offered::File(file) => format!("file {}", file.path),
    };
    let plugin_emblem =
        move |id: &str| desk.current().with_plugin(id, Emblem::of_plugin).unwrap_or(Emblem::Glyph(Icon::Plugin));
    let offers = move || {
        let now = desk.current().now_ms();
        let offer = |offered: Offered| {
            let key = known(&offered).into();
            match offered {
                Offered::Provider(p) => {
                    let (apart, model) = match &p.preset_model {
                        Some((_, matched)) => (None, matched.clone()),
                        None => (provider_apart(&p), active_model_name(&p.agent.options, &[])),
                    };
                    Offer {
                        key,
                        emblem: Icon::of_agent(&p.agent.name).into(),
                        title: format!("@{}", p.handle).into(),
                        under: provider_about(&p, apart, &model, now).into(),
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
                    Offer {
                        key,
                        emblem: plugin_emblem(&src.plugin),
                        title: format!("@{}:", src.prefix).into(),
                        under: hint,
                    }
                }
                Offered::SourceItem(item) => {
                    let under = if item.subtitle.is_empty() {
                        item.title
                    } else {
                        format!("{} \u{00b7} {}", item.title, item.subtitle)
                    };
                    Offer {
                        key,
                        emblem: plugin_emblem(&item.plugin),
                        title: format!("@{}:{}", item.prefix, item.id).into(),
                        under: under.into(),
                    }
                }
                Offered::Session(listed) => {
                    let under = session_offer_details(desk, &listed);
                    Offer { key, emblem: Icon::At.into(), title: listed.session.id.0.into(), under }
                }
                Offered::File(file) => {
                    let emblem = Icon::of_file(&file.name).into();
                    Offer { key, emblem, title: file.name.into(), under: file.under.into() }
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
                emblem: Icon::Terminal.into(),
                title: format!("/{}", command.name).into(),
                under: under.into(),
            }
        };
        desk.commands().into_iter().map(command).collect::<Vec<_>>()
    };
    let using = move |name: &SharedString| use_command(desk, field, name);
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
                emblem: Icon::of_file(&artifact.name).into(),
                title: artifact.name.into(),
                under: under.into(),
            }
        };
        desk.artifact_offers().into_iter().map(offer).collect::<Vec<_>>()
    };
    let pick_artifact = move |path: &SharedString| desk.open_offered_artifact(path);
    let (at, by) = (move || desk.offered(), move |step: isize| desk.step_offered(step));
    [
        offer_list_pinnable(
            l("app.sessions_composer.use"),
            commands,
            Choosing { at, by, field },
            using,
            OfferPin {
                // What is pinned is said to the open session.
                can_pin: move |name: &SharedString| valid_pinned_spell(name) && !desk.commands_are_for_provider(),
                is_pinned: move |name: &SharedString| desk.is_spell_pinned(name),
                at_limit: move |name: &SharedString| desk.pinned_spell_at_limit(name),
                on_toggle: move |name: &SharedString| {
                    desk.toggle_pinned_spell(name);
                },
            },
        )
        .into_element(),
        offer_list(l("app.sessions_composer.artifacts"), artifacts, Choosing { at, by, field }, pick_artifact)
            .into_element(),
        offer_list(l("app.sessions_composer.point_at"), offers, Choosing { at, by, field }, pick).into_element(),
        attached_row(
            move || desk.current(),
            move || desk.drafts().attached(),
            move |key| desk.take_off(&desk.to_line(), key),
        )
        .into_element(),
    ]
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
        on_pick_model: move |agent: &SharedString, option: &SharedString, model: &SharedString| {
            take_agent_with_model(desk, agent, option, model);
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
        team: move || team::phone_team_state(desk),
        on_toggle_team: move || desk.set_team_mode(!untracked(|| desk.team_mode_enabled())),
        on_add_team_member: move |pick| team::add_team_model(desk, desk.team_draft(), pick),
    }
    .build();
    let sheet = session_folders_picker(desk, folders_open, None);
    view().flex_shrink_0().child(menu).child(sheet).child(moving::sheet(desk))
}

/// What the line asks for: `planned` when the open session waits on its agent's plan, which what
/// is said then changes.
fn placeholder(quoting: bool, open: bool, going: bool, planned: bool, team_mode: bool) -> String {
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
        (false, false, _) if team_mode && short => "composer.placeholder.new_team_short",
        (false, false, _) if team_mode => "composer.placeholder.new_team",
        (false, false, _) if short => "composer.placeholder.new_short",
        (false, false, _) => "composer.placeholder.new",
    };
    crate::i18n::tr_string(key)
}

fn dock(desk: Desk, blocked: impl Fn() -> bool + Copy + 'static) -> impl IntoElement {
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
    dynamic(move || {
        shown.get().map(|_| {
            untracked(|| {
                view()
                    .test_id("pinned-todos")
                    .gap_1p5()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(docked_todos(todos, move || !blocked()))
            })
        })
    })
}

fn use_command(desk: Desk, field: LineField, name: &str) {
    match field.insert_command(name) {
        true => desk.reset_offered(),
        false => desk.use_command(name),
    }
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
    desk.provider_named_first(&desk.drafts().draft().get())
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
        let display_name = opt.choice_display_name(c);
        let is_chosen = selected
            .is_some_and(|s| s == c.value || s.eq_ignore_ascii_case(&c.name) || s.eq_ignore_ascii_case(display_name));
        out.push(SidecarOptionChoice {
            key: SharedString::from(c.value.clone()),
            name: crate::i18n::said(display_name),
            about: crate::i18n::said(&c.about),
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
fn context_nudge_pill(
    desk: Desk,
    visible: Signal<bool>,
    hidden: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    let dismissed: Signal<Option<(SessionId, u64)>> = signal(None);
    let nudge = computed(move || {
        if hidden() {
            return None;
        }
        let host = desk.current();
        let session = host.open_session()?;
        let resting = matches!(session.state, SessionState::Done | SessionState::Stopped);
        let usage = session.context_usage?;
        let key = (session.id.clone(), usage.updated_ms);
        if dismissed.with(|d| d.as_ref() == Some(&key)) {
            return None;
        }
        let idle_ms = (host.now_ms() as u64).saturating_sub(session.updated_ms);
        let reason = context_nudge_reason(usage.used, usage.size, resting, idle_ms)?;
        Some((session.id, usage.updated_ms, reason, usage.percent()))
    });
    effect(move || {
        visible.set(nudge.with(Option::is_some));
    });
    cleanup(move || {
        let _ = visible.try_set(false);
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
    let nudge_visible = signal(false);
    let voice_run_id = stored(0_u64);
    let dictating_by = Dictating::new();
    let pre_voice_draft: Stored<Option<String>> = stored(None);
    let kb = desk.keybindings();
    let send_to = SendTo::new(desk, field);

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
    let cancel_voice_restore = move || {
        cancel_voice_all();
        if let Some(before) = pre_voice_draft.replace(None) {
            desk.drafts().draft().set(before);
        }
    };

    let send_now = move |text: String| {
        let _ = pre_voice_draft.replace(None);
        remote_draft_ready.set(None);
        cancel_voice_all();
        desk.send(text);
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
            send_to.dismiss();
            if remote_draft_ready.get_untracked().is_some() {
                remote_draft_ready.set(None);
            }
            if auto_send_pending.get_untracked() {
                auto_send_pending.set(false);
                auto_send_seq.update(|s| *s = s.wrapping_add(1));
            }
        }
    });

    // Whatever comes over the Line, or takes the remote elsewhere, takes the agents to send to away.
    effect(move || {
        if send_to.is_open() && (composer_blocked() || kb.nav().mode() != NavMode::Session) {
            send_to.dismiss();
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
        field.sync();
        desk.drafts().set_composing(false);
        desk.flush_current_draft();
    });

    // Helper that consumes a `voice::Dictation` into the Line draft and handles post-dictation
    // Confirm-with-OK vs Auto-Send behavior for remote walkie-talkie sessions.
    let drive_voice = move |mut events: voice::Dictation, prefix: String, from_remote: bool, run_id: u64| {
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
                        voice::Event::Downloading { percent } => host().say(tr_args(
                            "app.sessions_composer.better_speech_recognition_is_downloading",
                            &[("percent", &percent)],
                        )),
                        voice::Event::Level(level) => {
                            if listening.get_untracked() && !finishing.get_untracked() {
                                voice_level.set(level);
                            }
                        }
                        voice::Event::Partial(spoken) => {
                            if listening.get_untracked() && !spoken.trim().is_empty() {
                                draft.set(merge_dictation(&prefix, &spoken));
                            }
                        }
                        voice::Event::Final(spoken) => {
                            let merged = if spoken.trim().is_empty() {
                                draft.get_untracked()
                            } else {
                                let merged = merge_dictation(&prefix, &spoken);
                                draft.set(merged.clone());
                                merged
                            };
                            let keeping_remote_review = from_remote && !merged.trim().is_empty();
                            if !keeping_remote_review {
                                let _ = pre_voice_draft.replace(None);
                            }
                            listening.set(false);
                            starting.set(false);
                            finishing.set(false);
                            remote_hands_free.set(false);
                            voice_level.set(0.0);
                            remote_source.set(None);
                            got_final = true;
                            if keeping_remote_review {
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
                                                let _ = pre_voice_draft.replace(None);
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
                        failed @ (voice::Event::Error(_) | voice::Event::ChosenFailed { .. }) => {
                            listening.set(false);
                            starting.set(false);
                            finishing.set(false);
                            remote_hands_free.set(false);
                            voice_level.set(0.0);
                            remote_source.set(None);
                            match failed {
                                voice::Event::ChosenFailed { by, why } => dictating_by.offer_own(&by, why, move || {
                                    // A remote's button has to be held again.
                                    if !from_remote {
                                        desk.keybindings().dispatch_action(ActionId::ComposerTalk);
                                    }
                                }),
                                voice::Event::Error(why) => host().say(why.words()),
                                _ => {}
                            }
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
                    if from_remote {
                        // It may have ended by itself, with the remote still listening.
                        kb.stop_external_mic_pcm();
                    }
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
        let computer_mic = || {
            tr(if cfg!(target_os = "windows") {
                "app.sessions_composer.pc_mic"
            } else {
                "app.sessions_composer.mac_mic"
            })
        };
        let start_remote_voice = move |hands_free: bool| {
            auto_send_pending.set(false);
            auto_send_seq.update(|s| *s = s.wrapping_add(1));
            remote_draft_ready.set(None);
            remote_holding.set(!hands_free);
            remote_hands_free.set(hands_free);

            let prefix = desk.drafts().draft().get_untracked();
            let _ = pre_voice_draft.replace(Some(prefix.clone()));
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

                remote_source.set(Some(said(mic_label)));
                drive_voice(dictating_by.start(voice::Source::Remote(fwd_rx)), prefix.clone(), true, run_id);
                voice_owner.run(|| {
                    drop(spawn(async move {
                        timer(std::time::Duration::from_millis(450)).await;
                        if got_audio.load(std::sync::atomic::Ordering::Relaxed)
                            || (!remote_holding.get_untracked() && !remote_hands_free.get_untracked())
                            || voice_run_id.with(|cur| *cur != run_id)
                            // It has ended by itself, as when it failed.
                            || remote_source.get_untracked().is_none()
                        {
                            return;
                        }
                        kb.stop_external_mic_pcm();
                        let fallback_id = voice_run_id.with(|id| {
                            *id = id.wrapping_add(1);
                            *id
                        });
                        remote_source.set(Some(computer_mic()));
                        drive_voice(dictating_by.start_over(voice::Source::Microphone), prefix, true, fallback_id);
                    }));
                });
                return;
            }

            remote_source.set(Some(computer_mic()));
            drive_voice(dictating_by.start(voice::Source::Microphone), prefix, true, run_id);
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
            move || {
                !send_to.is_open()
                    && (remote_source.get().is_some() || auto_send_pending.get() || remote_draft_ready.get().is_some())
            },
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
                // How to have it go to another agent, once there is something to send.
                let elsewhere = move || -> SharedString {
                    let key = kb.palette_shortcut(ActionId::ComposerSendTo);
                    if remote_source.get().is_some() || key.is_empty() {
                        return SharedString::default();
                    }
                    tr_args("app.sessions_composer.key_to_choose_who", &[("key", &key)])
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
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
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
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0))
                                    .text_color(crate::ui::paint::FOREGROUND),
                            )
                            .child(when(
                                move || !elsewhere().is_empty(),
                                move || {
                                    label(move || SharedString::from(format!("\u{00b7} {}", elsewhere())), Type::Meta)
                                        .number_of_lines(1)
                                        .flex_shrink(1.0)
                                        .min_w(px(0.0))
                                        .text_color(crate::ui::paint::MUTED_FG)
                                },
                            )),
                    )
                    .child(when(
                        move || auto_send_pending.get() || remote_draft_ready.get().is_some(),
                        move || {
                            let cancel_voice = move || {
                                if auto_send_pending.get_untracked() {
                                    // Abort only the auto-send countdown, preserving the dictated draft.
                                    auto_send_pending.set(false);
                                    auto_send_seq.update(|s| *s = s.wrapping_add(1));
                                    remote_draft_ready.set(Some(RemoteDraftKind::Dictated));
                                    return;
                                }
                                auto_send_pending.set(false);
                                auto_send_seq.update(|s| *s = s.wrapping_add(1));
                                remote_draft_ready.set(None);
                                let restored = pre_voice_draft.replace(None).unwrap_or_default();
                                desk.drafts().draft().set(restored);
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

    let tight_keyboard = move || short_touch() && keyboard_height().0 > 0.0;
    let welcoming =
        move || host().shown_session().is_none() && !composing.get() && settings::welcome_step(desk).is_some();
    let show_line =
        move || host().has_host() && !welcoming() && (!phone || host().shown_session().is_some() || composing.get());
    let line = when(show_line, move || {
        let talk_rc: Option<Rc<dyn Fn()>> = voice::available_here().then(|| {
            Rc::new(move || {
                if listening.get_untracked() {
                    if finishing.get_untracked() {
                        cancel_voice_restore();
                    } else {
                        finishing.set(true);
                        voice_level.set(0.0);
                        kb.stop_external_mic_pcm();
                        voice::finish();
                    }
                    return;
                }
                if starting.get_untracked() || finishing.get_untracked() {
                    cancel_voice_restore();
                    return;
                }
                let prefix = desk.drafts().draft().get_untracked();
                let _ = pre_voice_draft.replace(Some(prefix.clone()));
                let run_id = voice_run_id.with(|id| {
                    *id = id.wrapping_add(1);
                    *id
                });
                drive_voice(dictating_by.start(voice::Source::Microphone), prefix, false, run_id);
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
                let _ = pre_voice_draft.replace(None);
                remote_draft_ready.set(None);
                cancel_voice_all();
                desk.drafts().draft().set(String::new());
                desk.send(text);
            });
            true
        };
        let dictating = move || listening.get() || starting.get() || finishing.get();
        let choose_who = move || -> bool {
            if untracked(composer_blocked) {
                return false;
            }
            // Asking who it is for stops it from being sent, also with no one to pick.
            if auto_send_pending.get_untracked() {
                auto_send_pending.set(false);
                auto_send_seq.update(|s| *s = s.wrapping_add(1));
                remote_draft_ready.set(Some(RemoteDraftKind::Dictated));
            }
            !untracked(dictating) && !untracked(|| field.is_composing()) && send_to.open()
        };
        // Holding OK is about the Line, and never answers a card, wherever OK would send from it, and
        // while the words are still being heard.
        let line_in_use = move || {
            let written = || desk.for_another() == Some(ForAnother::Draft);
            remote_draft_ready.get().is_some()
                || auto_send_pending.get()
                || dictating()
                || (field.is_focused() && written())
        };
        let held_on_line = move || untracked(line_in_use);
        let dismiss_remote_composer = move || -> bool {
            if untracked(composer_blocked) {
                return false;
            }
            if remote_hands_free.get_untracked() {
                cancel_voice_restore();
                return true;
            }
            if auto_send_pending.get_untracked() {
                auto_send_pending.set(false);
                auto_send_seq.update(|s| *s = s.wrapping_add(1));
                remote_draft_ready.set(Some(RemoteDraftKind::Dictated));
                return true;
            }
            if remote_draft_ready.get_untracked().is_some() {
                remote_draft_ready.set(None);
                let restored = pre_voice_draft.replace(None).unwrap_or_default();
                desk.drafts().draft().set(restored);
                return true;
            }
            // A reply only just quoted, with nothing said about it yet, goes as it came: by the remote.
            let by_remote = matches!(untracked(|| kb.last_input()), LastInput::Plugin(_));
            if by_remote && desk.drafts().draft().with_untracked(|text| text.trim().is_empty()) {
                let quotes = desk.drafts().quotes();
                let is_reply = |quote: &Quote| quote.quoted_sidecar().is_some() && quote.reply.trim().is_empty();
                if quotes.with_untracked(|quotes| quotes.last().is_some_and(is_reply)) {
                    quotes.update(|quotes| _ = quotes.pop());
                    return true;
                }
            }
            false
        };
        effect(move || {
            let active = kb.nav().mode() == crate::keybindings::NavMode::Session
                && !composer_blocked()
                && (remote_draft_ready.get().is_some() || auto_send_pending.get() || send_to.is_open());
            kb.set_composer_confirm_active(active);
        });
        effect(move || kb.set_line_in_use(line_in_use() || desk.line_says_something()));
        cleanup(move || {
            kb.set_composer_confirm_active(false);
            kb.set_line_in_use(false);
        });
        kb.nav().register_nav(
            crate::keybindings::NavPriority::Composer,
            move || {
                kb.nav().mode() == crate::keybindings::NavMode::Session
                    && !composer_blocked()
                    && (remote_draft_ready.get().is_some()
                        || auto_send_pending.get()
                        || remote_hands_free.get()
                        || dictating()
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
                hold_ok: Some(Rc::new(move || {
                    let on_line = held_on_line();
                    if on_line {
                        choose_who();
                    }
                    on_line
                })),
                back: Some(Rc::new(dismiss_remote_composer)),
                ..crate::keybindings::NavHandlers::default()
            },
        );
        kb.register_action(ActionId::ComposerSend, send_current_draft);
        kb.register_action(ActionId::ComposerSendTo, choose_who);
        // Back (<) cancels hands-free dictation, pending auto-send, or a freshly dictated/accepted draft.
        kb.register_action(crate::keybindings::ActionId::NavDismiss, dismiss_remote_composer);
        let talk = talk_rc.map(|talk| Talk {
            on_talk: Box::new(move || talk()),
            listening,
            level: voice_level,
            waits: Box::new(move || desk.dictation_waits()),
        });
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
                if let Some(name) = open.as_ref().and_then(|session| moving::on_its_way_to(desk, session)) {
                    let key = if compact() { "goes_out_once_on_name" } else { "say_more_it_goes_out_once_on_name" };
                    return tr_args_string(&format!("app.moving.{key}"), &[("name", &name)]);
                }
                placeholder(
                    desk.drafts().quotes().with(|quotes| !quotes.is_empty()),
                    open.is_some(),
                    working,
                    planned,
                    open.is_none() && desk.team_mode_enabled(),
                )
            },
            field,
            ready: move || host().can_send(),
            on_send: send_now,
            talk,
            stop: Some(Stop {
                going: Box::new(going),
                on_stop: Box::new(move || {
                    let host = host();
                    if let Some(session) = host.open_session() {
                        host.stop(&session.id);
                    }
                }),
            }),
            over: if phone {
                let mut items: Vec<AnyElement> = vec![
                    send_to.list(send_now).into_element(),
                    remote_voice_pill().into_element(),
                    plugin_draft_bar(desk, field).into_element(),
                    context_nudge_pill(desk, nudge_visible, tight_keyboard).into_element(),
                    sidecar_route_pill(desk).into_element(),
                    team::team_draft_strip(desk).into_element(),
                    editing(desk).into_element(),
                ];
                items.extend(goes_along(desk, field));
                items
            } else {
                // Keep the full-size desktop/tablet card's existing top spacing unchanged; only
                // flatten empty wrappers for the phone capsule.
                vec![
                    view()
                        .gap_1()
                        .child(send_to.list(send_now))
                        .child(remote_voice_pill())
                        .child(plugin_draft_bar(desk, field))
                        .child(view().style_when(tight_keyboard, |s| s.hidden()).child(context_nudge_pill(
                            desk,
                            nudge_visible,
                            || false,
                        )))
                        .child(sidecar_route_pill(desk))
                        .child(team::team_draft_strip(desk))
                        .child(editing(desk))
                        .child(view().gap_1p5().children(goes_along(desk, field)))
                        .into_element(),
                ]
            },
            has_files: Some(Box::new(move || desk.drafts().has_attached())),
            on_files: Some(Box::new(move |given: Given| desk.attach_given(desk.to_line(), given))),
            on_choose_files: Some(Box::new(move || desk.choose_attachment(desk.to_line(), AttachKind::Files))),
            takes_return: Some(Box::new(move || {
                desk.take_offered(|name| use_command(desk, field, name), |offered| take_offered(desk, field, offered))
            })),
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
            built.build_capsule(
                Some(phone_menu(desk, remote_files_open)),
                Some(phone_new_session_scope(desk, gh)),
                Some(phone_running(desk, gh)),
            )
        } else {
            let lead_controls = view()
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .gap_1()
                .child(agent(desk))
                .child(team::team_toggle(desk));
            built.build(
                Some(add_menu(
                    move || ways_to_add(host()),
                    move |way| add(desk, host(), desk.to_line(), way, remote_files_open),
                )),
                Some(lead_controls),
                Some(scope(desk, gh)),
            )
        };
        view().child(composer_el).child(remote_file_picker).into_element()
    });
    let voice_active = move || {
        listening.get()
            || starting.get()
            || finishing.get()
            || remote_source.get().is_some()
            || auto_send_pending.get()
            || remote_draft_ready.get().is_some()
            || send_to.is_open()
    };
    let quick_actions = when(
        move || show_line() && host().open_session().is_some() && !tight_keyboard(),
        move || quick_actions::bar(desk, field, phone, move || nudge_visible.get(), voice_active, send_now),
    );
    view()
        .gap(px(if phone { 6.0 } else { 8.0 }))
        .pointer_events(PointerEvents::BoxNone)
        .child(when(move || host().open_session().is_some() && !tight_keyboard(), move || dock(desk, composer_blocked)))
        .child(when(move || !tight_keyboard(), move || moving::waits(desk)))
        .child(quick_actions)
        .child(line)
        .child(phone_dock)
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod todos_tests;
