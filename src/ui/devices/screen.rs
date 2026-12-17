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
        tokens::{self, Ink, ink},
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
    let place = move |at: usize| {
        let source = computed(move || pictures.with(|pictures| pictures.source(at)));
        when(
            move || source.with(|source| !source.is_empty()),
            move || {
                image(move || ImageSrc::from(source.get()))
                    .object_fit(ResizeMode::Contain)
                    .absolute()
                    .inset(px(0.0))
                    .style_when(move || !pictures.with(|pictures| pictures.shows(at)), |s| s.opacity(0.0))
                    .on_load(move |size: &Size<DevicePixels>| {
                        let size = Size::new(Points(size.width.0 as f32), Points(size.height.0 as f32));
                        pictures.update(|pictures| pictures.loaded(at, size));
                    })
            },
        )
    };
    view()
        .absolute()
        .left(move || px(layout_rect().0))
        .top(move || px(layout_rect().1))
        .w(move || px(layout_rect().2))
        .h(move || px(layout_rect().3))
        .pointer_events(PointerEvents::None)
        .child(place(0))
        .child(place(1))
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
    let (x0, y0, w, h) = if zoom.is_zoomed() {
        zoom.rect()
    } else if let Some(g) = geometry {
        (g.pic_x0, g.pic_y0, g.pic_w, g.pic_h)
    } else {
        (0.0, 0.0, 1.0, 1.0)
    };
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
    let (x0, y0, w, h) = if zoom.is_zoomed() {
        zoom.rect()
    } else if let Some(g) = geometry {
        (g.pic_x0, g.pic_y0, g.pic_w, g.pic_h)
    } else {
        (0.0, 0.0, 1.0, 1.0)
    };
    let vx = ((fx - x0) / w.max(0.001)) as f32;
    let vy = ((fy - y0) / h.max(0.001)) as f32;
    Some(Point::new(px(base.origin.x.0 + vx * base.size.width.0), px(base.origin.y.0 + vy * base.size.height.0)))
}

fn places(pictures: Signal<Pictures>) -> View {
    let place = move |at: usize| {
        let source = computed(move || pictures.with(|pictures| pictures.source(at)));
        when(
            move || source.with(|source| !source.is_empty()),
            move || {
                image(move || ImageSrc::from(source.get()))
                    .object_fit(ResizeMode::Contain)
                    .absolute()
                    .inset(px(0.0))
                    .style_when(move || !pictures.with(|pictures| pictures.shows(at)), |s| s.opacity(0.0))
                    .on_load(move |size: &Size<DevicePixels>| {
                        let size = Size::new(Points(size.width.0 as f32), Points(size.height.0 as f32));
                        pictures.update(|pictures| pictures.loaded(at, size));
                    })
            },
        )
    };
    view().absolute().inset(px(0.0)).child(place(0)).child(place(1))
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
    let extra_ctrl = mac_client && event.modifiers.ctrl && !event.modifiers.cmd;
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
    scroll_acc_x: f64,
    scroll_acc_y: f64,
    /// Two-finger pinch/pan anchor state.
    pinch_start_dist: f32,
    pinch_start_mid: Point<Points>,
    pinch_start_zoom: ZoomView,
    /// True if this touch began as a quick second tap in Trackpad mode (double-tap & drag).
    tap_drag_armed: bool,
}

#[derive(Clone, Copy)]
struct LastClick {
    at: Point<Points>,
    timestamp: f64,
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
                .border_color(|| theme().primary)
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
/// keyboard + shortcut forwarding while `take_keys` is true.
#[allow(clippy::too_many_arguments)]
pub fn screen_picture(
    source: impl Fn() -> SharedString + Copy + 'static,
    geometry: impl Fn() -> Option<FrameGeometry> + Copy + 'static,
    zoom: Signal<ZoomView>,
    mode: impl Fn() -> ScreenInputMode + Copy + 'static,
    cursor: Signal<(f64, f64)>,
    drag_locked: Signal<bool>,
    on_action: impl Fn(ScreenAction) + Copy + 'static,
    take_keys: impl Fn() -> bool + Copy + 'static,
) -> View {
    screen_picture_with(pictures_of(source), geometry, zoom, mode, cursor, drag_locked, on_action, take_keys)
}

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
    let room = signal(Size::<Points>::default());
    let surface = element_ref();
    let taking = computed(take_keys);
    let gesture = signal(None::<ScreenGesture>);
    let round = signal(0_u64);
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
        let trackpad = untracked(mode) == ScreenInputMode::Trackpad;
        let active: Vec<&nsh_core::TouchPoint> = match event.phase {
            TouchPhase::End | TouchPhase::Cancel => event.points.iter().filter(|p| !p.changed).collect(),
            _ => event.points.iter().collect(),
        };

        match event.phase {
            TouchPhase::Start => {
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
                            scroll_acc_x: 0.0,
                            scroll_acc_y: 0.0,
                            pinch_start_dist: dist,
                            pinch_start_mid: mid,
                            pinch_start_zoom: zoom.get_untracked(),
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
                    scroll_acc_x: 0.0,
                    scroll_acc_y: 0.0,
                    pinch_start_dist: 1.0,
                    pinch_start_mid: at,
                    pinch_start_zoom: zoom.get_untracked(),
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
                    ) {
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
                        current.mode = ScreenGestureMode::TwoFingerScroll;
                        current.last_point = mid;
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
                            current.scroll_acc_x += -step_dx * TOUCH_SCROLL_GAIN;
                            current.scroll_acc_y += -step_dy * TOUCH_SCROLL_GAIN;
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
                        if current.tap_drag_armed && !drag_locked.get_untracked() {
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
                        let gain = (1.0 + f64::from(speed) * 0.035).min(2.5) / z.scale;
                        let dfx = (f64::from(step_x) / f64::from(base_sz.width.0.max(1.0))) * gain;
                        let dfy = (f64::from(step_y) / f64::from(base_sz.height.0.max(1.0))) * gain;
                        let (cx, cy) = cursor.get_untracked();
                        let next_c = ((cx + dfx).clamp(0.0, 1.0), (cy + dfy).clamp(0.0, 1.0));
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
                        if moved_points(current.origin, to) >= DRAG_THRESHOLD_PT {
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
                        } else if current.scroll_acc_x.abs() >= 1.0 || current.scroll_acc_y.abs() >= 1.0 {
                            let (sx, sy) = if trackpad {
                                cursor.get_untracked()
                            } else {
                                share_point(current.last_point, true).unwrap_or((0.5, 0.5))
                            };
                            on_action(ScreenAction::Scroll {
                                x: sx,
                                y: sy,
                                dx: current.scroll_acc_x,
                                dy: current.scroll_acc_y,
                            });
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
                                *prev = Some(LastClick { at: to, timestamp: now, count });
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
                                *prev = Some(LastClick { at: to, timestamp: now, count });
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
        .bg(|| theme().muted)
        .accessible(true)
        .role(AccessibilityRole::Button)
        .label("The computer\u{2019}s screen")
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
        .label("The simulator\u{2019}s screen")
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
        .label(name)
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .pl_4()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }));
    let field = match on_focus_change {
        Some(changed) => field.on_focus(move || changed(true)).on_blur(move || changed(false)),
        None => field,
    };
    let field = match field_ref {
        Some(handle) => field.element_ref(handle),
        None => field,
    };
    let go = inline_commit_icon_button(|| Icon::Onward, acts)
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
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .shadow_sm()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_within(|s| s.border_color(|| theme().ring))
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
        .label(name)
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .px_3p5()
        .text_size(px(16.0));
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .rounded_full()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .shadow_sm()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_within(|s| s.border_color(|| theme().ring))
        .child(field)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(width: f32) -> Size<Points> {
        Size::new(Points(width), Points(100.0))
    }

    fn arrived(pictures: &mut Pictures, source: &str) -> usize {
        pictures.arrived(SharedString::from(source.to_owned()));
        (0..2).find(|&at| pictures.source(at) == source).expect("the picture has a place")
    }

    fn showing(pictures: &Pictures) -> Option<SharedString> {
        (0..2).find(|&at| pictures.shows(at)).map(|at| pictures.source(at))
    }

    #[test]
    fn a_picture_shows_once_it_has_loaded_and_the_one_before_stays_until_then() {
        let mut pictures = Pictures::default();
        let first = arrived(&mut pictures, "first");
        assert_eq!(showing(&pictures), None);
        pictures.loaded(first, size(160.0));
        assert_eq!(showing(&pictures).as_deref(), Some("first"));
        let second = arrived(&mut pictures, "second");
        assert_ne!(second, first);
        assert_eq!(showing(&pictures).as_deref(), Some("first"));
        assert_eq!(pictures.shown_size(), Some(size(160.0)));
        pictures.loaded(second, size(120.0));
        assert_eq!(showing(&pictures).as_deref(), Some("second"));
        assert_eq!(pictures.shown_size(), Some(size(120.0)));
    }

    #[test]
    fn a_newer_picture_takes_the_place_of_one_still_loading() {
        let mut pictures = Pictures::default();
        let first = arrived(&mut pictures, "first");
        pictures.loaded(first, size(160.0));
        let second = arrived(&mut pictures, "second");
        let third = arrived(&mut pictures, "third");
        assert_eq!(third, second);
        pictures.loaded(third, size(160.0));
        assert_eq!(showing(&pictures).as_deref(), Some("third"));
    }

    #[test]
    fn the_picture_shown_loading_again_does_not_bring_back_an_older_one() {
        let mut pictures = Pictures::default();
        let first = arrived(&mut pictures, "first");
        pictures.loaded(first, size(160.0));
        let second = arrived(&mut pictures, "second");
        pictures.loaded(second, size(160.0));
        pictures.loaded(first, size(160.0));
        assert_eq!(showing(&pictures).as_deref(), Some("second"));
    }

    #[test]
    fn a_picture_back_again_shows_at_once_where_it_had_loaded() {
        let mut pictures = Pictures::default();
        let first = arrived(&mut pictures, "first");
        pictures.loaded(first, size(160.0));
        let second = arrived(&mut pictures, "second");
        assert_eq!(arrived(&mut pictures, "first"), first);
        pictures.loaded(second, size(160.0));
        assert_eq!(showing(&pictures).as_deref(), Some("first"));
        arrived(&mut pictures, "second");
        assert_eq!(showing(&pictures).as_deref(), Some("second"));
    }

    #[test]
    fn hardware_keys_forward_letters_control_keys_and_editing_shortcuts_while_keeping_window_shortcuts_local() {
        let mut a = KeyEvent::default();
        a.key = "a".into();
        assert_eq!(remote_key_for(&a, true), Some(RemoteKey::Text("a".into())));

        let mut upper = KeyEvent::default();
        upper.key = "A".into();
        upper.modifiers.shift = true;
        assert_eq!(remote_key_for(&upper, true), Some(RemoteKey::Text("A".into())));

        let mut space = KeyEvent::default();
        space.key = " ".into();
        assert_eq!(remote_key_for(&space, true), Some(RemoteKey::Text(" ".into())));

        let mut enter = KeyEvent::default();
        enter.key = "Enter".into();
        assert_eq!(remote_key_for(&enter, true), Some(RemoteKey::Key(Key::Return, KeyModifiers::default())));

        let mut back = KeyEvent::default();
        back.key = "Backspace".into();
        assert_eq!(remote_key_for(&back, true), Some(RemoteKey::Key(Key::Delete, KeyModifiers::default())));

        let mut esc = KeyEvent::default();
        esc.key = "Escape".into();
        assert_eq!(remote_key_for(&esc, false), Some(RemoteKey::Key(Key::Escape, KeyModifiers::default())));

        // Window management shortcuts stay local.
        let mut cmd_w = KeyEvent::default();
        cmd_w.key = "w".into();
        cmd_w.modifiers.cmd = true;
        assert_eq!(remote_key_for(&cmd_w, true), None);

        // Clipboard shortcuts map to shared clipboard actions on both macOS and Windows.
        let mut cmd_v = KeyEvent::default();
        cmd_v.key = "v".into();
        cmd_v.modifiers.cmd = true;
        assert_eq!(remote_key_for(&cmd_v, true), Some(RemoteKey::PasteClipboard));

        let mut ctrl_c = KeyEvent::default();
        ctrl_c.key = "c".into();
        ctrl_c.modifiers.ctrl = true;
        assert_eq!(remote_key_for(&ctrl_c, false), Some(RemoteKey::CopyClipboard { cut: false }));

        let mut ctrl_z = KeyEvent::default();
        ctrl_z.key = "z".into();
        ctrl_z.modifiers.ctrl = true;
        assert_eq!(
            remote_key_for(&ctrl_z, false),
            Some(RemoteKey::Hotkey {
                key: "z".into(),
                modifiers: KeyModifiers { primary: true, ..Default::default() }
            })
        );

        // Multi-modifier chords & function keys forward cleanly while Alt+F4 stays local.
        let mut cmd_shift_z = KeyEvent::default();
        cmd_shift_z.key = "z".into();
        cmd_shift_z.modifiers.cmd = true;
        cmd_shift_z.modifiers.shift = true;
        assert_eq!(
            remote_key_for(&cmd_shift_z, true),
            Some(RemoteKey::Hotkey {
                key: "z".into(),
                modifiers: KeyModifiers { primary: true, shift: true, ..Default::default() },
            })
        );

        let mut cmd_opt_i = KeyEvent::default();
        cmd_opt_i.key = "i".into();
        cmd_opt_i.modifiers.cmd = true;
        cmd_opt_i.modifiers.alt = true;
        assert_eq!(
            remote_key_for(&cmd_opt_i, true),
            Some(RemoteKey::Hotkey {
                key: "i".into(),
                modifiers: KeyModifiers { primary: true, alt: true, ..Default::default() },
            })
        );

        let mut ctrl_space = KeyEvent::default();
        ctrl_space.key = " ".into();
        ctrl_space.modifiers.ctrl = true;
        assert_eq!(
            remote_key_for(&ctrl_space, false),
            Some(RemoteKey::Key(Key::Space, KeyModifiers { primary: true, ..Default::default() }))
        );

        let mut f5 = KeyEvent::default();
        f5.key = "F5".into();
        assert_eq!(remote_key_for(&f5, false), Some(RemoteKey::Key(Key::F5, KeyModifiers::default())));

        let mut alt_f4 = KeyEvent::default();
        alt_f4.key = "F4".into();
        alt_f4.modifiers.alt = true;
        assert_eq!(remote_key_for(&alt_f4, false), None);

        let mut shift_only = KeyEvent::default();
        shift_only.key = "Shift".into();
        assert_eq!(remote_key_for(&shift_only, true), None);
    }

    #[test]
    fn screen_picture_supports_touch_long_press_right_click_and_two_finger_scroll() {
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{Headless, TouchAction, TouchPointer};

        #[component]
        fn TouchScreenSurface() -> impl IntoElement {
            let log = signal(String::new());
            let zoom = signal(ZoomView::default());
            let cursor = signal((0.5, 0.5));
            let drag_locked = signal(false);
            let pictures = signal(Pictures::default());
            pictures.update(|p| {
                p.arrived("frame".into());
                p.loaded(0, Size::new(Points(400.0), Points(800.0)));
            });
            let geom =
                FrameGeometry { display_w: 400.0, display_h: 800.0, pic_x0: 0.0, pic_y0: 0.0, pic_w: 1.0, pic_h: 1.0 };
            crate::app_window().id("touch-screen").open(true).content(move || {
                let surface = screen_picture_with(
                    pictures,
                    move || Some(geom),
                    zoom,
                    || ScreenInputMode::Direct,
                    cursor,
                    drag_locked,
                    move |action| match action {
                        ScreenAction::Click { button: MouseButton::Right, clicks: 1, .. } => {
                            log.update(|s| {
                                if !s.is_empty() {
                                    s.push(',');
                                }
                                s.push_str("right");
                            });
                        }
                        ScreenAction::Scroll { dy, .. } if dy > 0.0 => {
                            log.update(|s| {
                                if !s.ends_with("scroll_down") {
                                    if !s.is_empty() {
                                        s.push(',');
                                    }
                                    s.push_str("scroll_down");
                                }
                            });
                        }
                        _ => {}
                    },
                    || true,
                )
                .test_id("remote-touch");
                view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("ev:{}", log.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<TouchScreenSurface>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.viewport = Size::new(Points(400.0), Points(840.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:remote-touch").unwrap();

        // 1. Stationary long-press on mobile triggers right-click.
        app.touch(&[TouchPointer::new(
            1,
            vec![
                TouchAction::Down {
                    target: "id:remote-touch".into(),
                    position: Some(Point::new(px(200.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(520)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:ev:right").unwrap();

        // 2. Two-finger upward drag scrolls down naturally.
        app.touch(&[
            TouchPointer::new(
                2,
                vec![
                    TouchAction::Down {
                        target: "id:remote-touch".into(),
                        position: Some(Point::new(px(160.0), px(500.0))),
                    },
                    TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                    TouchAction::Move { position: Point::new(px(160.0), px(380.0)) },
                    TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                    TouchAction::Up,
                ],
            ),
            TouchPointer::new(
                3,
                vec![
                    TouchAction::Down {
                        target: "id:remote-touch".into(),
                        position: Some(Point::new(px(240.0), px(500.0))),
                    },
                    TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                    TouchAction::Move { position: Point::new(px(240.0), px(380.0)) },
                    TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                    TouchAction::Up,
                ],
            ),
        ])
        .unwrap();
        app.wait_for("text:ev:right,scroll_down").unwrap();
    }

    #[test]
    fn screen_picture_trackpad_glides_clicks_two_finger_right_clicks_and_pinches_to_zoom() {
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{Headless, TouchAction, TouchPointer};

        #[component]
        fn TrackpadSurface() -> impl IntoElement {
            let log = signal(String::new());
            let zoom = signal(ZoomView::default());
            let cursor = signal((0.5, 0.5));
            let drag_locked = signal(false);
            let pictures = signal(Pictures::default());
            pictures.update(|p| {
                p.arrived("frame".into());
                p.loaded(0, Size::new(Points(400.0), Points(800.0)));
            });
            let geom = FrameGeometry {
                display_w: 1920.0,
                display_h: 1080.0,
                pic_x0: 0.0,
                pic_y0: 0.0,
                pic_w: 1.0,
                pic_h: 1.0,
            };
            let push = move |entry: &str| {
                log.update(|s| {
                    if s.ends_with(entry) {
                        return;
                    }
                    if !s.is_empty() {
                        s.push(',');
                    }
                    s.push_str(entry);
                });
            };
            crate::app_window().id("trackpad-screen").open(true).content(move || {
                let surface = screen_picture_with(
                    pictures,
                    move || Some(geom),
                    zoom,
                    || ScreenInputMode::Trackpad,
                    cursor,
                    drag_locked,
                    move |action| match action {
                        ScreenAction::Pointer { phase: PointerPhase::Move, x, .. } if x > 0.55 => push("moved"),
                        ScreenAction::Click { button: MouseButton::Left, clicks: 1, x, .. } if x > 0.55 => {
                            push("left_at_cursor")
                        }
                        ScreenAction::Click { button: MouseButton::Right, clicks: 1, .. } => push("two_finger_right"),
                        ScreenAction::Zoom(z) if z.scale > 1.3 => push("zoomed"),
                        _ => {}
                    },
                    || true,
                )
                .test_id("remote-trackpad");
                view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("tp:{}", log.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<TrackpadSurface>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.viewport = Size::new(Points(400.0), Points(840.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:remote-trackpad").unwrap();

        // 1. One-finger glide moves virtual cursor right & emits hover PointerPhase::Move.
        app.touch(&[TouchPointer::new(
            1,
            vec![
                TouchAction::Down {
                    target: "id:remote-trackpad".into(),
                    position: Some(Point::new(px(120.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Move { position: Point::new(px(220.0), px(400.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:tp:moved").unwrap();

        // 2. Quick 1-finger tap clicks at the moved virtual cursor (x > 0.55), NOT at the tap position!
        app.touch(&[TouchPointer::new(
            2,
            vec![
                TouchAction::Down {
                    target: "id:remote-trackpad".into(),
                    position: Some(Point::new(px(80.0), px(600.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:tp:moved,left_at_cursor").unwrap();

        // 3. Quick 2-finger tap triggers right-click.
        app.touch(&[
            TouchPointer::new(
                3,
                vec![
                    TouchAction::Down {
                        target: "id:remote-trackpad".into(),
                        position: Some(Point::new(px(160.0), px(400.0))),
                    },
                    TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                    TouchAction::Up,
                ],
            ),
            TouchPointer::new(
                4,
                vec![
                    TouchAction::Down {
                        target: "id:remote-trackpad".into(),
                        position: Some(Point::new(px(240.0), px(400.0))),
                    },
                    TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                    TouchAction::Up,
                ],
            ),
        ])
        .unwrap();
        app.wait_for("text:tp:moved,left_at_cursor,two_finger_right").unwrap();

        // 4. Two-finger spread pinches to zoom in and emits ScreenAction::Zoom.
        app.touch(&[
            TouchPointer::new(
                5,
                vec![
                    TouchAction::Down {
                        target: "id:remote-trackpad".into(),
                        position: Some(Point::new(px(170.0), px(400.0))),
                    },
                    TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                    TouchAction::Move { position: Point::new(px(100.0), px(400.0)) },
                    TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                    TouchAction::Up,
                ],
            ),
            TouchPointer::new(
                6,
                vec![
                    TouchAction::Down {
                        target: "id:remote-trackpad".into(),
                        position: Some(Point::new(px(230.0), px(400.0))),
                    },
                    TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                    TouchAction::Move { position: Point::new(px(300.0), px(400.0)) },
                    TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                    TouchAction::Up,
                ],
            ),
        ])
        .unwrap();
        app.wait_for("text:tp:moved,left_at_cursor,two_finger_right,zoomed").unwrap();
    }

    #[test]
    fn live_text_field_streams_characters_and_backspace_immediately() {
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn LiveFieldBench() -> impl IntoElement {
            let log = signal(String::new());
            let field_ref = element_ref();
            crate::app_window().id("live-field").open(true).content(move || {
                let field = live_text_field(
                    "Type live",
                    "Type live",
                    &field_ref,
                    move |txt| log.update(|s| s.push_str(&txt)),
                    move || log.update(|s| s.push_str("[bs]")),
                    move || log.update(|s| s.push_str("[ret]")),
                    |_| {},
                )
                .test_id("live-box");
                view().w(px(360.0)).p_4().gap_2().child(field).child(text(move || format!("out:{}", log.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<LiveFieldBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.viewport = Size::new(Points(400.0), Points(300.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:live-box").unwrap();
        app.type_text("label:Type live", "hi").unwrap();
        app.press_key("backspace").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:out:hi[bs][ret]").unwrap();
    }

    #[test]
    fn screen_picture_forwards_direct_letter_and_control_key_presses() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn ScreenSurface() -> impl IntoElement {
            let events = signal(String::new());
            let zoom = signal(ZoomView::default());
            let cursor = signal((0.5, 0.5));
            let drag_locked = signal(false);
            crate::app_window().id("screen").open(true).content(move || {
                let surface = screen_picture(
                    SharedString::default,
                    || None,
                    zoom,
                    || ScreenInputMode::Direct,
                    cursor,
                    drag_locked,
                    move |action| match action {
                        ScreenAction::Key(RemoteKey::Text(text)) => events.update(|log| log.push_str(&text)),
                        ScreenAction::Key(RemoteKey::Key(key, _)) => {
                            let tag = match key {
                                Key::Return => "[ret]",
                                Key::Delete => "[del]",
                                Key::Tab => "[tab]",
                                _ => "[key]",
                            };
                            events.update(|log| log.push_str(tag));
                        }
                        _ => {}
                    },
                    || true,
                )
                .test_id("remote-screen");
                view().size_full().child(surface).child(text(move || format!("typed:{}", events.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<ScreenSurface>());
        config.environment.os = Os::Linux;
        config.viewport = Size::new(Points(1024.0), Points(768.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:remote-screen").unwrap();
        app.press("id:remote-screen").unwrap();
        app.press_keys(&["p", "a", "s", "s", "backspace", "enter"]).unwrap();
        app.wait_for("text:typed:pass[del][ret]").unwrap();
    }

    #[test]
    fn screen_picture_handles_click_double_click_and_live_drag() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{Headless, TouchAction, TouchPointer};

        #[component]
        fn DragSurface() -> impl IntoElement {
            let log = signal(String::new());
            let zoom = signal(ZoomView::default());
            let cursor = signal((0.5, 0.5));
            let drag_locked = signal(false);
            let pictures = signal(Pictures::default());
            pictures.update(|p| {
                p.arrived("frame".into());
                p.loaded(0, Size::new(Points(800.0), Points(600.0)));
            });
            let geom =
                FrameGeometry { display_w: 800.0, display_h: 600.0, pic_x0: 0.0, pic_y0: 0.0, pic_w: 1.0, pic_h: 1.0 };
            crate::app_window().id("drag").open(true).content(move || {
                let push = move |entry: String| {
                    log.update(|s| {
                        if !s.is_empty() {
                            s.push(',');
                        }
                        s.push_str(&entry);
                    });
                };
                let surface = screen_picture_with(
                    pictures,
                    move || Some(geom),
                    zoom,
                    || ScreenInputMode::Direct,
                    cursor,
                    drag_locked,
                    move |action| match action {
                        ScreenAction::Click { clicks, .. } => push(format!("click:{clicks}")),
                        ScreenAction::Pointer { phase: PointerPhase::Down, .. } => push("down".into()),
                        ScreenAction::Pointer { phase: PointerPhase::Drag, .. } => {
                            log.update(|s| {
                                if !s.ends_with("drag") {
                                    if !s.is_empty() {
                                        s.push(',');
                                    }
                                    s.push_str("drag");
                                }
                            });
                        }
                        ScreenAction::Pointer { phase: PointerPhase::Up, .. } => push("up".into()),
                        _ => {}
                    },
                    || true,
                )
                .test_id("remote-drag");
                view().w(px(800.0)).h(px(600.0)).child(surface).child(text(move || format!("ev:{}", log.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<DragSurface>());
        config.environment.os = Os::Linux;
        config.viewport = Size::new(Points(800.0), Points(640.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:remote-drag").unwrap();

        // 1. Click then quick second click -> click:1, click:2
        for id in [1, 2] {
            app.touch(&[TouchPointer::new(
                id,
                vec![
                    TouchAction::Down {
                        target: "id:remote-drag".into(),
                        position: Some(Point::new(px(200.0), px(200.0))),
                    },
                    TouchAction::Pause { duration: Some(Duration::from_millis(30)) },
                    TouchAction::Up,
                ],
            )])
            .unwrap();
        }
        app.wait_for("text:ev:click:1,click:2").unwrap();

        // 2. Press and drag immediately -> down, drag, up
        app.touch(&[TouchPointer::new(
            3,
            vec![
                TouchAction::Down { target: "id:remote-drag".into(), position: Some(Point::new(px(100.0), px(100.0))) },
                TouchAction::Pause { duration: Some(Duration::from_millis(40)) },
                TouchAction::Move { position: Point::new(px(320.0), px(280.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(50)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:ev:click:1,click:2,down,drag,up").unwrap();
    }

    #[test]
    fn device_picture_tells_taps_swipes_long_holds_and_hold_drags_apart() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{Headless, TouchAction, TouchPointer};

        #[component]
        fn SimulatorSurface() -> impl IntoElement {
            let log = signal(String::new());
            let pictures = signal(Pictures::default());
            pictures.update(|p| {
                p.arrived("sim".into());
                p.loaded(0, Size::new(Points(400.0), Points(800.0)));
            });
            crate::app_window().id("sim").open(true).content(move || {
                let push = move |entry: &str| {
                    log.update(|s| {
                        if !s.is_empty() {
                            s.push(',');
                        }
                        s.push_str(entry);
                    });
                };
                let surface = device_picture_with(
                    pictures,
                    move |from, to| push(if moved_far(from, to) { "swipe" } else { "tap" }),
                    move |_, ms| {
                        assert!(ms >= 450, "hold reported {ms}ms");
                        push("hold");
                    },
                    move |from, to, hold_ms| {
                        assert!(moved_far(from, to), "drag must move past threshold");
                        assert!((450..1000).contains(&hold_ms), "drag hold reported {hold_ms}ms");
                        push("drag");
                    },
                )
                .test_id("device-screen");
                view().w(px(400.0)).h(px(800.0)).child(surface).child(text(move || format!("gestures:{}", log.get())))
            })
        }

        let mut config = EngineConfig::new(Root::of::<SimulatorSurface>());
        config.environment.os = Os::Linux;
        config.viewport = Size::new(Points(400.0), Points(840.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:device-screen").unwrap();

        // 1. Short tap
        app.touch(&[TouchPointer::new(
            1,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(200.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(80)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap").unwrap();

        // 2. Stationary long hold fires on release
        app.touch(&[TouchPointer::new(
            2,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(200.0), px(400.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap,hold").unwrap();

        // 3. Long hold then drag sends drag with hold time measured before moving
        app.touch(&[TouchPointer::new(
            3,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(100.0), px(200.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
                TouchAction::Move { position: Point::new(px(300.0), px(600.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(600)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap,hold,drag").unwrap();

        // 4. Long hold, drag away, then return to start cancels cleanly
        app.touch(&[TouchPointer::new(
            4,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(100.0), px(200.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
                TouchAction::Move { position: Point::new(px(300.0), px(200.0)) },
                TouchAction::Move { position: Point::new(px(100.0), px(200.0)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap,hold,drag").unwrap();

        // 5. Moving past threshold before HOLD_AFTER cancels the hold and produces a swipe on release
        app.touch(&[TouchPointer::new(
            5,
            vec![
                TouchAction::Down {
                    target: "id:device-screen".into(),
                    position: Some(Point::new(px(200.0), px(500.0))),
                },
                TouchAction::Pause { duration: Some(Duration::from_millis(100)) },
                TouchAction::Move { position: Point::new(px(200.0), px(300.0)) },
                TouchAction::Pause { duration: Some(Duration::from_millis(550)) },
                TouchAction::Up,
            ],
        )])
        .unwrap();
        app.wait_for("text:gestures:tap,hold,drag,swipe").unwrap();
    }

    #[test]
    fn secret_field_does_not_reconfigure_input_on_unrelated_looking_updates_and_accepts_focus_in_ipad_sheet() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        use nsh_core::{
            MountBatch, MountItem,
            platform::{Idiom, Os},
        };
        use nsh_engine::{App, Engine, EngineConfig, MountSink, Root};
        use nsh_testing::Headless;

        struct InputConfigCounter(Arc<AtomicUsize>);
        impl MountSink for InputConfigCounter {
            fn submit(&self, batch: MountBatch) {
                let count = batch.items.iter().filter(|item| matches!(item, MountItem::Input { .. })).count();
                self.0.fetch_add(count, Ordering::SeqCst);
            }
        }

        // First: verify layout & pressability inside iPad PageSheet (`result_frame_with`).
        #[component]
        fn IpadSheetBench() -> impl IntoElement {
            let sent = signal(String::new());
            let frame = signal(0u32);
            let locked = move || {
                let _ = frame.get();
                true
            };
            let invites = move || if locked() { "Its password".to_owned() } else { "Type letters to send".to_owned() };
            let acts = move || if locked() { "Unlock" } else { "Type it" };
            let field = secret_field(
                "Type on the computer",
                invites,
                acts,
                locked,
                true,
                None,
                move |text| sent.set(text),
                None::<fn()>,
            )
            .test_id("password-pill");
            let controls = view().flex_row().items_center().justify_center().gap_2().w_full().child(field);
            let typed = view()
                .items_center()
                .gap_2()
                .pb_1()
                .child(controls)
                .child(text(move || format!("sent:{}", sent.get())));
            let body = view()
                .flex_1()
                .gap_3()
                .px_2p5()
                .py_2()
                .child(view().flex_1().min_h(px(0.0)).bg(|| theme().muted))
                .child(typed);
            crate::ui::result_frame_with(Icon::Screen, "Screen", "", None::<View>, || {}, view(), Vec::new(), body)
        }

        let mut config = EngineConfig::new(Root::of::<IpadSheetBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Pad;
        config.viewport = Size::new(Points(1180.0), Points(820.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:password-pill").unwrap();
        let pill = app.screen().layout("id:password-pill").unwrap().expect("pill layout");
        assert!(pill.bounds.size.width.0 > 200.0 && pill.bounds.size.height.0 >= 40.0, "pill={pill:?}");
        app.type_text("label:Type on the computer", "secret").unwrap();
        app.press_key("enter").unwrap();
        app.wait_for("text:sent:secret").unwrap();

        // Second: prove that updating a Looking-like signal while locked stays true
        // currently triggers redundant MountItem::Input reconfigurations every frame!
        #[component]
        fn LookingTickBench() -> impl IntoElement {
            let tick = signal(0u32);
            let locked = move || {
                let _ = tick.get();
                true
            };
            let invites = move || if locked() { "Its password".to_owned() } else { "Type letters to send".to_owned() };
            let acts = move || if locked() { "Unlock" } else { "Type it" };
            let field = secret_field("Type on the computer", invites, acts, locked, true, None, |_| {}, None::<fn()>);
            spawn(async move {
                for _ in 0..3 {
                    timer(Duration::from_millis(20)).await;
                    tick.update(|n| *n += 1);
                }
            });
            view().child(field)
        }

        let configs = Arc::new(AtomicUsize::new(0));
        let mut cfg = EngineConfig::new(App::Rust(Root::of::<LookingTickBench>()));
        cfg.environment.os = Os::Ios;
        cfg.viewport = Size::new(Points(1180.0), Points(820.0));
        let engine = Engine::start(cfg, || nsh_core::ApproxTextEngine, InputConfigCounter(configs.clone())).unwrap();
        let control = engine.control();
        let flush = || {
            let (tx, rx) = std::sync::mpsc::channel();
            control.flush(move |_| {
                let _ = tx.send(());
            });
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
        };
        flush();
        let initial = configs.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(120));
        flush();
        let after = configs.load(Ordering::SeqCst);
        assert_eq!(
            after,
            initial,
            "MountItem::Input fired {} extra times on unchanged locked frames!",
            after - initial
        );
    }

    #[test]
    fn secret_field_commit_button_stays_concentric_across_touch_and_narrow_viewports() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn SecretPillBench() -> impl IntoElement {
            let content = || {
                view().w_full().p_4().child(
                    secret_field(
                        "Type password",
                        || "Password".to_owned(),
                        || "Unlock",
                        || true,
                        false,
                        None,
                        |_| {},
                        None::<fn()>,
                    )
                    .test_id("secret-pill"),
                )
            };
            if is_desktop() {
                nsh_core::element::desktop::window().id("main").open(true).content(content).into_element()
            } else {
                content().into_element()
            }
        }

        for (os, width) in
            [(Os::Ios, 390.0_f32), (Os::Android, 360.0_f32), (Os::MacOs, 420.0_f32), (Os::MacOs, 800.0_f32)]
        {
            let mut config = EngineConfig::new(Root::of::<SecretPillBench>());
            config.environment.os = os;
            config.viewport = Size::new(Points(width), Points(800.0));
            let mut app = Headless::start(config).unwrap();
            app.wait_for("id:secret-pill").unwrap();
            app.wait_for("label:Unlock").unwrap();

            let pill = app.screen().layout("id:secret-pill").unwrap().unwrap().bounds;
            let submit = app.screen().layout("label:Unlock").unwrap().unwrap().bounds;
            let top_inset = submit.origin.y.0 - pill.origin.y.0;
            let bottom_inset = (pill.origin.y.0 + pill.size.height.0) - (submit.origin.y.0 + submit.size.height.0);
            let right_inset = (pill.origin.x.0 + pill.size.width.0) - (submit.origin.x.0 + submit.size.width.0);
            // 1pt border + 3pt concentric inset = 4pt from outer pill boundary on top, bottom, and right.
            assert!(
                (top_inset - 4.0).abs() < 0.5 && (bottom_inset - 4.0).abs() < 0.5 && (right_inset - 4.0).abs() < 0.5,
                "os={os:?} width={width}: submit ({submit:?}) must sit 4pt inside outer pill ({pill:?}); got T={top_inset}, B={bottom_inset}, R={right_inset}"
            );
        }
    }
}
