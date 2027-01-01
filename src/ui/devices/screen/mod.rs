use crate::i18n::Tr;
use crate::ui::room;
use std::time::Duration;

use icebow_proto::{Key, KeyModifiers, MouseButton, PointerPhase};
use nsh_base::{input, theme};
use nsh_core::{
    AutoFill, ContextMenuEvent, Haptic, HapticImpact, KeyCapture, KeyEvent, ObjectPosition, PinchEvent, TouchEvent,
    TouchPhase, WheelEvent,
    element::{Composition, ImageSrc},
    prelude::*,
    time::unix_ms,
};

use crate::{
    looking::{FrameGeometry, ZoomView},
    ui::{
        button::{NavFocusable, inline_commit_icon_button},
        icons::Icon,
        motion,
        tokens::{Ink, ink},
    },
};

const HOLD_AFTER: Duration = Duration::from_millis(450);
const HOLD_MOVED: f64 = 0.02;
const HOLD_RING: f32 = 36.0;
const TAP_RING: f32 = 24.0;
const ORIGIN_DOT: f32 = 10.0;
const CURSOR_SIZE: f32 = 22.0;
const DRAG_THRESHOLD_PT: f32 = 5.0;
const TRACKPAD_TAP_MAX_PT: f32 = 6.0;
const TRACKPAD_TAP_MAX_MS: f64 = 280.0;
const TWO_FINGER_TAP_MAX_MS: f64 = 300.0;
const TWO_FINGER_TAP_MAX_PT: f32 = 14.0;
const PINCH_THRESHOLD_PT: f32 = 14.0;
const EDGE_REACH_PT: f64 = 4.0;
const DOUBLE_CLICK_MS: f64 = 400.0;
const DOUBLE_CLICK_DIST_PT: f32 = 14.0;
const DRAG_INTERVAL_MS: f64 = 32.0;
const ZOOM_COMMIT_MS: f64 = 140.0;
const WHEEL_INTERVAL_MS: f64 = 35.0;
const WHEEL_LINE_PT: f32 = 16.0;
const TOUCH_SCROLL_GAIN: f64 = 1.6;
const TAP_FLASH: Duration = Duration::from_millis(160);

const CURSOR_SVG: &str = "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20viewBox%3D%220%200%2024%2024%22%3E%3Cpath%20d%3D%22M4%202.5L4%2020.2L8.8%2015.7L12.1%2022L14.8%2020.6L11.5%2014.4L18.2%2014.4Z%22%20fill%3D%22%23ffffff%22%20stroke%3D%22%23111111%22%20stroke-width%3D%221.75%22%20stroke-linejoin%3D%22round%22%2F%3E%3C%2Fsvg%3E";

fn pictures_of(source: impl Fn() -> SharedString + Copy + 'static) -> Signal<Pictures> {
    let pictures = signal(Pictures::default());
    let newest = computed(source);
    effect(move || {
        let newest = newest.get();
        pictures.update(|pictures| pictures.arrived(newest));
    });
    pictures
}

fn picture_slot(pictures: Signal<Pictures>, at: usize) -> impl IntoElement {
    let source = computed(move || pictures.with(|pictures| pictures.source(at)));
    when(
        move || source.with(|source| !source.is_empty()),
        move || {
            // Android defaults `Image` to a 300 ms fade-in on every load; disable it so
            // swapping double-buffered frames after `on_load` never flashes the background.
            image(move || ImageSrc::from(source.get()))
                .object_fit(ResizeMode::Contain)
                .fade_duration(0.0)
                .absolute()
                .inset(px(0.0))
                .style_when(move || !pictures.with(|pictures| pictures.shows(at)), |s| s.opacity(0.0))
                .on_load(move |size: &Size<DevicePixels>| {
                    let size = Size::new(Points(size.width.0 as f32), Points(size.height.0 as f32));
                    pictures.update(|pictures| pictures.loaded(at, size));
                })
        },
    )
}

fn places_zoomed(
    pictures: Signal<Pictures>,
    geometry: impl Fn() -> Option<FrameGeometry> + Copy + 'static,
    zoom: Signal<ZoomView>,
    room: Signal<Size<Points>>,
) -> View {
    let layout_rect = move || -> (f32, f32, f32, f32) {
        let room_sz = room.get();
        if room_sz.width.0 <= 1.0 || room_sz.height.0 <= 1.0 {
            return (0.0, 0.0, room_sz.width.0, room_sz.height.0);
        }
        let z = zoom.get();
        let Some(g) = geometry() else {
            return (0.0, 0.0, room_sz.width.0, room_sz.height.0);
        };
        if !z.is_zoomed() {
            return (0.0, 0.0, room_sz.width.0, room_sz.height.0);
        }
        let disp = Size::new(Points(g.display_w as f32), Points(g.display_h as f32));
        let base = ResizeMode::Contain.fit(disp, room_sz, ObjectPosition::CENTER);
        let (wx0, wy0, ww, wh) = z.rect();
        let left = base.origin.x.0 + (((g.pic_x0 - wx0) / ww) as f32) * base.size.width.0;
        let top = base.origin.y.0 + (((g.pic_y0 - wy0) / wh) as f32) * base.size.height.0;
        let width = ((g.pic_w / ww) as f32) * base.size.width.0;
        let height = ((g.pic_h / wh) as f32) * base.size.height.0;
        (left, top, width.max(1.0), height.max(1.0))
    };
    view()
        .absolute()
        .left(move || px(layout_rect().0))
        .top(move || px(layout_rect().1))
        .w(move || px(layout_rect().2))
        .h(move || px(layout_rect().3))
        .pointer_events(PointerEvents::None)
        .child(picture_slot(pictures, 0))
        .child(picture_slot(pictures, 1))
}

fn fitted_base(
    pictures: Signal<Pictures>,
    geometry: Option<FrameGeometry>,
    room: Size<Points>,
    zoomed: bool,
) -> Option<Bounds<Points>> {
    if room.width.0 <= 0.0 || room.height.0 <= 0.0 {
        return None;
    }
    let natural = if zoomed && let Some(g) = geometry {
        Size::new(Points(g.display_w as f32), Points(g.display_h as f32))
    } else if let Some(nat) = pictures.with_untracked(Pictures::shown_size) {
        nat
    } else {
        let g = geometry?;
        Size::new(Points((g.display_w * g.pic_w) as f32), Points((g.display_h * g.pic_h) as f32))
    };
    let shown = ResizeMode::Contain.fit(natural, room, ObjectPosition::CENTER);
    (shown.size.width.0 > 0.0 && shown.size.height.0 > 0.0).then_some(shown)
}

/// The part of the display in view, as `(x0, y0, width, height)` shares of it.
fn part_shown(geometry: Option<FrameGeometry>, zoom: ZoomView) -> (f64, f64, f64, f64) {
    if zoom.is_zoomed() {
        zoom.rect()
    } else {
        geometry.map_or((0.0, 0.0, 1.0, 1.0), |g| (g.pic_x0, g.pic_y0, g.pic_w, g.pic_h))
    }
}

/// Where the cursor comes to along one axis: from `at`, by `step`, kept in `from..=to`. Pushed
/// towards an edge and within `reach` of it, it goes all the way: a hidden taskbar or Dock opens
/// only from the last pixels, which are too few to hit with a finger.
fn glided(at: f64, step: f64, (from, to): (f64, f64), reach: f64) -> f64 {
    let next = at + step;
    if step > 0.0 && next >= to - reach {
        to
    } else if step < 0.0 && next <= from + reach {
        from
    } else {
        next.clamp(from, to)
    }
}

/// Maps a point `at` inside `room` to full-display normalized `(fx, fy)` (`0.0..=1.0`),
/// accounting for both active zoom and host-side cropped frames (such as system prompts).
fn display_share(
    pictures: Signal<Pictures>,
    geometry: Option<FrameGeometry>,
    zoom: ZoomView,
    room: Size<Points>,
    at: Point<Points>,
    clamp: bool,
) -> Option<(f64, f64)> {
    let base = fitted_base(pictures, geometry, room, zoom.is_zoomed())?;
    let vx = f64::from((at.x.0 - base.origin.x.0) / base.size.width.0);
    let vy = f64::from((at.y.0 - base.origin.y.0) / base.size.height.0);
    let (vx, vy) = if clamp {
        (vx.clamp(0.0, 1.0), vy.clamp(0.0, 1.0))
    } else {
        if !(0.0..=1.0).contains(&vx) || !(0.0..=1.0).contains(&vy) {
            return None;
        }
        (vx, vy)
    };
    let (x0, y0, w, h) = part_shown(geometry, zoom);
    Some(((x0 + vx * w).clamp(0.0, 1.0), (y0 + vy * h).clamp(0.0, 1.0)))
}

/// Inverse of [`display_share`]: maps full-display normalized `(fx, fy)` to a point inside `room`.
fn display_to_room(
    pictures: Signal<Pictures>,
    geometry: Option<FrameGeometry>,
    zoom: ZoomView,
    room: Size<Points>,
    fx: f64,
    fy: f64,
) -> Option<Point<Points>> {
    let base = fitted_base(pictures, geometry, room, zoom.is_zoomed())?;
    let (x0, y0, w, h) = part_shown(geometry, zoom);
    let vx = ((fx - x0) / w.max(0.001)) as f32;
    let vy = ((fy - y0) / h.max(0.001)) as f32;
    Some(Point::new(px(base.origin.x.0 + vx * base.size.width.0), px(base.origin.y.0 + vy * base.size.height.0)))
}

fn places(pictures: Signal<Pictures>) -> View {
    view().absolute().inset(px(0.0)).child(picture_slot(pictures, 0)).child(picture_slot(pictures, 1))
}

fn share(pictures: Signal<Pictures>, room: Size<Points>, at: Point<Points>) -> Option<(f64, f64)> {
    let natural = pictures.with_untracked(Pictures::shown_size)?;
    let shown = ResizeMode::Contain.fit(natural, room, ObjectPosition::CENTER);
    if shown.size.width.0 <= 0.0 || shown.size.height.0 <= 0.0 {
        return None;
    }
    let x = f64::from((at.x.0 - shown.origin.x.0) / shown.size.width.0);
    let y = f64::from((at.y.0 - shown.origin.y.0) / shown.size.height.0);
    Some((x, y))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenInputMode {
    Direct,
    Trackpad,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteKey {
    Text(String),
    Key(Key, KeyModifiers),
    Hotkey { key: String, modifiers: KeyModifiers },
    PasteClipboard,
    CopyClipboard { cut: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ScreenAction {
    Click { x: f64, y: f64, button: MouseButton, clicks: u8 },
    Pointer { x: f64, y: f64, phase: PointerPhase, button: MouseButton },
    Scroll { x: f64, y: f64, dx: f64, dy: f64 },
    Zoom(ZoomView),
    Key(RemoteKey),
    Dragging(bool),
    DragLockChanged(bool),
    Resize(u32),
    Focus,
}

fn is_local_window_shortcut(lower: char) -> bool {
    matches!(lower, 'w' | 'q' | 'm' | 'h' | ',')
}

/// Maps a hardware key press on the remote screen view to a remote text/key/shortcut/clipboard
/// action. Keeps local window management shortcuts (Cmd/Ctrl+W/Q/M/H/,) local while forwarding
/// editing & navigation shortcuts (including Cmd/Ctrl+C/V/X/A/Z/Y/S/F) seamlessly across OSes.
pub fn remote_key(event: &KeyEvent) -> Option<RemoteKey> {
    remote_key_for(event, cfg!(target_os = "macos"))
}

fn remote_key_for(event: &KeyEvent, mac_client: bool) -> Option<RemoteKey> {
    if event.is_composing {
        return None;
    }
    let primary = if mac_client { event.modifiers.cmd } else { event.modifiers.ctrl };
    let extra_ctrl = mac_client && event.modifiers.ctrl;
    let modifiers = KeyModifiers {
        shift: event.modifiers.shift,
        ctrl: extra_ctrl,
        alt: event.modifiers.alt,
        meta: !mac_client && event.modifiers.cmd,
        primary,
    };

    let named = match event.key.as_str() {
        "Enter" => Some(Key::Return),
        "Escape" => Some(Key::Escape),
        "Backspace" => Some(Key::Delete),
        "Delete" => Some(Key::ForwardDelete),
        "Tab" => Some(Key::Tab),
        "ArrowLeft" => Some(Key::Left),
        "ArrowRight" => Some(Key::Right),
        "ArrowUp" => Some(Key::Up),
        "ArrowDown" => Some(Key::Down),
        "Home" => Some(Key::Home),
        "End" => Some(Key::End),
        "PageUp" => Some(Key::PageUp),
        "PageDown" => Some(Key::PageDown),
        "F1" => Some(Key::F1),
        "F2" => Some(Key::F2),
        "F3" => Some(Key::F3),
        "F4" => Some(Key::F4),
        "F5" => Some(Key::F5),
        "F6" => Some(Key::F6),
        "F7" => Some(Key::F7),
        "F8" => Some(Key::F8),
        "F9" => Some(Key::F9),
        "F10" => Some(Key::F10),
        "F11" => Some(Key::F11),
        "F12" => Some(Key::F12),
        _ => None,
    };
    if let Some(key) = named {
        // Keep OS app switchers (Cmd+Tab / Alt+Tab) and Alt+F4 local.
        if key == Key::Tab && (event.modifiers.cmd || event.modifiers.alt) {
            return None;
        }
        if !mac_client && key == Key::F4 && event.modifiers.alt {
            return None;
        }
        return Some(RemoteKey::Key(key, modifiers));
    }

    let mut chars = event.key.chars();
    let first = chars.next()?;
    if chars.next().is_some() || first.is_control() {
        return None;
    }

    if first == ' ' && (primary || extra_ctrl || event.modifiers.alt || (!mac_client && event.modifiers.cmd)) {
        if !mac_client && event.modifiers.alt && !primary && !event.modifiers.shift {
            return None;
        }
        return Some(RemoteKey::Key(Key::Space, modifiers));
    }

    if primary {
        let lower = first.to_ascii_lowercase();
        if !event.modifiers.alt && !event.modifiers.shift && is_local_window_shortcut(lower) {
            return None;
        }
        if !event.modifiers.alt && !event.modifiers.shift {
            match lower {
                'v' => return Some(RemoteKey::PasteClipboard),
                'c' => return Some(RemoteKey::CopyClipboard { cut: false }),
                'x' => return Some(RemoteKey::CopyClipboard { cut: true }),
                _ => {}
            }
        }
        return Some(RemoteKey::Hotkey { key: lower.to_string(), modifiers });
    }

    if extra_ctrl || event.modifiers.alt || (!mac_client && event.modifiers.cmd) {
        let lower = first.to_ascii_lowercase();
        return Some(RemoteKey::Hotkey { key: lower.to_string(), modifiers });
    }

    Some(RemoteKey::Text(event.key.to_string()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScreenGestureMode {
    Pending,
    RightClickPending,
    Dragging,
    TrackpadMove,
    TwoFingerPending,
    TwoFingerScroll,
    Pinching,
}

#[derive(Clone, Copy, PartialEq)]
struct ScreenGesture {
    origin: Point<Points>,
    last_point: Point<Points>,
    began_ms: f64,
    mode: ScreenGestureMode,
    hold_round: Option<u64>,
    last_send_ms: f64,
    last_move_ms: f64,
    scroll_acc_x: f64,
    scroll_acc_y: f64,
    scroll_vel_x: f64,
    scroll_vel_y: f64,
    /// Two-finger pinch/pan anchor state.
    pinch_start_dist: f32,
    pinch_start_mid: Point<Points>,
    pinch_start_zoom: ZoomView,
    /// Whether the touch moves the cursor, for as long as it lasts: the mode can change under it,
    /// as when a system dialog comes up.
    trackpad: bool,
    /// When it began, by this device's clock.
    touched_ms: f64,
    /// True if this touch began as a quick second tap in Trackpad mode (double-tap & drag).
    tap_drag_armed: bool,
}

#[derive(Clone, Copy)]
struct LastClick {
    at: Point<Points>,
    timestamp: f64,
    /// When its touch began, by this device's clock.
    touched_ms: f64,
    count: u8,
}

#[derive(Clone, Copy, Default)]
struct WheelAccum {
    dx: f64,
    dy: f64,
    x: f64,
    y: f64,
    last_sent_ms: f64,
    flush_seq: u64,
}

fn moved_points(a: Point<Points>, b: Point<Points>) -> f32 {
    (b.x.0 - a.x.0).hypot(b.y.0 - a.y.0)
}

fn two_finger_metrics(points: &[nsh_core::TouchPoint]) -> Option<(Point<Points>, f32)> {
    let a = points.first()?.location;
    let b = points.get(1)?.location;
    let mid = Point::new(px((a.x.0 + b.x.0) * 0.5), px((a.y.0 + b.y.0) * 0.5));
    let dist = moved_points(a, b).max(1.0);
    Some((mid, dist))
}

fn tap_mark(at: Signal<Point<Points>>, shown: Signal<bool>, secondary: Signal<bool>) -> impl IntoElement {
    let half = TAP_RING / 2.0;
    let ring = view()
        .size_full()
        .rounded_full()
        .border_2()
        .border_color(move || if secondary.get() { theme().primary } else { ink(Ink::ScrimForeground).opacity(0.9) })
        .bg(move || if secondary.get() { theme().primary.opacity(0.22) } else { ink(Ink::Scrim).opacity(0.2) })
        .opacity(move || if shown.get() { 1.0_f32 } else { 0.0 })
        .scale(move || if shown.get() || reduce_motion() { 1.0_f32 } else { 0.65 })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out();
    view()
        .absolute()
        .left(move || px(at.get().x.0 - half))
        .top(move || px(at.get().y.0 - half))
        .w(px(TAP_RING))
        .h(px(TAP_RING))
        .pointer_events(PointerEvents::None)
        .child(ring)
}

fn virtual_cursor_mark(
    pictures: Signal<Pictures>,
    geometry: impl Fn() -> Option<FrameGeometry> + Copy + 'static,
    zoom: Signal<ZoomView>,
    room: Signal<Size<Points>>,
    cursor: Signal<(f64, f64)>,
    shown: impl Fn() -> bool + Copy + 'static,
    drag_locked: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    when(shown, move || {
        let pos = move || {
            let (fx, fy) = cursor.get();
            display_to_room(pictures, geometry(), zoom.get(), room.get(), fx, fy).unwrap_or_default()
        };
        let drag_halo = when(drag_locked, || {
            view()
                .absolute()
                .left(px(-6.0))
                .top(px(-6.0))
                .w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .border_2()
                .border_color(crate::ui::paint::PRIMARY)
                .bg(|| theme().primary.opacity(0.22))
        });
        view()
            .absolute()
            .left(move || px(pos().x.0 - 3.0))
            .top(move || px(pos().y.0 - 2.0))
            .w(px(CURSOR_SIZE))
            .h(px(CURSOR_SIZE))
            .pointer_events(PointerEvents::None)
            .test_id("remote-virtual-cursor")
            .child(drag_halo)
            .child(svg(CURSOR_SVG).size(px(CURSOR_SIZE)))
    })
}

/// The computer's screen with full direct & trackpad manipulation: click, double/triple-click,
/// right/middle-click, live dragging, pinch-to-zoom with host-side sharp cropping, virtual trackpad
/// cursor with pointer acceleration & drag-lock, scroll wheel / two-finger scroll, and hardware
/// keyboard + shortcut forwarding while `take_keys` is true. A touch that began before
/// `taps_from_ms` presses nothing, as the picture may have changed under it.
#[allow(clippy::too_many_arguments)]
pub fn screen_picture(
    source: impl Fn() -> SharedString + Copy + 'static,
    geometry: impl Fn() -> Option<FrameGeometry> + Copy + 'static,
    zoom: Signal<ZoomView>,
    mode: impl Fn() -> ScreenInputMode + Copy + 'static,
    cursor: Signal<(f64, f64)>,
    drag_locked: Signal<bool>,
    taps_from_ms: impl Fn() -> f64 + Copy + 'static,
    on_action: impl Fn(ScreenAction) + Copy + 'static,
    take_keys: impl Fn() -> bool + Copy + 'static,
) -> View {
    screen_picture_with_scroll(
        source,
        geometry,
        zoom,
        mode,
        cursor,
        drag_locked,
        || false,
        taps_from_ms,
        on_action,
        take_keys,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn screen_picture_with_scroll(
    source: impl Fn() -> SharedString + Copy + 'static,
    geometry: impl Fn() -> Option<FrameGeometry> + Copy + 'static,
    zoom: Signal<ZoomView>,
    mode: impl Fn() -> ScreenInputMode + Copy + 'static,
    cursor: Signal<(f64, f64)>,
    drag_locked: Signal<bool>,
    natural_trackpad_scroll: impl Fn() -> bool + Copy + 'static,
    taps_from_ms: impl Fn() -> f64 + Copy + 'static,
    on_action: impl Fn(ScreenAction) + Copy + 'static,
    take_keys: impl Fn() -> bool + Copy + 'static,
) -> View {
    screen_picture_with_options(
        pictures_of(source),
        geometry,
        zoom,
        mode,
        cursor,
        drag_locked,
        natural_trackpad_scroll,
        taps_from_ms,
        on_action,
        take_keys,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn screen_picture_with(
    pictures: Signal<Pictures>,
    geometry: impl Fn() -> Option<FrameGeometry> + Copy + 'static,
    zoom: Signal<ZoomView>,
    mode: impl Fn() -> ScreenInputMode + Copy + 'static,
    cursor: Signal<(f64, f64)>,
    drag_locked: Signal<bool>,
    on_action: impl Fn(ScreenAction) + Copy + 'static,
    take_keys: impl Fn() -> bool + Copy + 'static,
) -> View {
    screen_picture_with_options(
        pictures,
        geometry,
        zoom,
        mode,
        cursor,
        drag_locked,
        || false,
        || 0.0,
        on_action,
        take_keys,
    )
}

#[allow(clippy::too_many_arguments)]
fn screen_picture_with_options(
    pictures: Signal<Pictures>,
    geometry: impl Fn() -> Option<FrameGeometry> + Copy + 'static,
    zoom: Signal<ZoomView>,
    mode: impl Fn() -> ScreenInputMode + Copy + 'static,
    cursor: Signal<(f64, f64)>,
    drag_locked: Signal<bool>,
    natural_trackpad_scroll: impl Fn() -> bool + Copy + 'static,
    taps_from_ms: impl Fn() -> f64 + Copy + 'static,
    on_action: impl Fn(ScreenAction) + Copy + 'static,
    take_keys: impl Fn() -> bool + Copy + 'static,
) -> View {
    let room = signal(Size::<Points>::default());
    let surface = element_ref();
    let taking = computed(take_keys);
    let gesture = signal(None::<ScreenGesture>);
    let round = signal(0_u64);
    let momentum_gen = stored(0_u64);
    let last_click = stored(None::<LastClick>);
    let wheel_state = stored(WheelAccum::default());
    let last_zoom_commit = stored(0.0_f64);
    let origin_at = signal(Point::<Points>::default());
    let origin_shown = signal(false);
    let mark_at = signal(Point::<Points>::default());
    let mark_shown = signal(false);
    let tap_at = signal(Point::<Points>::default());
    let tap_shown = signal(false);
    let tap_secondary = signal(false);
    let tap_round = stored(0_u64);

    effect(move || {
        if taking.get() {
            surface.focus();
        }
    });

    let flash_tap = move |at: Point<Points>, secondary: bool| {
        let this = tap_round.with(|n| {
            *n = n.wrapping_add(1);
            *n
        });
        tap_secondary.set(secondary);
        tap_at.set(at);
        tap_shown.set(true);
        spawn(async move {
            timer(TAP_FLASH).await;
            if tap_round.try_with(|n| *n == this) == Some(true) {
                let _ = tap_shown.try_set(false);
            }
        });
    };

    let share_point = move |at: Point<Points>, clamp: bool| -> Option<(f64, f64)> {
        display_share(pictures, untracked(geometry), zoom.get_untracked(), room.get_untracked(), at, clamp)
    };

    let commit_zoom = move |next: ZoomView, force: bool| {
        let now = unix_ms();
        let should = force || last_zoom_commit.with(|t| now - *t >= ZOOM_COMMIT_MS);
        if should {
            last_zoom_commit.replace(now);
            on_action(ScreenAction::Zoom(next));
        }
    };

    let apply_pinch =
        move |start_zoom: ZoomView, start_mid: Point<Points>, start_dist: f32, mid: Point<Points>, dist: f32| {
            let room_sz = room.get_untracked();
            let Some(base) = fitted_base(pictures, untracked(geometry), room_sz, true) else { return };
            let factor = f64::from(dist / start_dist.max(1.0));
            let next_scale = (start_zoom.scale * factor).clamp(1.0, 4.0);
            let (sx0, sy0, sw, sh) = start_zoom.rect();
            // Anchor display point under start_mid to remain under current mid.
            let vx0 = f64::from((start_mid.x.0 - base.origin.x.0) / base.size.width.0).clamp(0.0, 1.0);
            let vy0 = f64::from((start_mid.y.0 - base.origin.y.0) / base.size.height.0).clamp(0.0, 1.0);
            let anchor_fx = sx0 + vx0 * sw;
            let anchor_fy = sy0 + vy0 * sh;
            let vx1 = f64::from((mid.x.0 - base.origin.x.0) / base.size.width.0).clamp(0.0, 1.0);
            let vy1 = f64::from((mid.y.0 - base.origin.y.0) / base.size.height.0).clamp(0.0, 1.0);
            let next_w = 1.0 / next_scale;
            let next_cx = anchor_fx - (vx1 - 0.5) * next_w;
            let next_cy = anchor_fy - (vy1 - 0.5) * next_w;
            let next = ZoomView::clamped(next_scale, next_cx, next_cy);
            zoom.set(next);
            commit_zoom(next, false);
        };

    let touch_event = move |event: &TouchEvent| {
        let now = if event.timestamp > 0.0 { event.timestamp } else { unix_ms() };
        let active: Vec<&nsh_core::TouchPoint> = match event.phase {
            TouchPhase::End | TouchPhase::Cancel => event.points.iter().filter(|p| !p.changed).collect(),
            _ => event.points.iter().collect(),
        };

        let lasting = gesture.get_untracked().filter(|_| event.phase != TouchPhase::Start || active.len() >= 2);
        let trackpad = lasting.map_or_else(|| untracked(mode) == ScreenInputMode::Trackpad, |gesture| gesture.trackpad);
        let touched_ms = lasting.map_or_else(unix_ms, |gesture| gesture.touched_ms);
        let taps_from_ms = untracked(taps_from_ms);
        let presses = touched_ms >= taps_from_ms;
        // A click on what was there before is not the first half of a double click on this.
        last_click.with(|last| *last = last.take_if(|last| last.touched_ms >= taps_from_ms));

        match event.phase {
            TouchPhase::Start => {
                // Cancel any active inertial scroll decay immediately on touch-down.
                momentum_gen.with(|g| *g = g.wrapping_add(1));
                if taking.get_untracked() {
                    surface.focus();
                }
                on_action(ScreenAction::Focus);
                if active.len() >= 2 {
                    // Transition cleanly into a two-finger gesture (right-click tap, scroll, or pinch-zoom).
                    if let Some(prev) = gesture.get_untracked()
                        && prev.mode == ScreenGestureMode::Dragging
                    {
                        if let Some((x, y)) = share_point(prev.last_point, true) {
                            on_action(ScreenAction::Pointer {
                                x,
                                y,
                                phase: PointerPhase::Up,
                                button: MouseButton::Left,
                            });
                        }
                        on_action(ScreenAction::Dragging(false));
                    }
                    origin_shown.set(false);
                    mark_shown.set(false);
                    if let Some((mid, dist)) = two_finger_metrics(&event.points) {
                        gesture.set(Some(ScreenGesture {
                            origin: mid,
                            last_point: mid,
                            began_ms: now,
                            mode: ScreenGestureMode::TwoFingerPending,
                            hold_round: None,
                            last_send_ms: now,
                            last_move_ms: now,
                            scroll_acc_x: 0.0,
                            scroll_acc_y: 0.0,
                            scroll_vel_x: 0.0,
                            scroll_vel_y: 0.0,
                            pinch_start_dist: dist,
                            pinch_start_mid: mid,
                            pinch_start_zoom: zoom.get_untracked(),
                            trackpad,
                            touched_ms,
                            tap_drag_armed: false,
                        }));
                    }
                    return;
                }
                let Some(first) = event.points.first() else { return };
                let at = first.location;
                round.update(|n| *n += 1);
                let this = round.get_untracked();
                origin_shown.set(false);
                mark_shown.set(false);
                if !trackpad && share_point(at, false).is_none() {
                    gesture.set(None);
                    return;
                }
                let tap_drag_armed = trackpad
                    && last_click.with(|prev| prev.is_some_and(|last| (now - last.timestamp).abs() <= DOUBLE_CLICK_MS));
                let touch_hold = !is_desktop() && !trackpad;
                gesture.set(Some(ScreenGesture {
                    origin: at,
                    last_point: at,
                    began_ms: now,
                    mode: ScreenGestureMode::Pending,
                    hold_round: touch_hold.then_some(this),
                    last_send_ms: now,
                    last_move_ms: now,
                    scroll_acc_x: 0.0,
                    scroll_acc_y: 0.0,
                    scroll_vel_x: 0.0,
                    scroll_vel_y: 0.0,
                    pinch_start_dist: 1.0,
                    pinch_start_mid: at,
                    pinch_start_zoom: zoom.get_untracked(),
                    trackpad,
                    touched_ms,
                    tap_drag_armed,
                }));
                if touch_hold {
                    spawn(async move {
                        timer(HOLD_AFTER).await;
                        let Some(mut current) = gesture.try_get().flatten().filter(|g| g.hold_round == Some(this))
                        else {
                            return;
                        };
                        if current.mode == ScreenGestureMode::Pending {
                            current.mode = ScreenGestureMode::RightClickPending;
                            let _ = gesture.try_set(Some(current));
                            let _ = mark_at.try_set(at);
                            let _ = mark_shown.try_set(true);
                            haptic(Haptic::Impact(HapticImpact::Medium));
                        }
                    });
                }
            }
            TouchPhase::Move => {
                let Some(mut current) = gesture.get_untracked() else { return };
                if event.points.len() >= 2
                    && let Some((mid, dist)) = two_finger_metrics(&event.points)
                {
                    if matches!(
                        current.mode,
                        ScreenGestureMode::Pending
                            | ScreenGestureMode::RightClickPending
                            | ScreenGestureMode::TrackpadMove
                            | ScreenGestureMode::Dragging
                    ) {
                        if current.mode == ScreenGestureMode::Dragging {
                            if trackpad {
                                let (cx, cy) = cursor.get_untracked();
                                on_action(ScreenAction::Pointer {
                                    x: cx,
                                    y: cy,
                                    phase: PointerPhase::Up,
                                    button: MouseButton::Left,
                                });
                            } else if let Some((x, y)) = share_point(current.last_point, true) {
                                on_action(ScreenAction::Pointer {
                                    x,
                                    y,
                                    phase: PointerPhase::Up,
                                    button: MouseButton::Left,
                                });
                            }
                            on_action(ScreenAction::Dragging(false));
                            origin_shown.set(false);
                            mark_shown.set(false);
                        }
                        current.hold_round = None;
                        current.mode = ScreenGestureMode::TwoFingerPending;
                        current.origin = mid;
                        current.last_point = mid;
                        current.began_ms = now;
                        current.pinch_start_dist = dist;
                        current.pinch_start_mid = mid;
                        current.pinch_start_zoom = zoom.get_untracked();
                    }
                    let dist_delta = (dist - current.pinch_start_dist).abs();
                    let mid_moved = moved_points(current.origin, mid);
                    if current.mode == ScreenGestureMode::Pinching || dist_delta >= PINCH_THRESHOLD_PT {
                        current.mode = ScreenGestureMode::Pinching;
                        current.last_point = mid;
                        apply_pinch(
                            current.pinch_start_zoom,
                            current.pinch_start_mid,
                            current.pinch_start_dist,
                            mid,
                            dist,
                        );
                        gesture.set(Some(current));
                        return;
                    }
                    if current.mode == ScreenGestureMode::TwoFingerScroll || mid_moved >= 10.0 {
                        let step_dx = f64::from(mid.x.0 - current.last_point.x.0);
                        let step_dy = f64::from(mid.y.0 - current.last_point.y.0);
                        let dt_ms = (now - current.last_move_ms).clamp(4.0, 120.0);
                        current.mode = ScreenGestureMode::TwoFingerScroll;
                        current.last_point = mid;
                        current.last_move_ms = now;
                        let z = zoom.get_untracked();
                        if !trackpad && z.is_zoomed() {
                            // Two-finger pan across the zoomed display in Direct Touch mode.
                            if let Some(base) = fitted_base(pictures, untracked(geometry), room.get_untracked(), true) {
                                let (_, _, w, h) = z.rect();
                                let dcx = -(step_dx / f64::from(base.size.width.0)) * w;
                                let dcy = -(step_dy / f64::from(base.size.height.0)) * h;
                                let next = ZoomView::clamped(z.scale, z.cx + dcx, z.cy + dcy);
                                zoom.set(next);
                                commit_zoom(next, false);
                            }
                        } else {
                            // In Trackpad mode, 1-finger movement drives the pointer/viewport directly
                            // (drag down -> cursor moves down), so 2-finger drag down scrolls down (`+1.0`)
                            // by default unless `natural_trackpad_scroll` is toggled on. Direct Touch mode
                            // touches content directly (`-1.0`).
                            let sign = if trackpad && !untracked(natural_trackpad_scroll) { 1.0 } else { -1.0 };
                            let delta_x = sign * step_dx * TOUCH_SCROLL_GAIN;
                            let delta_y = sign * step_dy * TOUCH_SCROLL_GAIN;
                            current.scroll_vel_x = current.scroll_vel_x * 0.45 + (delta_x / dt_ms) * 0.55;
                            current.scroll_vel_y = current.scroll_vel_y * 0.45 + (delta_y / dt_ms) * 0.55;
                            current.scroll_acc_x += delta_x;
                            current.scroll_acc_y += delta_y;
                            let ready = now - current.last_send_ms >= WHEEL_INTERVAL_MS
                                || current.scroll_acc_x.abs() >= 24.0
                                || current.scroll_acc_y.abs() >= 24.0;
                            if ready && (current.scroll_acc_x.abs() >= 1.0 || current.scroll_acc_y.abs() >= 1.0) {
                                let (sx, sy) = if trackpad {
                                    cursor.get_untracked()
                                } else {
                                    share_point(mid, true).unwrap_or((0.5, 0.5))
                                };
                                let dx = current.scroll_acc_x;
                                let dy = current.scroll_acc_y;
                                current.scroll_acc_x = 0.0;
                                current.scroll_acc_y = 0.0;
                                current.last_send_ms = now;
                                on_action(ScreenAction::Scroll { x: sx, y: sy, dx, dy });
                            }
                        }
                        gesture.set(Some(current));
                        return;
                    }
                    current.last_point = mid;
                    gesture.set(Some(current));
                    return;
                }

                let Some(first) = event.points.first() else { return };
                let to = first.location;
                if trackpad {
                    let mut just_started = false;
                    if current.mode == ScreenGestureMode::Pending {
                        if moved_points(current.origin, to) < DRAG_THRESHOLD_PT {
                            return;
                        }
                        let (cx, cy) = cursor.get_untracked();
                        if presses && current.tap_drag_armed && !drag_locked.get_untracked() {
                            current.mode = ScreenGestureMode::Dragging;
                            haptic(Haptic::Impact(HapticImpact::Medium));
                            on_action(ScreenAction::Dragging(true));
                            on_action(ScreenAction::Pointer {
                                x: cx,
                                y: cy,
                                phase: PointerPhase::Down,
                                button: MouseButton::Left,
                            });
                        } else {
                            current.mode = ScreenGestureMode::TrackpadMove;
                        }
                        current.last_point = current.origin;
                        just_started = true;
                    }
                    if matches!(current.mode, ScreenGestureMode::TrackpadMove | ScreenGestureMode::Dragging) {
                        let step_x = to.x.0 - current.last_point.x.0;
                        let step_y = to.y.0 - current.last_point.y.0;
                        current.last_point = to;
                        let room_sz = room.get_untracked();
                        let base_sz =
                            fitted_base(pictures, untracked(geometry), room_sz, zoom.get_untracked().is_zoomed())
                                .map(|b| b.size)
                                .unwrap_or(room_sz);
                        let speed = step_x.hypot(step_y);
                        let z = zoom.get_untracked();
                        // Smooth pointer acceleration: 1:1 precision when moving slowly, faster glide on flicks.
                        let gain = (1.0 + f64::from(speed) * 0.035).min(2.5);
                        let (x0, y0, w, h) = part_shown(untracked(geometry), z);
                        // A point of glide, as a share of the display.
                        let (px_x, px_y) =
                            (w / f64::from(base_sz.width.0.max(1.0)), h / f64::from(base_sz.height.0.max(1.0)));
                        // A zoomed view follows the cursor across the display; a close-up of a dialog stays.
                        let (across, down) = if z.is_zoomed() {
                            ((0.0, 1.0), (0.0, 1.0))
                        } else {
                            ((x0, (x0 + w).min(1.0)), (y0, (y0 + h).min(1.0)))
                        };
                        let (cx, cy) = cursor.get_untracked();
                        let next_c = (
                            glided(cx, f64::from(step_x) * gain * px_x, across, EDGE_REACH_PT * px_x),
                            glided(cy, f64::from(step_y) * gain * px_y, down, EDGE_REACH_PT * px_y),
                        );
                        cursor.set(next_c);
                        if z.is_zoomed() {
                            let followed = z.follow(next_c.0, next_c.1);
                            if followed != z {
                                zoom.set(followed);
                                commit_zoom(followed, false);
                            }
                        }
                        if just_started || now - current.last_send_ms >= DRAG_INTERVAL_MS {
                            current.last_send_ms = now;
                            let dragging = current.mode == ScreenGestureMode::Dragging || drag_locked.get_untracked();
                            on_action(ScreenAction::Pointer {
                                x: next_c.0,
                                y: next_c.1,
                                phase: if dragging { PointerPhase::Drag } else { PointerPhase::Move },
                                button: MouseButton::Left,
                            });
                        }
                        gesture.set(Some(current));
                    }
                    return;
                }

                // Direct mode (desktop mouse or mobile direct touch).
                match current.mode {
                    ScreenGestureMode::Pending | ScreenGestureMode::RightClickPending => {
                        if presses && moved_points(current.origin, to) >= DRAG_THRESHOLD_PT {
                            current.hold_round = None;
                            current.mode = ScreenGestureMode::Dragging;
                            current.last_point = to;
                            current.last_send_ms = now;
                            gesture.set(Some(current));
                            origin_at.set(current.origin);
                            origin_shown.set(true);
                            mark_at.set(to);
                            mark_shown.set(true);
                            if let Some((ox, oy)) = share_point(current.origin, true) {
                                on_action(ScreenAction::Dragging(true));
                                on_action(ScreenAction::Pointer {
                                    x: ox,
                                    y: oy,
                                    phase: PointerPhase::Down,
                                    button: MouseButton::Left,
                                });
                            }
                            if let Some((tx, ty)) = share_point(to, true) {
                                on_action(ScreenAction::Pointer {
                                    x: tx,
                                    y: ty,
                                    phase: PointerPhase::Drag,
                                    button: MouseButton::Left,
                                });
                            }
                        }
                    }
                    ScreenGestureMode::Dragging => {
                        current.last_point = to;
                        mark_at.set(to);
                        if now - current.last_send_ms >= DRAG_INTERVAL_MS
                            && let Some((tx, ty)) = share_point(to, true)
                        {
                            current.last_send_ms = now;
                            on_action(ScreenAction::Pointer {
                                x: tx,
                                y: ty,
                                phase: PointerPhase::Drag,
                                button: MouseButton::Left,
                            });
                        }
                        gesture.set(Some(current));
                    }
                    _ => {}
                }
            }
            TouchPhase::End => {
                // Wait until all fingers lift before finishing a two-finger gesture.
                if !active.is_empty() {
                    return;
                }
                origin_shown.set(false);
                mark_shown.set(false);
                let Some(current) = gesture.get_untracked() else { return };
                gesture.set(None);
                let to = event.points.first().map_or(current.last_point, |p| p.location);

                if !presses
                    && matches!(
                        current.mode,
                        ScreenGestureMode::Pending
                            | ScreenGestureMode::RightClickPending
                            | ScreenGestureMode::TwoFingerPending
                    )
                {
                    return;
                }

                match current.mode {
                    ScreenGestureMode::Pinching => {
                        let mut z = zoom.get_untracked();
                        if z.scale < 1.08 {
                            z = ZoomView::default();
                            zoom.set(z);
                            haptic(Haptic::Selection);
                        }
                        commit_zoom(z, true);
                    }
                    ScreenGestureMode::TwoFingerPending => {
                        let elapsed = (now - current.began_ms).max(0.0);
                        if elapsed <= TWO_FINGER_TAP_MAX_MS
                            && moved_points(current.origin, current.last_point) <= TWO_FINGER_TAP_MAX_PT
                        {
                            haptic(Haptic::Impact(HapticImpact::Medium));
                            let (rx, ry, visual) = if trackpad {
                                let (cx, cy) = cursor.get_untracked();
                                let v = display_to_room(
                                    pictures,
                                    untracked(geometry),
                                    zoom.get_untracked(),
                                    room.get_untracked(),
                                    cx,
                                    cy,
                                )
                                .unwrap_or(current.origin);
                                (cx, cy, v)
                            } else if let Some((x, y)) = share_point(current.origin, false) {
                                (x, y, current.origin)
                            } else {
                                return;
                            };
                            flash_tap(visual, true);
                            on_action(ScreenAction::Click { x: rx, y: ry, button: MouseButton::Right, clicks: 1 });
                        }
                    }
                    ScreenGestureMode::TwoFingerScroll => {
                        if !trackpad && zoom.get_untracked().is_zoomed() {
                            commit_zoom(zoom.get_untracked(), true);
                        } else {
                            let (sx, sy) = if trackpad {
                                cursor.get_untracked()
                            } else {
                                share_point(current.last_point, true).unwrap_or((0.5, 0.5))
                            };
                            if current.scroll_acc_x.abs() >= 1.0 || current.scroll_acc_y.abs() >= 1.0 {
                                on_action(ScreenAction::Scroll {
                                    x: sx,
                                    y: sy,
                                    dx: current.scroll_acc_x,
                                    dy: current.scroll_acc_y,
                                });
                            }
                            let speed = current.scroll_vel_x.hypot(current.scroll_vel_y);
                            if !reduce_motion() && (now - current.last_move_ms) <= 90.0 && speed >= 0.35 {
                                let epoch = momentum_gen.with(|g| {
                                    *g = g.wrapping_add(1);
                                    *g
                                });
                                let mut vx = (current.scroll_vel_x * 16.0).clamp(-160.0, 160.0);
                                let mut vy = (current.scroll_vel_y * 16.0).clamp(-160.0, 160.0);
                                spawn(async move {
                                    for _ in 0..24 {
                                        timer(std::time::Duration::from_millis(16)).await;
                                        if momentum_gen.try_with(|g| *g == epoch) != Some(true) {
                                            break;
                                        }
                                        vx *= 0.85;
                                        vy *= 0.85;
                                        if vx.abs() < 1.2 && vy.abs() < 1.2 {
                                            break;
                                        }
                                        on_action(ScreenAction::Scroll { x: sx, y: sy, dx: vx, dy: vy });
                                    }
                                });
                            }
                        }
                    }
                    ScreenGestureMode::TrackpadMove => {
                        let (cx, cy) = cursor.get_untracked();
                        let dragging = drag_locked.get_untracked();
                        on_action(ScreenAction::Pointer {
                            x: cx,
                            y: cy,
                            phase: if dragging { PointerPhase::Drag } else { PointerPhase::Move },
                            button: MouseButton::Left,
                        });
                    }
                    ScreenGestureMode::Dragging => {
                        let (tx, ty) = if trackpad {
                            cursor.get_untracked()
                        } else if let Some(pt) = share_point(to, true) {
                            pt
                        } else {
                            return;
                        };
                        on_action(ScreenAction::Pointer {
                            x: tx,
                            y: ty,
                            phase: PointerPhase::Up,
                            button: MouseButton::Left,
                        });
                        on_action(ScreenAction::Dragging(false));
                    }
                    ScreenGestureMode::RightClickPending => {
                        if let Some((ox, oy)) = share_point(current.origin, false) {
                            flash_tap(current.origin, true);
                            on_action(ScreenAction::Click { x: ox, y: oy, button: MouseButton::Right, clicks: 1 });
                        }
                    }
                    ScreenGestureMode::Pending => {
                        if trackpad {
                            let elapsed = (now - current.began_ms).max(0.0);
                            if elapsed > TRACKPAD_TAP_MAX_MS || moved_points(current.origin, to) > TRACKPAD_TAP_MAX_PT {
                                return;
                            }
                            let (cx, cy) = cursor.get_untracked();
                            if drag_locked.get_untracked() {
                                drag_locked.set(false);
                                on_action(ScreenAction::DragLockChanged(false));
                                on_action(ScreenAction::Pointer {
                                    x: cx,
                                    y: cy,
                                    phase: PointerPhase::Up,
                                    button: MouseButton::Left,
                                });
                                on_action(ScreenAction::Dragging(false));
                                haptic(Haptic::Selection);
                                return;
                            }
                            let clicks = last_click.with(|prev| {
                                let count = match *prev {
                                    Some(last) if (now - last.timestamp).abs() <= DOUBLE_CLICK_MS => {
                                        (last.count + 1).min(3)
                                    }
                                    _ => 1,
                                };
                                *prev = Some(LastClick { at: to, timestamp: now, touched_ms, count });
                                count
                            });
                            if let Some(vis) = display_to_room(
                                pictures,
                                untracked(geometry),
                                zoom.get_untracked(),
                                room.get_untracked(),
                                cx,
                                cy,
                            ) {
                                flash_tap(vis, false);
                            }
                            haptic(Haptic::Impact(HapticImpact::Light));
                            on_action(ScreenAction::Click { x: cx, y: cy, button: MouseButton::Left, clicks });
                        } else if let Some((tx, ty)) = share_point(to, false) {
                            let clicks = last_click.with(|prev| {
                                let count = match *prev {
                                    Some(last)
                                        if (now - last.timestamp).abs() <= DOUBLE_CLICK_MS
                                            && moved_points(last.at, to) <= DOUBLE_CLICK_DIST_PT =>
                                    {
                                        (last.count + 1).min(3)
                                    }
                                    _ => 1,
                                };
                                *prev = Some(LastClick { at: to, timestamp: now, touched_ms, count });
                                count
                            });
                            flash_tap(to, false);
                            if !is_desktop() {
                                haptic(Haptic::Impact(HapticImpact::Light));
                            }
                            on_action(ScreenAction::Click { x: tx, y: ty, button: MouseButton::Left, clicks });
                        }
                    }
                }
            }
            TouchPhase::Cancel => {
                origin_shown.set(false);
                mark_shown.set(false);
                if let Some(current) = gesture.get_untracked() {
                    gesture.set(None);
                    if current.mode == ScreenGestureMode::Dragging {
                        let (x, y) = if trackpad {
                            cursor.get_untracked()
                        } else {
                            share_point(current.last_point, true).unwrap_or((0.5, 0.5))
                        };
                        on_action(ScreenAction::Pointer { x, y, phase: PointerPhase::Up, button: MouseButton::Left });
                        on_action(ScreenAction::Dragging(false));
                    } else if current.mode == ScreenGestureMode::Pinching {
                        commit_zoom(zoom.get_untracked(), true);
                    }
                }
            }
        }
    };

    let desktop_pinch = move |event: &PinchEvent| {
        let z = zoom.get_untracked();
        let next_scale = (z.scale * (1.0 + f64::from(event.delta.0))).clamp(1.0, 4.0);
        let (fx, fy) = share_point(event.position, true).unwrap_or((z.cx, z.cy));
        let next = if next_scale <= 1.04 {
            ZoomView::default()
        } else {
            ZoomView::clamped(next_scale, z.cx + (fx - z.cx) * 0.2, z.cy + (fy - z.cy) * 0.2)
        };
        zoom.set(next);
        commit_zoom(next, !next.is_zoomed());
    };

    let context_menu = move |event: &ContextMenuEvent| {
        if unix_ms() < untracked(taps_from_ms) {
            return;
        }
        if taking.get_untracked() {
            surface.focus();
        }
        if let Some((x, y)) = share_point(event.position, false) {
            flash_tap(event.position, true);
            on_action(ScreenAction::Click { x, y, button: MouseButton::Right, clicks: 1 });
        }
    };

    let aux_click = move |event: &AuxClickEvent| {
        if event.button == AuxClickButton::Middle
            && unix_ms() >= untracked(taps_from_ms)
            && let Some((x, y)) = share_point(event.position, false)
        {
            flash_tap(event.position, false);
            on_action(ScreenAction::Click { x, y, button: MouseButton::Middle, clicks: 1 });
        }
    };

    let wheeled = move |event: &WheelEvent| {
        let Some((x, y)) = share_point(event.position, false) else { return };
        let pts = event.delta.points(px(WHEEL_LINE_PT));
        let now = unix_ms();
        let (immediate, trailing_seq) = wheel_state.with(|acc| {
            acc.dx += f64::from(pts.x.0);
            acc.dy += f64::from(pts.y.0);
            acc.x = x;
            acc.y = y;
            if now - acc.last_sent_ms >= WHEEL_INTERVAL_MS || acc.dx.abs() >= 48.0 || acc.dy.abs() >= 48.0 {
                let out = (acc.x, acc.y, acc.dx, acc.dy);
                acc.dx = 0.0;
                acc.dy = 0.0;
                acc.last_sent_ms = now;
                acc.flush_seq = acc.flush_seq.wrapping_add(1);
                (Some(out), None)
            } else {
                acc.flush_seq = acc.flush_seq.wrapping_add(1);
                (None, Some(acc.flush_seq))
            }
        });
        if let Some((sx, sy, dx, dy)) = immediate
            && (dx.abs() >= 0.5 || dy.abs() >= 0.5)
        {
            on_action(ScreenAction::Scroll { x: sx, y: sy, dx, dy });
        } else if let Some(seq) = trailing_seq {
            spawn(async move {
                timer(Duration::from_millis(WHEEL_INTERVAL_MS as u64)).await;
                let pending = wheel_state.try_with(|acc| {
                    if acc.flush_seq == seq && (acc.dx.abs() >= 0.5 || acc.dy.abs() >= 0.5) {
                        let out = (acc.x, acc.y, acc.dx, acc.dy);
                        acc.dx = 0.0;
                        acc.dy = 0.0;
                        acc.last_sent_ms = unix_ms();
                        Some(out)
                    } else {
                        None
                    }
                });
                if let Some(Some((sx, sy, dx, dy))) = pending {
                    on_action(ScreenAction::Scroll { x: sx, y: sy, dx, dy });
                }
            });
        }
    };

    let pressed = move |_: &PressEvent| {
        if taking.get_untracked() {
            surface.focus();
        }
        on_action(ScreenAction::Focus);
    };

    let keyed = move |event: &KeyEvent| {
        if !taking.get_untracked() {
            return;
        }
        if let Some(key) = remote_key(event) {
            on_action(ScreenAction::Key(key));
        }
    };

    view()
        .element_ref(&surface)
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(crate::ui::paint::MUTED)
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(Tr("app.devices_screen.the_computers_screen"))
        .focusable(move || taking.get())
        .capture_keys(move || if taking.get() { KeyCapture::All } else { KeyCapture::None })
        .on_layout(move |bounds: &Bounds<Points>| {
            let prev = room.get_untracked();
            if prev != bounds.size {
                room.set(bounds.size);
                let next_px = (bounds.size.width.0 * 2.0).round() as u32;
                let prev_px = (prev.width.0 * 2.0).round() as u32;
                if bounds.size.width.0 > 1.0 && next_px != prev_px {
                    on_action(ScreenAction::Resize(next_px));
                }
            }
        })
        .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_touch(touch_event)
        .on_pinch(desktop_pinch)
        .on_context_menu(context_menu)
        .on_aux_click(aux_click)
        .on_wheel(wheeled)
        .on_press(pressed)
        .on_key_down(keyed)
        .child(places_zoomed(pictures, geometry, zoom, room))
        .child(tap_mark(tap_at, tap_shown, tap_secondary))
        .child(origin_mark(origin_at, origin_shown))
        .child(hold_mark(mark_at, mark_shown))
        .child(virtual_cursor_mark(
            pictures,
            geometry,
            zoom,
            room,
            cursor,
            move || mode() == ScreenInputMode::Trackpad,
            move || drag_locked.get(),
        ))
}

#[derive(Clone, Copy, PartialEq)]
struct Press {
    at: Point<Points>,
    began_ms: f64,
    hold_round: Option<u64>,
    engaged: bool,
    dragged: bool,
    hold_elapsed_ms: Option<f64>,
}

fn inside((x, y): (f64, f64)) -> bool {
    (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)
}

fn moved_far((x, y): (f64, f64), (to_x, to_y): (f64, f64)) -> bool {
    (to_x - x).hypot(to_y - y) >= HOLD_MOVED
}

fn clamp_ms(ms: f64) -> u32 {
    ms.round().clamp(0.0, f64::from(u32::MAX)) as u32
}

fn origin_mark(at: Signal<Point<Points>>, shown: Signal<bool>) -> impl IntoElement {
    let half = ORIGIN_DOT / 2.0;
    let dot = view()
        .size_full()
        .rounded_full()
        .border_1()
        .border_color(|| ink(Ink::Scrim).opacity(0.45))
        .bg(|| ink(Ink::ScrimForeground).opacity(0.85))
        .opacity(move || if shown.get() { 1.0_f32 } else { 0.0 })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out();
    view()
        .absolute()
        .left(move || px(at.get().x.0 - half))
        .top(move || px(at.get().y.0 - half))
        .w(px(ORIGIN_DOT))
        .h(px(ORIGIN_DOT))
        .pointer_events(PointerEvents::None)
        .child(dot)
}

fn hold_mark(at: Signal<Point<Points>>, shown: Signal<bool>) -> impl IntoElement {
    let half = HOLD_RING / 2.0;
    let ring = view()
        .size_full()
        .rounded_full()
        .border_2()
        .border_color(|| ink(Ink::ScrimForeground).opacity(0.9))
        .bg(|| ink(Ink::Scrim).opacity(0.28))
        .shadow_sm()
        .opacity(move || if shown.get() { 1.0_f32 } else { 0.0 })
        .scale(move || if shown.get() || reduce_motion() { 1.0_f32 } else { 0.72 })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out();
    view()
        .absolute()
        .left(move || px(at.get().x.0 - half))
        .top(move || px(at.get().y.0 - half))
        .w(px(HOLD_RING))
        .h(px(HOLD_RING))
        .pointer_events(PointerEvents::None)
        .child(ring)
}

pub fn device_picture(
    source: impl Fn() -> SharedString + Copy + 'static,
    on_touch: impl Fn((f64, f64), (f64, f64)) + Copy + 'static,
    on_hold: impl Fn((f64, f64), u32) + Copy + 'static,
    on_drag: impl Fn((f64, f64), (f64, f64), u32) + Copy + 'static,
) -> View {
    device_picture_with(pictures_of(source), on_touch, on_hold, on_drag)
}

fn device_picture_with(
    pictures: Signal<Pictures>,
    on_touch: impl Fn((f64, f64), (f64, f64)) + Copy + 'static,
    on_hold: impl Fn((f64, f64), u32) + Copy + 'static,
    on_drag: impl Fn((f64, f64), (f64, f64), u32) + Copy + 'static,
) -> View {
    let room = signal(Size::<Points>::default());
    let press = signal(None::<Press>);
    let round = signal(0_u64);
    let mark_at = signal(Point::<Points>::default());
    let mark_shown = signal(false);
    let origin_at = signal(Point::<Points>::default());
    let origin_shown = signal(false);

    let granted = move |event: &ResponderEvent| {
        let at = event.location;
        round.update(|n| *n += 1);
        let this = round.get_untracked();
        mark_shown.set(false);
        origin_shown.set(false);
        let on_screen = share(pictures, room.get_untracked(), at).is_some_and(inside);
        press.set(Some(Press {
            at,
            began_ms: event.timestamp,
            hold_round: on_screen.then_some(this),
            engaged: false,
            dragged: false,
            hold_elapsed_ms: None,
        }));
        if on_screen {
            spawn(async move {
                timer(HOLD_AFTER).await;
                let Some(mut current) = press.try_get().flatten().filter(|p| p.hold_round == Some(this)) else {
                    return;
                };
                current.engaged = true;
                let _ = press.try_set(Some(current));
                let _ = mark_at.try_set(at);
                let _ = mark_shown.try_set(true);
            });
        }
    };

    let moved = move |event: &ResponderEvent| {
        let Some(mut current) = press.get_untracked() else { return };
        let delta = event.gesture.delta;
        let to = Point { x: Points(current.at.x.0 + delta.x.0), y: Points(current.at.y.0 + delta.y.0) };
        if current.engaged {
            mark_at.set(to);
            if !current.dragged {
                let room = room.get_untracked();
                if let (Some(from), Some(to_share)) = (share(pictures, room, current.at), share(pictures, room, to))
                    && moved_far(from, to_share)
                {
                    current.dragged = true;
                    current.hold_elapsed_ms = Some((event.timestamp - current.began_ms).max(0.0));
                    press.set(Some(current));
                    origin_at.set(current.at);
                    origin_shown.set(true);
                }
            }
            return;
        }
        if current.hold_round.is_none() {
            return;
        }
        let room = room.get_untracked();
        if let (Some(from), Some(to_share)) = (share(pictures, room, current.at), share(pictures, room, to))
            && moved_far(from, to_share)
        {
            current.hold_round = None;
            press.set(Some(current));
        }
    };

    let lifted = move |event: &ResponderEvent| {
        mark_shown.set(false);
        origin_shown.set(false);
        let Some(current) = press.get_untracked() else { return };
        press.set(None);
        let delta = event.gesture.delta;
        let to = Point { x: Points(current.at.x.0 + delta.x.0), y: Points(current.at.y.0 + delta.y.0) };
        let room = room.get_untracked();
        if let (Some(from), Some(to)) = (share(pictures, room, current.at), share(pictures, room, to)) {
            let elapsed_ms = (event.timestamp - current.began_ms).max(0.0);
            let held =
                current.engaged || (current.hold_round.is_some() && elapsed_ms >= HOLD_AFTER.as_secs_f64() * 1000.0);
            if held && inside(from) {
                if moved_far(from, to) {
                    let hold_ms = clamp_ms(current.hold_elapsed_ms.unwrap_or(elapsed_ms));
                    on_drag(from, to, hold_ms);
                } else if !current.dragged {
                    on_hold(from, clamp_ms(elapsed_ms));
                }
            } else {
                on_touch(from, to);
            }
        }
    };

    let terminated = move |_: &ResponderEvent| {
        press.set(None);
        mark_shown.set(false);
        origin_shown.set(false);
    };

    view()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label(Tr("app.devices_screen.the_simulators_screen"))
        .on_layout(move |bounds: &Bounds<Points>| {
            if room.get_untracked() != bounds.size {
                room.set(bounds.size);
            }
        })
        .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(granted)
        .on_responder_move(moved)
        .on_responder_release(lifted)
        .on_responder_terminate(terminated)
        .child(places(pictures))
        .child(origin_mark(origin_at, origin_shown))
        .child(hold_mark(mark_at, mark_shown))
}

/// Two places for pictures: the one shown, and the other, where the newest
/// picture loads out of sight until it takes over.
#[derive(Clone, Default, PartialEq)]
struct Pictures {
    sources: [SharedString; 2],
    sizes: [Option<Size<Points>>; 2],
    shown: usize,
    newest: usize,
}

impl Pictures {
    fn arrived(&mut self, source: SharedString) {
        if source.is_empty() {
            *self = Self::default();
            return;
        }
        if self.sources[self.shown] == source {
            self.newest = self.shown;
            return;
        }
        let hidden = 1 - self.shown;
        if self.sources[hidden] != source {
            self.sources[hidden] = source;
            self.sizes[hidden] = None;
        }
        self.newest = hidden;
        if self.sizes[hidden].is_some() {
            self.shown = hidden;
        }
    }

    fn loaded(&mut self, at: usize, size: Size<Points>) {
        self.sizes[at] = Some(size);
        if at == self.newest {
            self.shown = at;
        }
    }

    fn source(&self, at: usize) -> SharedString {
        self.sources[at].clone()
    }

    fn shows(&self, at: usize) -> bool {
        self.shown == at && self.sizes[at].is_some()
    }

    fn shown_size(&self) -> Option<Size<Points>> {
        self.sizes[self.shown]
    }
}

const SECRET: f32 = 360.0;

/// A line for words to type on another computer: masked for its lock-screen password, or plain
/// letters when typing into a window on it. Sent with Return or with the arrow at its end, which
/// `acts` names; when empty and `on_empty_return` is given, pressing Return sends a Return key.
#[allow(clippy::too_many_arguments)]
pub fn secret_field(
    name: &'static str,
    invites: impl IntoReactive<String>,
    acts: impl Fn() -> &'static str + 'static,
    masked: impl Fn() -> bool + Copy + 'static,
    auto_focus: bool,
    field_ref: Option<&ElementRef>,
    on_send: impl Fn(String) + Copy + 'static,
    on_empty_return: Option<impl Fn() + Copy + 'static>,
) -> View {
    secret_field_with_focus(
        name,
        invites,
        acts,
        masked,
        auto_focus,
        field_ref,
        on_send,
        on_empty_return,
        None::<fn(bool)>,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn secret_field_with_focus(
    name: &'static str,
    invites: impl IntoReactive<String>,
    acts: impl Fn() -> &'static str + 'static,
    masked: impl Fn() -> bool + Copy + 'static,
    auto_focus: bool,
    field_ref: Option<&ElementRef>,
    on_send: impl Fn(String) + Copy + 'static,
    on_empty_return: Option<impl Fn() + Copy + 'static>,
    on_focus_change: Option<impl Fn(bool) + Copy + 'static>,
) -> View {
    let typed = signal(String::new());
    let send = move || {
        let text = typed.get_untracked();
        if !text.is_empty() {
            on_send(text);
            typed.set(String::new());
        } else if let Some(empty_return) = on_empty_return {
            empty_return();
        }
    };
    let field = input()
        .value(move || typed.get())
        .on_change(move |text: &str| typed.set(text.to_owned()))
        .on_submit(move |_: &str| send())
        .masked(masked)
        .auto_fill(move || if masked() { AutoFill::Password } else { AutoFill::Off })
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .auto_focus(auto_focus)
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(crate::i18n::tr_or_literal(name))
        .flex_1()
        .min_w(px(0.0))
        .h(px(room::control()))
        .pl_4()
        .text_size(px(if room::fingers() { 16.0 } else { 14.0 }));
    let field = match on_focus_change {
        Some(changed) => field.on_focus(move || changed(true)).on_blur(move || changed(false)),
        None => field,
    };
    let field = match field_ref {
        Some(handle) => field.element_ref(handle),
        None => field,
    };
    let go = inline_commit_icon_button(|| Icon::Onward, move || crate::i18n::tr_or_literal(acts()))
        .disabled(move || typed.with(String::is_empty))
        .on_press(send)
        .nav_focus_in_scope_when(
            2,
            25,
            false,
            move || typed.with(|t| !t.is_empty()),
            move || {
                send();
                true
            },
        );
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .max_w(px(SECRET))
        .pr(px(3.0))
        .rounded_full()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .shadow_sm()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_within(|s| s.border_color(crate::ui::paint::RING))
        .child(field)
        .child(go)
}

/// Live-streaming mobile text input: diffs committed text changes to stream characters,
/// autocorrect/swipe edits, and Backspace immediately as you type (preserving CJK/IME composition
/// until commit), and sends Return on submit.
pub fn live_text_field(
    name: &'static str,
    invites: impl IntoReactive<String>,
    field_ref: &ElementRef,
    on_text: impl Fn(String) + Copy + 'static,
    on_backspace: impl Fn() + Copy + 'static,
    on_return: impl Fn() + Copy + 'static,
    on_focus_change: impl Fn(bool) + Copy + 'static,
) -> View {
    let buffer = signal(String::new());
    let committed = stored(String::new());
    let composing = signal(false);
    let sync_diff = move |next: &str| {
        let (deletes, added) = committed.with(|prev| {
            let mut prev_chars = prev.chars().peekable();
            let mut next_chars = next.chars().peekable();
            let mut common_bytes = 0usize;
            while let (Some(&a), Some(&b)) = (prev_chars.peek(), next_chars.peek()) {
                if a != b {
                    break;
                }
                common_bytes += a.len_utf8();
                prev_chars.next();
                next_chars.next();
            }
            let deletes = prev_chars.count();
            let added = next[common_bytes..].to_owned();
            *prev = next.to_owned();
            (deletes, added)
        });
        for _ in 0..deletes {
            on_backspace();
        }
        if !added.is_empty() {
            on_text(added);
        }
    };
    let field = input()
        .element_ref(field_ref)
        .value(move || buffer.get())
        .on_composition_change(move |comp: &Composition| {
            let was = composing.get_untracked();
            composing.set(comp.composing);
            if was && !comp.composing {
                let pending = buffer.get_untracked();
                sync_diff(&pending);
            }
        })
        .on_change(move |text: &str| {
            buffer.set(text.to_owned());
            if !composing.get_untracked() {
                sync_diff(text);
            }
        })
        .on_key_press(move |key: &str| {
            if key == "Backspace" && !composing.get_untracked() && buffer.with_untracked(String::is_empty) {
                on_backspace();
            }
        })
        .on_submit(move |_: &str| {
            if !composing.get_untracked() {
                let pending = buffer.get_untracked();
                sync_diff(&pending);
            }
            committed.replace(String::new());
            buffer.set(String::new());
            on_return();
        })
        .on_focus(move || on_focus_change(true))
        .on_blur(move || on_focus_change(false))
        .auto_capitalize(AutoCapitalize::None)
        .auto_correct(false)
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(crate::i18n::tr_or_literal(name))
        .flex_1()
        .min_w(px(0.0))
        .h(px(room::control()))
        .px_3p5()
        .text_size(px(16.0));
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .shadow_sm()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_within(|s| s.border_color(crate::ui::paint::RING))
        .child(field)
}

#[cfg(test)]
mod tests;
