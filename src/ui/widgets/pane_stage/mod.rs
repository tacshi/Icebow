//! Shared split-pane and floating-pane stage UI primitives used by both Rex and the built-in
//! Terminal so border gaps, rounded card framing, unified pane headers, action buttons, floating
//! overlays, minimized docks, 5-zone drag-to-rearrange, split dividers, and 60fps resize clipping
//! stay identical by construction.

use crate::i18n::tr;
use crate::i18n::tr_args_string;
use std::{cell::Cell, rc::Rc};

use nsh_base::theme;
use nsh_core::{prelude::*, time::unix_ms};

use crate::{
    keybindings::{ActionId, NavZone},
    ui::{
        button::{NavFocusable, action_tooltip, sized_icon_button, small_icon_button},
        icons::{Icon, icon, icon_of},
        motion::INSTANT,
        room::touch_target,
        text::{STRONG, Type, label},
        tokens::{Ink, ink},
        widgets::terminal::pager_page_stride,
    },
};

pub mod tab_drag;

pub const SPLIT_GUTTER: f32 = 6.0;
pub const FLOAT_MIN_SHARE: f32 = 0.22;
pub const DRAG_ACTIVATE_PX: f32 = 6.0;
pub const DOUBLE_CLICK_MS: f64 = 360.0;
pub const PANE_DROP_EDGE_SHARE: f32 = 0.28;

/// Sibling `z_index` layers inside a unified pane stage so tiled and floating panes stay mounted in
/// a single `each(...)` without ever unmounting their native terminal views (which would resign
/// first responder and bounce the iPadOS keyboard/shortcut bar).
pub const PANE_Z_TILED: i32 = 0;
pub const PANE_Z_DIVIDER: i32 = 1;
pub const PANE_Z_FLOATING_BASE: i32 = 10;
pub const PANE_Z_MINIMIZED_BAR: i32 = 10_000;
pub const PANE_Z_DROP_PREVIEW: i32 = 10_001;
pub const PANE_Z_DRAG_GHOST: i32 = 10_002;

/// Computes a pane card's stage `z_index` from its optional floating stack order.
pub fn pane_card_z_index(floating_z: Option<usize>) -> i32 {
    floating_z.map_or(PANE_Z_TILED, |z| PANE_Z_FLOATING_BASE + z as i32)
}

pub fn pane_head_height() -> f32 {
    if is_desktop() { 30.0 } else { touch_target() }
}

pub fn divider_grip() -> f32 {
    if is_desktop() { 8.0 } else { 20.0 }
}

pub fn float_resize_grip() -> f32 {
    if is_desktop() { 8.0 } else { 20.0 }
}

pub fn pane_action_btn_size() -> f32 {
    if is_desktop() { 22.0 } else { 36.0 }
}

pub fn pane_action_btn_slop() -> f32 {
    if is_desktop() { 0.0 } else { ((touch_target() - pane_action_btn_size()) / 2.0).max(0.0) }
}

pub fn pane_action_icon_size() -> f32 {
    if is_desktop() { 16.0 } else { 18.0 }
}

/// Inner horizontal and vertical padding `(pad_x, pad_y)` for mounted Ghostty terminal viewports.
pub fn terminal_viewport_padding() -> (f32, f32) {
    if is_desktop() { (14.0, 8.0) } else { (8.0, 6.0) }
}

pub fn pane_header_icon_button(
    glyph: Icon,
    name: impl Fn() -> SharedString + Copy + 'static,
) -> nsh_base::ButtonElement {
    sized_icon_button(glyph, pane_action_icon_size(), pane_action_btn_size(), pane_action_btn_slop(), name)
}

/// Default normalized `[x, y, w, h]` bounds for newly floated panes, gently staggered by index.
pub fn default_float_bounds(existing_floating: usize) -> [f32; 4] {
    let step = (existing_floating % 5) as f32 * 0.03;
    let w = 0.68_f32;
    let h = 0.70_f32;
    let x = (0.16 + step).min(1.0 - w - 0.04);
    let y = (0.14 + step).min(1.0 - h - 0.04);
    [x, y, w, h]
}

/// Where dropping a dragged pane onto an anchor pane places it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneDropZone {
    Left,
    Right,
    Top,
    Bottom,
    Swap,
}

impl PaneDropZone {
    pub fn label(self) -> SharedString {
        match self {
            Self::Left => tr("app.widgets_pane_stage.split_left"),
            Self::Right => tr("app.widgets_pane_stage.split_right"),
            Self::Top => tr("app.widgets_pane_stage.split_top"),
            Self::Bottom => tr("app.widgets_pane_stage.split_bottom"),
            Self::Swap => tr("app.widgets_pane_stage.swap_panes"),
        }
    }
}

/// Normalized drop-zone preview computed for 5-zone drag-to-rearrange.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneDropPreview {
    pub zone: PaneDropZone,
    pub preview_rect: [f32; 4],
}

/// Computes the 5-zone drop preview (`Left`, `Right`, `Top`, `Bottom`, or `Swap`) for a normalized
/// cursor `(nx, ny)` inside an anchor pane rectangle `[x, y, w, h]`.
pub fn hit_test_rect_drop_zone(r: [f32; 4], nx: f32, ny: f32) -> Option<PaneDropPreview> {
    let [rx, ry, rw, rh] = r;
    if rw <= f32::EPSILON || rh <= f32::EPSILON {
        return None;
    }
    let lx = ((nx - rx) / rw).clamp(0.0, 1.0);
    let ly = ((ny - ry) / rh).clamp(0.0, 1.0);

    let edges = [
        (lx, PaneDropZone::Left),
        (1.0 - lx, PaneDropZone::Right),
        (ly, PaneDropZone::Top),
        (1.0 - ly, PaneDropZone::Bottom),
    ];
    let (min_dist, nearest_edge) =
        edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((1.0, PaneDropZone::Swap));

    let zone = if min_dist < PANE_DROP_EDGE_SHARE { nearest_edge } else { PaneDropZone::Swap };
    let preview_rect = match zone {
        PaneDropZone::Left => [rx, ry, rw * 0.5, rh],
        PaneDropZone::Right => [rx + rw * 0.5, ry, rw * 0.5, rh],
        PaneDropZone::Top => [rx, ry, rw, rh * 0.5],
        PaneDropZone::Bottom => [rx, ry + rh * 0.5, rw, rh * 0.5],
        PaneDropZone::Swap => r,
    };
    Some(PaneDropPreview { zone, preview_rect })
}

/// Computes a 4-zone directional split preview (`Left`, `Right`, `Top`, or `Bottom`) for a
/// normalized cursor `(nx, ny)` inside an anchor pane rectangle `[x, y, w, h]`. Used when
/// dragging a tab into a pane so dropping anywhere inside the pane splits it cleanly without an
/// ambiguous swap center.
pub fn hit_test_rect_split_zone(r: [f32; 4], nx: f32, ny: f32) -> Option<PaneDropPreview> {
    let [rx, ry, rw, rh] = r;
    if rw <= f32::EPSILON || rh <= f32::EPSILON {
        return None;
    }
    let lx = ((nx - rx) / rw).clamp(0.0, 1.0);
    let ly = ((ny - ry) / rh).clamp(0.0, 1.0);

    let edges = [
        (1.0 - lx, PaneDropZone::Right),
        (lx, PaneDropZone::Left),
        (1.0 - ly, PaneDropZone::Bottom),
        (ly, PaneDropZone::Top),
    ];
    let (_, zone) = edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or((0.0, PaneDropZone::Right));
    let preview_rect = match zone {
        PaneDropZone::Left => [rx, ry, rw * 0.5, rh],
        PaneDropZone::Right => [rx + rw * 0.5, ry, rw * 0.5, rh],
        PaneDropZone::Top => [rx, ry, rw, rh * 0.5],
        PaneDropZone::Bottom => [rx, ry + rh * 0.5, rw, rh * 0.5],
        PaneDropZone::Swap => r,
    };
    Some(PaneDropPreview { zone, preview_rect })
}

/// Shared ref-counted drag lock so active divider, drag-pill, or floating-pane gestures suspend
/// horizontal tab swiping and freeze terminal scrollback relayout until release.
#[derive(Clone, Copy)]
pub struct StageDragLock {
    count: Signal<usize>,
}

impl StageDragLock {
    pub fn new() -> Self {
        Self { count: signal(0) }
    }

    pub fn active(self) -> bool {
        self.count.get() > 0
    }

    pub fn active_untracked(self) -> bool {
        self.count.get_untracked() > 0
    }

    pub fn handle(self) -> StageDragHandle {
        let held = Rc::new(Cell::new(false));
        let cleanup_held = held.clone();
        let count = self.count;
        cleanup(move || {
            if cleanup_held.replace(false)
                && let Some(n) = untracked(|| count.try_get())
            {
                let _ = count.try_set(n.saturating_sub(1));
            }
        });
        StageDragHandle { count, held }
    }
}

impl Default for StageDragLock {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone)]
pub struct StageDragHandle {
    count: Signal<usize>,
    held: Rc<Cell<bool>>,
}

impl StageDragHandle {
    pub fn acquire(&self) {
        if !self.held.replace(true)
            && let Some(n) = untracked(|| self.count.try_get())
        {
            let _ = self.count.try_set(n + 1);
        }
    }

    pub fn release(&self) {
        if self.held.replace(false)
            && let Some(n) = untracked(|| self.count.try_get())
        {
            let _ = self.count.try_set(n.saturating_sub(1));
        }
    }
}

/// Freezes a terminal's pixel size while any divider, floating edge, or Stage drag is active so
/// the outer pane clips smoothly at 60fps without re-laying out scrollback rows per frame.
#[derive(Clone)]
pub struct FrozenTerminalSize {
    body: Rc<Cell<Option<(f32, f32)>>>,
    frozen: Signal<Option<(f32, f32)>>,
}

impl FrozenTerminalSize {
    pub fn record(&self, bounds: &Bounds<Points>) {
        self.body.set(Some((bounds.size.width.0, bounds.size.height.0)));
    }

    pub fn width(&self) -> Length {
        self.frozen.get().map_or(Length::from(relative(1.0)), |(w, _)| Length::from(px(w)))
    }

    pub fn height(&self) -> Length {
        self.frozen.get().map_or(Length::from(relative(1.0)), |(_, h)| Length::from(px(h)))
    }
}

pub fn bind_frozen_terminal_size(is_resizing: impl Fn() -> bool + 'static) -> FrozenTerminalSize {
    let body: Rc<Cell<Option<(f32, f32)>>> = Rc::new(Cell::new(None));
    let frozen = signal(Option::<(f32, f32)>::None);
    let body_for_effect = body.clone();
    effect(move || {
        let next = if is_resizing() { frozen.get_untracked().or_else(|| body_for_effect.get()) } else { None };
        if frozen.get_untracked() != next {
            frozen.set(next);
        }
    });
    FrozenTerminalSize { body, frozen }
}

#[derive(Clone)]
pub struct PaneActionIds {
    pub actions: SharedString,
    pub split_right: SharedString,
    pub split_down: SharedString,
    pub float: SharedString,
    pub minimize: SharedString,
    pub zoom: SharedString,
    pub zoom_restore: SharedString,
    pub close: SharedString,
}

#[derive(Clone)]
pub struct SharedPaneActions {
    pub nav_zone: NavZone,
    pub ids: PaneActionIds,
    pub extra_tools: Option<Rc<dyn Fn() -> AnyElement>>,
    pub can_split: Rc<dyn Fn() -> bool>,
    pub can_close: Rc<dyn Fn() -> bool>,
    pub is_floating: Rc<dyn Fn() -> bool>,
    pub can_float: Rc<dyn Fn() -> bool>,
    pub can_zoom: Rc<dyn Fn() -> bool>,
    pub on_split_right: Rc<dyn Fn()>,
    pub on_split_down: Rc<dyn Fn()>,
    pub on_float: Rc<dyn Fn()>,
    pub on_minimize: Rc<dyn Fn()>,
    pub on_zoom: Rc<dyn Fn()>,
    pub on_close: Rc<dyn Fn()>,
}

/// Unified trailing pane header action controls shared by Rex and the built-in Terminal:
/// - Tiled: `[extra?] [Float?] [Zoom?] [Split right] [Split down] [Close?]`
/// - Zoomed: `[extra?] [Restore split] [Close?]`
/// - Floating: `[extra?] [Minimize] [Dock] [Close?]`
///
/// `Float`, `Zoom`, and `Close` are omitted when inapplicable (`!can_float` / `!can_zoom` /
/// `!can_close`) so single-pane and agent headers never show dead disabled icons.
pub fn pane_actions_view(
    is_zoomed: impl Fn() -> bool + Copy + 'static,
    is_focused: impl Fn() -> bool + Copy + 'static,
    actions: SharedPaneActions,
) -> impl IntoElement {
    dynamic(move || {
        let a = actions.clone();
        let floating = (a.is_floating)();
        let nav_zone = a.nav_zone;
        let ids = a.ids;
        let extra = a.extra_tools.as_ref().map(|build| build());
        let btn_gap = if is_desktop() { 2.0 } else { 4.0 };
        let on_float = a.on_float.clone();
        let on_minimize = a.on_minimize.clone();
        let on_zoom = a.on_zoom.clone();
        let on_close = a.on_close.clone();
        let can_close = a.can_close.clone();
        let can_float = a.can_float.clone();
        let can_zoom = a.can_zoom.clone();

        if floating {
            let on_minimize_remote = on_minimize.clone();
            let on_float_remote = on_float.clone();
            let can_float_remote = can_float.clone();
            let on_close_remote = on_close.clone();
            let can_close_remote = can_close.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(btn_gap))
                .flex_shrink_0()
                .transition_opacity()
                .duration(INSTANT)
                .ease_out()
                .style_when(move || !is_focused(), |s| s.opacity(0.65).group_hover(|g| g.opacity(1.0)))
                .child(extra)
                .child(
                    pane_header_icon_button(Icon::Minus, || tr("app.widgets_pane_stage.minimize_floating_pane"))
                        .test_id(ids.minimize.as_ref())
                        .on_press(move || on_minimize())
                        .nav_focus_scoped(nav_zone, 1, 140, false, move || {
                            on_minimize_remote();
                            true
                        }),
                )
                .child(
                    pane_header_icon_button(Icon::FloatPane, || tr("app.widgets_pane_stage.dock_pane"))
                        .rounded_full()
                        .bg(|| theme().ring.opacity(0.16))
                        .text_color(crate::ui::paint::RING)
                        .disabled(move || !can_float())
                        .test_id(ids.float.as_ref())
                        .on_press(move || on_float())
                        .nav_focus_scoped_when(
                            nav_zone,
                            1,
                            150,
                            false,
                            move || can_float_remote(),
                            move || {
                                on_float_remote();
                                true
                            },
                        ),
                )
                .child(when(
                    {
                        let can_close = can_close.clone();
                        move || can_close()
                    },
                    {
                        let close_id = ids.close.clone();
                        let on_close = on_close.clone();
                        let on_close_remote = on_close_remote.clone();
                        let can_close_remote = can_close_remote.clone();
                        move || {
                            let on_close = on_close.clone();
                            let on_close_remote = on_close_remote.clone();
                            let can_close_remote = can_close_remote.clone();
                            pane_header_icon_button(
                                Icon::Close,
                                action_tooltip(|| tr("app.widgets_pane_stage.close_this_pane"), ActionId::CloseFocused),
                            )
                            .test_id(close_id.as_ref())
                            .on_press(move || on_close())
                            .nav_focus_scoped_when(
                                nav_zone,
                                1,
                                160,
                                false,
                                move || can_close_remote(),
                                move || {
                                    on_close_remote();
                                    true
                                },
                            )
                        }
                    },
                ))
                .into_element()
        } else if is_zoomed() {
            let on_zoom_remote = on_zoom.clone();
            let on_close_remote = on_close.clone();
            let can_close_remote = can_close.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(btn_gap))
                .flex_shrink_0()
                .child(extra)
                .child(
                    pane_header_icon_button(
                        Icon::Shrink,
                        action_tooltip(|| tr("app.widgets_pane_stage.restore_split"), ActionId::StageZoomTerminal),
                    )
                    .rounded_full()
                    .bg(|| theme().ring.opacity(0.16))
                    .text_color(crate::ui::paint::RING)
                    .test_id(ids.zoom_restore.as_ref())
                    .on_press(move || on_zoom())
                    .nav_focus_scoped(nav_zone, 1, 150, true, move || {
                        on_zoom_remote();
                        true
                    }),
                )
                .child(when(
                    {
                        let can_close = can_close.clone();
                        move || can_close()
                    },
                    {
                        let close_id = ids.close.clone();
                        let on_close = on_close.clone();
                        let on_close_remote = on_close_remote.clone();
                        let can_close_remote = can_close_remote.clone();
                        move || {
                            let on_close = on_close.clone();
                            let on_close_remote = on_close_remote.clone();
                            let can_close_remote = can_close_remote.clone();
                            pane_header_icon_button(
                                Icon::Close,
                                action_tooltip(|| tr("app.widgets_pane_stage.close_this_pane"), ActionId::CloseFocused),
                            )
                            .test_id(close_id.as_ref())
                            .on_press(move || on_close())
                            .nav_focus_scoped_when(
                                nav_zone,
                                1,
                                160,
                                false,
                                move || can_close_remote(),
                                move || {
                                    on_close_remote();
                                    true
                                },
                            )
                        }
                    },
                ))
                .into_element()
        } else {
            let can_split_r = a.can_split.clone();
            let can_split_r_remote = can_split_r.clone();
            let can_split_d = a.can_split;
            let can_split_d_remote = can_split_d.clone();
            let on_split_right = a.on_split_right;
            let on_split_right_remote = on_split_right.clone();
            let on_split_down = a.on_split_down;
            let on_split_down_remote = on_split_down.clone();
            let on_float_remote = on_float.clone();
            let can_float_remote = can_float.clone();
            let on_zoom_remote = on_zoom.clone();
            let can_zoom_remote = can_zoom.clone();
            let on_close_remote = on_close.clone();
            let can_close_remote = can_close.clone();
            view()
                .flex_row()
                .items_center()
                .gap(px(btn_gap))
                .flex_shrink_0()
                .transition_opacity()
                .duration(INSTANT)
                .ease_out()
                .test_id(ids.actions.as_ref())
                .style_when(
                    move || !is_focused(),
                    |s| {
                        s.opacity(0.0)
                            .pointer_events(PointerEvents::None)
                            .group_hover(|g| g.opacity(1.0).pointer_events(PointerEvents::Auto))
                    },
                )
                .child(extra)
                .child(when(
                    {
                        let can_float = can_float.clone();
                        move || can_float()
                    },
                    {
                        let float_id = ids.float.clone();
                        let on_float = on_float.clone();
                        let on_float_remote = on_float_remote.clone();
                        let can_float_remote = can_float_remote.clone();
                        move || {
                            let on_float = on_float.clone();
                            let on_float_remote = on_float_remote.clone();
                            let can_float_remote = can_float_remote.clone();
                            pane_header_icon_button(Icon::FloatPane, || tr("app.widgets_pane_stage.float_pane"))
                                .test_id(float_id.as_ref())
                                .on_press(move || on_float())
                                .nav_focus_scoped_when(
                                    nav_zone,
                                    1,
                                    120,
                                    false,
                                    move || is_focused() && can_float_remote(),
                                    move || {
                                        on_float_remote();
                                        true
                                    },
                                )
                        }
                    },
                ))
                .child(when(
                    {
                        let can_zoom = can_zoom.clone();
                        move || can_zoom()
                    },
                    {
                        let zoom_id = ids.zoom.clone();
                        let on_zoom = on_zoom.clone();
                        let on_zoom_remote = on_zoom_remote.clone();
                        let can_zoom_remote = can_zoom_remote.clone();
                        move || {
                            let on_zoom = on_zoom.clone();
                            let on_zoom_remote = on_zoom_remote.clone();
                            let can_zoom_remote = can_zoom_remote.clone();
                            pane_header_icon_button(
                                Icon::Expand,
                                action_tooltip(
                                    || tr("app.widgets_pane_stage.zoom_this_pane"),
                                    ActionId::StageZoomTerminal,
                                ),
                            )
                            .test_id(zoom_id.as_ref())
                            .on_press(move || on_zoom())
                            .nav_focus_scoped_when(
                                nav_zone,
                                1,
                                130,
                                false,
                                move || is_focused() && can_zoom_remote(),
                                move || {
                                    on_zoom_remote();
                                    true
                                },
                            )
                        }
                    },
                ))
                .child(
                    pane_header_icon_button(
                        Icon::SideBySide,
                        action_tooltip(|| tr("app.widgets_pane_stage.split_right"), ActionId::StageSplitTerminal),
                    )
                    .disabled(move || !can_split_r())
                    .test_id(ids.split_right.as_ref())
                    .on_press(move || on_split_right())
                    .nav_focus_scoped_when(
                        nav_zone,
                        1,
                        140,
                        false,
                        move || is_focused() && can_split_r_remote(),
                        move || {
                            on_split_right_remote();
                            true
                        },
                    ),
                )
                .child(
                    pane_header_icon_button(
                        Icon::Stacked,
                        action_tooltip(|| tr("app.widgets_pane_stage.split_down"), ActionId::StageSplitTerminalDown),
                    )
                    .disabled(move || !can_split_d())
                    .test_id(ids.split_down.as_ref())
                    .on_press(move || on_split_down())
                    .nav_focus_scoped_when(
                        nav_zone,
                        1,
                        150,
                        false,
                        move || is_focused() && can_split_d_remote(),
                        move || {
                            on_split_down_remote();
                            true
                        },
                    ),
                )
                .child(when(
                    {
                        let can_close = can_close.clone();
                        move || can_close()
                    },
                    {
                        let close_id = ids.close.clone();
                        let on_close = on_close.clone();
                        let on_close_remote = on_close_remote.clone();
                        let can_close_remote = can_close_remote.clone();
                        move || {
                            let on_close = on_close.clone();
                            let on_close_remote = on_close_remote.clone();
                            let can_close_remote = can_close_remote.clone();
                            pane_header_icon_button(
                                Icon::Close,
                                action_tooltip(|| tr("app.widgets_pane_stage.close_this_pane"), ActionId::CloseFocused),
                            )
                            .test_id(close_id.as_ref())
                            .on_press(move || on_close())
                            .nav_focus_scoped_when(
                                nav_zone,
                                1,
                                160,
                                false,
                                move || is_focused() && can_close_remote(),
                                move || {
                                    on_close_remote();
                                    true
                                },
                            )
                        }
                    },
                ))
                .into_element()
        }
    })
}

/// One minimized floating pane chip in the centered bottom floating dock bar.
#[derive(Clone, PartialEq)]
pub struct MinimizedPaneChip {
    pub id: SharedString,
    pub title: SharedString,
    pub status_dot: Option<AdaptiveColor>,
    pub restore_test_id: SharedString,
    pub close_test_id: SharedString,
}

/// Centered bottom pill dock for minimized floating panes.
pub fn pane_minimized_floating_bar(
    nav_zone: NavZone,
    bar_test_id: &'static str,
    minimized: Memo<Vec<MinimizedPaneChip>>,
    on_restore: Rc<dyn Fn(SharedString)>,
    on_close: Rc<dyn Fn(SharedString)>,
) -> impl IntoElement {
    dynamic(move || {
        let items = minimized.get();
        if items.is_empty() {
            return None;
        }
        let restore = on_restore.clone();
        let close = on_close.clone();
        Some(
            view()
                .absolute()
                .left(px(0.0))
                .right(px(0.0))
                .bottom(px(10.0))
                .z_index(PANE_Z_MINIMIZED_BAR)
                .items_center()
                .pointer_events(PointerEvents::BoxNone)
                .test_id(bar_test_id)
                .child(
                    view()
                        .max_w(relative(0.94))
                        .flex_row()
                        .flex_wrap()
                        .justify_center()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .py_1()
                        .rounded(px(18.0))
                        .border_1()
                        .border_color(|| theme().border.opacity(0.8))
                        .bg(|| theme().card.opacity(0.95))
                        .shadow_md()
                        .children(items.into_iter().map(move |chip| {
                            let id_restore = chip.id.clone();
                            let id_close = chip.id;
                            let title_shared = chip.title;
                            let restore_cb = restore.clone();
                            let close_cb = close.clone();
                            let lead = match chip.status_dot {
                                Some(dot) => {
                                    view().size(px(6.0)).flex_shrink_0().rounded_full().bg(move || dot).into_element()
                                }
                                None => view().flex_shrink_0().child(icon(Icon::FloatPane, 12.0)).into_element(),
                            };
                            let desktop = is_desktop();
                            let chip_h = if desktop { 24.0 } else { 38.0 };
                            let close_side = if desktop { 18.0 } else { 32.0 };
                            let close_slop = if desktop { 0.0 } else { 6.0 };
                            view()
                                .flex_row()
                                .items_center()
                                .min_w(px(0.0))
                                .flex_shrink(1.0)
                                .gap_0p5()
                                .rounded_full()
                                .bg(|| theme().muted.opacity(0.65))
                                .pl(px(if desktop { 8.0 } else { 12.0 }))
                                .pr(px(3.0))
                                .h(px(chip_h))
                                .child({
                                    let restore_cb_remote = restore_cb.clone();
                                    let id_restore_remote = id_restore.clone();
                                    nsh_base::button()
                                        .flex_row()
                                        .items_center()
                                        .min_w(px(0.0))
                                        .flex_shrink(1.0)
                                        .gap_1p5()
                                        .h_full()
                                        .hit_slop(EdgeInsets {
                                            top: px(if desktop { 0.0 } else { 3.0 }),
                                            right: px(0.0),
                                            bottom: px(if desktop { 0.0 } else { 3.0 }),
                                            left: px(0.0),
                                        })
                                        .text_color(crate::ui::paint::FOREGROUND)
                                        .accessibility_label(tr_args_string(
                                            "app.widgets_pane_stage.restore_floating_pane_name",
                                            &[("name", &title_shared)],
                                        ))
                                        .test_id(chip.restore_test_id.as_ref())
                                        .on_press(move || restore_cb(id_restore.clone()))
                                        .nav_focus_scoped(nav_zone, 4, 10, false, move || {
                                            restore_cb_remote(id_restore_remote.clone());
                                            true
                                        })
                                        .child(lead)
                                        .child(
                                            label(
                                                move || title_shared.clone(),
                                                if desktop { Type::Micro } else { Type::Meta },
                                            )
                                            .font_weight(STRONG)
                                            .min_w(px(0.0))
                                            .flex_shrink(1.0)
                                            .max_w(px(140.0))
                                            .number_of_lines(1_u32),
                                        )
                                })
                                .child({
                                    let close_cb_remote = close_cb.clone();
                                    let id_close_remote = id_close.clone();
                                    small_icon_button(Icon::Close, || tr("app.widgets_pane_stage.close_this_pane"))
                                        .size(px(close_side))
                                        .rounded_full()
                                        .hit_slop(EdgeInsets::all(px(close_slop)))
                                        .test_id(chip.close_test_id.as_ref())
                                        .on_press(move || close_cb(id_close.clone()))
                                        .nav_focus_scoped(nav_zone, 4, 20, false, move || {
                                            close_cb_remote(id_close_remote.clone());
                                            true
                                        })
                                })
                        })),
                ),
        )
    })
}

/// 5-zone drag-to-rearrange drop preview highlight with centered action caption pill.
pub fn pane_drop_preview_overlay(
    target: impl Fn() -> Option<PaneDropPreview> + Copy + 'static,
    room: Signal<Size<Points>>,
    test_id: &'static str,
) -> impl IntoElement {
    dynamic(move || {
        let preview = target()?;
        let sz = room.get();
        let pad = SPLIT_GUTTER;
        let [px0, py0, pw, ph] = preview.preview_rect;
        let left = px0 * sz.width.0 + pad;
        let top = py0 * sz.height.0 + pad;
        let w = (pw * sz.width.0 - pad * 2.0).max(0.0);
        let h = (ph * sz.height.0 - pad * 2.0).max(0.0);
        let caption = preview.zone.label();

        Some(
            view()
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(w))
                .h(px(h))
                .z_index(PANE_Z_DROP_PREVIEW)
                .items_center()
                .justify_center()
                .rounded(crate::ui::paint::CORNER_MD)
                .border_2()
                .border_color(crate::ui::paint::RING)
                .bg(|| theme().ring.opacity(0.14))
                .pointer_events(PointerEvents::None)
                .test_id(test_id)
                .child(
                    view()
                        .px_2p5()
                        .py_1()
                        .rounded(crate::ui::paint::CORNER_MD)
                        .border_1()
                        .border_color(|| theme().ring.opacity(0.45))
                        .bg(|| theme().card.opacity(0.95))
                        .shadow_sm()
                        .child(
                            label(move || caption.clone(), Type::Micro)
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::FOREGROUND),
                        ),
                ),
        )
    })
}

/// GPU-translated drag ghost pill shown while rearranging tiled panes.
pub fn pane_drag_ghost_pill(
    drag_label: impl Fn() -> Option<SharedString> + Copy + 'static,
    ghost_x: AnimatedValue,
    ghost_y: AnimatedValue,
    test_id: &'static str,
) -> impl IntoElement {
    dynamic(move || {
        let text = drag_label()?;
        Some(
            view()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .z_index(PANE_Z_DRAG_GHOST)
                .bind_translate_x(&ghost_x)
                .bind_translate_y(&ghost_y)
                .flex_row()
                .items_center()
                .gap_1p5()
                .h(px(26.0))
                .px_2p5()
                .max_w(px(240.0))
                .overflow_hidden()
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(|| theme().ring.opacity(0.5))
                .bg(|| theme().card.opacity(0.96))
                .shadow_lg()
                .pointer_events(PointerEvents::None)
                .test_id(test_id)
                .child(view().text_color(crate::ui::paint::RING).child(icon_of(|| Icon::Move, 12.0)))
                .child(
                    label(move || text.clone(), Type::Micro)
                        .font_weight(STRONG)
                        .number_of_lines(1_u32)
                        .text_color(crate::ui::paint::FOREGROUND),
                ),
        )
    })
}

/// Leading pane header icon box: shows the resting `>_` / status dot / agent glyph and smoothly
/// cross-fades to `✥` (`Icon::Move`) on pill hover or while dragging when draggable.
pub fn pane_lead_icon(
    is_dragging: impl Fn() -> bool + Copy + 'static,
    can_drag: impl Fn() -> bool + Copy + 'static,
    rest_icon: impl Fn(f32, f32) -> AnyElement + 'static,
) -> View {
    let desktop = is_desktop();
    let lead_box = if desktop { 13.0 } else { 15.0 };
    let lead_glyph = if desktop { 12.0 } else { 14.0 };
    let lead_dot = if desktop { 6.0 } else { 7.0 };
    view()
        .relative()
        .size(px(lead_box))
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(
            view()
                .absolute()
                .inset(px(0.0))
                .items_center()
                .justify_center()
                .transition_opacity()
                .duration(INSTANT)
                .ease_out()
                .style_when(is_dragging, |s| s.opacity(0.0))
                .style_when(can_drag, |s| s.group_hover(|g| g.opacity(0.0)))
                .child(dynamic(move || rest_icon(lead_glyph, lead_dot))),
        )
        .child(
            view()
                .absolute()
                .inset(px(0.0))
                .items_center()
                .justify_center()
                .opacity(0.0)
                .transition_opacity()
                .duration(INSTANT)
                .ease_out()
                .style_when(is_dragging, |s| s.opacity(1.0))
                .style_when(can_drag, |s| s.group_hover(|g| g.opacity(1.0)))
                .child(icon(Icon::Move, lead_glyph)),
        )
}

/// Styled pane title/drag pill placed at the leading end of every unified pane header.
#[allow(clippy::too_many_arguments)]
pub fn pane_drag_pill_shell(
    test_id: &str,
    is_focused: impl Fn() -> bool + Copy + 'static,
    can_drag: impl Fn() -> bool + Copy + 'static,
    is_dragging: impl Fn() -> bool + Copy + 'static,
    lead_icon: View,
    primary_title: impl Fn() -> SharedString + Copy + 'static,
    secondary_path: impl Fn() -> SharedString + Copy + 'static,
) -> View {
    let desktop = is_desktop();
    let pill_height = if desktop { 22.0 } else { 34.0 };
    let title_type = if desktop { Type::Micro } else { Type::Meta };
    view()
        .group()
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(pill_height))
        .px(px(if desktop { 6.0 } else { 8.0 }))
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .text_color(move || if is_focused() { theme().foreground } else { theme().muted_foreground })
        .style_when(can_drag, |s| s.cursor(Cursor::Grab))
        .hover(move |h| if can_drag() { h.bg(|| theme().muted.opacity(0.75)) } else { h })
        .style_when(is_dragging, |s| s.cursor(Cursor::Grabbing).bg(crate::ui::paint::MUTED))
        .test_id(test_id)
        .child(lead_icon)
        .child(
            label(primary_title, title_type)
                .style_when(is_focused, |s| s.font_weight(STRONG))
                .number_of_lines(1_u32)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .child(when(
            move || !secondary_path().is_empty(),
            move || {
                label(secondary_path, title_type)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .number_of_lines(1_u32)
                    .flex_shrink(2.0)
                    .min_w(px(0.0))
            },
        ))
}

/// Unified `30pt` desktop / `44pt` tablet pane header chrome container.
pub fn pane_header_shell(test_id: &str) -> View {
    view()
        .flex_shrink_0()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(pane_head_height()))
        .px_2()
        .bg(crate::ui::paint::BACKGROUND)
        .border_b_1()
        .border_color(|| theme().border.opacity(0.45))
        .focusable(false)
        .test_id(test_id)
}

/// Applies the shared pane card positioning, border gap (`SPLIT_GUTTER / 2.0`), rounded corners,
/// floating elevation, focus/blocked border colors, peeking visibility, and drag dimming.
#[allow(clippy::too_many_arguments)]
pub fn pane_card_shell(
    split_test_id: String,
    floating_test_id: String,
    room: Signal<Size<Points>>,
    rect: impl Fn() -> [f32; 4] + Copy + 'static,
    page_delta: impl Fn() -> Option<isize> + Copy + 'static,
    z_index: impl Fn() -> i32 + Copy + 'static,
    framed: impl Fn() -> bool + Copy + 'static,
    is_floating: impl Fn() -> bool + Copy + 'static,
    is_focused: impl Fn() -> bool + Copy + 'static,
    is_blocked: impl Fn() -> bool + Copy + 'static,
    being_dragged: impl Fn() -> bool + Copy + 'static,
    move_tx: &AnimatedValue,
    move_ty: &AnimatedValue,
) -> View {
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let inset = move || if !framed() || is_floating() { 0.0 } else { SPLIT_GUTTER / 2.0 };
    let is_full_single = move || {
        let [rx, ry, rw, rh] = rect();
        !is_floating() && page_delta() == Some(0) && rx == 0.0 && ry == 0.0 && rw == 1.0 && rh == 1.0
    };
    let split_tid = SharedString::from(split_test_id);
    let floating_tid = SharedString::from(floating_test_id);
    let test_id_marker = dynamic(move || {
        let id = if is_floating() { floating_tid.clone() } else { split_tid.clone() };
        view()
            .absolute()
            .inset(move || px(if framed() { -1.0 } else { 0.0 }))
            .pointer_events(PointerEvents::None)
            .test_id(id.as_ref())
    });
    view()
        .group()
        .absolute()
        .z_index(z_index)
        .left(move || {
            if is_full_single() {
                Length::from(px(inset()))
            } else {
                let page_x = page_delta().unwrap_or(0) as f32 * pager_page_stride(width());
                Length::from(px(page_x + rect()[0] * width() + inset()))
            }
        })
        .top(move || {
            if is_full_single() { Length::from(px(inset())) } else { Length::from(px(rect()[1] * height() + inset())) }
        })
        .right(move || if is_full_single() { Length::from(px(inset())) } else { auto() })
        .bottom(move || if is_full_single() { Length::from(px(inset())) } else { auto() })
        .w(
            move || {
                if is_full_single() { auto() } else { Length::from(px((rect()[2] * width() - inset() * 2.0).max(0.0))) }
            },
        )
        .h(
            move || {
                if is_full_single() {
                    auto()
                } else {
                    Length::from(px((rect()[3] * height() - inset() * 2.0).max(0.0)))
                }
            },
        )
        .bind_translate_x(move_tx)
        .bind_translate_y(move_ty)
        .overflow_hidden()
        .bg(crate::ui::paint::BACKGROUND)
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .style_when(move || page_delta().is_none(), |s| s.hidden())
        .style_when(move || page_delta().is_some_and(|d| d != 0), |s| s.pointer_events(PointerEvents::None))
        .accessibility_elements_hidden(move || page_delta().is_some_and(|d| d != 0))
        .style_when(move || framed() && !is_floating(), |s| s.rounded(crate::ui::paint::CORNER_MD).border_1())
        .style_when(is_floating, |s| s.rounded(crate::ui::paint::CORNER_LG).border_1().shadow_lg())
        .style_when(move || framed() && is_blocked(), |s| s.border_color(|| ink(Ink::Attention).opacity(0.65)))
        .style_when(
            move || framed() && !is_floating() && !is_blocked() && is_focused(),
            |s| s.border_color(|| theme().foreground.opacity(0.24)),
        )
        .style_when(
            move || is_floating() && !is_blocked() && is_focused(),
            |s| s.border_color(|| theme().ring.opacity(0.65)),
        )
        .style_when(
            move || framed() && !is_blocked() && !is_focused(),
            |s| s.border_color(|| theme().border.opacity(0.7)),
        )
        .style_when(being_dragged, |s| s.opacity(0.55))
        .child(test_id_marker)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FloatResizeEdge {
    Right,
    Bottom,
    BottomRight,
}

/// Overlay container mounting the `Right`, `Bottom`, and `BottomRight` floating resize grips.
#[allow(clippy::too_many_arguments)]
pub fn pane_floating_resizers(
    room: Signal<Size<Points>>,
    stage_drag: StageDragLock,
    get_rect: Rc<dyn Fn() -> Option<[f32; 4]>>,
    on_begin: Rc<dyn Fn()>,
    on_draft: Rc<dyn Fn(Option<[f32; 4]>)>,
    on_commit: Rc<dyn Fn([f32; 4])>,
    on_end: Rc<dyn Fn()>,
) -> View {
    view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(floating_resize_handle(
            room,
            stage_drag,
            get_rect.clone(),
            on_begin.clone(),
            on_draft.clone(),
            on_commit.clone(),
            on_end.clone(),
            FloatResizeEdge::Right,
        ))
        .child(floating_resize_handle(
            room,
            stage_drag,
            get_rect.clone(),
            on_begin.clone(),
            on_draft.clone(),
            on_commit.clone(),
            on_end.clone(),
            FloatResizeEdge::Bottom,
        ))
        .child(floating_resize_handle(
            room,
            stage_drag,
            get_rect,
            on_begin,
            on_draft,
            on_commit,
            on_end,
            FloatResizeEdge::BottomRight,
        ))
}

#[allow(clippy::too_many_arguments)]
fn floating_resize_handle(
    room: Signal<Size<Points>>,
    stage_drag: StageDragLock,
    get_rect: Rc<dyn Fn() -> Option<[f32; 4]>>,
    on_begin: Rc<dyn Fn()>,
    on_draft: Rc<dyn Fn(Option<[f32; 4]>)>,
    on_commit: Rc<dyn Fn([f32; 4])>,
    on_end: Rc<dyn Fn()>,
    edge: FloatResizeEdge,
) -> View {
    let start_rect = signal(Option::<[f32; 4]>::None);
    let last_bounds: Rc<Cell<Option<[f32; 4]>>> = Rc::new(Cell::new(None));
    let drag_lock = stage_drag.handle();
    let grant_lock = drag_lock.clone();
    let release_lock = drag_lock.clone();
    let terminate_lock = drag_lock;
    let active_held = Rc::new(Cell::new(false));
    let grant_held = active_held.clone();
    let release_held = active_held.clone();
    let terminate_held = active_held.clone();
    let cleanup_end = on_end.clone();
    cleanup(move || {
        if active_held.replace(false) {
            cleanup_end();
        }
    });

    let grip = float_resize_grip();
    let head_h = pane_head_height();
    let base = match edge {
        FloatResizeEdge::Right => {
            view().absolute().top(px(head_h)).right(px(0.0)).bottom(px(grip)).w(px(grip)).cursor(Cursor::EwResize)
        }
        FloatResizeEdge::Bottom => {
            view().absolute().left(px(0.0)).right(px(grip)).bottom(px(0.0)).h(px(grip)).cursor(Cursor::NsResize)
        }
        FloatResizeEdge::BottomRight => {
            view().absolute().right(px(0.0)).bottom(px(0.0)).size(px(grip + 4.0)).cursor(Cursor::NwseResize)
        }
    };

    let grant_last = last_bounds.clone();
    let move_last = last_bounds.clone();
    let release_last = last_bounds.clone();
    let terminate_last = last_bounds;
    let move_draft = on_draft.clone();
    let release_draft = on_draft.clone();
    let terminate_draft = on_draft;
    let release_end = on_end.clone();
    let terminate_end = on_end;

    base.claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            if let Some(rect) = get_rect() {
                grant_lock.acquire();
                if !grant_held.replace(true) {
                    on_begin();
                }
                start_rect.set(Some(rect));
                grant_last.set(None);
            }
        })
        .on_responder_move(move |event: &ResponderEvent| {
            let Some([sx, sy, sw, sh]) = start_rect.get_untracked() else { return };
            let sz = room.get_untracked();
            let dw = event.gesture.delta.x.0 / sz.width.0.max(1.0);
            let dh = event.gesture.delta.y.0 / sz.height.0.max(1.0);
            let max_w = (1.0 - sx).max(FLOAT_MIN_SHARE);
            let max_h = (1.0 - sy).max(FLOAT_MIN_SHARE);
            let (nw, nh) = match edge {
                FloatResizeEdge::Right => ((sw + dw).clamp(FLOAT_MIN_SHARE, max_w), sh),
                FloatResizeEdge::Bottom => (sw, (sh + dh).clamp(FLOAT_MIN_SHARE, max_h)),
                FloatResizeEdge::BottomRight => {
                    ((sw + dw).clamp(FLOAT_MIN_SHARE, max_w), (sh + dh).clamp(FLOAT_MIN_SHARE, max_h))
                }
            };
            let next = [sx, sy, nw, nh];
            move_last.set(Some(next));
            move_draft(Some(next));
        })
        .on_responder_release(move |_: &ResponderEvent| {
            release_lock.release();
            let was_held = release_held.replace(false);
            if start_rect.get_untracked().is_none() {
                if was_held {
                    release_end();
                }
                return;
            }
            let final_bounds = release_last.take();
            batch(|| {
                start_rect.set(None);
                release_draft(None);
                if let Some(bounds) = final_bounds {
                    on_commit(bounds);
                }
                if was_held {
                    release_end();
                }
            });
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            terminate_lock.release();
            if terminate_held.replace(false) {
                terminate_end();
            }
            start_rect.set(None);
            terminate_last.set(None);
            terminate_draft(None);
        })
}

/// Normalized split divider geometry consumed by [`pane_split_divider`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PaneDividerGeometry {
    /// True for a vertical bar separating left/right panes (`ColResize`); false for a horizontal
    /// bar separating top/bottom panes (`RowResize`).
    pub horizontal_split: bool,
    pub within: [f32; 4],
    pub ratio: f32,
}

/// Shared draggable split divider with `8pt`/`20pt` grip, `2pt` ring hover/drag indicator pill,
/// live ratio preview, and double-click equalize (`0.5`).
#[allow(clippy::too_many_arguments)]
pub fn pane_split_divider(
    test_id: &'static str,
    room: Signal<Size<Points>>,
    stage_drag: StageDragLock,
    current: impl Fn() -> PaneDividerGeometry + Copy + 'static,
    clamp_range: (f32, f32),
    on_begin: Rc<dyn Fn()>,
    on_draft: Rc<dyn Fn(Option<f32>)>,
    on_commit: Rc<dyn Fn(f32)>,
    on_equalize: Rc<dyn Fn()>,
    on_end: Rc<dyn Fn()>,
) -> View {
    let drag_lock = stage_drag.handle();
    let grant_lock = drag_lock.clone();
    let release_lock = drag_lock.clone();
    let terminate_lock = drag_lock;
    let active_held = Rc::new(Cell::new(false));
    let grant_held = active_held.clone();
    let release_held = active_held.clone();
    let terminate_held = active_held.clone();

    let grip = divider_grip();
    let (width, height) = (move || room.get().width.0, move || room.get().height.0);
    let place = move || {
        let d = current();
        let [wx, wy, ww, wh] = d.within;
        if d.horizontal_split {
            ((wx + ww * d.ratio) * width() - grip / 2.0, wy * height(), grip, wh * height())
        } else {
            (wx * width(), (wy + wh * d.ratio) * height() - grip / 2.0, ww * width(), grip)
        }
    };
    let began = signal(Option::<PaneDividerGeometry>::None);
    let last_ratio = signal(Option::<f32>::None);
    let last_click_ms = Rc::new(Cell::new(0.0_f64));
    let moved_far = Rc::new(Cell::new(false));
    let dragging = move || began.with(Option::is_some);
    let is_horizontal = move || current().horizontal_split;

    let cleanup_draft = on_draft.clone();
    let cleanup_end = on_end.clone();
    cleanup(move || {
        if active_held.replace(false) {
            cleanup_end();
        }
        if untracked(|| began.try_get()).flatten().is_some() {
            cleanup_draft(None);
        }
    });

    let indicator = view()
        .rounded_full()
        .bg(|| theme().ring.opacity(0.75))
        .opacity(0.0)
        .transition_opacity()
        .duration(INSTANT)
        .ease_out()
        .group_hover(|s| s.opacity(1.0))
        .style_when(dragging, |s| s.opacity(1.0))
        .w(move || if is_horizontal() { Length::from(px(2.0)) } else { Length::from(relative(1.0)) })
        .h(move || if is_horizontal() { Length::from(relative(1.0)) } else { Length::from(px(2.0)) });

    let grant_moved_far = moved_far.clone();
    let move_moved_far = moved_far.clone();
    let release_moved_far = moved_far;
    let release_click_ms = last_click_ms;
    let move_draft = on_draft.clone();
    let release_draft = on_draft.clone();
    let terminate_draft = on_draft;
    let release_end = on_end.clone();
    let terminate_end = on_end;

    view()
        .group()
        .absolute()
        .z_index(PANE_Z_DIVIDER)
        .items_center()
        .justify_center()
        .left(move || px(place().0))
        .top(move || px(place().1))
        .w(move || px(place().2))
        .h(move || px(place().3))
        .style_with(move |s| if is_horizontal() { s.cursor(Cursor::ColResize) } else { s.cursor(Cursor::RowResize) })
        .test_id(test_id)
        .claim_touches(TouchClaim::on_start().ask(|request: &ClaimRequest| request.claim()))
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            grant_lock.acquire();
            if !grant_held.replace(true) {
                on_begin();
            }
            began.set(Some(untracked(current)));
            last_ratio.set(None);
            grant_moved_far.set(false);
        })
        .on_responder_move(move |event: &ResponderEvent| {
            let Some(start) = began.get_untracked() else { return };
            let moved = event.gesture.delta;
            if moved.x.0.hypot(moved.y.0) >= 3.0 {
                move_moved_far.set(true);
            }
            let (w, h) = untracked(|| (width(), height()));
            let share = if start.horizontal_split {
                moved.x.0 / (start.within[2] * w).max(1.0)
            } else {
                moved.y.0 / (start.within[3] * h).max(1.0)
            };
            let next = (start.ratio + share).clamp(clamp_range.0, clamp_range.1);
            let unchanged = last_ratio.get_untracked().is_some_and(|prev| (prev - next).abs() < 1e-4);
            if !unchanged {
                last_ratio.set(Some(next));
                move_draft(Some(next));
            }
        })
        .on_responder_release(move |_: &ResponderEvent| {
            release_lock.release();
            let was_held = release_held.replace(false);
            let Some(_) = began.get_untracked() else {
                if was_held {
                    release_end();
                }
                return;
            };
            let final_ratio = last_ratio.get_untracked();
            batch(|| {
                began.set(None);
                last_ratio.set(None);
                release_draft(None);
                if !release_moved_far.get() {
                    let now = unix_ms();
                    if now - release_click_ms.get() <= DOUBLE_CLICK_MS {
                        release_click_ms.set(0.0);
                        on_equalize();
                    } else {
                        release_click_ms.set(now);
                    }
                } else if let Some(ratio) = final_ratio {
                    on_commit(ratio);
                }
                if was_held {
                    release_end();
                }
            });
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            terminate_lock.release();
            if terminate_held.replace(false) {
                terminate_end();
            }
            batch(|| {
                began.set(None);
                last_ratio.set(None);
                terminate_draft(None);
            });
        })
        .child(indicator)
}
