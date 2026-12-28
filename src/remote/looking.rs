use std::time::Duration;

use icebow_proto::{Area, Call, Edge, MouseButton, Picture, PointerPhase, Prompt};
use nsh_core::prelude::*;

const WHOLE: u32 = 1600;
const DEFAULT_WIDTH: u32 = 1280;
const MIN_WIDTH: u32 = 640;
const DRAG_MAX_WIDTH: u32 = 1120;
const DRAG_QUALITY: u8 = 54;
const SETTLED_QUALITY: u8 = 72;
const AROUND: f64 = 24.0;
const SHARP: f64 = 2.0;
pub(crate) const MIN_ZOOM: f64 = 1.0;
pub(crate) const MAX_ZOOM: f64 = 4.0;

const ACTIVE_WINDOW_MS: f64 = 1500.0;
const DELAY_PENDING: Duration = Duration::from_millis(20);
const DELAY_DRAG: Duration = Duration::from_millis(45);
const DELAY_ACTIVE: Duration = Duration::from_millis(75);
const DELAY_CHANGING: Duration = Duration::from_millis(180);
const DELAY_IDLE: Duration = Duration::from_millis(320);
const DELAY_IDLE_MAX: Duration = Duration::from_millis(2000);

/// Normalized zoom viewport over the full remote display (`1.0` = whole display, up to `4.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ZoomView {
    pub(crate) scale: f64,
    pub(crate) cx: f64,
    pub(crate) cy: f64,
}

impl Default for ZoomView {
    fn default() -> Self {
        Self { scale: 1.0, cx: 0.5, cy: 0.5 }
    }
}

impl ZoomView {
    pub(crate) fn clamped(scale: f64, cx: f64, cy: f64) -> Self {
        let scale = if scale.is_finite() { scale.clamp(MIN_ZOOM, MAX_ZOOM) } else { MIN_ZOOM };
        if scale <= 1.02 {
            return Self::default();
        }
        let half = 0.5 / scale;
        let cx = if cx.is_finite() { cx.clamp(half, 1.0 - half) } else { 0.5 };
        let cy = if cy.is_finite() { cy.clamp(half, 1.0 - half) } else { 0.5 };
        Self { scale, cx, cy }
    }

    pub(crate) fn is_zoomed(self) -> bool {
        self.scale > 1.02
    }

    /// Visible rectangle `(x0, y0, width, height)` in full-display normalized `0.0..=1.0` space.
    pub(crate) fn rect(self) -> (f64, f64, f64, f64) {
        if !self.is_zoomed() {
            return (0.0, 0.0, 1.0, 1.0);
        }
        let w = 1.0 / self.scale;
        let half = 0.5 * w;
        let cx = self.cx.clamp(half, 1.0 - half);
        let cy = self.cy.clamp(half, 1.0 - half);
        (cx - half, cy - half, w, w)
    }

    /// Pans the zoomed viewport gently when a cursor `(fx, fy)` nears the edge.
    pub(crate) fn follow(self, fx: f64, fy: f64) -> Self {
        if !self.is_zoomed() {
            return self;
        }
        let (x0, y0, w, h) = self.rect();
        let margin_x = w * 0.12;
        let margin_y = h * 0.12;
        let mut cx = self.cx;
        let mut cy = self.cy;
        if fx < x0 + margin_x {
            cx -= (x0 + margin_x) - fx;
        } else if fx > x0 + w - margin_x {
            cx += fx - (x0 + w - margin_x);
        }
        if fy < y0 + margin_y {
            cy -= (y0 + margin_y) - fy;
        } else if fy > y0 + h - margin_y {
            cy += fy - (y0 + h - margin_y);
        }
        Self::clamped(self.scale, cx, cy)
    }
}

/// Full display size and normalized sub-rectangle currently represented by the loaded `Picture`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct FrameGeometry {
    pub(crate) display_w: f64,
    pub(crate) display_h: f64,
    pub(crate) pic_x0: f64,
    pub(crate) pic_y0: f64,
    pub(crate) pic_w: f64,
    pub(crate) pic_h: f64,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Looking {
    picture: Option<Picture>,
    source: SharedString,
    whole: bool,
    zoom: ZoomView,
    waiting: bool,
    refresh_pending: bool,
    dragging: bool,
    active_until_ms: f64,
    target_width: Option<u32>,
    last_hash: Option<u64>,
    unchanged_streak: u8,
    last_clipboard_seq: Option<u64>,
    refused: Option<SharedString>,
}

impl Looking {
    #[cfg(test)]
    pub(crate) fn next(&self) -> Call {
        self.next_for(false)
    }

    pub(crate) fn next_for(&self, supports_control: bool) -> Call {
        let base_width = self.target_width.unwrap_or(DEFAULT_WIDTH).clamp(MIN_WIDTH, WHOLE);
        let width = if self.dragging { base_width.min(DRAG_MAX_WIDTH) } else { base_width };
        let since = if supports_control { self.last_hash } else { None };
        let quality =
            if supports_control { Some(if self.dragging { DRAG_QUALITY } else { SETTLED_QUALITY }) } else { None };
        let Some(picture) = &self.picture else {
            return Call::Look { display: 0, view: None, width: WHOLE, since: None, quality };
        };
        if self.zoom.is_zoomed()
            && !picture.locked
            && let Some(disp) = picture.displays.get(picture.display).or_else(|| picture.displays.first())
            && disp.width > 0.0
            && disp.height > 0.0
        {
            let (x0, y0, w, h) = self.zoom.rect();
            let crop = Area { x: x0 * disp.width, y: y0 * disp.height, width: w * disp.width, height: h * disp.height };
            let requested = if self.target_width.is_some() || self.dragging { width } else { DEFAULT_WIDTH };
            return Call::Look { display: picture.display, view: Some(crop), width: requested, since, quality };
        }
        match picture.prompt.filter(|_| !self.whole && !picture.locked) {
            Some(prompt) => {
                let view = around(prompt.area);
                let prompt_width = (view.width * SHARP).round() as u32;
                Call::Look { display: prompt.display, view: Some(view), width: prompt_width, since, quality }
            }
            None => {
                let main = picture.displays.iter().position(|display| display.main).unwrap_or(0);
                let requested = if self.target_width.is_some() || self.dragging { width } else { WHOLE };
                Call::Look { display: main, view: None, width: requested, since, quality }
            }
        }
    }

    pub(crate) fn frame_geometry(&self) -> Option<FrameGeometry> {
        let picture = self.picture.as_ref()?;
        let disp = picture.displays.get(picture.display).or_else(|| picture.displays.first())?;
        if disp.width <= 0.0 || disp.height <= 0.0 {
            return None;
        }
        Some(FrameGeometry {
            display_w: disp.width,
            display_h: disp.height,
            pic_x0: (picture.view.x / disp.width).clamp(0.0, 1.0),
            pic_y0: (picture.view.y / disp.height).clamp(0.0, 1.0),
            pic_w: (picture.view.width / disp.width).clamp(0.001, 1.0),
            pic_h: (picture.view.height / disp.height).clamp(0.001, 1.0),
        })
    }

    pub(crate) fn point(&self, x: f64, y: f64, clamp: bool) -> Option<(usize, f64, f64)> {
        let picture = self.picture.as_ref()?;
        let (x, y) = if clamp {
            (x.clamp(0.0, 1.0), y.clamp(0.0, 1.0))
        } else {
            if !(0.0..=1.0).contains(&x) || !(0.0..=1.0).contains(&y) {
                return None;
            }
            (x, y)
        };
        let view = picture.view;
        let max_x = (view.x + view.width - 1.0).max(view.x);
        let max_y = (view.y + view.height - 1.0).max(view.y);
        let px_x = (view.x + x * view.width).clamp(view.x, max_x);
        let px_y = (view.y + y * view.height).clamp(view.y, max_y);
        Some((picture.display, px_x, px_y))
    }

    /// Converts full-display normalized coordinates `(fx, fy)` (`0.0..=1.0` across the active
    /// display) to host pixels, invariant across live zoom/crop frame updates.
    pub(crate) fn point_display(&self, fx: f64, fy: f64, clamp: bool) -> Option<(usize, f64, f64)> {
        let picture = self.picture.as_ref()?;
        let Some(disp) = picture.displays.get(picture.display).or_else(|| picture.displays.first()) else {
            return self.point(fx, fy, clamp);
        };
        if disp.width <= 0.0 || disp.height <= 0.0 {
            return self.point(fx, fy, clamp);
        }
        let (fx, fy) = if clamp {
            (fx.clamp(0.0, 1.0), fy.clamp(0.0, 1.0))
        } else {
            if !(0.0..=1.0).contains(&fx) || !(0.0..=1.0).contains(&fy) {
                return None;
            }
            (fx, fy)
        };
        let px_x = (fx * disp.width).clamp(0.0, (disp.width - 1.0).max(0.0));
        let px_y = (fy * disp.height).clamp(0.0, (disp.height - 1.0).max(0.0));
        Some((picture.display, px_x, px_y))
    }

    #[cfg(test)]
    pub(crate) fn landing(&self, x: f64, y: f64) -> Option<Call> {
        let (display, px_x, px_y) = self.point(x, y, false)?;
        Some(Call::Click { display, x: px_x, y: px_y, button: MouseButton::Left, clicks: 1 })
    }

    pub(crate) fn landing_display(&self, fx: f64, fy: f64) -> Option<Call> {
        self.click_display(fx, fy, MouseButton::Left, 1)
    }

    pub(crate) fn click_display(&self, fx: f64, fy: f64, button: MouseButton, clicks: u8) -> Option<Call> {
        let (display, px_x, px_y) = self.point_display(fx, fy, false)?;
        Some(Call::Click { display, x: px_x, y: px_y, button, clicks: clicks.clamp(1, 3) })
    }

    pub(crate) fn pointer_display(&self, fx: f64, fy: f64, phase: PointerPhase, button: MouseButton) -> Option<Call> {
        let clamp = !matches!(phase, PointerPhase::Down);
        let (display, px_x, px_y) = self.point_display(fx, fy, clamp)?;
        Some(Call::Pointer { display, x: px_x, y: px_y, phase, button })
    }

    pub(crate) fn scroll_display(&self, fx: f64, fy: f64, dx: f64, dy: f64) -> Option<Call> {
        let (display, px_x, px_y) = self.point_display(fx, fy, true)?;
        Some(Call::Scroll { display, x: px_x, y: px_y, dx, dy })
    }

    #[cfg(test)]
    pub(crate) fn pointer(&self, x: f64, y: f64, phase: PointerPhase, button: MouseButton) -> Option<Call> {
        let clamp = !matches!(phase, PointerPhase::Down);
        let (display, px_x, px_y) = self.point(x, y, clamp)?;
        Some(Call::Pointer { display, x: px_x, y: px_y, phase, button })
    }

    pub(crate) fn source(&self) -> SharedString {
        self.source.clone()
    }

    pub(crate) fn size(&self) -> Option<(f64, f64)> {
        self.picture.as_ref().map(|picture| (f64::from(picture.width), f64::from(picture.height)))
    }

    pub(crate) fn locked(&self) -> bool {
        self.picture.as_ref().is_some_and(|picture| picture.locked)
    }

    pub(crate) fn is_macos(&self) -> bool {
        self.picture.as_ref().and_then(|picture| picture.os.as_deref()) == Some("macos")
    }

    pub(crate) fn asked(&self) -> bool {
        self.picture.as_ref().is_some_and(|picture| picture.prompt.is_some())
    }

    /// The system dialog on the screen, however much of the screen is shown.
    pub(crate) fn dialog(&self) -> Option<Prompt> {
        self.picture.as_ref().filter(|picture| !picture.locked)?.prompt
    }

    /// Whether a system dialog is asked for close up, or zoomed in on, rather than the whole screen.
    pub(crate) fn asks_here(&self) -> bool {
        self.dialog().is_some() && !self.whole
    }

    /// The edge a taskbar or Dock is on: the bottom one, unless the host says otherwise.
    pub(crate) fn bar_edge(&self) -> Edge {
        self.picture.as_ref().and_then(|picture| picture.bar).unwrap_or_default()
    }

    /// The part of the display shown for the system dialog that fills the picture.
    pub(crate) fn close_up(&self) -> Option<Area> {
        if !self.asks_here() || self.zoom.is_zoomed() {
            return None;
        }
        let shown = self.frame_geometry()?;
        let cropped = shown.pic_w < 0.999 || shown.pic_h < 0.999;
        self.picture.as_ref().filter(|_| cropped).map(|picture| picture.view)
    }

    pub(crate) fn whole(&self) -> bool {
        self.whole
    }

    pub(crate) fn waiting(&self) -> bool {
        self.waiting
    }

    pub(crate) fn refused(&self) -> Option<SharedString> {
        self.refused.clone()
    }

    pub(crate) fn choose_whole(&mut self, whole: bool) {
        if self.whole != whole {
            self.whole = whole;
            self.zoom = ZoomView::default();
            self.last_hash = None;
            self.refresh_pending = true;
        }
    }

    pub(crate) fn set_zoom(&mut self, zoom: ZoomView, now_ms: f64) -> bool {
        let next = ZoomView::clamped(zoom.scale, zoom.cx, zoom.cy);
        let changed = (next.scale - self.zoom.scale).abs() > 0.015
            || (next.cx - self.zoom.cx).abs() > 0.005
            || (next.cy - self.zoom.cy).abs() > 0.005;
        if changed {
            self.zoom = next;
            self.last_hash = None;
            self.active_until_ms = self.active_until_ms.max(now_ms + ACTIVE_WINDOW_MS);
            self.refresh_pending = true;
        }
        changed
    }

    fn quantized_width(width: u32) -> u32 {
        let clamped = width.clamp(MIN_WIDTH, WHOLE);
        // Quantize to 64px buckets so tiny resize jitters do not invalidate the frame hash cache.
        ((clamped + 32) / 64 * 64).clamp(MIN_WIDTH, WHOLE)
    }

    pub(crate) fn would_sharpen(&self, width: u32) -> bool {
        self.target_width != Some(Self::quantized_width(width))
    }

    pub(crate) fn sharpen(&mut self, width: u32) -> bool {
        let quantized = Self::quantized_width(width);
        if self.target_width != Some(quantized) {
            self.target_width = Some(quantized);
            self.last_hash = None;
            true
        } else {
            false
        }
    }

    pub(crate) fn mark_active(&mut self, now_ms: f64) {
        self.active_until_ms = self.active_until_ms.max(now_ms + ACTIVE_WINDOW_MS);
        self.unchanged_streak = 0;
        if self.waiting {
            self.refresh_pending = true;
        }
    }

    pub(crate) fn set_dragging(&mut self, dragging: bool, now_ms: f64) {
        let ended = self.dragging && !dragging;
        self.dragging = dragging;
        self.active_until_ms = self.active_until_ms.max(now_ms + ACTIVE_WINDOW_MS);
        self.unchanged_streak = 0;
        if ended {
            // Request a crisp settled frame at full quality when the drag finishes.
            self.last_hash = None;
            self.refresh_pending = true;
        }
    }

    pub(crate) fn next_delay(&self, now_ms: f64, unchanged: bool) -> Duration {
        if self.refresh_pending {
            DELAY_PENDING
        } else if self.dragging {
            DELAY_DRAG
        } else if now_ms < self.active_until_ms {
            DELAY_ACTIVE
        } else if unchanged {
            // Progressive idle backoff (320ms -> 640ms -> 1280ms -> 2000ms) while screen is static.
            let shift = self.unchanged_streak.saturating_sub(1).min(3);
            DELAY_IDLE.saturating_mul(1u32 << shift).min(DELAY_IDLE_MAX)
        } else {
            DELAY_CHANGING
        }
    }

    pub(crate) fn asking(&mut self) {
        self.waiting = true;
        self.refresh_pending = false;
    }

    pub(crate) fn lost(&mut self) {
        self.waiting = false;
        self.dragging = false;
    }

    pub(crate) fn observe_clipboard_seq(&mut self, seq: Option<u64>) -> bool {
        let Some(seq) = seq else { return false };
        match self.last_clipboard_seq {
            None => {
                self.last_clipboard_seq = Some(seq);
                false
            }
            Some(prev) if prev == seq => false,
            Some(_) => {
                self.last_clipboard_seq = Some(seq);
                true
            }
        }
    }

    pub(crate) fn shown(&mut self, picture: Picture) -> bool {
        let clip_changed = self.observe_clipboard_seq(picture.clipboard_seq);
        self.last_hash = picture.hash;
        self.unchanged_streak = 0;
        self.source = format!("data:image/jpeg;base64,{}", picture.jpeg.base64()).into();
        self.picture = Some(picture);
        self.waiting = false;
        self.refused = None;
        clip_changed
    }

    pub(crate) fn unchanged(&mut self, clipboard_seq: Option<u64>) -> bool {
        self.waiting = false;
        self.refused = None;
        self.unchanged_streak = self.unchanged_streak.saturating_add(1);
        self.observe_clipboard_seq(clipboard_seq)
    }

    pub(crate) fn refuse(&mut self, why: SharedString) {
        self.waiting = false;
        self.refresh_pending = false;
        self.dragging = false;
        self.refused = Some(why);
    }
}

fn around(area: Area) -> Area {
    Area {
        x: area.x - AROUND,
        y: area.y - AROUND,
        width: area.width + 2.0 * AROUND,
        height: area.height + 2.0 * AROUND,
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Bytes, Display};

    use super::*;

    fn picture(prompt: Option<Prompt>) -> Picture {
        let main = Display { width: 1512.0, height: 982.0, main: true };
        let other = Display { width: 1280.0, height: 1440.0, main: false };
        Picture {
            displays: vec![other, main],
            display: 1,
            view: Area { x: 0.0, y: 0.0, width: 1512.0, height: 982.0 },
            jpeg: Bytes(vec![0xff, 0xd8]),
            width: 1600,
            height: 1039,
            locked: false,
            prompt,
            hash: Some(42),
            clipboard_seq: Some(7),
            os: Some("macos".into()),
            bar: None,
        }
    }

    #[test]
    fn while_the_system_asks_the_picture_is_of_its_question_unless_the_whole_screen_was_chosen() {
        let question =
            Prompt { display: 1, area: Area { x: 551.0, y: 114.0, width: 410.0, height: 358.0 }, window: None };
        let mut looking = Looking::default();
        looking.shown(picture(Some(question)));
        let Call::Look { display: 1, view: Some(view), width, .. } = looking.next() else {
            panic!("{:?}", looking.next())
        };
        assert_eq!(view, Area { x: 527.0, y: 90.0, width: 458.0, height: 406.0 });
        assert_eq!(width, 916);
        looking.choose_whole(true);
        assert_eq!(looking.next(), Call::Look { display: 1, view: None, width: WHOLE, since: None, quality: None });
        looking.choose_whole(false);
        looking.shown(picture(None));
        assert_eq!(looking.next(), Call::Look { display: 1, view: None, width: WHOLE, since: None, quality: None });
    }

    #[test]
    fn a_dialog_is_close_up_only_once_the_picture_is_of_it() {
        let question =
            Prompt { display: 1, area: Area { x: 551.0, y: 114.0, width: 410.0, height: 358.0 }, window: None };
        let mut looking = Looking::default();
        looking.shown(picture(Some(question)));
        // Its first picture is still of the whole screen.
        assert!(looking.asks_here() && looking.close_up().is_none());
        let mut shown = picture(Some(question));
        shown.view = Area { x: 527.0, y: 90.0, width: 458.0, height: 406.0 };
        looking.shown(shown.clone());
        assert_eq!(looking.close_up(), Some(shown.view));
        looking.set_zoom(ZoomView::clamped(2.0, 0.5, 0.3), 0.0);
        assert!(looking.asks_here() && looking.close_up().is_none());
        looking.choose_whole(true);
        assert!(!looking.asks_here() && looking.close_up().is_none());
        looking.choose_whole(false);
        shown.locked = true;
        looking.shown(shown);
        assert!(!looking.asks_here() && looking.close_up().is_none());
    }

    #[test]
    fn a_press_lands_where_the_picture_shows_it() {
        let mut looking = Looking::default();
        assert_eq!(looking.landing(0.5, 0.5), None);
        let mut shown = picture(None);
        shown.view = Area { x: 527.0, y: 90.0, width: 458.0, height: 406.0 };
        looking.shown(shown);
        assert_eq!(
            looking.landing(0.5, 0.25),
            Some(Call::Click { display: 1, x: 756.0, y: 191.5, button: MouseButton::Left, clicks: 1 })
        );
        assert_eq!(looking.landing(1.2, 0.5), None);
        // Drag release clamps out-of-bounds coordinates onto the visible view edges.
        assert_eq!(
            looking.pointer(1.2, -0.1, PointerPhase::Up, MouseButton::Left),
            Some(Call::Pointer { display: 1, x: 984.0, y: 90.0, phase: PointerPhase::Up, button: MouseButton::Left })
        );
    }

    #[test]
    fn zoom_requests_sharp_host_side_crop_and_keeps_display_coordinates_invariant() {
        let mut looking = Looking::default();
        looking.shown(picture(None));
        assert!(looking.set_zoom(ZoomView::clamped(2.0, 0.5, 0.5), 1000.0));
        let Call::Look { display: 1, view: Some(crop), .. } = looking.next_for(true) else {
            panic!("expected cropped Look: {:?}", looking.next_for(true))
        };
        assert_eq!(crop, Area { x: 378.0, y: 245.5, width: 756.0, height: 491.0 });
        // Full-display normalized (0.5, 0.5) always hits the exact display center regardless of crop.
        assert_eq!(
            looking.click_display(0.5, 0.5, MouseButton::Left, 1),
            Some(Call::Click { display: 1, x: 756.0, y: 491.0, button: MouseButton::Left, clicks: 1 })
        );
        // Clamping prevents panning outside display bounds.
        let edge = ZoomView::clamped(2.0, 0.0, 1.0);
        assert_eq!(edge, ZoomView { scale: 2.0, cx: 0.25, cy: 0.75 });
    }

    #[test]
    fn while_locked_the_whole_screen_is_shown_even_when_a_prompt_lies_behind_it() {
        let question =
            Prompt { display: 1, area: Area { x: 551.0, y: 114.0, width: 410.0, height: 358.0 }, window: None };
        let mut locked = picture(Some(question));
        locked.locked = true;
        let mut looking = Looking::default();
        looking.shown(locked);
        assert_eq!(looking.next(), Call::Look { display: 1, view: None, width: WHOLE, since: None, quality: None });
    }

    #[test]
    fn a_picture_shown_ends_the_wait_and_is_shown_as_a_jpeg() {
        let mut looking = Looking::default();
        looking.asking();
        assert!(!looking.shown(picture(None)), "first clipboard_seq should initialize without triggering a sync pull");
        assert!(looking.source().starts_with("data:image/jpeg;base64,/9g"));
        assert!(!looking.waiting());
        assert!(looking.unchanged(Some(8)), "subsequent clipboard_seq change should signal remote copy");
        assert!(!looking.unchanged(Some(8)), "same clipboard_seq should not re-trigger");
    }

    #[test]
    fn adaptive_pacing_accelerates_on_input_and_drag_and_passes_hash_when_supported() {
        let mut looking = Looking::default();
        looking.shown(picture(None));
        assert_eq!(
            looking.next_for(true),
            Call::Look { display: 1, view: None, width: WHOLE, since: Some(42), quality: Some(SETTLED_QUALITY) }
        );
        looking.set_dragging(true, 1000.0);
        assert_eq!(looking.next_delay(1000.0, false), DELAY_DRAG);
        assert_eq!(
            looking.next_for(true),
            Call::Look { display: 1, view: None, width: DRAG_MAX_WIDTH, since: Some(42), quality: Some(DRAG_QUALITY) }
        );
        looking.set_dragging(false, 1100.0);
        assert_eq!(looking.next_delay(1100.0, false), DELAY_PENDING);
        // Hash resets after drag ends so we fetch a crisp settled frame.
        assert_eq!(
            looking.next_for(true),
            Call::Look { display: 1, view: None, width: WHOLE, since: None, quality: Some(SETTLED_QUALITY) }
        );
    }

    #[test]
    fn sharpen_reports_change_only_across_64px_buckets() {
        let mut looking = Looking::default();
        assert!(looking.would_sharpen(1000));
        assert!(looking.sharpen(1000));
        // 1000 and 1015 both quantize to 1024 -> no-op.
        assert!(!looking.would_sharpen(1015));
        assert!(!looking.sharpen(1015));
        // 1100 quantizes to 1088 -> real bucket crossing.
        assert!(looking.would_sharpen(1100));
        assert!(looking.sharpen(1100));
        assert!(!looking.would_sharpen(1100));
    }

    #[test]
    fn idle_screen_polling_backs_off_progressively_and_resets_on_change_or_input() {
        let mut looking = Looking::default();
        looking.shown(picture(None));
        looking.unchanged(None);
        assert_eq!(looking.next_delay(5000.0, true), DELAY_IDLE);
        looking.unchanged(None);
        assert_eq!(looking.next_delay(5000.0, true), DELAY_IDLE * 2);
        looking.unchanged(None);
        assert_eq!(looking.next_delay(5000.0, true), DELAY_IDLE * 4);
        looking.unchanged(None);
        assert_eq!(looking.next_delay(5000.0, true), DELAY_IDLE_MAX);

        looking.shown(picture(None));
        assert_eq!(looking.next_delay(5000.0, false), DELAY_CHANGING);
        looking.unchanged(None);
        assert_eq!(looking.next_delay(5000.0, true), DELAY_IDLE);
    }
}
