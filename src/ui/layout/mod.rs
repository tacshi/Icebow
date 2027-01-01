use crate::i18n::Tr;
use crate::i18n::{tr, tr_args};
use crate::ui::room;
use std::time::Duration;

use nsh_base::{ButtonElement, Input, input, nav_page, nav_stack, tab, tabs, theme, title_bar};
use nsh_core::{
    FadingEdge, LayoutAnimation, LayoutCurve, LayoutTransition, ModalPresentation, ScrollbarSetting, StatusBarSetting,
    StatusBarStyle,
    element::{IntoChild, Orientation, desktop::current_window},
    geometry::Axis,
    prelude::*,
};

use super::{
    button::{
        NavFocusable, focus_ring, hint_on, icon_button, icon_button_of, small_icon_button, small_icon_button_sized,
    },
    icons::{Icon, icon, icon_of},
    motion,
    status::{self, Tone},
    text::{STRONG, Type, heading, label},
    tokens::{self, Ink},
};
use crate::keybindings::NavZone;

/// How high what stays at the bottom last was, for the frame that takes over as a display folds or
/// a window crosses a breakpoint: its pages keep that room until it has measured its own.
#[derive(Clone, Copy)]
struct LastRoom(Stored<f32>);

pub fn for_form<E: IntoElement>(build: impl Fn() -> E + 'static) -> impl IntoElement {
    let form = computed(|| (room::panes(), room::fingers()));
    let built = std::cell::Cell::new(false);
    provide_context(LastRoom(stored(0.0)));
    dynamic(move || {
        let _form = form.get();
        if built.replace(true) && !untracked(reduce_motion) {
            let arrives = LayoutTransition::new(LayoutCurve::EaseOut, motion::INSTANT);
            animate_layout(LayoutAnimation { create: Some(arrives), update: None, delete: None });
        }
        untracked(&build)
    })
}

pub fn panes() -> bool {
    room::panes()
}

/// What stays at the bottom over the pages (the Line): its height, and the
/// pages it lies over, the newest on top.
#[derive(Clone, Copy)]
struct Underneath {
    room: Signal<f32>,
    pages: Signal<Vec<hinge::Page>>,
    kept: Stored<Vec<hinge::Page>>,
    /// How far above the bottom a home page holds the Line, in its middle: 0 at the bottom.
    lift: Signal<f32>,
    /// True while the bottom composer has stepped aside (e.g. Glance or Rex is active), so the
    /// bottom fade/blur veils do not paint over the active page's own bottom controls.
    aside: Signal<bool>,
    /// Measured height of the scope row under the Line (0 when no Line with a scope row is shown).
    scope_height: Signal<f32>,
    /// Number of mounted bottom `Line` composers (`> 0` while composing or in a session, `0` when
    /// only the floating glass dock is shown on the phone session list).
    composer_count: Signal<usize>,
    /// Height of the [`WindowStatus`] at the foot of the pages.
    status: Signal<f32>,
    /// Height of the [`KeyboardAccessory`] under the frame.
    accessory: Signal<f32>,
    /// Whether the Stage is beside the pane, where it says so ([`docks_beside`]).
    beside: Signal<Option<Memo<bool>>>,
    /// How far into the window what the pane holds starts, which the frame says.
    pane_from: Signal<Option<Memo<f32>>>,
    /// Bottom composer container (`below`) animated via [`motion::line_moves`].
    below: Stored<Option<ElementRef>>,
}

/// How far down the system's bar reaches over the pages (phones, tablets): where the content of a
/// page under it starts, measured from the top of the window.
#[derive(Clone, Copy)]
struct Overhead(Signal<f32>);

/// A single shared accessory view rendered inside [`frame_with_swipes`] directly above the
/// software keyboard (for example, the mobile terminal soft-key bar shared across split panes).
#[derive(Clone)]
struct KeyboardAccessory {
    render: std::rc::Rc<dyn Fn() -> AnyElement>,
}

pub fn provide_keyboard_accessory<V>(render: impl Fn() -> V + 'static)
where
    V: IntoElement + 'static,
{
    provide_context(KeyboardAccessory { render: std::rc::Rc::new(move || render().into_element()) });
}

/// A row at the foot of the window, below the pages and the composer.
#[derive(Clone)]
struct WindowStatus {
    render: std::rc::Rc<dyn Fn() -> AnyElement>,
}

/// Shows `render` in a row of its own at the foot of the window, where it lies over nothing that is
/// pressed. It is part of the page: what covers the page covers it too, and it gives its room to
/// what is typed while the software keyboard is up.
pub fn provide_window_status<V>(render: impl Fn() -> V + 'static)
where
    V: IntoElement + 'static,
{
    provide_context(WindowStatus { render: std::rc::Rc::new(move || render().into_element()) });
}

impl Underneath {
    fn set_lift(self, target: f32) {
        if self.lift.get_untracked() != target {
            self.lift.set(target);
        }
    }

    fn clear_lift(self) {
        let _ = self.lift.try_set(0.0);
    }
}

impl Overhead {
    fn set_reach(self, y: f32) {
        if self.0.get_untracked() != y {
            self.0.set(y);
        }
    }
}

/// Keeps what stays at the bottom over the pages (the Line) and what the system's bar takes at
/// their top, for what floats over them.
pub fn leave_room_underneath() {
    let last = use_context::<LastRoom>().map_or(0.0, |LastRoom(last)| last.with(|last| *last));
    provide_context(Underneath {
        room: signal(last),
        pages: signal(Vec::new()),
        kept: stored(Vec::new()),
        lift: signal(0.0),
        aside: signal(false),
        scope_height: signal(0.0),
        composer_count: signal(0),
        status: signal(0.0),
        accessory: signal(0.0),
        beside: signal(None),
        pane_from: signal(None),
        below: stored(None),
    });
    provide_context(Overhead(signal(0.0)));
}

/// Signal tracking whether the bottom composer (`Line`) has stepped aside (e.g. for Glance or Rex)
/// so the frame's bottom fade/blur veils hide instead of covering the active page's bottom toolbar.
pub(crate) fn foot_aside_signal() -> Option<Signal<bool>> {
    use_context::<Underneath>().map(|room| room.aside)
}

/// Signal holding the measured height of the Line's bottom scope row so desktop can paint a
/// blurred backdrop behind it.
pub(crate) fn line_scope_height_signal() -> Option<Signal<f32>> {
    use_context::<Underneath>().map(|room| room.scope_height)
}

/// Registers a mounted bottom `Line` composer for the current reactive owner so touch layouts
/// paint a blurred backdrop behind the composer, its scope chips, and any attachments above it.
pub(crate) fn register_line_composer() {
    let Some(count) = use_context::<Underneath>().map(|room| room.composer_count) else {
        return;
    };
    count.update(|n| *n = n.saturating_add(1));
    cleanup(move || {
        if let Some(n) = untracked(|| count.try_get()) {
            let _ = count.try_set(n.saturating_sub(1));
        }
    });
}

/// How far the system's bar reaches into what covers the pages, whose top is the safe area's: a
/// panel hanging from the bar starts below it. Nothing on a computer, whose own bar is above them.
pub fn room_above() -> impl Fn() -> f32 + Copy {
    let bar = use_context::<Overhead>();
    move || bar.map_or(0.0, |Overhead(reach)| (reach.get() - safe_area().top.0).max(0.0))
}

/// `scroll` runs under what stays at the bottom while it is shown: that
/// shapes its edge, so what scrolls under it fades out (iOS).
fn runs_underneath(scroll: ElementRef) {
    hinge::show_page(hinge::Page { view: scroll, scrolls: true, spans: false });
}

/// The least of a page left to read over the keyboard on a short screen, beside its bar and what
/// stays underneath: about two lines and a half.
const SHORT_PAGE: f32 = 64.0;

/// The keyboard leaves no room for the bar above what stays underneath.
fn squeezed() -> impl Fn() -> bool + Copy {
    let foot = hinge::foot_height();
    let shelf = hinge::shelf();
    move || {
        let typing = keyboard_height().0;
        if typing <= 0.0 {
            return false;
        }
        let below = match shelf() {
            // The bar and the keyboard are on either side of the fold.
            Shelf::Deck { .. } => return false,
            Shelf::Above { under } => typing + under,
            Shelf::Open => typing,
        };
        let page = if room::short_touch() { SHORT_PAGE } else { 0.0 };
        window().height.0 - safe_area().top.0 - below < BAR + foot() + page
    }
}

pub fn kept_in_view<M>(content: impl IntoChild<M>) -> View {
    let room = hinge::covered_below();
    let reach = element_ref();
    let laid_out = signal(false);
    effect(move || {
        let typing = keyboard_height().0 > 0.0;
        if laid_out.get() && typing {
            let nearest = RevealOptions::default().vertical(ScrollAlignment::Nearest);
            reach.reveal(nearest.animated(false));
        }
    });
    let with_room = view()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .style_with(move |s| s.bottom(px(-room())))
        .pointer_events(PointerEvents::None)
        .element_ref(&reach)
        .on_layout(move |_: &Bounds<Points>| laid_out.set(true));
    view().relative().child(content).child(with_room)
}

/// A panel that hangs from the bar while `up` holds and goes back after: the
/// motion to bind on it, and whether it is on screen, which it stays until it
/// has gone.
pub fn arriving(up: impl Fn() -> bool + 'static) -> (Motion, impl Fn() -> bool + Copy + 'static) {
    let up = computed(up);
    let lift = motion();
    let shown = signal(false);
    effect(move || {
        let coming = up.get();
        untracked(|| {
            if coming {
                if reduce_motion() {
                    lift.value(MotionChannel::Opacity).set(1.0);
                    lift.value(MotionChannel::Scale).set(1.0);
                    lift.value(MotionChannel::TranslateY).set(0.0);
                    shown.set(true);
                    return;
                }
                let arrives = motion::panel_arrives();
                for (channel, start) in arrives.start_values() {
                    lift.value(channel).set(start);
                }
                shown.set(true);
                let _ = lift.play(arrives);
            } else if shown.get() {
                if reduce_motion() {
                    shown.set(false);
                    return;
                }
                let left = lift.play(motion::panel_leaves());
                drop(spawn(async move {
                    if left.await && !up.get_untracked() {
                        shown.set(false);
                    }
                }));
            }
        });
    });
    (lift, move || shown.get())
}

/// An overlay (card + scrim backdrop) that enters smoothly when `up` becomes true and stays
/// mounted until its exit motion finishes when `up` becomes false, avoiding 1-frame pop-in/out flashes.
pub fn overlay_presence(
    up: impl Fn() -> bool + 'static,
    card_in: fn() -> MotionSpec,
    card_out: fn() -> MotionSpec,
) -> (Motion, Motion, impl Fn() -> bool + Copy + 'static) {
    let up = computed(up);
    let card = motion();
    let backdrop = motion();
    let shown = signal(false);
    effect(move || {
        let coming = up.get();
        untracked(|| {
            if coming {
                let enter_card = card_in();
                let enter_backdrop = motion::dims();
                if reduce_motion() {
                    card.value(MotionChannel::Opacity).set(1.0);
                    card.value(MotionChannel::Scale).set(1.0);
                    card.value(MotionChannel::TranslateY).set(0.0);
                    backdrop.value(MotionChannel::Opacity).set(1.0);
                    shown.set(true);
                } else {
                    for (channel, start) in enter_card.start_values() {
                        card.value(channel).set(start);
                    }
                    for (channel, start) in enter_backdrop.start_values() {
                        backdrop.value(channel).set(start);
                    }
                    shown.set(true);
                    let _ = card.play(enter_card);
                    let _ = backdrop.play(enter_backdrop);
                }
            } else if shown.get() {
                if reduce_motion() {
                    shown.set(false);
                    return;
                }
                let left_card = card.play(card_out());
                let left_backdrop = backdrop.play(motion::undims());
                drop(spawn(async move {
                    let _ = left_backdrop.await;
                    if left_card.await && !up.get_untracked() {
                        shown.set(false);
                    }
                }));
            }
        });
    });
    (card, backdrop, move || shown.get())
}

fn scrolling() -> Scroll {
    scroll().flex_1().keyboard_dismiss_mode(KeyboardDismissMode::Interactive).keyboard_taps(KeyboardTaps::Handled)
}

fn section_label_type() -> Type {
    if room::fingers() { Type::Step } else { Type::Meta }
}

pub fn group<M>(
    name: impl IntoReactive<SharedString>,
    tone: Tone,
    count: impl Fn() -> usize + Copy + 'static,
    empty: Option<&'static str>,
    content: impl IntoChild<M>,
) -> View {
    group_with_action(name, tone, count, None::<View>, empty, content)
}

/// A server-scoped section in the Rex sidebar tab: a status dot, server name, session count, and
/// an optional trailing action (such as `+` to start a new session on that server).
#[cfg(test)]
pub fn server_group<A, M>(
    name: impl IntoReactive<SharedString>,
    connected: impl Fn() -> bool + Copy + 'static,
    count: impl Fn() -> usize + Copy + 'static,
    action: impl IntoChild<A>,
    empty: Option<&'static str>,
    content: impl IntoChild<M>,
) -> View {
    let step = section_label_type();
    let head_h = room::section_header_height();
    let dot = view()
        .size(px(6.0))
        .flex_shrink_0()
        .rounded_full()
        .bg(move || if connected() { tokens::ink(Ink::Success) } else { theme().muted_foreground.opacity(0.45) });
    let head_left = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .child(dot)
        .child(
            label(name, step)
                .font_weight(STRONG)
                .number_of_lines(1_u32)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .child(when(
            move || count() > 0,
            move || {
                label(move || SharedString::from(count().to_string()), step)
                    .tabular_nums()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        ));
    let head = view()
        .flex_row()
        .min_h(px(head_h))
        .items_center()
        .justify_between()
        .gap_2()
        .px_2p5()
        .child(head_left)
        .child(action);
    let none = empty.map(|words| {
        when(move || count() == 0, move || label(words, step).px_2p5().pb_1p5().text_color(crate::ui::paint::MUTED_FG))
    });
    view().gap_0p5().child(head).child(content).child(none)
}

/// Optional compact count badge displayed on the `Rex` tab in [`sidebar_tabs`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SidebarTabBadge {
    pub count: usize,
    pub tone: Tone,
}

const NAV_BAR_TABS_WIDTH: f32 = 216.0;
const NAV_BAR_TABS_SEGMENT_HEIGHT: f32 = 28.0;

/// Two-segment `Sessions | Rex` switcher for the top of the sidebar, with one sliding
/// `Ink::SegmentActive` selection background and a status badge on `Rex`.
pub fn sidebar_tabs(
    rex_selected: impl Fn() -> bool + Copy + 'static,
    rex_badge: impl Fn() -> Option<SidebarTabBadge> + Copy + 'static,
    on_pick: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    build_sidebar_tabs(rex_selected, rex_badge, on_pick, false)
}

/// Compact pill-shaped `Sessions | Rex` switcher sized for the mobile/tablet system navigation
/// bar (`PageBar::with_title_view`), centered in a full touch-target vertical band.
pub fn nav_bar_tabs(
    rex_selected: impl Fn() -> bool + Copy + 'static,
    rex_badge: impl Fn() -> Option<SidebarTabBadge> + Copy + 'static,
    on_pick: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    view().h(px(BAR.max(room::touch_target()))).items_center().justify_center().child(build_sidebar_tabs(
        rex_selected,
        rex_badge,
        on_pick,
        true,
    ))
}

/// Centered navigation-bar title matching [`PageBar::titled`], used alongside [`nav_bar_tabs`]
/// when a header switches reactively between tabs and a plain or loading status title.
pub fn nav_bar_title(title: impl Fn() -> BarTitle + Copy + 'static) -> impl IntoElement {
    let title = computed(title);
    view()
        .h(px(BAR.max(room::touch_target())))
        .max_w(px(260.0))
        .items_center()
        .justify_center()
        .child(bar_label(title, Type::Title, || false).max_w(px(260.0)))
}

fn build_sidebar_tabs(
    rex_selected: impl Fn() -> bool + Copy + 'static,
    rex_badge: impl Fn() -> Option<SidebarTabBadge> + Copy + 'static,
    on_pick: impl Fn(bool) + Copy + 'static,
    in_nav_bar: bool,
) -> impl IntoElement {
    let pad = 3.0_f32;
    let seg_h = if in_nav_bar {
        NAV_BAR_TABS_SEGMENT_HEIGHT
    } else if is_desktop() && !room::fingers() {
        26.0
    } else {
        room::control() - pad * 2.0
    };
    let text_step = if !in_nav_bar && is_desktop() && !room::fingers() { Type::Meta } else { Type::Step };
    let initial_inner = if in_nav_bar { NAV_BAR_TABS_WIDTH - pad * 2.0 } else { 0.0 };
    let selected = computed(rex_selected);
    let inner_w = signal(initial_inner);
    let initial_slide = if in_nav_bar && selected.get_untracked() { initial_inner / 2.0 } else { 0.0 };
    let slide_x = animated_value(initial_slide);
    let initialized = std::cell::Cell::new(false);

    effect(move || {
        let on_rex = selected.get();
        let half = (inner_w.get() / 2.0).max(0.0);
        let target = if on_rex { half } else { 0.0 };
        if half <= 0.0 {
            return;
        }
        let first = !initialized.replace(true);
        if first || reduce_motion() {
            slide_x.set(target);
        } else {
            drop(spawn(async move {
                let _ = slide_x.timing(target, motion::SINK, Easing::EaseInOut).await;
            }));
        }
    });

    let tab_hit_slop = if in_nav_bar && !is_desktop() {
        let reach_y = ((room::touch_target() - seg_h) / 2.0).max(0.0);
        Some(EdgeInsets { top: px(reach_y), right: px(0.0), bottom: px(reach_y), left: px(0.0) })
    } else {
        None
    };

    let indicator = view()
        .absolute()
        .top(px(pad))
        .bottom(px(pad))
        .left(px(pad))
        .pointer_events(PointerEvents::None)
        .style_with(move |s| s.w(px((inner_w.get() / 2.0).max(0.0))))
        .when(in_nav_bar, |v| v.rounded_full())
        .when(!in_nav_bar, |v| v.rounded(crate::ui::paint::CORNER_SM))
        .bg(|| tokens::ink(Ink::SegmentActive))
        .shadow_sm()
        .bind_translate_x(&slide_x);

    let sessions_tab = tab()
        .test_id("sidebar-tab-sessions")
        .selected(move || !selected.get())
        .accessibility_label(tr("app.screens_palette.sessions"))
        .on_press(move || on_pick(false))
        .nav_focus_scoped(NavZone::Sidebar, 1, 10, false, move || {
            on_pick(false);
            true
        })
        .z_index(1)
        .flex_1()
        .min_w(px(0.0))
        .h(px(seg_h))
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1p5()
        .px_2()
        .when(in_nav_bar, |t| t.rounded_full())
        .when(!in_nav_bar, |t| t.rounded(crate::ui::paint::CORNER_SM))
        .when(tab_hit_slop.is_some(), |t| t.hit_slop(tab_hit_slop.unwrap()))
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .style_when(move || !selected.get(), |s| s.text_color(crate::ui::paint::FOREGROUND))
        .child(
            label(crate::i18n::Tr("sessions.title"), text_step)
                .number_of_lines(1_u32)
                .style_with(move |s| s.font_weight(if !selected.get() { STRONG } else { FontWeight::MEDIUM })),
        );

    let badge_memo = computed(rex_badge);
    let badge_view = dynamic(move || {
        let badge = badge_memo.get()?;
        if badge.count == 0 {
            return None;
        }
        let text_val = SharedString::from(badge.count.to_string());
        Some(untracked(move || match badge.tone {
            Tone::Attention => view()
                .test_id("sidebar-tab-rex-badge")
                .px_1p5()
                .py_0p5()
                .rounded_full()
                .bg(crate::ui::paint::ATTENTION_WASH)
                .child(
                    label(text_val, Type::Micro)
                        .tabular_nums()
                        .font_weight(STRONG)
                        .text_color(crate::ui::paint::ATTENTION_TEXT),
                )
                .into_element(),
            Tone::Live => view()
                .test_id("sidebar-tab-rex-badge")
                .px_1p5()
                .py_0p5()
                .rounded_full()
                .bg(|| tokens::ink(Ink::LiveWash))
                .child(
                    label(text_val, Type::Micro).tabular_nums().font_weight(STRONG).text_color(crate::ui::paint::LIVE),
                )
                .into_element(),
            Tone::Neutral => label(text_val, Type::Micro)
                .test_id("sidebar-tab-rex-badge")
                .tabular_nums()
                .text_color(crate::ui::paint::MUTED_FG)
                .into_element(),
        }))
    });

    let rex_spoken = move || match badge_memo.get() {
        Some(SidebarTabBadge { count, tone: Tone::Attention }) if count > 0 => {
            tr_args("app.ui_layout.rex_count_need_attention", &[("count", &count)])
        }
        Some(SidebarTabBadge { count, tone: Tone::Live }) if count > 0 => {
            tr_args("app.ui_layout.rex_count_working", &[("count", &count)])
        }
        Some(SidebarTabBadge { count, .. }) if count > 0 => SharedString::from(format!("Rex, {count}")),
        _ => SharedString::from("Rex"),
    };

    let rex_tab = tab()
        .test_id("sidebar-tab-rex")
        .selected(move || selected.get())
        .accessibility_label(move || Some(rex_spoken()))
        .on_press(move || on_pick(true))
        .nav_focus_scoped(NavZone::Sidebar, 1, 20, false, move || {
            on_pick(true);
            true
        })
        .z_index(1)
        .flex_1()
        .min_w(px(0.0))
        .h(px(seg_h))
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1p5()
        .px_2()
        .when(in_nav_bar, |t| t.rounded_full())
        .when(!in_nav_bar, |t| t.rounded(crate::ui::paint::CORNER_SM))
        .when(tab_hit_slop.is_some(), |t| t.hit_slop(tab_hit_slop.unwrap()))
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .style_when(move || selected.get(), |s| s.text_color(crate::ui::paint::FOREGROUND))
        .child(
            label("Rex", text_step)
                .number_of_lines(1_u32)
                .style_with(move |s| s.font_weight(if selected.get() { STRONG } else { FontWeight::MEDIUM })),
        )
        .child(badge_view);

    let track = tabs()
        .test_id("sidebar-tabs")
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(tr("app.ui_layout.sidebar_view"))
        .relative()
        .flex_row()
        .p(px(pad))
        .bg(|| tokens::ink(Ink::Segment))
        .on_layout(move |bounds: &Bounds<Points>| {
            let next = (bounds.size.width.0 - pad * 2.0).max(0.0);
            if (inner_w.get_untracked() - next).abs() > 0.5 {
                inner_w.set(next);
                if selected.get_untracked() {
                    slide_x.set(next / 2.0);
                }
            }
        })
        .child(indicator)
        .child(sessions_tab)
        .child(rex_tab);

    if in_nav_bar {
        track.w(px(NAV_BAR_TABS_WIDTH)).rounded_full()
    } else {
        track.self_stretch().rounded(crate::ui::paint::CORNER_MD)
    }
}

fn group_with_action<A, M>(
    name: impl IntoReactive<SharedString>,
    tone: Tone,
    count: impl Fn() -> usize + Copy + 'static,
    action: impl IntoChild<A>,
    empty: Option<&'static str>,
    content: impl IntoChild<M>,
) -> View {
    let step = section_label_type();
    let head_h = room::section_header_height();
    let ink = move || if count() == 0 { Tone::Neutral.ink() } else { tone.ink() };
    let head_left = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .flex_shrink(1.0)
        .min_w_0()
        .child(label(name, step).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)).text_color(ink))
        .child(when(
            move || count() > 0,
            move || {
                label(move || SharedString::from(count().to_string()), step)
                    .tabular_nums()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        ));
    let head = view()
        .flex_row()
        .min_h(px(head_h))
        .items_center()
        .justify_between()
        .gap_2()
        .px_3p5()
        .child(head_left)
        .child(action);
    let none = empty.map(|words| {
        when(
            move || count() == 0,
            move || {
                label(move || crate::i18n::tr_or_literal(words), Type::Step)
                    .px_3p5()
                    .pb_1p5()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        )
    });
    view().gap_0p5().child(head).child(content).child(none)
}

pub fn fold<M>(
    name: &'static str,
    count: impl Fn() -> usize + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn() + 'static,
    content: impl IntoChild<M>,
) -> View {
    fold_with_action(name, count, open, on_toggle, None::<View>, content)
}

fn fold_with_action<A, M>(
    name: &'static str,
    count: impl Fn() -> usize + Copy + 'static,
    open: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn() + 'static,
    action: impl IntoChild<A>,
    content: impl IntoChild<M>,
) -> View {
    let step = section_label_type();
    let toggle = nsh_base::button()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .min_h(px(if room::fingers() { room::small() } else { 0.0 }))
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .hover(|s| s.bg(|| if is_desktop() && room::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted }))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            let label_text = crate::i18n::tr_or_literal(name);
            Some(SharedString::from(format!("{label_text}: {}, {}", count(), if open() { "shown" } else { "folded" })))
        })
        .on_press(on_toggle)
        .child(icon_of(move || if open() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0))
        .child(
            label(move || crate::i18n::tr_or_literal(name), step)
                .font_weight(STRONG)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .child(when(
            move || count() > 0,
            move || label(move || SharedString::from(count().to_string()), step).tabular_nums(),
        ));
    let head = view().flex_row().items_center().justify_between().gap_2().pr_1().child(toggle).child(action);
    view().gap_0p5().child(head).child(content)
}

pub const BAR: f32 = 44.0;

/// How far above the bottom edge scrolled feeds fade out on touch devices.
const FADE: f32 = 28.0;

/// Desktop blur backdrop behind the Line's bottom scope row: tucks behind the composer card's
/// bottom rounded corners (`Corner::Largest` = 20px) and spans through the 4px gap, scope row,
/// and bottom inset. Extends to the pane's leading edge and stays inset from the trailing edge so
/// it never paints over the scrollbar; a trailing surface fade softens the right boundary in
/// narrow panes so the blur never stops with a sharp vertical edge on either side.
const SCOPE_BLUR_GAP: f32 = 4.0;
const SCOPE_BLUR_OVERLAP: f32 = 20.0;
const SCOPE_BLUR_RADIUS: f32 = 12.0;
const SCOPE_BLUR_TINT: f32 = 0.72;
const SCOPE_BLUR_SIDE_FADE: f32 = 16.0;
const MOBILE_BLUR_OVERLAP: f32 = 24.0;
const MOBILE_BLUR_RADIUS: f32 = 16.0;
const MOBILE_BLUR_TINT: f32 = 0.80;

/// What a bar names at its middle: a title, and optionally the project it belongs to, whose
/// prefix (`Icebow/`) wears that project's colour (or a Rex server prefix with a Rex mark, or a
/// plugin emblem when the session came from a bot plugin with no project).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BarTitle {
    pub project: Option<SharedString>,
    pub text: SharedString,
    pub rex: bool,
    pub rex_icon: Option<Icon>,
    pub emblem: Option<crate::ui::icons::Emblem>,
    pub emblem_label: Option<SharedString>,
    /// Pre-formatted accessibility label for `emblem` (overrides the `"via <name>"` plugin framing).
    pub emblem_spoken: Option<SharedString>,
    pub loading: bool,
}

impl BarTitle {
    pub fn plain(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }

    pub fn with_emblem(
        emblem: crate::ui::icons::Emblem,
        emblem_label: impl Into<SharedString>,
        text: impl Into<SharedString>,
    ) -> Self {
        Self { text: text.into(), emblem: Some(emblem), emblem_label: Some(emblem_label.into()), ..Self::default() }
    }

    pub fn with_schedule(
        emblem: crate::ui::icons::Emblem,
        spoken_label: impl Into<SharedString>,
        text: impl Into<SharedString>,
    ) -> Self {
        let spoken = spoken_label.into();
        Self {
            text: text.into(),
            emblem: Some(emblem),
            emblem_label: Some(spoken.clone()),
            emblem_spoken: Some(spoken),
            ..Self::default()
        }
    }

    pub fn loading(text: impl Into<SharedString>) -> Self {
        Self { text: text.into(), loading: true, ..Self::default() }
    }

    pub fn in_project(project: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self { project: Some(project.into()), text: text.into(), ..Self::default() }
    }

    pub fn rex(host: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self::rex_with_icon(host, text, Icon::Rex)
    }

    pub fn rex_with_icon(host: impl Into<SharedString>, text: impl Into<SharedString>, glyph: Icon) -> Self {
        let host: SharedString = host.into();
        let project = (!host.is_empty()).then_some(host);
        Self { project, text: text.into(), rex: true, rex_icon: Some(glyph), ..Self::default() }
    }

    pub fn full(&self) -> SharedString {
        match &self.project {
            Some(project) => format!("{project}/{}", self.text).into(),
            None => self.text.clone(),
        }
    }
}

/// A strip of tabs that scrolls sideways and keeps the chosen tab in view.
#[derive(Clone, Copy)]
pub struct TabStrip {
    /// How wide its scroll view was laid out: nothing before that.
    room: Signal<f32>,
}

pub fn tab_strip() -> TabStrip {
    TabStrip { room: signal(0.0) }
}

impl TabStrip {
    /// The layout listener of its scroll view.
    pub fn on_layout(self) -> impl Fn(&Bounds<Points>) + Copy + 'static {
        move |bounds| {
            let room = bounds.size.width.0;
            if self.room.get_untracked() != room {
                self.room.set(room);
            }
        }
    }

    /// The box one of its tabs goes in, brought into view while the tab is `chosen`: at once as the
    /// strip shows or its room changes, and by gliding there when it is chosen later. The box is
    /// the strip's own, since an element answers to one reference and a tab the arrow keys reach
    /// has given that away.
    pub fn tab(self, chosen: impl Fn() -> bool + Copy + 'static) -> View {
        let place = element_ref();
        let laid_out = signal(false);
        let settled_in = std::cell::Cell::new(0.0);
        effect(move || {
            let (room, chosen) = (self.room.get(), chosen());
            if !laid_out.get() || room <= 0.0 {
                return;
            }
            if chosen {
                let glides = settled_in.get() == room && !reduce_motion();
                place.reveal(RevealOptions::default().horizontal(ScrollAlignment::Nearest).animated(glides));
            }
            settled_in.set(room);
        });
        view().flex_row().flex_shrink_0().element_ref(&place).on_layout(move |_: &Bounds<Points>| {
            if !laid_out.get_untracked() {
                laid_out.set(true);
            }
        })
    }
}

/// How wide a bar title's project tile is, beside words of the step `step`.
fn bar_tile(step: Type) -> f32 {
    if step == Type::Title { 22.0 } else { 18.0 }
}

fn bar_label(title: Memo<BarTitle>, step: Type, quiet: impl Fn() -> bool + 'static) -> View {
    let paint = status::project_ink();
    let project = computed(move || title.with(|title| title.project.clone()));
    let is_rex = computed(move || title.with(|title| title.rex));
    let rex_glyph = computed(move || title.with(|title| title.rex_icon.unwrap_or(Icon::Rex)));
    let emblem = computed(move || title.with(|title| title.emblem));
    let emblem_label = computed(move || title.with(|title| title.emblem_label.clone()));
    let emblem_spoken = computed(move || title.with(|title| title.emblem_spoken.clone()));
    let is_loading = computed(move || title.with(|title| title.loading));
    let prefix =
        text(move || project.get().unwrap_or_default()).style_with(move |s| match (is_rex.get(), project.get()) {
            (true, Some(_)) => s.font_weight(FontWeight::MEDIUM).text_color(crate::ui::paint::MUTED_FG),
            (false, Some(project)) => s.text_color(paint(&project)),
            (_, None) => s,
        });
    let slash =
        text(move || if project.with(Option::is_some) { " / " } else { "" }).text_color(crate::ui::paint::MUTED_FG);
    let rest = text(move || title.with(|title| title.text.clone()));
    let words = label("", step)
        .number_of_lines(1)
        .flex_shrink(1.0)
        .min_w_0()
        .style_with(move |s| {
            let loading = is_loading.get();
            let s = s.font_weight(if loading { FontWeight::MEDIUM } else { STRONG });
            if quiet() || loading {
                s.text_color(crate::ui::paint::MUTED_FG)
            } else {
                s.text_color(crate::ui::paint::FOREGROUND)
            }
        })
        .child(prefix)
        .child(slash)
        .child(rest);
    let mark = dynamic(move || {
        if is_loading.get() {
            let side = if step == Type::Title { 14.0 } else { 13.0 };
            return Some(untracked(|| status::muted_ring(side).into_element()));
        }
        if is_rex.get() {
            let side = bar_tile(step);
            let glyph = rex_glyph.get();
            return Some(untracked(move || {
                view()
                    .size(px(side))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .child(icon(glyph, (side - 4.0).max(13.0)))
                    .into_element()
            }));
        }
        if let Some(project) = project.get() {
            return Some(untracked(|| status::project_mark(&project, bar_tile(step)).into_element()));
        }
        emblem.get().map(|emblem| {
            let spoken = emblem_spoken.get().filter(|s| !s.is_empty()).or_else(|| {
                emblem_label
                    .get()
                    .filter(|name| !name.is_empty())
                    .map(|name| crate::i18n::tr_args("sessions.turn.said.via_plugin", &[("plugin", &name)]))
            });
            untracked(move || {
                let mut tile = emblem.tile(bar_tile(step));
                if let Some(spoken) = spoken {
                    tile = tile.accessible(true).label(spoken);
                }
                tile.into_element()
            })
        })
    });
    view().flex_row().items_center().gap_2().flex_shrink(1.0).min_w_0().child(mark).child(words)
}

/// How the top bar's content moves aside when macOS full-screen traffic lights come and go.
const MAKE_ROOM: LayoutTransition = LayoutTransition::new(LayoutCurve::EaseOut, 180.0);

/// The interior row of an app-drawn top bar (leading controls, left-aligned title + optional
/// inline controls, trailing tools).
pub fn bar_row<L, E, T>(
    lead: impl IntoChild<L>,
    title: impl Fn() -> BarTitle + 'static,
    quiet: impl Fn() -> bool + 'static,
    extra: impl IntoChild<E>,
    trail: impl IntoChild<T>,
) -> View {
    let title = computed(title);
    let quiet = computed(quiet);
    let has_title = move || title.with(|title| title.project.is_some() || !title.text.is_empty());
    let title_el = when(
        move || !room::compact() && has_title(),
        move || {
            bar_label(title, Type::Step, move || quiet.get()).pointer_events(PointerEvents::None).test_id("bar-title")
        },
    );
    let middle = view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_1p5()
        .pointer_events(PointerEvents::BoxNone)
        .child(title_el)
        .child(extra);
    let leading = view().flex_row().flex_shrink_0().items_center().child(lead);
    let trailing = view().flex_row().flex_shrink_0().items_center().gap_1().child(trail);
    view()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .child(leading)
        .child(middle)
        .child(trailing)
}

pub fn bar<L, E, T>(
    lead: impl IntoChild<L>,
    title: impl Fn() -> BarTitle + 'static,
    quiet: impl Fn() -> bool + 'static,
    extra: impl IntoChild<E>,
    trail: impl IntoChild<T>,
) -> AnyElement {
    title_bar()
        .h(px(BAR))
        .border_b(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .child(bar_row(lead, title, quiet, extra, trail))
        .into_element()
}

fn column<M>(content: impl IntoChild<M>) -> View {
    view().items_center().px(px(room::INSET)).child(view().w_full().max_w(px(room::COLUMN)).child(content))
}

/// Like [`column`], for floating overlays over a pane: both the centering outer row and the
/// centered max-width column pass empty-area touches through to the pane underneath.
fn overlay_column<M>(content: impl IntoChild<M>) -> View {
    view()
        .items_center()
        .px(px(room::INSET))
        .pointer_events(PointerEvents::BoxNone)
        .child(view().w_full().max_w(px(room::COLUMN)).pointer_events(PointerEvents::BoxNone).child(content))
}

/// What stands at the top of the frame: a single app-drawn bar, a split pair of pinned sidebar
/// controls + detail bar row for a full-height desktop sidebar, or the system's over each page of
/// the stacks (phones and tablets). Under the system's, the stacks reach the top of the screen, and
/// what lies over them stays below the status bar.
pub enum Top<B> {
    Own(B),
    Split { lead: B, pane: B },
    System,
}

/// Touch swipe hooks for tablet split panes (`!is_desktop() && panes()`): collapsing/revealing
/// the left sidebar and reopening the Right Stage from the trailing edge.
#[derive(Clone, Default)]
pub struct PaneSwipes {
    pub on_hide_side: Option<std::rc::Rc<dyn Fn()>>,
    pub on_show_side: Option<std::rc::Rc<dyn Fn()>>,
    pub on_open_stage: Option<std::rc::Rc<dyn Fn()>>,
    pub stage_open: Option<std::rc::Rc<dyn Fn() -> bool>>,
}

#[allow(clippy::too_many_arguments)]
pub fn frame<B: IntoChild<T>, T, I, P, S, O, F, C>(
    top: Top<B>,
    inbox: impl IntoChild<I>,
    pane: impl IntoChild<P>,
    side: impl Fn() -> bool + Copy + 'static,
    stage: impl IntoChild<S>,
    stage_full: impl Fn() -> bool + Copy + 'static,
    over: impl IntoChild<O>,
    foot: impl IntoChild<F>,
    cover: impl IntoChild<C>,
) -> View {
    frame_inner(top, None, inbox, pane, side, stage, stage_full, over, foot, cover, PaneSwipes::default())
}

#[allow(clippy::too_many_arguments)]
pub fn frame_with_sub<B: IntoChild<T>, T, I, P, S, O, F, C>(
    top: Top<B>,
    sub: impl IntoElement,
    inbox: impl IntoChild<I>,
    pane: impl IntoChild<P>,
    side: impl Fn() -> bool + Copy + 'static,
    stage: impl IntoChild<S>,
    stage_full: impl Fn() -> bool + Copy + 'static,
    over: impl IntoChild<O>,
    foot: impl IntoChild<F>,
    cover: impl IntoChild<C>,
) -> View {
    frame_inner(
        top,
        Some(sub.into_element()),
        inbox,
        pane,
        side,
        stage,
        stage_full,
        over,
        foot,
        cover,
        PaneSwipes::default(),
    )
}

fn touch_bottom_fade() -> FadingEdge {
    if is_desktop() { FadingEdge::default() } else { FadingEdge { start: px(0.0), end: px(FADE) } }
}

fn mobile_composer_blur(hidden: impl Fn() -> bool + Copy + 'static) -> Option<View> {
    (!is_desktop()).then(|| {
        let vertical_mask = || {
            vec![
                ColorStop::from((transparent_black(), px(0.0))),
                ColorStop::from((black(), px(MOBILE_BLUR_OVERLAP))),
                ColorStop::from((black(), percentage(1.0))),
            ]
        };
        view()
            .test_id("mobile-composer-blur")
            .absolute()
            .left_0()
            .right_0()
            .top(px(-MOBILE_BLUR_OVERLAP))
            .bottom_0()
            .style_when(hidden, |s| s.hidden())
            .pointer_events(PointerEvents::None)
            .bg(|| tokens::blur_tint(MOBILE_BLUR_TINT))
            .backdrop_blur(px(MOBILE_BLUR_RADIUS))
            .mask_linear(deg(180.0), vertical_mask())
    })
}

fn desktop_scope_blur(
    scope_height: impl Fn() -> f32 + Copy + 'static,
    hidden: impl Fn() -> bool + Copy + 'static,
    inset: f32,
) -> Option<View> {
    is_desktop().then(|| {
        let vertical_mask = || {
            vec![
                ColorStop::from((transparent_black(), px(0.0))),
                ColorStop::from((black(), px(SCOPE_BLUR_OVERLAP))),
                ColorStop::from((black(), percentage(1.0))),
            ]
        };
        let blur = view()
            .size_full()
            .pointer_events(PointerEvents::None)
            .bg(|| tokens::blur_tint(SCOPE_BLUR_TINT))
            .backdrop_blur(px(SCOPE_BLUR_RADIUS))
            .mask_linear(deg(180.0), vertical_mask());
        let right_fade = view()
            .test_id("desktop-scope-blur-right-fade")
            .absolute()
            .right_0()
            .top_0()
            .bottom_0()
            .w(px(SCOPE_BLUR_SIDE_FADE))
            .pointer_events(PointerEvents::None)
            .bg_linear_to_r()
            .gradient_from(|| tokens::ground().opacity(0.0))
            .gradient_via(|| tokens::ground().opacity(0.55))
            .gradient_via_position(Percentage(0.6))
            .gradient_to(tokens::ground)
            .mask_linear(deg(180.0), vertical_mask());
        view()
            .test_id("desktop-scope-blur")
            .absolute()
            .left_0()
            .right(px(inset))
            .bottom_0()
            .style_with(move |s| s.h(px(scope_height() + SCOPE_BLUR_GAP + SCOPE_BLUR_OVERLAP + inset)))
            .style_when(hidden, |s| s.hidden())
            .pointer_events(PointerEvents::None)
            .child(blur)
            .child(right_fade)
    })
}

/// The widest the sidebar gets, as the left page of a book: how far it follows a finger.
const WIDEST_SIDE: f32 = 640.0;

fn swipeable_sidebar(
    list: View,
    side: impl Fn() -> bool + Copy + 'static,
    stage_full: impl Fn() -> bool + Copy + 'static,
    on_hide_side: Option<std::rc::Rc<dyn Fn()>>,
) -> View {
    let Some(on_hide_side) = (!is_desktop()).then_some(on_hide_side).flatten() else {
        return list;
    };
    let drag_x = animated_value(0.0);
    let slide_left = drag_x.node().interpolate(&[-WIDEST_SIDE, 0.0], &[-WIDEST_SIDE, 0.0]);
    list.test_id("sidebar-pane")
        .bind_translate_x(&slide_left)
        .pan_values(Some(&drag_x), None)
        .pan_activation(
            PanActivation::default().direction(PanDirection::Left).active_offset_x(px(14.0)).fail_offset_y(px(10.0)),
        )
        .pan_enabled(move || side() && !stage_full())
        .on_pan_end(move |event: &PanEvent| {
            let dx = event.value_x.unwrap_or(event.translation.x.0);
            if motion::swipe_committed(
                event.cancelled,
                -dx,
                -event.velocity_x,
                INBOX,
                motion::SwipeRule::HORIZONTAL_PANE,
            ) {
                drag_x.set(0.0);
                on_hide_side();
            } else if dx >= 0.0 || reduce_motion() {
                drag_x.set(0.0);
            } else {
                let _ = drag_x.spring(0.0, motion::swipe_spring(event.velocity_x));
            }
        })
}

fn sidebar_reveal_edge(
    side: impl Fn() -> bool + Copy + 'static,
    stage_full: impl Fn() -> bool + Copy + 'static,
    on_show_side: Option<std::rc::Rc<dyn Fn()>>,
) -> Option<AnyElement> {
    let above = room_above();
    let below = hinge::covered_below();
    (!is_desktop()).then_some(on_show_side).flatten().map(|on_show_side| {
        when(
            move || !side() && !stage_full(),
            move || {
                let show = on_show_side.clone();
                view()
                    .absolute()
                    .left_0()
                    .top(move || px(above()))
                    .bottom(move || px(below()))
                    .w(px(18.0))
                    .test_id("sidebar-edge")
                    .pan_activation(
                        PanActivation::default()
                            .direction(PanDirection::Right)
                            .active_offset_x(px(12.0))
                            .fail_offset_y(px(10.0)),
                    )
                    .on_pan_end(move |event: &PanEvent| {
                        let dx = event.translation.x.0;
                        if motion::swipe_committed(
                            event.cancelled,
                            dx,
                            event.velocity_x,
                            INBOX,
                            motion::SwipeRule::HORIZONTAL_PANE,
                        ) {
                            show();
                        }
                    })
            },
        )
        .into_element()
    })
}

fn stage_reveal_edge(
    stage_full: impl Fn() -> bool + Copy + 'static,
    on_open_stage: Option<std::rc::Rc<dyn Fn()>>,
    stage_open: Option<std::rc::Rc<dyn Fn() -> bool>>,
) -> Option<AnyElement> {
    let above = room_above();
    let below = hinge::covered_below();
    (!is_desktop()).then(|| on_open_stage.zip(stage_open)).flatten().map(|(on_open_stage, is_stage_open)| {
        when(
            move || !is_stage_open() && !stage_full(),
            move || {
                let open = on_open_stage.clone();
                view()
                    .absolute()
                    .right_0()
                    .top(move || px(above()))
                    .bottom(move || px(below()))
                    .w(px(18.0))
                    .test_id("stage-edge")
                    .pan_activation(
                        PanActivation::default()
                            .direction(PanDirection::Left)
                            .active_offset_x(px(12.0))
                            .fail_offset_y(px(10.0)),
                    )
                    .on_pan_end(move |event: &PanEvent| {
                        let dx = event.translation.x.0;
                        if motion::swipe_committed(
                            event.cancelled,
                            -dx,
                            -event.velocity_x,
                            460.0,
                            motion::SwipeRule::HORIZONTAL_PANE,
                        ) {
                            open();
                        }
                    })
            },
        )
        .into_element()
    })
}

fn wrap_top_bar<B: IntoChild<T>, T, C>(
    top: Top<B>,
    sub: Option<AnyElement>,
    body: View,
    status: Option<View>,
    cover: impl IntoChild<C>,
) -> View {
    let sub_wrap = sub.map(|el| view().flex_shrink_0().style_when(squeezed(), |s| s.hidden()).child(el));
    match top {
        Top::Own(bar) => {
            let bar = view().flex_shrink_0().style_when(squeezed(), |s| s.hidden()).child(bar);
            let stacked_body = view().flex_1().min_h(px(0.0)).child(sub_wrap).child(body).child(status);
            let body = view().flex_1().min_h(px(0.0)).relative().child(stacked_body).child(cover);
            view().flex_1().min_h(px(0.0)).pt_safe_area().child(bar).child(body)
        }
        Top::Split { pane, .. } => {
            let bar = title_bar().h(px(BAR)).border_b(px(1.0)).border_color(crate::ui::paint::BORDER).child(pane);
            let bar = view().flex_shrink_0().style_when(squeezed(), |s| s.hidden()).child(bar);
            let stacked_body = view().flex_1().min_h(px(0.0)).child(sub_wrap).child(body).child(status);
            let body = view().flex_1().min_h(px(0.0)).relative().child(stacked_body).child(cover);
            view().flex_1().min_h(px(0.0)).pt_safe_area().child(bar).child(body)
        }
        Top::System => {
            let under = view().flex_1().min_h(px(0.0)).relative().pointer_events(PointerEvents::BoxNone).child(cover);
            let lid = view().absolute().inset_0().pt_safe_area().pointer_events(PointerEvents::BoxNone).child(under);
            view().flex_1().min_h(px(0.0)).relative().child(body).child(status).child(lid)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn split_frame<B: IntoChild<T>, T, I, P, S, C>(
    lead: B,
    pane_row: B,
    sub: Option<AnyElement>,
    inbox: impl IntoChild<I>,
    pane: impl IntoChild<P>,
    side: impl Fn() -> bool + Copy + 'static,
    stage: impl IntoChild<S>,
    stage_full: impl Fn() -> bool + Copy + 'static,
    below: View,
    status: Option<View>,
    cover: impl IntoChild<C>,
    swipes: PaneSwipes,
) -> View {
    let window = current_window();
    let area = computed(move || window.title_bar());
    let side_shown = computed(side);
    let on_screen = signal(untracked(|| side_shown.get()));
    let controls_width = signal(0.0_f32);
    let slot_ref = element_ref();
    let lead_ref = element_ref();
    let pane_top_ref = element_ref();
    let squeezed_bar = squeezed();

    let last_area = stored(untracked(|| area.get()));
    effect(move || {
        let now = area.get();
        untracked(|| {
            let before = last_area.replace(now);
            if before != now && before.top == now.top && !reduce_motion() {
                lead_ref.animate_layout(MAKE_ROOM);
                if !side_shown.get_untracked() {
                    pane_top_ref.animate_layout(MAKE_ROOM);
                }
            }
        });
    });

    let hide_owner = Owner::current();
    let hide_gen = stored(0_u64);
    let was = std::cell::Cell::new(None::<(bool, bool)>);
    effect(move || {
        let now = (side_shown.get(), stage_full());
        let Some((was_shown, was_full)) = was.replace(Some(now)) else {
            return;
        };
        let (shown, full) = now;
        if shown == was_shown {
            return;
        }
        untracked(|| {
            let epoch = hide_gen.with(|g| {
                *g = g.wrapping_add(1);
                *g
            });
            let at_once = reduce_motion() || full || was_full;
            if !at_once {
                motion::sidebar_moves(slot_ref);
            }
            if shown {
                on_screen.set(true);
            } else if at_once {
                on_screen.set(false);
            } else {
                hide_owner.run(|| {
                    drop(set_timeout(Duration::from_millis(motion::BASE as u64), move || {
                        let current = hide_gen.try_with(|g| *g);
                        if current == Some(epoch) && untracked(|| side_shown.try_get()) == Some(false) {
                            let _ = on_screen.try_set(false);
                        }
                    }));
                });
            }
        });
    });

    let pinned_lead = view()
        .element_ref(&lead_ref)
        .z_index(1)
        .absolute()
        .top_0()
        .left_0()
        .h(px(BAR))
        .min_h(move || Length::from(area.get().top))
        .flex_row()
        .items_center()
        .pl(move || Length::from(area.get().left))
        .pointer_events(PointerEvents::BoxNone)
        .style_when(squeezed_bar, |s| s.hidden())
        .child(
            view().h_full().flex_row().items_center().px_3().pointer_events(PointerEvents::BoxNone).child(
                view()
                    .flex_row()
                    .items_center()
                    .on_layout(move |bounds: &Bounds<Points>| {
                        let w = bounds.size.width.0;
                        if (controls_width.get_untracked() - w).abs() > 0.5 {
                            controls_width.set(w);
                        }
                    })
                    .child(lead),
            ),
        );

    let side_top = view()
        .h(px(BAR))
        .min_h(move || Length::from(area.get().top))
        .flex_shrink_0()
        .window_drag(true)
        .style_when(squeezed_bar, |s| s.hidden());
    let inbox_wrap = view().flex_1().min_h(px(0.0)).style_when(move || !on_screen.get(), |s| s.hidden()).child(inbox);
    let sheet = view()
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(INBOX))
        .bg(tokens::sidebar_ground)
        .border_r(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .style_when(move || !side_shown.get(), |s| s.pointer_events(PointerEvents::None))
        .child(side_top)
        .child(inbox_wrap);
    let list = view()
        .element_ref(&slot_ref)
        .relative()
        .flex_shrink_0()
        .overflow_hidden()
        .style_with(move |s| s.w(px(if side_shown.get() { INBOX } else { 0.0 })))
        .child(sheet);
    let list = swipeable_sidebar(list, side, stage_full, swipes.on_hide_side);

    let pane_top = view()
        .element_ref(&pane_top_ref)
        .flex_row()
        .items_center()
        .flex_shrink_0()
        .h(px(BAR))
        .min_h(move || Length::from(area.get().top))
        .pl(move || {
            if side_shown.get() {
                Length::from(px(0.0))
            } else {
                let gap = if controls_width.get() > 0.0 { 8.0 } else { 0.0 };
                Length::from(px(area.get().left.0 + controls_width.get() + gap))
            }
        })
        .pr(move || Length::from(area.get().right))
        .window_drag(true)
        .border_b(px(1.0))
        .border_color(crate::ui::paint::BORDER)
        .style_when(squeezed_bar, |s| s.hidden())
        .child(pane_row);

    let sidebar_edge = sidebar_reveal_edge(side, stage_full, swipes.on_show_side);
    let stage_edge = stage_reveal_edge(stage_full, swipes.on_open_stage, swipes.stage_open);
    let beside = view()
        .flex_1()
        .min_w(px(0.0))
        .relative()
        .style_when(stage_full, |s| s.hidden())
        .child(view().flex_1().min_h(px(0.0)).child(pane))
        .child(below)
        .child(sidebar_edge)
        .child(stage_edge);
    let content = view().flex_1().min_h(px(0.0)).flex_row().child(beside).child(stage);
    let sub_wrap = sub.map(|el| view().flex_shrink_0().style_when(squeezed_bar, |s| s.hidden()).child(el));
    let workspace = view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(pane_top).child(sub_wrap).child(content);
    let split = view().flex_1().min_h(px(0.0)).flex_row().child(list).child(workspace);
    let cover_layer = view()
        .z_index(2)
        .absolute()
        .left_0()
        .right_0()
        .bottom_0()
        .style_with(move |s| s.top(px(if squeezed_bar() { 0.0 } else { BAR })))
        .pointer_events(PointerEvents::BoxNone)
        .child(cover);
    view()
        .flex_1()
        .min_h(px(0.0))
        .pt_safe_area()
        .relative()
        .child(pinned_lead)
        .child(split)
        .child(status)
        .child(cover_layer)
}

#[allow(clippy::too_many_arguments)]
pub fn frame_with_swipes<B: IntoChild<T>, T, I, P, S, O, F, C>(
    top: Top<B>,
    inbox: impl IntoChild<I>,
    pane: impl IntoChild<P>,
    side: impl Fn() -> bool + Copy + 'static,
    stage: impl IntoChild<S>,
    stage_full: impl Fn() -> bool + Copy + 'static,
    over: impl IntoChild<O>,
    foot: impl IntoChild<F>,
    cover: impl IntoChild<C>,
    swipes: PaneSwipes,
) -> View {
    frame_inner(top, None, inbox, pane, side, stage, stage_full, over, foot, cover, swipes)
}

/// `content` at its own height, which `height` is told.
fn measured(height: Option<Signal<f32>>, content: impl IntoElement) -> View {
    view().flex_shrink_0().child(content).on_layout(move |bounds: &Bounds<Points>| {
        if let Some(height) = height {
            height.set(bounds.size.height.0);
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn frame_inner<B: IntoChild<T>, T, I, P, S, O, F, C>(
    top: Top<B>,
    sub: Option<AnyElement>,
    inbox: impl IntoChild<I>,
    pane: impl IntoChild<P>,
    side: impl Fn() -> bool + Copy + 'static,
    stage: impl IntoChild<S>,
    stage_full: impl Fn() -> bool + Copy + 'static,
    over: impl IntoChild<O>,
    foot: impl IntoChild<F>,
    cover: impl IntoChild<C>,
    swipes: PaneSwipes,
) -> View {
    let inset = room::INSET;
    let room = use_context::<Underneath>();
    let over = overlay_column(view().relative().pointer_events(PointerEvents::BoxNone).child(
        view().absolute().left_0().right_0().bottom(px(0.0)).pointer_events(PointerEvents::BoxNone).child(over),
    ))
    .h(px(0.0));
    let foot_aside = move || room.is_some_and(|room| room.aside.get());
    let edge = move || {
        let room = room.filter(|room| !foot_aside() && !matches!(room.shelf(), Shelf::Deck { .. }))?;
        room.pages.with(|pages| pages.iter().rev().find(|page| page.scrolls).map(|page| page.view))
    };
    let last_room = use_context::<LastRoom>();
    let phone_foot = !is_desktop() && !room::panes();
    let foot = overlay_column(foot)
        .pt(px(if phone_foot { 4.0 } else { 8.0 }))
        .pb(px(if phone_foot { 6.0 } else { inset }))
        .pointer_events(move || if foot_aside() { PointerEvents::None } else { PointerEvents::BoxNone })
        .scroll_edge_element(edge, ScrollEdge::Bottom)
        .on_layout(move |bounds: &Bounds<Points>| {
            if let Some(room) = room {
                room.room.set(bounds.size.height.0);
            }
            if let Some(LastRoom(last)) = last_room {
                last.replace(bounds.size.height.0);
            }
        });
    let scope_height = move || room.map_or(0.0, |room| room.scope_height.get());
    let hide_scope_blur =
        move || foot_aside() || room.is_some_and(|room| room.lift.get() > 0.0) || scope_height() <= 0.0;
    let scope_blur = desktop_scope_blur(scope_height, hide_scope_blur, inset);
    let hide_mobile_blur =
        move || foot_aside() || room.is_none_or(|room| room.composer_count.get() == 0 || room.lift.get() > 0.0);
    let mobile_blur = mobile_composer_blur(hide_mobile_blur);
    let lifted = element_ref();
    if let Some(room) = room {
        hinge::bind_below(room, lifted);
    }
    let stage_beside = {
        let open = swipes.stage_open.clone();
        move || match room.and_then(|room| room.beside.get()) {
            Some(open) => open.get(),
            None => open.as_ref().is_some_and(|open| open()),
        }
    };
    let columns = computed(move || match room::panes() {
        true => hinge::columns_in(room::fold_posture(), side(), stage_beside()),
        false => hinge::columns_in(room::FoldPosture::Flat, false, false),
    });
    let page_ends = move || room.map_or(0.0, Underneath::page_ends);
    let side_ends = {
        let shelf = hinge::shelf();
        move || shelf().under()
    };
    let around_fold = element_ref();
    hinge::follows_fold(around_fold);
    let below = view()
        .absolute()
        .right_0()
        .style_with(move |s| s.left(px(columns.get().lead)).bottom(px(room.map_or(0.0, Underneath::held_at))))
        .pointer_events(PointerEvents::BoxNone)
        .element_ref(&lifted)
        .child(scope_blur)
        .child(mobile_blur)
        .child(over)
        .child(foot);
    let typing = || keyboard_height().0 > 0.0;
    let status = use_context::<WindowStatus>().map(|status| {
        let row = view().style_when(typing, |s| s.hidden()).child((status.render)());
        measured(room.map(|room| room.status), row)
    });
    let all = match top {
        Top::Split { lead, pane: pane_row } if room::panes() => {
            split_frame(lead, pane_row, sub, inbox, pane, side, stage, stage_full, below, status, cover, swipes)
        }
        top => {
            let body = if room::panes() {
                if let Some(room) = room {
                    let from = move || safe_area().left.0 + columns.get().before_pane(side());
                    room.pane_from.set(Some(computed(from)));
                }
                let list_divider = (!is_desktop()).then(|| {
                    view()
                        .absolute()
                        .right_0()
                        .top(move || px(safe_area().top.0))
                        .bottom(move || px(side_ends()))
                        .w(px(1.0))
                        .style_when(move || columns.get().after_side > 0.0, |s| s.hidden())
                        .bg(crate::ui::paint::BORDER)
                        .pointer_events(PointerEvents::None)
                });
                let list = view()
                    .style_with(move |s| s.w(px(columns.get().side)).pb(px(side_ends())))
                    .flex_shrink_0()
                    .when(is_desktop(), |v| v.border_r(px(1.0)).border_color(crate::ui::paint::BORDER))
                    .when(!is_desktop(), |v| v.relative())
                    .style_when(move || !side() || stage_full(), |s| s.hidden())
                    .child(inbox)
                    .child(list_divider);
                let list = swipeable_sidebar(list, side, stage_full, swipes.on_hide_side);
                let sidebar_edge = sidebar_reveal_edge(side, stage_full, swipes.on_show_side);
                let stage_edge = stage_reveal_edge(stage_full, swipes.on_open_stage, swipes.stage_open);
                let page = view()
                    .flex_1()
                    .min_h(px(0.0))
                    .style_with(move |s| s.pl(px(columns.get().lead)).pb(px(page_ends())))
                    .child(pane);
                let beside = view()
                    .flex_1()
                    .min_w(px(0.0))
                    .relative()
                    .style_with(move |s| match columns.get().pane {
                        Some(width) => s.flex_none().basis(px(width)),
                        None => s,
                    })
                    .style_when(stage_full, |s| s.hidden())
                    .child(page)
                    .child(below)
                    .child(sidebar_edge)
                    .child(stage_edge);
                let after_side =
                    hinge::gutter("fold-after-side", move || if stage_full() { 0.0 } else { columns.get().after_side });
                let before_stage =
                    hinge::gutter(
                        "fold-before-stage",
                        move || {
                            if stage_full() { 0.0 } else { columns.get().before_stage }
                        },
                    );
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex_row()
                    .child(list)
                    .child(after_side)
                    .child(beside)
                    .child(before_stage)
                    .child(stage)
            } else {
                let page = view().flex_1().min_h(px(0.0)).style_with(move |s| s.pb(px(page_ends()))).child(inbox);
                view().flex_1().min_h(px(0.0)).relative().child(page).child(below)
            };
            let body = body.element_ref(&around_fold);
            wrap_top_bar(top, sub, body, status, cover)
        }
    };
    let accessory = use_context::<KeyboardAccessory>().map(|a| measured(room.map(|room| room.accessory), (a.render)()));
    tokens::pictured(view().flex_1().pb_keyboard()).text_color(crate::ui::paint::FOREGROUND).child(
        view()
            .flex_1()
            .min_h(px(0.0))
            .px_safe_area()
            .pb_safe_area()
            .style_when(typing, |s| s.pb(px(0.0)))
            .child(all)
            .child(accessory),
    )
}

/// A list that fills the page, named `name` for screen readers.
#[allow(dead_code)]
pub fn feed<M>(name: &'static str, content: impl IntoChild<M>) -> impl IntoElement {
    let room = hinge::covered_below();
    scrolling()
        .test_id("feed")
        .label(name)
        .fading_edge_length(touch_bottom_fade)
        .child(column(view().gap_3().child(content)).pt_1().style_with(move |s| s.pb(px(20.0 + room()))))
}

/// `body` filling the whole window, or the whole screen of a phone or a tablet, over everything,
/// on a dark ground, with `corner`'s buttons over its top right. Escape puts it away, as
/// `on_back` does. On a tabletop it stands above the fold.
#[allow(dead_code)]
pub fn filling<C, B>(
    name: &'static str,
    corner: impl IntoChild<C>,
    body: impl IntoChild<B>,
    on_back: impl Fn() + Copy + 'static,
) -> AnyElement {
    filling_with_deck(name, corner, body, None::<View>, on_back)
}

/// As [`filling`], with `deck` below the fold of a tabletop: what is pressed to work what `body`
/// shows. It is out of sight in any other posture, and under the keyboard.
pub fn filling_with_deck<C, B, D>(
    name: &'static str,
    corner: impl IntoChild<C>,
    body: impl IntoChild<B>,
    deck: impl IntoChild<D>,
    on_back: impl Fn() + Copy + 'static,
) -> AnyElement {
    let ground = overlay().inset_0().focusable(false).bg(|| tokens::ink(Ink::Scrim));
    let corner = view()
        .absolute()
        .top(move || px(8.0 + safe_area().top.0 + room::occlusion_insets().top.0))
        .right(move || px(8.0 + safe_area().right.0 + room::occlusion_insets().right.0))
        .flex_row()
        .items_center()
        .gap_2()
        .test_id("filling-corner")
        .child(corner);
    let below_fold = || match room::fold_posture() {
        room::FoldPosture::Tabletop { bottom_height, .. } => Some(bottom_height),
        _ => None,
    };
    // What the body keeps clear of the keyboard is its own.
    let under = move || {
        let hinge = room::fold_posture().hinge_height();
        below_fold().map_or(0.0, |deck| (deck + hinge - keyboard_height().0).max(0.0))
    };
    let deck = view()
        .absolute()
        .left_0()
        .right_0()
        .bottom(move || px(safe_area().bottom.0))
        .px_safe_area()
        .style_with(move |s| s.h(px(below_fold().unwrap_or(0.0))))
        .style_when(move || below_fold().is_none() || keyboard_height().0 > 0.0, |s| s.hidden())
        .test_id("filling-deck")
        .child(deck);
    let front = overlay()
        .inset_0()
        .pt_safe_area()
        .px_safe_area()
        .pb_safe_area()
        .child(view().flex_1().min_h(px(0.0)).style_with(move |s| s.pb(px(under()))).child(body))
        .child(deck)
        .child(corner);
    nsh_base::dialog()
        .label(crate::i18n::tr_or_literal(name))
        .animation(ModalAnimation::Fade)
        .presentation(ModalPresentation::FullScreen)
        .supported_orientations([Orientation::Portrait, Orientation::Landscape])
        .status_bar_translucent(true)
        .status_bar(|| StatusBarSetting::default().foreground(StatusBarStyle::Light))
        .on_cancel(on_back)
        .child(ground)
        .child(front)
        .into_element()
}

/// The room on each side of the pictures over the window, where the buttons that turn them are.
const TURNERS: f32 = 64.0;
/// The room above them, where the button that puts them away is.
const CLOSER: f32 = 52.0;

/// A conversation that follows its end as new turns arrive, and offers `Latest` when scrolled up
/// unless `hide_latest` holds (such as while quoting). `sent` counts what the person said in it,
/// `None` while it loads: saying more goes back to the end. `reading` goes elsewhere in it.
pub fn following<M>(
    reading: Reading,
    content: impl IntoChild<M>,
    sent: impl Fn() -> Option<usize> + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    hide_latest: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    following_with(reading, content, sent, live, hide_latest, || {}, true, "feed")
}

/// Like [`following`], for a session feed docked inside the Right Stage (which has its own reply
/// bar below the scroll view rather than floating the global Line over it). `on_moved` hears that
/// what shows of it changed.
pub fn following_in_stage<M>(
    content: impl IntoChild<M>,
    sent: impl Fn() -> Option<usize> + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    hide_latest: impl Fn() -> bool + Copy + 'static,
    on_moved: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    following_with(Reading::new(), content, sent, live, hide_latest, on_moved, false, "stage-session-feed")
}

#[allow(clippy::too_many_arguments)]
fn following_with<M>(
    reading: Reading,
    content: impl IntoChild<M>,
    sent: impl Fn() -> Option<usize> + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    hide_latest: impl Fn() -> bool + Copy + 'static,
    on_moved: impl Fn() + Copy + 'static,
    under_line: bool,
    test_id: &'static str,
) -> impl IntoElement {
    let counted = std::cell::Cell::new(None::<usize>);
    effect(move || {
        let Some(now) = sent() else { return };
        if counted.replace(Some(now)).is_some_and(|was| was < now) {
            reading.to_end();
        }
    });
    let room = hinge::covered_below();
    let below = move || if under_line { room() } else { 0.0 };
    let body = column(view().gap_4().child(content)).pt_1().style_with(move |s| s.pb(px(20.0 + below())));
    if under_line {
        runs_underneath(reading.list);
    }
    if let Some(kb) = crate::keybindings::current_keybindings() {
        let step = move |delta: f32| reading.step(delta);
        if under_line {
            kb.set_feed_scroll(step);
        } else {
            kb.set_stage_scroll(step);
        }
    }
    let scroll = scrolling()
        .test_id(test_id)
        .label(Tr("app.ui_layout.conversation"))
        .fading_edge_length(move || if under_line { touch_bottom_fade() } else { FadingEdge::default() });
    let scroll = reading.holds(scroll, body, hide_latest, on_moved);
    let over = scroll_to_latest_button(
        move || !reading.follows() && !hide_latest(),
        live,
        below,
        move || reading.to_end(),
        None,
    );
    view().flex_1().min_h(px(0.0)).relative().child(scroll).child(over)
}

/// Floating circular double-chevron "Scroll to the latest" control positioned centered `10pt`
/// above `below()`. Shared between the Session conversation feed and the Team Board.
pub(crate) fn scroll_to_latest_button(
    visible: impl Fn() -> bool + Copy + 'static,
    flowing: impl Fn() -> bool + Copy + 'static,
    below: impl Fn() -> f32 + Copy + 'static,
    on_press: impl Fn() + Copy + 'static,
    test_id: Option<&'static str>,
) -> View {
    let latest = when(visible, move || {
        let arrives = motion().entering(motion::line_arrives());
        let btn = nsh_base::button()
            .bind_motion(&arrives)
            .size(px(32.0))
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::CARD)
            .shadow_lg()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .focus_visible(focus_ring)
            .accessibility_label(|| Some(tr("app.ui_layout.scroll_to_the_latest")))
            .on_press(on_press)
            .nav_focus_in_scope(15, 50, false, move || {
                on_press();
                true
            })
            .child(hint_on(tr("app.ui_layout.scroll_to_the_latest"), Placement::Top))
            .child(when(flowing, || to_the_end(true)))
            .child(when(move || !flowing(), || to_the_end(false)));
        match test_id {
            Some(id) => btn.test_id(id),
            None => btn,
        }
    });
    view()
        .absolute()
        .left_0()
        .right_0()
        .style_with(move |s| s.bottom(px(10.0 + below())))
        .items_center()
        .pointer_events(PointerEvents::BoxNone)
        .child(latest)
}

/// Latest's glyph: a faint chevron over a solid one, the way on down. While the agent works the
/// faint one keeps drifting down into the solid one, as what it does arrives below.
fn to_the_end(flowing: bool) -> View {
    let faint = motion();
    if flowing && !reduce_motion() {
        let _ = faint.play(motion::arrives_below());
    }
    view()
        .relative()
        .size(px(16.0))
        .child(
            view()
                .absolute()
                .inset_0()
                .bind_motion(&faint)
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon(Icon::ChevronHigh, 16.0)),
        )
        .child(view().absolute().inset_0().child(icon(Icon::ChevronLow, 16.0)))
}

mod bar;
mod follow;
mod hinge;
mod lists;
mod menu;
mod pages;
mod pictures;
mod reading;
mod sheets;
mod stage_scroll;
pub use bar::{BarAction, BarButton, capsule, capsule_button, foot_menu_button};
pub(crate) use hinge::INBOX;
use hinge::Shelf;
pub use hinge::{book_split_in, docks_beside, fold_gutter, line_glider, room_below, spans_fold_when};
pub use lists::*;
pub use menu::{anchored_menu, anchored_menu_placed, system_menu};
pub use pages::*;
pub use pictures::*;
#[cfg(test)]
use pictures::{dismiss_exit, fitted, on_picture, picture_swiped_away};
pub use reading::{Reading, Seen};
pub use sheets::*;
pub use stage_scroll::*;

#[cfg(test)]
mod tests;
