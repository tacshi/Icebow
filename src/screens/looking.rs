use std::rc::Rc;

use icebow_proto::{Call, Key, KeyModifiers, MouseButton, PointerPhase};
use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::{Haptic, HapticImpact, desktop::WindowMode, element::desktop::current_window, prelude::*};

use crate::{
    desk::Desk,
    host::{Host, off_thread},
    keybindings::{NavMode, NavZone, focus_scope},
    looking::{Looking, ZoomView},
    ui::{
        Corner, INSTANT, Icon, Ink, NavFocusable, RemoteKey, ScreenAction, ScreenInputMode, Size, Type, Variant,
        animate_popover, button, check_option, corner, corner_icon_button_of, filling, icon_button, icon_of, ink,
        key_bar_divider, key_button, key_toggle_button, label, live_text_field, picker_button, result_frame_with,
        screen_picture, secret_field, secret_field_with_focus, small, small_icon_button, small_icon_button_sized,
        system_menu, waiting_icon_button,
    },
    unlock,
};

const ROW_HEIGHT: f32 = 32.0;

/// Connected remote computers whose screen can be viewed right now.
pub(crate) fn screen_hosts(desk: Desk) -> Vec<Host> {
    desk.hosts().into_iter().filter(|host| host.elsewhere() && host.connected() && host.shows_screen()).collect()
}

/// Whether any reachable remote computer's system is currently asking on its screen.
pub(crate) fn any_asking(desk: Desk) -> bool {
    screen_hosts(desk).into_iter().any(|host| host.asking())
}

/// The computer whose screen is currently open, if any.
pub(crate) fn active_host(desk: Desk) -> Option<Host> {
    desk.hosts().into_iter().find(|host| host.looking().is_some())
}

/// Opens `target`'s screen, closing any other open screen viewer first.
pub(crate) fn look_at(desk: Desk, target: Host) {
    for host in untracked(|| desk.hosts()) {
        if host != target && untracked(|| host.looking().is_some()) {
            host.stop_looking();
        }
    }
    target.look_at_screen();
}

/// Closes any open screen viewer across all hosts.
pub(crate) fn stop_all(desk: Desk) {
    for host in untracked(|| desk.hosts()) {
        if untracked(|| host.looking().is_some()) {
            host.stop_looking();
        }
    }
}

/// Accessible name / tooltip for the toolbar Screen button across all reachable remote hosts.
pub(crate) fn button_name(desk: Desk) -> SharedString {
    let hosts = screen_hosts(desk);
    if hosts.iter().any(|host| host.asking()) {
        if hosts.len() > 1 { "Screen: a computer is asking".into() } else { "Screen: its system is asking".into() }
    } else {
        "Screen".into()
    }
}

/// Menu label for a single host in a system menu.
pub(crate) fn host_action_name(host: Host) -> SharedString {
    let name = host.computer_name();
    if host.asking() { format!("{name} (Asking)").into() } else { name }
}

/// Shared host list rendered inside the toolbar popover and the in-viewer host switcher.
fn host_list(desk: Desk, active: Option<Host>, listed: Signal<bool>) -> impl Fn() -> AnyElement + Clone + 'static {
    move || {
        let computers = move || screen_hosts(desk);
        let row = move |host: ReadSignal<Host>, idx: ReadSignal<usize>| {
            let host = host.get_untracked();
            let chosen = active.is_some_and(|current| current == host);
            let name = move || host.computer_name();
            let asking = move || host.asking();
            let is_current = move || active.is_none() && desk.current() == host;
            let spoken = move || {
                if asking() { SharedString::from(format!("{}, its system is asking", name())) } else { name() }
            };
            let row_num = idx.get_untracked().min(u8::MAX as usize) as u8;
            let pick_host = move || {
                listed.set(false);
                look_at(desk, host);
            };
            crate::ui::pressable()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .h(px(ROW_HEIGHT))
                .rounded(|| corner(Corner::Small))
                .hover(|s| s.bg(|| theme().muted))
                .test_id(&format!("look-at-screen-{}", host.key()))
                .accessibility_label(move || Some(spoken()))
                .on_press(pick_host)
                .nav_focus_scoped(NavZone::Session, row_num, 0, chosen || row_num == 0, move || {
                    pick_host();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    true
                })
                .child(view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Screen, 13.0)))
                .child(label(name, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
                .child(when(asking, move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Attention)))
                        .child(label("Asking", Type::Micro).text_color(|| ink(Ink::Attention)))
                }))
                .child(when(
                    move || !asking() && is_current(),
                    || label("Current", Type::Micro).text_color(|| theme().muted_foreground),
                ))
                .child(when(
                    move || chosen,
                    || view().text_color(|| theme().foreground).child(icon_of(|| Icon::Check, 13.0)),
                ))
        };
        focus_scope(
            NavZone::Session,
            move || listed.get(),
            true,
            Some(Rc::new(move || {
                listed.set(false);
                true
            })),
            move || {
                view()
                    .w(px(236.0))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(|| corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_lg()
                    .child(label("Screen", Type::Meta).px_2().py_1().text_color(|| theme().muted_foreground))
                    .child(each(computers, |host: &Host| host.key(), row))
            },
        )
    }
}

/// The desktop toolbar button that opens a remote computer's screen directly when only one is
/// connected, or opens a host picker popover when two or more are connected.
pub(crate) fn toolbar_button(desk: Desk) -> impl IntoElement {
    let any = computed(move || !screen_hosts(desk).is_empty());
    when(
        move || any.get(),
        move || {
            let listed = signal(false);
            let trigger = waiting_icon_button(Icon::Screen, move || button_name(desk), move || any_asking(desk))
                .test_id("look-at-screen")
                .selected(move || listed.get())
                .nav_focus_scoped(crate::keybindings::NavZone::Session, 0, 400, false, move || {
                    let hosts = untracked(|| screen_hosts(desk));
                    if hosts.len() == 1 {
                        listed.set(false);
                        look_at(desk, hosts[0]);
                    } else {
                        listed.update(|now| *now = !*now);
                    }
                    true
                });
            animate_popover(
                popover()
                    .open(move || Some(listed.get()))
                    .on_open_change(move |event: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(open, _) = event {
                            if *open {
                                let hosts = untracked(|| screen_hosts(desk));
                                if hosts.len() == 1 {
                                    listed.set(false);
                                    look_at(desk, hosts[0]);
                                    return;
                                }
                            }
                            listed.set(*open);
                        }
                    })
                    .placement(Placement::Bottom)
                    .align(Align::End)
                    .offset(px(6.0))
                    .margin(px(8.0))
                    .trigger(trigger)
                    .child(dynamic(host_list(desk, None, listed))),
                Placement::Bottom,
                Align::End,
            )
        },
    )
}

/// Status dot (when the computer's system is asking) or computer icon for the header host badge.
fn host_glyph(active: Host) -> impl IntoElement {
    let active_asking = move || active.asking();
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .child(when(active_asking, || view().size(px(6.0)).rounded_full().bg(|| ink(Ink::Attention))))
        .child(when(
            move || !active_asking(),
            || view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Computer, 14.0)),
        ))
}

/// Computer identity in the Screen viewer header: an interactive switcher when 2+ remote hosts
/// are connected, or a quiet non-interactive label when only one remote host is connected.
fn host_control(desk: Desk, active: Host) -> impl IntoElement {
    let many = move || screen_hosts(desk).len() > 1;
    let active_name = move || active.computer_name();
    let single = when(
        move || !many(),
        move || {
            let badge = view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .test_id("screen-host-name")
                .child(host_glyph(active))
                .child(
                    label(active_name, Type::Step)
                        .font_weight(FontWeight::MEDIUM)
                        .min_w(px(0.0))
                        .flex_shrink(1.0)
                        .number_of_lines(1)
                        .text_color(|| theme().foreground),
                );
            if is_desktop() { badge.max_w(px(220.0)) } else { badge }
        },
    );
    let switcher = when(many, move || {
        let listed = signal(false);
        let trigger = picker_button(move || listed.get())
            .test_id("switch-screen-host")
            .accessibility_label(move || Some(SharedString::from(format!("Screen computer: {}", active_name()))))
            .child(host_glyph(active))
            .child(
                label(active_name, Type::Step)
                    .font_weight(FontWeight::MEDIUM)
                    .min_w(px(0.0))
                    .flex_shrink(1.0)
                    .number_of_lines(1),
            )
            .child(
                view()
                    .flex_shrink_0()
                    .text_color(|| theme().muted_foreground)
                    .child(icon_of(|| Icon::ChevronDown, 13.0)),
            );
        let trigger = if is_desktop() { trigger.max_w(px(220.0)) } else { trigger };
        if !is_desktop() {
            let items = move || {
                let entries = screen_hosts(desk)
                    .into_iter()
                    .map(|host| MenuButtonItem::new(host.key(), host_action_name(host)).checked(host == active));
                vec![MenuButtonItem::section("Screen", entries).single_selection(true)]
            };
            let pick_by_key = move |key: &str| {
                if let Some(target) = untracked(|| screen_hosts(desk)).into_iter().find(|h| h.key().as_ref() == key) {
                    look_at(desk, target);
                }
            };
            let spoken = move || SharedString::from(format!("Screen computer: {}", active_name()));
            return system_menu(spoken, items, pick_by_key, trigger).min_w(px(0.0)).flex_shrink(1.0).into_element();
        }
        animate_popover(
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
                .child(dynamic(host_list(desk, Some(active), listed))),
            Placement::Bottom,
            Align::Start,
        )
        .into_element()
    });
    view().flex_row().items_center().min_w(px(0.0)).flex_shrink(1.0).child(single).child(switcher)
}

/// Centered loading or refusal overlay shown inside the muted screen canvas until a frame arrives.
fn screen_status(host: Host, looking: impl Fn() -> Looking + Copy + 'static) -> impl IntoElement {
    let refused = move || looking().refused().is_some();
    let loading = move || looking().refused().is_none() && looking().size().is_none();
    let words = move || -> SharedString {
        if let Some(why) = looking().refused() {
            return why;
        }
        format!("Asking for a picture of {}\u{2026}", host.computer_name()).into()
    };
    when(
        move || refused() || loading(),
        move || {
            view()
                .absolute()
                .inset(px(0.0))
                .items_center()
                .justify_center()
                .gap_2()
                .p_4()
                .bg(|| theme().muted)
                .test_id("screen-status")
                .child(label(words, Type::Meta).text_center().text_color(|| theme().muted_foreground))
                .child(when(refused, move || {
                    button(Variant::Default, Size::Sm, "Try again")
                        .test_id("screen-try-again")
                        .on_press(move || host.look_at_screen())
                        .nav_focus_in_trap(1, 10, true, move || {
                            host.look_at_screen();
                            true
                        })
                }))
        },
    )
}

pub(crate) fn screen(desk: Desk) -> impl IntoElement {
    let active = computed(move || active_host(desk));
    dynamic(move || {
        let Some(host) = active.get() else {
            return view().into_element();
        };
        untracked(|| viewer(desk, host).into_element())
    })
}

const BUTTON_SCROLL_DELTA: f64 = 180.0;

#[derive(Clone, Copy)]
struct RemoteControls {
    mode: Signal<ScreenInputMode>,
    cursor: Signal<(f64, f64)>,
    drag_locked: Signal<bool>,
    zoom: Signal<ZoomView>,
    hud_shown: Signal<bool>,
    mobile_typing: Signal<bool>,
    guide_open: Signal<bool>,
    right_click: Signal<bool>,
    modifiers: Signal<KeyModifiers>,
    last_point: Stored<(f64, f64)>,
}

impl RemoteControls {
    fn new() -> Self {
        Self {
            mode: signal(if is_desktop() { ScreenInputMode::Direct } else { ScreenInputMode::Trackpad }),
            cursor: signal((0.5, 0.5)),
            drag_locked: signal(false),
            zoom: signal(ZoomView::default()),
            hud_shown: signal(true),
            mobile_typing: signal(false),
            guide_open: signal(false),
            right_click: signal(false),
            modifiers: signal(KeyModifiers::default()),
            last_point: stored((0.5, 0.5)),
        }
    }

    fn take_modifiers(self) -> KeyModifiers {
        let current = self.modifiers.get_untracked();
        if !current.is_empty() {
            self.modifiers.set(KeyModifiers::default());
        }
        current
    }

    fn record_point(self, x: f64, y: f64) {
        let clamped = (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0));
        self.last_point.replace(clamped);
        if self.mode.get_untracked() == ScreenInputMode::Direct {
            self.cursor.set(clamped);
        }
    }

    fn active_point(self) -> (f64, f64) {
        if self.mode.get_untracked() == ScreenInputMode::Trackpad {
            self.cursor.get_untracked()
        } else {
            self.last_point.get()
        }
    }

    fn reset_zoom(self, host: Host) {
        let reset = ZoomView::default();
        self.zoom.set(reset);
        host.set_screen_zoom(reset);
        if !is_desktop() {
            haptic(Haptic::Selection);
        }
    }

    fn release_drag_lock(self, host: Host, looking: &Looking) {
        if !self.drag_locked.get_untracked() {
            return;
        }
        self.drag_locked.set(false);
        let (x, y) = self.cursor.get_untracked();
        if host.screen_control()
            && let Some(call) = looking.pointer_display(x, y, PointerPhase::Up, MouseButton::Left)
        {
            host.send_screen_input([call]);
        }
        host.set_screen_dragging(false);
    }

    fn toggle_drag_lock(self, host: Host, looking: &Looking) {
        if self.drag_locked.get_untracked() {
            self.release_drag_lock(host, looking);
            if !is_desktop() {
                haptic(Haptic::Selection);
            }
        } else {
            self.drag_locked.set(true);
            let (x, y) = self.cursor.get_untracked();
            if host.screen_control()
                && let Some(call) = looking.pointer_display(x, y, PointerPhase::Down, MouseButton::Left)
            {
                host.send_screen_input([call]);
            }
            host.set_screen_dragging(true);
            if !is_desktop() {
                haptic(Haptic::Impact(HapticImpact::Medium));
            }
        }
    }

    fn toggle_mode(self, host: Host, looking: &Looking) {
        self.release_drag_lock(host, looking);
        self.right_click.set(false);
        let next = match self.mode.get_untracked() {
            ScreenInputMode::Trackpad => ScreenInputMode::Direct,
            ScreenInputMode::Direct => ScreenInputMode::Trackpad,
        };
        self.mode.set(next);
        if !is_desktop() {
            haptic(Haptic::Selection);
        }
    }
}

fn plain_press(key: Key) -> Call {
    Call::Press { key, modifiers: KeyModifiers::default() }
}

fn primary_hotkey(key: &str, shift: bool) -> Call {
    Call::Hotkey { key: key.to_owned(), modifiers: KeyModifiers { primary: true, shift, ..Default::default() } }
}

fn is_legacy_key(key: Key) -> bool {
    matches!(key, Key::Return | Key::Escape | Key::Delete | Key::Tab | Key::Left | Key::Right | Key::Up | Key::Down)
}

fn merge_modifiers(a: KeyModifiers, b: KeyModifiers) -> KeyModifiers {
    KeyModifiers {
        shift: a.shift || b.shift,
        ctrl: a.ctrl || b.ctrl,
        alt: a.alt || b.alt,
        meta: a.meta || b.meta,
        primary: a.primary || b.primary,
    }
}

fn send_named_shortcut(host: Host, looking: impl Fn() -> Looking, id: &str) {
    let is_mac = untracked(|| looking().is_macos());
    let call = match id {
        "undo" => primary_hotkey("z", false),
        "redo" => {
            if is_mac {
                primary_hotkey("z", true)
            } else {
                primary_hotkey("y", false)
            }
        }
        "select_all" => primary_hotkey("a", false),
        "find" => primary_hotkey("f", false),
        "save" => primary_hotkey("s", false),
        "close_tab" => primary_hotkey("w", false),
        "switch_app" => {
            let modifiers = if is_mac {
                KeyModifiers { primary: true, ..Default::default() }
            } else {
                KeyModifiers { alt: true, ..Default::default() }
            };
            Call::Press { key: Key::Tab, modifiers }
        }
        "launcher" => {
            if is_mac {
                Call::Press { key: Key::Space, modifiers: KeyModifiers { primary: true, ..Default::default() } }
            } else {
                plain_press(Key::Meta)
            }
        }
        "interrupt" => {
            Call::Hotkey { key: "c".to_owned(), modifiers: KeyModifiers { ctrl: true, ..Default::default() } }
        }
        "refresh" => {
            if is_mac {
                primary_hotkey("r", false)
            } else {
                plain_press(Key::F5)
            }
        }
        _ => return,
    };
    host.send_screen_input([call]);
}

fn handle_screen_action(
    host: Host,
    looking: impl Fn() -> Looking,
    controls: RemoteControls,
    action: ScreenAction,
    password_field: ElementRef,
) {
    let current = untracked(looking);
    let rich = untracked(|| host.screen_control());
    match action {
        ScreenAction::Click { x, y, mut button, mut clicks } => {
            controls.record_point(x, y);
            if button == MouseButton::Left && controls.right_click.get_untracked() {
                controls.right_click.set(false);
                button = MouseButton::Right;
                clicks = 1;
            }
            let call = if rich { current.click_display(x, y, button, clicks) } else { current.landing_display(x, y) };
            if let Some(call) = call {
                host.send_screen_input([call]);
            }
            if current.locked() {
                password_field.focus();
            }
        }
        ScreenAction::Pointer { x, y, phase, button } => {
            controls.record_point(x, y);
            if rich {
                if let Some(call) = current.pointer_display(x, y, phase, button) {
                    host.send_screen_input([call]);
                }
            } else if phase == PointerPhase::Up
                && let Some(call) = current.landing_display(x, y)
            {
                host.send_screen_input([call]);
            }
        }
        ScreenAction::Scroll { x, y, dx, dy } => {
            controls.record_point(x, y);
            if rich && let Some(call) = current.scroll_display(x, y, dx, dy) {
                host.send_screen_input([call]);
            }
        }
        ScreenAction::Key(remote_key) => {
            let sticky = controls.take_modifiers();
            match remote_key {
                RemoteKey::Text(text) => {
                    if !sticky.is_empty() && rich && text.chars().count() == 1 {
                        host.send_screen_input([Call::Hotkey { key: text, modifiers: sticky }]);
                    } else {
                        host.send_screen_input([Call::Type { text }]);
                    }
                }
                RemoteKey::Key(key, modifiers) => {
                    let combined = merge_modifiers(modifiers, sticky);
                    if rich {
                        host.send_screen_input([Call::Press { key, modifiers: combined }]);
                    } else if combined.is_empty() && is_legacy_key(key) {
                        host.send_screen_input([plain_press(key)]);
                    }
                }
                RemoteKey::Hotkey { key, modifiers } => {
                    if rich {
                        host.send_screen_input([Call::Hotkey { key, modifiers: merge_modifiers(modifiers, sticky) }]);
                    }
                }
                RemoteKey::PasteClipboard => host.paste_local_clipboard_to_screen(true),
                RemoteKey::CopyClipboard { cut } => host.copy_from_screen_to_local(cut),
            }
        }
        ScreenAction::Zoom(zoom) => host.set_screen_zoom(zoom),
        ScreenAction::DragLockChanged(locked) => controls.drag_locked.set(locked),
        ScreenAction::Dragging(dragging) => host.set_screen_dragging(dragging),
        ScreenAction::Resize(width) => host.sharpen_screen(width),
        ScreenAction::Focus => {
            if current.locked() {
                password_field.focus();
            }
        }
    }
}

/// Floating pill shown in the top-left of the screen canvas whenever zoomed in (> 1.02×),
/// showing the active magnification and resetting to 1× in a single tap or click.
fn zoom_reset_pill(host: Host, controls: RemoteControls) -> impl IntoElement {
    let zoomed = move || controls.zoom.get().is_zoomed();
    when(zoomed, move || {
        let caption = move || -> SharedString {
            let s = controls.zoom.get().scale;
            format!("{s:.1}\u{00d7} \u{00b7} Reset").into()
        };
        let pill = crate::ui::pressable()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2p5()
            .h(px(if is_desktop() { 26.0 } else { 34.0 }))
            .rounded_full()
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_sm()
            .transition_all()
            .duration(INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted))
            .test_id("screen-zoom-reset")
            .accessibility_label(move || Some(SharedString::from(format!("Reset zoom ({})", caption()))))
            .on_press(move || controls.reset_zoom(host))
            .nav_focus_in_trap(1, 5, false, move || {
                controls.reset_zoom(host);
                true
            })
            .child(label(caption, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(|| theme().foreground));
        let pill = if is_desktop() {
            pill
        } else {
            pill.hit_slop(EdgeInsets { top: px(5.0), right: px(6.0), bottom: px(5.0), left: px(6.0) })
        };
        view().absolute().top_2p5().left_2p5().child(pill)
    })
}

/// Scannable gesture & shortcut reference tailored to mobile vs desktop and remote OS.
fn controls_guide_content(mobile: bool, is_mac_remote: bool) -> View {
    let row = |gesture: &'static str, action: &'static str| {
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .py_0p5()
            .child(
                label(gesture, Type::Micro)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(|| theme().foreground)
                    .flex_shrink_0(),
            )
            .child(
                label(action, Type::Micro)
                    .text_color(|| theme().muted_foreground)
                    .text_right()
                    .flex_shrink(1.0)
                    .min_w(px(0.0)),
            )
    };
    let section = |title: &'static str, items: &[(&'static str, &'static str)]| {
        let mut col = view()
            .gap_0p5()
            .child(label(title, Type::Micro).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().muted_foreground));
        for &(gesture, action) in items {
            col = col.child(row(gesture, action));
        }
        col
    };

    if mobile {
        let launcher =
            if is_mac_remote { "Switch app, Spotlight, Paste & Copy" } else { "Switch app, Start, Paste & Copy" };
        view()
            .gap_2p5()
            .child(section(
                "Trackpad mode (default)",
                &[
                    ("1-finger glide", "Move cursor"),
                    ("Tap / Double-tap", "Click / Double-click"),
                    ("Double-tap & drag", "Drag (or tap Drag)"),
                    ("2-finger tap", "Right-click"),
                    ("2-finger drag", "Scroll"),
                    ("Pinch", "Zoom up to 4\u{00d7} & pan"),
                ],
            ))
            .child(view().h(px(1.0)).bg(|| theme().border))
            .child(section(
                "Direct touch mode",
                &[
                    ("Tap / Drag", "Click / Drag directly"),
                    ("Press & hold", "Right-click"),
                    ("2-finger drag / Pinch", "Scroll / Zoom"),
                ],
            ))
            .child(view().h(px(1.0)).bg(|| theme().border))
            .child(section(
                "Typing & shortcuts",
                &[("Keys", "Live typing, modifiers & arrows"), ("\u{2318} & Clipboard", launcher)],
            ))
    } else {
        let clip = if cfg!(target_os = "macos") {
            "\u{2318}C \u{00b7} \u{2318}X \u{00b7} \u{2318}V"
        } else {
            "Ctrl+C \u{00b7} X \u{00b7} V"
        };
        let sys = if is_mac_remote { "Switch app, Spotlight, Close tab" } else { "Switch app, Start menu, Close tab" };
        view()
            .gap_2p5()
            .child(section(
                "Mouse & trackpad",
                &[
                    ("Click / Double-click", "Left-click"),
                    ("Right / Middle click", "Context menu / Middle-click"),
                    ("Click & drag", "Live drag & select"),
                    ("Scroll wheel / 2-finger", "Scroll"),
                    ("Pinch", "Zoom up to 4\u{00d7}"),
                ],
            ))
            .child(view().h(px(1.0)).bg(|| theme().border))
            .child(section(
                "Keyboard & clipboard",
                &[
                    ("Type directly", "Forward keys & shortcuts"),
                    (clip, "Sync local & remote clipboard"),
                    ("Shortcuts menu (\u{2318})", sys),
                ],
            ))
    }
}

/// Header "(i)" button that opens the quick-reference controls guide (popover on desktop,
/// centered overlay card on mobile).
fn controls_guide_button(looking: impl Fn() -> Looking + Copy + 'static, controls: RemoteControls) -> impl IntoElement {
    let trigger = small_icon_button(Icon::About, || "How to control".into())
        .test_id("screen-controls-guide")
        .selected(move || controls.guide_open.get())
        .nav_focus_in_trap(0, 50, false, move || {
            controls.guide_open.update(|open| *open = !*open);
            true
        });
    if !is_desktop() {
        return trigger
            .on_press(move || {
                controls.guide_open.update(|open| *open = !*open);
                haptic(Haptic::Selection);
            })
            .into_element();
    }
    let panel = move || {
        let is_mac_remote = untracked(|| looking().is_macos());
        focus_scope(
            NavZone::Session,
            move || controls.guide_open.get(),
            true,
            Some(Rc::new(move || {
                controls.guide_open.set(false);
                true
            })),
            move || {
                view()
                    .w(px(300.0))
                    .p_3()
                    .gap_2()
                    .rounded(|| corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_lg()
                    .test_id("screen-controls-guide-panel")
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                label("How to control", Type::Step)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(|| theme().foreground),
                            )
                            .child(
                                small_icon_button(Icon::Close, || "Close guide".into())
                                    .on_press(move || controls.guide_open.set(false))
                                    .nav_focus_in_trap(0, 10, true, move || {
                                        controls.guide_open.set(false);
                                        true
                                    }),
                            ),
                    )
                    .child(controls_guide_content(false, is_mac_remote))
            },
        )
    };
    animate_popover(
        popover()
            .open(move || Some(controls.guide_open.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    controls.guide_open.set(*open);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::End)
            .offset(px(6.0))
            .margin(px(8.0))
            .trigger(trigger)
            .child(dynamic(panel)),
        Placement::Bottom,
        Align::End,
    )
    .into_element()
}

/// Centered mobile quick-reference card shown when the user taps the "(i)" button or gesture hint.
fn mobile_guide_overlay(looking: impl Fn() -> Looking + Copy + 'static, controls: RemoteControls) -> impl IntoElement {
    when(
        move || !is_desktop() && controls.guide_open.get(),
        move || {
            let is_mac_remote = untracked(|| looking().is_macos());
            let dismiss = move || {
                controls.guide_open.set(false);
                haptic(Haptic::Selection);
            };
            view()
                .absolute()
                .inset(px(0.0))
                .items_center()
                .justify_center()
                .p_4()
                .test_id("screen-mobile-guide-overlay")
                .child(view().absolute().inset(px(0.0)).bg(|| ink(Ink::Scrim).opacity(0.42)).on_press(dismiss))
                .child(
                    view()
                        .w_full()
                        .max_w(px(360.0))
                        .p_3p5()
                        .gap_3()
                        .rounded(|| corner(Corner::Large))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().card)
                        .shadow_lg()
                        .test_id("screen-controls-guide-panel")
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    label("How to control", Type::Step)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(|| theme().foreground),
                                )
                                .child(small_icon_button(Icon::Close, || "Close guide".into()).on_press(dismiss)),
                        )
                        .child(controls_guide_content(true, is_mac_remote))
                        .child(
                            button(Variant::Primary, Size::Sm, "Got it")
                                .w_full()
                                .test_id("screen-guide-dismiss")
                                .on_press(dismiss),
                        ),
                )
        },
    )
}

/// Visual height shared by pills and circular icon buttons inside the mobile thumb-zone HUD,
/// matching `key_toggle_button` (`34pt` iOS / `38dp` Android) while preserving full touch targets
/// via `hit_slop`.
fn mobile_hud_button_height() -> f32 {
    (small() - 10.0).max(32.0)
}

/// Compact labeled pill used inside the mobile thumb-zone HUD so controls need no hover tooltips.
fn hud_pill(
    glyph: impl Fn() -> Icon + Copy + 'static,
    caption: impl Fn() -> SharedString + Copy + 'static,
    spoken: impl Fn() -> SharedString + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    primary_active: bool,
) -> nsh_base::ButtonElement {
    let height = mobile_hud_button_height();
    let reach_y = ((small() - height) / 2.0).max(0.0);
    crate::ui::pressable()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .h(px(height))
        .px_2p5()
        .rounded_full()
        .hit_slop(EdgeInsets { top: px(reach_y), right: px(2.0), bottom: px(reach_y), left: px(2.0) })
        .transition_all()
        .duration(INSTANT)
        .ease_out()
        .text_color(|| theme().foreground)
        .selected(active)
        .style_when(active, move |s| {
            if primary_active {
                s.bg(|| theme().primary).text_color(|| theme().primary_foreground)
            } else {
                s.bg(|| theme().muted).text_color(|| theme().foreground)
            }
        })
        .accessibility_label(move || Some(spoken()))
        .child(icon_of(glyph, 14.0))
        .child(label(caption, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1))
}

/// Collapsible floating thumb-zone HUD for mobile touch devices: puts clearly labeled Trackpad/Touch
/// mode, Drag-Lock, Right-Click, Live Keyboard, Shortcuts, and Clipboard within natural thumb reach
/// while maximizing remote screen height.
fn mobile_thumb_hud(
    host: Host,
    looking: impl Fn() -> Looking + Copy + 'static,
    controls: RemoteControls,
    input_focused: Signal<bool>,
    live_field: ElementRef,
) -> impl IntoElement {
    let shown = move || {
        !is_desktop()
            && looking().refused().is_none()
            && looking().size().is_some()
            && !looking().locked()
            && !controls.mobile_typing.get()
            && !controls.guide_open.get()
            && !input_focused.get()
    };
    when(shown, move || {
        let is_trackpad = move || controls.mode.get() == ScreenInputMode::Trackpad;

        let expanded = when(
            move || controls.hud_shown.get(),
            move || {
                let mode_glyph = move || if is_trackpad() { Icon::Move } else { Icon::Crosshair };
                let mode_caption =
                    move || -> SharedString { if is_trackpad() { "Trackpad".into() } else { "Touch".into() } };
                let mode_name = move || -> SharedString {
                    if is_trackpad() {
                        "Trackpad mode (tap to switch to direct touch)".into()
                    } else {
                        "Direct touch mode (tap to switch to trackpad)".into()
                    }
                };
                let mode_btn = hud_pill(mode_glyph, mode_caption, mode_name, is_trackpad, false)
                    .test_id("screen-mode-toggle")
                    .on_press(move || {
                        let current = untracked(looking);
                        controls.toggle_mode(host, &current);
                    });

                let drag_lock_btn = when(is_trackpad, move || {
                    let locked = move || controls.drag_locked.get();
                    let caption = move || -> SharedString { if locked() { "Drop".into() } else { "Drag".into() } };
                    let name = move || -> SharedString {
                        if locked() { "Release drag lock".into() } else { "Hold mouse button to drag".into() }
                    };
                    hud_pill(|| Icon::Pin, caption, name, locked, true).test_id("screen-drag-lock").on_press(
                        move || {
                            let current = untracked(looking);
                            controls.toggle_drag_lock(host, &current);
                        },
                    )
                });

                let right_click_btn = {
                    let armed = move || !is_trackpad() && controls.right_click.get();
                    let name = move || -> SharedString {
                        if is_trackpad() { "Right-click at cursor".into() } else { "Right-click next tap".into() }
                    };
                    key_toggle_button("R-Click", "Right-click", armed)
                        .test_id("screen-mobile-right-click")
                        .accessibility_label(move || Some(name()))
                        .on_press(move || {
                            if is_trackpad() {
                                let (cx, cy) = controls.cursor.get_untracked();
                                let current = untracked(looking);
                                let call = if untracked(|| host.screen_control()) {
                                    current.click_display(cx, cy, MouseButton::Right, 1)
                                } else {
                                    current.landing_display(cx, cy)
                                };
                                if let Some(call) = call {
                                    host.send_screen_input([call]);
                                }
                                haptic(Haptic::Impact(HapticImpact::Medium));
                            } else {
                                controls.right_click.update(|a| *a = !*a);
                                haptic(Haptic::Selection);
                            }
                        })
                };

                let keyboard_btn =
                    hud_pill(|| Icon::Keyboard, || "Keys".into(), || "Open live keyboard".into(), || false, false)
                        .test_id("screen-mobile-keyboard")
                        .on_press(move || {
                            controls.mobile_typing.set(true);
                            haptic(Haptic::Selection);
                            spawn(async move {
                                timer(std::time::Duration::from_millis(30)).await;
                                live_field.focus();
                            });
                        });

                let collapse_btn =
                    small_icon_button_sized(Icon::ChevronDown, mobile_hud_button_height(), || "Hide controls".into())
                        .rounded_full()
                        .test_id("screen-hud-collapse")
                        .on_press(move || {
                            controls.hud_shown.set(false);
                            haptic(Haptic::Selection);
                        });

                let status_hint = move || -> SharedString {
                    if controls.drag_locked.get() {
                        "Dragging \u{00b7} Glide to move \u{00b7} Tap to drop".into()
                    } else if is_trackpad() {
                        "Glide cursor \u{00b7} Tap click \u{00b7} 2-finger scroll \u{00b7} Guide".into()
                    } else if controls.right_click.get() {
                        "Direct touch \u{00b7} Next tap will right-click".into()
                    } else {
                        "Tap click \u{00b7} Hold right-click \u{00b7} Pinch zoom \u{00b7} Guide".into()
                    }
                };
                view()
                    .items_center()
                    .max_w(relative(1.0))
                    .px_2()
                    .gap_1()
                    .child(
                        crate::ui::pressable()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px_2p5()
                            .py_0p5()
                            .rounded_full()
                            .bg(|| theme().card.opacity(0.92))
                            .border_1()
                            .border_color(|| theme().border)
                            .accessibility_label(|| Some("Open controls guide".into()))
                            .test_id("screen-mobile-hint-guide")
                            .on_press(move || {
                                controls.guide_open.set(true);
                                haptic(Haptic::Selection);
                            })
                            .child(
                                label(status_hint, Type::Micro)
                                    .text_color(|| theme().muted_foreground)
                                    .number_of_lines(1),
                            )
                            .child(view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::About, 12.0))),
                    )
                    .child(
                        scroll().horizontal().scrollbar(false).max_w(relative(1.0)).child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_1()
                                .p_1()
                                .rounded_full()
                                .border_1()
                                .border_color(|| theme().border)
                                .bg(|| theme().card)
                                .shadow_lg()
                                .test_id("screen-mobile-hud")
                                .child(mode_btn)
                                .child(drag_lock_btn)
                                .child(right_click_btn)
                                .child(keyboard_btn)
                                .child(shortcuts_control(host, looking))
                                .child(clipboard_control(host))
                                .child(collapse_btn),
                        ),
                    )
            },
        );

        let collapsed = when(
            move || !controls.hud_shown.get(),
            move || {
                view().w_full().flex_row().justify_end().px_2p5().child(
                    corner_icon_button_of(|| Icon::ChevronUp, || "Show controls".into())
                        .test_id("screen-hud-expand")
                        .on_press(move || {
                            controls.hud_shown.set(true);
                            haptic(Haptic::Selection);
                        }),
                )
            },
        );

        view()
            .absolute()
            .left_0()
            .right_0()
            .bottom_2p5()
            .items_center()
            .pointer_events(PointerEvents::BoxNone)
            .child(expanded)
            .child(collapsed)
    })
}

/// Mobile live-typing keyboard dock: streams keystrokes and Backspace directly to the remote
/// computer above a compact single-row modifier, clipboard, and navigation accessory strip.
fn mobile_keyboard_bar(
    host: Host,
    looking: impl Fn() -> Looking + Copy + 'static,
    controls: RemoteControls,
    input_focused: Signal<bool>,
    live_field: ElementRef,
) -> impl IntoElement {
    let shown = move || {
        !is_desktop()
            && looking().refused().is_none()
            && !looking().locked()
            && (controls.mobile_typing.get() || input_focused.get())
    };
    when(shown, move || {
        let name = move || host.host_name().unwrap_or_else(|| "computer".into());
        let invites = move || {
            if !controls.modifiers.get().is_empty() {
                "Type a key for shortcut\u{2026}".to_owned()
            } else {
                format!("Type live on {}\u{2026}", name())
            }
        };
        let send_key = move |key: Key| {
            let modifiers = controls.take_modifiers();
            if host.screen_control() {
                host.send_screen_input([Call::Press { key, modifiers }]);
            } else if modifiers.is_empty() && is_legacy_key(key) {
                host.send_screen_input([plain_press(key)]);
            }
        };
        let field = live_text_field(
            "Type live on the computer",
            invites,
            &live_field,
            move |text| {
                let modifiers = controls.take_modifiers();
                if !modifiers.is_empty() && host.screen_control() && text.chars().count() == 1 {
                    host.send_screen_input([Call::Hotkey { key: text, modifiers }]);
                } else {
                    host.send_screen_input([Call::Type { text }]);
                }
            },
            move || send_key(Key::Delete),
            move || send_key(Key::Return),
            move |focused| {
                input_focused.set(focused);
            },
        )
        .test_id("screen-live-text");

        let done_btn =
            button(Variant::Soft, Size::Sm, "Done").test_id("screen-mobile-keyboard-done").on_press(move || {
                controls.mobile_typing.set(false);
                input_focused.set(false);
                dismiss_keyboard();
            });

        let accessory = quick_keys_strip(host, looking, controls, true);
        view()
            .w_full()
            .gap_1p5()
            .pt_1()
            .pb_1()
            .test_id("screen-mobile-keyboard-bar")
            .child(accessory)
            .child(view().flex_row().items_center().gap_1p5().w_full().child(field).child(done_btn))
    })
}

/// Quiet transient pill shown at the top of the screen canvas after a clipboard action or sync.
fn clipboard_status_pill(host: Host) -> impl IntoElement {
    let message = move || host.screen_clipboard_status();
    when(
        move || message().is_some(),
        move || {
            let text = move || message().unwrap_or_default();
            view()
                .absolute()
                .top_2p5()
                .left_0()
                .right_0()
                .items_center()
                .pointer_events(PointerEvents::None)
                .test_id("screen-clipboard-status")
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .px_2p5()
                        .py_1()
                        .rounded_full()
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().card)
                        .shadow_sm()
                        .transition_all()
                        .duration(INSTANT)
                        .ease_out()
                        .child(view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Clipboard, 12.0)))
                        .child(label(text, Type::Micro).text_color(|| theme().foreground)),
                )
        },
    )
}

/// Header popover / system menu for sharing clipboard between this device and the remote host.
fn clipboard_control(host: Host) -> impl IntoElement {
    let listed = signal(false);
    let synced = move || host.screen_clipboard_sync();
    let computer = move || host.computer_name();
    let spoken = move || -> SharedString { if synced() { "Clipboard (sync on)".into() } else { "Clipboard".into() } };
    let trigger = if is_desktop() {
        small_icon_button(Icon::Clipboard, spoken)
    } else {
        small_icon_button_sized(Icon::Clipboard, mobile_hud_button_height(), spoken).rounded_full()
    }
    .test_id("screen-clipboard-menu")
    .selected(move || listed.get())
    .style_when(synced, |s| s.text_color(|| theme().foreground))
    .nav_focus_in_trap(0, 30, false, move || {
        listed.update(|open| *open = !*open);
        true
    });
    if !is_desktop() {
        let items = move || {
            let name = computer();
            vec![
                MenuButtonItem::section(
                    "Clipboard",
                    [
                        MenuButtonItem::new("paste", format!("Paste to {name}")),
                        MenuButtonItem::new("push", format!("Send to {name}")),
                        MenuButtonItem::new("pull", format!("Copy from {name}")),
                    ],
                ),
                MenuButtonItem::section(
                    "Sync",
                    [MenuButtonItem::new("sync", "Auto-sync remote copies").checked(synced())],
                ),
            ]
        };
        let pick = move |key: &str| match key {
            "paste" => host.paste_local_clipboard_to_screen(true),
            "push" => host.paste_local_clipboard_to_screen(false),
            "pull" => host.pull_remote_clipboard(true),
            "sync" => host.set_screen_clipboard_sync(!untracked(|| host.screen_clipboard_sync())),
            _ => {}
        };
        return system_menu(spoken, items, pick, trigger).into_element();
    }
    let menu = move || {
        let name = untracked(computer);
        focus_scope(
            NavZone::Session,
            move || listed.get(),
            true,
            Some(Rc::new(move || {
                listed.set(false);
                true
            })),
            move || {
                let row = move |row_idx: u8,
                                glyph: Icon,
                                title: SharedString,
                                test_id: &'static str,
                                on_pick: Rc<dyn Fn()>| {
                    let spoken = title.clone();
                    let on_pick_nav = Rc::clone(&on_pick);
                    crate::ui::pressable()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .h(px(ROW_HEIGHT))
                        .rounded(|| corner(Corner::Small))
                        .hover(|s| s.bg(|| theme().muted))
                        .test_id(test_id)
                        .accessibility_label(move || Some(spoken.clone()))
                        .on_press(move || {
                            listed.set(false);
                            on_pick();
                        })
                        .nav_focus_in_trap(row_idx, 10, row_idx == 0, move || {
                            listed.set(false);
                            on_pick_nav();
                            true
                        })
                        .child(view().text_color(|| theme().muted_foreground).child(icon_of(move || glyph, 13.0)))
                        .child(label(title, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
                };
                let sync_row = crate::ui::pressable()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(ROW_HEIGHT))
                    .rounded(|| corner(Corner::Small))
                    .hover(|s| s.bg(|| theme().muted))
                    .test_id("screen-clipboard-sync")
                    .accessibility_label(|| Some("Auto-sync remote copies".into()))
                    .on_press(move || {
                        host.set_screen_clipboard_sync(!untracked(|| host.screen_clipboard_sync()));
                    })
                    .nav_focus_in_trap(3, 10, false, move || {
                        host.set_screen_clipboard_sync(!untracked(|| host.screen_clipboard_sync()));
                        true
                    })
                    .child(view().text_color(|| theme().muted_foreground).child(icon_of(|| Icon::Refresh, 13.0)))
                    .child(label("Auto-sync remote copies", Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
                    .child(when(synced, || {
                        view().text_color(|| theme().foreground).child(icon_of(|| Icon::Check, 13.0))
                    }));
                view()
                    .w(px(236.0))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(|| corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_lg()
                    .child(label("Clipboard", Type::Meta).px_2().py_1().text_color(|| theme().muted_foreground))
                    .child(row(
                        0,
                        Icon::ClipboardPaste,
                        format!("Paste to {name}").into(),
                        "screen-clipboard-paste",
                        Rc::new(move || host.paste_local_clipboard_to_screen(true)),
                    ))
                    .child(row(
                        1,
                        Icon::Onward,
                        format!("Send to {name}").into(),
                        "screen-clipboard-push",
                        Rc::new(move || host.paste_local_clipboard_to_screen(false)),
                    ))
                    .child(row(
                        2,
                        Icon::Copy,
                        format!("Copy from {name}").into(),
                        "screen-clipboard-pull",
                        Rc::new(move || host.pull_remote_clipboard(true)),
                    ))
                    .child(view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border))
                    .child(sync_row)
            },
        )
    };
    animate_popover(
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
            .child(dynamic(menu)),
        Placement::Bottom,
        Align::End,
    )
    .into_element()
}

/// Header popover / system menu for OS-aware remote keyboard shortcuts (including chords that the
/// local OS or window manager normally intercepts, such as Switch app, Spotlight/Start, or Close tab).
fn shortcuts_control(host: Host, looking: impl Fn() -> Looking + Copy + 'static) -> impl IntoElement {
    let listed = signal(false);
    let trigger = if is_desktop() {
        small_icon_button(Icon::Command, || "Keyboard shortcuts".into())
    } else {
        small_icon_button_sized(Icon::Command, mobile_hud_button_height(), || "Keyboard shortcuts".into())
            .rounded_full()
    }
    .test_id("screen-shortcuts-menu")
    .selected(move || listed.get())
    .nav_focus_in_trap(0, 20, false, move || {
        listed.update(|open| *open = !*open);
        true
    });
    let entries = move || {
        let is_mac = looking().is_macos();
        let edit = [
            ("undo", "Undo", if is_mac { "\u{2318}Z" } else { "Ctrl+Z" }),
            ("redo", "Redo", if is_mac { "\u{21e7}\u{2318}Z" } else { "Ctrl+Y" }),
            ("select_all", "Select all", if is_mac { "\u{2318}A" } else { "Ctrl+A" }),
            ("find", "Find", if is_mac { "\u{2318}F" } else { "Ctrl+F" }),
            ("save", "Save", if is_mac { "\u{2318}S" } else { "Ctrl+S" }),
        ];
        let system = [
            ("switch_app", "Switch app", if is_mac { "\u{2318}Tab" } else { "Alt+Tab" }),
            ("launcher", if is_mac { "Spotlight" } else { "Start menu" }, if is_mac { "\u{2318}Space" } else { "Win" }),
            ("close_tab", "Close remote tab", if is_mac { "\u{2318}W" } else { "Ctrl+W" }),
            ("refresh", "Refresh", if is_mac { "\u{2318}R" } else { "F5" }),
            ("interrupt", "Interrupt", "Ctrl+C"),
        ];
        (edit, system)
    };
    if !is_desktop() {
        let items = move || {
            let (edit, system) = entries();
            vec![
                MenuButtonItem::section(
                    "Editing",
                    edit.into_iter().map(|(id, name, keys)| MenuButtonItem::new(id, format!("{name} ({keys})"))),
                ),
                MenuButtonItem::section(
                    "System",
                    system.into_iter().map(|(id, name, keys)| MenuButtonItem::new(id, format!("{name} ({keys})"))),
                ),
            ]
        };
        let pick = move |key: &str| send_named_shortcut(host, looking, key);
        return system_menu(|| "Keyboard shortcuts".into(), items, pick, trigger).into_element();
    }
    let menu = move || {
        let (edit, system) = untracked(entries);
        focus_scope(
            NavZone::Session,
            move || listed.get(),
            true,
            Some(Rc::new(move || {
                listed.set(false);
                true
            })),
            move || {
                let row = move |row_idx: u8, id: &'static str, title: &'static str, keys: &'static str| {
                    crate::ui::pressable()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_2()
                        .h(px(ROW_HEIGHT))
                        .rounded(|| corner(Corner::Small))
                        .hover(|s| s.bg(|| theme().muted))
                        .test_id(&format!("screen-shortcut-{id}"))
                        .accessibility_label(move || Some(SharedString::from(format!("{title} ({keys})"))))
                        .on_press(move || {
                            listed.set(false);
                            send_named_shortcut(host, looking, id);
                        })
                        .nav_focus_in_trap(row_idx, 10, row_idx == 0, move || {
                            listed.set(false);
                            send_named_shortcut(host, looking, id);
                            true
                        })
                        .child(label(title, Type::Step).number_of_lines(1))
                        .child(label(keys, Type::Micro).text_color(|| theme().muted_foreground).number_of_lines(1))
                };
                let mut list = view()
                    .w(px(236.0))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(|| corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
                    .shadow_lg()
                    .child(label("Shortcuts", Type::Meta).px_2().py_1().text_color(|| theme().muted_foreground));
                let mut row_idx = 0_u8;
                for (id, title, keys) in edit {
                    list = list.child(row(row_idx, id, title, keys));
                    row_idx = row_idx.saturating_add(1);
                }
                list = list.child(view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border));
                for (id, title, keys) in system {
                    list = list.child(row(row_idx, id, title, keys));
                    row_idx = row_idx.saturating_add(1);
                }
                list
            },
        )
    };
    animate_popover(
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
            .child(dynamic(menu)),
        Placement::Bottom,
        Align::End,
    )
    .into_element()
}

fn viewer(desk: Desk, host: Host) -> impl IntoElement {
    let looking = move || host.looking().unwrap_or_default();
    let face = face_id(host);
    let remote_controls = RemoteControls::new();
    // Desktop keeps the compact text, key, and clipboard strip open by default; mobile uses the
    // floating thumb-zone HUD and live keyboard bar instead for maximum canvas height.
    let (controls_open, full) = (signal(is_desktop()), signal(false));
    let input_focused = signal(false);
    let password_field = element_ref();
    let live_field = element_ref();
    let sees = move || looking().refused().is_none();

    // Suspend Icebow's global keyboard shortcuts while the remote screen canvas captures hardware
    // keys so chords like Cmd/Ctrl+K, N, T, F, P, and Escape go straight to the remote computer.
    if let Some(kb) = crate::keybindings::current_keybindings() {
        let capturing =
            computed(move || sees() && looking().size().is_some() && !looking().locked() && !input_focused.get());
        effect(move || kb.set_remote_screen_capturing(capturing.get()));
        cleanup(move || kb.set_remote_screen_capturing(false));
    }

    // Release any active drag lock if the viewer unmounts cleanly.
    cleanup(move || {
        let current = untracked(looking);
        remote_controls.release_drag_lock(host, &current);
    });

    let was_locked = stored(false);
    effect(move || {
        let locked = looking().locked();
        let prev = was_locked.replace(locked);
        if prev && !locked {
            face.unlocked();
        } else if !prev && locked {
            remote_controls.reset_zoom(host);
            remote_controls.mobile_typing.set(false);
            remote_controls.guide_open.set(false);
        }
    });

    focus_scope(
        NavZone::Session,
        move || !full.get(),
        true,
        Some(Rc::new(move || {
            host.stop_looking();
            true
        })),
        move || {
            let middle = host_control(desk, host);
            let tools = view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child(when(
                    move || looking().asked() && !looking().locked() && sees(),
                    move || {
                        let words =
                            move || SharedString::from(if looking().whole() { "The question" } else { "Whole screen" });
                        button(Variant::Default, Size::Sm, words)
                            .on_press(move || {
                                remote_controls.reset_zoom(host);
                                host.see_whole_screen(!looking().whole());
                            })
                            .nav_focus_in_trap(0, 10, false, move || {
                                remote_controls.reset_zoom(host);
                                host.see_whole_screen(!looking().whole());
                                true
                            })
                    },
                ))
                .child(when(
                    move || is_desktop() && sees() && !looking().locked(),
                    move || shortcuts_control(host, looking),
                ))
                .child(when(move || is_desktop() && sees() && !looking().locked(), move || clipboard_control(host)))
                .child(when(
                    move || is_desktop() && sees() && !looking().locked(),
                    move || {
                        small_icon_button(Icon::Keyboard, || "Text & keys".into())
                            .test_id("screen-toggle-controls")
                            .selected(move || controls_open.get())
                            .style_when(
                                move || controls_open.get(),
                                |s| s.bg(|| nsh_base::theme().muted).text_color(|| nsh_base::theme().foreground),
                            )
                            .on_press(move || controls_open.update(|open| *open = !*open))
                            .nav_focus_in_trap(0, 40, false, move || {
                                controls_open.update(|open| *open = !*open);
                                true
                            })
                    },
                ))
                .child(when(
                    move || sees() && !looking().locked(),
                    move || controls_guide_button(looking, remote_controls),
                ))
                .child(when(sees, move || {
                    small_icon_button(Icon::Expand, || "Full screen".into())
                        .on_press(move || full.set(true))
                        .nav_focus_in_trap(0, 60, false, move || {
                            full.set(true);
                            true
                        })
                }));
            let picture = when(sees, move || {
                screen_picture(
                    move || looking().source(),
                    move || looking().frame_geometry(),
                    remote_controls.zoom,
                    move || remote_controls.mode.get(),
                    remote_controls.cursor,
                    remote_controls.drag_locked,
                    move |action| {
                        if matches!(action, ScreenAction::Focus | ScreenAction::Click { .. }) {
                            input_focused.set(false);
                        }
                        handle_screen_action(host, looking, remote_controls, action, password_field);
                    },
                    move || !full.get() && looking().size().is_some() && !looking().locked() && !input_focused.get(),
                )
            });
            let stage = view()
                .flex_1()
                .min_h(px(0.0))
                .relative()
                .bg(|| theme().muted)
                .child(picture)
                .child(zoom_reset_pill(host, remote_controls))
                .child(clipboard_status_pill(host))
                .child(mobile_thumb_hud(host, looking, remote_controls, input_focused, live_field))
                .child(mobile_guide_overlay(looking, remote_controls))
                .child(screen_status(host, looking));
            let face_bar = when(
                move || {
                    unlock::keeps()
                        && sees()
                        && looking().size().is_some()
                        && !looking().locked()
                        && !controls_open.get()
                        && !full.get()
                },
                move || {
                    let setup = when(
                        move || face.setup.get(),
                        move || {
                            let field = secret_field(
                                "Password for Face ID",
                                "Computer password",
                                || "Save",
                                || true,
                                true,
                                None,
                                move |password| face.save(password),
                                None::<fn()>,
                            );
                            view().flex_row().items_center().justify_center().gap_2().w_full().child(field).child(
                                button(Variant::Default, Size::Sm, "Cancel")
                                    .on_press(move || face.setup.set(false))
                                    .nav_focus_in_trap(2, 40, false, move || {
                                        face.setup.set(false);
                                        true
                                    }),
                            )
                        },
                    );
                    let action = when(
                        move || !face.setup.get(),
                        move || {
                            view()
                                .flex_row()
                                .justify_center()
                                .child(when(
                                    move || face.kept.get(),
                                    move || {
                                        button(Variant::Default, Size::Sm, "Forget password")
                                            .on_press(move || face.forget())
                                            .nav_focus_in_trap(2, 40, false, move || {
                                                face.forget();
                                                true
                                            })
                                    },
                                ))
                                .child(when(
                                    move || !face.kept.get(),
                                    move || {
                                        button(Variant::Default, Size::Sm, "Save password for Face ID")
                                            .on_press(move || face.setup.set(true))
                                            .nav_focus_in_trap(2, 40, false, move || {
                                                face.setup.set(true);
                                                true
                                            })
                                    },
                                ))
                        },
                    );
                    view().items_center().gap_2().child(setup).child(action)
                },
            );
            let body = view()
                .flex_1()
                .gap_2()
                .px_2p5()
                .py_2()
                .child(stage)
                .child(face_bar)
                .child(when(
                    move || !full.get(),
                    move || mobile_keyboard_bar(host, looking, remote_controls, input_focused, live_field),
                ))
                .child(when(
                    move || !full.get(),
                    move || {
                        typed_in(host, face, looking, remote_controls, controls_open, input_focused, password_field)
                    },
                ))
                .child(when(
                    move || full.get(),
                    move || {
                        full_screen(
                            host,
                            face,
                            looking,
                            remote_controls,
                            input_focused,
                            full,
                            password_field,
                            live_field,
                        )
                    },
                ));
            result_frame_with(
                Icon::Screen,
                "Screen",
                "",
                Some(middle),
                move || host.stop_looking(),
                tools,
                Vec::new(),
                body,
            )
        },
    )
}

/// Compact quick-key, sticky-modifier, right-click, and scroll strip for touch and desktop convenience.
fn quick_keys_strip(
    host: Host,
    looking: impl Fn() -> Looking + Copy + 'static,
    controls: RemoteControls,
    mobile_accessory: bool,
) -> impl IntoElement {
    let send_key = move |key: Key| {
        let modifiers = controls.take_modifiers();
        if host.screen_control() {
            host.send_screen_input([Call::Press { key, modifiers }]);
        } else if modifiers.is_empty() && is_legacy_key(key) {
            host.send_screen_input([plain_press(key)]);
        }
    };
    let send_scroll = move |dy: f64| {
        let (x, y) = controls.active_point();
        if let Some(call) = untracked(|| looking().scroll_display(x, y, 0.0, dy)) {
            host.send_screen_input([call]);
        }
    };
    let cap = |order: u16, caption: &'static str, name: &'static str, key: Key, mono: bool| {
        key_button(caption, name, mono).on_press(move || send_key(key)).nav_focus_in_trap(3, order, false, move || {
            send_key(key);
            true
        })
    };
    let is_mac = move || looking().is_macos();
    let right_click_btn = when(
        move || !mobile_accessory,
        move || {
            key_toggle_button("Right-click", "Right-click next tap", move || controls.right_click.get())
                .test_id("screen-right-click-toggle")
                .on_press(move || controls.right_click.update(|armed| *armed = !*armed))
                .nav_focus_in_trap(3, 10, false, move || {
                    controls.right_click.update(|armed| *armed = !*armed);
                    true
                })
        },
    );
    let mobile_clipboard = when(
        move || mobile_accessory,
        move || {
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(
                    small_icon_button(Icon::ClipboardPaste, || "Paste clipboard".into())
                        .test_id("screen-mobile-paste")
                        .on_press(move || host.paste_local_clipboard_to_screen(true)),
                )
                .child(
                    small_icon_button(Icon::Copy, || "Copy remote clipboard".into())
                        .test_id("screen-mobile-copy")
                        .on_press(move || host.pull_remote_clipboard(true)),
                )
                .child(key_bar_divider())
        },
    );
    let primary_btn = when(is_mac, move || {
        key_toggle_button("\u{2318}", "Command modifier", move || controls.modifiers.get().primary)
            .test_id("screen-mod-primary")
            .on_press(move || controls.modifiers.update(|m| m.primary = !m.primary))
            .nav_focus_in_trap(3, 30, false, move || {
                controls.modifiers.update(|m| m.primary = !m.primary);
                true
            })
    });
    let win_ctrl_btn = when(
        move || !is_mac(),
        move || {
            key_toggle_button("Ctrl", "Control modifier", move || controls.modifiers.get().primary)
                .test_id("screen-mod-primary")
                .on_press(move || controls.modifiers.update(|m| m.primary = !m.primary))
                .nav_focus_in_trap(3, 30, false, move || {
                    controls.modifiers.update(|m| m.primary = !m.primary);
                    true
                })
        },
    );
    let mac_ctrl_btn = when(is_mac, move || {
        key_toggle_button("Ctrl", "Control modifier", move || controls.modifiers.get().ctrl)
            .test_id("screen-mod-ctrl")
            .on_press(move || controls.modifiers.update(|m| m.ctrl = !m.ctrl))
            .nav_focus_in_trap(3, 31, false, move || {
                controls.modifiers.update(|m| m.ctrl = !m.ctrl);
                true
            })
    });
    let alt_btn = key_toggle_button("Alt", "Alt or Option modifier", move || controls.modifiers.get().alt)
        .test_id("screen-mod-alt")
        .on_press(move || controls.modifiers.update(|m| m.alt = !m.alt))
        .nav_focus_in_trap(3, 32, false, move || {
            controls.modifiers.update(|m| m.alt = !m.alt);
            true
        });
    let shift_btn = key_toggle_button("Shift", "Shift modifier", move || controls.modifiers.get().shift)
        .test_id("screen-mod-shift")
        .on_press(move || controls.modifiers.update(|m| m.shift = !m.shift))
        .nav_focus_in_trap(3, 33, false, move || {
            controls.modifiers.update(|m| m.shift = !m.shift);
            true
        });
    scroll().horizontal().scrollbar(false).max_w(relative(1.0)).child(
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .px_1()
            .child(mobile_clipboard)
            .child(right_click_btn)
            .child(
                small_icon_button(Icon::ChevronHigh, || "Scroll up".into())
                    .test_id("screen-scroll-up")
                    .on_press(move || send_scroll(-BUTTON_SCROLL_DELTA))
                    .nav_focus_in_trap(3, 20, false, move || {
                        send_scroll(-BUTTON_SCROLL_DELTA);
                        true
                    }),
            )
            .child(
                small_icon_button(Icon::ChevronLow, || "Scroll down".into())
                    .test_id("screen-scroll-down")
                    .on_press(move || send_scroll(BUTTON_SCROLL_DELTA))
                    .nav_focus_in_trap(3, 21, false, move || {
                        send_scroll(BUTTON_SCROLL_DELTA);
                        true
                    }),
            )
            .child(key_bar_divider())
            .child(primary_btn)
            .child(win_ctrl_btn)
            .child(mac_ctrl_btn)
            .child(alt_btn)
            .child(shift_btn)
            .child(key_bar_divider())
            .child(cap(40, "Esc", "Escape", Key::Escape, false))
            .child(cap(41, "Tab", "Tab", Key::Tab, false))
            .child(cap(42, "Del", "Backspace", Key::Delete, false))
            .child(cap(43, "Return", "Return", Key::Return, false))
            .child(key_bar_divider())
            .child(
                small_icon_button(Icon::ChevronLeft, || "Left arrow".into())
                    .on_press(move || send_key(Key::Left))
                    .nav_focus_in_trap(3, 50, false, move || {
                        send_key(Key::Left);
                        true
                    }),
            )
            .child(
                small_icon_button(Icon::ChevronUp, || "Up arrow".into())
                    .on_press(move || send_key(Key::Up))
                    .nav_focus_in_trap(3, 51, false, move || {
                        send_key(Key::Up);
                        true
                    }),
            )
            .child(
                small_icon_button(Icon::ChevronDown, || "Down arrow".into())
                    .on_press(move || send_key(Key::Down))
                    .nav_focus_in_trap(3, 52, false, move || {
                        send_key(Key::Down);
                        true
                    }),
            )
            .child(
                small_icon_button(Icon::ChevronRight, || "Right arrow".into())
                    .on_press(move || send_key(Key::Right))
                    .nav_focus_in_trap(3, 53, false, move || {
                        send_key(Key::Right);
                        true
                    }),
            ),
    )
}

/// What is typed on the computer, under the picture of its screen: its password while it is
/// locked, with Face ID where this device keeps it, else a quiet text, quick-key, and clipboard
/// sharing dock (on desktop; mobile uses the live keyboard bar when unlocked).
fn typed_in(
    host: Host,
    face: FaceId,
    looking: impl Fn() -> Looking + Copy + 'static,
    remote_controls: RemoteControls,
    controls_open: Signal<bool>,
    input_focused: Signal<bool>,
    password_field: ElementRef,
) -> impl IntoElement {
    let locked = computed(move || looking().locked());
    let shown = move || looking().refused().is_none() && (locked.get() || (is_desktop() && controls_open.get()));
    when(shown, move || {
        let name = move || host.host_name().unwrap_or_else(|| "The computer".into());
        let lock_heading = move || -> SharedString { format!("{} is locked", name()).into() };
        let is_locked = move || locked.get();
        let invites = move || {
            if locked.get() {
                "Its password".to_owned()
            } else if !remote_controls.modifiers.get().is_empty() {
                "Type a key for shortcut\u{2026}".to_owned()
            } else {
                format!("Type on {}\u{2026}", name())
            }
        };
        let acts = move || if locked.get() { "Unlock" } else { "Type it" };
        let field = secret_field_with_focus(
            "Type on the computer",
            invites,
            acts,
            is_locked,
            locked.get_untracked() && !face.kept.get_untracked(),
            Some(&password_field),
            move |text| {
                let locked_now = locked.get_untracked();
                face.typed(&text, locked_now);
                if locked_now {
                    host.send_screen_input([Call::Type { text }, plain_press(Key::Return)]);
                } else {
                    let modifiers = remote_controls.take_modifiers();
                    if !modifiers.is_empty() && host.screen_control() && text.chars().count() == 1 {
                        host.send_screen_input([Call::Hotkey { key: text, modifiers }]);
                    } else {
                        host.send_screen_input([Call::Type { text }]);
                    }
                }
            },
            Some(move || {
                if !locked.get_untracked() {
                    let modifiers = remote_controls.take_modifiers();
                    host.send_screen_input([Call::Press { key: Key::Return, modifiers }]);
                }
            }),
            Some(move |focused| input_focused.set(focused)),
        );

        let paste_btn = when(
            move || !locked.get(),
            move || {
                icon_button(Icon::ClipboardPaste, "Paste clipboard to remote computer")
                    .test_id("screen-quick-paste")
                    .on_press(move || host.paste_local_clipboard_to_screen(true))
                    .nav_focus_in_trap(2, 30, false, move || {
                        host.paste_local_clipboard_to_screen(true);
                        true
                    })
            },
        );
        let copy_btn = when(
            move || !locked.get(),
            move || {
                icon_button(Icon::Copy, "Copy from remote computer clipboard")
                    .test_id("screen-quick-copy")
                    .on_press(move || host.pull_remote_clipboard(true))
                    .nav_focus_in_trap(2, 31, false, move || {
                        host.pull_remote_clipboard(true);
                        true
                    })
            },
        );
        let controls = view()
            .flex_row()
            .items_center()
            .justify_center()
            .gap_1p5()
            .w_full()
            .child(field)
            .child(paste_btn)
            .child(copy_btn);
        let lock_header = when(is_locked, move || {
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .max_w(relative(1.0))
                .px_3()
                .text_color(|| nsh_base::theme().muted_foreground)
                .child(view().flex_shrink_0().child(icon_of(|| Icon::Lock, 14.0)))
                .child(label(lock_heading, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        });
        let unlocked_keys =
            when(move || !locked.get(), move || quick_keys_strip(host, looking, remote_controls, false));
        let gesture_hint = when(
            move || !locked.get(),
            move || {
                let text = move || -> SharedString {
                    if remote_controls.right_click.get() {
                        "Next click will right-click".into()
                    } else {
                        "Click, drag, right-click, scroll, pinch to zoom, or press shortcuts directly".into()
                    }
                };
                label(text, Type::Micro).text_center().text_color(|| theme().muted_foreground)
            },
        );
        let face_id = when(
            move || face.kept.get() && locked.get(),
            move || {
                button(Variant::Primary, Size::Sm, "Unlock with Face ID")
                    .on_press(move || face.unlock())
                    .nav_focus_in_trap(4, 10, true, move || {
                        face.unlock();
                        true
                    })
            },
        );
        let remember_face = when(
            move || unlock::keeps() && !face.kept.get() && locked.get(),
            move || {
                check_option(
                    "Save password for Face ID",
                    move || face.remember.get(),
                    move |checked| face.remember.set(checked),
                )
            },
        );
        view()
            .items_center()
            .gap_1p5()
            .pb_1()
            .child(lock_header)
            .child(controls)
            .child(unlocked_keys)
            .child(gesture_hint)
            .child(face_id)
            .child(remember_face)
    })
}

/// The picture of the computer's screen filling the window, over everything; on a computer the
/// window takes the whole screen too, and gives it back as it was once this ends, as it does when
/// the window leaves full screen by other means.
#[allow(clippy::too_many_arguments)]
fn full_screen(
    host: Host,
    face: FaceId,
    looking: impl Fn() -> Looking + Copy + 'static,
    remote_controls: RemoteControls,
    input_focused: Signal<bool>,
    full: Signal<bool>,
    password_field: ElementRef,
    live_field: ElementRef,
) -> impl IntoElement {
    let window = current_window();
    let was = window.state().map(|state| state.mode);
    let takes_window = is_desktop() && was != Some(WindowMode::FullScreen);
    let back = was.unwrap_or(WindowMode::Normal);
    if takes_window {
        let entered = std::cell::Cell::new(false);
        window.set_mode(WindowMode::FullScreen);
        window.on_mode_change(move |mode, _| {
            if mode == WindowMode::FullScreen {
                entered.set(true);
            } else if entered.get() {
                let _ = full.try_set(false);
            }
        });
    }
    let window = stored(window);
    if takes_window {
        cleanup(move || {
            let _ = window.try_with(|window| {
                if window.state().is_some_and(|state| state.mode == WindowMode::FullScreen) {
                    window.set_mode(back);
                }
            });
        });
    }
    let leave = move || {
        if takes_window {
            window.with(|window| window.set_mode(back));
        }
        full.set(false);
    };
    // Start full screen with the desktop dock tucked away unless locked so the remote screen fills edge to edge.
    let full_controls = signal(false);
    focus_scope(
        NavZone::Session,
        || true,
        true,
        Some(Rc::new(move || {
            leave();
            true
        })),
        move || {
            let picture = screen_picture(
                move || looking().source(),
                move || looking().frame_geometry(),
                remote_controls.zoom,
                move || remote_controls.mode.get(),
                remote_controls.cursor,
                remote_controls.drag_locked,
                move |action| {
                    if matches!(action, ScreenAction::Focus | ScreenAction::Click { .. }) {
                        input_focused.set(false);
                    }
                    handle_screen_action(host, looking, remote_controls, action, password_field);
                },
                move || looking().size().is_some() && !looking().locked() && !input_focused.get(),
            )
            .bg(|| nsh_base::theme().background.opacity(0.0));
            let under = view()
                .absolute()
                .left_0()
                .right_0()
                .bottom(move || px(16.0 + keyboard_height().0))
                .items_center()
                .px_3()
                .pointer_events(PointerEvents::BoxNone)
                .child(when(
                    move || looking().locked() || (is_desktop() && full_controls.get()),
                    move || {
                        view()
                            .max_w(px(560.0))
                            .w_full()
                            .px_3()
                            .pt_2p5()
                            .pb_1p5()
                            .rounded(|| corner(Corner::Large))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().card)
                            .shadow_lg()
                            .child(typed_in(
                                host,
                                face,
                                looking,
                                remote_controls,
                                full_controls,
                                input_focused,
                                password_field,
                            ))
                    },
                ))
                .child(when(
                    move || {
                        !is_desktop()
                            && !looking().locked()
                            && (remote_controls.mobile_typing.get() || input_focused.get())
                    },
                    move || {
                        view()
                            .w_full()
                            .px_2p5()
                            .py_1p5()
                            .rounded(|| corner(Corner::Large))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().card)
                            .shadow_lg()
                            .child(mobile_keyboard_bar(host, looking, remote_controls, input_focused, live_field))
                    },
                ));
            let body = view()
                .flex_1()
                .relative()
                .child(picture)
                .child(zoom_reset_pill(host, remote_controls))
                .child(clipboard_status_pill(host))
                .child(mobile_thumb_hud(host, looking, remote_controls, input_focused, live_field))
                .child(mobile_guide_overlay(looking, remote_controls))
                .child(under);
            let corner_tools = view()
                .flex_row()
                .gap_2()
                .child(when(
                    move || is_desktop() && !looking().locked(),
                    move || {
                        icon_button(Icon::ClipboardPaste, "Paste clipboard")
                            .bg(|| nsh_base::theme().card)
                            .shadow_lg()
                            .on_press(move || host.paste_local_clipboard_to_screen(true))
                            .nav_focus_in_trap(0, 10, false, move || {
                                host.paste_local_clipboard_to_screen(true);
                                true
                            })
                    },
                ))
                .child(when(
                    move || is_desktop() && !looking().locked(),
                    move || {
                        icon_button(Icon::Copy, "Copy remote clipboard")
                            .bg(|| nsh_base::theme().card)
                            .shadow_lg()
                            .on_press(move || host.pull_remote_clipboard(true))
                            .nav_focus_in_trap(0, 20, false, move || {
                                host.pull_remote_clipboard(true);
                                true
                            })
                    },
                ))
                .child(when(
                    move || is_desktop() && !looking().locked(),
                    move || {
                        icon_button(Icon::Keyboard, "Text & keys")
                            .bg(|| nsh_base::theme().card)
                            .shadow_lg()
                            .on_press(move || full_controls.update(|open| *open = !*open))
                            .nav_focus_in_trap(0, 30, false, move || {
                                full_controls.update(|open| *open = !*open);
                                true
                            })
                    },
                ))
                .child(when(
                    move || !is_desktop() && !looking().locked(),
                    move || {
                        icon_button(Icon::About, "How to control").bg(|| nsh_base::theme().card).shadow_lg().on_press(
                            move || {
                                remote_controls.guide_open.update(|open| *open = !*open);
                                haptic(Haptic::Selection);
                            },
                        )
                    },
                ))
                .child(
                    icon_button(Icon::Shrink, "Leave full screen")
                        .bg(|| nsh_base::theme().card)
                        .shadow_lg()
                        .on_press(leave)
                        .nav_focus_in_trap(0, 40, true, move || {
                            leave();
                            true
                        }),
                );
            filling("The computer\u{2019}s screen", corner_tools, body, leave)
        },
    )
}

#[derive(Clone, Copy)]
struct FaceId {
    host: Host,
    kept: Signal<bool>,
    remember: Signal<bool>,
    sent: Stored<Option<String>>,
    setup: Signal<bool>,
}

fn face_id(host: Host) -> FaceId {
    let kept = signal(false);
    if unlock::keeps()
        && let Some(computer) = host.host_id().map(|id| id.0)
    {
        spawn(async move {
            if off_thread(move || unlock::kept(&computer)).await == Some(true) {
                let _ = kept.try_set(true);
            }
        });
    }
    FaceId { host, kept, remember: signal(true), sent: stored(None), setup: signal(false) }
}

impl FaceId {
    fn typed(&self, text: &str, locked: bool) {
        let keeps = unlock::keeps() && !self.kept.get_untracked() && self.remember.get_untracked() && locked;
        self.sent.replace(keeps.then(|| text.to_owned()));
    }

    fn unlocked(&self) {
        if let Some(password) = self.sent.replace(None) {
            self.save(password);
        }
    }

    fn save(&self, password: String) {
        let Some(computer) = self.host.host_id().map(|id| id.0) else { return };
        self.setup.set(false);
        let face = *self;
        spawn(async move {
            match off_thread(move || unlock::keep(&computer, &password)).await {
                Some(Ok(())) => {
                    let _ = face.kept.try_set(true);
                }
                Some(Err(why)) => face.host.say(why),
                None => {}
            }
        });
    }

    fn unlock(&self) {
        let Some(computer) = self.host.host_id().map(|id| id.0) else { return };
        let face = *self;
        spawn(async move {
            match off_thread(move || unlock::recall(&computer, "Unlock your computer")).await {
                Some(Ok(Some(password))) => {
                    if face.host.looking().is_some() {
                        face.host.send_screen_input([Call::Type { text: password }, plain_press(Key::Return)]);
                    }
                }
                Some(Err(why)) => face.host.say(why),
                Some(Ok(None)) | None => {}
            }
        });
    }

    fn forget(&self) {
        self.kept.set(false);
        if let Some(computer) = self.host.host_id().map(|id| id.0) {
            spawn(async move {
                let _ = off_thread(move || unlock::forget(&computer)).await;
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mobile_controls_guide_opens_and_dismisses_cleanly() {
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn GuideBench() -> impl IntoElement {
            let controls = RemoteControls::new();
            let looking = Looking::default;
            crate::app_window().id("guide").open(true).content(move || {
                view()
                    .w(px(390.0))
                    .h(px(760.0))
                    .relative()
                    .child(controls_guide_button(looking, controls))
                    .child(mobile_guide_overlay(looking, controls))
            })
        }

        let mut config = EngineConfig::new(Root::of::<GuideBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.viewport = nsh_core::Size::new(Points(390.0), Points(760.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:screen-controls-guide").unwrap();
        app.press("id:screen-controls-guide").unwrap();
        app.wait_for("text:Trackpad mode (default)").unwrap();
        app.wait_for("text:2-finger tap").unwrap();
        app.press("id:screen-guide-dismiss").unwrap();
        app.wait_until("guide dismissed", std::time::Duration::from_secs(2), |screen| {
            screen.layout("id:screen-mobile-guide-overlay").ok().flatten().is_none()
        })
        .unwrap();
    }
}
