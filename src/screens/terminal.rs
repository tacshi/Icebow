use gannet_proto::{Cells, SessionId, Shell, TerminalId};
use nsh_base::{MenuButtonItem, PopoverEvent, TerminalEvent, popover, theme};
use nsh_core::{keymap::When, platform::Os, prelude::*};

#[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
mod ghostty;

use crate::{
    host::Host,
    terminal::{Across, Divider, Rect, Shells, Slot, Start, TabHead, Way},
    ui::{
        BarButton, Corner, Icon, LineField, MARGIN, Type, arriving, away_glyph, compact, corner, foot_icon_button,
        icon_of, label, panels_hang, room_above, room_below, system_menu, tool_button,
    },
};

pub(crate) fn emulators() {
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "windows"))]
    provide_context(ghostty::factory());
}

const WIDEST: f32 = 760.0;
const TALLEST: f32 = 480.0;
const HEAD: f32 = 34.0;
const GRIP: f32 = 6.0;
const NARROWEST: f32 = 320.0;
const LOWEST: f32 = 180.0;
const EDGE: f32 = 6.0;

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

fn tab_title(shell: Option<&Shell>, panes: usize) -> SharedString {
    let named = match shell {
        None => "Starting\u{2026}".to_owned(),
        Some(shell) if shell.agent => format!("{} \u{b7} {}", shell.title, folder_name(&shell.folder)),
        Some(Shell { command: Some(command), .. }) => clipped(command),
        Some(shell) => folder_name(&shell.folder),
    };
    let ended = shell.is_some_and(|shell| shell.ended.is_some());
    match (panes, ended) {
        (1, false) => named.into(),
        (1, true) => format!("{named} (ended)").into(),
        (n, _) => format!("{named} +{}", n - 1).into(),
    }
}

pub(crate) fn toggle_keys(
    shells: impl Fn() -> Shells + Copy + 'static,
    start: impl Fn() -> Start + Copy + 'static,
    field: LineField,
) {
    if !is_desktop() {
        return;
    }
    let first = KeyOptions { over_focused: true.into(), when: When::Always, ..KeyOptions::default() };
    let toggle = move |_: &str| {
        if !shells().toggle(start()) {
            field.focus();
        }
    };
    on_key_with("ctrl+`", first, toggle);
    if os() == Os::MacOs {
        on_key_with("mod+j", first, toggle);
    }
    let open = move || untracked(|| shells().is_open());
    let keys = [("ctrl+shift+left", Way::Left), ("ctrl+shift+right", Way::Right)];
    let more = [("ctrl+shift+up", Way::Up), ("ctrl+shift+down", Way::Down)];
    for (key, way) in keys.into_iter().chain(more) {
        on_key_with(key, first, move |_| {
            if open() {
                shells().go(way);
            }
        });
    }
    let tabs = [("ctrl+pagedown", 1), ("ctrl+pageup", -1)];
    for (key, by) in tabs {
        on_key_with(key, first, move |_| {
            if open() {
                shells().step_tab(by);
            }
        });
    }
    let split = if os() == Os::MacOs { "mod+d" } else { "ctrl+shift+5" };
    on_key_with(split, first, move |_| {
        if open() {
            shells().split(Across::Right, start());
        }
    });
}

/// The terminal's tool: it opens the terminal, and puts it away while it is open.
pub(crate) fn button(shells: Shells, start: impl Fn() -> Start + Copy + 'static, field: LineField) -> impl IntoElement {
    tool_button(Icon::Terminal, move || name(shells), move || shells.is_open()).test_id(KEY).on_press(move || {
        if !shells.toggle(start()) && is_desktop() {
            field.focus();
        }
    })
}

/// The terminal's tool in the system's bar (tablets), for the computer spoken to.
pub(crate) fn bar_button(
    shells: impl Fn() -> Shells + Copy + 'static,
    start: impl Fn() -> Start + Copy + 'static,
) -> BarButton {
    let toggle = move || {
        shells().toggle(start());
    };
    BarButton::new(KEY, Icon::Terminal, "terminal", move || name(shells()), toggle)
        .open_while(move || shells().is_open(), "terminal.fill")
}

const KEY: &str = "terminal-button";

fn name(shells: Shells) -> SharedString {
    match (shells.is_open(), shells.count()) {
        (true, _) | (false, 0) => "Terminal".into(),
        (false, 1) => "Terminal: 1 shell running".into(),
        (false, n) => format!("Terminal: {n} shells running").into(),
    }
}

fn tab(shells: Shells, head: ReadSignal<TabHead>, shown: impl Fn() -> usize + Copy + 'static) -> impl IntoElement {
    let at = move || head.get().at;
    let selected = move || shown() == at();
    let title = move || {
        let head = head.get();
        let shell = head.shell.as_ref().and_then(|id| shells.shell(id));
        tab_title(shell.as_ref(), head.panes)
    };
    let close = move || {
        foot_icon_button(Icon::Close, || "Close this tab".into())
            .size(px(20.0))
            .on_press(move || shells.close_tab(at()))
    };
    let pinned = move || head.get().pinned;
    let glyph = move || if pinned() { Icon::Agent } else { Icon::Terminal };
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(HEAD - 8.0))
        .pl_2p5()
        .pr_1()
        .max_w(px(200.0))
        .rounded(|| corner(Corner::Small))
        .text_color(move || if selected() { theme().foreground } else { theme().muted_foreground })
        .style_when(selected, |s| s.bg(|| theme().muted))
        .hover(|s| s.text_color(|| theme().foreground))
        .accessibility_label(move || Some(title()))
        .on_press(move || shells.show_tab(at()))
        .style_when(pinned, |s| s.pr_2p5())
        .child(icon_of(glyph, 12.0))
        .child(label(title, Type::Meta).number_of_lines(1).flex_shrink(1.0))
        .child(when(move || !pinned(), close))
}

/// The agents of other sessions, kept out of the tabs: choosing one opens its session, and with it
/// the agent's tab.
fn elsewhere(host: Host, visit: impl Fn(&SessionId) + Copy + 'static) -> impl IntoElement {
    let shells = host.shells();
    let listed = signal(false);
    let agents = move || shells.elsewhere();
    let row = move |agent: ReadSignal<Shell>, _| {
        let session = stored(agent.with_untracked(|agent| agent.session.clone()));
        let name = move || agent_name(host, &agent.get());
        nsh_base::button()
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
            .child(icon_of(|| Icon::Agent, 12.0))
            .child(label(name, Type::Step).flex_1().number_of_lines(1))
    };
    let list = move || {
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
                label("Agents of other sessions", Type::Meta).px_2().py_1p5().text_color(|| theme().muted_foreground),
            )
            .child(each(agents, |agent: &Shell| agent.id.clone(), row))
    };
    let count = move || -> SharedString { agents().len().to_string().into() };
    let open = move |id: &str| {
        visit(&SessionId(id.to_owned()));
        shells.show_agent();
    };
    let more = move || {
        let trigger = nsh_base::button()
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
            .child(dynamic(list))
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

fn head(host: Host, visit: impl Fn(&SessionId) + Copy + 'static) -> impl IntoElement {
    let shells = host.shells();
    let start = move || host.shell_start();
    let heads = move || shells.heads();
    let shown = move || shells.shown_tab();
    let full = move || shells.full();
    let tool = |glyph: Icon, name: &'static str| foot_icon_button(glyph, move || name.into());
    let tabs = scroll().horizontal().flex_1().min_w(px(0.0)).label("Shells").child(
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .child(each(heads, |head: &TabHead| head.first, move |head, _| tab(shells, head, shown)))
            .child(tool(Icon::Plus, "New shell").on_press(move || shells.new_tab(start()))),
    );
    let resize = move || {
        dynamic(move || {
            let (glyph, name) =
                if full() { (Icon::Shrink, "Back to a window") } else { (Icon::Expand, "Fill the window") };
            untracked(|| tool(glyph, name).on_press(move || shells.toggle_full()))
        })
    };
    view()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(HEAD))
        .px_1p5()
        .border_b(px(1.0))
        .border_color(|| theme().border)
        .child(tabs)
        .child(elsewhere(host, visit))
        .child(tool(Icon::SideBySide, "Split right").on_press(move || shells.split(Across::Right, start())))
        .child(tool(Icon::Stacked, "Split down").on_press(move || shells.split(Across::Down, start())))
        .child(when(move || !compact(), resize))
        .child(tool(away_glyph(), "Hide the terminal").on_press(move || shells.close()))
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

fn shell_view(shells: Shells, id: TerminalId, slot: ReadSignal<Slot>) -> impl IntoElement {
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
            slot.focused && slot.shown && untracked(|| shells.is_open())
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
    effect(move || {
        let slot = slot.get();
        let open = shells.is_open();
        let _ = shells.focus_tick();
        if slot.focused && slot.shown && open {
            untracked(focus);
            // When the terminal window or tab was hidden (`display: none`), its unhide style
            // update can commit after this effect; focusing again on the next tick runs once the
            // native view is visible and can accept first responder.
            let focus_later = focus_later.clone();
            set_timeout(std::time::Duration::ZERO, focus_later);
        }
    });
    let (typing, sizing) = (id.clone(), id.clone());
    screen()
        .component_ref(&view_of)
        .leaves_on_escape(true)
        .on_escape(move || shells.close())
        .on_data(move |data: &SharedString| {
            if !shells.shell(&typing).is_some_and(|shell| shell.agent) {
                shells.typed(&typing, data);
            }
        })
        .on_resize(move |event: &TerminalEvent| {
            if let Some(size) = cells_of(event) {
                shells.sized(&sizing, size);
                if wants_focus() {
                    focus();
                }
            }
        })
}

fn pane(shells: Shells, slot: ReadSignal<Slot>, room: Signal<Size<Points>>) -> impl IntoElement {
    let rect = move || slot.get().rect;
    let several = computed(move || {
        let slot = slot.get();
        let agent = slot.shell.as_ref().and_then(|id| shells.shell(id)).is_some_and(|shell| shell.agent);
        !agent && (slot.rect != Rect::WHOLE || slot.shell.is_none())
    });
    let several = move || several.get();
    let shell = computed(move || slot.get().shell);
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    view()
        .absolute()
        .left(move || px(rect().x * width()))
        .top(move || px(rect().y * height()))
        .w(move || px(rect().w * width()))
        .h(move || px(rect().h * height()))
        .overflow_hidden()
        .style_when(move || !slot.get().shown, |s| s.hidden())
        .style_when(move || rect().x > 0.0, |s| s.border_l(px(1.0)).border_color(|| theme().border))
        .style_when(move || rect().y > 0.0, |s| s.border_t(px(1.0)).border_color(|| theme().border))
        .on_mouse_up(move |_: &MouseEvent| shells.focus(slot.get_untracked().pane))
        .child(dynamic(move || match shell.get() {
            Some(id) => untracked(|| shell_view(shells, id, slot).into_element()),
            None => untracked(|| waiting_view(shells, slot).into_element()),
        }))
        .child(when(several, move || {
            view().absolute().top(px(4.0)).right(px(4.0)).child(
                foot_icon_button(Icon::Close, || "Close this pane".into())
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
        .hover(|s| s.bg(|| theme().ring));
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

fn body(shells: Shells) -> impl IntoElement {
    let room = signal(Size { width: Points(0.0), height: Points(0.0) });
    let slots = move || shells.slots();
    let dividers = move || shells.dividers();
    view()
        .flex_1()
        .min_h(px(0.0))
        .relative()
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .child(each(slots, |slot: &Slot| slot.pane, move |slot, _| pane(shells, slot, room)))
        .child(each(dividers, |divider: &Divider| divider.path.clone(), move |divider, _| grip(shells, divider, room)))
}

/// When the terminal goes away with the keyboard in it (after `exit` in its last shell, its last
/// tab closed, or Hide), gives the keyboard to the Line on a computer, and puts it away on a touch
/// screen, where the hidden terminal would otherwise keep it up with nothing to type into. The
/// keyboard typing elsewhere stays there. The keyboard the terminal takes stays in it when
/// something that covered the Line goes.
fn hand_back(window: ElementRef, shells: Shells, field: LineField) {
    let inside = signal(false);
    window.on_focus_in(move || {
        inside.set(true);
        field.let_go();
    });
    window.on_focus_out(move || {
        if untracked(|| shells.is_open()) {
            inside.set(false);
        }
    });
    effect(move || {
        if !shells.is_open() && inside.get_untracked() {
            inside.set(false);
            if is_desktop() {
                field.focus();
            } else {
                dismiss_keyboard();
            }
        }
    });
}

fn float_size(shells: Shells, below: f32) -> (f32, f32) {
    let widest = window().width.0 - 4.0 * MARGIN;
    let tallest = window().height.0 - below - 2.0 * HEAD - 2.0 * MARGIN;
    let first = || ((window().width.0 * 0.6).clamp(360.0, WIDEST), (window().height.0 * 0.55).clamp(240.0, TALLEST));
    let (width, height) = shells.float_size().unwrap_or_else(first);
    (width.clamp(NARROWEST, widest.max(NARROWEST)), height.clamp(LOWEST, tallest.max(LOWEST)))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Stands {
    Away,
    Floating(f32),
    Filling,
}

/// Whether the terminal fills the window, over the Line too: as the person chose, and always in a
/// narrow window, which leaves it no room to stand beside the conversation.
fn fills(shells: Shells) -> bool {
    shells.full() || compact()
}

pub(crate) fn stands(shells: Shells) -> impl Fn() -> Stands + Copy + 'static {
    let below = room_below();
    move || match (shells.is_open(), fills(shells)) {
        (false, _) => Stands::Away,
        (true, true) => Stands::Filling,
        (true, false) => Stands::Floating(float_size(shells, below()).0),
    }
}

fn window_of(host: Host, visit: impl Fn(&SessionId) + Copy + 'static, field: LineField) -> impl IntoElement {
    let shells = host.shells();
    let whole = element_ref();
    hand_back(whole, shells, field);
    let below = room_below();
    let filled = move || fills(shells);
    let (lift, shown) = arriving(move || shells.is_open());
    let hangs = panels_hang();
    let size = move || float_size(shells, below());
    let wide = move || size().0;
    let tall = move || size().1;
    // Its edges that move are those away from the corner it stands in: the left, and the bottom
    // when it hangs from the bar, else the top.
    let edge = move |across: bool, down: bool| {
        let began = signal((0.0_f32, 0.0_f32));
        let handle = view().absolute().left(px(0.0));
        let handle = if down && hangs { handle.bottom(px(0.0)) } else { handle.top(px(0.0)) };
        let handle = handle
            .w(move || {
                if across && !down {
                    px(EDGE)
                } else if down && !across {
                    px(wide())
                } else {
                    px(3.0 * EDGE)
                }
            })
            .h(move || {
                if down && !across {
                    px(EDGE)
                } else if across && !down {
                    px(tall())
                } else {
                    px(3.0 * EDGE)
                }
            })
            .hover(|s| s.bg(|| theme().ring));
        dragged(
            handle,
            move || began.set(untracked(size)),
            move |moved| {
                let (width, height) = began.get_untracked();
                let width = if across { width - moved.x.0 } else { width };
                let height = match (down, hangs) {
                    (false, _) => height,
                    (true, true) => height + moved.y.0,
                    (true, false) => height - moved.y.0,
                };
                shells.size_float(width, height);
            },
        )
    };
    let edges = move || {
        view()
            .absolute()
            .inset(px(0.0))
            .pointer_events(PointerEvents::BoxNone)
            .child(edge(true, false))
            .child(edge(false, true))
            .child(edge(true, true).test_id("terminal-resize"))
    };
    let above = room_above();
    let top = move || match (filled(), hangs) {
        (true, true) => Length::from(px(above())),
        (true, false) => px(0.0).into(),
        (false, true) => px(above() + MARGIN).into(),
        (false, false) => auto(),
    };
    let bottom = move || match (filled(), hangs) {
        (true, _) => Length::from(px(0.0)),
        (false, true) => auto(),
        (false, false) => px(below() + MARGIN).into(),
    };
    let window = view()
        .element_ref(&whole)
        .absolute()
        .bg(|| theme().background)
        .border_1()
        .border_color(|| theme().border)
        .overflow_hidden()
        .style_when(move || !shown(), |s| s.hidden())
        .bind_motion(&lift);
    let window = match hangs {
        true => window.origin_top_right().style_when(filled, |s| s.origin_top()),
        false => window.origin_bottom_right().style_when(filled, |s| s.origin_bottom()),
    };
    window
        .left(move || if filled() { Length::from(px(0.0)) } else { auto() })
        .top(top)
        .right(move || px(if filled() { 0.0 } else { 2.0 * MARGIN }))
        .bottom(bottom)
        .w(move || if filled() { auto() } else { Length::from(px(wide())) })
        .h(move || if filled() { auto() } else { Length::from(px(tall())) })
        .style_when(move || !filled(), |s| s.rounded(corner(Corner::Large)).shadow_xl())
        .test_id("terminal")
        .child(head(host, visit))
        .child(body(shells))
        .child(when(move || !filled(), edges))
}

pub(crate) fn panel(host: Host, visit: impl Fn(&SessionId) + Copy + 'static, field: LineField) -> impl IntoElement {
    view().absolute().inset(px(0.0)).pointer_events(PointerEvents::BoxNone).child(window_of(host, visit, field))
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
    }
}
