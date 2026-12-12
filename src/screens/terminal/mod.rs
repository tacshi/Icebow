use std::{collections::HashMap, rc::Rc};

use alton_proto::{Cells, Quote, SessionId, Shell, TerminalId};
use nsh_base::{MenuButtonItem, PopoverEvent, TerminalEvent, input, popover, theme};
use nsh_core::{element::desktop::MenuItem, keymap::When, prelude::*, time::unix_ms};

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
mod ghostty;
pub(crate) mod keys;

use crate::{
    desk::Desk,
    host::Host,
    stage::{Stage, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    terminal::{Across, Divider, Shells, Slot, Start, TabHead, Way},
    ui::{
        BarButton, Corner, Icon, LineField, Type, corner, icon_of, label, small_icon_button, system_menu, tool_button,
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
    if !is_desktop() {
        return;
    }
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
            if !stage.toggle(SurfaceId::terminal()) {
                field.focus();
            }
            true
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
    use crate::keybindings::ActionId;
    crate::ui::bindable(
        ActionId::StageToggleTerminal,
        tool_button(
            Icon::Terminal,
            crate::ui::action_tooltip(move || name(stage, shells), ActionId::StageToggleTerminal),
            move || stage.is_surface_open(&SurfaceId::terminal()),
        )
        .test_id(KEY)
        .on_press(move || {
            if !stage.toggle(SurfaceId::terminal()) && is_desktop() {
                field.focus();
            }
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
    };
    let pinned = move || head.get().pinned;
    let glyph = move || if pinned() { Icon::Agent } else { Icon::Terminal };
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
    crate::ui::pressable()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(HEAD - 8.0))
        .pl_2p5()
        .pr_1()
        .max_w(px(200.0))
        .overflow_hidden()
        .rounded(|| corner(Corner::Small))
        .text_color(move || if selected() { theme().foreground } else { theme().muted_foreground })
        .style_when(selected, |s| s.bg(|| theme().muted))
        .hover(|s| s.text_color(|| theme().foreground))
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
        .style_when(pinned, |s| s.pr_2p5())
        .child(view().flex_shrink_0().child(icon_of(glyph, 12.0)))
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
    let row = move |agent: ReadSignal<Shell>, _| {
        let session = stored(agent.with_untracked(|agent| agent.session.clone()));
        let name = move || agent_name(host, &agent.get());
        let visit = visit_row.clone();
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
                    .child(each(agents, |agent: &Shell| agent.id.clone(), row.clone()))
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
    let row = move |host: ReadSignal<Host>, _| {
        let host = host.get_untracked();
        let chosen = move || active.get() == host;
        let name = move || host.computer_name();
        let here = move || host.connected();
        let state = move || -> SharedString { if here() { SharedString::default() } else { "Away".into() } };
        let on_pick = on_pick_row.clone();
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
                    .child(each(computers, |host: &Host| host.key(), row.clone()))
            }
        };
        let trigger = crate::ui::pressable()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(HEAD - 10.0))
            .px_2()
            .max_w(px(150.0))
            .overflow_hidden()
            .rounded(|| corner(Corner::Small))
            .bg(|| theme().muted.opacity(0.6))
            .text_color(|| theme().foreground)
            .hover(|s| s.bg(|| theme().muted))
            .accessibility_label(move || Some(SharedString::from(format!("Terminal computer: {}", active_name()))))
            .child(view().flex_shrink_0().child(icon_of(|| Icon::Computer, 12.0)))
            .child(label(active_name, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(|| theme().muted_foreground)
                    .child(icon_of(|| Icon::ChevronDown, 11.0)),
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

fn leading_bar(desk: Desk, active_host: Memo<Host>, on_pick: Rc<dyn Fn(Host)>) -> impl IntoElement {
    let start = move || {
        let host = active_host.get_untracked();
        if host == desk.current() { host.shell_start() } else { Start::default() }
    };
    let tool = |glyph: Icon, name: &'static str| small_icon_button(glyph, move || name.into());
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
                    view()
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
                tool(Icon::Plus, "New shell").on_press(move || active_host.get_untracked().shells().new_tab(start())),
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
    let tool = |glyph: Icon, name: &'static str| small_icon_button(glyph, move || name.into());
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
            tool(Icon::SideBySide, "Split right")
                .on_press(move || active_host.get_untracked().shells().split(Across::Right, start())),
        )
        .child(
            tool(Icon::Stacked, "Split down")
                .on_press(move || active_host.get_untracked().shells().split(Across::Down, start())),
        )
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
            if !alive.get() {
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
        if focused && open && untracked(|| stage.is_surface_visible(&SurfaceId::terminal())) {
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
                .on_resize(move |event: &TerminalEvent| {
                    if let Some(size) = cells_of(event) {
                        shells.sized(&sizing, size);
                        if first_size.replace(false) && wants_focus() {
                            focus();
                        }
                    }
                }),
        )
}

fn pane(
    stage: Stage,
    shells: Shells,
    slot: ReadSignal<Slot>,
    room: Signal<Size<Points>>,
    modifiers: Signal<keys::Modifiers>,
    on_quote: Rc<dyn Fn(Quote)>,
) -> impl IntoElement {
    let rect = move || slot.get().rect;
    let is_split = move || slot.get().split;
    let is_zoomed = move || slot.get().zoomed;
    let framed = move || is_split() && !is_zoomed();
    let focused = move || slot.get().focused;
    let can_act = computed(move || {
        let slot = slot.get();
        let agent = slot.shell.as_ref().and_then(|id| shells.shell(id)).is_some_and(|shell| shell.agent);
        !agent && slot.split
    });
    let can_act = move || can_act.get();
    let shell = computed(move || slot.get().shell);
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let inset = move || if framed() { GUTTER / 2.0 } else { 0.0 };
    view()
        .group()
        .absolute()
        .left(move || if framed() { Length::from(px(rect().x * width() + inset())) } else { Length::from(px(0.0)) })
        .top(move || if framed() { Length::from(px(rect().y * height() + inset())) } else { Length::from(px(0.0)) })
        .right(move || if framed() { auto() } else { Length::from(px(0.0)) })
        .bottom(move || if framed() { auto() } else { Length::from(px(0.0)) })
        .w(move || if framed() { Length::from(px((rect().w * width() - inset() * 2.0).max(0.0))) } else { auto() })
        .h(move || if framed() { Length::from(px((rect().h * height() - inset() * 2.0).max(0.0))) } else { auto() })
        .overflow_hidden()
        .bg(|| theme().background)
        .style_when(move || !slot.get().shown, |s| s.hidden())
        .style_when(framed, |s| s.rounded(|| corner(Corner::Medium)).border_1())
        .style_when(move || framed() && focused(), |s| s.border_color(|| theme().foreground.opacity(0.22)))
        .style_when(move || framed() && !focused(), |s| s.border_color(|| theme().border.opacity(0.7)))
        .on_mouse_up(move |_: &MouseEvent| shells.focus(slot.get_untracked().pane))
        .child(dynamic(move || match shell.get() {
            Some(id) => {
                let on_quote = on_quote.clone();
                untracked(|| shell_view(stage, shells, id, slot, modifiers, on_quote).into_element())
            }
            None => untracked(|| waiting_view(shells, slot).into_element()),
        }))
        .child(when(can_act, move || {
            let zoom_button = move || {
                dynamic(move || {
                    let zoomed = is_zoomed();
                    let glyph = if zoomed { Icon::Shrink } else { Icon::Expand };
                    let tip = if zoomed { "Restore split" } else { "Zoom this pane" };
                    small_icon_button(glyph, move || tip.into())
                        .size(px(20.0))
                        .on_press(move || shells.toggle_zoom(slot.get_untracked().pane))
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
                .style_when(move || !focused(), |s| s.opacity(0.0).group_hover(|s| s.opacity(1.0)))
                .child(when(is_split, zoom_button))
                .child(
                    small_icon_button(Icon::Close, || "Close this pane".into())
                        .size(px(20.0))
                        .on_press(move || shells.close_pane(slot.get_untracked().pane)),
                )
        }))
}

fn dragged(view: View, from: impl Fn() + 'static, by: impl Fn(Point<Points>) + 'static) -> View {
    view.claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| from())
        .on_responder_move(move |event: &ResponderEvent| by(event.gesture.delta))
}

fn grip(shells: Shells, divider: ReadSignal<Divider>, room: Signal<Size<Points>>) -> impl IntoElement {
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let place = move || {
        let Divider { across, within, at, .. } = divider.get();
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
        .style_with(move |s| match divider.get().across {
            Across::Right => s.cursor(Cursor::ColResize),
            Across::Down => s.cursor(Cursor::RowResize),
        });
    dragged(
        line,
        move || began.set(Some(divider.get_untracked())),
        move |moved| {
            let Some(Divider { path, across, within, at }) = began.get_untracked() else { return };
            let (width, height) = untracked(|| (width(), height()));
            let share = match across {
                Across::Right => moved.x.0 / (within.w * width).max(1.0),
                Across::Down => moved.y.0 / (within.h * height).max(1.0),
            };
            shells.resize_split(&path, at + share);
        },
    )
}

fn body(stage: Stage, shells: Shells, on_quote: Rc<dyn Fn(Quote)>) -> impl IntoElement {
    let room = signal(Size { width: Points(0.0), height: Points(0.0) });
    let modifiers = signal(keys::Modifiers::default());
    effect(move || {
        let _ = shells.focused_pane();
        let _ = shells.is_visible();
        modifiers.set(keys::Modifiers::default());
    });
    let slots = move || shells.slots();
    let dividers = move || shells.dividers();
    let has_splits = move || !dividers().is_empty();
    let panes_area = view()
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .style_when(has_splits, |s| s.bg(|| theme().muted.opacity(0.45)))
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .child(each(
            slots,
            |slot: &Slot| slot.pane,
            move |slot, _| pane(stage, shells, slot, room, modifiers, on_quote.clone()),
        ))
        .child(each(dividers, |divider: &Divider| divider.path.clone(), move |divider, _| grip(shells, divider, room)));
    let mobile_keys =
        (!is_desktop()).then(|| when(move || !shells.focused_is_agent(), move || keys::bar(shells, modifiers)));
    view().flex_1().min_h(px(0.0)).child(panes_area).child(mobile_keys)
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
                let count = active_host.get().shells().count();
                (count > 0).then_some(SurfaceBadge::Count(count))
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
                    view()
                        .absolute()
                        .inset(px(0.0))
                        .overflow_hidden()
                        .style_when(move || active_host.get() != host, |s| s.hidden())
                        .child(body(ctx.stage, host.shells(), on_quote))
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
    fn terminal_quote_text_trims_blank_edges_and_keeps_multiline_indentation() {
        assert_eq!(terminal_quote_text("   \n\t\n  "), "");
        assert_eq!(terminal_quote_text("  error[E0499]  "), "error[E0499]");
        assert_eq!(
            terminal_quote_text("\n  257 |   add_action(\"Open\");   \n      |   ----------   \n\n"),
            "  257 |   add_action(\"Open\");\n      |   ----------"
        );
    }
}
