//! Rex-inspired pill-card server, session, and tab rows for the `Rex` sidebar and mobile list.

use crate::i18n::tr_string;
use crate::i18n::{Tr, tr, tr_args};
use std::{
    cell::Cell,
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use icebow_proto::RexAddMode;
use nsh_base::{MenuButtonItem, PopoverEvent, input, popover, theme};
use nsh_core::{Haptic, HapticImpact, element::watch_measure, prelude::*};

use super::{
    DEFAULT_READ_LINES, Open, RexFilter, RexPaneRow, RexRowState, RexServerGroup, RexSessionRow, RexTabRow,
    continue_in_icebow, host_icon, pane_title,
};
use crate::{
    desk::Desk,
    host::Host,
    keybindings::{NavZone, focus_scope},
    screens::settings,
    ui::{
        Act, Icon, Ink, NavFocusable, RexIconBadge, RexTabFace, RexTabTone, RowSwipes, STRONG, SwipeAct, SwipeTone,
        Type, animate_popover, fingers, frosted_interactive, icon, ink, label, looks_like_shell_prompt_title, offering,
        panes, press_scale, pressable, rex_empty_pill, rex_pill_card, rex_pill_divider, rex_pill_inner_radius,
        rex_server_header, rex_session_add_button, rex_session_header, rex_tab_row, small_icon_button, system_menu,
        touch_target,
    },
};

/// Callback allowing `inbox.rs` to attach keyboard/remote navigation focus wrappers to each
/// rendered Rex tab row without exposing `NavKey` outside `inbox`.
/// Arguments: `(rex_host_id, session_id, block_id, is_first_in_card, is_last_in_card, element)`.
pub(in crate::screens) type WrapTabNav =
    Rc<dyn Fn(String, String, String, Rc<dyn Fn() -> bool>, Rc<dyn Fn() -> bool>, AnyElement) -> AnyElement>;

/// Target highlighted while dragging the unified Rex `+` button onto a session card or host header.
#[derive(Clone, PartialEq)]
pub(in crate::screens) enum RexDropTarget {
    Session {
        host: Host,
        rex_host_id: String,
        session_id: String,
        label: SharedString,
        anchor: Option<String>,
        cwd: Option<String>,
    },
    Host {
        host: Host,
        rex_host_id: String,
        label: SharedString,
    },
}

impl RexDropTarget {
    fn key(&self) -> (u8, String, String) {
        match self {
            Self::Host { rex_host_id, .. } => (0, rex_host_id.clone(), String::new()),
            Self::Session { rex_host_id, session_id, .. } => (1, rex_host_id.clone(), session_id.clone()),
        }
    }

    fn badge_label(&self) -> SharedString {
        match self {
            Self::Session { label, .. } => tr_args("app.sessions_bars.rex_drop_tab", &[("label", label)]),
            Self::Host { label, .. } => tr_args("app.sessions_bars.rex_drop_session", &[("label", label)]),
        }
    }
}

#[derive(Clone)]
struct RegisteredDropTarget {
    id: u64,
    el: ElementRef,
    resolve: Rc<dyn Fn() -> RexDropTarget>,
}

#[derive(Clone)]
struct MeasuredDropTarget {
    target: RexDropTarget,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl MeasuredDropTarget {
    fn contains(&self, px_x: f32, px_y: f32) -> bool {
        px_x >= self.x && px_x <= self.x + self.w && px_y >= self.y && px_y <= self.y + self.h
    }
}

static NEXT_DROP_TARGET_ID: AtomicU64 = AtomicU64::new(1);

const REX_DRAG_EDGE_PAD: f32 = 12.0;
const REX_DRAG_TOP_PAD: f32 = 8.0;
const REX_DRAG_TOUCH_CLEARANCE: f32 = 68.0;
const REX_DRAG_TOUCH_MIN_ABOVE_CLEARANCE: f32 = 44.0;
const REX_DRAG_TOUCH_SIDE_CLEARANCE: f32 = 52.0;
const REX_DRAG_DESKTOP_CLEARANCE: f32 = 16.0;
const REX_DRAG_FALLBACK_PILL_W: f32 = 160.0;
const REX_DRAG_FALLBACK_PILL_H: f32 = 32.0;

/// Computes the overlay-local top-left `(x, y)` for the Rex `+` drag ghost pill so it sits
/// horizontally centered over the pointer, clamped inside the overlay container, and vertically
/// clear of a finger on touch devices (or pointer on desktop). When a touch pointer approaches the
/// top edge where above-finger clearance would collapse, the pill shifts beside the finger (or
/// below it when neither side has room) so the finger never obscures the text.
pub(super) fn rex_drag_overlay_position(
    page: Point<Points>,
    container: Bounds<Points>,
    pill_size: (f32, f32),
    touch: bool,
) -> (f32, f32) {
    let pill_w = if pill_size.0 > 0.0 { pill_size.0 } else { REX_DRAG_FALLBACK_PILL_W };
    let pill_h = if pill_size.1 > 0.0 { pill_size.1 } else { REX_DRAG_FALLBACK_PILL_H };
    let local_x = page.x.0 - container.origin.x.0;
    let local_y = page.y.0 - container.origin.y.0;
    let clearance = if touch { REX_DRAG_TOUCH_CLEARANCE } else { REX_DRAG_DESKTOP_CLEARANCE };
    let clamp_x = |raw_x: f32| {
        if container.size.width.0 > 0.0 {
            let max_x = (container.size.width.0 - pill_w - REX_DRAG_EDGE_PAD).max(REX_DRAG_EDGE_PAD);
            raw_x.clamp(REX_DRAG_EDGE_PAD, max_x)
        } else {
            raw_x
        }
    };
    let clamp_y = |raw_y: f32| {
        if container.size.height.0 > 0.0 {
            let max_y = (container.size.height.0 - pill_h - REX_DRAG_EDGE_PAD).max(REX_DRAG_TOP_PAD);
            raw_y.clamp(REX_DRAG_TOP_PAD, max_y)
        } else {
            raw_y.max(REX_DRAG_TOP_PAD)
        }
    };

    let desired_y = local_y - pill_h - clearance;
    let min_above = if touch { REX_DRAG_TOUCH_MIN_ABOVE_CLEARANCE } else { REX_DRAG_DESKTOP_CLEARANCE };
    if local_y - (desired_y.max(REX_DRAG_TOP_PAD) + pill_h) >= min_above {
        return (clamp_x(local_x - pill_w * 0.5), clamp_y(desired_y));
    }

    if touch && container.size.width.0 > 0.0 {
        let right_x = local_x + REX_DRAG_TOUCH_SIDE_CLEARANCE;
        let right_fits = right_x + pill_w <= container.size.width.0 - REX_DRAG_EDGE_PAD;
        let left_x = local_x - REX_DRAG_TOUCH_SIDE_CLEARANCE - pill_w;
        let left_fits = left_x >= REX_DRAG_EDGE_PAD;
        let prefer_left = local_x >= container.size.width.0 * 0.5;
        let side_x = match (prefer_left, left_fits, right_fits) {
            (true, true, _) | (false, true, false) => Some(left_x),
            (false, _, true) | (true, false, true) => Some(right_x),
            _ => None,
        };
        if let Some(sx) = side_x {
            return (sx, clamp_y(local_y - pill_h * 0.5));
        }
    }

    (clamp_x(local_x - pill_w * 0.5), clamp_y(local_y + clearance))
}

/// Workspace-scoped coordinator for dragging the Rex `+` button onto any visible session card
/// (adds a tab) or server header (starts a new session on that host).
#[derive(Clone, Copy)]
pub(in crate::screens) struct RexPlusDrag {
    active: Signal<bool>,
    hovered: Signal<Option<RexDropTarget>>,
    ghost_x: AnimatedValue,
    ghost_y: AnimatedValue,
    targets: Stored<Vec<RegisteredDropTarget>>,
    measured: Stored<Vec<MeasuredDropTarget>>,
    origin_rect: Stored<Option<(f32, f32, f32, f32)>>,
    overlay_el: Stored<Option<ElementRef>>,
    overlay_bounds: Stored<Option<Bounds<Points>>>,
    overlay_width: Signal<f32>,
    pill_size: Stored<(f32, f32)>,
    last_page: Stored<Option<Point<Points>>>,
}

impl RexPlusDrag {
    pub(in crate::screens) fn provide() -> Self {
        let drag = Self {
            active: signal(false),
            hovered: signal(None),
            ghost_x: animated_value(0.0),
            ghost_y: animated_value(0.0),
            targets: stored(Vec::new()),
            measured: stored(Vec::new()),
            origin_rect: stored(None),
            overlay_el: stored(None),
            overlay_bounds: stored(None),
            overlay_width: signal(0.0),
            pill_size: stored((0.0, 0.0)),
            last_page: stored(None),
        };
        provide_context(drag);
        drag
    }

    pub(in crate::screens) fn current() -> Option<Self> {
        use_context::<Self>()
    }

    fn set_overlay_el(self, el: ElementRef) {
        self.overlay_el.with(|slot| *slot = Some(el));
    }

    fn set_overlay_bounds(self, bounds: Bounds<Points>) {
        self.overlay_bounds.with(|b| *b = Some(bounds));
        if (self.overlay_width.get_untracked() - bounds.size.width.0).abs() > 0.5 {
            self.overlay_width.set(bounds.size.width.0);
        }
        if self.active.get_untracked()
            && let Some(page) = self.last_page.with(|p| *p)
        {
            self.position_ghost(page);
        }
    }

    fn set_pill_size(self, w: f32, h: f32) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let changed = self.pill_size.with(|prev| {
            let diff = (prev.0 - w).abs() > 0.5 || (prev.1 - h).abs() > 0.5;
            if diff {
                *prev = (w, h);
            }
            diff
        });
        if changed
            && self.active.get_untracked()
            && let Some(page) = self.last_page.with(|p| *p)
        {
            self.position_ghost(page);
        }
    }

    fn resolved_overlay_bounds(self) -> Bounds<Points> {
        if let Some(bounds) = self.overlay_bounds.with(|b| *b) {
            return bounds;
        }
        let insets = safe_area();
        Bounds { origin: Point::new(insets.left, insets.top), size: Size::new(Points(0.0), Points(0.0)) }
    }

    fn position_ghost(self, page: Point<Points>) {
        self.last_page.with(|p| *p = Some(page));
        let container = self.resolved_overlay_bounds();
        let pill_size = self.pill_size.with(|s| *s);
        let (x, y) = rex_drag_overlay_position(page, container, pill_size, !is_desktop());
        self.ghost_x.set(x);
        self.ghost_y.set(y);
    }

    fn register(self, el: ElementRef, resolve: Rc<dyn Fn() -> RexDropTarget>) {
        let id = NEXT_DROP_TARGET_ID.fetch_add(1, Ordering::Relaxed);
        self.targets.with(|list| list.push(RegisteredDropTarget { id, el, resolve }));
        cleanup(move || {
            let _ = self.targets.try_with(|list| list.retain(|item| item.id != id));
        });
    }

    fn is_hovered_host(self, rex_host_id: &str) -> bool {
        self.active.get()
            && self
                .hovered
                .with(|h| matches!(h, Some(RexDropTarget::Host { rex_host_id: id, .. }) if id == rex_host_id))
    }

    fn is_hovered_session(self, rex_host_id: &str, session_id: &str) -> bool {
        self.active.get()
            && self.hovered.with(|h| {
                matches!(
                    h,
                    Some(RexDropTarget::Session { rex_host_id: hid, session_id: sid, .. })
                        if hid == rex_host_id && sid == session_id
                )
            })
    }

    fn start_drag(self, origin: ElementRef, page: Point<Points>) {
        self.position_ghost(page);
        self.active.set(true);
        self.hovered.set(None);
        haptic(Haptic::Impact(HapticImpact::Light));
        self.begin_measure(origin);
    }

    fn is_active(self) -> bool {
        self.active.get()
    }

    fn has_hovered(self) -> bool {
        self.hovered.with(Option::is_some)
    }

    fn overlay_caption(self) -> SharedString {
        self.hovered.with(|h| {
            h.as_ref().map(RexDropTarget::badge_label).unwrap_or_else(|| tr("app.sessions_bars.rex_drop_hint"))
        })
    }

    fn render_overlay(self) -> View {
        let caption = move || self.overlay_caption();
        let has_hit = move || self.has_hovered();
        let max_pill_w = move || {
            let w = self.overlay_width.get();
            if w > 0.0 { (w - 2.0 * REX_DRAG_EDGE_PAD).max(160.0) } else { 320.0 }
        };
        view()
            .absolute()
            .top_0()
            .left_0()
            .pointer_events(PointerEvents::None)
            .bind_translate_x(&self.ghost_x)
            .bind_translate_y(&self.ghost_y)
            .child(
                view()
                    .test_id("rex-plus-drag-overlay")
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .px_3()
                    .py_1p5()
                    .style_with(move |s| s.max_w(px(max_pill_w())))
                    .overflow_hidden()
                    .rounded_full()
                    .border_1()
                    .border_color(move || if has_hit() { theme().ring } else { theme().border })
                    .bg(move || if has_hit() { theme().primary } else { theme().popover })
                    .text_color(move || if has_hit() { theme().primary_foreground } else { theme().foreground })
                    .shadow_lg()
                    .on_layout(move |bounds: &Bounds<Points>| {
                        self.set_pill_size(bounds.size.width.0, bounds.size.height.0);
                    })
                    .child(view().flex_shrink_0().child(icon(Icon::Plus, 13.0)))
                    .child(
                        label(caption, Type::Meta)
                            .font_weight(STRONG)
                            .flex_shrink(1.0)
                            .min_w_0()
                            .number_of_lines(1_u32),
                    ),
            )
    }

    fn begin_measure(self, origin: ElementRef) {
        let snapshot: Vec<RegisteredDropTarget> = self.targets.with(|list| list.clone());
        let overlay_el = self.overlay_el.with(|e| *e);
        self.measured.with(Vec::clear);
        self.origin_rect.with(|r| *r = None);
        drop(spawn(async move {
            if let Some(el) = overlay_el
                && let Some(m) = el.measure().await
                && m.frame.size.width.0 > 0.0
                && m.frame.size.height.0 > 0.0
            {
                let bounds = Bounds { origin: m.page, size: m.frame.size };
                let _ = self.overlay_bounds.try_with(|b| *b = Some(bounds));
                let _ = self.overlay_width.try_set(m.frame.size.width.0);
                if untracked(|| self.active.try_get()) == Some(true)
                    && let Some(Some(page)) = self.last_page.try_with(|p| *p)
                {
                    let pill_size = self.pill_size.try_with(|s| *s).unwrap_or((0.0, 0.0));
                    let (x, y) = rex_drag_overlay_position(page, bounds, pill_size, !is_desktop());
                    self.ghost_x.set(x);
                    self.ghost_y.set(y);
                }
            }
            if let Some(om) = origin.measure().await
                && om.frame.size.width.0 > 0.0
                && om.frame.size.height.0 > 0.0
            {
                let rect = (om.page.x.0, om.page.y.0, om.frame.size.width.0, om.frame.size.height.0);
                let _ = self.origin_rect.try_with(|r| *r = Some(rect));
            }
            let mut out = Vec::with_capacity(snapshot.len());
            for item in snapshot {
                if let Some(m) = item.el.measure().await
                    && m.frame.size.width.0 > 0.0
                    && m.frame.size.height.0 > 0.0
                {
                    let target = untracked(|| (item.resolve)());
                    out.push(MeasuredDropTarget {
                        target,
                        x: m.page.x.0,
                        y: m.page.y.0,
                        w: m.frame.size.width.0,
                        h: m.frame.size.height.0,
                    });
                }
            }
            let _ = self.measured.try_with(|m| *m = out);
        }));
    }

    fn over_origin(self, page: Point<Points>) -> bool {
        self.origin_rect.with(|rect| {
            rect.is_some_and(|(x, y, w, h)| page.x.0 >= x && page.x.0 <= x + w && page.y.0 >= y && page.y.0 <= y + h)
        })
    }

    fn update_pointer(self, page: Point<Points>) {
        self.position_ghost(page);
        let hit = if self.over_origin(page) {
            None
        } else {
            self.measured.with(|list| {
                // Prefer Session targets over broader Host headers when overlapping.
                list.iter()
                    .filter(|m| m.contains(page.x.0, page.y.0))
                    .max_by_key(|m| match m.target {
                        RexDropTarget::Session { .. } => 2_u8,
                        RexDropTarget::Host { .. } => 1_u8,
                    })
                    .map(|m| m.target.clone())
            })
        };
        let changed = self
            .hovered
            .with_untracked(|cur| cur.as_ref().map(RexDropTarget::key) != hit.as_ref().map(RexDropTarget::key));
        if changed {
            if hit.is_some() {
                haptic(Haptic::Selection);
            }
            self.hovered.set(hit);
        }
    }

    fn finish(self, page: Point<Points>, desk: Desk, open: Open) {
        let target = if self.over_origin(page) { None } else { self.hovered.get_untracked() };
        self.active.set(false);
        self.hovered.set(None);
        self.measured.with(Vec::clear);
        self.origin_rect.with(|r| *r = None);
        self.last_page.with(|p| *p = None);
        let Some(target) = target else { return };
        haptic(Haptic::Impact(HapticImpact::Light));
        match target {
            RexDropTarget::Session { host, rex_host_id, session_id, anchor, cwd, .. } => {
                open.set_session_collapsed(host, rex_host_id.clone(), session_id.clone(), false);
                host.rex_add_pane(rex_host_id, session_id, anchor, cwd, RexAddMode::Window);
            }
            RexDropTarget::Host { host, rex_host_id, .. } => {
                open.start_creating_for(desk, host, Some(rex_host_id));
            }
        }
    }

    fn cancel(self) {
        self.active.set(false);
        self.hovered.set(None);
        self.measured.with(Vec::clear);
        self.origin_rect.with(|r| *r = None);
        self.last_page.with(|p| *p = None);
    }
}

/// Floating ghost pill following the finger/pointer while dragging the Rex `+` button.
pub(in crate::screens) fn rex_plus_drag_overlay() -> impl IntoElement {
    let drag = RexPlusDrag::current();
    let host_ref = element_ref();
    if let Some(drag) = drag {
        drag.set_overlay_el(host_ref);
        watch_measure(
            move || host_ref.node(),
            move |m: &Measurement, _root: Size<Points>| {
                if m.frame.size.width.0 > 0.0 && m.frame.size.height.0 > 0.0 {
                    drag.set_overlay_bounds(Bounds { origin: m.page, size: m.frame.size });
                }
            },
        );
    }
    view().absolute().inset_0().z_index(20_000).pointer_events(PointerEvents::None).element_ref(&host_ref).child(
        dynamic(move || {
            let drag = drag?;
            drag.is_active().then(|| drag.render_overlay())
        }),
    )
}

fn add_tab_to_preferred_session(desk: Desk, open: Open) {
    if let Some((host, target)) = untracked(|| open.picked()) {
        open.set_session_collapsed(host, target.host_id.clone(), target.session_id.clone(), false);
        host.rex_add_pane(target.host_id, target.session_id, Some(target.block_id), None, RexAddMode::Window);
        return;
    }
    let servers = super::collect_rex_servers_untracked(desk);
    for (host, group) in &servers {
        if let Some(session) = group.sessions.first() {
            let primary = session.primary_pane();
            open.set_session_collapsed(*host, session.host_id.clone(), session.session_id.clone(), false);
            host.rex_add_pane(
                session.host_id.clone(),
                session.session_id.clone(),
                primary.map(|p| p.target.block_id.clone()),
                primary.and_then(|p| p.pwd.clone()),
                RexAddMode::Window,
            );
            return;
        }
    }
    if let Some((host, group)) = servers.into_iter().next() {
        open.start_creating_for(desk, host, Some(group.host_id));
    } else {
        desk.request_settings(Some(settings::NETWORK));
    }
}

/// Unified Rex `+` button (desktop sessions bar & mobile/tablet dock):
/// - **Tap** opens a quick menu with `New Tab`, `New Session`, and `Add Host`.
/// - **Drag** onto a session card to add a tab, or onto a host header to start a session there.
pub(in crate::screens) fn rex_plus_button(desk: Desk, open: Open, fab_style: bool) -> AnyElement {
    let menu_open = signal(false);
    let drag = RexPlusDrag::current();
    let suppress_press = Rc::new(Cell::new(false));
    let scale = press_scale(true);
    let trigger_el = element_ref();

    let has_sessions = move || {
        untracked(|| open.picked().is_some())
            || super::collect_rex_servers(desk).iter().any(|(_, g)| !g.sessions.is_empty())
    };
    let start_new_session = move || {
        let host = untracked(|| open.active().map(|a| a.host()))
            .filter(|h| h.rex_shown())
            .or_else(|| super::collect_rex_servers_untracked(desk).into_iter().next().map(|(h, _)| h))
            .or_else(|| untracked(|| desk.hosts()).into_iter().find(|h| h.rex_shown()))
            .unwrap_or_else(|| untracked(|| desk.current()));
        if host.has_host() {
            open.start_creating(desk, host);
        } else {
            desk.request_settings(Some(settings::NETWORK));
        }
    };

    let press_suppress = suppress_press.clone();
    let toggle_menu = move || {
        if !press_suppress.get() {
            menu_open.update(|v| *v = !*v);
        }
    };

    let trigger_button = if fab_style {
        let side = touch_target() + 8.0;
        let inner = frosted_interactive(
            view()
                .size(px(side))
                .rounded_full()
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::FOREGROUND)
                .child(icon(Icon::Plus, 20.0)),
        );
        pressable()
            .test_id("rex-plus-button")
            .rounded_full()
            .accessibility_label(|| Some(tr("app.sessions_bars.rex_plus_a11y")))
            .on_press(toggle_menu)
            .child(inner)
            .into_element()
    } else {
        pressable()
            .test_id("rex-plus-button")
            .size(px(30.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(crate::ui::paint::CORNER_MD)
            .text_color(move || if menu_open.get() { theme().foreground } else { theme().muted_foreground })
            .style_when(move || menu_open.get(), |s| s.bg(|| ink(Ink::SidebarAccent)))
            .hover(|s| s.bg(|| ink(Ink::SidebarAccent)).text_color(crate::ui::paint::FOREGROUND))
            .active(move |s| s.scale(scale))
            .accessibility_label(|| Some(tr("app.sessions_bars.rex_plus_a11y")))
            .on_press(toggle_menu)
            .nav_focus_scoped(NavZone::Sidebar, 0, 20, false, move || {
                menu_open.update(|v| *v = !*v);
                true
            })
            .child(icon(Icon::Plus, 15.0))
            .into_element()
    };

    let grant_suppress = suppress_press.clone();
    let release_suppress = suppress_press.clone();
    let term_suppress = suppress_press;
    let trigger = view()
        .element_ref(&trigger_el)
        .flex_shrink_0()
        .claim_touches(TouchClaim::on_move().ask(move |req: &ClaimRequest| {
            let d = req.event.gesture.delta;
            if d.x.0.hypot(d.y.0) >= 10.0 {
                req.claim();
            }
        }))
        .keep_touches(true)
        .on_responder_grant(move |event: &ResponderEvent| {
            grant_suppress.set(true);
            menu_open.set(false);
            if let Some(d) = drag {
                d.start_drag(trigger_el, event.page);
            }
        })
        .on_responder_move(move |event: &ResponderEvent| {
            if let Some(d) = drag {
                d.update_pointer(event.page);
            }
        })
        .on_responder_release(move |event: &ResponderEvent| {
            if let Some(d) = drag {
                d.finish(event.page, desk, open);
            }
            let suppress = release_suppress.clone();
            set_timeout(std::time::Duration::ZERO, move || suppress.set(false));
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            if let Some(d) = drag {
                d.cancel();
            }
            let suppress = term_suppress.clone();
            set_timeout(std::time::Duration::ZERO, move || suppress.set(false));
        })
        .child(trigger_button);

    let menu_body = move || {
        focus_scope(
            NavZone::Sidebar,
            move || menu_open.get(),
            true,
            Some(Rc::new(move || {
                menu_open.set(false);
                true
            })),
            move || {
                let make_item = move |id: &'static str,
                                      glyph: Icon,
                                      caption: SharedString,
                                      order: u16,
                                      first: bool,
                                      on_pick: Rc<dyn Fn()>| {
                    let on_nav = Rc::clone(&on_pick);
                    nsh_base::button()
                        .test_id(id)
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2p5()
                        .py_1p5()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .text_color(crate::ui::paint::FOREGROUND)
                        .hover(|s| s.bg(crate::ui::paint::MUTED))
                        .active(|s| s.bg(|| theme().border.opacity(0.75)))
                        .on_press(move || {
                            menu_open.set(false);
                            on_pick();
                        })
                        .nav_focus_in_trap(0, order, first, move || {
                            menu_open.set(false);
                            on_nav();
                            true
                        })
                        .child(icon(glyph, 14.0))
                        .child(label(caption, Type::Step))
                };
                let new_tab = when(has_sessions, move || {
                    make_item(
                        "rex-plus-new-tab",
                        Icon::Terminal,
                        tr("app.sessions_bars.new_tab"),
                        10,
                        true,
                        Rc::new(move || add_tab_to_preferred_session(desk, open)),
                    )
                });
                let new_sess = make_item(
                    "rex-plus-new-session",
                    Icon::Plus,
                    tr("app.sessions_inbox.new_session"),
                    20,
                    false,
                    Rc::new(start_new_session),
                );
                let add_host = make_item(
                    "rex-plus-add-host",
                    Icon::Cloud,
                    tr("settings.network.rex.add_server"),
                    30,
                    false,
                    Rc::new(move || desk.request_settings(Some(settings::NETWORK))),
                );
                view()
                    .test_id("rex-plus-menu")
                    .w(px(196.0))
                    .p_1()
                    .gap_0p5()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::POPOVER)
                    .shadow_lg()
                    .child(new_tab)
                    .child(new_sess)
                    .child(add_host)
            },
        )
    };

    let placement = if fab_style { Placement::Top } else { Placement::Bottom };
    animate_popover(
        popover()
            .open(move || Some(menu_open.get()))
            .on_open_change(move |ev: &PopoverEvent| {
                if let PopoverEvent::OpenChange(next, _) = ev {
                    menu_open.set(*next);
                }
            })
            .placement(placement)
            .align(Align::End)
            .offset(px(6.0))
            .margin(px(8.0))
            .trigger(trigger)
            .child(dynamic(menu_body)),
        placement,
        Align::End,
    )
    .into_element()
}

impl From<RexRowState> for RexTabTone {
    fn from(state: RexRowState) -> Self {
        match state {
            RexRowState::Blocked => Self::Blocked,
            RexRowState::Error => Self::Error,
            RexRowState::Working => Self::Working,
            RexRowState::Done => Self::Done,
            RexRowState::Idle => Self::Idle,
        }
    }
}

/// Counts `(active_tabs, empty_sessions)` across all connected Rex servers using effective
/// (acknowledgement-aware) tab states.
pub(in crate::screens) fn rex_filter_counts(servers: &[(Host, RexServerGroup)], open: Open) -> (usize, usize) {
    let mut active_tabs = 0_usize;
    let mut empty_sessions = 0_usize;
    for (host, group) in servers {
        for session in &group.sessions {
            if session.is_empty() {
                empty_sessions += 1;
            } else {
                for tab in &session.tabs {
                    if open.effective_tab_state(*host, tab) != RexRowState::Idle {
                        active_tabs += 1;
                    }
                }
            }
        }
    }
    (active_tabs, empty_sessions)
}

/// Filters a server group's sessions and tabs according to the active [`RexFilter`] and
/// `hide_empty` toggle.
pub(in crate::screens) fn filter_server_group(
    group: &RexServerGroup,
    filter: RexFilter,
    hide_empty: bool,
    mut tab_state: impl FnMut(&RexTabRow) -> RexRowState,
) -> RexServerGroup {
    let sessions = group
        .sessions
        .iter()
        .filter_map(|session| {
            if session.is_empty() {
                return (filter == RexFilter::All && !hide_empty).then(|| session.clone());
            }
            let tabs: Vec<RexTabRow> = match filter {
                RexFilter::All => session.tabs.clone(),
                RexFilter::Active => {
                    session.tabs.iter().filter(|tab| tab_state(tab) != RexRowState::Idle).cloned().collect()
                }
            };
            if tabs.is_empty() {
                return None;
            }
            let panes: Vec<RexPaneRow> = tabs.iter().flat_map(|t| t.panes.iter().cloned()).collect();
            Some(RexSessionRow { panes, tabs, ..session.clone() })
        })
        .collect();
    RexServerGroup { sessions, ..group.clone() }
}

const MAX_TAB_BADGES: usize = 3;

/// Resolves the leading icon for a single Rex pane: uses the detected running tool / coding agent
/// badge when recognized, and falls back to the dark `>_` terminal badge otherwise.
pub(super) fn tab_badge_for_pane(pane: &RexPaneRow) -> RexIconBadge {
    pane.icon_badge()
}

/// Resolves the ordered front-to-back badge stack for a Rex tab row (capped at 3 visible cards):
/// - Front card: the tab's primary/focused pane (matching the row's displayed primary label).
/// - Back cards: sibling panes in the tab, preferring recognized tools ahead of plain shells so
///   active tools (e.g. Homebrew, Docker, Claude) stay visible behind the front card.
pub(super) fn tab_badges(tab: &RexTabRow) -> Vec<RexIconBadge> {
    let Some(primary) = tab.primary_pane() else {
        return vec![RexIconBadge::Terminal];
    };
    let mut out = Vec::with_capacity(tab.panes.len().min(MAX_TAB_BADGES));
    out.push(tab_badge_for_pane(primary));
    let mut tool_siblings = Vec::new();
    let mut shell_siblings = Vec::new();
    for pane in &tab.panes {
        if pane.target.block_id == primary.target.block_id {
            continue;
        }
        let badge = tab_badge_for_pane(pane);
        match badge {
            RexIconBadge::Tool(_) => tool_siblings.push(badge),
            RexIconBadge::Terminal => shell_siblings.push(badge),
        }
    }
    for badge in tool_siblings.into_iter().chain(shell_siblings) {
        if out.len() >= MAX_TAB_BADGES {
            break;
        }
        out.push(badge);
    }
    out
}

/// Resolves the leading icon for a Rex tab row: uses the specific coding agent or running tool's
/// glyph when recognized, and falls back to the dark `>_` terminal badge otherwise.
#[cfg(test)]
pub(super) fn tab_icon_for_pane(pane: &RexPaneRow) -> (Icon, bool) {
    match pane.detected_tool() {
        Some(tool) => (Icon::Tool(tool), tool.is_agent()),
        None => (Icon::Terminal, false),
    }
}

/// Splits a Rex tab into its crisp single-line `(primary, detail)` pair matching Rex's
/// **`Homebrew`** `~/Code/personal/rust/Icebow` presentation without duplicating the path.
pub(super) fn tab_primary_and_detail(tab: &RexTabRow, written_pwd: impl Fn(&str) -> String) -> (String, String, bool) {
    let Some(primary) = tab.primary_pane() else {
        let label = tab.window_label.trim();
        return (
            if super::layout::is_default_window_label(label) { "shell".to_owned() } else { label.to_owned() },
            String::new(),
            false,
        );
    };

    let state = tab.aggregate_state();
    let detail_line = primary.program_detail.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
    let is_prompt_detail = state == RexRowState::Blocked && detail_line.is_some();

    let pwd_text = primary.pwd.as_deref().map(&written_pwd).filter(|s| !s.is_empty());

    let raw_primary = {
        let win_lbl = tab.window_label.trim();
        if !super::layout::is_default_window_label(win_lbl) {
            win_lbl.to_owned()
        } else {
            let blk = primary.target.block_label.trim();
            let custom_blk =
                !blk.is_empty() && blk != primary.target.session_label.trim() && !blk.eq_ignore_ascii_case("shell");
            let clean_title =
                primary.title.as_deref().map(str::trim).filter(|t| !t.is_empty() && !looks_like_shell_prompt_title(t));
            if custom_blk {
                blk.to_owned()
            } else if let Some(proc_name) = primary.process_display_name() {
                // Prefer the live tool/shell name (e.g. `Homebrew`, `zsh`) when OSC title is a generic
                // `user@host:path` shell prompt or empty; preserve explicit custom program titles.
                if let Some(title) = clean_title { title.to_owned() } else { proc_name }
            } else if let Some(title) = clean_title {
                title.to_owned()
            } else if let Some(raw_title) = primary.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                raw_title.to_owned()
            } else if !blk.is_empty() && blk != primary.target.session_label.trim() {
                blk.to_owned()
            } else {
                "shell".to_owned()
            }
        }
    };

    // Strip a trailing copy of the working directory from OSC titles like `zsh ~/Code/Icebow`
    // so the bold command and muted path stay distinct without repeating the path twice.
    let primary_text = if let Some(ref pwd) = pwd_text {
        if let Some(stripped) = raw_primary.strip_suffix(pwd.as_str()).map(str::trim)
            && !stripped.is_empty()
        {
            stripped.trim_end_matches(&[':', '-', '\u{2014}', '\u{00b7}'][..]).trim().to_owned()
        } else {
            raw_primary
        }
    } else {
        raw_primary
    };

    let mut detail_text = detail_line
        .or(pwd_text)
        .or_else(|| {
            primary
                .title
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty() && *t != primary_text)
                .map(ToOwned::to_owned)
        })
        .unwrap_or_default();

    if detail_text == primary_text {
        detail_text.clear();
    }

    (primary_text, detail_text, is_prompt_detail)
}

/// Renders one connected Rex server section: host icon + server title + `•••` server menu,
/// followed by its collapsible session blocks (each wrapping a pill card of tab rows).
pub(in crate::screens) fn sidebar_server_block(
    desk: Desk,
    host: Host,
    open: Open,
    group: Memo<RexServerGroup>,
    open_row: Signal<Option<String>>,
    wrap_nav: WrapTabNav,
) -> impl IntoElement {
    let initial = group.get_untracked();
    let server_id = initial.host_id;
    let glyph = move || group.with(|g| host_icon(g.host_icon.as_deref()));
    let name = computed(move || group.with(|g| SharedString::from(g.display_name().to_owned())));
    let connected = move || group.with(|g| g.connected);

    let menu_server_id = server_id.clone();
    let menu_btn_size = if is_desktop() { 24.0 } else { 32.0 };
    let menu_btn_slop = ((touch_target() - menu_btn_size) / 2.0).max(0.0);
    let menu_trigger = view()
        .size(px(menu_btn_size))
        .when(!is_desktop(), |v| v.hit_slop(EdgeInsets::all(px(menu_btn_slop))))
        .items_center()
        .justify_center()
        .rounded_full()
        .text_color(crate::ui::paint::MUTED_FG)
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .child(icon(Icon::More, 16.0));

    let server_menu = system_menu(
        move || tr_args("i18n_fixes.server_actions", &[("name", &name.get())]),
        || {
            vec![MenuButtonItem::section(
                tr("app.rex_create.server"),
                vec![
                    MenuButtonItem::new("new", tr("app.sessions_inbox.new_session"))
                        .icon("plus")
                        .svg(Icon::Plus.bar_symbol()),
                    MenuButtonItem::new("refresh", tr("common.refresh"))
                        .icon("arrow.clockwise")
                        .svg(Icon::Refresh.bar_symbol()),
                    MenuButtonItem::new("settings", tr("app.rex_sidebar.network_settings"))
                        .icon("gearshape")
                        .svg(Icon::Settings.bar_symbol()),
                ],
            )]
        },
        move |picked| match picked {
            "new" => open.start_creating_for(desk, host, Some(menu_server_id.clone())),
            "refresh" => host.rex_refresh_list(None),
            "settings" => desk.request_settings(Some(settings::NETWORK)),
            _ => {}
        },
        menu_trigger,
    )
    .test_id(&format!("rex-server-menu-{server_id}"));

    let header_ref = element_ref();
    let drag_host_id = server_id.clone();
    let drag_ctx = RexPlusDrag::current();
    if let Some(drag) = drag_ctx {
        let hid = drag_host_id.clone();
        drag.register(
            header_ref,
            Rc::new(move || RexDropTarget::Host { host, rex_host_id: hid.clone(), label: name.get_untracked() }),
        );
    }
    let host_drop_hovered = computed(move || drag_ctx.is_some_and(|d| d.is_hovered_host(&drag_host_id)));
    let header = view()
        .element_ref(&header_ref)
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(move || if host_drop_hovered.get() { theme().ring } else { AdaptiveColor::TRANSPARENT })
        .bg(move || if host_drop_hovered.get() { theme().primary.opacity(0.10) } else { AdaptiveColor::TRANSPARENT })
        .child(rex_server_header(glyph, move || name.get(), connected, server_menu));

    let add_first_server_id = server_id;
    let empty_server = when(
        move || group.with(|g| g.sessions.is_empty()),
        move || {
            let sid = add_first_server_id.clone();
            let touch = !is_desktop();
            rex_pill_card(
                nsh_base::button()
                    .w_full()
                    .min_h(px(if touch { 50.0 } else { 36.0 }))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .rounded(|| px(rex_pill_inner_radius()))
                    .when(touch, |b| b.px_4())
                    .when(!touch, |b| b.px_3())
                    .text_color(crate::ui::paint::MUTED_FG)
                    .hover(|s| s.bg(|| theme().muted.opacity(0.55)).text_color(crate::ui::paint::FOREGROUND))
                    .active(|s| s.bg(|| theme().border.opacity(0.75)))
                    .focus_visible(|s| s.outline(px(2.0)).outline_color(|| theme().ring).outline_offset(px(-2.0)))
                    .test_id(&format!("rex-server-add-{sid}"))
                    .accessibility_label(move || {
                        tr_args("app.rex_sidebar.new_rex_session_on_name", &[("name", &name.get())])
                    })
                    .on_press(move || open.start_creating_for(desk, host, Some(sid.clone())))
                    .child(label(Tr("app.rex_sidebar.no_sessions"), if touch { Type::Body } else { Type::Meta }))
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .text_color(crate::ui::paint::FOREGROUND)
                            .child(icon(Icon::Plus, 14.0))
                            .child(label(Tr("app.rex_sidebar.new"), Type::Meta).font_weight(FontWeight::MEDIUM)),
                    ),
            )
        },
    );

    let sessions_list = each(
        move || group.with(|g| g.sessions.clone()),
        |s: &RexSessionRow| (s.host_id.clone(), s.session_id.clone()),
        move |row: ReadSignal<RexSessionRow>, _| {
            let row_memo = computed(move || row.get());
            sidebar_session_block(desk, host, open, row_memo, open_row, Rc::clone(&wrap_nav))
        },
    );

    view().w_full().gap_2p5().child(header).child(view().w_full().gap_3().child(sessions_list)).child(empty_server)
}

/// Renders one collapsible Rex session section: header (`name`, inline `(+)` add-tab button,
/// collapse chevron), optional inline rename editor, and the inset-grouped pill card of tabs.
fn sidebar_session_block(
    desk: Desk,
    host: Host,
    open: Open,
    row: Memo<RexSessionRow>,
    open_row: Signal<Option<String>>,
    wrap_nav: WrapTabNav,
) -> impl IntoElement {
    let initial = row.get_untracked();
    let host_id = initial.host_id;
    let session_id = initial.session_id;
    let key = format!("rex-session-{host_id}-{session_id}");
    let title_text = computed(move || row.with(|r| SharedString::from(sidebar_session_title(r))));
    let tab_count = move || row.with(|r| r.tabs.len());

    let col_host = host_id.clone();
    let col_sess = session_id.clone();
    let expanded = computed(move || !open.is_session_collapsed(host, &col_host, &col_sess));

    let toggle_key = stored((host_id.clone(), session_id.clone()));
    let on_toggle = move || {
        let (h, s) = toggle_key.get();
        open.toggle_session_collapsed(host, h, s);
    };

    let add_host = host_id.clone();
    let add_sess = session_id.clone();
    let add_id = format!("rex-session-add-{host_id}-{session_id}");
    let add_btn = rex_session_add_button(
        &add_id,
        move || tr_args("app.rex_sidebar.new_tab_in_name", &[("name", &title_text.get())]),
        move || {
            let latest = row.get_untracked();
            let primary = latest.primary_pane();
            let anchor = primary.map(|p| p.target.block_id.clone());
            let cwd = primary.and_then(|p| p.pwd.clone());
            open.set_session_collapsed(host, add_host.clone(), add_sess.clone(), false);
            host.rex_add_pane(add_host.clone(), add_sess.clone(), anchor, cwd, RexAddMode::Window);
        },
    );

    let editing = signal(false);
    let draft = signal(String::new());
    let rename_host_id = host_id.clone();
    let rename_session_id = session_id.clone();
    let commit_rename = move || {
        if !editing.get_untracked() {
            return;
        }
        editing.set(false);
        let next = draft.get_untracked();
        host.rex_rename_session(rename_host_id.clone(), rename_session_id.clone(), next);
    };

    let state_kind = computed(move || row.with(|r| open.effective_session_state(host, r)));
    let can_ack = computed(move || matches!(state_kind.get(), RexRowState::Done | RexRowState::Error));
    let session_act = move |act_key: &'static str| {
        let session = row.get_untracked();
        match act_key {
            "acknowledge" => {
                open.acknowledge_session(host, &session, true);
            }
            "rename" => {
                draft.set(sidebar_session_title(&session));
                editing.set(true);
            }
            "delete" => {
                let sess_title = sidebar_session_title(&session);
                let del_host_id = session.host_id;
                let del_session_id = session.session_id;
                crate::ui::confirm_destructive(
                    tr_args("confirm.delete_rex_session_title", &[("name", &sess_title)]),
                    tr("confirm.delete_rex_session_about"),
                    tr("common.delete"),
                    move || {
                        if untracked(|| open.is_session_picked(host, &del_host_id, &del_session_id)) {
                            open.close();
                        }
                        host.rex_delete_session(del_host_id, del_session_id);
                    },
                );
            }
            "continue" => {
                if let Some(primary) = session.primary_pane() {
                    let target = &primary.target;
                    let snap = host.rex_cache().with_untracked(|c| {
                        c.panes.get(&target.key()).cloned().or_else(|| {
                            c.pane.clone().filter(|p| {
                                (p.host_id == target.host_id || p.host.eq_ignore_ascii_case(&target.host_label))
                                    && p.session_id == target.session_id
                                    && p.block_id == target.block_id
                            })
                        })
                    });
                    continue_in_icebow(desk, host, open, target, snap.as_ref());
                }
            }
            "refresh" => {
                host.rex_refresh_list(None);
                if let Some(primary) = session.primary_pane() {
                    host.rex_refresh_stream(
                        primary.target.host_id.clone(),
                        primary.target.session_id.clone(),
                        primary.target.block_id.clone(),
                        Some(DEFAULT_READ_LINES),
                    );
                }
            }
            _ => {}
        }
    };

    let head = offering(
        rex_session_header(&key, move || title_text.get(), tab_count, move || expanded.get(), add_btn, on_toggle),
        move || session_context_acts(can_ack.get()),
        session_act,
    );

    let small = if fingers() { Type::Step } else { Type::Meta };
    let wash = || if is_desktop() && panes() { ink(Ink::SidebarAccent) } else { theme().muted };
    let edit_card = when(
        move || editing.get(),
        move || {
            let commit_submit = commit_rename.clone();
            let commit_btn = commit_rename.clone();
            let commit_nav = commit_rename.clone();
            view()
                .w_full()
                .px_2p5()
                .py_2()
                .gap_1p5()
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(wash)
                .child(
                    label(Tr("app.rex_sidebar.rename_session"), small)
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(if is_desktop() { 28.0 } else { crate::ui::touch_target() }))
                                .px_2()
                                .justify_center()
                                .rounded(crate::ui::paint::CORNER_SM)
                                .border_1()
                                .border_color(crate::ui::paint::RING)
                                .bg(crate::ui::paint::BACKGROUND)
                                .child(
                                    input()
                                        .w_full()
                                        .test_id("rex-session-rename-input")
                                        .auto_correct(false)
                                        .label(Tr("app.rex_sidebar.session_name"))
                                        .placeholder(tr_string("app.rex_sidebar.blank_restores_default"))
                                        .value(move || draft.get())
                                        .on_change(move |text: &str| draft.set(text.to_owned()))
                                        .on_submit(move |_: &str| commit_submit())
                                        .on_key_press(move |key: &str| {
                                            if key == "Escape" {
                                                editing.set(false);
                                            }
                                        })
                                        .auto_focus(true)
                                        .text_size(px(if is_desktop() { 13.0 } else { 16.0 }))
                                        .text_color(crate::ui::paint::FOREGROUND),
                                ),
                        )
                        .child(
                            small_icon_button(Icon::Check, || tr("app.rex_sidebar.save_session_name"))
                                .test_id("rex-session-rename-save")
                                .on_press(commit_btn)
                                .nav_focus_in_scope(1, 30, false, move || {
                                    commit_nav();
                                    true
                                }),
                        )
                        .child(
                            small_icon_button(Icon::Close, || tr("app.rex_sidebar.cancel_rename"))
                                .test_id("rex-session-rename-cancel")
                                .on_press(move || editing.set(false))
                                .nav_focus_in_scope(1, 31, false, move || {
                                    editing.set(false);
                                    true
                                }),
                        ),
                )
        },
    );

    let tabs_body = when(
        move || expanded.get(),
        move || {
            let wrap_nav = Rc::clone(&wrap_nav);
            let empty = when(move || row.with(|r| r.tabs.is_empty()), || rex_empty_pill(tr("app.rex_sidebar.no_tabs")));
            let populated = when(
                move || row.with(|r| !r.tabs.is_empty()),
                move || {
                    let wrap_nav = Rc::clone(&wrap_nav);
                    let items = each(
                        move || row.with(|r| r.tabs.clone()),
                        |t: &RexTabRow| t.window_id.clone(),
                        move |tab_sig: ReadSignal<RexTabRow>, idx: ReadSignal<usize>| {
                            let tab_memo = computed(move || tab_sig.get());
                            let is_first: Rc<dyn Fn() -> bool> = Rc::new(move || idx.get() == 0);
                            let is_last: Rc<dyn Fn() -> bool> =
                                Rc::new(move || row.with(|r| idx.get() + 1 >= r.tabs.len()));
                            let tab_el = sidebar_tab_row(
                                desk,
                                host,
                                open,
                                tab_memo,
                                TabRowLayout { show_host: false, is_first, is_last },
                                open_row,
                                Rc::clone(&wrap_nav),
                            );
                            view().w_full().child(when(move || idx.get() > 0, rex_pill_divider)).child(tab_el)
                        },
                    );
                    rex_pill_card(items)
                },
            );
            view().w_full().child(empty).child(populated)
        },
    );

    let session_ref = element_ref();
    let drop_host_id = host_id.clone();
    let drop_sess_id = session_id.clone();
    let drag_ctx = RexPlusDrag::current();
    if let Some(drag) = drag_ctx {
        let hid = drop_host_id.clone();
        let sid = drop_sess_id.clone();
        drag.register(
            session_ref,
            Rc::new(move || {
                let latest = row.get_untracked();
                let primary = latest.primary_pane();
                RexDropTarget::Session {
                    host,
                    rex_host_id: hid.clone(),
                    session_id: sid.clone(),
                    label: title_text.get_untracked(),
                    anchor: primary.map(|p| p.target.block_id.clone()),
                    cwd: primary.and_then(|p| p.pwd.clone()),
                }
            }),
        );
    }
    let session_drop_hovered =
        computed(move || drag_ctx.is_some_and(|d| d.is_hovered_session(&drop_host_id, &drop_sess_id)));

    view()
        .element_ref(&session_ref)
        .w_full()
        .gap_1p5()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(move || if session_drop_hovered.get() { theme().ring } else { AdaptiveColor::TRANSPARENT })
        .bg(move || if session_drop_hovered.get() { theme().primary.opacity(0.08) } else { AdaptiveColor::TRANSPARENT })
        .child(head)
        .child(edit_card)
        .child(tabs_body)
}

#[derive(Clone)]
struct TabRowLayout {
    show_host: bool,
    is_first: Rc<dyn Fn() -> bool>,
    is_last: Rc<dyn Fn() -> bool>,
}

/// Renders a single Rex tab row inside a pill card, with touch swipe actions (`Acknowledge`,
/// `Continue`, `Close`) and context menu actions.
fn sidebar_tab_row(
    desk: Desk,
    host: Host,
    open: Open,
    tab: Memo<RexTabRow>,
    layout: TabRowLayout,
    open_row: Signal<Option<String>>,
    wrap_nav: WrapTabNav,
) -> AnyElement {
    let initial = tab.get_untracked();
    let (rex_host_id, session_id, block_id, key) = match initial.primary_pane() {
        Some(p) => (
            p.target.host_id.clone(),
            p.target.session_id.clone(),
            p.target.block_id.clone(),
            format!("rex-tab-{}-{}-{}", p.target.host_id, p.target.session_id, initial.window_id),
        ),
        None => (String::new(), String::new(), initial.window_id.clone(), format!("rex-tab-{}", initial.window_id)),
    };

    let selected = move || tab.with(|t| open.is_tab_picked(host, t));
    let state_kind = computed(move || tab.with(|t| open.effective_tab_state(host, t)));
    let can_ack = computed(move || matches!(state_kind.get(), RexRowState::Done | RexRowState::Error));

    let face = move || {
        let kind = state_kind.get();
        tab.with(|t| {
            let (primary, detail, detail_attention) = tab_primary_and_detail(t, |p| host.written(p).to_string());
            let badges = tab_badges(t);
            let status_word = (kind != RexRowState::Idle).then(|| kind.label());
            let host_badge = layout.show_host.then(|| {
                let h = t.primary_pane().map_or("Rex", |p| p.target.host_display());
                SharedString::from(if h.is_empty() { "Rex" } else { h }.to_owned())
            });
            let pane_count = t.panes.len();
            let spoken = SharedString::from(if detail.is_empty() {
                format!("{primary}, {}", kind.label())
            } else {
                format!("{primary}, {detail}, {}", kind.label())
            });
            RexTabFace {
                primary: SharedString::from(primary),
                detail: SharedString::from(detail),
                detail_attention,
                badges,
                tone: kind.into(),
                status_word,
                pane_count,
                host_badge,
                recedes: kind == RexRowState::Idle,
                can_ack: matches!(kind, RexRowState::Done | RexRowState::Error),
                spoken,
            }
        })
    };

    let do_continue = move || {
        let current = tab.get_untracked();
        let Some(primary) = current.primary_pane() else { return };
        let target = &primary.target;
        let snap = host.rex_cache().with_untracked(|c| {
            c.panes.get(&target.key()).cloned().or_else(|| {
                c.pane.clone().filter(|p| {
                    (p.host_id == target.host_id || p.host.eq_ignore_ascii_case(&target.host_label))
                        && p.session_id == target.session_id
                        && p.block_id == target.block_id
                })
            })
        });
        continue_in_icebow(desk, host, open, target, snap.as_ref());
    };

    let do_ack = move || {
        let current = tab.get_untracked();
        open.acknowledge_tab(host, &current, true);
    };

    let do_close = move || {
        let current = tab.get_untracked();
        open.close_tab(desk, host, &current);
    };

    let swipes = (!is_desktop()).then(|| RowSwipes {
        open_row,
        leading: Rc::new(move || {
            can_ack.get_untracked().then(|| SwipeAct {
                key: "ack",
                label: "app.rex_sidebar.ack",
                glyph: Icon::Settle,
                tone: SwipeTone::Success,
                on_press: Rc::new(do_ack),
            })
        }),
        trailing: Rc::new(move || {
            vec![
                SwipeAct {
                    key: "continue",
                    label: "Icebow",
                    glyph: Icon::MessageForward,
                    tone: SwipeTone::Neutral,
                    on_press: Rc::new(do_continue),
                },
                SwipeAct {
                    key: "close",
                    label: "common.close",
                    glyph: Icon::Close,
                    tone: SwipeTone::Danger,
                    on_press: Rc::new(do_close),
                },
            ]
        }),
    });

    let row_el = rex_tab_row(
        &key,
        face,
        selected,
        move || {
            let latest = tab.get_untracked();
            open.pick_tab(desk, host, &latest);
        },
        do_ack,
        swipes,
    );

    let act = move |act_key: &'static str| {
        let current = tab.get_untracked();
        match act_key {
            "acknowledge" => do_ack(),
            "continue" => do_continue(),
            "refresh" => {
                host.rex_refresh_list(None);
                if let Some(primary) = current.primary_pane() {
                    host.rex_refresh_stream(
                        primary.target.host_id.clone(),
                        primary.target.session_id.clone(),
                        primary.target.block_id.clone(),
                        Some(DEFAULT_READ_LINES),
                    );
                }
            }
            "close" => do_close(),
            _ => {}
        }
    };

    let offered = offering(row_el, move || tab_context_acts(can_ack.get()), act).into_element();
    wrap_nav(rex_host_id, session_id, block_id, layout.is_first, layout.is_last, offered)
}

/// Renders a matching Rex session in cross-server search results (`Found`) using the pill-card
/// presentation.
pub(in crate::screens) fn sidebar_search_row(
    desk: Desk,
    host: Host,
    open: Open,
    row: Memo<RexSessionRow>,
    show_host: bool,
    open_row: Signal<Option<String>>,
    wrap_nav: WrapTabNav,
) -> impl IntoElement {
    let title_text = computed(move || row.with(|r| SharedString::from(sidebar_session_title(r))));
    let tabs_card = when(
        move || row.with(|r| !r.tabs.is_empty()),
        move || {
            let wrap_nav = Rc::clone(&wrap_nav);
            let items = each(
                move || row.with(|r| r.tabs.clone()),
                |t: &RexTabRow| t.window_id.clone(),
                move |tab_sig: ReadSignal<RexTabRow>, idx: ReadSignal<usize>| {
                    let tab_memo = computed(move || tab_sig.get());
                    let is_first: Rc<dyn Fn() -> bool> = Rc::new(move || idx.get() == 0);
                    let is_last: Rc<dyn Fn() -> bool> = Rc::new(move || row.with(|r| idx.get() + 1 >= r.tabs.len()));
                    let tab_el = sidebar_tab_row(
                        desk,
                        host,
                        open,
                        tab_memo,
                        TabRowLayout { show_host, is_first, is_last },
                        open_row,
                        Rc::clone(&wrap_nav),
                    );
                    view().w_full().child(when(move || idx.get() > 0, rex_pill_divider)).child(tab_el)
                },
            );
            rex_pill_card(items)
        },
    );
    let empty = when(move || row.with(|r| r.tabs.is_empty()), || rex_empty_pill(tr("app.rex_sidebar.no_tabs")));
    view()
        .w_full()
        .gap_1()
        .child(
            label(move || title_text.get(), if fingers() { Type::Step } else { Type::Meta })
                .font_weight(FontWeight::MEDIUM)
                .px_1p5()
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .child(tabs_card)
        .child(empty)
}

pub(super) fn session_context_acts(can_ack: bool) -> Vec<Act> {
    let mut acts = Vec::with_capacity(5);
    if can_ack {
        acts.push(Act::new("acknowledge", "app.rex_sidebar.acknowledge", "checkmark.circle").with_icon(Icon::Settle));
    }
    acts.push(
        Act::new("continue", "app.sessions_bars.continue_in_icebow", "arrow.up.right.square")
            .with_icon(Icon::MessageForward),
    );
    acts.push(Act::new("rename", "app.rex_sidebar.rename_session", "pencil").with_icon(Icon::Edit));
    acts.push(Act::new("refresh", "common.refresh", "arrow.clockwise").with_icon(Icon::Refresh));
    acts.push(Act::destructive("delete", "app.rex_sidebar.delete_session", "trash").with_icon(Icon::Close));
    acts
}

pub(super) fn tab_context_acts(can_ack: bool) -> Vec<Act> {
    let mut acts = Vec::with_capacity(4);
    if can_ack {
        acts.push(Act::new("acknowledge", "app.rex_sidebar.acknowledge", "checkmark.circle").with_icon(Icon::Settle));
    }
    acts.push(
        Act::new("continue", "app.sessions_bars.continue_in_icebow", "arrow.up.right.square")
            .with_icon(Icon::MessageForward),
    );
    acts.push(Act::new("refresh", "common.refresh", "arrow.clockwise").with_icon(Icon::Refresh));
    acts.push(Act::destructive("close", "app.sessions_bars.close_tab", "xmark.circle").with_icon(Icon::Close));
    acts
}

/// Primary title for a session-grouped sidebar Rex row: uses the Rex session name (`drifting-savanna`),
/// falling back to the primary pane title when the session has no explicit label.
pub(in crate::screens) fn sidebar_session_title(row: &RexSessionRow) -> String {
    let sess = row.session_label.trim();
    if !sess.is_empty() {
        return sess.to_owned();
    }
    if let Some(primary) = row.primary_pane() {
        let pane = sidebar_pane_title(primary);
        if !pane.is_empty() {
            return pane;
        }
    }
    row.session_display().to_owned()
}

/// Primary title for an individual Rex pane (used for pane tabs and single-pane fallbacks).
pub(in crate::screens) fn sidebar_pane_title(row: &RexPaneRow) -> String {
    let blk = row.target.block_label.trim();
    let custom_blk = !blk.is_empty() && blk != row.target.session_label.trim() && !blk.eq_ignore_ascii_case("shell");
    if custom_blk {
        return blk.to_owned();
    }
    if let Some(proc_name) = row.process_display_name() {
        if let Some(title) =
            row.title.as_deref().map(str::trim).filter(|t| !t.is_empty() && !looks_like_shell_prompt_title(t))
        {
            return title.to_owned();
        }
        return proc_name;
    }
    if !blk.is_empty() && blk != row.target.session_label.trim() {
        return blk.to_owned();
    }
    if let Some(title) = row.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return title.to_owned();
    }
    pane_title(row)
}
