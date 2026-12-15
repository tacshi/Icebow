use std::{cell::Cell, collections::HashMap, rc::Rc};

use alton_proto::{Cells, ProgramStatus, Quote, SessionId, Shell, TerminalId};
use nsh_base::{
    MenuButtonItem, PopoverEvent, TerminalEvent, input, popover, tab as base_tab, tabs as base_tabs, theme,
};
use nsh_core::{element::desktop::MenuItem, geometry::Axis, keymap::When, prelude::*, time::unix_ms};

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
mod ghostty;
pub(crate) mod keys;

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{NavZone, focus_scope},
    stage::{Stage, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    terminal::{Across, Divider, DraftGeometry, Shells, Slot, Start, TabHead, Way, clamp_split_share},
    ui::{
        BarButton, Corner, INSTANT, Icon, Ink, LineField, MinimapPulse, NavFocusable, PAGER_EDGE_CLAMP, SwipeRule,
        TerminalDockTab, TerminalMiniPane, Type, corner, icon_of, ink, label, pager_edge_translate_x,
        pager_page_stride, pager_spring, panes, sized_icon_button, small_icon_button, swipe_committed, swipe_spring,
        system_menu, terminal_minimap_hud_at, terminal_stack_icon, terminal_tab_dock, terminal_tab_switcher,
        tool_button,
    },
};

pub(crate) fn emulators() {
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
    provide_context(ghostty::factory());
}

const HEAD: f32 = 34.0;
const GRIP: f32 = 6.0;
const GUTTER: f32 = 6.0;

fn folder_name(folder: &str) -> String {
    let trimmed = folder.trim_end_matches(['/', '\\']);
    trimmed.rsplit(['/', '\\']).next().filter(|name| !name.is_empty()).unwrap_or(trimmed).to_owned()
}

const COMMAND_SHOWN: usize = 28;

fn clipped(command: &str) -> String {
    let mut lines = command.trim().lines();
    let first = lines.next().unwrap_or_default().trim();
    match first.chars().count() > COMMAND_SHOWN || lines.next().is_some() {
        true => format!("{}\u{2026}", first.chars().take(COMMAND_SHOWN - 1).collect::<String>().trim_end()),
        false => first.to_owned(),
    }
}

fn tab_base_name(shell: Option<&Shell>) -> String {
    match shell {
        None => "Starting\u{2026}".to_owned(),
        Some(shell) if shell.agent => format!("{} \u{b7} {}", shell.title, folder_name(&shell.folder)),
        Some(Shell { dev_server: Some(server), command, .. }) => {
            let name = clipped(server.display_name(command.as_deref()));
            match server.port {
                Some(port) => format!("{name} \u{b7} :{port}"),
                None => name,
            }
        }
        Some(Shell { command: Some(command), .. }) => clipped(command),
        Some(shell) => {
            let name = folder_name(&shell.folder);
            if name.is_empty() { "Shell".to_owned() } else { name }
        }
    }
}

fn format_tab_title(base: &str, panes: usize, ended: bool) -> SharedString {
    match (panes, ended) {
        (1, false) => base.to_owned().into(),
        (1, true) => format!("{base} (ended)").into(),
        (n, _) => format!("{base} +{}", n - 1).into(),
    }
}

/// Computes distinct titles for all tabs: custom labels stay as given, while multiple tabs
/// sharing the same automatic base name are numbered (`Alton 1`, `Alton 2`, ...).
fn disambiguate_titles(entries: &[(Option<SharedString>, String, usize, bool)]) -> Vec<SharedString> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for (custom, base, ..) in entries {
        if custom.is_none() {
            *counts.entry(base.as_str()).or_default() += 1;
        }
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    entries
        .iter()
        .map(|(custom, base, panes, ended)| {
            if let Some(custom) = custom {
                return format_tab_title(custom, *panes, *ended);
            }
            let total = counts.get(base.as_str()).copied().unwrap_or(0);
            if total > 1 {
                let index = seen.entry(base.as_str()).or_default();
                *index += 1;
                format_tab_title(&format!("{base} {index}"), *panes, *ended)
            } else {
                format_tab_title(base, *panes, *ended)
            }
        })
        .collect()
}

fn tab_title(shell: Option<&Shell>, panes: usize) -> SharedString {
    let named = tab_base_name(shell);
    let ended = shell.is_some_and(|shell| shell.ended.is_some());
    format_tab_title(&named, panes, ended)
}

fn program_status_rank(status: Option<&ProgramStatus>) -> Option<u8> {
    match status.map(|s| s.state.as_str()) {
        Some("blocked") => Some(0),
        Some("error") => Some(1),
        Some("working") => Some(2),
        Some("done") => Some(3),
        _ => None,
    }
}

fn program_status_dot(status: Option<&ProgramStatus>) -> Option<AdaptiveColor> {
    match status.map(|s| s.state.as_str()) {
        Some("blocked") => Some(ink(Ink::Attention)),
        Some("error") => Some(theme().destructive),
        Some("working") => Some(ink(Ink::Live)),
        Some("done") => Some(ink(Ink::Success)),
        _ => None,
    }
}

fn surface_badge_for(shells: &[Shell]) -> Option<SurfaceBadge> {
    let best = shells.iter().filter_map(|s| program_status_rank(s.program_status.as_ref())).min();
    match best {
        Some(0 | 1) => Some(SurfaceBadge::Attention),
        Some(2) => Some(SurfaceBadge::Live),
        _ => (!shells.is_empty()).then_some(SurfaceBadge::Count(shells.len())),
    }
}

fn resolved_titles(shells: Shells) -> Vec<SharedString> {
    let heads = shells.heads();
    let entries: Vec<(Option<SharedString>, String, usize, bool)> = heads
        .iter()
        .map(|head| {
            let shell = head.shell.as_ref().and_then(|id| shells.shell(id));
            let custom = shells.label(head.first);
            let base = tab_base_name(shell.as_ref());
            let ended = shell.is_some_and(|s| s.ended.is_some());
            (custom, base, head.panes, ended)
        })
        .collect();
    disambiguate_titles(&entries)
}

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
                shells().new_tab(start());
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
                shells().split(Across::Right, start());
                true
            } else {
                false
            }
        });
        kb.register_action(ActionId::StageSplitTerminalDown, move || {
            if visible() {
                shells().split(Across::Down, start());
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
        (true, _) | (false, 0) => "Terminal".into(),
        (false, 1) => "Terminal: 1 shell running".into(),
        (false, n) => format!("Terminal: {n} shells running").into(),
    }
}

const DOUBLE_TAP_MS: f64 = 400.0;

fn tab(
    shells: Shells,
    head: ReadSignal<TabHead>,
    shown: impl Fn() -> usize + Copy + 'static,
    titles: Memo<Vec<SharedString>>,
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
    let last_tap = std::rc::Rc::new(std::cell::Cell::new(0.0_f64));
    let commit = move || {
        shells.rename_tab(pane_id, draft.get_untracked());
        editing.set(false);
        shells.refocus();
    };
    let close = move || {
        small_icon_button(Icon::Close, || "Close this tab".into())
            .size(px(20.0))
            .on_press(move || shells.close_tab(at()))
            .nav_focus_scoped(NavZone::Stage, 0, 200, false, move || {
                shells.close_tab(at());
                true
            })
    };
    let pinned = move || head.get().pinned;
    let glyph = move || if pinned() { Icon::Agent } else { Icon::Terminal };
    let status_dot = move || {
        head.get()
            .shell
            .as_ref()
            .and_then(|id| shells.shell(id))
            .and_then(|s| program_status_dot(s.program_status.as_ref()))
    };
    let content = dynamic(move || {
        if editing.get() {
            let commit_enter = commit;
            return input()
                .value(move || draft.get())
                .on_change(move |text: &str| draft.set(text.to_owned()))
                .on_submit(move |_: &str| commit_enter())
                .on_key_press(move |key: &str| {
                    if key == "Escape" {
                        editing.set(false);
                        shells.refocus();
                    }
                })
                .auto_focus(true)
                .placeholder("Tab label")
                .w(px(110.0))
                .h(px(HEAD - 12.0))
                .text_size(px(12.0))
                .into_element();
        }
        label(title, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)).into_element()
    });
    base_tab()
        .selected(selected)
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(HEAD - 8.0))
        .pl_2p5()
        .pr_1()
        .max_w(px(200.0))
        .overflow_hidden()
        .rounded(|| corner(Corner::Small))
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .text_color(move || if selected() { theme().foreground } else { theme().muted_foreground })
        .hover(|s| s.text_color(|| theme().foreground))
        .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(1.0)))
        .accessibility_label(move || Some(title()))
        .on_press(move || {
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
        .child(view().flex_shrink_0().child(icon_of(glyph, 12.0)))
        .child(when(
            move || status_dot().is_some(),
            move || {
                view()
                    .size(px(6.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(move || status_dot().unwrap_or_else(|| theme().muted_foreground))
            },
        ))
        .child(content)
        .child(when(move || !pinned() && !editing.get(), close))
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
                                label("Agents of other sessions", Type::Meta)
                                    .px_2()
                                    .py_1p5()
                                    .text_color(|| theme().muted_foreground),
                            )
                            .child(each(agents, |agent: &Shell| agent.id.clone(), row))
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
            .accessibility_label(|| Some("Agents of other sessions".into()))
            .child(icon_of(|| Icon::Agent, 12.0))
            .child(label(count, Type::Meta));
        if !is_desktop() {
            let items = move || agent_items(&agents(), |agent| agent_name(host, agent));
            return system_menu(|| "Agents of other sessions".into(), items, open, trigger).into_element();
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
    vec![MenuButtonItem::section("Agents of other sessions", agents.iter().filter_map(item))]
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
        let state = move || -> SharedString { if here() { SharedString::default() } else { "Away".into() } };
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
                            .child(label("Computer", Type::Meta).px_2().py_1().text_color(|| theme().muted_foreground))
                            .child(each(computers, |host: &Host| host.key(), row))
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
            .accessibility_label(move || Some(SharedString::from(format!("Terminal computer: {}", active_name()))))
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
                vec![MenuButtonItem::section("Computer", entries).single_selection(true)]
            };
            return system_menu(|| "Choose computer".into(), items, pick_by_key, trigger).into_element();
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
    let mut actions = vec![
        MenuButtonItem::new("act:new", "New shell"),
        MenuButtonItem::new("act:split-right", "Split right"),
        MenuButtonItem::new("act:split-down", "Split down"),
    ];
    if is_split {
        actions.push(MenuButtonItem::new("act:zoom", if is_zoomed { "Restore split" } else { "Zoom pane" }));
    }
    if !active_pinned && !heads.is_empty() {
        actions.push(MenuButtonItem::new("act:close", "Close tab").destructive(true));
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
        "act:new" => shells.new_tab(start),
        "act:split-right" => shells.split(Across::Right, start),
        "act:split-down" => shells.split(Across::Down, start),
        "act:zoom" => shells.toggle_zoom_focused(),
        "act:close" => shells.close_tab(shells.shown_tab()),
        _ => {}
    }
}

fn leading_bar(desk: Desk, active_host: Memo<Host>, on_pick: Rc<dyn Fn(Host)>) -> impl IntoElement {
    let start = move || {
        let host = active_host.get_untracked();
        if host == desk.current() { host.shell_start() } else { Start::default() }
    };
    if !is_desktop() {
        let active_summary = dynamic(move || {
            let host = active_host.get();
            untracked(|| {
                let shells = host.shells();
                let titles = computed(move || resolved_titles(shells));
                let tab_count = move || shells.heads().len();
                let active_glyph = move || {
                    let heads = shells.heads();
                    let shown = shells.shown_tab();
                    if heads.get(shown).is_some_and(|h| h.pinned) { Icon::Agent } else { Icon::Terminal }
                };
                let active_title = move || -> SharedString {
                    let shown = shells.shown_tab();
                    titles.with(|all| all.get(shown).cloned()).unwrap_or_else(|| "Terminal".into())
                };
                let menu_items = move || {
                    let heads = shells.heads();
                    let shown = shells.shown_tab();
                    let all_titles = titles.get();
                    let mut sections = Vec::new();
                    if !heads.is_empty() {
                        let tab_entries = heads.iter().enumerate().map(|(i, _)| {
                            let label_text =
                                all_titles.get(i).cloned().unwrap_or_else(|| format!("Shell {}", i + 1).into());
                            MenuButtonItem::new(format!("tab:{i}"), label_text).checked(i == shown)
                        });
                        sections.push(MenuButtonItem::section("Shells", tab_entries).single_selection(true));
                    }
                    sections.push(MenuButtonItem::section("Actions", mobile_terminal_action_items(shells)));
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
                    move || SharedString::from(format!("Shell: {}", active_title())),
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

    let tabs = scroll().horizontal().flex_1().min_w(px(0.0)).label("Shells").child(
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .child(dynamic(move || {
                let host = active_host.get();
                untracked(|| {
                    let shells = host.shells();
                    let heads = move || shells.heads();
                    let titles = computed(move || resolved_titles(shells));
                    let shown = move || shells.shown_tab();
                    base_tabs()
                        .orientation(Some(Axis::Horizontal))
                        .accessibility_label("Shells")
                        .indicator_style(|s| {
                            s.top(px(0.0)).bottom(px(0.0)).rounded(|| corner(Corner::Small)).bg(|| theme().muted)
                        })
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(each(
                            heads,
                            |head: &TabHead| head.first,
                            move |head, _| tab(shells, head, shown, titles),
                        ))
                        .into_element()
                })
            }))
            .child(
                small_icon_button(
                    Icon::Plus,
                    crate::ui::action_tooltip(|| "New shell".into(), crate::keybindings::ActionId::TerminalNewTab),
                )
                .on_press(move || active_host.get_untracked().shells().new_tab(start()))
                .nav_focus_scoped(NavZone::Stage, 0, 300, false, move || {
                    active_host.get_untracked().shells().new_tab(start());
                    true
                }),
            ),
    );
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .child(machine_picker(desk, active_host, on_pick))
        .child(tabs)
}

fn tools_bar(desk: Desk, active_host: Memo<Host>, visit: Rc<dyn Fn(&SessionId)>) -> impl IntoElement {
    let start = move || {
        let host = active_host.get_untracked();
        if host == desk.current() { host.shell_start() } else { Start::default() }
    };
    if !is_desktop() {
        let more_menu = dynamic(move || {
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
                    || "Terminal actions".into(),
                    move || vec![MenuButtonItem::section("Terminal", mobile_terminal_action_items(shells))],
                    move |picked| handle_mobile_terminal_action(shells, start(), picked),
                    trigger,
                )
                .test_id("terminal-more-actions")
                .into_element()
            })
        });
        let tablet_add = when(panes, move || {
            sized_icon_button(Icon::Plus, 18.0, 36.0, 4.0, || "New shell".into())
                .test_id("terminal-tab-add")
                .on_press(move || active_host.get_untracked().shells().new_tab(start()))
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

    view()
        .flex_row()
        .items_center()
        .gap_1()
        .child(dynamic(move || {
            let host = active_host.get();
            let visit = visit.clone();
            untracked(|| elsewhere(host, visit).into_element())
        }))
        .child(
            small_icon_button(
                Icon::SideBySide,
                crate::ui::action_tooltip(|| "Split right".into(), crate::keybindings::ActionId::StageSplitTerminal),
            )
            .on_press(move || active_host.get_untracked().shells().split(Across::Right, start()))
            .nav_focus_scoped(NavZone::Stage, 0, 500, false, move || {
                active_host.get_untracked().shells().split(Across::Right, start());
                true
            }),
        )
        .child(
            small_icon_button(
                Icon::Stacked,
                crate::ui::action_tooltip(|| "Split down".into(), crate::keybindings::ActionId::StageSplitTerminalDown),
            )
            .on_press(move || active_host.get_untracked().shells().split(Across::Down, start()))
            .nav_focus_scoped(NavZone::Stage, 0, 520, false, move || {
                active_host.get_untracked().shells().split(Across::Down, start());
                true
            }),
        )
}

/// Returns the safe `http://` or `https://` URL covering byte `offset` in a terminal row,
/// stripping trailing sentence punctuation and unbalanced closing brackets.
pub(crate) fn terminal_url_at(line: &str, offset: usize) -> Option<&str> {
    let range = nsh_base::terminal_url_range(line, offset)?;
    let url = &line[range];
    crate::ui::is_safe_http_url(url).then_some(url)
}

/// Opens the URL under a terminal Command-click (or Ctrl-click on Windows/Linux) in the OS browser.
pub(crate) fn open_command_click(event: &TerminalEvent) {
    if let TerminalEvent::CommandClick(line, offset) = event
        && let Some(url) = terminal_url_at(line, *offset as usize)
    {
        drop(open_url(url.to_owned()));
    }
}

/// A pane's terminal as it is drawn: the same while its shell starts, to be measured, and once it
/// shows the shell, so that the shell starts at the size it is shown at. It answers nothing the shell
/// asks of its terminal: the host does, once, whichever devices show the shell.
fn screen() -> nsh_base::TerminalElement {
    nsh_base::terminal()
        .answers(false)
        .scrollback(5000)
        .font_size(px(13.0))
        .line_height(px(17.0))
        .cursor_class("bg-foreground/60")
        .accessibility_label("Terminal")
        .flex_1()
        .px_2()
        .py_1()
}

/// The size a terminal took, in the cells a shell is told of.
fn cells_of(event: &TerminalEvent) -> Option<Cells> {
    let TerminalEvent::Resize(cols, rows) = event else { return None };
    Some(Cells { cols: (*cols).min(u16::MAX as u32) as u16, rows: (*rows).min(u16::MAX as u32) as u16 })
}

/// A pane waiting for its shell: an empty terminal, whose size the shell is asked for at
/// ([`Shells::measured`]), under a word that it is starting.
fn waiting_view(shells: Shells, slot: ReadSignal<Slot>) -> impl IntoElement {
    let pane = slot.get_untracked().pane;
    let starting = view()
        .absolute()
        .inset(px(0.0))
        .items_center()
        .justify_center()
        .pointer_events(PointerEvents::None)
        .child(label("Starting a shell\u{2026}", Type::Meta).text_color(|| theme().muted_foreground));
    let measured = screen().on_resize(move |event: &TerminalEvent| {
        if let Some(size) = cells_of(event) {
            shells.measured(pane, size);
        }
    });
    view().flex_1().relative().child(measured).child(starting)
}

/// Normalizes selected terminal lines into quoted text: trims trailing cell padding per line,
/// drops leading and trailing blank lines, and trims a single-line selection while keeping
/// multi-line indentation intact.
fn terminal_quote_text(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().map(str::trim_end).collect();
    let Some(first) = lines.iter().position(|line| !line.is_empty()) else {
        return String::new();
    };
    let last = lines.iter().rposition(|line| !line.is_empty()).unwrap_or(first);
    if first == last { lines[first].trim().to_owned() } else { lines[first..=last].join("\n") }
}

fn shell_view(
    stage: Stage,
    shells: Shells,
    id: TerminalId,
    slot: ReadSignal<Slot>,
    autofocus_allowed: Signal<bool>,
    modifiers: Signal<keys::Modifiers>,
    on_quote: Rc<dyn Fn(Quote)>,
) -> impl IntoElement {
    let view_of = component_ref::<nsh_base::Terminal>();
    shells.mounted(&id, view_of);
    let alive = std::rc::Rc::new(std::cell::Cell::new(true));
    let gone = id.clone();
    let ended = alive.clone();
    cleanup(move || {
        ended.set(false);
        shells.unmounted(&gone);
    });
    let wants_focus = {
        let alive = alive.clone();
        move || {
            if !alive.get() || !autofocus_allowed.get_untracked() {
                return false;
            }
            let slot = slot.get_untracked();
            slot.focused
                && slot.shown
                && untracked(|| shells.is_visible() && stage.is_surface_visible(&SurfaceId::terminal()))
        }
    };
    let focus = move || {
        if let Some(api) = view_of.api::<nsh_base::TerminalApi>() {
            api.focus();
        }
    };
    let focus_later = {
        let wants_focus = wants_focus.clone();
        move || {
            if wants_focus() {
                focus();
            }
        }
    };
    let active_pane = computed(move || {
        let slot = slot.get();
        slot.focused && slot.shown
    });
    effect(move || {
        let focused = active_pane.get();
        let open = shells.is_visible();
        let _ = shells.focus_tick();
        if focused
            && open
            && autofocus_allowed.get_untracked()
            && untracked(|| stage.is_surface_visible(&SurfaceId::terminal()))
        {
            untracked(focus);
            // When the terminal window or tab was hidden (`display: none`), its unhide style
            // update can commit after this effect; focusing again on the next tick runs once the
            // native view is visible and can accept first responder.
            let focus_later = focus_later.clone();
            set_timeout(std::time::Duration::ZERO, focus_later);
        }
    });
    let selected = signal(String::new());
    let quote_selection = move || {
        let text = selected.with_untracked(|raw| terminal_quote_text(raw));
        if !text.is_empty() {
            on_quote(Quote::from(text.as_str()));
        }
    };
    let selection_menu = move || {
        if selected.with(|raw| !terminal_quote_text(raw).is_empty()) {
            vec![MenuItem::new("Quote").on_select(quote_selection.clone())]
        } else {
            Vec::new()
        }
    };
    let (typing, sizing) = (id.clone(), id.clone());
    let first_size = std::cell::Cell::new(true);
    let flush_id = id;
    effect(move || {
        if !stage.is_resizing() && !shells.is_resizing() {
            shells.flush_deferred_resize(&flush_id);
        }
    });
    view()
        .flex_1()
        .min_h(px(0.0))
        .selectable(true)
        .selection_menu(selection_menu)
        .on_text_selection_change(move |event: &TextSelectionEvent| {
            selected.set(event.text.clone());
        })
        .child(
            screen()
                .component_ref(&view_of)
                .leaves_on_escape(true)
                .on_escape(move || stage.close_surface(&SurfaceId::terminal()))
                .on_data(move |data: &SharedString| {
                    if !slot.get_untracked().shown || !untracked(|| shells.is_visible()) {
                        return;
                    }
                    if shells.shell(&typing).is_some_and(|shell| shell.agent) {
                        return;
                    }
                    let armed = modifiers.get_untracked();
                    if !armed.is_empty() {
                        let data = keys::apply_modifiers(data, armed);
                        modifiers.set(keys::Modifiers::default());
                        shells.typed(&typing, &data);
                        shells.clear_input(&typing);
                    } else {
                        shells.typed(&typing, data);
                    }
                })
                .on_command_click(open_command_click)
                .on_resize(move |event: &TerminalEvent| {
                    if let Some(size) = cells_of(event) {
                        let is_first = first_size.replace(false);
                        let defer = !is_first && (stage.is_resizing_untracked() || shells.is_resizing_untracked());
                        shells.sized_maybe_deferred(&sizing, size, defer);
                        if is_first && wants_focus() {
                            focus();
                        }
                    }
                }),
        )
}

#[allow(clippy::too_many_arguments)]
fn pane(
    stage: Stage,
    shells: Shells,
    slot: ReadSignal<Slot>,
    draft_geometry: Memo<Option<DraftGeometry>>,
    room: Signal<Size<Points>>,
    autofocus_allowed: Signal<bool>,
    modifiers: Signal<keys::Modifiers>,
    on_quote: Rc<dyn Fn(Quote)>,
) -> impl IntoElement {
    let pane_id = slot.get_untracked().pane;
    let rect_memo = computed(move || {
        draft_geometry
            .with(|d| d.as_ref().and_then(|g| g.rects.get(&pane_id).copied()))
            .unwrap_or_else(|| slot.with(|s| s.rect))
    });
    let rect = move || rect_memo.get();
    let is_split_memo = computed(move || slot.with(|s| s.split));
    let is_split = move || is_split_memo.get();
    let is_zoomed_memo = computed(move || slot.with(|s| s.zoomed));
    let is_zoomed = move || is_zoomed_memo.get();
    let framed = move || is_split() && !is_zoomed();
    let focused_memo = computed(move || slot.with(|s| s.focused));
    let focused = move || focused_memo.get();
    let tab_delta = move || -> Option<isize> {
        let s = slot.get();
        if s.shown {
            return Some(0);
        }
        if !is_desktop() && room.with(|r| r.width.0 > 0.0) && s.visible_in_tab {
            let cur = shells.shown_tab();
            if s.tab + 1 == cur {
                return Some(-1);
            }
            if s.tab == cur + 1 {
                return Some(1);
            }
        }
        None
    };
    let placed_explicitly = move || framed() || tab_delta().is_some_and(|d| d != 0);
    let can_act = computed(move || {
        let slot = slot.get();
        let agent = slot.shell.as_ref().and_then(|id| shells.shell(id)).is_some_and(|shell| shell.agent);
        !agent && slot.split
    });
    let can_act = move || can_act.get();
    let shell = computed(move || slot.get().shell);
    let body_ref = element_ref();
    body_ref.on_focus_in(move || {
        let s = slot.get_untracked();
        if s.shown && !s.focused {
            autofocus_allowed.set(true);
            shells.focus(s.pane);
        }
    });
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let inset = move || if framed() { GUTTER / 2.0 } else { 0.0 };
    view()
        .group()
        .absolute()
        .left(move || {
            if placed_explicitly() {
                let page_x = tab_delta().unwrap_or(0) as f32 * pager_page_stride(width());
                Length::from(px(page_x + rect().x * width() + inset()))
            } else {
                Length::from(px(0.0))
            }
        })
        .top(
            move || {
                if placed_explicitly() {
                    Length::from(px(rect().y * height() + inset()))
                } else {
                    Length::from(px(0.0))
                }
            },
        )
        .right(move || if placed_explicitly() { auto() } else { Length::from(px(0.0)) })
        .bottom(move || if placed_explicitly() { auto() } else { Length::from(px(0.0)) })
        .w(
            move || {
                if placed_explicitly() {
                    Length::from(px((rect().w * width() - inset() * 2.0).max(0.0)))
                } else {
                    auto()
                }
            },
        )
        .h(
            move || {
                if placed_explicitly() {
                    Length::from(px((rect().h * height() - inset() * 2.0).max(0.0)))
                } else {
                    auto()
                }
            },
        )
        .overflow_hidden()
        .bg(|| theme().background)
        .style_when(move || tab_delta().is_none(), |s| s.hidden())
        .style_when(move || tab_delta().is_some_and(|d| d != 0), |s| s.pointer_events(PointerEvents::None))
        .accessibility_elements_hidden(move || tab_delta().is_some_and(|d| d != 0))
        .style_when(framed, |s| s.rounded(|| corner(Corner::Medium)).border_1())
        .style_when(move || framed() && focused(), |s| s.border_color(|| theme().foreground.opacity(0.22)))
        .style_when(move || framed() && !focused(), |s| s.border_color(|| theme().border.opacity(0.7)))
        .on_mouse_up(move |_: &MouseEvent| {
            autofocus_allowed.set(true);
            shells.focus(slot.get_untracked().pane);
        })
        .child(view().element_ref(&body_ref).flex_1().min_w(px(0.0)).min_h(px(0.0)).child(dynamic(move || {
            match shell.get() {
                Some(id) => {
                    let on_quote = on_quote.clone();
                    untracked(|| {
                        shell_view(stage, shells, id, slot, autofocus_allowed, modifiers, on_quote).into_element()
                    })
                }
                None => untracked(|| waiting_view(shells, slot).into_element()),
            }
        })))
        .child(when(can_act, move || {
            let zoom_button = move || {
                dynamic(move || {
                    let zoomed = is_zoomed();
                    let glyph = if zoomed { Icon::Shrink } else { Icon::Expand };
                    let tip = if zoomed { "Restore split" } else { "Zoom this pane" };
                    small_icon_button(glyph, move || tip.into())
                        .size(px(20.0))
                        .on_press(move || shells.toggle_zoom(slot.get_untracked().pane))
                        .nav_focus_in_scope_when(
                            2,
                            10,
                            false,
                            move || focused() && slot.with(|s| s.shown),
                            move || {
                                shells.toggle_zoom(slot.get_untracked().pane);
                                true
                            },
                        )
                        .into_element()
                })
            };
            view()
                .absolute()
                .top(px(6.0))
                .right(px(6.0))
                .flex_row()
                .items_center()
                .gap_0p5()
                .p_0p5()
                .rounded(|| corner(Corner::Small))
                .bg(|| theme().card.opacity(0.9))
                .border_1()
                .border_color(|| theme().border)
                .style_when(
                    move || !focused(),
                    |s| {
                        s.opacity(0.0)
                            .pointer_events(PointerEvents::None)
                            .group_hover(|s| s.opacity(1.0).pointer_events(PointerEvents::Auto))
                    },
                )
                .child(when(is_split, zoom_button))
                .child(
                    small_icon_button(Icon::Close, || "Close this pane".into())
                        .size(px(20.0))
                        .on_press(move || shells.close_pane(slot.get_untracked().pane))
                        .nav_focus_in_scope_when(
                            2,
                            20,
                            false,
                            move || focused() && slot.with(|s| s.shown),
                            move || {
                                shells.close_pane(slot.get_untracked().pane);
                                true
                            },
                        ),
                )
        }))
}

fn dragged(
    view: View,
    shells: Shells,
    from: impl Fn() + 'static,
    by: impl Fn(Point<Points>) + 'static,
    on_end: impl Fn() + 'static,
) -> View {
    let held = Rc::new(Cell::new(false));
    let held_grant = held.clone();
    let held_release = held.clone();
    let held_terminate = held.clone();
    let on_end = Rc::new(on_end);
    let end_release = on_end.clone();
    let end_terminate = on_end.clone();
    cleanup(move || {
        if held.replace(false) {
            on_end();
            shells.end_resize();
        }
    });
    view.claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            if !held_grant.replace(true) {
                shells.begin_resize();
            }
            from();
        })
        .on_responder_move(move |event: &ResponderEvent| by(event.gesture.delta))
        .on_responder_release(move |_: &ResponderEvent| {
            if held_release.replace(false) {
                end_release();
                shells.end_resize();
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            if held_terminate.replace(false) {
                end_terminate();
                shells.end_resize();
            }
        })
}

fn grip(
    shells: Shells,
    divider: ReadSignal<Divider>,
    split_draft: Signal<Option<(Vec<bool>, f32)>>,
    draft_geometry: Memo<Option<DraftGeometry>>,
    room: Signal<Size<Points>>,
) -> impl IntoElement {
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let div_path = divider.get_untracked().path;
    let current_divider = computed(move || {
        draft_geometry
            .with(|d| d.as_ref().and_then(|g| g.dividers.get(&div_path).cloned()))
            .unwrap_or_else(|| divider.get())
    });
    let place = move || {
        let Divider { across, within, at, .. } = current_divider.get();
        match across {
            Across::Right => {
                ((within.x + within.w * at) * width() - GRIP / 2.0, within.y * height(), GRIP, within.h * height())
            }
            Across::Down => {
                (within.x * width(), (within.y + within.h * at) * height() - GRIP / 2.0, within.w * width(), GRIP)
            }
        }
    };
    let began = signal(None::<Divider>);
    let line = view()
        .absolute()
        .left(move || px(place().0))
        .top(move || px(place().1))
        .w(move || px(place().2))
        .h(move || px(place().3))
        .style_with(move |s| match current_divider.get().across {
            Across::Right => s.cursor(Cursor::ColResize),
            Across::Down => s.cursor(Cursor::RowResize),
        });
    dragged(
        line,
        shells,
        move || began.set(Some(current_divider.get_untracked())),
        move |moved| {
            let Some(Divider { path, across, within, at }) = began.get_untracked() else { return };
            let (width, height) = untracked(|| (width(), height()));
            let share = match across {
                Across::Right => moved.x.0 / (within.w * width).max(1.0),
                Across::Down => moved.y.0 / (within.h * height).max(1.0),
            };
            let next = clamp_split_share(at + share);
            let unchanged = split_draft
                .with_untracked(|cur| cur.as_ref().is_some_and(|(p, r)| *p == path && (*r - next).abs() < 1e-4));
            if !unchanged {
                split_draft.set(Some((path, next)));
            }
        },
        move || {
            let pending = untracked(|| split_draft.try_get()).flatten();
            if let Some((path, at)) = pending {
                batch(|| {
                    shells.resize_split(&path, at);
                    let _ = split_draft.try_set(None);
                });
            }
        },
    )
}

fn dock_tabs_for(shells: Shells, titles: Memo<Vec<SharedString>>) -> Vec<TerminalDockTab> {
    let heads = shells.heads();
    let all_titles = titles.get();
    heads
        .into_iter()
        .enumerate()
        .map(|(i, head)| {
            let title = all_titles.get(i).cloned().unwrap_or_else(|| format!("Shell {}", i + 1).into());
            let split_rects = head
                .split_rects
                .into_iter()
                .map(|(rect, focused)| TerminalMiniPane { x: rect.x, y: rect.y, w: rect.w, h: rect.h, focused })
                .collect();
            let status_dot = head
                .shell
                .as_ref()
                .and_then(|id| shells.shell(id))
                .and_then(|s| program_status_dot(s.program_status.as_ref()));
            TerminalDockTab {
                key: SharedString::from(head.first.tag()),
                title,
                icon: if head.pinned { Icon::Agent } else { Icon::Terminal },
                status_dot,
                pinned: head.pinned,
                panes: head.panes,
                split_rects,
                test_id: Some(SharedString::from(format!("terminal-dock-tab-{i}"))),
            }
        })
        .collect()
}

fn body(
    desk: Desk,
    host: Host,
    stage: Stage,
    shells: Shells,
    start: impl Fn() -> Start + Copy + 'static,
    on_quote: Rc<dyn Fn(Quote)>,
) -> impl IntoElement {
    let room = signal(Size { width: Points(0.0), height: Points(0.0) });
    let shared_keys = keys::TerminalKeys::current();
    let modifiers = shared_keys.map_or_else(|| signal(keys::Modifiers::default()), keys::TerminalKeys::modifiers);
    let drag_x = animated_value(0.0);
    let has_prev = animated_value(0.0);
    let has_next = animated_value(0.0);
    let translate_x = pager_edge_translate_x(&drag_x, &has_prev, &has_next);
    let settling = signal(false);
    let preview_tab = signal(Option::<usize>::None);
    let minimap = MinimapPulse::new();
    let pan_started = Rc::new(Cell::new(false));

    let titles = computed(move || resolved_titles(shells));
    let dock_tabs = computed(move || dock_tabs_for(shells, titles));
    if !is_desktop() {
        effect(move || {
            let count = shells.heads().len();
            let shown = shells.shown_tab();
            has_prev.set(if shown > 0 { 1.0 } else { 0.0 });
            has_next.set(if shown + 1 < count { 1.0 } else { 0.0 });
        });
        let prev_tabs = Cell::new(Option::<(usize, usize)>::None);
        let pulse_map = minimap;
        effect(move || {
            let count = shells.heads().len();
            let shown = shells.shown_tab();
            let prev = prev_tabs.replace(Some((count, shown)));
            if prev.is_some() && prev != Some((count, shown)) && count > 1 && untracked(|| shells.is_visible()) {
                pulse_map.pulse();
            }
        });
    }

    let panes_ref = element_ref();
    let panes_focused = signal(false);
    let autofocus_allowed = signal(true);
    panes_ref.on_focus_in(move || {
        panes_focused.set(true);
        autofocus_allowed.set(true);
    });
    panes_ref.on_focus_out(move || panes_focused.set(false));
    {
        let last_tick = Cell::new(untracked(|| shells.focus_tick()));
        let was_visible = Cell::new(untracked(|| shells.is_visible()));
        effect(move || {
            let tick = shells.focus_tick();
            let visible = shells.is_visible();
            let tick_bumped = last_tick.replace(tick) != tick;
            let reopened = !was_visible.replace(visible) && visible;
            if tick_bumped || reopened {
                autofocus_allowed.set(true);
            }
        });
    }

    let split_draft = signal(Option::<(Vec<bool>, f32)>::None);
    let draft_geometry = computed(move || {
        let (path, at) = split_draft.get()?;
        Some(shells.draft_geometry(&path, at))
    });
    let slots = move || shells.slots();
    let dividers = move || shells.dividers();
    let has_gutter = move || !dividers().is_empty() || (!is_desktop() && shells.heads().len() > 1);
    let panes_stage = view()
        .absolute()
        .inset(px(0.0))
        .bind_translate_x(&translate_x)
        .child(each(
            slots,
            |slot: &Slot| slot.pane,
            move |slot, _| {
                pane(stage, shells, slot, draft_geometry, room, autofocus_allowed, modifiers, on_quote.clone())
            },
        ))
        .child(each(
            dividers,
            |divider: &Divider| divider.path.clone(),
            move |divider, _| grip(shells, divider, split_draft, draft_geometry, room),
        ));

    let hud_minimap = minimap;
    let minimap_overlay = (!is_desktop()).then(move || {
        let hud_vis = hud_minimap;
        let top_offset = move || {
            if dock_tabs.with(|tabs| tabs.iter().any(|t| t.split_rects.len() > 1)) { 40.0 } else { 10.0 }
        };
        terminal_minimap_hud_at(
            move || dock_tabs.get(),
            move || preview_tab.get().unwrap_or_else(|| shells.shown_tab()),
            move || hud_vis.is_visible(),
            top_offset,
            10.0,
        )
    });

    let bound_target_id = (!is_desktop()).then_some(shared_keys).flatten().map(|hub| {
        hub.bind(
            panes_ref,
            keys::TerminalKeyTarget::new(
                move || {
                    let shown = shells.shown_tab();
                    let tab = titles.with(|all| all.get(shown).cloned()).unwrap_or_else(|| "Terminal".into());
                    if desk.several() {
                        SharedString::from(format!("{} \u{00b7} {tab}", host.computer_name()))
                    } else {
                        tab
                    }
                },
                move |bytes| shells.send_to_focused(bytes),
                move || shells.focused_application_cursor(),
                move || !shells.focused_is_agent() && shells.is_visible(),
            ),
        )
    });

    effect(move || {
        let _ = shells.focused_pane();
        let _ = shells.is_visible();
        if let (Some(hub), Some(id)) = (shared_keys, bound_target_id) {
            hub.clear_modifiers_if_active(id);
        } else if shared_keys.is_none() {
            modifiers.set(keys::Modifiers::default());
        }
    });

    let panes_area = view()
        .element_ref(&panes_ref)
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .overflow_hidden()
        .style_when(has_gutter, |s| s.bg(|| theme().muted.opacity(0.45)))
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .child(panes_stage)
        .child(minimap_overlay);

    let panes_area = if !is_desktop() {
        let start_map = minimap;
        let end_map = minimap;
        let pan_started_on_start = pan_started.clone();
        let pan_started_on_end = pan_started;
        panes_area
            .test_id("terminal-pager")
            .pan_values(Some(&drag_x), None)
            .pan_activation(PanActivation::default().active_offset_x(px(18.0)).fail_offset_y(px(12.0)))
            .pan_enabled(move || !settling.get() && shells.heads().len() > 1)
            .on_pan_start(move |event: &PanEvent| {
                // Leave the leading edge to Stage's native back-swipe gesture.
                if event.origin.x.0 <= 24.0 || settling.get_untracked() {
                    pan_started_on_start.set(false);
                    return;
                }
                pan_started_on_start.set(true);
                start_map.set_dragging(true);
            })
            .on_pan_end(move |event: &PanEvent| {
                let was_started = pan_started_on_end.replace(false);
                if settling.get_untracked() {
                    return;
                }
                if !was_started {
                    drag_x.set(0.0);
                    preview_tab.set(None);
                    return;
                }
                let dx = event.value_x.unwrap_or(event.translation.x.0);
                let width = room.get_untracked().width.0.max(240.0);
                let stride = pager_page_stride(width);
                let shown = shells.shown_tab();
                let count = shells.heads().len();
                let target = if event.origin.x.0 <= 24.0 {
                    None
                } else if dx < 0.0
                    && shown + 1 < count
                    && swipe_committed(event.cancelled, -dx, -event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
                {
                    Some((shown + 1, -stride))
                } else if dx > 0.0
                    && shown > 0
                    && swipe_committed(event.cancelled, dx, event.velocity_x, width, SwipeRule::HORIZONTAL_TAB)
                {
                    Some((shown - 1, stride))
                } else {
                    None
                };

                if let Some((next_tab, dest_x)) = target {
                    preview_tab.set(Some(next_tab));
                    if reduce_motion() || (dest_x - dx).abs() <= 1.0 {
                        let keep_focus = panes_focused.get_untracked();
                        batch(|| {
                            autofocus_allowed.set(keep_focus);
                            shells.show_tab_with_focus(next_tab, keep_focus);
                            drag_x.set(0.0);
                            preview_tab.set(None);
                            end_map.set_dragging(false);
                        });
                    } else {
                        settling.set(true);
                        let velocity = event.velocity_x;
                        let settle_map = end_map;
                        spawn(async move {
                            let _ = drag_x.spring(dest_x, pager_spring(velocity)).await;
                            let keep_focus = panes_focused.get_untracked();
                            let still_same = untracked(|| shells.shown_tab() == shown);
                            batch(|| {
                                if still_same {
                                    autofocus_allowed.set(keep_focus);
                                    shells.show_tab_with_focus(next_tab, keep_focus);
                                }
                                drag_x.set(0.0);
                                settling.set(false);
                                preview_tab.set(None);
                                settle_map.set_dragging(false);
                            });
                        });
                    }
                } else if reduce_motion() || dx.abs() <= 1.0 {
                    drag_x.set(0.0);
                    preview_tab.set(None);
                    end_map.set_dragging(false);
                } else {
                    settling.set(true);
                    let overscrolled = (dx > 0.0 && shown == 0) || (dx < 0.0 && shown + 1 >= count);
                    if overscrolled && dx.abs() > PAGER_EDGE_CLAMP {
                        drag_x.set(dx.clamp(-PAGER_EDGE_CLAMP, PAGER_EDGE_CLAMP));
                    }
                    let velocity = event.velocity_x;
                    spawn(async move {
                        let _ = drag_x.spring(0.0, swipe_spring(velocity)).await;
                        settling.set(false);
                        preview_tab.set(None);
                        end_map.set_dragging(false);
                    });
                }
            })
    } else {
        panes_area
    };

    let mobile_dock = (!is_desktop()).then(move || {
        let peek_map = stored(minimap);
        let on_select = move |index| {
            let keep_focus = panes_focused.get_untracked();
            batch(|| {
                autofocus_allowed.set(keep_focus);
                shells.show_tab_with_focus(index, keep_focus);
            });
        };
        let on_active = move |_| peek_map.with(|m| m.pulse());
        let on_add = move || shells.new_tab(start());
        // On multi-pane tablet layouts (`panes()`), `+` lives in the Stage terminal header so the
        // bottom stays clean with 1 tab; show only the tab switcher pill when 2+ tabs exist and
        // the software keyboard is closed. On phone, keep the `+` / tab dock visible above the key
        // bar both while typing and when the keyboard is dismissed, matching Rex mobile.
        dynamic(move || {
            if panes() {
                let multiple = dock_tabs.with(Vec::len) > 1;
                let typing = keys::soft_keyboard_visible();
                (multiple && !typing).then(|| {
                    terminal_tab_switcher(
                        move || dock_tabs.get(),
                        move || shells.shown_tab(),
                        "Shells",
                        on_select,
                        on_active,
                    )
                })
            } else {
                Some(terminal_tab_dock(
                    move || dock_tabs.get(),
                    move || shells.shown_tab(),
                    || false,
                    "Shells",
                    "New shell",
                    "terminal-tab-add",
                    on_select,
                    on_active,
                    on_add,
                ))
            }
        })
    });
    let mobile_keys = (!is_desktop() && shared_keys.is_none())
        .then(|| when(move || !shells.focused_is_agent(), move || keys::bar(shells, modifiers)));
    view().flex_1().min_h(px(0.0)).child(panes_area).child(mobile_dock).child(mobile_keys)
}

/// Terminal registered as a built-in [`Surface`] inside the Right Stage.
pub(crate) struct TerminalSurface {
    desk: Desk,
    active_host: Memo<Host>,
    on_pick: Rc<dyn Fn(Host)>,
    visit: Rc<dyn Fn(&SessionId)>,
    on_quote: Rc<dyn Fn(Quote)>,
}

impl TerminalSurface {
    pub(crate) fn new(
        desk: Desk,
        active_host: Memo<Host>,
        on_pick: impl Fn(Host) + 'static,
        visit: impl Fn(&SessionId) + 'static,
        on_quote: impl Fn(Quote) + 'static,
    ) -> Self {
        Self { desk, active_host, on_pick: Rc::new(on_pick), visit: Rc::new(visit), on_quote: Rc::new(on_quote) }
    }
}

impl Surface for TerminalSurface {
    fn spec(&self) -> SurfaceSpec {
        let active_host = self.active_host;
        SurfaceSpec {
            id: SurfaceId::terminal(),
            scope: SurfaceScope::Host,
            title: computed(|| SharedString::from("Terminal")),
            close_label: computed(|| SharedString::from("Hide the terminal")),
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

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        Some(leading_bar(self.desk, self.active_host, self.on_pick.clone()).into_element())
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
                            move || body(desk, host, ctx.stage, host.shells(), start, on_quote),
                        ))
                },
            ))
            .into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(folder: &str, ended: Option<u32>) -> Shell {
        Shell {
            id: TerminalId("t1".into()),
            title: "zsh".into(),
            folder: folder.into(),
            session: None,
            ended,
            cols: 80,
            rows: 24,
            agent: false,
            command: None,
            dev_server: None,
            program_status: None,
        }
    }

    #[test]
    fn a_tab_is_named_by_its_folder_and_says_how_many_panes_more_and_when_it_ended() {
        assert_eq!(tab_title(Some(&shell("/Users/ada/storefront/", None)), 1), "storefront");
        assert_eq!(tab_title(Some(&shell(r"C:\Users\ada\receipts", None)), 3), "receipts +2");
        assert_eq!(tab_title(Some(&shell("/Users/ada/notes", Some(0))), 1), "notes (ended)");
        assert_eq!(tab_title(None, 1), "Starting\u{2026}");
        let agent = Shell { agent: true, title: "Agent".into(), ..shell("/Users/ada/storefront", None) };
        assert_eq!(tab_title(Some(&agent), 1), "Agent \u{b7} storefront");
        let run = |command: &str, ended| Shell { command: Some(command.into()), ..shell("/Users/ada/notes", ended) };
        assert_eq!(tab_title(Some(&run("rm -rf /tmp/old", Some(0))), 1), "rm -rf /tmp/old (ended)");
        let long = run("cargo test --workspace --all-features", None);
        assert_eq!(tab_title(Some(&long), 1), "cargo test --workspace --al\u{2026}");
        assert_eq!(tab_title(Some(&run("cd app\nnpm test", None)), 1), "cd app\u{2026}");
        let dev = Shell {
            dev_server: Some(alton_proto::DevServer { name: Some("web".into()), port: Some(5173), url: None }),
            command: Some("npm run dev".into()),
            ..shell("/Users/ada/storefront", None)
        };
        assert_eq!(tab_title(Some(&dev), 1), "web \u{b7} :5173");
    }

    #[test]
    fn multiple_tabs_in_the_same_folder_get_distinct_labels_while_custom_labels_stick() {
        let entries = vec![
            (None, "Alton".into(), 1, false),
            (None, "Alton".into(), 2, false),
            (Some("Server".into()), "Alton".into(), 1, false),
            (None, "Leaflet".into(), 1, true),
        ];
        assert_eq!(disambiguate_titles(&entries), vec!["Alton 1", "Alton 2 +1", "Server", "Leaflet (ended)"]);
    }

    #[test]
    fn surface_badge_reflects_highest_osc7501_program_status() {
        let with_status = |state: Option<&str>| Shell {
            program_status: state.map(|s| ProgramStatus { state: s.into(), kind: None, detail: None }),
            ..shell("/Users/ada/Alton", None)
        };
        assert_eq!(surface_badge_for(&[]), None);
        assert_eq!(surface_badge_for(&[with_status(None)]), Some(SurfaceBadge::Count(1)));
        assert_eq!(surface_badge_for(&[with_status(Some("done"))]), Some(SurfaceBadge::Count(1)));
        assert_eq!(surface_badge_for(&[with_status(None), with_status(Some("working"))]), Some(SurfaceBadge::Live));
        assert_eq!(
            surface_badge_for(&[with_status(Some("working")), with_status(Some("error"))]),
            Some(SurfaceBadge::Attention)
        );
        assert_eq!(
            surface_badge_for(&[with_status(Some("working")), with_status(Some("blocked"))]),
            Some(SurfaceBadge::Attention)
        );
    }

    #[test]
    fn terminal_quote_text_trims_blank_edges_and_keeps_multiline_indentation() {
        assert_eq!(terminal_quote_text("   \n\t\n  "), "");
        assert_eq!(terminal_quote_text("  error[E0499]  "), "error[E0499]");
        assert_eq!(
            terminal_quote_text("\n  257 |   add_action(\"Open\");   \n      |   ----------   \n\n"),
            "  257 |   add_action(\"Open\");\n      |   ----------"
        );
    }

    #[test]
    fn terminal_screen_command_click_opens_links_on_apple_and_ctrl_click_on_windows()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::{Mutex, OnceLock};

        use nsh_base::TerminalApi;
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        fn hits() -> &'static Mutex<Vec<String>> {
            static HITS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
            HITS.get_or_init(|| Mutex::new(Vec::new()))
        }

        #[component]
        fn TerminalLinkBench() -> impl IntoElement {
            emulators();
            nsh_core::element::desktop::window().id("main").open(true).content(|| {
                let term = component_ref::<nsh_base::Terminal>();
                // Mirrors `shell_view` inside a positioned Stage pane: offset from window origin
                // and wrapped in `.selectable(true)` for selection quoting.
                view().pl(px(120.0)).pt(px(40.0)).w(px(640.0)).h(px(200.0)).child(
                    view().flex_1().min_h(px(0.0)).selectable(true).test_id("shell-link-pane").child(
                        screen()
                            .component_ref(&term)
                            .on_resize(move |_: &TerminalEvent| {
                                let api = term.api::<TerminalApi>().unwrap();
                                api.write_bytes(
                                    b"1. Open this link in your browser\r\n   \x1b[34mhttps://auth.openai.com/codex/device\x1b[0m",
                                );
                            })
                            .on_command_click(move |event: &TerminalEvent| {
                                if let TerminalEvent::CommandClick(line, offset) = event
                                    && let Some(url) = terminal_url_at(line, *offset as usize)
                                {
                                    hits().lock().unwrap().push(url.to_owned());
                                }
                            }),
                    ),
                )
            })
        }

        // macOS: Cmd+hover underlines only the URL; Cmd+click opens it; plain/Ctrl hover & click do not.
        hits().lock().unwrap().clear();
        let mut mac_cfg = EngineConfig::new(Root::of::<TerminalLinkBench>());
        mac_cfg.environment.os = Os::MacOs;
        mac_cfg.viewport = Size::new(Points(800.0), Points(300.0));
        let mut mac = Headless::start(mac_cfg).map_err(|e| e.to_string())?;
        let link = "text:/codex\\/device/";
        let plain = "text:/Open this link/";
        let underline = "id:terminal-link-underline";
        mac.wait_for(link)?;
        mac.hover(link)?;
        assert_eq!(mac.screen().count(underline)?, 0, "plain hover should not underline");
        mac.hold_keys("cmd", true)?;
        mac.hover(link)?;
        assert_eq!(mac.screen().count(underline)?, 1, "Cmd+hover over URL should underline");
        let bar = mac.screen().layout(underline)?.ok_or("missing link underline")?.bounds;
        assert!(bar.size.width.0 > 100.0, "underline should span URL width: {bar:?}");
        assert!((bar.size.height.0 - 1.0).abs() < 0.1, "underline should be 1pt tall: {bar:?}");
        mac.press(link)?;
        mac.hover(plain)?;
        assert_eq!(mac.screen().count(underline)?, 0, "Cmd+hover over plain text should clear underline");
        mac.press(plain)?;
        mac.hover(link)?;
        assert_eq!(mac.screen().count(underline)?, 1);
        mac.hold_keys("cmd", false)?;
        mac.hover(link)?;
        assert_eq!(mac.screen().count(underline)?, 0, "releasing Cmd should clear underline");
        mac.press(link)?;
        mac.hold_keys("ctrl", true)?;
        mac.hover(link)?;
        assert_eq!(mac.screen().count(underline)?, 0, "Ctrl+hover on macOS should not underline");
        mac.press(link)?;
        mac.hold_keys("ctrl", false)?;
        assert_eq!(hits().lock().unwrap().as_slice(), ["https://auth.openai.com/codex/device"]);

        // Windows: Ctrl+hover underlines and Ctrl+click opens the URL; plain hover/click do not.
        hits().lock().unwrap().clear();
        let mut win_cfg = EngineConfig::new(Root::of::<TerminalLinkBench>());
        win_cfg.environment.os = Os::Windows;
        win_cfg.viewport = Size::new(Points(800.0), Points(300.0));
        let mut win = Headless::start(win_cfg).map_err(|e| e.to_string())?;
        win.wait_for(link)?;
        win.hover(link)?;
        assert_eq!(win.screen().count(underline)?, 0);
        win.hold_keys("ctrl", true)?;
        win.hover(link)?;
        assert_eq!(win.screen().count(underline)?, 1, "Ctrl+hover on Windows should underline");
        win.press(link)?;
        win.hold_keys("ctrl", false)?;
        win.hover(link)?;
        assert_eq!(win.screen().count(underline)?, 0, "releasing Ctrl on Windows should clear underline");
        win.press(link)?;
        assert_eq!(hits().lock().unwrap().as_slice(), ["https://auth.openai.com/codex/device"]);
        Ok(())
    }
}
