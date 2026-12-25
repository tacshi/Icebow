//! Reusable Rex-mobile-inspired terminal tab UX primitives:
//! - Floating frosted bottom tab dock (`[ >_  >_  >_ ]  [+]`, collapsing to `[+]` on a single tab)
//!   built on `nsh_base::tabs()` with its native spring-sliding pill indicator.
//! - Transient top-right spatial minimap HUD showing tabs (and split panes within a tab) during
//!   switching, adding, closing, or swiping, then auto-fading cleanly out of the way.
//! - Subtle stacked-cards terminal icon badge for mobile headers when multiple tabs are open.
//! - Pure swipe-paging physics helpers (edge rubber-banding, neighbor resolution, live HUD target).

use crate::ui::room;
use std::time::Duration;

use nsh_base::{tab, tabs, theme};
use nsh_core::{geometry::Axis, prelude::*};

use crate::ui::{
    button::{focus_ring, frosted, frosted_interactive},
    icons::{Icon, icon, icon_of},
    motion,
    tokens::{self, Ink},
};

const MINIMAP_IDLE_MS: u64 = 1200;
const MINIMAP_SETTLE_MS: u64 = 900;
const EDGE_PULL: [f32; 6] = [0.0, 30.0, 75.0, 150.0, 300.0, 600.0];
const EDGE_STRETCH: [f32; 6] = [0.0, 12.3, 22.2, 30.3, 37.2, 41.9];
const EDGE_PULL_NEG: [f32; 6] = [-600.0, -300.0, -150.0, -75.0, -30.0, 0.0];
const EDGE_STRETCH_NEG: [f32; 6] = [-41.9, -37.2, -30.3, -22.2, -12.3, 0.0];
pub const PAGER_EDGE_CLAMP: f32 = 600.0;
/// Inter-page gutter (pt) separating adjacent terminal panes/windows as they glide side by side
/// during a horizontal swipe, keeping page boundaries crisp on both rounded tablet cards and
/// full-bleed phone terminals.
pub const PAGER_PAGE_GAP: f32 = 12.0;

/// Horizontal distance (pt) from one page's origin to its immediate neighbor in a swipe pager.
pub fn pager_page_stride(width: f32) -> f32 {
    width.max(0.0) + PAGER_PAGE_GAP
}

/// GPU-bound horizontal translation for a swipe pager: tracks finger travel 1:1 when dragging
/// toward an adjacent tab (`has_prev` / `has_next` == 1.0) and applies UIKit-like rubber-band
/// resistance when dragging past the first or last tab (`0.0`).
pub fn pager_edge_translate_x(
    drag_x: &AnimatedValue,
    has_prev: &AnimatedValue,
    has_next: &AnimatedValue,
) -> AnimatedNode {
    let clamp = Interpolation {
        extrapolate_left: Extrapolate::Clamp,
        extrapolate_right: Extrapolate::Clamp,
        easing: Easing::Linear,
    };
    let pos_raw = drag_x.interpolate_with(&[0.0, 10_000.0], AnimationOutput::Numbers(vec![0.0, 10_000.0]), clamp);
    let pos_rubber = drag_x.interpolate_with(&EDGE_PULL, AnimationOutput::Numbers(EDGE_STRETCH.to_vec()), clamp);
    let neg_raw = drag_x.interpolate_with(&[-10_000.0, 0.0], AnimationOutput::Numbers(vec![-10_000.0, 0.0]), clamp);
    let neg_rubber =
        drag_x.interpolate_with(&EDGE_PULL_NEG, AnimationOutput::Numbers(EDGE_STRETCH_NEG.to_vec()), clamp);
    let no_prev = has_prev.interpolate(&[0.0, 1.0], &[1.0, 0.0]);
    let no_next = has_next.interpolate(&[0.0, 1.0], &[1.0, 0.0]);
    pos_raw.mul(has_prev).add(&pos_rubber.mul(&no_prev)).add(&neg_raw.mul(has_next)).add(&neg_rubber.mul(&no_next))
}

struct DockMetrics {
    height: f32,
    item_width: f32,
    pill_inset: f32,
    icon_size: f32,
    add_icon_size: f32,
    dot_size: f32,
    dot_top: f32,
    dot_right: f32,
    dock_gap: f32,
    pad_top: f32,
    add_slop: f32,
    tab_v_slop: f32,
}

fn dock_metrics() -> DockMetrics {
    let target = room::touch_target();
    if room::panes() {
        // On tablets (iPad), match the 52pt sidebar glass capsule (`target + 8.0`: 52pt on iOS,
        // 56dp on Android) with wide 60pt+ tab targets so every tab and `+` feels effortless to tap.
        let height = target + 8.0;
        let pill_inset = 4.0;
        DockMetrics {
            height,
            item_width: height + 8.0,
            pill_inset,
            icon_size: 18.0,
            add_icon_size: 19.0,
            dot_size: 7.0,
            dot_top: pill_inset + 6.0,
            dot_right: 10.0,
            dock_gap: 10.0,
            pad_top: 6.0,
            add_slop: 0.0,
            tab_v_slop: 0.0,
        }
    } else {
        // On phones, stay visibly trimmer than the 44pt key bar below (~34pt on iOS, ~38dp on
        // Android) while keeping clear tab spacing and hit slop to the full platform touch target.
        let height = (target - 10.0).max(34.0);
        let pill_inset = 2.5;
        let slop = ((target - height) / 2.0).max(0.0);
        DockMetrics {
            height,
            item_width: height + 4.0,
            pill_inset,
            icon_size: 14.5,
            add_icon_size: 15.0,
            dot_size: 5.5,
            dot_top: pill_inset + 4.0,
            dot_right: 6.5,
            dock_gap: 6.0,
            pad_top: 3.0,
            add_slop: slop,
            tab_v_slop: slop,
        }
    }
}

/// Proportional pane rectangle inside one tab of the spatial minimap HUD.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TerminalMiniPane {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub focused: bool,
    pub floating: bool,
}

/// One tab represented in the floating bottom dock and transient spatial minimap HUD.
#[derive(Debug, Clone, PartialEq)]
pub struct TerminalDockTab {
    pub key: SharedString,
    pub title: SharedString,
    pub icon: Icon,
    pub status_dot: Option<AdaptiveColor>,
    pub pinned: bool,
    pub panes: usize,
    pub split_rects: Vec<TerminalMiniPane>,
    pub test_id: Option<SharedString>,
}

/// Debounced visibility controller for the transient top-right spatial minimap HUD.
///
/// Repeated tab switches or continuous drags keep the HUD stably visible without flickering; once
/// interaction settles, it fades cleanly out of the way.
#[derive(Clone, Copy)]
pub struct MinimapPulse {
    shown: Signal<bool>,
    dragging: Signal<bool>,
    generation: Stored<u64>,
    alive: Stored<bool>,
}

impl MinimapPulse {
    pub fn new() -> Self {
        let alive = stored(true);
        cleanup(move || {
            let _ = alive.try_with(|a| *a = false);
        });
        Self { shown: signal(false), dragging: signal(false), generation: stored(0_u64), alive }
    }

    /// Shows the HUD immediately and restarts its idle fade timer.
    pub fn pulse(&self) {
        self.pulse_for(MINIMAP_IDLE_MS);
    }

    fn pulse_for(&self, ms: u64) {
        let token = self.generation.with(|g| {
            *g = g.wrapping_add(1);
            *g
        });
        self.shown.set(true);
        let shown = self.shown;
        let dragging = self.dragging;
        let generation = self.generation;
        let alive = self.alive;
        set_timeout(Duration::from_millis(ms), move || {
            let still_alive = alive.try_with(|a| *a).unwrap_or(false);
            let same_gen = generation.try_with(|g| *g == token).unwrap_or(false);
            if still_alive && same_gen && !dragging.get_untracked() {
                let _ = shown.try_set(false);
            }
        });
    }

    /// Pins the HUD open while a horizontal swipe is in progress, then lets it settle and fade.
    pub fn set_dragging(&self, active: bool) {
        self.dragging.set(active);
        if active {
            self.generation.with(|g| *g = g.wrapping_add(1));
            self.shown.set(true);
        } else {
            self.pulse_for(MINIMAP_SETTLE_MS);
        }
    }

    pub fn is_visible(&self) -> bool {
        self.dragging.get() || self.shown.get()
    }
}

impl Default for MinimapPulse {
    fn default() -> Self {
        Self::new()
    }
}

/// Compact terminal icon badge for mobile headers: shows two subtle stacked-card edges peeking
/// above the icon when more than one tab is open.
pub fn terminal_stack_icon(
    glyph: impl Fn() -> Icon + Copy + 'static,
    count: impl Fn() -> usize + Copy + 'static,
) -> View {
    let stacked = move || count() > 1;
    view()
        .w(px(24.0))
        .h(px(24.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .child(when(stacked, || {
            view()
                .items_center()
                .gap(px(1.5))
                .mb(px(1.5))
                .accessibility_elements_hidden(true)
                .child(view().w(px(12.0)).h(px(1.5)).rounded_full().bg(|| theme().muted_foreground.opacity(0.32)))
                .child(view().w(px(16.0)).h(px(1.5)).rounded_full().bg(|| theme().muted_foreground.opacity(0.55)))
        }))
        .child(
            view()
                .w(px(22.0))
                .h(move || px(if stacked() { 17.0 } else { 22.0 }))
                .items_center()
                .justify_center()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(crate::ui::paint::MUTED)
                .text_color(crate::ui::paint::FOREGROUND)
                .child(icon_of(glyph, 12.5)),
        )
}

/// Floating frosted bottom tab dock inspired by Rex mobile:
/// - With 1 tab: renders a single centered circular frosted `+` button.
/// - With 2+ tabs: renders a frosted pill capsule (`[ >_  >_  >_ ]`) backed by `nsh_base::tabs()`'s
///   native spring-sliding selection highlight, beside the circular frosted `+` button.
#[allow(clippy::too_many_arguments)]
pub fn terminal_tab_dock(
    items: impl Fn() -> Vec<TerminalDockTab> + Copy + 'static,
    active: impl Fn() -> usize + Copy + 'static,
    adding: impl Fn() -> bool + Copy + 'static,
    list_label: &'static str,
    add_label: &'static str,
    add_test_id: &'static str,
    on_select: impl Fn(usize) + Copy + 'static,
    on_active_press: impl Fn(usize) + Copy + 'static,
    on_add: impl Fn() + Copy + 'static,
) -> View {
    terminal_tab_dock_inner(
        items,
        active,
        adding,
        list_label,
        add_label,
        add_test_id,
        on_select,
        on_active_press,
        on_add,
        true,
    )
}

/// Frosted tab switcher pill without a trailing `+` button, used on multi-pane tablet layouts
/// where the add action lives in the pane header so the bottom edge stays uncluttered.
pub fn terminal_tab_switcher(
    items: impl Fn() -> Vec<TerminalDockTab> + Copy + 'static,
    active: impl Fn() -> usize + Copy + 'static,
    list_label: &'static str,
    on_select: impl Fn(usize) + Copy + 'static,
    on_active_press: impl Fn(usize) + Copy + 'static,
) -> View {
    terminal_tab_dock_inner(items, active, || false, list_label, "", "", on_select, on_active_press, || {}, false)
}

#[allow(clippy::too_many_arguments)]
fn terminal_tab_dock_inner(
    items: impl Fn() -> Vec<TerminalDockTab> + Copy + 'static,
    active: impl Fn() -> usize + Copy + 'static,
    adding: impl Fn() -> bool + Copy + 'static,
    list_label: &'static str,
    add_label: &'static str,
    add_test_id: &'static str,
    on_select: impl Fn(usize) + Copy + 'static,
    on_active_press: impl Fn(usize) + Copy + 'static,
    on_add: impl Fn() + Copy + 'static,
    show_add: bool,
) -> View {
    let metrics = dock_metrics();
    let scale = motion::press_scale(true);

    let multiple = computed(move || items().len() > 1);
    let was_multiple = std::cell::Cell::new(untracked(|| multiple.get()));
    effect(move || {
        let now = multiple.get();
        if was_multiple.replace(now) != now {
            motion::glides();
        }
    });

    let tab_pill = when(multiple, move || {
        let segments = each(
            move || items().into_iter().enumerate().collect::<Vec<_>>(),
            |(_, item): &(usize, TerminalDockTab)| item.key.clone(),
            move |entry, _| {
                let at = move || entry.with(|(idx, _)| *idx);
                let selected = move || active() == at();
                let glyph = move || entry.with(|(_, item)| item.icon);
                let title = move || entry.with(|(_, item)| item.title.clone());
                let dot = move || entry.with(|(_, item)| item.status_dot);
                let test_id = entry.with_untracked(|(_, item)| item.test_id.clone());

                let item_tab = tab()
                    .selected(selected)
                    .accessibility_label(move || Some(title()))
                    .on_press(move || {
                        let idx = untracked(at);
                        if untracked(selected) {
                            on_active_press(idx);
                        } else {
                            on_select(idx);
                        }
                    })
                    .relative()
                    .w(px(metrics.item_width))
                    .h(px(metrics.height))
                    .hit_slop(EdgeInsets {
                        top: px(metrics.tab_v_slop),
                        right: px(0.0),
                        bottom: px(metrics.tab_v_slop),
                        left: px(0.0),
                    })
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .transition_all()
                    .duration(motion::INSTANT)
                    .ease_out()
                    .text_color(move || if selected() { theme().foreground } else { theme().muted_foreground })
                    .hover(move |s| if selected() { s } else { s.text_color(crate::ui::paint::FOREGROUND) })
                    .active(move |s| s.scale(scale))
                    .focus_visible(focus_ring)
                    .child(icon_of(glyph, metrics.icon_size))
                    .child(when(
                        move || dot().is_some(),
                        move || {
                            view()
                                .absolute()
                                .top(px(metrics.dot_top))
                                .right(px(metrics.dot_right))
                                .size(px(metrics.dot_size))
                                .rounded_full()
                                .pointer_events(PointerEvents::None)
                                .bg(move || dot().unwrap_or_else(|| theme().primary))
                        },
                    ));
                if let Some(id) = test_id { item_tab.test_id(&id) } else { item_tab }
            },
        );

        let pill_inset = metrics.pill_inset;
        let list = tabs()
            .orientation(Some(Axis::Horizontal))
            .accessibility_label(crate::i18n::tr_or_literal(list_label))
            .indicator_style(move |s| {
                s.top(px(pill_inset))
                    .bottom(px(pill_inset))
                    .rounded_full()
                    .bg(|| tokens::ink(Ink::SegmentActive))
                    .shadow_sm()
            })
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(metrics.height))
            .child(segments);

        // Disable horizontal bouncing so a short 2-3 tab pill never steals a slightly sloppy tap
        // on touch screens, while still scrolling cleanly when many tabs exceed the available width.
        let rail = scroll()
            .horizontal()
            .bounces(false)
            .scrollbar(false)
            .fading_edge_length(|| nsh_core::FadingEdge::both(px(14.0)))
            .keyboard_taps(KeyboardTaps::Always)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .h(px(metrics.height))
            .label(crate::i18n::tr_or_literal(list_label))
            .child(list);

        frosted_interactive(
            view()
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .h(px(metrics.height))
                .px(px(pill_inset))
                .overflow_hidden()
                .rounded_full()
                .test_id("terminal-tab-pill")
                .child(rail),
        )
    });

    let add_circle = show_add.then(|| {
        let add_trigger = nsh_base::button()
            .size(px(metrics.height))
            .hit_slop(EdgeInsets::all(px(metrics.add_slop)))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded_full()
            .text_color(crate::ui::paint::FOREGROUND)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .active(move |s| s.bg(crate::ui::paint::MUTED).scale(scale))
            .focus_visible(focus_ring)
            .disabled(adding)
            .disabled_style(|s| s.opacity(0.45))
            .accessibility_label(crate::i18n::tr_or_literal(add_label))
            .test_id(add_test_id)
            .on_press(on_add)
            .child(icon(Icon::Plus, metrics.add_icon_size));
        frosted_interactive(
            view()
                .size(px(metrics.height))
                .hit_slop(EdgeInsets::all(px(metrics.add_slop)))
                .flex_shrink_0()
                .rounded_full()
                .child(add_trigger),
        )
    });

    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(metrics.dock_gap))
        .px_3()
        .pt(px(metrics.pad_top))
        .pb(move || px(if keyboard_height().0 > 0.0 { 4.0 } else { 8.0 }))
        .bg(crate::ui::paint::BACKGROUND)
        .test_id("terminal-tab-dock")
        .child(tab_pill)
        .child(add_circle)
}

/// Transient top-right spatial minimap HUD showing every tab as a proportional rounded tile (and
/// subdividing split tabs into miniature panes), lighting up the active or swipe-previewed tab.
pub fn terminal_minimap_hud(
    items: impl Fn() -> Vec<TerminalDockTab> + Copy + 'static,
    highlighted: impl Fn() -> usize + Copy + 'static,
    visible: impl Fn() -> bool + Copy + 'static,
) -> View {
    terminal_minimap_hud_at(items, highlighted, visible, || 10.0, 10.0)
}

/// Variant of [`terminal_minimap_hud`] with configurable top/right offsets so callers with a pane
/// header or top-right action cluster can anchor the HUD cleanly beneath those controls without
/// overlap or vertical jumps across tabs.
pub fn terminal_minimap_hud_at(
    items: impl Fn() -> Vec<TerminalDockTab> + Copy + 'static,
    highlighted: impl Fn() -> usize + Copy + 'static,
    visible: impl Fn() -> bool + Copy + 'static,
    top_offset: impl Fn() -> f32 + Copy + 'static,
    right_offset: f32,
) -> View {
    let want = computed(move || items().len() > 1 && visible());
    let hud_motion = motion();
    let mounted = signal(false);

    effect(move || {
        let show = want.get();
        untracked(|| {
            if show {
                if reduce_motion() {
                    hud_motion.value(MotionChannel::Opacity).set(1.0);
                    hud_motion.value(MotionChannel::Scale).set(1.0);
                    mounted.set(true);
                    return;
                }
                if !mounted.get() {
                    let enter = motion::minimap_enters();
                    for (channel, start) in enter.start_values() {
                        hud_motion.value(channel).set(start);
                    }
                    mounted.set(true);
                    let _ = hud_motion.play(enter);
                } else {
                    let _ = hud_motion.play(motion::minimap_enters());
                }
            } else if mounted.get() {
                if reduce_motion() {
                    mounted.set(false);
                    return;
                }
                let done = hud_motion.play(motion::minimap_leaves());
                drop(spawn(async move {
                    if done.await && !want.get_untracked() {
                        let _ = mounted.try_set(false);
                    }
                }));
            }
        });
    });

    let tile_width = move || match items().len() {
        0..=3 => 22.0,
        4..=5 => 16.0,
        _ => 12.0,
    };
    const TILE_H: f32 = 30.0;

    let tiles = each(
        move || items().into_iter().enumerate().collect::<Vec<_>>(),
        |(_, item): &(usize, TerminalDockTab)| item.key.clone(),
        move |entry, _| {
            let at = move || entry.with(|(idx, _)| *idx);
            let is_active = move || highlighted() == at();
            let has_splits = move || entry.with(|(_, item)| item.split_rects.len() > 1);
            let tile_test_id = entry.with_untracked(|(_, item)| format!("terminal-minimap-tile-{}", item.key));

            view()
                .relative()
                .test_id(&tile_test_id)
                .w(move || px(tile_width()))
                .h(px(TILE_H))
                .rounded(px(4.0))
                .overflow_hidden()
                .transition_colors()
                .duration(motion::INSTANT)
                .ease_out()
                .style_when(move || !has_splits() && is_active(), |s| s.bg(crate::ui::paint::LIVE))
                .style_when(
                    move || !has_splits() && !is_active(),
                    |s| s.bg(crate::ui::paint::MUTED).border_1().border_color(|| theme().border.opacity(0.6)),
                )
                .child(when(has_splits, move || {
                    dynamic(move || {
                        let mut rects = entry.with(|(_, item)| item.split_rects.clone());
                        // Draw tiled panes first, floating windows above tiled panes, and always
                        // lift the selected/focused pane on top so it is never obscured.
                        rects.sort_by_key(minimap_pane_paint_order);
                        let w = tile_width();
                        let active_tab = is_active();
                        view()
                            .absolute()
                            .inset(px(0.0))
                            .children(rects.into_iter().map(move |pane| {
                                let gap = 1.0_f32;
                                let px_x = pane.x * w + gap * 0.5;
                                let px_y = pane.y * TILE_H + gap * 0.5;
                                let px_w = (pane.w * w - gap).max(2.0);
                                let px_h = (pane.h * TILE_H - gap).max(2.0);
                                let focused = pane.focused;
                                let floating = pane.floating;
                                let z = if focused {
                                    3
                                } else if floating {
                                    2
                                } else {
                                    1
                                };
                                view()
                                    .absolute()
                                    .left(px(px_x))
                                    .top(px(px_y))
                                    .w(px(px_w))
                                    .h(px(px_h))
                                    .z_index(z)
                                    .rounded(px(2.0))
                                    .when(floating || focused, |v| {
                                        v.border(px(0.75)).border_color(move || {
                                            if active_tab && focused {
                                                theme().background.opacity(0.85)
                                            } else if floating {
                                                theme().foreground.opacity(0.42)
                                            } else {
                                                theme().border.opacity(0.5)
                                            }
                                        })
                                    })
                                    .bg(move || match (active_tab, focused, floating) {
                                        (true, true, _) => tokens::ink(Ink::Live),
                                        (true, false, true) => theme().card,
                                        (true, false, false) => tokens::ink(Ink::Live).opacity(0.40),
                                        (false, _, true) => theme().card,
                                        (false, _, false) => theme().muted,
                                    })
                            }))
                            .into_element()
                    })
                }))
        },
    );

    let card = frosted(
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .p_1p5()
            .rounded(crate::ui::paint::CORNER_MD)
            .test_id("terminal-minimap-hud")
            .child(tiles),
    );

    view()
        .absolute()
        .top(move || px(top_offset()))
        .right(px(right_offset))
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .style_when(move || !mounted.get(), |s| s.hidden())
        .bind_motion(&hud_motion)
        .child(card)
}

fn minimap_pane_paint_order(pane: &TerminalMiniPane) -> (bool, bool) {
    (pane.focused, pane.floating)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[test]
    fn dock_shows_only_add_button_for_one_tab_and_expands_into_pill_and_minimap_for_multiple_tabs() -> Result<(), String>
    {
        #[component]
        fn DockBench() -> impl IntoElement {
            let count = signal(1_usize);
            let active = signal(0_usize);
            let minimap = MinimapPulse::new();
            let tabs = computed(move || {
                (0..count.get())
                    .map(|i| TerminalDockTab {
                        key: SharedString::from(format!("t-{i}")),
                        title: SharedString::from(format!("Shell {}", i + 1)),
                        icon: Icon::Terminal,
                        status_dot: None,
                        pinned: false,
                        panes: 1,
                        split_rects: Vec::new(),
                        test_id: Some(SharedString::from(format!("dock-tab-{i}"))),
                    })
                    .collect::<Vec<_>>()
            });
            view()
                .flex_1()
                .relative()
                .child(terminal_minimap_hud(move || tabs.get(), move || active.get(), move || minimap.is_visible()))
                .child(terminal_tab_dock(
                    move || tabs.get(),
                    move || active.get(),
                    || false,
                    "Shells",
                    "New shell",
                    "terminal-tab-add",
                    move |idx| {
                        active.set(idx);
                        minimap.pulse();
                    },
                    move |_| minimap.pulse(),
                    move || {
                        let next = count.get_untracked();
                        count.set(next + 1);
                        active.set(next);
                        minimap.pulse();
                    },
                ))
        }

        let mut config = EngineConfig::new(Root::of::<DockBench>());
        config.viewport = Size::new(Points(390.0), Points(640.0));
        config.environment.os = Os::Ios;
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:terminal-tab-add")?;

        // Single tab: only the floating `+` button is shown, no tab pill or minimap HUD.
        assert_eq!(app.screen().count("id:terminal-tab-pill")?, 0, "single tab hides the pill");
        assert_eq!(app.screen().count("id:terminal-minimap-hud")?, 0, "single tab hides the minimap");

        // Adding a second tab reveals the pill capsule (`[ >_ >_ ]`) and flashes the top-right minimap HUD.
        app.press("id:terminal-tab-add")?;
        app.wait_for("id:terminal-tab-pill")?;
        app.wait_for("id:dock-tab-0")?;
        app.wait_for("id:dock-tab-1")?;
        app.wait_for("id:terminal-minimap-hud")?;

        // Tapping tab 0 switches cleanly and keeps the dock inside the 390pt viewport.
        app.press("id:dock-tab-0")?;
        let pill = app.screen().layout("id:terminal-tab-pill")?.ok_or("missing pill")?.bounds;
        let tab0 = app.screen().layout("id:dock-tab-0")?.ok_or("missing tab 0")?.bounds;
        let tab1 = app.screen().layout("id:dock-tab-1")?.ok_or("missing tab 1")?.bounds;
        let add = app.screen().layout("id:terminal-tab-add")?.ok_or("missing add")?.bounds;
        assert!(pill.origin.x.0 >= 0.0 && add.origin.x.0 + add.size.width.0 <= 390.5);
        assert!(pill.origin.x.0 + pill.size.width.0 < add.origin.x.0, "pill and + stay cleanly separated");
        assert!(
            (tab0.size.width.0 - 38.0).abs() < 0.5 && (tab0.size.height.0 - 34.0).abs() < 0.5,
            "phone tab stays compact and tappable: {tab0:?}"
        );
        assert!(tab1.origin.x.0 - (tab0.origin.x.0 + tab0.size.width.0) >= 3.5, "tabs keep clear separation");
        assert!(
            (add.size.width.0 - 34.0).abs() < 0.5 && (add.size.height.0 - 34.0).abs() < 0.5,
            "phone + stays compact with 44pt hit slop: {add:?}"
        );
        Ok(())
    }

    #[test]
    fn tablet_and_overflow_dock_targets_are_large_unclipped_and_clamped() -> Result<(), String> {
        #[component]
        fn WideDockBench() -> impl IntoElement {
            let count = signal(2_usize);
            let active = signal(1_usize);
            let tabs = computed(move || {
                (0..count.get())
                    .map(|i| TerminalDockTab {
                        key: SharedString::from(format!("p-{i}")),
                        title: SharedString::from(format!("Pane {}", i + 1)),
                        icon: Icon::Terminal,
                        status_dot: None,
                        pinned: false,
                        panes: 1,
                        split_rects: Vec::new(),
                        test_id: Some(SharedString::from(format!("wide-tab-{i}"))),
                    })
                    .collect::<Vec<_>>()
            });
            view().flex_1().child(view().flex_1()).child(terminal_tab_dock(
                move || tabs.get(),
                move || active.get(),
                || false,
                "Session panes",
                "New pane",
                "wide-tab-add",
                move |idx| active.set(idx),
                |_| {},
                move || {
                    let next = count.get_untracked();
                    count.set(next + 1);
                    active.set(next);
                },
            ))
        }

        // iPad Pro 13" landscape (room::panes() == true): matches the 52pt sidebar glass capsule.
        let mut config = EngineConfig::new(Root::of::<WideDockBench>());
        config.viewport = Size::new(Points(1376.0), Points(1032.0));
        config.environment.os = Os::Ios;
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:wide-tab-0")?;
        app.wait_for("id:wide-tab-1")?;

        let pill = app.screen().layout("id:terminal-tab-pill")?.ok_or("missing pill")?.bounds;
        let tab0 = app.screen().layout("id:wide-tab-0")?.ok_or("missing tab 0")?.bounds;
        let tab1 = app.screen().layout("id:wide-tab-1")?.ok_or("missing tab 1")?.bounds;
        let add = app.screen().layout("id:wide-tab-add")?.ok_or("missing add")?.bounds;
        let dock = app.screen().layout("id:terminal-tab-dock")?.ok_or("missing dock")?.bounds;

        assert!(
            (tab0.size.width.0 - 60.0).abs() < 0.5 && (tab0.size.height.0 - 52.0).abs() < 0.5,
            "iPad tab target matches 52pt glass capsule with generous touch width: {tab0:?}"
        );
        assert!(tab1.origin.x.0 - (tab0.origin.x.0 + tab0.size.width.0) >= 3.5, "iPad tabs too cramped");
        assert!((pill.size.height.0 - 52.0).abs() < 0.5, "iPad pill matches 52pt glass capsule: {pill:?}");
        assert!(
            (add.size.width.0 - 52.0).abs() < 0.5 && (add.size.height.0 - 52.0).abs() < 0.5,
            "iPad + matches 52pt glass capsule: {add:?}"
        );
        assert!(
            (dock.origin.y.0 + dock.size.height.0) - (pill.origin.y.0 + pill.size.height.0) >= 7.5,
            "iPad dock keeps 8pt bottom clearance above safe area: dock={dock:?} pill={pill:?}"
        );

        // Switching panes via tap works cleanly.
        app.press("id:wide-tab-0")?;

        // Adding many panes on a narrow phone clamps the pill cleanly inside the viewport.
        let mut phone_cfg = EngineConfig::new(Root::of::<WideDockBench>());
        phone_cfg.viewport = Size::new(Points(390.0), Points(640.0));
        phone_cfg.environment.os = Os::Android;
        let mut phone = Headless::start(phone_cfg).map_err(|e| e.to_string())?;
        phone.wait_for("id:wide-tab-add")?;
        for _ in 0..10 {
            phone.press("id:wide-tab-add")?;
        }
        let pill = phone.screen().layout("id:terminal-tab-pill")?.ok_or("missing pill")?.bounds;
        let tab0 = phone.screen().layout("id:wide-tab-0")?.ok_or("missing tab 0")?.bounds;
        let add = phone.screen().layout("id:wide-tab-add")?.ok_or("missing add")?.bounds;
        assert!(
            (tab0.size.width.0 - 42.0).abs() < 0.5 && (tab0.size.height.0 - 38.0).abs() < 0.5,
            "Android tab stays compact and tappable: {tab0:?}"
        );
        assert!(
            (add.size.width.0 - 38.0).abs() < 0.5 && (add.size.height.0 - 38.0).abs() < 0.5,
            "Android + stays compact with 48dp hit slop: {add:?}"
        );
        assert!(
            pill.origin.x.0 >= 0.0 && add.origin.x.0 + add.size.width.0 <= 390.5,
            "12-tab dock overflows 390pt viewport: pill={pill:?} add={add:?}"
        );
        assert!(pill.origin.x.0 + pill.size.width.0 < add.origin.x.0, "pill and + stay separated on overflow");
        Ok(())
    }

    #[test]
    fn tab_switcher_renders_pill_without_trailing_add_button() -> Result<(), Box<dyn std::error::Error>> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn SwitcherBench() -> impl IntoElement {
            let active = signal(0_usize);
            let tabs = computed(|| {
                vec![
                    TerminalDockTab {
                        key: "a".into(),
                        title: "shell 1".into(),
                        icon: Icon::Terminal,
                        status_dot: None,
                        pinned: false,
                        panes: 1,
                        split_rects: Vec::new(),
                        test_id: Some("dock-tab-a".into()),
                    },
                    TerminalDockTab {
                        key: "b".into(),
                        title: "shell 2".into(),
                        icon: Icon::Terminal,
                        status_dot: None,
                        pinned: false,
                        panes: 1,
                        split_rects: Vec::new(),
                        test_id: Some("dock-tab-b".into()),
                    },
                ]
            });
            view().flex_1().child(view().flex_1()).child(terminal_tab_switcher(
                move || tabs.get(),
                move || active.get(),
                "Shells",
                move |idx| active.set(idx),
                |_| {},
            ))
        }

        let mut config = EngineConfig::new(Root::of::<SwitcherBench>());
        config.viewport = Size::new(Points(1376.0), Points(1032.0));
        config.environment.os = Os::Ios;
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:terminal-tab-pill")?;
        assert!(app.screen().layout("id:terminal-tab-dock")?.is_some());
        assert!(app.screen().layout("id:dock-tab-a")?.is_some());
        assert!(app.screen().layout("id:dock-tab-b")?.is_some());
        assert!(app.screen().layout("id:terminal-tab-add")?.is_none());
        assert!(app.screen().layout("id:rex-pane-add")?.is_none());
        app.press("id:dock-tab-b")?;
        Ok(())
    }

    #[test]
    fn minimap_orders_floating_over_tiled_and_keeps_selected_on_top() -> Result<(), String> {
        let tiled_bg = TerminalMiniPane { x: 0.0, y: 0.0, w: 0.5, h: 1.0, focused: false, floating: false };
        let tiled_focus = TerminalMiniPane { x: 0.5, y: 0.0, w: 0.5, h: 1.0, focused: true, floating: false };
        let float_bg = TerminalMiniPane { x: 0.2, y: 0.2, w: 0.6, h: 0.6, focused: false, floating: true };
        let mut panes = [float_bg, tiled_focus, tiled_bg];
        panes.sort_by_key(minimap_pane_paint_order);
        assert_eq!(panes, [tiled_bg, float_bg, tiled_focus]);

        #[component]
        fn FloatingMinimapBench() -> impl IntoElement {
            let tabs = computed(|| {
                vec![
                    TerminalDockTab {
                        key: "t0".into(),
                        title: "split".into(),
                        icon: Icon::Terminal,
                        status_dot: None,
                        pinned: false,
                        panes: 3,
                        split_rects: vec![
                            TerminalMiniPane { x: 0.0, y: 0.0, w: 0.5, h: 1.0, focused: true, floating: false },
                            TerminalMiniPane { x: 0.5, y: 0.0, w: 0.5, h: 1.0, focused: false, floating: false },
                            TerminalMiniPane { x: 0.2, y: 0.2, w: 0.6, h: 0.6, focused: false, floating: true },
                        ],
                        test_id: Some("mm-tab-0".into()),
                    },
                    TerminalDockTab {
                        key: "t1".into(),
                        title: "shell".into(),
                        icon: Icon::Terminal,
                        status_dot: None,
                        pinned: false,
                        panes: 1,
                        split_rects: Vec::new(),
                        test_id: Some("mm-tab-1".into()),
                    },
                ]
            });
            view().flex_1().relative().child(terminal_minimap_hud(move || tabs.get(), || 0, || true))
        }

        let mut config = EngineConfig::new(Root::of::<FloatingMinimapBench>());
        config.viewport = Size::new(Points(600.0), Points(400.0));
        config.environment.os = Os::Ios;
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:terminal-minimap-hud")?;
        Ok(())
    }
}
