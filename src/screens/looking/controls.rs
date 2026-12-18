//! Remote screen input state, pointer/keyboard dispatch, controls guide, mobile thumb HUD,
//! clipboard/shortcuts popovers, and quick-key strip.

use std::rc::Rc;

use icebow_proto::{Call, Key, KeyModifiers, MouseButton, PointerPhase};
use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::{Haptic, HapticImpact, prelude::*};

use crate::{
    host::Host,
    keybindings::{NavZone, focus_scope},
    looking::{Looking, ZoomView},
    ui::{
        Corner, INSTANT, Icon, Ink, NavFocusable, RemoteKey, ScreenAction, ScreenInputMode, Size, Type, Variant,
        animate_popover, button, corner, corner_icon_button_of, icon_of, ink, key_bar_divider, key_button,
        key_toggle_button, label, live_text_field, small, small_icon_button, small_icon_button_sized, system_menu,
    },
};

pub(super) const ROW_HEIGHT: f32 = 32.0;

const BUTTON_SCROLL_DELTA: f64 = 180.0;

#[derive(Clone, Copy)]
pub(super) struct RemoteControls {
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
    pub(super) fn new() -> Self {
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

    pub(super) fn mode(self) -> ScreenInputMode {
        self.mode.get()
    }

    pub(super) fn cursor(self) -> Signal<(f64, f64)> {
        self.cursor
    }

    pub(super) fn drag_locked(self) -> Signal<bool> {
        self.drag_locked
    }

    pub(super) fn zoom(self) -> Signal<ZoomView> {
        self.zoom
    }

    fn is_drag_locked(self) -> bool {
        self.drag_locked.get()
    }

    fn set_drag_locked(self, locked: bool) {
        self.drag_locked.set(locked);
    }

    fn is_hud_shown(self) -> bool {
        self.hud_shown.get()
    }

    fn set_hud_shown(self, shown: bool) {
        self.hud_shown.set(shown);
    }

    pub(super) fn is_mobile_typing(self) -> bool {
        self.mobile_typing.get()
    }

    fn set_mobile_typing(self, typing: bool) {
        self.mobile_typing.set(typing);
    }

    fn is_guide_open(self) -> bool {
        self.guide_open.get()
    }

    fn set_guide_open(self, open: bool) {
        self.guide_open.set(open);
    }

    pub(super) fn toggle_guide(self) {
        self.guide_open.update(|open| *open = !*open);
    }

    pub(super) fn dismiss_overlays(self) {
        self.mobile_typing.set(false);
        self.guide_open.set(false);
    }

    pub(super) fn is_right_click_armed(self) -> bool {
        self.right_click.get()
    }

    fn toggle_right_click(self) {
        self.right_click.update(|armed| *armed = !*armed);
    }

    fn consume_right_click(self) -> bool {
        if self.right_click.get_untracked() {
            self.right_click.set(false);
            true
        } else {
            false
        }
    }

    pub(super) fn modifiers(self) -> KeyModifiers {
        self.modifiers.get()
    }

    fn update_modifiers(self, update: impl FnOnce(&mut KeyModifiers)) {
        self.modifiers.update(update);
    }

    pub(super) fn take_modifiers(self) -> KeyModifiers {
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

    pub(super) fn reset_zoom(self, host: Host) {
        let reset = ZoomView::default();
        self.zoom.set(reset);
        host.set_screen_zoom(reset);
        if !is_desktop() {
            haptic(Haptic::Selection);
        }
    }

    pub(super) fn release_drag_lock(self, host: Host, looking: &Looking) {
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

pub(super) fn plain_press(key: Key) -> Call {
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

pub(super) fn handle_screen_action(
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
            if button == MouseButton::Left && controls.consume_right_click() {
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
        ScreenAction::DragLockChanged(locked) => controls.set_drag_locked(locked),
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
pub(super) fn zoom_reset_pill(host: Host, controls: RemoteControls) -> impl IntoElement {
    let zoomed = move || controls.zoom().get().is_zoomed();
    when(zoomed, move || {
        let caption = move || -> SharedString {
            let s = controls.zoom().get().scale;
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
pub(super) fn controls_guide_button(
    looking: impl Fn() -> Looking + Copy + 'static,
    controls: RemoteControls,
) -> impl IntoElement {
    let trigger = small_icon_button(Icon::About, || "How to control".into())
        .test_id("screen-controls-guide")
        .selected(move || controls.is_guide_open())
        .nav_focus_in_trap(0, 50, false, move || {
            controls.toggle_guide();
            true
        });
    if !is_desktop() {
        return trigger
            .on_press(move || {
                controls.toggle_guide();
                haptic(Haptic::Selection);
            })
            .into_element();
    }
    let panel = move || {
        let is_mac_remote = untracked(|| looking().is_macos());
        focus_scope(
            NavZone::Session,
            move || controls.is_guide_open(),
            true,
            Some(Rc::new(move || {
                controls.set_guide_open(false);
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
                                    .on_press(move || controls.set_guide_open(false))
                                    .nav_focus_in_trap(0, 10, true, move || {
                                        controls.set_guide_open(false);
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
            .open(move || Some(controls.is_guide_open()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    controls.set_guide_open(*open);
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
pub(super) fn mobile_guide_overlay(
    looking: impl Fn() -> Looking + Copy + 'static,
    controls: RemoteControls,
) -> impl IntoElement {
    when(
        move || !is_desktop() && controls.is_guide_open(),
        move || {
            let is_mac_remote = untracked(|| looking().is_macos());
            let dismiss = move || {
                controls.set_guide_open(false);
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
pub(super) fn mobile_thumb_hud(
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
            && !controls.is_mobile_typing()
            && !controls.is_guide_open()
            && !input_focused.get()
    };
    when(shown, move || {
        let is_trackpad = move || controls.mode() == ScreenInputMode::Trackpad;

        let expanded = when(
            move || controls.is_hud_shown(),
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
                    let locked = move || controls.is_drag_locked();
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
                    let armed = move || !is_trackpad() && controls.is_right_click_armed();
                    let name = move || -> SharedString {
                        if is_trackpad() { "Right-click at cursor".into() } else { "Right-click next tap".into() }
                    };
                    key_toggle_button("R-Click", "Right-click", armed)
                        .test_id("screen-mobile-right-click")
                        .accessibility_label(move || Some(name()))
                        .on_press(move || {
                            if is_trackpad() {
                                let (cx, cy) = controls.cursor().get_untracked();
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
                                controls.toggle_right_click();
                                haptic(Haptic::Selection);
                            }
                        })
                };

                let keyboard_btn =
                    hud_pill(|| Icon::Keyboard, || "Keys".into(), || "Open live keyboard".into(), || false, false)
                        .test_id("screen-mobile-keyboard")
                        .on_press(move || {
                            controls.set_mobile_typing(true);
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
                            controls.set_hud_shown(false);
                            haptic(Haptic::Selection);
                        });

                let status_hint = move || -> SharedString {
                    if controls.is_drag_locked() {
                        "Dragging \u{00b7} Glide to move \u{00b7} Tap to drop".into()
                    } else if is_trackpad() {
                        "Glide cursor \u{00b7} Tap click \u{00b7} 2-finger scroll \u{00b7} Guide".into()
                    } else if controls.is_right_click_armed() {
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
                                controls.set_guide_open(true);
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
            move || !controls.is_hud_shown(),
            move || {
                view().w_full().flex_row().justify_end().px_2p5().child(
                    corner_icon_button_of(|| Icon::ChevronUp, || "Show controls".into())
                        .test_id("screen-hud-expand")
                        .on_press(move || {
                            controls.set_hud_shown(true);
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
pub(super) fn mobile_keyboard_bar(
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
            && (controls.is_mobile_typing() || input_focused.get())
    };
    when(shown, move || {
        let name = move || host.host_name().unwrap_or_else(|| "computer".into());
        let invites = move || {
            if !controls.modifiers().is_empty() {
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
                controls.set_mobile_typing(false);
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
pub(super) fn clipboard_status_pill(host: Host) -> impl IntoElement {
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
pub(super) fn clipboard_control(host: Host) -> impl IntoElement {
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
pub(super) fn shortcuts_control(host: Host, looking: impl Fn() -> Looking + Copy + 'static) -> impl IntoElement {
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

/// Compact quick-key, sticky-modifier, right-click, and scroll strip for touch and desktop convenience.
pub(super) fn quick_keys_strip(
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
            key_toggle_button("Right-click", "Right-click next tap", move || controls.is_right_click_armed())
                .test_id("screen-right-click-toggle")
                .on_press(move || controls.toggle_right_click())
                .nav_focus_in_trap(3, 10, false, move || {
                    controls.toggle_right_click();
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
        key_toggle_button("\u{2318}", "Command modifier", move || controls.modifiers().primary)
            .test_id("screen-mod-primary")
            .on_press(move || controls.update_modifiers(|m| m.primary = !m.primary))
            .nav_focus_in_trap(3, 30, false, move || {
                controls.update_modifiers(|m| m.primary = !m.primary);
                true
            })
    });
    let win_ctrl_btn = when(
        move || !is_mac(),
        move || {
            key_toggle_button("Ctrl", "Control modifier", move || controls.modifiers().primary)
                .test_id("screen-mod-primary")
                .on_press(move || controls.update_modifiers(|m| m.primary = !m.primary))
                .nav_focus_in_trap(3, 30, false, move || {
                    controls.update_modifiers(|m| m.primary = !m.primary);
                    true
                })
        },
    );
    let mac_ctrl_btn = when(is_mac, move || {
        key_toggle_button("Ctrl", "Control modifier", move || controls.modifiers().ctrl)
            .test_id("screen-mod-ctrl")
            .on_press(move || controls.update_modifiers(|m| m.ctrl = !m.ctrl))
            .nav_focus_in_trap(3, 31, false, move || {
                controls.update_modifiers(|m| m.ctrl = !m.ctrl);
                true
            })
    });
    let alt_btn = key_toggle_button("Alt", "Alt or Option modifier", move || controls.modifiers().alt)
        .test_id("screen-mod-alt")
        .on_press(move || controls.update_modifiers(|m| m.alt = !m.alt))
        .nav_focus_in_trap(3, 32, false, move || {
            controls.update_modifiers(|m| m.alt = !m.alt);
            true
        });
    let shift_btn = key_toggle_button("Shift", "Shift modifier", move || controls.modifiers().shift)
        .test_id("screen-mod-shift")
        .on_press(move || controls.update_modifiers(|m| m.shift = !m.shift))
        .nav_focus_in_trap(3, 33, false, move || {
            controls.update_modifiers(|m| m.shift = !m.shift);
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
