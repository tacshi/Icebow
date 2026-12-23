use crate::i18n::tr_string;
use crate::i18n::{Tr, tr, tr_args};
use std::{cell::Cell, collections::HashMap, rc::Rc};

use icebow_proto::{Quote, SessionId, Shell};
use nsh_base::{MenuButtonItem, PopoverEvent, input, popover, tab as base_tab, tabs as base_tabs, theme};
use nsh_core::{geometry::Axis, keymap::When, prelude::*, time::unix_ms};

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
mod ghostty;
pub(crate) mod keys;
mod stage;
mod status;
#[cfg(test)]
mod tests;
pub(crate) mod upload;

use self::stage::{TabDragBridge, body};
pub(crate) use self::status::open_command_click;
#[cfg(test)]
pub(crate) use self::status::terminal_url_at;
#[cfg(test)]
use self::status::{
    PaneWaitingState, disambiguate_titles, screen, terminal_quote_text, waiting_state, waiting_tab_name,
};
use self::status::{active_status_dot, folder_name, program_status_dot, resolved_titles, surface_badge_for, tab_title};
#[cfg(test)]
use crate::ui::pane_stage::SPLIT_GUTTER;
use crate::{
    desk::Desk,
    host::Host,
    keybindings::{NavZone, focus_scope},
    stage::{Stage, Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    terminal::{Across, Shells, Start, TabHead, Way},
    ui::{
        BarButton, Corner, INSTANT, Icon, LineField, NavFocusable, STRONG, Type, corner, icon_of, label,
        pane_stage::DRAG_ACTIVATE_PX, panes, sized_icon_button, small_icon_button, system_menu, terminal_stack_icon,
        tool_button,
    },
};

pub(crate) fn emulators() {
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
    provide_context(ghostty::factory());
}

const HEAD: f32 = 34.0;

pub(crate) fn toggle_keys(
    stage: Stage,
    shells: impl Fn() -> Shells + Copy + 'static,
    start: impl Fn() -> Start + Copy + 'static,
    field: LineField,
) {
    let first = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
    let visible = move || untracked(|| stage.is_surface_visible(&SurfaceId::terminal()));
    let keys = [("ctrl+shift+left", Way::Left), ("ctrl+shift+right", Way::Right)];
    let more = [("ctrl+shift+up", Way::Up), ("ctrl+shift+down", Way::Down)];
    for (key, way) in keys.into_iter().chain(more) {
        on_key_with(key, first, move |_| {
            if visible() {
                shells().go(way);
            }
        });
    }
    if let Some(kb) = crate::keybindings::current_keybindings() {
        use crate::keybindings::ActionId;
        kb.register_action(ActionId::StageToggleTerminal, move || {
            if !stage.toggle(SurfaceId::terminal()) && is_desktop() {
                field.focus();
            }
            true
        });
        kb.register_action(ActionId::TerminalNewTab, move || {
            if visible() {
                let s = shells();
                if s.can_open_shell() {
                    s.new_tab(start());
                }
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::TerminalNextTab, move || {
            if visible() {
                shells().step_tab(1);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::TerminalPrevTab, move || {
            if visible() {
                shells().step_tab(-1);
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::StageSplitTerminal, move || {
            if visible() {
                let s = shells();
                if s.can_open_shell() {
                    s.split(Across::Right, start());
                }
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::StageSplitTerminalDown, move || {
            if visible() {
                let s = shells();
                if s.can_open_shell() {
                    s.split(Across::Down, start());
                }
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::StageZoomTerminal, move || {
            if visible() {
                shells().toggle_zoom_focused();
                true
            } else {
                false
            }
        });
        kb.register_action_when(
            ActionId::CloseFocused,
            move || stage.close_target().as_ref() == Some(&SurfaceId::terminal()),
            move || {
                if untracked(|| stage.close_target().as_ref() == Some(&SurfaceId::terminal())) {
                    shells().close_focused_pane()
                } else {
                    false
                }
            },
        );
    }
}

/// The terminal's tool: opens Terminal in the Right Stage, or puts it away while it is open.
pub(crate) fn button(stage: Stage, shells: Shells, field: LineField) -> impl IntoElement {
    use crate::{
        keybindings::{ActionId, NavZone},
        ui::NavFocusable,
    };
    let toggle = move || {
        if !stage.toggle(SurfaceId::terminal()) && is_desktop() {
            field.focus();
        }
    };
    crate::ui::bindable(
        ActionId::StageToggleTerminal,
        tool_button(
            Icon::Terminal,
            crate::ui::action_tooltip(move || name(stage, shells), ActionId::StageToggleTerminal),
            move || stage.is_surface_open(&SurfaceId::terminal()),
        )
        .test_id(KEY)
        .on_press(toggle)
        .nav_focus_scoped(NavZone::Session, 0, 600, false, move || {
            toggle();
            true
        }),
    )
}

/// The terminal's tool in the system's bar (tablets), for the computer spoken to.
pub(crate) fn bar_button(stage: Stage, shells: impl Fn() -> Shells + Copy + 'static) -> BarButton {
    let toggle = move || {
        stage.toggle(SurfaceId::terminal());
    };
    BarButton::new(KEY, Icon::Terminal, "terminal", move || name(stage, shells()), toggle)
        .open_while(move || stage.is_surface_open(&SurfaceId::terminal()), "terminal.fill")
}

pub(crate) const KEY: &str = "terminal-button";

pub(crate) fn name(stage: Stage, shells: Shells) -> SharedString {
    match (stage.is_surface_open(&SurfaceId::terminal()), shells.count()) {
        (true, _) | (false, 0) => tr("app.screens_terminal.terminal"),
        (false, 1) => tr("app.screens_terminal.terminal_1_shell_running"),
        (false, n) => tr_args("app.screens_terminal.terminal_n_shells_running", &[("n", &n)]),
    }
}

const DOUBLE_TAP_MS: f64 = 400.0;

fn tab(
    host_key: SharedString,
    shells: Shells,
    head: ReadSignal<TabHead>,
    shown: impl Fn() -> usize + Copy + 'static,
    titles: Memo<Vec<SharedString>>,
    tab_drag: TabDragBridge,
) -> impl IntoElement {
    let pane_id = head.get_untracked().first;
    let at = move || head.get().at;
    let selected = move || shown() == at();
    let title = move || {
        let index = at();
        titles.with(|all| all.get(index).cloned()).unwrap_or_else(|| {
            let head = head.get();
            let shell = head.shell.as_ref().and_then(|id| shells.shell(id));
            tab_title(shell.as_ref(), head.panes)
        })
    };
    let editing = signal(false);
    let draft = signal(String::new());
    let last_tap = Rc::new(Cell::new(0.0_f64));
    let suppress_press = Rc::new(Cell::new(false));
    let close_down = Rc::new(Cell::new(false));
    let commit = move || {
        shells.rename_tab(pane_id, draft.get_untracked());
        editing.set(false);
        shells.refocus();
    };
    let close_down_for_btn = close_down.clone();
    let close = move || {
        let down = close_down_for_btn.clone();
        let up = close_down_for_btn.clone();
        small_icon_button(Icon::Close, || tr("app.screens_terminal.close_this_tab"))
            .size(px(20.0))
            .on_press_down(move || down.set(true))
            .on_press_up(move || up.set(false))
            .on_press(move || shells.close_tab(at()))
            .nav_focus_scoped(NavZone::Stage, 0, 200, false, move || {
                shells.close_tab(at());
                true
            })
    };
    let pinned = move || head.get().pinned;
    let is_pinned = head.get_untracked().pinned;
    let is_local = move || head.get().shell.as_ref().is_some_and(|id| shells.is_local(id));
    let glyph = move || if pinned() { Icon::Agent } else { Icon::Terminal };
    let status_dot = move || {
        head.get()
            .shell
            .as_ref()
            .and_then(|id| shells.shell(id))
            .and_then(|s| program_status_dot(s.program_status.as_ref()))
    };
    let drag_host_memo = host_key.clone();
    let is_dragging_memo = computed(move || tab_drag.is_dragging_tab(drag_host_memo.as_ref(), pane_id));
    let is_dragging_this = move || is_dragging_memo.get();
    {
        let cleanup_host = host_key.clone();
        cleanup(move || {
            tab_drag.cancel_if_tab(cleanup_host.as_ref(), pane_id);
        });
    }
    let content = dynamic(move || {
        if editing.get() {
            let commit_enter = commit;
            let commit_blur = commit;
            let cancelled = std::rc::Rc::new(std::cell::Cell::new(false));
            let cancelled_key = std::rc::Rc::clone(&cancelled);
            return input()
                .value(move || draft.get())
                .on_change(move |text: &str| draft.set(text.to_owned()))
                .on_submit(move |_: &str| commit_enter())
                .on_blur(move || {
                    if !cancelled.get() && editing.get_untracked() {
                        commit_blur();
                    }
                })
                .on_key_press(move |key: &str| {
                    if key == "Escape" {
                        cancelled_key.set(true);
                        editing.set(false);
                        shells.refocus();
                    }
                })
                .auto_focus(true)
                .placeholder(tr_string("app.screens_terminal.tab_label"))
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label(Tr("app.screens_terminal.tab_label"))
                .auto_correct(false)
                .w(px(110.0))
                .h(px(HEAD - 12.0))
                .text_size(px(12.0))
                .into_element();
        }
        label(title, Type::Meta)
            .style_when(selected, |s| s.font_weight(STRONG))
            .number_of_lines(1)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .into_element()
    });
    let active_dot = move || {
        head.get()
            .shell
            .as_ref()
            .and_then(|id| shells.shell(id))
            .and_then(|s| active_status_dot(s.program_status.as_ref()))
    };
    let lead = dynamic(move || {
        if !pinned()
            && let Some(dot) = active_dot()
        {
            return view().size(px(6.0)).flex_shrink_0().rounded_full().bg(move || dot).into_element();
        }
        view().flex_shrink_0().child(icon_of(glyph, 12.0)).into_element()
    });
    let pinned_dot = when(
        move || pinned() && status_dot().is_some(),
        move || {
            view()
                .size(px(6.0))
                .flex_shrink_0()
                .rounded_full()
                .bg(move || status_dot().unwrap_or_else(|| theme().muted_foreground))
        },
    );
    let press_suppress = suppress_press.clone();
    let tab_button = base_tab()
        .selected(selected)
        .test_id(&format!("terminal-tab-{}", pane_id.0))
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(HEAD - 8.0))
        .pl_2()
        .pr_1()
        .max_w(px(220.0))
        .overflow_hidden()
        .rounded(|| corner(Corner::Small))
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .text_color(move || if selected() { theme().foreground } else { theme().muted_foreground })
        .hover(
            move |s| {
                if selected() { s } else { s.text_color(|| theme().foreground).bg(|| theme().muted.opacity(0.55)) }
            },
        )
        .active(|s| s.bg(|| theme().border.opacity(0.7)))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
        .style_when(is_dragging_this, |s| s.opacity(0.55).cursor(Cursor::Grabbing))
        .accessibility_label(move || {
            let label = title();
            Some(if is_local() {
                tr_args("app.screens_terminal.label_local_shell", &[("label", &label)])
            } else {
                label
            })
        })
        .on_press(move || {
            if press_suppress.replace(false) {
                return;
            }
            let now = unix_ms();
            let was_selected = untracked(selected);
            if !was_selected {
                shells.show_tab(at());
                last_tap.set(now);
            } else if !untracked(pinned) && !editing.get_untracked() && now - last_tap.get() <= DOUBLE_TAP_MS {
                draft.set(shells.label(pane_id).map(|s| s.to_string()).unwrap_or_else(|| untracked(title).to_string()));
                editing.set(true);
                last_tap.set(0.0);
            } else {
                last_tap.set(now);
            }
        })
        .nav_focus_scoped(NavZone::Stage, 0, 100, false, move || {
            shells.show_tab(at());
            true
        })
        .style_when(pinned, |s| s.pr_2p5())
        .child(lead)
        .child(pinned_dot)
        .child(content)
        .child(when(
            move || is_local() && !editing.get(),
            || {
                view()
                    .flex_shrink_0()
                    .px_1()
                    .py(px(1.0))
                    .rounded(|| corner(Corner::Small))
                    .bg(|| theme().muted)
                    .child(label(Tr("app.screens_terminal.local"), Type::Micro).text_color(|| theme().muted_foreground))
            },
        ))
        .child(when(move || !pinned() && !editing.get(), close));
    let can_drag_tab =
        move || !untracked(pinned) && !editing.get_untracked() && !untracked(selected) && !close_down.get();
    let grant_suppress = suppress_press.clone();
    let release_suppress = suppress_press.clone();
    let terminate_suppress = suppress_press;
    let grant_host = host_key;
    let draggable = view()
        .flex_shrink_0()
        .on_aux_click(move |event: &AuxClickEvent| {
            if event.button == AuxClickButton::Middle && !untracked(pinned) && !editing.get_untracked() {
                shells.close_tab(untracked(at));
            }
        })
        .claim_touches(TouchClaim::on_move().ask(move |request: &ClaimRequest| {
            if !can_drag_tab() {
                return;
            }
            let d = request.event.gesture.delta;
            if d.x.0.hypot(d.y.0) >= DRAG_ACTIVATE_PX {
                request.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |event: &ResponderEvent| {
            grant_suppress.set(true);
            let label = untracked(title);
            tab_drag.start(grant_host.clone(), pane_id, label, event.page, shells);
        })
        .on_responder_move(move |event: &ResponderEvent| {
            tab_drag.move_to(event.page, shells);
        })
        .on_responder_release(move |event: &ResponderEvent| {
            tab_drag.finish(event.page, shells);
            let suppress = release_suppress.clone();
            set_timeout(std::time::Duration::ZERO, move || suppress.set(false));
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            tab_drag.cancel();
            let suppress = terminate_suppress.clone();
            set_timeout(std::time::Duration::ZERO, move || suppress.set(false));
        })
        .child(tab_button);

    if is_pinned {
        return draggable.into_element();
    }

    let menu_items = move || {
        let mut items = Vec::new();
        if !selected() {
            items.push(("split-right", tr("app.screens_terminal.move_to_split_right")));
            items.push(("split-down", tr("app.screens_terminal.move_to_split_down")));
        }
        items.push(("close", tr("app.screens_terminal.close_tab")));
        items
    };
    let on_menu_select = move |key: &str| match key {
        "split-right" => {
            shells.merge_tab_into_focused_pane(pane_id, Across::Right, false);
        }
        "split-down" => {
            shells.merge_tab_into_focused_pane(pane_id, Across::Down, false);
        }
        "close" => shells.close_tab(untracked(at)),
        _ => {}
    };
    let row = move |item: ReadSignal<(&'static str, SharedString)>, _| {
        let (key, name) = item.get_untracked();
        nsh_base::menu_item()
            .on_select(move || on_menu_select(key))
            .px_3()
            .py_1p5()
            .rounded(|| corner(Corner::Small))
            .hover(|s| s.bg(|| theme().muted))
            .child(label(move || name.clone(), Type::Step))
    };
    nsh_base::context_menu()
        .popup_style(|s| {
            s.p_1()
                .min_w(px(184.0))
                .rounded(|| corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
        })
        .items(move || menu_items().into_iter().map(|(k, name)| MenuButtonItem::new(k, name)).collect::<Vec<_>>())
        .on_select(move |key: &SharedString| on_menu_select(key.as_str()))
        .trigger(draggable)
        .child(each(menu_items, |it: &(&'static str, SharedString)| it.0, row))
        .into_element()
}

/// The agents of other sessions, kept out of the tabs: choosing one opens its session, and with it
/// the agent's tab.
fn elsewhere(host: Host, visit: Rc<dyn Fn(&SessionId)>) -> impl IntoElement {
    let shells = host.shells();
    let listed = signal(false);
    let agents = move || shells.elsewhere();
    let visit_row = visit.clone();
    let row = move |agent: ReadSignal<Shell>, idx: ReadSignal<usize>| {
        let session = stored(agent.with_untracked(|agent| agent.session.clone()));
        let row_num = idx.get_untracked().min(u8::MAX as usize) as u8;
        let name = move || agent_name(host, &agent.get());
        let visit = visit_row.clone();
        let visit_remote = visit.clone();
        crate::ui::pressable()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(HEAD - 4.0))
            .rounded(|| corner(Corner::Small))
            .hover(|s| s.bg(|| theme().muted))
            .accessibility_label(move || Some(name()))
            .on_press(move || {
                listed.set(false);
                if let Some(session) = session.with(|session| session.clone()) {
                    visit(&session);
                    shells.show_agent();
                }
            })
            .nav_focus_scoped(NavZone::Stage, row_num, 0, row_num == 0, move || {
                listed.set(false);
                if let Some(session) = session.with(|session| session.clone()) {
                    visit_remote(&session);
                    shells.show_agent();
                }
                true
            })
            .child(view().flex_shrink_0().child(icon_of(|| Icon::Agent, 12.0)))
            .child(label(name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
    };
    let count = move || -> SharedString { agents().len().to_string().into() };
    let more = move || {
        let visit_menu = visit.clone();
        let open = move |id: &str| {
            visit_menu(&SessionId(id.to_owned()));
            shells.show_agent();
        };
        let list = {
            let row = row.clone();
            move || {
                let row = row.clone();
                focus_scope(
                    NavZone::Stage,
                    move || listed.get(),
                    true,
                    Some(Rc::new(move || {
                        listed.set(false);
                        true
                    })),
                    move || {
                        view()
                            .w(px(240.0))
                            .p_1p5()
                            .gap_0p5()
                            .rounded(|| corner(Corner::Large))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().card)
                            .shadow_lg()
                            .child(
                                label(Tr("app.screens_terminal.agents_of_other_sessions"), Type::Meta)
                                    .px_2()
                                    .py_1p5()
                                    .text_color(|| theme().muted_foreground),
                            )
                            .child(each(agents, |agent: &Shell| agent.id.clone(), row.clone()))
                    },
                )
            }
        };
        let trigger = crate::ui::pressable()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(HEAD - 8.0))
            .px_2()
            .rounded(|| corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .hover(|s| s.text_color(|| theme().foreground).bg(|| theme().muted))
            .accessibility_label(|| Some(tr("app.screens_terminal.agents_of_other_sessions")))
            .child(icon_of(|| Icon::Agent, 12.0))
            .child(label(count, Type::Meta));
        if !is_desktop() {
            let items = move || agent_items(&agents(), |agent| agent_name(host, agent));
            return system_menu(|| tr("app.screens_terminal.agents_of_other_sessions"), items, open, trigger)
                .into_element();
        }
        let trigger = trigger.nav_focus_scoped(NavZone::Stage, 0, 480, false, move || {
            listed.update(|open| *open = !*open);
            true
        });
        crate::ui::animate_popover(
            popover()
                .open(move || Some(listed.get()))
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(open, _) = event {
                        listed.set(*open);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::End)
                .offset(px(6.0))
                .margin(px(8.0))
                .trigger(trigger)
                .child(dynamic(list)),
            Placement::Bottom,
            Align::End,
        )
        .into_element()
    };
    when(move || !agents().is_empty(), more)
}

/// An agent of another session goes by its session's title, else its folder's name.
fn agent_name(host: Host, agent: &Shell) -> SharedString {
    let known = agent.session.as_ref().and_then(|session| host.session(session));
    let title = known.map(|known| known.title).filter(|title| !title.is_empty());
    title.unwrap_or_else(|| folder_name(&agent.folder)).into()
}

/// The agents of other sessions as the system's menu shows them, each
/// named by its session.
fn agent_items(agents: &[Shell], name: impl Fn(&Shell) -> SharedString) -> Vec<MenuButtonItem> {
    let item =
        |agent: &Shell| agent.session.as_ref().map(|session| MenuButtonItem::new(session.0.clone(), name(agent)));
    vec![MenuButtonItem::section(tr("app.screens_terminal.agents_of_other_sessions"), agents.iter().filter_map(item))]
}

/// Picker at the leading end of the terminal bar so the person can open or switch to a shell on
/// any paired computer without opening a repo or session there first.
fn machine_picker(desk: Desk, active: Memo<Host>, on_pick: Rc<dyn Fn(Host)>) -> impl IntoElement {
    let listed = signal(false);
    let computers = move || {
        let active = active.get();
        desk.hosts().into_iter().filter(|host| host.has_host() || *host == active).collect::<Vec<_>>()
    };
    let active_name = move || active.get().computer_name();
    let on_pick_row = on_pick.clone();
    let row = move |host: ReadSignal<Host>, idx: ReadSignal<usize>| {
        let host = host.get_untracked();
        let row_num = idx.get_untracked().min(u8::MAX as usize) as u8;
        let initial_chosen = active.get_untracked() == host;
        let chosen = move || active.get() == host;
        let name = move || host.computer_name();
        let here = move || host.connected();
        let state =
            move || -> SharedString { if here() { SharedString::default() } else { tr("app.screens_terminal.away") } };
        let on_pick = on_pick_row.clone();
        let on_pick_remote = on_pick.clone();
        crate::ui::pressable()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(HEAD - 2.0))
            .rounded(|| corner(Corner::Small))
            .hover(|s| s.bg(|| theme().muted))
            .accessibility_label(move || Some(name()))
            .on_press(move || {
                listed.set(false);
                on_pick(host);
            })
            .nav_focus_scoped(NavZone::Stage, row_num, 0, initial_chosen || row_num == 0, move || {
                listed.set(false);
                on_pick_remote(host);
                true
            })
            .child(view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Computer, 13.0)))
            .child(label(name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
            .child(when(
                move || !state().is_empty(),
                move || label(state, Type::Micro).text_color(|| theme().muted_foreground),
            ))
            .child(when(chosen, || view().text_color(|| theme().foreground).child(icon_of(|| Icon::Check, 13.0))))
    };
    let trigger = move || {
        let on_pick_menu = on_pick.clone();
        let pick_by_key = move |key: &str| {
            if let Some(target) = computers().into_iter().find(|host| host.key().as_ref() == key) {
                on_pick_menu(target);
            }
        };
        let list = {
            let row = row.clone();
            move || {
                let row = row.clone();
                focus_scope(
                    NavZone::Stage,
                    move || listed.get(),
                    true,
                    Some(Rc::new(move || {
                        listed.set(false);
                        true
                    })),
                    move || {
                        view()
                            .w(px(220.0))
                            .p_1p5()
                            .gap_0p5()
                            .rounded(|| corner(Corner::Large))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().card)
                            .shadow_lg()
                            .child(
                                label(Tr("app.screens_terminal.computer"), Type::Meta)
                                    .px_2()
                                    .py_1()
                                    .text_color(|| theme().muted_foreground),
                            )
                            .child(each(computers, |host: &Host| host.key(), row.clone()))
                    },
                )
            }
        };
        let desktop = is_desktop();
        let trigger = crate::ui::pressable()
            .flex_row()
            .items_center()
            .gap(px(if desktop { 4.0 } else { 6.0 }))
            .h(px(if desktop { HEAD - 10.0 } else { 34.0 }))
            .px(px(if desktop { 8.0 } else { 10.0 }))
            .max_w(px(if desktop { 150.0 } else { 170.0 }))
            .overflow_hidden()
            .rounded(|| corner(Corner::Small))
            .bg(|| theme().muted.opacity(0.6))
            .text_color(|| theme().foreground)
            .hover(|s| s.bg(|| theme().muted))
            .accessibility_label(move || {
                Some(tr_args("app.screens_terminal.terminal_computer_name", &[("name", &active_name())]))
            })
            .child(view().flex_shrink_0().child(icon_of(move || Icon::Computer, if desktop { 12.0 } else { 14.0 })))
            .child(
                label(active_name, if desktop { Type::Meta } else { Type::Step })
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0)),
            )
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(|| theme().muted_foreground)
                    .child(icon_of(move || Icon::ChevronDown, if desktop { 11.0 } else { 12.0 })),
            );
        if !is_desktop() {
            let items = move || {
                let current = active.get();
                let entries = computers().into_iter().map(|host| {
                    let name = host.computer_name();
                    let label = if host.connected() { name } else { format!("{name} (Away)").into() };
                    MenuButtonItem::new(host.key(), label).checked(host == current)
                });
                vec![MenuButtonItem::section(tr("app.screens_terminal.computer"), entries).single_selection(true)]
            };
            return system_menu(|| tr("app.screens_terminal.choose_computer"), items, pick_by_key, trigger)
                .into_element();
        }
        let trigger = trigger.nav_focus_scoped(NavZone::Stage, 0, 10, false, move || {
            listed.update(|open| *open = !*open);
            true
        });
        crate::ui::animate_popover(
            popover()
                .open(move || Some(listed.get()))
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(open, _) = event {
                        listed.set(*open);
                    }
                })
                .placement(Placement::Bottom)
                .align(Align::Start)
                .offset(px(6.0))
                .margin(px(8.0))
                .trigger(trigger)
                .child(dynamic(list)),
            Placement::Bottom,
            Align::Start,
        )
        .into_element()
    };
    when(move || desk.several(), trigger)
}

fn mobile_terminal_action_items(shells: Shells) -> Vec<MenuButtonItem> {
    let shown = shells.shown_tab();
    let heads = shells.heads();
    let active_pinned = heads.get(shown).is_some_and(|head| head.pinned);
    let (is_split, is_zoomed) = shells.active_split_state();
    let (is_floating, can_float) = shells.active_float_state();
    let can_open = shells.can_open_shell();
    let mut actions = Vec::new();
    if can_open {
        actions.push(
            MenuButtonItem::new("act:new", tr("app.screens_terminal.new_shell"))
                .icon("plus")
                .svg(Icon::Plus.bar_symbol()),
        );
        actions.push(
            MenuButtonItem::new("act:split-right", tr("app.screens_terminal.split_right"))
                .icon("rectangle.split.2x1")
                .svg(Icon::SideBySide.bar_symbol()),
        );
        actions.push(
            MenuButtonItem::new("act:split-down", tr("app.screens_terminal.split_down"))
                .icon("rectangle.split.1x2")
                .svg(Icon::Stacked.bar_symbol()),
        );
    }
    if can_float {
        actions.push(
            MenuButtonItem::new(
                "act:float",
                if is_floating { tr("app.screens_terminal.dock_pane") } else { tr("app.screens_terminal.float_pane") },
            )
            .icon("macwindow.on.rectangle")
            .svg(Icon::FloatPane.bar_symbol()),
        );
    }
    if is_split && !is_floating {
        actions.push(
            MenuButtonItem::new(
                "act:zoom",
                if is_zoomed { tr("app.screens_terminal.restore_split") } else { tr("app.screens_terminal.zoom_pane") },
            )
            .icon(if is_zoomed { "arrow.down.right.and.arrow.up.left" } else { "arrow.up.left.and.arrow.down.right" })
            .svg(if is_zoomed { Icon::Shrink.bar_symbol() } else { Icon::Expand.bar_symbol() }),
        );
    }
    if !active_pinned && !heads.is_empty() {
        actions.push(
            MenuButtonItem::new("act:close", tr("app.screens_terminal.close_tab"))
                .icon("xmark")
                .svg(Icon::Close.bar_symbol())
                .destructive(true),
        );
    }
    actions
}

fn handle_mobile_terminal_action(shells: Shells, start: Start, id: &str) {
    if let Some(rest) = id.strip_prefix("tab:") {
        if let Ok(index) = rest.parse::<usize>() {
            shells.show_tab(index);
        }
        return;
    }
    match id {
        "act:new" if shells.can_open_shell() => shells.new_tab(start),
        "act:split-right" if shells.can_open_shell() => shells.split(Across::Right, start),
        "act:split-down" if shells.can_open_shell() => shells.split(Across::Down, start),
        "act:float" => shells.toggle_float_focused(),
        "act:zoom" => shells.toggle_zoom_focused(),
        "act:close" => shells.close_tab(shells.shown_tab()),
        _ => {}
    }
}

fn leading_bar(
    desk: Desk,
    active_host: Memo<Host>,
    on_pick: Rc<dyn Fn(Host)>,
    tab_drag: TabDragBridge,
) -> impl IntoElement {
    let start = move || {
        let host = active_host.get_untracked();
        if host == desk.current() { host.shell_start() } else { Start::default() }
    };
    if !is_desktop() {
        let active_summary = dynamic(move || {
            let host = active_host.get();
            untracked(|| {
                let shells = host.shells();
                let titles = computed(move || resolved_titles(host, shells));
                let tab_count = move || shells.heads().len();
                let active_glyph = move || {
                    let heads = shells.heads();
                    let shown = shells.shown_tab();
                    if heads.get(shown).is_some_and(|h| h.pinned) { Icon::Agent } else { Icon::Terminal }
                };
                let active_title = move || -> SharedString {
                    let shown = shells.shown_tab();
                    titles.with(|all| all.get(shown).cloned()).unwrap_or_else(|| tr("app.screens_terminal.terminal"))
                };
                let menu_items = move || {
                    let heads = shells.heads();
                    let shown = shells.shown_tab();
                    let all_titles = titles.get();
                    let mut sections = Vec::new();
                    if !heads.is_empty() {
                        let tab_entries = heads.iter().enumerate().map(|(i, _)| {
                            let label_text = all_titles
                                .get(i)
                                .cloned()
                                .unwrap_or_else(|| tr_args("app.screens_terminal.shell_n", &[("n", &(i + 1))]));
                            MenuButtonItem::new(format!("tab:{i}"), label_text).checked(i == shown)
                        });
                        sections.push(
                            MenuButtonItem::section(tr("app.screens_terminal.shells"), tab_entries)
                                .single_selection(true),
                        );
                    }
                    sections.push(MenuButtonItem::section(
                        tr("app.screens_terminal.actions"),
                        mobile_terminal_action_items(shells),
                    ));
                    sections
                };
                let trigger = view()
                    .flex_row()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap_1p5()
                    .h(px(36.0))
                    .px_2()
                    .rounded(|| corner(Corner::Small))
                    .child(terminal_stack_icon(active_glyph, tab_count))
                    .child(
                        label(active_title, Type::Step)
                            .font_weight(FontWeight::MEDIUM)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0)),
                    )
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(|| theme().muted_foreground)
                            .child(icon_of(|| Icon::ChevronDown, 12.0)),
                    );
                system_menu(
                    move || tr_args("app.screens_terminal.shell_name", &[("name", &active_title())]),
                    menu_items,
                    move |picked| handle_mobile_terminal_action(shells, start(), picked),
                    trigger,
                )
                .flex_1()
                .min_w(px(0.0))
                .test_id("terminal-active-tab")
                .into_element()
            })
        });
        return view()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .items_center()
            .gap_1()
            .child(machine_picker(desk, active_host, on_pick))
            .child(active_summary);
    }

    let tabs = scroll()
        .horizontal()
        .fading_edge_length(|| nsh_core::FadingEdge::both(px(16.0)))
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .label(Tr("app.screens_terminal.shells"))
        .child(dynamic(move || {
            let host = active_host.get();
            untracked(|| {
                let host_key = host.key();
                let shells = host.shells();
                let heads = move || shells.heads();
                let titles = computed(move || resolved_titles(host, shells));
                let shown = move || shells.shown_tab();
                base_tabs()
                    .orientation(Some(Axis::Horizontal))
                    .accessibility_label(tr("app.screens_terminal.shells"))
                    .indicator_style(|s| {
                        s.top(px(0.0)).bottom(px(0.0)).rounded(|| corner(Corner::Small)).bg(|| theme().muted)
                    })
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .child(each(
                        heads,
                        |head: &TabHead| head.first,
                        move |head, _| tab(host_key.clone(), shells, head, shown, titles, tab_drag),
                    ))
                    .into_element()
            })
        }));
    let add_btn = small_icon_button(
        Icon::Plus,
        crate::ui::action_tooltip(
            || tr("app.screens_terminal.new_shell"),
            crate::keybindings::ActionId::TerminalNewTab,
        ),
    )
    .size(px(26.0))
    .flex_shrink_0()
    .test_id("terminal-tab-add")
    .disabled(move || !active_host.get().shells().can_open_shell())
    .on_press(move || {
        let shells = active_host.get_untracked().shells();
        if shells.can_open_shell() {
            shells.new_tab(start());
        }
    })
    .nav_focus_scoped_when(
        NavZone::Stage,
        0,
        300,
        false,
        move || active_host.get().shells().can_open_shell(),
        move || {
            let shells = active_host.get_untracked().shells();
            if shells.can_open_shell() {
                shells.new_tab(start());
            }
            true
        },
    );
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .child(machine_picker(desk, active_host, on_pick))
        .child(tabs)
        .child(add_btn)
}

fn tools_bar(desk: Desk, active_host: Memo<Host>, visit: Rc<dyn Fn(&SessionId)>) -> impl IntoElement {
    let start = move || {
        let host = active_host.get_untracked();
        if host == desk.current() { host.shell_start() } else { Start::default() }
    };
    if !is_desktop() {
        let more_menu = when(
            move || !panes(),
            move || {
                dynamic(move || {
                    let host = active_host.get();
                    untracked(|| {
                        let shells = host.shells();
                        let trigger = view()
                            .size(px(36.0))
                            .items_center()
                            .justify_center()
                            .rounded(|| corner(Corner::Small))
                            .text_color(|| theme().muted_foreground)
                            .child(icon_of(|| Icon::More, 18.0));
                        system_menu(
                            || tr("app.screens_terminal.terminal_actions"),
                            move || {
                                vec![MenuButtonItem::section(
                                    tr("app.screens_terminal.terminal"),
                                    mobile_terminal_action_items(shells),
                                )]
                            },
                            move |picked| handle_mobile_terminal_action(shells, start(), picked),
                            trigger,
                        )
                        .test_id("terminal-more-actions")
                        .into_element()
                    })
                })
            },
        );
        let tablet_add = when(panes, move || {
            sized_icon_button(Icon::Plus, 18.0, 36.0, 4.0, || tr("app.screens_terminal.new_shell"))
                .test_id("terminal-tab-add")
                .disabled(move || !active_host.get().shells().can_open_shell())
                .on_press(move || {
                    let shells = active_host.get_untracked().shells();
                    if shells.can_open_shell() {
                        shells.new_tab(start());
                    }
                })
        });
        return view()
            .flex_row()
            .items_center()
            .gap_1()
            .child(dynamic(move || {
                let host = active_host.get();
                let visit = visit.clone();
                untracked(|| elsewhere(host, visit).into_element())
            }))
            .child(tablet_add)
            .child(more_menu);
    }

    // On desktop, per-pane split / float / zoom / close controls live in each pane's unified
    // Rex-style header bar, keeping the Stage top bar uncluttered alongside Fill & Close.
    view().flex_row().items_center().gap_1().child(dynamic(move || {
        let host = active_host.get();
        let visit = visit.clone();
        untracked(|| elsewhere(host, visit).into_element())
    }))
}

/// Terminal registered as a built-in [`Surface`] inside the Right Stage.
pub(crate) struct TerminalSurface {
    desk: Desk,
    active_host: Memo<Host>,
    on_pick: Rc<dyn Fn(Host)>,
    visit: Rc<dyn Fn(&SessionId)>,
    on_quote: Rc<dyn Fn(Quote)>,
    tab_drag: TabDragBridge,
}

impl TerminalSurface {
    pub(crate) fn new(
        desk: Desk,
        active_host: Memo<Host>,
        on_pick: impl Fn(Host) + 'static,
        visit: impl Fn(&SessionId) + 'static,
        on_quote: impl Fn(Quote) + 'static,
    ) -> Self {
        Self {
            desk,
            active_host,
            on_pick: Rc::new(on_pick),
            visit: Rc::new(visit),
            on_quote: Rc::new(on_quote),
            tab_drag: TabDragBridge::new(),
        }
    }
}

impl Surface for TerminalSurface {
    fn spec(&self) -> SurfaceSpec {
        let active_host = self.active_host;
        SurfaceSpec {
            id: SurfaceId::terminal(),
            scope: SurfaceScope::Host,
            title: computed(|| tr("app.screens_terminal.terminal")),
            close_label: computed(|| tr("app.screens_terminal.hide_the_terminal")),
            icon: Icon::Terminal,
            symbol: "terminal",
            min_width: 320.0,
            can_split_bottom: true,
            keep_alive: true,
            available: computed(|| true),
            badge: computed(move || {
                let open = active_host.get().shells().scoped_shells();
                surface_badge_for(&open)
            }),
        }
    }

    fn needs_sub_header(&self) -> bool {
        true
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        Some(leading_bar(self.desk, self.active_host, self.on_pick.clone(), self.tab_drag).into_element())
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        Some(tools_bar(self.desk, self.active_host, self.visit.clone()).into_element())
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let active_host = self.active_host;
        let prev_host = stored(None::<Host>);
        let last_emptied = stored(HashMap::<String, u64>::new());

        // Keep the active host's `Shells` visibility in sync with the Stage surface, and ensure a
        // shell tab opens whenever Terminal becomes active with no open tabs.
        effect(move || {
            let host = active_host.get();
            let active = ctx.active.get();
            untracked(|| {
                if let Some(prev) = prev_host.get()
                    && prev != host
                {
                    prev.shells().set_visible(false);
                }
                prev_host.replace(Some(host));
                let shells = host.shells();
                shells.set_visible(active);
                if active {
                    let start = if host == desk.current() { host.shell_start() } else { Start::default() };
                    shells.ensure_tab(start);
                }
            });
        });

        // Return keyboard focus to the active terminal on desktop when Stage chrome actions
        // (Fill/Restore, switching surfaces, splitting/unsplitting) take focus while Terminal is
        // the primary surface.
        let last_stage_focus = std::cell::Cell::new(untracked(|| ctx.stage.focus_tick()));
        effect(move || {
            let tick = ctx.stage.focus_tick();
            if last_stage_focus.replace(tick) == tick {
                return;
            }
            untracked(|| {
                if is_desktop() && ctx.active.get() && ctx.stage.primary().as_ref() == Some(&SurfaceId::terminal()) {
                    active_host.get().shells().refocus();
                }
            });
        });

        // Close Terminal in Stage when the last shell exits or its last tab is closed.
        effect(move || {
            let host = active_host.get();
            let tick = host.shells().emptied_tick();
            let key = host.key().to_string();
            untracked(|| {
                let changed = last_emptied.with(|map| {
                    let prev = map.insert(key, tick);
                    prev.is_some_and(|p| p != tick)
                });
                if changed && ctx.stage.is_surface_open(&SurfaceId::terminal()) {
                    ctx.stage.close_surface(&SurfaceId::terminal());
                }
            });
        });

        // Keep every paired host's terminal tree mounted and hide inactive ones, just like tabs
        // within a host: switching computers never unmounts a focused terminal (which would drop
        // the iOS keyboard) or forces a blank AttachTerminal replay round-trip.
        let hosts = move || {
            let active = active_host.get();
            let mut all = desk.hosts();
            if !all.contains(&active) {
                all.push(active);
            }
            all
        };
        let on_quote = self.on_quote.clone();
        let tab_drag = self.tab_drag;
        view()
            .flex_1()
            .min_h(px(0.0))
            .relative()
            .child(each(
                hosts,
                |host: &Host| host.key(),
                move |host, _| {
                    let host = host.get_untracked();
                    let on_quote = on_quote.clone();
                    let start = move || {
                        if host == desk.current() { host.shell_start() } else { Start::default() }
                    };
                    view()
                        .absolute()
                        .inset(px(0.0))
                        .overflow_hidden()
                        .style_when(move || active_host.get() != host, |s| s.hidden())
                        .child(focus_scope(
                            NavZone::Stage,
                            move || active_host.get() == host,
                            false,
                            None,
                            move || body(desk, host, ctx.stage, host.shells(), tab_drag, start, on_quote.clone()),
                        ))
                },
            ))
            .into_element()
    }
}
