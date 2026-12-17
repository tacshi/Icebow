use std::time::Duration;

use nsh_base::{ButtonElement, Input, input, nav_page, nav_stack, tab, tabs, theme, title_bar};
use nsh_core::{
    FadingEdge, LayoutAnimation, LayoutCurve, LayoutTransition, ModalPresentation, ScrollbarSetting, StatusBarSetting,
    StatusBarStyle,
    element::{IntoChild, Orientation, desktop::current_window},
    geometry::Axis,
    prelude::*,
    time::unix_ms,
};

use super::{
    button::{
        BarButton, NavFocusable, focus_ring, hint_on, icon_button, icon_button_of, small_icon_button,
        small_icon_button_sized,
    },
    icons::{Icon, icon, icon_of},
    motion,
    status::{self, Tone},
    text::{STRONG, Type, heading, label},
    tokens::{self, Corner, Ink},
};
use crate::keybindings::NavZone;

pub fn for_form<E: IntoElement>(build: impl Fn() -> E + 'static) -> impl IntoElement {
    let form = computed(tokens::panes);
    let built = std::cell::Cell::new(false);
    dynamic(move || {
        let _form = form.get();
        if built.replace(true) {
            let arrives = LayoutTransition::new(LayoutCurve::EaseOut, motion::INSTANT);
            animate_layout(LayoutAnimation { create: Some(arrives), update: None, delete: None });
        }
        untracked(&build)
    })
}

pub fn panes() -> bool {
    tokens::panes()
}

/// What stays at the bottom over the pages (the Line): its height, and the
/// scroll views running under it, the newest on top.
#[derive(Clone, Copy)]
struct Underneath {
    room: Signal<f32>,
    scrolls: Signal<Vec<ElementRef>>,
    kept: Stored<Vec<ElementRef>>,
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
    provide_context(Underneath {
        room: signal(0.0),
        scrolls: signal(Vec::new()),
        kept: stored(Vec::new()),
        lift: signal(0.0),
        aside: signal(false),
        scope_height: signal(0.0),
        composer_count: signal(0),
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

pub fn room_below() -> impl Fn() -> f32 + Copy {
    let room = use_context::<Underneath>();
    move || room.map_or(0.0, |room| if room.aside.get() { 0.0 } else { room.room.get() })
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
    let Some(under) = use_context::<Underneath>() else { return };
    let add = move || {
        let next = under.kept.try_with(|kept| {
            if !kept.contains(&scroll) {
                kept.push(scroll);
            }
            kept.clone()
        });
        if let Some(next) = next {
            under.scrolls.try_set(next);
        }
    };
    let remove = move || {
        let left = under.kept.try_with(|kept| {
            let before = kept.len();
            kept.retain(|one| *one != scroll);
            (kept.len() != before).then(|| kept.clone())
        });
        if let Some(Some(left)) = left {
            under.scrolls.try_set(left);
        }
    };
    if let Some(active) = crate::keybindings::PaneActive::current() {
        effect(move || {
            if active.get() {
                add();
            } else {
                remove();
            }
        });
    } else {
        add();
    }
    cleanup(remove);
}

/// The keyboard leaves no room for the bar above what stays underneath.
fn squeezed() -> impl Fn() -> bool + Copy {
    let room = room_below();
    move || {
        let typing = keyboard_height().0;
        typing > 0.0 && window().height.0 - safe_area().top.0 - typing < BAR + room()
    }
}

pub fn kept_in_view<M>(content: impl IntoChild<M>) -> View {
    let room = room_below();
    let reach = element_ref();
    let laid_out = signal(false);
    effect(move || {
        let typing = keyboard_height().0 > 0.0;
        if laid_out.get() {
            let nearest = RevealOptions::default().vertical(ScrollAlignment::Nearest);
            reach.reveal(nearest.animated(!typing && !reduce_motion()));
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
    if tokens::fingers() { Type::Step } else { Type::Meta }
}

pub fn group<M>(
    name: &'static str,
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
    let head_h = tokens::section_header_height();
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
                .text_color(|| theme().muted_foreground),
        )
        .child(when(
            move || count() > 0,
            move || {
                label(move || SharedString::from(count().to_string()), step)
                    .tabular_nums()
                    .flex_shrink_0()
                    .text_color(|| theme().muted_foreground)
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
        when(move || count() == 0, move || label(words, step).px_2p5().pb_1p5().text_color(|| theme().muted_foreground))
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
    view().h(px(BAR.max(tokens::touch_target()))).items_center().justify_center().child(build_sidebar_tabs(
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
        .h(px(BAR.max(tokens::touch_target())))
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
    } else if is_desktop() && !tokens::fingers() {
        26.0
    } else {
        tokens::control() - pad * 2.0
    };
    let text_step = if !in_nav_bar && is_desktop() && !tokens::fingers() { Type::Meta } else { Type::Step };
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
        let reach_y = ((tokens::touch_target() - seg_h) / 2.0).max(0.0);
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
        .when(!in_nav_bar, |v| v.rounded(|| tokens::corner(Corner::Small)))
        .bg(|| tokens::ink(Ink::SegmentActive))
        .shadow_sm()
        .bind_translate_x(&slide_x);

    let sessions_tab = tab()
        .test_id("sidebar-tab-sessions")
        .selected(move || !selected.get())
        .accessibility_label("Sessions")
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
        .when(!in_nav_bar, |t| t.rounded(|| tokens::corner(Corner::Small)))
        .when(tab_hit_slop.is_some(), |t| t.hit_slop(tab_hit_slop.unwrap()))
        .text_color(|| theme().muted_foreground)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .style_when(move || !selected.get(), |s| s.text_color(|| theme().foreground))
        .child(
            label("Sessions", text_step)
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
                .bg(|| tokens::ink(Ink::AttentionWash))
                .child(
                    label(text_val, Type::Micro)
                        .tabular_nums()
                        .font_weight(STRONG)
                        .text_color(|| tokens::ink(Ink::AttentionText)),
                )
                .into_element(),
            Tone::Live => view()
                .test_id("sidebar-tab-rex-badge")
                .px_1p5()
                .py_0p5()
                .rounded_full()
                .bg(|| tokens::ink(Ink::LiveWash))
                .child(
                    label(text_val, Type::Micro)
                        .tabular_nums()
                        .font_weight(STRONG)
                        .text_color(|| tokens::ink(Ink::Live)),
                )
                .into_element(),
            Tone::Neutral => label(text_val, Type::Micro)
                .test_id("sidebar-tab-rex-badge")
                .tabular_nums()
                .text_color(|| theme().muted_foreground)
                .into_element(),
        }))
    });

    let rex_spoken = move || match badge_memo.get() {
        Some(SidebarTabBadge { count, tone: Tone::Attention }) if count > 0 => {
            SharedString::from(format!("Rex, {count} need attention"))
        }
        Some(SidebarTabBadge { count, tone: Tone::Live }) if count > 0 => {
            SharedString::from(format!("Rex, {count} working"))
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
        .when(!in_nav_bar, |t| t.rounded(|| tokens::corner(Corner::Small)))
        .when(tab_hit_slop.is_some(), |t| t.hit_slop(tab_hit_slop.unwrap()))
        .text_color(|| theme().muted_foreground)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .style_when(move || selected.get(), |s| s.text_color(|| theme().foreground))
        .child(
            label("Rex", text_step)
                .number_of_lines(1_u32)
                .style_with(move |s| s.font_weight(if selected.get() { STRONG } else { FontWeight::MEDIUM })),
        )
        .child(badge_view);

    let track = tabs()
        .test_id("sidebar-tabs")
        .orientation(Some(Axis::Horizontal))
        .accessibility_label("Sidebar view")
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
        track.self_stretch().rounded(|| tokens::corner(Corner::Medium))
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
    let head_h = tokens::section_header_height();
    let ink = move || if count() == 0 { Tone::Neutral.ink() } else { tone.ink() };
    let head_left =
        view().flex_row().items_center().gap_1p5().child(label(name, step).font_weight(STRONG).text_color(ink)).child(
            when(
                move || count() > 0,
                move || {
                    label(move || SharedString::from(count().to_string()), step)
                        .tabular_nums()
                        .text_color(|| theme().muted_foreground)
                },
            ),
        );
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
            move || label(words, Type::Step).px_3p5().pb_1p5().text_color(|| theme().muted_foreground),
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
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .min_h(px(if tokens::fingers() { tokens::small() } else { 0.0 }))
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .hover(|s| {
            s.bg(|| if is_desktop() && tokens::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted })
        })
        .active(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            Some(SharedString::from(format!("{name}: {}, {}", count(), if open() { "shown" } else { "folded" })))
        })
        .on_press(on_toggle)
        .child(icon_of(move || if open() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0))
        .child(label(name, step).font_weight(STRONG))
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
/// prefix (`Icebow/`) wears that project's colour (or a Rex server prefix with a Rex mark).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BarTitle {
    pub project: Option<SharedString>,
    pub text: SharedString,
    pub rex: bool,
    pub loading: bool,
}

impl BarTitle {
    pub fn plain(text: impl Into<SharedString>) -> Self {
        Self { project: None, text: text.into(), rex: false, loading: false }
    }

    pub fn loading(text: impl Into<SharedString>) -> Self {
        Self { project: None, text: text.into(), rex: false, loading: true }
    }

    pub fn in_project(project: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self { project: Some(project.into()), text: text.into(), rex: false, loading: false }
    }

    pub fn rex(host: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        let host: SharedString = host.into();
        let project = (!host.is_empty()).then_some(host);
        Self { project, text: text.into(), rex: true, loading: false }
    }

    pub fn full(&self) -> SharedString {
        match &self.project {
            Some(project) => format!("{project}/{}", self.text).into(),
            None => self.text.clone(),
        }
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
    let is_loading = computed(move || title.with(|title| title.loading));
    let prefix =
        text(move || project.get().unwrap_or_default()).style_with(move |s| match (is_rex.get(), project.get()) {
            (true, Some(_)) => s.font_weight(FontWeight::MEDIUM).text_color(|| theme().muted_foreground),
            (false, Some(project)) => s.text_color(paint(&project)),
            (_, None) => s,
        });
    let slash =
        text(move || if project.with(Option::is_some) { " / " } else { "" }).text_color(|| theme().muted_foreground);
    let rest = text(move || title.with(|title| title.text.clone()));
    let words = label("", step)
        .number_of_lines(1)
        .flex_shrink(1.0)
        .min_w_0()
        .style_with(move |s| {
            let loading = is_loading.get();
            let s = s.font_weight(if loading { FontWeight::MEDIUM } else { STRONG });
            if quiet() || loading {
                s.text_color(|| theme().muted_foreground)
            } else {
                s.text_color(|| theme().foreground)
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
            return Some(untracked(|| {
                view()
                    .size(px(side))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .text_color(|| theme().muted_foreground)
                    .child(icon(Icon::Rex, (side - 4.0).max(13.0)))
                    .into_element()
            }));
        }
        project.get().map(|project| untracked(|| status::project_mark(&project, bar_tile(step)).into_element()))
    });
    view().flex_row().items_center().gap_2().min_w_0().child(mark).child(words)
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
        move || !tokens::compact() && has_title(),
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
        .border_color(|| theme().border)
        .child(bar_row(lead, title, quiet, extra, trail))
        .into_element()
}

fn column<M>(content: impl IntoChild<M>) -> View {
    view().items_center().px(px(tokens::inset())).child(view().w_full().max_w(px(tokens::COLUMN)).child(content))
}

/// Like [`column`], for floating overlays over a pane: both the centering outer row and the
/// centered max-width column pass empty-area touches through to the pane underneath.
fn overlay_column<M>(content: impl IntoChild<M>) -> View {
    view()
        .items_center()
        .px(px(tokens::inset()))
        .pointer_events(PointerEvents::BoxNone)
        .child(view().w_full().max_w(px(tokens::COLUMN)).pointer_events(PointerEvents::BoxNone).child(content))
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
            .bg(|| theme().background.opacity(MOBILE_BLUR_TINT))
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
            .bg(|| theme().background.opacity(SCOPE_BLUR_TINT))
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
            .gradient_from(|| theme().background.opacity(0.0))
            .gradient_via(|| theme().background.opacity(0.55))
            .gradient_via_position(Percentage(0.6))
            .gradient_to(|| theme().background)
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
    let slide_left = drag_x.node().interpolate(&[-INBOX, 0.0], &[-INBOX, 0.0]);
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
    (!is_desktop()).then_some(on_show_side).flatten().map(|on_show_side| {
        when(
            move || !side() && !stage_full(),
            move || {
                let show = on_show_side.clone();
                view()
                    .absolute()
                    .left_0()
                    .top(move || px(above()))
                    .bottom_0()
                    .w(px(24.0))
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
    (!is_desktop()).then(|| on_open_stage.zip(stage_open)).flatten().map(|(on_open_stage, is_stage_open)| {
        when(
            move || !is_stage_open() && !stage_full(),
            move || {
                let open = on_open_stage.clone();
                view()
                    .absolute()
                    .right_0()
                    .top(move || px(above()))
                    .bottom_0()
                    .w(px(24.0))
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
    cover: impl IntoChild<C>,
) -> View {
    let sub_wrap = sub.map(|el| view().flex_shrink_0().style_when(squeezed(), |s| s.hidden()).child(el));
    match top {
        Top::Own(bar) => {
            let bar = view().flex_shrink_0().style_when(squeezed(), |s| s.hidden()).child(bar);
            let stacked_body = view().flex_1().min_h(px(0.0)).child(sub_wrap).child(body);
            let body = view().flex_1().min_h(px(0.0)).relative().child(stacked_body).child(cover);
            view().flex_1().min_h(px(0.0)).pt_safe_area().child(bar).child(body)
        }
        Top::Split { pane, .. } => {
            let bar = title_bar().h(px(BAR)).border_b(px(1.0)).border_color(|| theme().border).child(pane);
            let bar = view().flex_shrink_0().style_when(squeezed(), |s| s.hidden()).child(bar);
            let stacked_body = view().flex_1().min_h(px(0.0)).child(sub_wrap).child(body);
            let body = view().flex_1().min_h(px(0.0)).relative().child(stacked_body).child(cover);
            view().flex_1().min_h(px(0.0)).pt_safe_area().child(bar).child(body)
        }
        Top::System => {
            let under = view().flex_1().min_h(px(0.0)).relative().pointer_events(PointerEvents::BoxNone).child(cover);
            let lid = view().absolute().inset_0().pt_safe_area().pointer_events(PointerEvents::BoxNone).child(under);
            view().flex_1().min_h(px(0.0)).relative().child(body).child(lid)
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
                drop(set_timeout(Duration::from_millis(motion::BASE as u64), move || {
                    let current = hide_gen.try_with(|g| *g);
                    if current == Some(epoch) && !side_shown.get_untracked() {
                        let _ = on_screen.try_set(false);
                    }
                }));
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
        .bg(|| tokens::ink(Ink::Sidebar))
        .border_r(px(1.0))
        .border_color(|| theme().border)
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
        .border_color(|| theme().border)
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
    view().flex_1().min_h(px(0.0)).pt_safe_area().relative().child(pinned_lead).child(split).child(cover_layer)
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
    let inset = tokens::inset();
    let room = use_context::<Underneath>();
    let over = overlay_column(view().relative().pointer_events(PointerEvents::BoxNone).child(
        view().absolute().left_0().right_0().bottom(px(0.0)).pointer_events(PointerEvents::BoxNone).child(over),
    ))
    .h(px(0.0));
    let foot_aside = move || room.is_some_and(|room| room.aside.get());
    let edge = move || {
        if foot_aside() { None } else { room.and_then(|room| room.scrolls.with(|scrolls| scrolls.last().copied())) }
    };
    let phone_foot = !is_desktop() && !tokens::panes();
    let foot = overlay_column(foot)
        .pt(px(if phone_foot { 4.0 } else { 8.0 }))
        .pb(px(if phone_foot { 6.0 } else { inset }))
        .pointer_events(move || if foot_aside() { PointerEvents::None } else { PointerEvents::BoxNone })
        .scroll_edge_element(edge, ScrollEdge::Bottom)
        .on_layout(move |bounds: &Bounds<Points>| {
            if let Some(room) = room {
                room.room.set(bounds.size.height.0);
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
        let was = std::cell::Cell::new(false);
        effect(move || {
            let up = room.lift.get() > 0.0;
            if was.replace(up) != up {
                motion::line_moves(lifted);
            }
        });
    }
    let below = view()
        .absolute()
        .left_0()
        .right_0()
        .style_with(move |s| s.bottom(px(room.map_or(0.0, |room| room.lift.get()))))
        .pointer_events(PointerEvents::BoxNone)
        .element_ref(&lifted)
        .child(scope_blur)
        .child(mobile_blur)
        .child(over)
        .child(foot);
    let all = match top {
        Top::Split { lead, pane: pane_row } if tokens::panes() => {
            split_frame(lead, pane_row, sub, inbox, pane, side, stage, stage_full, below, cover, swipes)
        }
        top => {
            let body = if tokens::panes() {
                let list = view()
                    .w(px(INBOX))
                    .flex_shrink_0()
                    .border_r(px(1.0))
                    .border_color(|| theme().border)
                    .style_when(move || !side() || stage_full(), |s| s.hidden())
                    .child(inbox);
                let list = swipeable_sidebar(list, side, stage_full, swipes.on_hide_side);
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
                view().flex_1().min_h(px(0.0)).flex_row().child(list).child(beside).child(stage)
            } else {
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .relative()
                    .child(view().flex_1().min_h(px(0.0)).child(inbox))
                    .child(below)
            };
            wrap_top_bar(top, sub, body, cover)
        }
    };
    let shown = || keyboard_height().0 > 0.0;
    let accessory = use_context::<KeyboardAccessory>().map(|a| (a.render)());
    view().flex_1().pb_keyboard().bg(|| theme().background).text_color(|| theme().foreground).child(
        view()
            .flex_1()
            .min_h(px(0.0))
            .px_safe_area()
            .pb_safe_area()
            .style_when(shown, |s| s.pb(px(0.0)))
            .child(all)
            .child(accessory),
    )
}

fn result_tile(glyph: Reactive<Icon>) -> View {
    view()
        .size(px(28.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .child(icon_of(move || glyph.get(), 15.0))
}

fn result_bar<L, M, T>(
    lead: impl IntoChild<L>,
    glyph: Option<Reactive<Icon>>,
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    middle: Option<impl IntoChild<M>>,
    tools: impl IntoChild<T>,
) -> View {
    let between = middle.is_some();
    let middle = middle.map(|middle| view().flex_1().min_w(px(0.0)).items_start().child(middle));
    let of = of.into_reactive();
    let has_of = of.clone();
    let named = if between { view().flex_shrink_0().max_w(px(220.0)) } else { view().flex_1() };
    let named = named.min_w(px(0.0)).child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1)).child(when(
        move || !has_of.get().is_empty(),
        move || {
            label(of.clone(), Type::Micro).number_of_lines(1).tabular_nums().text_color(|| theme().muted_foreground)
        },
    ));
    view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .border_b(px(1.0))
        .border_color(|| theme().border)
        .child(lead)
        .child(glyph.map(result_tile))
        .child(named)
        .child(middle)
        .child(tools)
}

/// A result over the sessions, which opens as it is made. What it shows changes in place through
/// what it is given bound (closures, signals, regions): made again, it would open again.
#[allow(dead_code)]
pub fn result_frame<T, B>(
    glyph: impl IntoReactive<Icon>,
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    body: impl IntoChild<B>,
) -> AnyElement {
    result_frame_with(glyph, name, of, None::<View>, on_back, tools, Vec::new(), body)
}

/// A result over the sessions that can expand to full screen on touch devices (e.g. an iPad sheet
/// expanding edge-to-edge for wide diffs). On desktop it already fills the window.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn result_frame_expandable<T, B>(
    glyph: impl IntoReactive<Icon>,
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_back: impl Fn() + Copy + 'static,
    full_screen: bool,
    on_toggle_full_screen: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    body: impl IntoChild<B>,
) -> AnyElement {
    if !is_desktop() {
        return result_sheet_in(
            name,
            of,
            None::<View>,
            on_back,
            tools,
            Vec::new(),
            Some((full_screen, on_toggle_full_screen)),
            body,
            Vec::new(),
        )
        .into_element();
    }
    result_frame_with(glyph, name, of, None::<View>, on_back, tools, Vec::new(), body)
}

/// A result over the sessions, as `result_frame`, with `middle` in its bar between its name and
/// its tools on a computer, or in the leading slot beside `tools` under the sheet's title bar on
/// a touch device (or below the title bar when `bar_tools` occupy the navigation bar); `bar_tools`,
/// when given, sit in the sheet's own navigation bar beside Close rather than in an extra strip
/// under it.
#[allow(clippy::too_many_arguments)]
pub fn result_frame_with<M, T, B>(
    glyph: impl IntoReactive<Icon>,
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    middle: Option<impl IntoChild<M>>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    bar_tools: Vec<BarButton>,
    body: impl IntoChild<B>,
) -> AnyElement {
    if !is_desktop() {
        return result_sheet_with(name, of, middle, on_back, tools, bar_tools, body, Vec::new()).into_element();
    }
    let opens = motion().entering(motion::result_opens());
    let back =
        icon_button(Icon::Back, "Back to sessions").on_press(on_back).nav_focus_in_trap(0, 0, false, move || {
            on_back();
            true
        });
    let bar = result_bar(back, Some(glyph.into_reactive()), name, of, middle, tools);
    view()
        .absolute()
        .inset(px(0.0))
        .bind_motion(&opens)
        .bg(|| theme().background)
        .test_id("result")
        .child(bar)
        .child(view().flex_1().min_h(px(0.0)).child(body))
        .into_element()
}

/// A result on a phone or a tablet: the system's sheet, under a bar of its
/// own naming it, what it is of and its tools above it.
fn result_sheet<T, B>(
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    body: impl IntoChild<B>,
    rests: Vec<SheetDetent>,
) -> impl IntoElement {
    result_sheet_with(name, of, None::<View>, on_back, tools, Vec::new(), body, rests)
}

#[allow(clippy::too_many_arguments)]
fn result_sheet_with<M, T, B>(
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    middle: Option<impl IntoChild<M>>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    bar_tools: Vec<BarButton>,
    body: impl IntoChild<B>,
    rests: Vec<SheetDetent>,
) -> impl IntoElement {
    result_sheet_in(name, of, middle, on_back, tools, bar_tools, None::<(bool, fn())>, body, rests)
}

#[allow(clippy::too_many_arguments)]
fn result_sheet_in<M, T, B, F>(
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    middle: Option<impl IntoChild<M>>,
    on_back: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    mut bar_tools: Vec<BarButton>,
    expandable: Option<(bool, F)>,
    body: impl IntoChild<B>,
    rests: Vec<SheetDetent>,
) -> impl IntoElement
where
    F: Fn() + Copy + 'static,
{
    let name = name.into_reactive();
    let has_bar_tools = !bar_tools.is_empty();
    let full_screen = expandable.as_ref().is_some_and(|(full, _)| *full);
    if let Some((full, toggle)) = expandable {
        let (icon, symbol, label) = if full {
            (Icon::Shrink, "arrow.down.right.and.arrow.up.left", "Exit full screen")
        } else {
            (Icon::Expand, "arrow.up.left.and.arrow.down.right", "Full screen")
        };
        bar_tools.push(BarButton::new("toggle-full-screen", icon, symbol, move || label.into(), toggle));
    }
    let close = BarButton::new("close-result", Icon::Close, "xmark", || "Back to sessions".into(), on_back);
    bar_tools.push(close);
    let (lead, below) = if !has_bar_tools { (middle, None) } else { (None, middle) };
    let head = (!has_bar_tools).then(|| {
        let of = of.into_reactive();
        let has_of = of.clone();
        let of = when(
            move || !has_of.get().is_empty(),
            move || {
                label(of.clone(), Type::Micro)
                    .flex_1()
                    .min_w(px(0.0))
                    .number_of_lines(1)
                    .tabular_nums()
                    .text_color(|| theme().muted_foreground)
            },
        );
        let left = match lead {
            Some(lead) => view().flex_1().min_w(px(0.0)).flex_row().items_center().gap_2().child(lead).child(of),
            None => view().flex_1().min_w(px(0.0)).child(of),
        };
        view().flex_row().items_center().gap_2().px_4().pt_1().pb_2().child(left).child(tools)
    });
    let middle = below.map(|middle| view().flex_shrink_0().child(middle));
    let shown = || keyboard_height().0 > 0.0;
    let inner = view()
        .flex_1()
        .min_h(px(0.0))
        .px_safe_area()
        .pb_safe_area()
        .style_when(shown, |s| s.pb(px(0.0)))
        .test_id("result")
        .child(head)
        .child(middle)
        .child(view().flex_1().min_h(px(0.0)).child(body));
    let content =
        view().flex_1().min_h(px(0.0)).pb_keyboard().when(full_screen, |v| v.bg(|| theme().background)).child(inner);
    let page = stacked("result", Some(PageBar::new(move || name.get()).trail(bar_tools)), on_back, content);
    let presentation = if full_screen { ModalPresentation::FullScreen } else { ModalPresentation::PageSheet };
    nsh_base::dialog()
        .presentation(presentation)
        .grabber(!full_screen && rests.len() > 1)
        .detents(if full_screen { Vec::new() } else { rests })
        .test_id("sheet")
        .on_cancel(on_back)
        .child(stack(page, None::<View>))
}

/// Safe-area and keyboard insets for one page inside a mobile/tablet result sheet.
pub fn sheet_page_body<B>(body: impl IntoChild<B>) -> View {
    let shown = || keyboard_height().0 > 0.0;
    let inner =
        view().flex_1().min_h(px(0.0)).px_safe_area().pb_safe_area().style_when(shown, |s| s.pb(px(0.0))).child(body);
    view().flex_1().min_h(px(0.0)).pb_keyboard().child(inner)
}

/// A touch result sheet hosting a native [`nav_stack`] (`root` with optional pushed `over` page),
/// so pushed detail screens get native iOS swipe-back while pull-down dismisses the sheet.
pub fn result_sheet_stack<O>(
    root: NavPage,
    over: impl IntoChild<O>,
    on_close: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    nsh_base::dialog()
        .presentation(ModalPresentation::PageSheet)
        .test_id("sheet")
        .on_cancel(on_close)
        .child(view().flex_1().min_h(px(0.0)).test_id("result").child(stack(root, over)))
}

const DIALOG: f32 = 520.0;

/// A dialog titled `name`. `of` is a quiet second line for what the title does not say (an account,
/// a session); empty, it is not shown.
pub fn dialog_frame<B>(
    name: impl Into<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_close: impl Fn() + Copy + 'static,
    body: impl IntoChild<B>,
) -> AnyElement {
    dialog_frame_with(name, of, on_close, None::<View>, body)
}

pub fn dialog_frame_with<T, B>(
    name: impl Into<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_close: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    body: impl IntoChild<B>,
) -> AnyElement {
    let name: SharedString = name.into();
    if !is_desktop() {
        let body = scroll().flex_1().label(name.clone()).child(body);
        let rests = vec![SheetDetent::Medium, SheetDetent::Large];
        return result_sheet(name, of, on_close, tools, body, rests).into_element();
    }
    let close = small_icon_button(Icon::Close, || "Close".into()).on_press(on_close).nav_focus_in_trap(
        0,
        900,
        false,
        move || {
            on_close();
            true
        },
    );
    let actions = view().flex_row().items_center().gap_1().child(tools).child(close);
    let card = view()
        .w(|| px(tokens::floating(DIALOG)))
        .max_h(|| relative(if tokens::compact() { 0.85 } else { 0.8 }))
        .overflow_hidden()
        .rounded(|| tokens::corner(Corner::Large))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .shadow_xl()
        .test_id("dialog")
        .child(result_bar(None::<View>, None, name.clone(), of, None::<View>, actions).pl(px(tokens::inset())))
        .child(scroll().flex_shrink(1.0).min_h(px(0.0)).label(name.clone()).child(body));
    let backdrop = overlay()
        .inset_0()
        .focusable(false)
        .bg(|| tokens::ink(Ink::Scrim).opacity(0.45))
        .test_id("backdrop")
        .on_press(on_close);
    let middle = view()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(tokens::MARGIN))
        .pointer_events(PointerEvents::BoxNone)
        .child(card);
    let room = overlay()
        .inset_0()
        .pt_safe_area()
        .px_safe_area()
        .pb_safe_area()
        .pointer_events(PointerEvents::BoxNone)
        .child(middle);
    nsh_base::dialog()
        .label(name)
        .animation(ModalAnimation::Fade)
        .on_cancel(on_close)
        .child(backdrop)
        .child(room)
        .into_element()
}

const INBOX: f32 = 320.0;

/// Distance (in points) a mobile session list must be pulled past its top to open the Command Palette.
pub(crate) const PULL_COMMAND_THRESHOLD: f32 = 56.0;

fn ends() -> View {
    view().min_h(relative(1.0)).pt_1().justify_between().gap_3()
}

/// Wraps a vertical `Scroll` with a Spotlight-style pull-down gesture that reveals a centered `⌘`
/// pill in the exposed gap and invokes `on_pull` on release past [`PULL_COMMAND_THRESHOLD`].
fn pull_command_wrap(list: Scroll, on_pull: impl Fn() + 'static) -> View {
    let pull = animated_value(0.0);
    let refreshing = signal(false);
    let pill_opacity = pull.node().interpolate(&[8.0, 24.0], &[0.0, 1.0]);
    let pill_scale = pull.node().interpolate(&[8.0, PULL_COMMAND_THRESHOLD], &[0.8, 1.0]);
    let pill_y = pull.node().interpolate(&[0.0, PULL_COMMAND_THRESHOLD, 120.0], &[-14.0, 12.0, 32.0]);
    let armed_opacity = pull.node().interpolate(&[PULL_COMMAND_THRESHOLD - 10.0, PULL_COMMAND_THRESHOLD], &[0.0, 1.0]);

    let pill = view()
        .test_id("pull-command-pill")
        .relative()
        .w(px(64.0))
        .h(px(32.0))
        .rounded_full()
        .overflow_hidden()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted)
        .text_color(|| theme().muted_foreground)
        .shadow_sm()
        .bind_opacity(&pill_opacity)
        .bind_translate_y(&pill_y)
        .child(icon(Icon::Command, 16.0))
        .child(
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .bg(|| theme().primary)
                .text_color(|| theme().primary_foreground)
                .bind_opacity(&armed_opacity)
                .child(icon(Icon::Command, 16.0)),
        );
    let pill = if reduce_motion() { pill } else { pill.bind_scale(&pill_scale) };
    let indicator = view()
        .test_id("pull-command-indicator")
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .items_center()
        .pointer_events(PointerEvents::None)
        .accessibility_elements_hidden(true)
        .child(pill);

    let list = list
        .pull_value(&pull)
        .refresh_indicator(Some(px(PULL_COMMAND_THRESHOLD)))
        .refreshing(move || refreshing.get())
        .on_refresh(move || {
            if !refreshing.get_untracked() {
                refreshing.set(true);
                haptic(Haptic::Impact(HapticImpact::Light));
                on_pull();
                set_timeout(Duration::from_millis(32), move || {
                    let _ = refreshing.try_set(false);
                });
            }
        });

    view().flex_1().min_h(px(0.0)).relative().overflow_hidden().child(list).child(indicator)
}

fn side_list_inner<H, G, D, F, P>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    foot: impl IntoChild<F>,
    on_pull_command: Option<P>,
) -> impl IntoElement
where
    P: Fn() + 'static,
{
    let list = scrolling()
        .flex_1()
        .min_h(px(0.0))
        .test_id("inbox")
        .label("Sessions")
        .child(ends().px_2().pb_1().child(groups).child(folds));
    let body = match on_pull_command {
        Some(on_pull) => pull_command_wrap(list, on_pull).into_element(),
        None => list.into_element(),
    };
    let foot = view().flex_row().items_center().px_2().py_2().child(foot);
    view().flex_1().min_h(px(0.0)).child(view().px_2().child(head)).child(body).child(foot)
}

pub fn side_list<H, G, D, F>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    foot: impl IntoChild<F>,
) -> impl IntoElement {
    side_list_inner(head, groups, folds, foot, None::<fn()>)
}

pub fn side_list_with_pull<H, G, D, F>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    foot: impl IntoChild<F>,
    on_pull_command: impl Fn() + 'static,
) -> impl IntoElement {
    side_list_inner(head, groups, folds, foot, Some(on_pull_command))
}

fn column_list_inner<H, G, D, P>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    on_pull_command: Option<P>,
) -> impl IntoElement
where
    P: Fn() + 'static,
{
    let measure = || view().w_full().max_w(px(tokens::COLUMN));
    let room = room_below();
    let head = view().items_center().px(px(tokens::inset())).child(measure().child(head));
    let list = ends().items_center().px(px(tokens::inset())).style_with(move |s| s.pb(px(20.0 + room())));
    let scrolled = element_ref();
    runs_underneath(scrolled);
    let list = scrolling()
        .test_id("feed")
        .label("Sessions")
        .element_ref(&scrolled)
        .fading_edge_length(touch_bottom_fade)
        .child(list.child(measure().child(groups)).child(measure().child(folds)));
    let body = match on_pull_command {
        Some(on_pull) => pull_command_wrap(list, on_pull).into_element(),
        None => list.into_element(),
    };
    view().flex_1().min_h(px(0.0)).child(head).child(body)
}

pub fn column_list<H, G, D>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
) -> impl IntoElement {
    column_list_inner(head, groups, folds, None::<fn()>)
}

pub fn column_list_with_pull<H, G, D>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    on_pull_command: impl Fn() + 'static,
) -> impl IntoElement {
    column_list_inner(head, groups, folds, Some(on_pull_command))
}

const SEARCHES: &str = "Search sessions";

/// The frame of a field that searches a list, its glyph first.
fn search_frame() -> View {
    view()
        .h(px(tokens::control()))
        .flex_row()
        .items_center()
        .gap_1p5()
        .pl_2p5()
        .pr_0p5()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Search, 15.0)))
}

/// What is typed to search a list, asking for it as `asks` and `named` so for screen readers;
/// `on_key` hears the keys pressed in it.
fn search_input(
    at: ElementRef,
    asks: impl IntoReactive<String>,
    named: impl IntoReactive<SharedString>,
    typed: impl Fn() -> String + 'static,
    on_type: impl Fn(String) + 'static,
    on_key: impl Fn(&str) + 'static,
) -> Input {
    input()
        .element_ref(&at)
        .test_id("search")
        .value(typed)
        .on_change(move |text: &str| on_type(text.to_owned()))
        .on_key_press(move |key: &str| on_key(key))
        .placeholder(asks)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(named)
        .return_key_type(ReturnKeyType::Search)
        .auto_correct(false)
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
}

/// Escape ends the search.
fn escape_ends(on_end: impl Fn() + 'static) -> impl Fn(&str) {
    move |key| {
        if key == "Escape" {
            on_end();
        }
    }
}

fn stop_searching(on_end: impl Fn() + Copy + 'static) -> ButtonElement {
    small_icon_button_sized(Icon::Close, tokens::control() - 6.0, || "Stop searching".into())
        .on_press(on_end)
        .nav_focus_in_scope(1, 50, false, move || {
            on_end();
            true
        })
}

/// The field that searches a list, brought by a button: it takes the keyboard as it comes, and its
/// cross puts it away.
pub fn search_field(
    at: ElementRef,
    typed: impl Fn() -> String + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
) -> View {
    search_frame()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .focus_within(|s| s.border_color(|| theme().ring))
        .child(search_input(at, SEARCHES, SEARCHES, typed, on_type, escape_ends(on_end)).auto_focus(true))
        .child(stop_searching(on_end))
}

/// The field that searches the sidebar list, always at its top: quiet until focused or typed in,
/// with a reactive placeholder and screen-reader label (`Search` / `Search Rex`).
pub fn side_search_with(
    at: ElementRef,
    placeholder: impl Fn() -> SharedString + Copy + 'static,
    named: impl Fn() -> SharedString + Copy + 'static,
    typed: impl Fn() -> String + Copy + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
) -> View {
    search_frame()
        .border_color(|| theme().border.opacity(0.0))
        .hover(|s| {
            s.bg(|| if is_desktop() && tokens::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted })
        })
        .focus_within(|s| s.bg(|| theme().card).border_color(|| theme().ring))
        .child(
            search_input(at, move || placeholder().to_string(), named, typed, on_type, escape_ends(on_end))
                .submit_behavior(SubmitBehavior::Submit),
        )
        .child(when(move || !typed().is_empty(), move || stop_searching(on_end)))
}

/// A field that searches, called `named` for screen readers: quiet, its glyph and Search, until it
/// is pointed at or typed in. Its cross, there while something is typed, clears it.
pub fn quiet_search(
    at: ElementRef,
    named: &'static str,
    typed: impl Fn() -> String + Copy + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
) -> View {
    keyed_search(at, named, typed, on_type, on_end, escape_ends(on_end), false)
}

/// [`quiet_search`] whose keys go to `on_key`, Enter among them, keeping the keyboard after it;
/// it takes the keyboard as it comes when `takes`.
pub fn keyed_search(
    at: ElementRef,
    named: &'static str,
    typed: impl Fn() -> String + Copy + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
    on_key: impl Fn(&str) + 'static,
    takes: bool,
) -> View {
    search_frame()
        .border_color(|| theme().border.opacity(0.0))
        .hover(|s| s.bg(|| theme().muted))
        .focus_within(|s| s.bg(|| theme().card).border_color(|| theme().ring))
        .child(
            search_input(at, "Search", named, typed, on_type, on_key)
                .auto_focus(takes)
                .submit_behavior(SubmitBehavior::Submit),
        )
        .child(when(move || !typed().is_empty(), move || stop_searching(on_end)))
}

/// A list that fills the page, named `name` for screen readers.
#[allow(dead_code)]
pub fn feed<M>(name: &'static str, content: impl IntoChild<M>) -> impl IntoElement {
    let room = room_below();
    scrolling()
        .test_id("feed")
        .label(name)
        .fading_edge_length(touch_bottom_fade)
        .child(column(view().gap_3().child(content)).pt_1().style_with(move |s| s.pb(px(20.0 + room()))))
}

/// `body` filling the whole window, or the whole screen of a phone or a tablet, over everything,
/// on a dark ground, with `corner`'s buttons over its top right. Escape puts it away, as
/// `on_back` does.
pub fn filling<C, B>(
    name: &'static str,
    corner: impl IntoChild<C>,
    body: impl IntoChild<B>,
    on_back: impl Fn() + Copy + 'static,
) -> AnyElement {
    let ground = overlay().inset_0().focusable(false).bg(|| tokens::ink(Ink::Scrim));
    let corner = view()
        .absolute()
        .top(move || px(8.0 + safe_area().top.0))
        .right(move || px(8.0 + safe_area().right.0))
        .flex_row()
        .items_center()
        .gap_2()
        .test_id("filling-corner")
        .child(corner);
    let front = overlay()
        .inset_0()
        .pt_safe_area()
        .px_safe_area()
        .pb_safe_area()
        .child(view().flex_1().min_h(px(0.0)).child(body))
        .child(corner);
    nsh_base::dialog()
        .label(name)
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

const FOLLOWS: f32 = 40.0;
const MOVED_BY_PERSON: f64 = 600.0;

/// A conversation that follows its end as new turns arrive, and offers `Latest` when scrolled up
/// unless `hide_latest` holds (such as while quoting).
pub fn following<M>(
    content: impl IntoChild<M>,
    sent: impl Fn() -> usize + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    hide_latest: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    following_with(content, sent, live, hide_latest, true, "feed")
}

/// Like [`following`], for a session feed docked inside the Right Stage (which has its own reply
/// bar below the scroll view rather than floating the global Line over it).
pub fn following_in_stage<M>(
    content: impl IntoChild<M>,
    sent: impl Fn() -> usize + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    hide_latest: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    following_with(content, sent, live, hide_latest, false, "stage-session-feed")
}

fn following_with<M>(
    content: impl IntoChild<M>,
    sent: impl Fn() -> usize + 'static,
    live: impl Fn() -> bool + Copy + 'static,
    hide_latest: impl Fn() -> bool + Copy + 'static,
    under_line: bool,
    test_id: &'static str,
) -> impl IntoElement {
    let list = element_ref();
    let pinned = signal(true);
    let seen = std::rc::Rc::new(std::cell::Cell::new(0.0_f32));
    let max_scroll = std::rc::Rc::new(std::cell::Cell::new(0.0_f32));
    let counted = std::rc::Rc::new(std::cell::Cell::new(None::<usize>));
    effect(move || {
        let now = sent();
        if counted.replace(Some(now)).is_some_and(|was| was < now) {
            pinned.set(true);
            list.scroll_to_end(true);
        }
    });
    let room = room_below();
    let below = move || if under_line { room() } else { 0.0 };
    let last_size = std::cell::Cell::new((0.0_f32, 0.0_f32));
    let body = column(view().gap_4().child(content)).pt_1().style_with(move |s| s.pb(px(20.0 + below()))).on_layout(
        move |bounds: &Bounds<Points>| {
            let (prev_w, prev_h) = last_size.replace((bounds.size.width.0, bounds.size.height.0));
            let width_changed = prev_w > 0.0 && (prev_w - bounds.size.width.0).abs() > 0.5;
            let height_changed = prev_h > 0.0 && (prev_h - bounds.size.height.0).abs() > 0.5;
            if pinned.get_untracked() {
                list.scroll_to_end(width_changed && height_changed && motion::pane_animating());
            }
        },
    );
    let touched = std::rc::Rc::new(std::cell::Cell::new(f64::MIN));
    let (wheeled, dragged) = (touched.clone(), touched.clone());
    if under_line {
        runs_underneath(list);
        if let Some(kb) = crate::keybindings::current_keybindings() {
            let seen_scroll = seen.clone();
            let max_ref = max_scroll.clone();
            let touched_scroll = touched.clone();
            kb.set_feed_scroll(move |delta: f32| {
                touched_scroll.set(unix_ms());
                let end = max_ref.get();
                let next = (seen_scroll.get() + delta).clamp(0.0, end);
                seen_scroll.set(next);
                if end - next <= FOLLOWS {
                    pinned.set(true);
                } else if delta < 0.0 {
                    pinned.set(false);
                }
                list.scroll_to_offset(Points(next), false);
            });
        }
    }
    let max_on_scroll = max_scroll.clone();
    let scroll = scrolling()
        .test_id(test_id)
        .label("Conversation")
        .element_ref(&list)
        .fading_edge_length(move || if under_line { touch_bottom_fade() } else { FadingEdge::default() })
        .event_throttle(50.0)
        .on_wheel(move |_: &WheelEvent| wheeled.set(unix_ms()))
        .on_scroll_drag_start(move |_: &Point<Points>| dragged.set(unix_ms()))
        .on_scroll(move |moved: &ScrollEvent| {
            let end = (moved.content_size.height.0 - moved.size.height.0).max(0.0);
            max_on_scroll.set(end);
            let at = moved.offset.y.0;
            let went_up = at < seen.get() - 1.0;
            seen.set(at);
            let by_person = unix_ms() - touched.get() < MOVED_BY_PERSON;
            if end - at <= FOLLOWS {
                if !pinned.get_untracked() {
                    pinned.set(true);
                }
            } else if went_up && by_person && pinned.get_untracked() {
                pinned.set(false);
            }
        })
        .child(body);
    let latest = when(
        move || !pinned.get() && !hide_latest(),
        move || {
            let arrives = motion().entering(motion::line_arrives());
            nsh_base::button()
                .bind_motion(&arrives)
                .size(px(32.0))
                .items_center()
                .justify_center()
                .rounded_full()
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .accessibility_label(|| Some(SharedString::from("Scroll to the latest")))
                .on_press(move || {
                    pinned.set(true);
                    list.scroll_to_end(!reduce_motion());
                })
                .nav_focus_in_scope(15, 50, false, move || {
                    pinned.set(true);
                    list.scroll_to_end(!reduce_motion());
                    true
                })
                .child(hint_on("Scroll to the latest", Placement::Top))
                .child(when(live, || to_the_end(true)))
                .child(when(move || !live(), || to_the_end(false)))
        },
    );
    let over = view()
        .absolute()
        .left_0()
        .right_0()
        .style_with(move |s| s.bottom(px(10.0 + below())))
        .items_center()
        .pointer_events(PointerEvents::BoxNone);
    view().flex_1().min_h(px(0.0)).relative().child(scroll).child(over.child(latest))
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
                .text_color(|| theme().muted_foreground)
                .child(icon(Icon::ChevronHigh, 16.0)),
        )
        .child(view().absolute().inset_0().child(icon(Icon::ChevronLow, 16.0)))
}

mod pages;
mod pictures;
pub use pages::*;
pub use pictures::*;
#[cfg(test)]
use pictures::{dismiss_exit, fitted, on_picture, picture_swiped_away};

#[cfg(test)]
mod tests;
