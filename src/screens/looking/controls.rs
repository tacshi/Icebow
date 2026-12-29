//! Remote screen input state, pointer/keyboard dispatch, controls guide, mobile thumb HUD,
//! clipboard/shortcuts popovers, and quick-key strip.

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::{Call, Edge, Key, KeyModifiers, MouseButton, PointerPhase};
use nsh_base::{MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::{Haptic, HapticImpact, prelude::*};

use super::dialog::Dialog;
use crate::{
    host::Host,
    keybindings::{NavZone, focus_scope},
    looking::{Looking, ZoomView},
    ui::{
        INSTANT, Icon, Ink, NavFocusable, RemoteKey, ScreenAction, ScreenInputMode, Size, Type, Variant,
        animate_popover, button, corner_icon_button_of, icon_of, ink, key_bar_divider, key_button, key_toggle_button,
        label, live_text_field, small, small_icon_button, small_icon_button_sized, system_menu,
    },
};

pub(super) const ROW_HEIGHT: f32 = 32.0;

const BUTTON_SCROLL_DELTA: f64 = 180.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HudCorner {
    BottomRight,
    BottomLeft,
    TopLeft,
    TopRight,
}

impl HudCorner {
    fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }

    fn is_left(self) -> bool {
        matches!(self, Self::BottomLeft | Self::TopLeft)
    }

    fn expand_icon(self) -> Icon {
        if self.is_top() { Icon::ChevronDown } else { Icon::ChevronUp }
    }
}

#[derive(Clone, Copy)]
pub(super) struct RemoteControls {
    mode: Signal<ScreenInputMode>,
    cursor: Signal<(f64, f64)>,
    drag_locked: Signal<bool>,
    zoom: Signal<ZoomView>,
    hud_shown: Signal<bool>,
    hud_corner: Signal<HudCorner>,
    natural_scroll: Signal<bool>,
    mobile_typing: Signal<bool>,
    guide_open: Signal<bool>,
    right_click: Signal<bool>,
    modifiers: Signal<KeyModifiers>,
    last_point: Stored<(f64, f64)>,
    dialog: Dialog,
}

impl RemoteControls {
    pub(super) fn new() -> Self {
        Self {
            mode: signal(if is_desktop() { ScreenInputMode::Direct } else { ScreenInputMode::Trackpad }),
            cursor: signal((0.5, 0.5)),
            drag_locked: signal(false),
            zoom: signal(ZoomView::default()),
            hud_shown: signal(true),
            hud_corner: signal(HudCorner::BottomRight),
            natural_scroll: signal(false),
            mobile_typing: signal(false),
            guide_open: signal(false),
            right_click: signal(false),
            modifiers: signal(KeyModifiers::default()),
            last_point: stored((0.5, 0.5)),
            dialog: Dialog::new(),
        }
    }

    pub(super) fn is_natural_scroll(self) -> bool {
        self.natural_scroll.get()
    }

    fn toggle_natural_scroll(self) {
        self.natural_scroll.update(|v| *v = !*v);
    }

    fn hud_corner(self) -> HudCorner {
        self.hud_corner.get()
    }

    fn set_hud_corner(self, corner: HudCorner) {
        self.hud_corner.set(corner);
    }

    pub(super) fn mode(self) -> ScreenInputMode {
        self.dialog.mode().unwrap_or_else(|| self.mode.get())
    }

    fn mode_now(self) -> ScreenInputMode {
        untracked(|| self.mode())
    }

    /// What a touch does now, in a line above the floating controls.
    pub(super) fn hint(self) -> SharedString {
        if self.is_drag_locked() {
            tr("app.looking_controls.dragging_glide_to_move_tap_to_drop")
        } else if self.mode() == ScreenInputMode::Trackpad {
            tr("app.looking_controls.glide_cursor_tap_click_2_finger_scroll_g")
        } else if self.is_right_click_armed() {
            tr("app.looking_controls.direct_touch_next_tap_will_right_click")
        } else if self.dialog.is_shown() {
            tr("app.looking_controls.tap_the_dialog_directly")
        } else {
            tr("app.looking_controls.tap_click_hold_right_click_pinch_zoom_gu")
        }
    }

    pub(super) fn taps_from_ms(self) -> f64 {
        self.dialog.taps_from_ms()
    }

    /// Lets go of what was held or armed for what was on the screen before, when a system dialog
    /// comes, goes, or takes the place of another.
    pub(super) fn follow_dialog(self, host: Host, looking: &Looking) {
        if self.dialog.follow(looking) {
            self.release_drag_lock(host, looking);
            self.right_click.set(false);
        }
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

    /// Whether the floating controls show. Over a dialog they stay away from its buttons, if they
    /// `cover` the picture, until asked for.
    fn is_hud_shown(self, cover: impl Fn() -> bool) -> bool {
        let shown = self.hud_shown.get();
        self.dialog.hud(|| shown && !cover()).unwrap_or(shown)
    }

    fn set_hud_shown(self, shown: bool) {
        if !self.dialog.choose_hud(shown) {
            self.hud_shown.set(shown);
        }
    }

    /// Whether the taskbar or Dock can be opened: not over a dialog, and not on a host that only
    /// knows clicks.
    fn can_show_bar(self, host: Host) -> bool {
        host.screen_control() && !self.dialog.is_shown()
    }

    /// Opens a taskbar or Dock that hides itself, as the mouse does: by resting on its edge of the
    /// screen.
    fn show_bar(self, host: Host, looking: &Looking) {
        let (x, y) = match looking.bar_edge() {
            Edge::Bottom => (0.5, 1.0),
            Edge::Left => (0.0, 0.5),
            Edge::Right => (1.0, 0.5),
            Edge::Top => (0.5, 0.0),
        };
        self.last_point.replace((x, y));
        self.cursor.set((x, y));
        let zoom = self.zoom.get_untracked();
        if zoom.is_zoomed() {
            let zoom = ZoomView::clamped(zoom.scale, x, y);
            self.zoom.set(zoom);
            host.set_screen_zoom(zoom);
        }
        let phase = if self.drag_locked.get_untracked() { PointerPhase::Drag } else { PointerPhase::Move };
        if let Some(call) = looking.pointer_display(x, y, phase, MouseButton::Left) {
            host.send_screen_input([call]);
        }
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
        if self.mode_now() == ScreenInputMode::Direct {
            self.cursor.set(clamped);
        }
    }

    fn active_point(self) -> (f64, f64) {
        if self.mode_now() == ScreenInputMode::Trackpad { self.cursor.get_untracked() } else { self.last_point.get() }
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
        let next = match self.mode_now() {
            ScreenInputMode::Trackpad => ScreenInputMode::Direct,
            ScreenInputMode::Direct => ScreenInputMode::Trackpad,
        };
        if !self.dialog.choose_mode(next) {
            self.mode.set(next);
        } else if next == ScreenInputMode::Trackpad
            && let Some(shown) = looking.frame_geometry()
        {
            // The cursor may lie outside the part of the screen the dialog is shown in.
            self.cursor.set((shown.pic_x0 + shown.pic_w * 0.5, shown.pic_y0 + shown.pic_h * 0.5));
        }
        if !is_desktop() {
            haptic(Haptic::Selection);
        }
    }
}

/// Whether the floating controls, `reach` high at the bottom of `room`, lie over the picture.
fn hud_covers(picture: Option<(f64, f64)>, room: nsh_core::Size<Points>, reach: f32) -> bool {
    let Some((width, height)) = picture.filter(|_| room.width.0 > 1.0 && room.height.0 > 1.0) else { return false };
    let picture = nsh_core::Size::new(Points(width as f32), Points(height as f32));
    let shown = ResizeMode::Contain.fit(picture, room, nsh_core::ObjectPosition::CENTER);
    shown.origin.y.0 + shown.size.height.0 > room.height.0 - reach
}

pub(super) fn plain_press(key: Key) -> Call {
    Call::Press { key, modifiers: KeyModifiers::default() }
}

/// The entry of the shortcuts menu that opens the taskbar or Dock.
const SHOW_BAR: &str = "show_bar";

/// The name of a shortcut, with the keys it stands for, if it has any.
fn with_keys(name: &str, keys: &str) -> String {
    if keys.is_empty() { name.to_owned() } else { format!("{name} ({keys})") }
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
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::CARD)
            .shadow_sm()
            .transition_all()
            .duration(INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .test_id("screen-zoom-reset")
            .accessibility_label(move || Some(tr_args("app.looking_controls.reset_zoom_zoom", &[("zoom", &caption())])))
            .on_press(move || controls.reset_zoom(host))
            .nav_focus_in_trap(1, 5, false, move || {
                controls.reset_zoom(host);
                true
            })
            .child(
                label(caption, Type::Micro).font_weight(FontWeight::MEDIUM).text_color(crate::ui::paint::FOREGROUND),
            );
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
    let row = |gesture: SharedString, action: SharedString| {
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .py_0p5()
            .child(
                label(gesture, Type::Micro)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(crate::ui::paint::FOREGROUND)
                    .flex_shrink_0(),
            )
            .child(
                label(action, Type::Micro)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .text_right()
                    .flex_shrink(1.0)
                    .min_w(px(0.0)),
            )
    };
    let section = |title: SharedString, items: &[(SharedString, SharedString)]| {
        let mut col = view()
            .gap_0p5()
            .child(label(title, Type::Micro).font_weight(FontWeight::SEMIBOLD).text_color(crate::ui::paint::MUTED_FG));
        for (gesture, action) in items.iter().cloned() {
            col = col.child(row(gesture, action));
        }
        col
    };

    if mobile {
        let launcher = if is_mac_remote {
            tr("app.looking_controls.switch_app_spotlight_paste_copy")
        } else {
            tr("app.looking_controls.switch_app_start_paste_copy")
        };
        view()
            .gap_2p5()
            .child(section(
                tr("app.looking_controls.trackpad_mode_default"),
                &[
                    (tr("app.looking_controls.1_finger_glide"), tr("app.looking_controls.move_cursor")),
                    (tr("app.looking_controls.tap_double_tap"), tr("app.looking_controls.click_double_click")),
                    (tr("app.looking_controls.double_tap_drag"), tr("app.looking_controls.drag_or_tap_drag")),
                    (tr("app.looking_controls.2_finger_tap"), tr("app.looking_controls.right_click")),
                    (tr("app.looking_controls.2_finger_drag"), tr("app.looking_controls.scroll")),
                    (tr("app.looking_controls.pinch"), tr("app.looking_controls.zoom_up_to_4_pan")),
                ],
            ))
            .child(view().h(px(1.0)).bg(crate::ui::paint::BORDER))
            .child(section(
                tr("app.looking_controls.direct_touch_mode"),
                &[
                    (tr("app.looking_controls.tap_drag"), tr("app.looking_controls.click_drag_directly")),
                    (tr("app.looking_controls.press_hold"), tr("app.looking_controls.right_click")),
                    (tr("app.looking_controls.2_finger_drag_pinch"), tr("app.looking_controls.scroll_zoom")),
                ],
            ))
            .child(view().h(px(1.0)).bg(crate::ui::paint::BORDER))
            .child(section(
                tr("app.looking_controls.typing_shortcuts"),
                &[
                    (tr("app.looking_controls.keys"), tr("app.looking_controls.live_typing_modifiers_arrows")),
                    (tr("app.looking_controls.cmd_and_clipboard"), launcher),
                ],
            ))
    } else {
        let clip = if cfg!(target_os = "macos") {
            "\u{2318}C \u{00b7} \u{2318}X \u{00b7} \u{2318}V"
        } else {
            "Ctrl+C \u{00b7} X \u{00b7} V"
        };
        let sys = if is_mac_remote {
            tr("app.looking_controls.switch_app_spotlight_close_tab")
        } else {
            tr("app.looking_controls.switch_app_start_menu_close_tab")
        };
        view()
            .gap_2p5()
            .child(section(
                tr("app.looking_controls.mouse_trackpad"),
                &[
                    (tr("app.looking_controls.click_double_click"), tr("app.looking_controls.left_click")),
                    (
                        tr("app.looking_controls.right_middle_click"),
                        tr("app.looking_controls.context_menu_middle_click"),
                    ),
                    (tr("app.looking_controls.click_drag"), tr("app.looking_controls.live_drag_select")),
                    (tr("app.looking_controls.scroll_wheel_2_finger"), tr("app.looking_controls.scroll")),
                    (tr("app.looking_controls.pinch"), tr("app.looking_controls.zoom_up_to_4")),
                ],
            ))
            .child(view().h(px(1.0)).bg(crate::ui::paint::BORDER))
            .child(section(
                tr("app.looking_controls.keyboard_clipboard"),
                &[
                    (tr("app.looking_controls.type_directly"), tr("app.looking_controls.forward_keys_shortcuts")),
                    (clip.into(), tr("app.looking_controls.sync_local_remote_clipboard")),
                    (tr("app.looking_controls.shortcuts_menu"), sys),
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
    let trigger = small_icon_button(Icon::About, || tr("app.looking_controls.how_to_control"))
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
                    .rounded(crate::ui::paint::CORNER_LG)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .shadow_lg()
                    .test_id("screen-controls-guide-panel")
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                label(Tr("app.looking_controls.how_to_control"), Type::Step)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(crate::ui::paint::FOREGROUND),
                            )
                            .child(
                                small_icon_button(Icon::Close, || tr("app.looking_controls.close_guide"))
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
                        .rounded(crate::ui::paint::CORNER_LG)
                        .border_1()
                        .border_color(crate::ui::paint::BORDER)
                        .bg(crate::ui::paint::CARD)
                        .shadow_lg()
                        .test_id("screen-controls-guide-panel")
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .child(
                                    label(Tr("app.looking_controls.how_to_control"), Type::Step)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(crate::ui::paint::FOREGROUND),
                                )
                                .child(
                                    small_icon_button(Icon::Close, || tr("app.looking_controls.close_guide"))
                                        .on_press(dismiss),
                                ),
                        )
                        .child(controls_guide_content(true, is_mac_remote))
                        .child(
                            button(Variant::Primary, Size::Sm, Tr("app.looking_controls.got_it"))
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

/// How far up from the bottom of the screen the open floating controls come, with their hint.
fn mobile_hud_reach() -> f32 {
    mobile_hud_button_height() + 50.0
}

fn bar_name(is_mac: bool) -> SharedString {
    if is_mac { tr("app.looking_controls.show_dock") } else { tr("app.looking_controls.show_taskbar") }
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
        .text_color(crate::ui::paint::FOREGROUND)
        .selected(active)
        .style_when(active, move |s| {
            if primary_active {
                s.bg(crate::ui::paint::PRIMARY).text_color(crate::ui::paint::PRIMARY_FG)
            } else {
                s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND)
            }
        })
        .accessibility_label(move || Some(spoken()))
        .child(icon_of(glyph, 14.0))
        .child(label(caption, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1))
}

/// Shared horizontal strip of touch controls for both the floating [`mobile_thumb_hud`] and the
/// docked [`mobile_thumb_hud_docked`] deck below a Tabletop fold.
#[allow(clippy::too_many_arguments)]
fn mobile_hud_strip(
    host: Host,
    looking: impl Fn() -> Looking + Copy + 'static,
    controls: RemoteControls,
    live_field: ElementRef,
    on_leave: Stored<Option<std::rc::Rc<dyn Fn()>>>,
    clear_the_bar: impl Fn() + Copy + 'static,
    collapsible: bool,
    test_id: &'static str,
) -> impl IntoElement {
    let is_trackpad = move || controls.mode() == ScreenInputMode::Trackpad;
    let mode_glyph = move || if is_trackpad() { Icon::Move } else { Icon::Crosshair };
    let mode_caption = move || -> SharedString {
        if is_trackpad() { tr("app.looking_controls.trackpad") } else { tr("app.looking_controls.touch") }
    };
    let mode_name = move || -> SharedString {
        if is_trackpad() {
            tr("app.looking_controls.trackpad_mode_tap_to_switch_to_direct_to")
        } else {
            tr("app.looking_controls.direct_touch_mode_tap_to_switch_to_track")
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
        let caption = move || -> SharedString {
            if locked() { tr("app.looking_controls.drop") } else { tr("app.looking_controls.drag") }
        };
        let name = move || -> SharedString {
            if locked() {
                tr("app.looking_controls.release_drag_lock")
            } else {
                tr("app.looking_controls.hold_mouse_button_to_drag")
            }
        };
        hud_pill(|| Icon::Pin, caption, name, locked, true).test_id("screen-drag-lock").on_press(move || {
            let current = untracked(looking);
            controls.toggle_drag_lock(host, &current);
        })
    });

    let right_click_btn = {
        let armed = move || !is_trackpad() && controls.is_right_click_armed();
        let name = move || -> SharedString {
            if is_trackpad() {
                tr("app.looking_controls.right_click_at_cursor")
            } else {
                tr("app.looking_controls.right_click_next_tap")
            }
        };
        key_toggle_button("R-Click", "app.looking_controls.right_click", armed)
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

    let keyboard_btn = hud_pill(
        || Icon::Keyboard,
        || tr("app.looking_controls.keys"),
        || tr("app.looking_controls.open_live_keyboard"),
        || false,
        false,
    )
    .test_id("screen-mobile-keyboard")
    .on_press(move || {
        controls.set_mobile_typing(true);
        haptic(Haptic::Selection);
        spawn(async move {
            timer(std::time::Duration::from_millis(30)).await;
            live_field.focus();
        });
    });

    let bar_btn = when(
        move || controls.can_show_bar(host),
        move || {
            small_icon_button_sized(Icon::BottomBar, mobile_hud_button_height(), move || bar_name(looking().is_macos()))
                .rounded_full()
                .test_id("screen-show-bar")
                .on_press(move || {
                    controls.show_bar(host, &untracked(looking));
                    clear_the_bar();
                    haptic(Haptic::Selection);
                })
        },
    );

    let scroll_dir_btn = when(is_trackpad, move || {
        let natural = move || controls.is_natural_scroll();
        let name = move || -> SharedString {
            if natural() {
                tr("app.looking_controls.scroll_drag_down_scrolls_up")
            } else {
                tr("app.looking_controls.scroll_drag_down_scrolls_down")
            }
        };
        hud_pill(|| Icon::ArrowUpDown, || tr("app.looking_controls.scroll"), name, natural, false)
            .test_id("screen-scroll-direction")
            .on_press(move || {
                controls.toggle_natural_scroll();
                haptic(Haptic::Selection);
            })
    });

    let guide_btn =
        small_icon_button_sized(Icon::About, mobile_hud_button_height(), || tr("app.looking.how_to_control"))
            .rounded_full()
            .test_id("screen-hud-guide")
            .on_press(move || {
                controls.toggle_guide();
                haptic(Haptic::Selection);
            });

    let leave_btn = on_leave.get().map(|leave_fn| {
        small_icon_button_sized(Icon::Shrink, mobile_hud_button_height(), || tr("app.looking.leave_full_screen"))
            .rounded_full()
            .test_id("screen-hud-leave")
            .on_press(move || {
                leave_fn();
            })
    });

    let collapse_btn = collapsible.then(|| {
        small_icon_button_sized(Icon::ChevronDown, mobile_hud_button_height(), || {
            tr("app.looking_controls.hide_controls")
        })
        .rounded_full()
        .test_id("screen-hud-collapse")
        .on_press(move || {
            controls.set_hud_shown(false);
            haptic(Haptic::Selection);
        })
    });

    scroll().horizontal().scrollbar(false).max_w(relative(1.0)).child(
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .p_1()
            .rounded_full()
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::CARD)
            .shadow_lg()
            .test_id(test_id)
            .child(mode_btn)
            .child(drag_lock_btn)
            .child(right_click_btn)
            .child(keyboard_btn)
            .child(bar_btn)
            .child(scroll_dir_btn)
            .child(shortcuts_control(host, looking, controls, clear_the_bar))
            .child(clipboard_control(host))
            .child(guide_btn)
            .child(leave_btn)
            .child(collapse_btn),
    )
}

/// Non-floating mobile thumb controls bar anchored cleanly inside the lower half of a
/// [`crate::ui::FoldPosture::Tabletop`] deck.
pub(super) fn mobile_thumb_hud_docked(
    host: Host,
    looking: impl Fn() -> Looking + Copy + 'static,
    controls: RemoteControls,
    input_focused: Signal<bool>,
    live_field: ElementRef,
    on_leave: Option<std::rc::Rc<dyn Fn()>>,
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
        let on_leave = stored(on_leave.clone());
        view().items_center().max_w(relative(1.0)).child(mobile_hud_strip(
            host,
            looking,
            controls,
            live_field,
            on_leave,
            || {},
            false,
            "screen-tabletop-hud",
        ))
    })
}

/// Collapsible floating thumb-zone HUD for mobile touch devices: puts clearly labeled Trackpad/Touch
/// mode, Drag-Lock, Right-Click, Live Keyboard, Shortcuts, and Clipboard within natural thumb reach
/// while maximizing remote screen height. Hidden in Tabletop pose where [`mobile_thumb_hud_docked`]
/// lives below the fold instead.
pub(super) fn mobile_thumb_hud(
    host: Host,
    looking: impl Fn() -> Looking + Copy + 'static,
    controls: RemoteControls,
    input_focused: Signal<bool>,
    live_field: ElementRef,
    on_leave: Option<std::rc::Rc<dyn Fn()>>,
) -> impl IntoElement {
    let shown = move || {
        !is_desktop()
            && !matches!(crate::ui::fold_posture(), crate::ui::FoldPosture::Tabletop { .. })
            && looking().refused().is_none()
            && looking().size().is_some()
            && !looking().locked()
            && !controls.is_mobile_typing()
            && !controls.is_guide_open()
            && !input_focused.get()
    };
    when(shown, move || {
        let on_leave = stored(on_leave.clone());
        let hud_bounds = signal(nsh_core::Size::<Points>::default());
        let covers = move || hud_covers(looking().size(), hud_bounds.get(), mobile_hud_reach());
        let clear_the_bar = move || {
            if untracked(covers) {
                controls.set_hud_shown(false);
            }
        };

        let expanded = when(
            move || controls.is_hud_shown(covers),
            move || {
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
                            .max_w(relative(1.0))
                            .px_2p5()
                            .py_0p5()
                            .rounded_full()
                            .bg(|| theme().card.opacity(0.92))
                            .border_1()
                            .border_color(crate::ui::paint::BORDER)
                            .accessibility_label(|| Some(tr("app.looking_controls.open_controls_guide")))
                            .test_id("screen-mobile-hint-guide")
                            .on_press(move || {
                                controls.set_guide_open(true);
                                haptic(Haptic::Selection);
                            })
                            .child(
                                label(move || controls.hint(), Type::Micro)
                                    .text_color(crate::ui::paint::MUTED_FG)
                                    .number_of_lines(1)
                                    .flex_shrink(1.0)
                                    .min_w(px(0.0)),
                            )
                            .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::About, 12.0))),
                    )
                    .child(mobile_hud_strip(
                        host,
                        looking,
                        controls,
                        live_field,
                        on_leave,
                        clear_the_bar,
                        true,
                        "screen-mobile-hud",
                    ))
            },
        );

        let collapsed = when(
            move || !controls.is_hud_shown(covers),
            move || {
                let drag_x = animated_value(0.0_f32);
                let drag_y = animated_value(0.0_f32);
                let expand_btn = corner_icon_button_of(
                    move || controls.hud_corner().expand_icon(),
                    || tr("app.looking_controls.show_controls"),
                )
                .opacity(0.76)
                .hover(|s| s.opacity(1.0))
                .active(|s| s.opacity(1.0))
                .focus_within(|s| s.opacity(1.0))
                .test_id("screen-hud-expand")
                .on_press(move || {
                    controls.set_hud_shown(true);
                    haptic(Haptic::Selection);
                });
                view()
                    .absolute()
                    .style_with(move |s| {
                        let corner = controls.hud_corner();
                        let s = if corner.is_top() { s.top(px(10.0)) } else { s.bottom(px(10.0)) };
                        if corner.is_left() { s.left(px(10.0)) } else { s.right(px(10.0)) }
                    })
                    .bind_translate_x(&drag_x)
                    .bind_translate_y(&drag_y)
                    .pan_values(Some(&drag_x), Some(&drag_y))
                    .pan_activation(PanActivation::default().active_offset_x(px(8.0)).active_offset_y(px(8.0)))
                    .on_pan_end(move |ev: &PanEvent| {
                        let cur = controls.hud_corner();
                        let sz = hud_bounds.get_untracked();
                        let w = sz.width.0.max(240.0);
                        let h = sz.height.0.max(240.0);
                        let start_x = if cur.is_left() { 28.0 } else { w - 28.0 };
                        let start_y = if cur.is_top() { 28.0 } else { h - 28.0 };
                        let end_x = start_x + ev.translation.x.0 + ev.velocity_x * 0.12;
                        let end_y = start_y + ev.translation.y.0 + ev.velocity_y * 0.12;
                        let next_left = end_x < w * 0.5;
                        let next_top = end_y < h * 0.5;
                        let next = match (next_top, next_left) {
                            (false, false) => HudCorner::BottomRight,
                            (false, true) => HudCorner::BottomLeft,
                            (true, true) => HudCorner::TopLeft,
                            (true, false) => HudCorner::TopRight,
                        };
                        if next != cur {
                            controls.set_hud_corner(next);
                            haptic(Haptic::Selection);
                        }
                        if reduce_motion() {
                            drag_x.set(0.0);
                            drag_y.set(0.0);
                        } else {
                            let cfg = crate::ui::swipe_spring(0.0);
                            spawn(async move {
                                let _ = drag_x.spring(0.0, cfg).await;
                            });
                            spawn(async move {
                                let _ = drag_y.spring(0.0, cfg).await;
                            });
                        }
                    })
                    .child(expand_btn)
            },
        );

        view()
            .absolute()
            .inset_0()
            .on_layout(move |bounds: &Bounds<Points>| hud_bounds.set(bounds.size))
            .pointer_events(PointerEvents::BoxNone)
            .child(
                view()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_2p5()
                    .items_center()
                    .pointer_events(PointerEvents::BoxNone)
                    .child(expanded),
            )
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
                tr_string("app.looking_controls.type_a_key_for_shortcut")
            } else {
                tr_args_string("app.looking_controls.type_live_on_name", &[("name", &name())])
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
            "app.looking_controls.type_live_on_the_computer",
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

        let done_btn = button(Variant::Soft, Size::Sm, Tr("common.done"))
            .test_id("screen-mobile-keyboard-done")
            .on_press(move || {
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
                .px_3()
                .items_center()
                .pointer_events(PointerEvents::None)
                .test_id("screen-clipboard-status")
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .max_w(relative(1.0))
                        .px_2p5()
                        .py_1()
                        // Round at one line, and still a box where the message takes several.
                        .rounded(crate::ui::paint::CORNER_LG)
                        .border_1()
                        .border_color(crate::ui::paint::BORDER)
                        .bg(crate::ui::paint::CARD)
                        .shadow_sm()
                        .transition_all()
                        .duration(INSTANT)
                        .ease_out()
                        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Clipboard, 12.0)))
                        .child(
                            label(text, Type::Micro)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::FOREGROUND),
                        ),
                )
        },
    )
}

/// Header popover / system menu for sharing clipboard between this device and the remote host.
pub(super) fn clipboard_control(host: Host) -> impl IntoElement {
    let listed = signal(false);
    let synced = move || host.screen_clipboard_sync();
    let computer = move || host.computer_name();
    let spoken = move || -> SharedString {
        if synced() { tr("app.looking_controls.clipboard_sync_on") } else { tr("app.looking_controls.clipboard") }
    };
    let trigger = if is_desktop() {
        small_icon_button(Icon::Clipboard, spoken)
    } else {
        small_icon_button_sized(Icon::Clipboard, mobile_hud_button_height(), spoken).rounded_full()
    }
    .test_id("screen-clipboard-menu")
    .selected(move || listed.get())
    .style_when(synced, |s| s.text_color(crate::ui::paint::FOREGROUND))
    .nav_focus_in_trap(0, 30, false, move || {
        listed.update(|open| *open = !*open);
        true
    });
    if !is_desktop() {
        let items = move || {
            let name = computer();
            vec![
                MenuButtonItem::section(
                    tr("app.looking_controls.clipboard"),
                    [
                        MenuButtonItem::new(
                            "paste",
                            tr_args_string("app.looking_controls.paste_to_name", &[("name", &name)]),
                        ),
                        MenuButtonItem::new(
                            "push",
                            tr_args_string("app.looking_controls.send_to_name", &[("name", &name)]),
                        ),
                        MenuButtonItem::new(
                            "pull",
                            tr_args_string("app.looking_controls.copy_from_name", &[("name", &name)]),
                        ),
                    ],
                ),
                MenuButtonItem::section(
                    tr("app.looking_controls.sync"),
                    [MenuButtonItem::new("sync", tr("app.looking_controls.auto_sync_remote_copies")).checked(synced())],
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
                        .rounded(crate::ui::paint::CORNER_SM)
                        .hover(|s| s.bg(crate::ui::paint::MUTED))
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
                        .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(move || glyph, 13.0)))
                        .child(label(title, Type::Step).flex_1().min_w(px(0.0)).number_of_lines(1))
                };
                let sync_row = crate::ui::pressable()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .h(px(ROW_HEIGHT))
                    .rounded(crate::ui::paint::CORNER_SM)
                    .hover(|s| s.bg(crate::ui::paint::MUTED))
                    .test_id("screen-clipboard-sync")
                    .accessibility_label(|| Some(tr("app.looking_controls.auto_sync_remote_copies")))
                    .on_press(move || {
                        host.set_screen_clipboard_sync(!untracked(|| host.screen_clipboard_sync()));
                    })
                    .nav_focus_in_trap(3, 10, false, move || {
                        host.set_screen_clipboard_sync(!untracked(|| host.screen_clipboard_sync()));
                        true
                    })
                    .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon_of(|| Icon::Refresh, 13.0)))
                    .child(
                        label(Tr("app.looking_controls.auto_sync_remote_copies"), Type::Step)
                            .flex_1()
                            .min_w(px(0.0))
                            .number_of_lines(1),
                    )
                    .child(when(synced, || {
                        view().text_color(crate::ui::paint::FOREGROUND).child(icon_of(|| Icon::Check, 13.0))
                    }));
                view()
                    .w(px(236.0))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(crate::ui::paint::CORNER_LG)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .shadow_lg()
                    .child(
                        label(Tr("app.looking_controls.clipboard"), Type::Meta)
                            .px_2()
                            .py_1()
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(row(
                        0,
                        Icon::ClipboardPaste,
                        tr_args("app.looking_controls.paste_to_name", &[("name", &name)]),
                        "screen-clipboard-paste",
                        Rc::new(move || host.paste_local_clipboard_to_screen(true)),
                    ))
                    .child(row(
                        1,
                        Icon::Onward,
                        tr_args("app.looking_controls.send_to_name", &[("name", &name)]),
                        "screen-clipboard-push",
                        Rc::new(move || host.paste_local_clipboard_to_screen(false)),
                    ))
                    .child(row(
                        2,
                        Icon::Copy,
                        tr_args("app.looking_controls.copy_from_name", &[("name", &name)]),
                        "screen-clipboard-pull",
                        Rc::new(move || host.pull_remote_clipboard(true)),
                    ))
                    .child(view().h(px(1.0)).mx_1p5().my_1().bg(crate::ui::paint::BORDER))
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
/// local OS or window manager normally intercepts, such as Switch app, Spotlight/Start, or Close tab),
/// and for the taskbar or Dock, which has no keys of its own: `on_bar` runs once it is asked for.
pub(super) fn shortcuts_control(
    host: Host,
    looking: impl Fn() -> Looking + Copy + 'static,
    controls: RemoteControls,
    on_bar: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let send = move |id: &str| {
        if id == SHOW_BAR {
            controls.show_bar(host, &untracked(looking));
            on_bar();
        } else {
            send_named_shortcut(host, looking, id);
        }
    };
    let listed = signal(false);
    let trigger = if is_desktop() {
        small_icon_button(Icon::Command, || tr("app.looking_controls.keyboard_shortcuts"))
    } else {
        small_icon_button_sized(Icon::Command, mobile_hud_button_height(), || {
            tr("app.looking_controls.keyboard_shortcuts")
        })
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
            ("undo", tr("app.looking_controls.undo"), if is_mac { "\u{2318}Z" } else { "Ctrl+Z" }),
            ("redo", tr("app.looking_controls.redo"), if is_mac { "\u{21e7}\u{2318}Z" } else { "Ctrl+Y" }),
            ("select_all", tr("app.looking_controls.select_all"), if is_mac { "\u{2318}A" } else { "Ctrl+A" }),
            ("find", tr("app.looking_controls.find"), if is_mac { "\u{2318}F" } else { "Ctrl+F" }),
            ("save", tr("common.save"), if is_mac { "\u{2318}S" } else { "Ctrl+S" }),
        ];
        let mut system = vec![
            ("switch_app", tr("app.looking_controls.switch_app"), if is_mac { "\u{2318}Tab" } else { "Alt+Tab" }),
            (
                "launcher",
                if is_mac { tr("app.looking_controls.spotlight") } else { tr("app.looking_controls.start_menu") },
                if is_mac { "\u{2318}Space" } else { "Win" },
            ),
            ("close_tab", tr("app.looking_controls.close_remote_tab"), if is_mac { "\u{2318}W" } else { "Ctrl+W" }),
            ("refresh", tr("common.refresh"), if is_mac { "\u{2318}R" } else { "F5" }),
            ("interrupt", tr("app.looking_controls.interrupt"), "Ctrl+C"),
        ];
        if controls.can_show_bar(host) {
            system.insert(2, (SHOW_BAR, bar_name(is_mac), ""));
        }
        (edit, system)
    };
    if !is_desktop() {
        let items = move || {
            let (edit, system) = entries();
            vec![
                MenuButtonItem::section(
                    tr("app.looking_controls.editing"),
                    edit.into_iter().map(|(id, name, keys)| MenuButtonItem::new(id, with_keys(&name, keys))),
                ),
                MenuButtonItem::section(
                    tr("app.looking_controls.system"),
                    system.into_iter().map(|(id, name, keys)| MenuButtonItem::new(id, with_keys(&name, keys))),
                ),
            ]
        };
        let pick = send;
        return system_menu(|| tr("app.looking_controls.keyboard_shortcuts"), items, pick, trigger).into_element();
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
                let row = move |row_idx: u8, id: &'static str, title: SharedString, keys: &'static str| {
                    crate::ui::pressable()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_2()
                        .h(px(ROW_HEIGHT))
                        .rounded(crate::ui::paint::CORNER_SM)
                        .hover(|s| s.bg(crate::ui::paint::MUTED))
                        .test_id(&format!("screen-shortcut-{id}"))
                        .accessibility_label({
                            let title = title.clone();
                            move || Some(SharedString::from(with_keys(&title, keys)))
                        })
                        .on_press(move || {
                            listed.set(false);
                            send(id);
                        })
                        .nav_focus_in_trap(row_idx, 10, row_idx == 0, move || {
                            listed.set(false);
                            send(id);
                            true
                        })
                        .child(label(title, Type::Step).number_of_lines(1))
                        .child(label(keys, Type::Micro).text_color(crate::ui::paint::MUTED_FG).number_of_lines(1))
                };
                let mut list = view()
                    .w(px(236.0))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(crate::ui::paint::CORNER_LG)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .shadow_lg()
                    .child(
                        label(Tr("app.looking_controls.shortcuts"), Type::Meta)
                            .px_2()
                            .py_1()
                            .text_color(crate::ui::paint::MUTED_FG),
                    );
                let mut row_idx = 0_u8;
                for (id, title, keys) in edit.clone() {
                    list = list.child(row(row_idx, id, title, keys));
                    row_idx = row_idx.saturating_add(1);
                }
                list = list.child(view().h(px(1.0)).mx_1p5().my_1().bg(crate::ui::paint::BORDER));
                for (id, title, keys) in system.clone() {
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
            key_toggle_button(
                "app.looking_controls.right_click",
                "app.looking_controls.right_click_next_tap",
                move || controls.is_right_click_armed(),
            )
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
                    small_icon_button(Icon::ClipboardPaste, || tr("app.looking_controls.paste_clipboard"))
                        .test_id("screen-mobile-paste")
                        .on_press(move || host.paste_local_clipboard_to_screen(true)),
                )
                .child(
                    small_icon_button(Icon::Copy, || tr("app.looking_controls.copy_remote_clipboard"))
                        .test_id("screen-mobile-copy")
                        .on_press(move || host.pull_remote_clipboard(true)),
                )
                .child(key_bar_divider())
        },
    );
    let primary_btn = when(is_mac, move || {
        key_toggle_button("\u{2318}", "app.looking_controls.command_modifier", move || controls.modifiers().primary)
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
            key_toggle_button("Ctrl", "app.looking_controls.control_modifier", move || controls.modifiers().primary)
                .test_id("screen-mod-primary")
                .on_press(move || controls.update_modifiers(|m| m.primary = !m.primary))
                .nav_focus_in_trap(3, 30, false, move || {
                    controls.update_modifiers(|m| m.primary = !m.primary);
                    true
                })
        },
    );
    let mac_ctrl_btn = when(is_mac, move || {
        key_toggle_button("Ctrl", "app.looking_controls.control_modifier", move || controls.modifiers().ctrl)
            .test_id("screen-mod-ctrl")
            .on_press(move || controls.update_modifiers(|m| m.ctrl = !m.ctrl))
            .nav_focus_in_trap(3, 31, false, move || {
                controls.update_modifiers(|m| m.ctrl = !m.ctrl);
                true
            })
    });
    let alt_btn =
        key_toggle_button("Alt", "app.looking_controls.alt_or_option_modifier", move || controls.modifiers().alt)
            .test_id("screen-mod-alt")
            .on_press(move || controls.update_modifiers(|m| m.alt = !m.alt))
            .nav_focus_in_trap(3, 32, false, move || {
                controls.update_modifiers(|m| m.alt = !m.alt);
                true
            });
    let shift_btn =
        key_toggle_button("Shift", "app.looking_controls.shift_modifier", move || controls.modifiers().shift)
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
                small_icon_button(Icon::ChevronHigh, || tr("app.looking_controls.scroll_up"))
                    .test_id("screen-scroll-up")
                    .on_press(move || send_scroll(-BUTTON_SCROLL_DELTA))
                    .nav_focus_in_trap(3, 20, false, move || {
                        send_scroll(-BUTTON_SCROLL_DELTA);
                        true
                    }),
            )
            .child(
                small_icon_button(Icon::ChevronLow, || tr("app.looking_controls.scroll_down"))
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
                small_icon_button(Icon::ChevronLeft, || tr("app.looking_controls.left_arrow"))
                    .on_press(move || send_key(Key::Left))
                    .nav_focus_in_trap(3, 50, false, move || {
                        send_key(Key::Left);
                        true
                    }),
            )
            .child(
                small_icon_button(Icon::ChevronUp, || tr("app.looking_controls.up_arrow"))
                    .on_press(move || send_key(Key::Up))
                    .nav_focus_in_trap(3, 51, false, move || {
                        send_key(Key::Up);
                        true
                    }),
            )
            .child(
                small_icon_button(Icon::ChevronDown, || tr("app.looking_controls.down_arrow"))
                    .on_press(move || send_key(Key::Down))
                    .nav_focus_in_trap(3, 52, false, move || {
                        send_key(Key::Down);
                        true
                    }),
            )
            .child(
                small_icon_button(Icon::ChevronRight, || tr("app.looking_controls.right_arrow"))
                    .on_press(move || send_key(Key::Right))
                    .nav_focus_in_trap(3, 53, false, move || {
                        send_key(Key::Right);
                        true
                    }),
            ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn covers(picture: (f64, f64), room: (f32, f32)) -> bool {
        hud_covers(Some(picture), nsh_core::Size::new(Points(room.0), Points(room.1)), 84.0)
    }

    #[test]
    fn the_controls_cover_a_picture_that_reaches_the_bottom_of_the_screen() {
        let (screen, dialog) = ((1920.0, 1080.0), (508.0, 443.0));
        let (portrait, landscape) = ((393.0, 760.0), (852.0, 373.0));
        assert!(!covers(screen, portrait) && !covers(dialog, portrait));
        assert!(covers(screen, landscape) && covers(dialog, landscape));
        assert!(!covers(screen, (0.0, 0.0)));
        assert!(!hud_covers(None, nsh_core::Size::new(Points(852.0), Points(373.0)), 84.0));
    }

    #[test]
    fn a_shortcut_without_keys_goes_by_its_name_alone() {
        assert_eq!(with_keys("Undo", "Ctrl+Z"), "Undo (Ctrl+Z)");
        assert_eq!(with_keys("Show taskbar", ""), "Show taskbar");
    }
}
