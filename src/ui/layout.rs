use nsh_base::{ButtonElement, Input, input, nav_page, nav_stack, theme, title_bar};
use nsh_core::{
    LayoutAnimation, LayoutCurve, LayoutTransition, ModalPresentation, ScrollbarSetting, StatusBarSetting,
    StatusBarStyle,
    element::{IntoChild, Orientation},
    prelude::*,
    time::unix_ms,
};

use super::{
    button::{BarButton, focus_ring, hint_on, icon_button, icon_button_of, small_icon_button},
    icons::{Icon, icon, icon_of},
    motion,
    status::{self, Tone},
    text::{STRONG, Type, heading, label},
    tokens::{self, Corner, Ink},
};

pub fn for_form<E: IntoElement>(build: impl Fn() -> E + 'static) -> impl IntoElement {
    let form = computed(|| (tokens::compact(), tokens::panes()));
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
}

/// How far down the system's bar reaches over the pages (phones, tablets): where the content of a
/// page under it starts, measured from the top of the window.
#[derive(Clone, Copy)]
struct Overhead(Signal<f32>);

/// Keeps what stays at the bottom over the pages (the Line) and what the system's bar takes at
/// their top, for what floats over them.
pub fn leave_room_underneath() {
    provide_context(Underneath {
        room: signal(0.0),
        scrolls: signal(Vec::new()),
        kept: stored(Vec::new()),
        lift: signal(0.0),
    });
    provide_context(Overhead(signal(0.0)));
}

pub fn room_below() -> impl Fn() -> f32 + Copy {
    let room = use_context::<Underneath>();
    move || room.map_or(0.0, |room| room.room.get())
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
    under.scrolls.set(under.kept.with(|kept| {
        kept.push(scroll);
        kept.clone()
    }));
    cleanup(move || {
        let left = under.kept.try_with(|kept| {
            kept.retain(|one| *one != scroll);
            kept.clone()
        });
        if let Some(left) = left {
            under.scrolls.try_set(left);
        }
    });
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
                let arrives = motion::panel_arrives();
                for (channel, start) in arrives.start_values() {
                    lift.value(channel).set(start);
                }
                shown.set(true);
                let _ = lift.play(arrives);
            } else if shown.get() {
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

pub fn group<M>(
    name: &'static str,
    tone: Tone,
    count: impl Fn() -> usize + Copy + 'static,
    empty: Option<&'static str>,
    content: impl IntoChild<M>,
) -> View {
    let ink = move || if count() == 0 { Tone::Neutral.ink() } else { tone.ink() };
    let head = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_3p5()
        .py_1()
        .child(label(name, Type::Meta).font_weight(STRONG).text_color(ink))
        .child(when(
            move || count() > 0,
            move || {
                label(move || SharedString::from(count().to_string()), Type::Meta)
                    .text_color(|| theme().muted_foreground)
            },
        ));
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
    let head = nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_1()
        .min_h(px(if tokens::fingers() { tokens::small() } else { 0.0 }))
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            Some(SharedString::from(format!("{name}: {}, {}", count(), if open() { "shown" } else { "folded" })))
        })
        .on_press(on_toggle)
        .child(icon_of(move || if open() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0))
        .child(label(name, Type::Meta).font_weight(STRONG))
        .child(label(move || SharedString::from(count().to_string()), Type::Meta));
    view().gap_0p5().child(head).child(content)
}

pub const BAR: f32 = 44.0;

/// How far above the Line what scrolls under it starts to fade.
const FADE: f32 = 28.0;

const BESIDE: f32 = 272.0;
const CLEAR: f32 = 12.0;

/// What a bar names at its middle: a title, and optionally the project it belongs to, whose
/// prefix (`Gannet/`) wears that project's colour.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BarTitle {
    pub project: Option<SharedString>,
    pub text: SharedString,
}

impl BarTitle {
    pub fn plain(text: impl Into<SharedString>) -> Self {
        Self { project: None, text: text.into() }
    }

    pub fn in_project(project: impl Into<SharedString>, text: impl Into<SharedString>) -> Self {
        Self { project: Some(project.into()), text: text.into() }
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
    let prefix = text(move || project.get().unwrap_or_default()).style_with(move |s| match project.get() {
        Some(project) => s.text_color(paint(&project)),
        None => s,
    });
    let slash =
        text(move || if project.with(Option::is_some) { " / " } else { "" }).text_color(|| theme().muted_foreground);
    let rest = text(move || title.with(|title| title.text.clone()));
    let words = label("", step)
        .font_weight(STRONG)
        .number_of_lines(1)
        .flex_shrink(1.0)
        .min_w_0()
        .style_with(move |s| {
            if quiet() { s.text_color(|| theme().muted_foreground) } else { s.text_color(|| theme().foreground) }
        })
        .child(prefix)
        .child(slash)
        .child(rest);
    let mark = dynamic(move || {
        project.get().map(|project| untracked(|| status::project_mark(&project, bar_tile(step)).into_element()))
    });
    view().flex_row().items_center().gap_2().min_w_0().child(mark).child(words)
}

pub fn bar<L, T>(
    lead: impl IntoChild<L>,
    title: impl Fn() -> BarTitle + 'static,
    quiet: impl Fn() -> bool + 'static,
    trail: impl IntoChild<T>,
) -> impl IntoElement {
    let (lead_ends, trail_starts, room) = (signal(0.0_f32), signal(0.0_f32), signal(0.0_f32));
    let middle = (!tokens::compact()).then(|| {
        let title = computed(title);
        let clear = move || BESIDE.max(lead_ends.get() + CLEAR).max(room.get() - trail_starts.get() + CLEAR);
        let fits = move || (room.get() - 2.0 * clear()).max(0.0);
        view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::None)
            .items_center()
            .justify_center()
            .child(bar_label(title, Type::Step, quiet).style_with(move |s| s.max_w(px(fits()))))
    });
    let leading = view()
        .flex_row()
        .items_center()
        .child(lead)
        .on_layout(move |bounds: &Bounds<Points>| lead_ends.set(bounds.origin.x.0 + bounds.size.width.0));
    let trailing = view()
        .flex_row()
        .items_center()
        .gap_1()
        .child(trail)
        .on_layout(move |bounds: &Bounds<Points>| trail_starts.set(bounds.origin.x.0));
    let row = view()
        .flex_1()
        .h_full()
        .flex_row()
        .items_center()
        .px_3()
        .child(leading)
        .child(view().flex_1())
        .child(trailing)
        .on_layout(move |bounds: &Bounds<Points>| room.set(bounds.size.width.0));
    title_bar().h(px(BAR)).border_b(px(1.0)).border_color(|| theme().border).child(middle).child(row)
}

fn column<M>(content: impl IntoChild<M>) -> View {
    view().items_center().px(px(tokens::inset())).child(view().w_full().max_w(px(tokens::COLUMN)).child(content))
}

/// What stands at the top of the frame: the app's own bar, or the system's
/// over each page of the stacks (phones and tablets). Under the system's,
/// the stacks reach the top of the screen, and what lies over them stays
/// below the status bar.
pub enum Top<B> {
    Own(B),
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
    frame_with_swipes(top, inbox, pane, side, stage, stage_full, over, foot, cover, PaneSwipes::default())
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
    let inset = tokens::inset();
    let room = use_context::<Underneath>();
    let over =
        column(view().relative().child(view().absolute().left_0().right_0().bottom(px(0.0)).child(over))).h(px(0.0));
    let edge = move || room.and_then(|room| room.scrolls.with(|scrolls| scrolls.last().copied()));
    let foot = column(foot)
        .pt_2()
        .pb(px(inset))
        .pointer_events(PointerEvents::BoxNone)
        .scroll_edge_element(edge, ScrollEdge::Bottom)
        .on_layout(move |bounds: &Bounds<Points>| {
            if let Some(room) = room {
                room.room.set(bounds.size.height.0);
            }
        });
    // On a touch screen what scrolls under the Line fades out before it, and
    // nothing shows between its chips.
    let fade = (!is_desktop()).then(|| {
        view()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .top(px(-FADE))
            .pointer_events(PointerEvents::None)
            .bg_linear_to_b()
            .gradient_from(|| theme().background.opacity(0.0))
            .gradient_via(|| theme().background)
            .gradient_via_position(Percentage(0.25))
            .gradient_to(|| theme().background)
    });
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
        .child(fade)
        .child(over)
        .child(foot);
    let body = if tokens::panes() {
        let list = view()
            .w(px(INBOX))
            .flex_shrink_0()
            .border_r(px(1.0))
            .border_color(|| theme().border)
            .style_when(move || !side() || stage_full(), |s| s.hidden())
            .child(inbox);
        let list = if !is_desktop()
            && let Some(on_hide_side) = swipes.on_hide_side
        {
            let drag_x = animated_value(0.0);
            let slide_left = drag_x.node().interpolate(&[-INBOX, 0.0], &[-INBOX, 0.0]);
            list.test_id("sidebar-pane")
                .bind_translate_x(&slide_left)
                .pan_values(Some(&drag_x), None)
                .pan_activation(
                    PanActivation::default()
                        .direction(PanDirection::Left)
                        .active_offset_x(px(14.0))
                        .fail_offset_y(px(10.0)),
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
        } else {
            list
        };
        let above = room_above();
        let sidebar_edge = (!is_desktop()).then_some(swipes.on_show_side).flatten().map(|on_show_side| {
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
        });
        let stage_edge = (!is_desktop())
            .then(|| swipes.on_open_stage.zip(swipes.stage_open))
            .flatten()
            .map(|(on_open_stage, is_stage_open)| {
                let is_open_check = is_stage_open.clone();
                when(
                    move || !is_open_check() && !stage_full(),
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
            });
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
        view().flex_1().min_h(px(0.0)).relative().child(view().flex_1().min_h(px(0.0)).child(inbox)).child(below)
    };
    let all = match top {
        Top::Own(bar) => {
            let bar = view().flex_shrink_0().style_when(squeezed(), |s| s.hidden()).child(bar);
            let body = view().flex_1().min_h(px(0.0)).relative().child(body).child(cover);
            view().flex_1().min_h(px(0.0)).pt_safe_area().child(bar).child(body)
        }
        Top::System => {
            let under = view().flex_1().min_h(px(0.0)).relative().pointer_events(PointerEvents::BoxNone).child(cover);
            let lid = view().absolute().inset_0().pt_safe_area().pointer_events(PointerEvents::BoxNone).child(under);
            view().flex_1().min_h(px(0.0)).relative().child(body).child(lid)
        }
    };
    let shown = || keyboard_height().0 > 0.0;
    view()
        .flex_1()
        .pb_keyboard()
        .bg(|| theme().background)
        .text_color(|| theme().foreground)
        .child(view().flex_1().px_safe_area().pb_safe_area().style_when(shown, |s| s.pb(px(0.0))).child(all))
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
#[allow(clippy::too_many_arguments)]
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
    let back = icon_button(Icon::Back, "Back to sessions").on_press(on_back);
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
    let inner = view()
        .flex_1()
        .min_h(px(0.0))
        .px_safe_area()
        .pb_safe_area()
        .style_when(shown, |s| s.pb(px(0.0)))
        .child(body);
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

pub fn dialog_frame<B>(
    name: &'static str,
    of: impl IntoReactive<SharedString>,
    on_close: impl Fn() + Copy + 'static,
    body: impl IntoChild<B>,
) -> AnyElement {
    dialog_frame_with(name, of, on_close, None::<View>, body)
}

pub fn dialog_frame_with<T, B>(
    name: &'static str,
    of: impl IntoReactive<SharedString>,
    on_close: impl Fn() + Copy + 'static,
    tools: impl IntoChild<T>,
    body: impl IntoChild<B>,
) -> AnyElement {
    if !is_desktop() {
        let body = scroll().flex_1().label(name).child(body);
        let rests = vec![SheetDetent::Medium, SheetDetent::Large];
        return result_sheet(name, of, on_close, tools, body, rests).into_element();
    }
    let close = small_icon_button(Icon::Close, || "Close".into()).on_press(on_close);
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
        .child(result_bar(None::<View>, None, name, of, None::<View>, actions).pl(px(tokens::inset())))
        .child(scroll().flex_shrink(1.0).min_h(px(0.0)).label(name).child(body));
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

const INBOX: f32 = 300.0;

fn ends() -> View {
    view().min_h(relative(1.0)).pt_1().justify_between().gap_3()
}

pub fn side_list<H, G, D, F>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    foot: impl IntoChild<F>,
) -> impl IntoElement {
    let list = scrolling()
        .flex_1()
        .min_h(px(0.0))
        .test_id("inbox")
        .label("Sessions")
        .child(ends().px_2().pb_1().child(groups).child(folds));
    let foot = view().flex_row().items_center().px_2().py_2().child(foot);
    view().flex_1().min_h(px(0.0)).child(view().px_2().child(head)).child(list).child(foot)
}

pub fn column_list<H, G, D>(
    head: impl IntoChild<H>,
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
) -> impl IntoElement {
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
        .child(list.child(measure().child(groups)).child(measure().child(folds)));
    view().flex_1().min_h(px(0.0)).child(head).child(list)
}

/// The top of a list beside a page on a computer: its search field, and `tools` after it.
pub fn list_head<S, T>(search: impl IntoChild<S>, tools: impl IntoChild<T>) -> View {
    let search = view().flex_1().min_w(px(0.0)).child(search);
    view().flex_row().items_center().gap_1().mt_1().mb_1p5().child(search).child(tools)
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
    asks: &'static str,
    named: &'static str,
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

fn stop_searching(on_end: impl Fn() + 'static) -> ButtonElement {
    small_icon_button(Icon::Close, || "Stop searching".into()).on_press(on_end)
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

/// The field that searches the sessions list, always at its top: quiet until focused or typed in.
pub fn side_search(
    at: ElementRef,
    typed: impl Fn() -> String + Copy + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
) -> View {
    quiet_search(at, SEARCHES, typed, on_type, on_end)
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
pub fn feed<M>(name: &'static str, content: impl IntoChild<M>) -> impl IntoElement {
    let room = room_below();
    scrolling()
        .test_id("feed")
        .label(name)
        .child(column(view().gap_3().child(content)).pt_1().style_with(move |s| s.pb(px(20.0 + room()))))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub name: SharedString,
    pub src: SharedString,
}

/// The size a picture of `natural` pixels shows at in `room`: whole, and no larger than its
/// pixels, a point to each.
fn fitted(natural: (f32, f32), room: (f32, f32)) -> (f32, f32) {
    let (wide, high) = natural;
    if wide <= 0.0 || high <= 0.0 {
        return room;
    }
    let scale = (room.0 / wide).min(room.1 / high).min(1.0);
    (wide * scale, high * scale)
}

/// Whether `at`, in a page of `room`, lands on its picture, shown at `shown` in its middle.
fn on_picture(at: Point<Points>, shown: (f32, f32), room: (f32, f32)) -> bool {
    let (left, top) = ((room.0 - shown.0) / 2.0, (room.1 - shown.1) / 2.0);
    (left..=left + shown.0).contains(&at.x.0) && (top..=top + shown.1).contains(&at.y.0)
}

/// Whether `src` is an inline SVG picture (such as an agent sketch).
fn is_svg(src: &str) -> bool {
    src.starts_with("data:image/svg+xml")
}

/// A circular translucent icon button over the dark full-screen picture canvas.
fn scrim_icon_button(glyph: impl Fn() -> Icon + 'static, name: impl Fn() -> SharedString + 'static) -> ButtonElement {
    nsh_base::button()
        .size(px(40.0))
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(|| tokens::ink(Ink::ScrimForeground).opacity(0.14))
        .text_color(|| tokens::ink(Ink::ScrimForeground))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .active(|s| s.bg(|| tokens::ink(Ink::ScrimForeground).opacity(0.24)))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(name()))
        .child(icon_of(glyph, 18.0))
}

const MAX_ZOOM: f32 = 4.0;
const DOUBLE_TAP_ZOOM: f32 = 2.5;
const DOUBLE_TAP_MS: f64 = 280.0;
const SINGLE_TAP_DELAY_MS: u64 = 260;

/// Whether releasing a downward drag on the full-screen picture viewer (`distance` points down at
/// `velocity_y` points per second, in a viewport `height` tall) should dismiss it.
fn picture_swiped_away(cancelled: bool, distance: f32, velocity_y: f32, height: f32) -> bool {
    motion::swipe_committed(cancelled, distance, velocity_y, height, motion::SwipeRule::VERTICAL_DISMISS)
}

/// Duration (ms) and easing for sliding a dismissed picture the rest of the way off screen.
fn dismiss_exit(distance: f32, velocity_y: f32, height: f32) -> (f32, Easing) {
    motion::swipe_exit(distance, velocity_y, height, motion::SwipeRule::VERTICAL_DISMISS.flick_velocity)
}

/// Pictures to look at one after another, from the `first`. On a computer they show over the
/// window, dimmed around them, and a press beside a picture puts them away, as Escape does; the
/// buttons that turn them do not. On a phone or a tablet they fill the screen edge-to-edge on a
/// dark ground with a floating translucent top bar, pinch and double-tap zoom, landscape rotation,
/// tap-to-hide chrome that preserves zoom, and slide-down-to-dismiss when unzoomed. The one shown
/// can be copied, saved, or quoted.
pub fn pictures(
    all: impl Fn() -> Vec<Shot> + Copy + 'static,
    first: usize,
    on_copy: impl Fn(Shot, std::rc::Rc<dyn Fn()>) + Copy + 'static,
    on_save: impl Fn(Shot, std::rc::Rc<dyn Fn()>) + Copy + 'static,
    on_quote: Option<impl Fn(Shot) + Clone + 'static>,
    on_back: impl Fn() + Copy + 'static,
) -> AnyElement {
    let over = is_desktop();
    let pager = element_ref();
    let room = signal((0.0_f32, 0.0_f32));
    let last_width = stored(0.0_f32);
    let at = signal(first);
    let chrome = signal(true);
    let zoomed = signal(false);
    let dismissing = signal(false);
    let tap_gen = stored(0_u64);
    let count = move || all().len();
    let go = move |to: usize| {
        let to = to.min(count().saturating_sub(1));
        at.set(to);
        zoomed.set(false);
        let x = Points(to as f32 * room.get_untracked().0);
        pager.scroll_to(Point::new(x, Points(0.0)), !reduce_motion());
    };
    let page = move |shot: ReadSignal<(usize, Shot)>, _| {
        let page_index = shot.with_untracked(|(index, _)| *index);
        let name = move || shot.with(|(_, shot)| shot.name.clone());
        let src_is_svg = move || shot.with(|(_, shot)| is_svg(&shot.src));
        let natural = signal(None::<(f32, f32)>);
        let shown = move || natural.get().map(|natural| fitted(natural, room.get()));
        let picture = image(move || nsh_core::element::ImageSrc::from(shot.with(|(_, shot)| shot.src.clone())))
            .flex_1()
            .object_fit(nsh_core::ResizeMode::Contain)
            .fade_duration(motion::INSTANT)
            .on_load(move |size: &Size<DevicePixels>| natural.set(Some((size.width.0 as f32, size.height.0 as f32))));
        let framed =
            view().accessible(true).label(move || SharedString::from(format!("Picture: {}", name()))).child(picture);
        let page = view().w(move || px(room.get().0)).h_full();
        if !over {
            let zoom_ref = element_ref();
            let page_scale = signal(1.0_f32);
            effect(move || {
                if at.get() != page_index && page_scale.get_untracked() > 1.01 {
                    zoom_ref.zoom_to(1.0, None, false);
                    page_scale.set(1.0);
                }
            });
            let last_tap = stored(0.0_f64);
            let on_tap = move |event: &PressEvent| {
                if dismissing.get_untracked() {
                    return;
                }
                let now = unix_ms();
                let generation = tap_gen.with(|g| {
                    *g += 1;
                    *g
                });
                let prev = last_tap.with(|t| *t);
                if now - prev <= DOUBLE_TAP_MS {
                    last_tap.replace(0.0);
                    let current = page_scale.get_untracked();
                    if current > 1.05 {
                        zoom_ref.zoom_to(1.0, None, !reduce_motion());
                    } else {
                        zoom_ref.zoom_to(DOUBLE_TAP_ZOOM, Some(event.position), !reduce_motion());
                    }
                } else {
                    last_tap.replace(now);
                    let next = !chrome.get_untracked();
                    spawn(async move {
                        timer(std::time::Duration::from_millis(SINGLE_TAP_DELAY_MS)).await;
                        if tap_gen.try_with(|g| *g == generation) == Some(true) {
                            let _ = chrome.try_set(next);
                        }
                    });
                }
            };
            let content = framed.style_with(move |s| {
                if src_is_svg() {
                    let (rw, rh) = room.get();
                    let pad = 24.0;
                    let avail = ((rw - pad * 2.0).max(0.0), (rh - pad * 2.0).max(0.0));
                    let s = s.p_3().rounded(|| tokens::corner(Corner::Large)).bg(|| theme().card).overflow_hidden();
                    match natural.get().map(|nat| fitted(nat, avail)) {
                        Some((w, h)) if w > 0.0 && h > 0.0 => s.w(px(w + pad)).h(px(h + pad)),
                        _ => s.w(px(avail.0.max(1.0))).h(px(avail.1.max(1.0))),
                    }
                } else {
                    s.w_full().h_full()
                }
            });
            let zoomable = scroll()
                .element_ref(&zoom_ref)
                .w_full()
                .h_full()
                .zoom_range(1.0, MAX_ZOOM)
                .center_content(true)
                .bounces_zoom(true)
                .scrollbar(ScrollbarSetting::Hidden)
                .on_scroll(move |moved: &ScrollEvent| {
                    let scale = moved.zoom_scale;
                    if (scale - page_scale.get_untracked()).abs() > 0.005 {
                        page_scale.set(scale);
                    }
                    if at.get_untracked() == page_index {
                        let is_zoomed = scale > 1.01;
                        if zoomed.get_untracked() != is_zoomed {
                            zoomed.set(is_zoomed);
                        }
                    }
                })
                .child(
                    view()
                        .w(move || px(room.get().0))
                        .h(move || px(room.get().1))
                        .items_center()
                        .justify_center()
                        .focusable(false)
                        .test_id(&format!("picture-page-{page_index}"))
                        .on_press(on_tap)
                        .child(content),
                );
            return page.child(zoomable);
        }
        let framed = framed
            .rounded(|| tokens::corner(Corner::Medium))
            .overflow_hidden()
            .style_when(src_is_svg, |s| s.p_3())
            .style_with(move |s| match shown() {
                Some((wide, high)) => s.w(px(wide)).h(px(high)).bg(|| theme().card),
                None => s.w_full().h_full(),
            });
        let beside = move |pressed: &PressEvent| {
            let room = room.get_untracked();
            if !untracked(shown).is_some_and(|shown| on_picture(pressed.position, shown, room)) {
                on_back();
            }
        };
        page.items_center().justify_center().focusable(false).on_press(beside).child(framed)
    };
    let strip = scroll()
        .horizontal()
        .paging(true)
        .scrollable(move || over || (!zoomed.get() && !dismissing.get()))
        .scrollbar(ScrollbarSetting::Hidden)
        .flex_1()
        .element_ref(&pager)
        .test_id("pictures")
        .label("Pictures")
        .on_layout(move |bounds: &Bounds<Points>| {
            let (w, h) = (bounds.size.width.0, bounds.size.height.0);
            room.set((w, h));
            if (w - last_width.with(|lw| *lw)).abs() > 0.5 {
                last_width.replace(w);
                let x = Points(at.get_untracked() as f32 * w);
                pager.scroll_to(Point::new(x, Points(0.0)), false);
            }
        })
        .on_scroll(move |moved: &ScrollEvent| {
            let width = room.get_untracked().0;
            if width > 0.0 {
                let shown = (moved.offset.x.0 / width).round().max(0.0) as usize;
                if shown != at.get_untracked() {
                    at.set(shown);
                    zoomed.set(false);
                }
            }
        })
        .child(view().flex_row().h_full().child(each(
            move || all().into_iter().enumerate().collect::<Vec<_>>(),
            |(index, _): &(usize, Shot)| *index,
            page,
        )));
    let step = move |glyph: Icon, name: &'static str, to: fn(usize) -> Option<usize>| {
        let edge = view().absolute().top_0().bottom_0().justify_center().px_2().pointer_events(PointerEvents::BoxNone);
        let edge = if glyph == Icon::ChevronLeft { edge.left_0() } else { edge.right_0() };
        let goes = move || to(at.get()).is_some_and(|to| to < count());
        edge.child(when(goes, move || {
            icon_button(glyph, name).bg(|| theme().card).shadow_lg().on_press(move || {
                if let Some(to) = to(at.get_untracked()) {
                    go(to);
                }
            })
        }))
    };
    let chevrons = (!tokens::compact()).then(|| {
        view()
            .absolute()
            .inset_0()
            .transition_opacity()
            .duration(motion::INSTANT)
            .ease_out()
            .style_when(move || !over && !chrome.get(), |s| s.opacity(0.0))
            .pointer_events(move || if over || chrome.get() { PointerEvents::BoxNone } else { PointerEvents::None })
            .child(step(Icon::ChevronLeft, "Previous picture", |at| at.checked_sub(1)))
            .child(step(Icon::ChevronRight, "Next picture", |at| Some(at + 1)))
    });
    let options = || KeyOptions { when: nsh_core::keymap::When::Always, ..KeyOptions::default() };
    let copied = signal(false);
    let copy_gen = stored(0_u64);
    let saved = signal(false);
    let save_gen = stored(0_u64);
    effect(move || {
        let _ = at.get();
        copy_gen.with(|g| *g += 1);
        copied.set(false);
        save_gen.with(|g| *g += 1);
        saved.set(false);
    });
    let copy_current = move || {
        let Some(shot) = untracked(all).get(at.get_untracked()).cloned() else { return };
        let generation = copy_gen.with(|g| {
            *g += 1;
            *g
        });
        let done: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || {
            if copy_gen.try_with(|g| *g == generation) == Some(true) {
                let _ = copied.try_set(true);
                spawn(async move {
                    timer(std::time::Duration::from_millis(1500)).await;
                    if copy_gen.try_with(|g| *g == generation) == Some(true) {
                        let _ = copied.try_set(false);
                    }
                });
            }
        });
        on_copy(shot, done);
    };
    let save_current = move || {
        let Some(shot) = untracked(all).get(at.get_untracked()).cloned() else { return };
        let generation = save_gen.with(|g| {
            *g += 1;
            *g
        });
        let done: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(move || {
            if save_gen.try_with(|g| *g == generation) == Some(true) {
                let _ = saved.try_set(true);
                spawn(async move {
                    timer(std::time::Duration::from_millis(1500)).await;
                    if save_gen.try_with(|g| *g == generation) == Some(true) {
                        let _ = saved.try_set(false);
                    }
                });
            }
        });
        on_save(shot, done);
    };
    on_key_with("left", options(), move |_| go(at.get_untracked().saturating_sub(1)));
    on_key_with("right", options(), move |_| go(at.get_untracked() + 1));
    if over {
        on_key_with("mod+c", options(), move |_| copy_current());
    }
    let quote_current = on_quote.map(|on_quote| {
        move || {
            if let Some(shot) = untracked(all).get(at.get_untracked()).cloned() {
                on_quote(shot);
            }
        }
    });
    let quote_label = || SharedString::from("Quote picture");
    let copy_glyph = move || if copied.get() { Icon::Check } else { Icon::Copy };
    let copy_label = move || -> SharedString { if copied.get() { "Copied".into() } else { "Copy picture".into() } };
    let save_glyph = move || if saved.get() { Icon::Check } else { Icon::Download };
    let save_label = move || -> SharedString { if saved.get() { "Saved".into() } else { "Save picture".into() } };
    let name = move || all().get(at.get()).map(|shot| shot.name.clone()).unwrap_or_default();
    let of = move || SharedString::from(format!("{} of {}", at.get() + 1, count()));
    if !over {
        let close = scrim_icon_button(|| Icon::Close, || "Close".into()).test_id("close-picture").on_press(on_back);
        let quote = quote_current
            .map(|quote| scrim_icon_button(|| Icon::Quote, quote_label).test_id("quote-picture").on_press(quote));
        let copy = (!cfg!(target_os = "android"))
            .then(|| scrim_icon_button(copy_glyph, copy_label).test_id("copy-picture").on_press(copy_current));
        let save = scrim_icon_button(save_glyph, save_label).test_id("save-picture").on_press(save_current);
        let title_col = view()
            .flex_1()
            .min_w(px(0.0))
            .gap_0p5()
            .pointer_events(PointerEvents::None)
            .child(
                label(name, Type::Step)
                    .font_weight(STRONG)
                    .number_of_lines(1)
                    .text_color(|| tokens::ink(Ink::ScrimForeground)),
            )
            .child(when(
                move || count() > 1,
                move || {
                    label(of, Type::Micro)
                        .number_of_lines(1)
                        .tabular_nums()
                        .text_color(|| tokens::ink(Ink::ScrimForeground).opacity(0.72))
                },
            ));
        let bar = view()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .pt_safe_area()
            .px_safe_area()
            .bg(|| tokens::ink(Ink::Scrim).opacity(0.45))
            .transition_opacity()
            .duration(motion::INSTANT)
            .ease_out()
            .style_when(move || !chrome.get(), |s| s.opacity(0.0))
            .pointer_events(move || if chrome.get() { PointerEvents::BoxNone } else { PointerEvents::None })
            .test_id("picture-bar")
            .child(
                view()
                    .h(px(52.0))
                    .px_3()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(close)
                    .child(title_col)
                    .child(view().flex_row().items_center().gap_1p5().child(quote).child(copy).child(save)),
            );
        let drag_y = animated_value(0.0);
        let viewport_h = animated_value(room.get_untracked().1.max(320.0));
        effect(move || {
            let h = room.get().1;
            if h > 0.0 {
                viewport_h.set(h);
            }
        });
        let down = drag_y.node().interpolate_with(
            &[0.0, 1.0],
            AnimationOutput::Numbers(vec![0.0, 1.0]),
            Interpolation {
                extrapolate_left: Extrapolate::Clamp,
                extrapolate_right: Extrapolate::Extend,
                easing: Easing::Linear,
            },
        );
        let progress = down.div(&viewport_h).interpolate(&[0.0, 0.5], &[0.0, 1.0]);
        let scrim_opacity = progress.interpolate(&[0.0, 1.0], &[1.0, 0.0]);
        let chrome_opacity = down.interpolate(&[0.0, 24.0], &[1.0, 0.0]);
        let picture_scale = progress.interpolate(&[0.0, 1.0], &[1.0, 0.88]);
        let can_slide = move || !zoomed.get() && !dismissing.get();
        let canvas = view().flex_1().bind_translate_y(&down);
        let canvas = if reduce_motion() { canvas } else { canvas.bind_scale(&picture_scale) }.child(strip);
        let chrome_layer = view()
            .absolute()
            .inset_0()
            .pointer_events(move || if dismissing.get() { PointerEvents::None } else { PointerEvents::BoxNone })
            .bind_opacity(&chrome_opacity)
            .child(chevrons)
            .child(bar);
        let ground = overlay().inset_0().focusable(false).bg(|| tokens::ink(Ink::Scrim)).bind_opacity(&scrim_opacity);
        let front = overlay()
            .inset_0()
            .pan_values(None, Some(&drag_y))
            .pan_enabled(can_slide)
            .pan_scroll_handoff(can_slide)
            .on_pan_start(move |_: &PanEvent| {
                tap_gen.with(|g| *g += 1);
            })
            .on_pan_end(move |event: &PanEvent| {
                if dismissing.get_untracked() {
                    return;
                }
                let distance = event.value_y.unwrap_or(event.translation.y.0);
                let height = room.get_untracked().1.max(320.0);
                if picture_swiped_away(event.cancelled, distance, event.velocity_y, height) {
                    dismissing.set(true);
                    if reduce_motion() || distance >= height - 1.0 {
                        on_back();
                    } else {
                        let (ms, easing) = dismiss_exit(distance, event.velocity_y, height);
                        spawn(async move {
                            let _ = drag_y.timing(height, ms, easing).await;
                            on_back();
                        });
                    }
                    return;
                }
                if distance <= 0.0 || reduce_motion() {
                    drag_y.set(0.0);
                } else {
                    let _ = drag_y.spring(0.0, motion::swipe_spring(event.velocity_y));
                }
            })
            .child(canvas)
            .child(chrome_layer);
        return nsh_base::dialog()
            .label("Pictures")
            .animation(move || if dismissing.get() { ModalAnimation::None } else { ModalAnimation::Fade })
            .presentation(ModalPresentation::FullScreen)
            .supported_orientations([Orientation::Portrait, Orientation::Landscape])
            .status_bar_translucent(true)
            .status_bar(move || {
                StatusBarSetting::default().foreground(StatusBarStyle::Light).hidden(!chrome.get()).animated(true)
            })
            .on_cancel(on_back)
            .child(ground)
            .child(front)
            .into_element();
    }
    let caption = view()
        .self_center()
        .max_w(relative(1.0))
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1p5()
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| theme().card)
        .shadow_lg()
        .pointer_events(PointerEvents::None)
        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(when(
            move || count() > 1,
            move || label(of, Type::Micro).number_of_lines(1).tabular_nums().text_color(|| theme().muted_foreground),
        ));
    let side = if tokens::compact() { tokens::MARGIN } else { TURNERS };
    let stage = view()
        .flex_1()
        .gap_3()
        .px(px(side))
        .pt(px(CLOSER))
        .pb_4()
        .pointer_events(PointerEvents::BoxNone)
        .child(strip)
        .child(caption);
    let copy = icon_button_of(copy_glyph, copy_label)
        .bg(|| theme().card)
        .shadow_lg()
        .test_id("copy-picture")
        .on_press(copy_current);
    let save = icon_button_of(save_glyph, save_label)
        .bg(|| theme().card)
        .shadow_lg()
        .test_id("save-picture")
        .on_press(save_current);
    let quote = quote_current.map(|quote| {
        icon_button(Icon::Quote, "Quote picture")
            .bg(|| theme().card)
            .shadow_lg()
            .test_id("quote-picture")
            .on_press(quote)
    });
    let close = icon_button(Icon::Close, "Close").bg(|| theme().card).shadow_lg().on_press(on_back);
    let corner = view()
        .absolute()
        .top_2()
        .right_2()
        .flex_row()
        .items_center()
        .gap_2()
        .child(quote)
        .child(copy)
        .child(save)
        .child(close);
    let backdrop = overlay()
        .inset_0()
        .focusable(false)
        .bg(|| tokens::ink(Ink::Scrim).opacity(0.78))
        .test_id("backdrop")
        .on_press(on_back);
    let front = overlay()
        .inset_0()
        .pt_safe_area()
        .px_safe_area()
        .pb_safe_area()
        .pointer_events(PointerEvents::BoxNone)
        .child(stage)
        .child(chevrons)
        .child(corner);
    nsh_base::dialog()
        .label("Pictures")
        .animation(ModalAnimation::Fade)
        .on_cancel(on_back)
        .child(backdrop)
        .child(front)
        .into_element()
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
    let body = column(view().gap_4().child(content)).pt_1().style_with(move |s| s.pb(px(20.0 + below()))).on_layout(
        move |_: &Bounds<Points>| {
            if pinned.get_untracked() {
                list.scroll_to_end(false);
            }
        },
    );
    let touched = std::rc::Rc::new(std::cell::Cell::new(f64::MIN));
    let (wheeled, dragged) = (touched.clone(), touched.clone());
    if under_line {
        runs_underneath(list);
    }
    let scroll = scrolling()
        .test_id(test_id)
        .label("Conversation")
        .element_ref(&list)
        .event_throttle(50.0)
        .on_wheel(move |_: &WheelEvent| wheeled.set(unix_ms()))
        .on_scroll_drag_start(move |_: &Point<Points>| dragged.set(unix_ms()))
        .on_scroll(move |moved: &ScrollEvent| {
            let end = (moved.content_size.height.0 - moved.size.height.0).max(0.0);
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

/// The bar the system draws over a page of a stack on a phone: its title, a
/// button at its start and buttons at its end. It steps aside while the
/// keyboard leaves it no room.
pub struct PageBar {
    title: Box<dyn Fn() -> SharedString>,
    title_view: Option<AnyElement>,
    lead: Option<BarButton>,
    trail: Vec<BarButton>,
}

impl PageBar {
    pub fn new(title: impl Fn() -> SharedString + 'static) -> Self {
        Self { title: Box::new(title), title_view: None, lead: None, trail: Vec::new() }
    }

    pub fn titled(title: impl Fn() -> BarTitle + 'static) -> Self {
        let title = computed(title);
        let view = bar_label(title, Type::Title, || false).into_element();
        Self {
            title: Box::new(move || title.with(BarTitle::full)),
            title_view: Some(view),
            lead: None,
            trail: Vec::new(),
        }
    }

    pub fn lead(self, button: BarButton) -> Self {
        Self { lead: Some(button), ..self }
    }

    /// The buttons at the bar's end, in the order they read.
    pub fn trail(self, buttons: impl IntoIterator<Item = BarButton>) -> Self {
        Self { trail: buttons.into_iter().collect(), ..self }
    }

    fn over(self, page: NavPage) -> NavPage {
        let Self { title, title_view, lead, trail } = self;
        let (squeezed, ground) = (squeezed(), tokens::page());
        // The bar is Gannet's own background: under it, the system's would
        // show its own white, not the page's. Its title takes Gannet's ink:
        // Android's own follows the system theme, black on a dark page.
        let page = page
            .header_visible(move || !squeezed())
            .title(title)
            .header_style_with(move |s| {
                s.bg(ground).text_color(|| theme().foreground).tint_color(|| theme().foreground)
            })
            .header_shadow_visible(false);
        let page = match title_view {
            Some(view) => page.header_title(view),
            None => page,
        };
        let page = match lead {
            Some(button) => {
                let symbol = button.clone();
                page.header_left_symbol(move || SharedString::from(symbol.symbol())).header_left(button.drawn())
            }
            None => page,
        };
        if trail.is_empty() {
            return page;
        }
        let items = trail.clone();
        let items = move || items.iter().rev().filter_map(BarButton::item).collect::<Vec<_>>();
        let row = view().flex_row().items_center().gap_0p5();
        let drawn = trail.into_iter().fold(row, |row, button| row.child(button.drawn()));
        page.header_right_items(items).header_right(drawn)
    }
}

pub fn stack<O>(under: NavPage, over: impl IntoChild<O>) -> impl IntoElement {
    nav_stack().flex_1().child(under).child(over)
}

/// A page of a stack, under the system's `bar` where it draws one (phones).
pub fn stacked<M>(
    key: impl Into<SharedString>,
    bar: Option<PageBar>,
    on_back: impl Fn() + 'static,
    content: impl IntoChild<M>,
) -> NavPage {
    let content = view().flex_1().bg(tokens::page()).child(content);
    // Laid out under the system's bar, its top is where the bar ends.
    let content = match use_context::<Overhead>().filter(|_| bar.is_some()) {
        Some(Overhead(reach)) => content.on_layout(move |laid: &Bounds<Points>| {
            if reach.get_untracked() != laid.origin.y.0 {
                reach.set(laid.origin.y.0);
            }
        }),
        None => content,
    };
    let page = nav_page().key(key).pop_on_back(!is_desktop()).on_dismiss(on_back).child(content);
    match bar {
        Some(bar) => bar.over(page),
        None => page.header_visible(false),
    }
}

pub fn notice<M>(
    title: impl IntoReactive<SharedString>,
    words: impl IntoReactive<SharedString>,
    more: impl IntoChild<M>,
) -> View {
    let words = said(title, words).child(view().mt_2().w_full().items_center().child(more));
    middle(view().w_full().max_w(px(NOTICE)).child(words))
}

const NOTICE: f32 = 320.0;

fn said(title: impl IntoReactive<SharedString>, words: impl IntoReactive<SharedString>) -> View {
    let words = words.into_reactive();
    let has_words = words.clone();
    view().items_center().gap_2().child(heading(title).text_center()).child(when(
        move || !has_words.get().is_empty(),
        move || label(words.clone(), Type::Body).text_center().text_pretty().text_color(|| theme().muted_foreground),
    ))
}

fn middle(content: View) -> View {
    let arrives = motion().entering(motion::line_arrives());
    let room = room_below();
    let middle = view()
        .min_h(relative(1.0))
        .items_center()
        .justify_center()
        .px(px(tokens::inset()))
        .pt_8()
        .style_with(move |s| s.pb(px(32.0 + room())))
        .child(content.bind_motion(&arrives));
    view().flex_1().child(scrolling().child(middle))
}

pub fn home<M>(title: impl IntoReactive<SharedString>, recent: impl IntoChild<M>) -> View {
    middle(view().w_full().max_w(px(HOME)).gap_6().child(heading(title).text_center()).child(recent))
}

const HOME: f32 = tokens::COLUMN;

/// A home page holding the Line in its middle, as a computer's or tablet's pane does: `title`
/// above it and `under` below it. The Line rises there from the bottom while the page shows, and
/// goes back down after (or while a software keyboard is up).
pub fn home_around_line<M>(title: impl IntoReactive<SharedString>, under: impl IntoChild<M>) -> View {
    let room = use_context::<Underneath>();
    let held = room_below();
    let below_height = signal(0.0_f32);
    if let Some(room) = room {
        effect(move || {
            let target = if keyboard_height().0 > 0.0 { 0.0 } else { below_height.get() };
            if room.lift.get_untracked() != target {
                room.lift.set(target);
            }
        });
        cleanup(move || {
            let _ = room.lift.try_set(0.0);
        });
    }
    let arrives = motion().entering(motion::line_arrives());
    let above = view()
        .flex_1()
        .flex_grow(2.0)
        .min_h(px(0.0))
        .justify_end()
        .items_center()
        .px(px(tokens::inset()))
        .pb_6()
        .child(heading(title).text_center());
    let line = view().flex_shrink_0().style_with(move |s| s.h(px(held())));
    let below = view()
        .flex_1()
        .flex_grow(3.0)
        .flex_shrink_0()
        .items_center()
        .px(px(tokens::inset()))
        .pb_8()
        .style_when(|| keyboard_height().0 > 0.0, |s| s.hidden())
        .on_layout(move |bounds: &Bounds<Points>| {
            let height = bounds.size.height.0;
            if below_height.get_untracked() != height {
                below_height.set(height);
            }
        })
        .child(view().w_full().max_w(px(HOME)).child(under));
    view().flex_1().bind_motion(&arrives).child(above).child(line).child(below)
}

/// A list under its `name`, showing only some of what there is: its head offers the rest, `more`
/// naming them, while `cut` holds.
pub fn listing_with<H: IntoElement, M>(
    head_lead: H,
    more: impl Fn() -> SharedString + Copy + 'static,
    cut: impl Fn() -> bool + 'static,
    on_more: impl Fn() + Copy + 'static,
    rows: impl IntoChild<M>,
) -> View {
    let rest = when(cut, move || {
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_0p5()
            .px_1p5()
            .py_0p5()
            .rounded(|| tokens::corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(more()))
            .on_press(on_more)
            .child(label(more, Type::Meta))
            .child(icon(Icon::ChevronRight, 12.0))
    });
    let head = view().flex_row().items_center().justify_between().px_1p5().min_h(px(24.0)).child(head_lead).child(rest);
    view().gap_1().child(head).child(view().gap_0p5().child(rows))
}

pub fn waiting(words: impl IntoReactive<SharedString>) -> View {
    let shows = motion().entering(motion::wait_shows());
    view()
        .absolute()
        .inset(px(0.0))
        .items_center()
        .justify_center()
        .pb_8()
        .child(view().bind_motion(&shows).child(label(words, Type::Step).text_color(|| theme().muted_foreground)))
}

pub fn toast(content: impl IntoReactive<SharedString>) -> View {
    let arrives = motion().entering(motion::line_arrives());
    view().bind_motion(&arrives).items_center().pb_2().child(
        view()
            .px_3()
            .py_1p5()
            .rounded(|| tokens::corner(Corner::Medium))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_sm()
            .child(label(content, Type::Meta).number_of_lines(2).text_color(|| theme().muted_foreground)),
    )
}

pub fn row<M>(content: impl IntoChild<M>) -> View {
    view().flex_row().flex_wrap().items_center().gap_2().child(content)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_shows_whole_in_its_room_and_no_larger_than_its_pixels() {
        assert_eq!(fitted((3840.0, 2098.0), (960.0, 600.0)), (960.0, 524.5), "a wide one, as wide as the room");
        assert_eq!(fitted((600.0, 1200.0), (960.0, 600.0)), (300.0, 600.0), "a tall one, as tall");
        assert_eq!(fitted((320.0, 200.0), (960.0, 600.0)), (320.0, 200.0), "a small one, a point to a pixel");
        assert_eq!(fitted((0.0, 0.0), (960.0, 600.0)), (960.0, 600.0), "none known, the room");
    }

    #[test]
    fn a_press_lands_on_a_picture_only_within_it_in_the_middle_of_its_room() {
        let (room, shown) = ((960.0, 600.0), (300.0, 600.0));
        let at = |x: f32, y: f32| Point::new(Points(x), Points(y));
        assert!(on_picture(at(480.0, 300.0), shown, room));
        assert!(on_picture(at(330.0, 0.0), shown, room), "its edge is on it");
        assert!(!on_picture(at(320.0, 300.0), shown, room), "beside it, on the left");
        assert!(!on_picture(at(640.0, 300.0), shown, room), "and on the right");
    }

    #[test]
    fn mobile_fullscreen_viewer_overlays_bar_without_pushing_image_down_and_supports_save() -> Result<(), String> {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        static COPIED: AtomicUsize = AtomicUsize::new(0);
        static SAVED: AtomicUsize = AtomicUsize::new(0);
        static CLOSED: AtomicUsize = AtomicUsize::new(0);
        COPIED.store(0, Ordering::SeqCst);
        SAVED.store(0, Ordering::SeqCst);
        CLOSED.store(0, Ordering::SeqCst);

        #[component]
        fn Viewer() -> impl IntoElement {
            let svg_src: SharedString =
                "data:image/svg+xml,%3Csvg%20xmlns%3D%22http%3A%2F%2Fwww.w3.org%2F2000%2Fsvg%22%20viewBox%3D%220%200%20100%2060%22%3E%3C%2Fsvg%3E"
                    .into();
            let shots = stored(vec![
                Shot { name: "Screenshot".into(), src: "data:image/png;base64,iVBORw0KGgo=".into() },
                Shot { name: "Architecture sketch".into(), src: svg_src },
            ]);
            pictures(
                move || shots.with(|all| all.clone()),
                0,
                move |_, done| {
                    COPIED.fetch_add(1, Ordering::SeqCst);
                    done();
                },
                move |_, done| {
                    SAVED.fetch_add(1, Ordering::SeqCst);
                    done();
                },
                None::<fn(Shot)>,
                move || {
                    CLOSED.fetch_add(1, Ordering::SeqCst);
                },
            )
        }

        let mut config = EngineConfig::new(Root::of::<Viewer>());
        config.environment.os = nsh_core::platform::Os::Ios;
        config.viewport = Size::new(Points(844.0), Points(390.0));
        config.environment.safe_area =
            nsh_core::Edges { top: Points(0.0), right: Points(62.0), bottom: Points(21.0), left: Points(62.0) };
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:pictures")?;
        app.wait_for("id:picture-bar")?;
        app.wait_for("text:/^1 of 2$/")?;

        // In landscape (844x390), the image strip fills the full height from y=0 — not pushed down by the bar.
        let strip_bounds =
            app.screen().layout("id:pictures")?.ok_or_else(|| "pictures not laid out".to_owned())?.bounds;
        let bar_bounds =
            app.screen().layout("id:picture-bar")?.ok_or_else(|| "picture-bar not laid out".to_owned())?.bounds;
        assert!(strip_bounds.origin.y.0 <= 1.0, "strip starts at top edge, not pushed down: {:?}", strip_bounds);
        assert!(
            (strip_bounds.size.height.0 - 390.0).abs() <= 1.0,
            "strip fills full landscape height: {:?}",
            strip_bounds
        );
        assert!(bar_bounds.origin.y.0 <= 1.0, "floating bar overlays top edge: {:?}", bar_bounds);

        // Copy and Save buttons work and show confirmation labels.
        app.press("id:copy-picture")?;
        app.wait_for("label:Copied")?;
        assert_eq!(COPIED.load(Ordering::SeqCst), 1);

        app.press("id:save-picture")?;
        app.wait_for("label:Saved")?;
        assert_eq!(SAVED.load(Ordering::SeqCst), 1);

        // Close button fires on_back.
        app.press("label:Close")?;
        assert_eq!(CLOSED.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[test]
    fn picture_slide_down_dismiss_thresholds() {
        // Below distance and velocity thresholds: snaps back.
        assert!(!picture_swiped_away(false, 50.0, 200.0, 800.0));
        // Landscape phone (390pt tall): clamped minimum threshold of 80pt.
        assert!(!picture_swiped_away(false, 79.0, 0.0, 390.0));
        assert!(picture_swiped_away(false, 80.0, 0.0, 390.0));
        // Tall iPad (1024pt tall): clamped maximum threshold of 140pt.
        assert!(!picture_swiped_away(false, 139.0, 0.0, 1024.0));
        assert!(picture_swiped_away(false, 140.0, 0.0, 1024.0));
        // Fast downward flick dismisses even over a short distance.
        assert!(picture_swiped_away(false, 25.0, 750.0, 1024.0));
        // Upward drag, cancelled gesture, or strong upward reversal cancels dismissal.
        assert!(!picture_swiped_away(false, 0.0, 900.0, 800.0));
        assert!(!picture_swiped_away(false, -120.0, 0.0, 800.0));
        assert!(!picture_swiped_away(true, 220.0, 900.0, 800.0));
        assert!(!picture_swiped_away(false, 220.0, -600.0, 800.0));

        // Exit animation honors fast flick velocity with ease-out and slow drag with ease-in.
        let (fast_ms, fast_ease) = dismiss_exit(100.0, 2500.0, 400.0);
        assert_eq!(fast_ease, Easing::EaseOut);
        assert!((90.0..=motion::SINK).contains(&fast_ms));
        let (slow_ms, slow_ease) = dismiss_exit(180.0, 100.0, 800.0);
        assert_eq!(slow_ease, Easing::EaseIn);
        assert_eq!(slow_ms, motion::SINK);
    }

    #[test]
    fn mobile_fullscreen_viewer_slides_down_to_close_without_blocking_horizontal_paging() -> Result<(), String> {
        use std::sync::atomic::{AtomicUsize, Ordering};

        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::{DragOptions, Headless};

        static CLOSED: AtomicUsize = AtomicUsize::new(0);
        CLOSED.store(0, Ordering::SeqCst);

        #[component]
        fn Viewer() -> impl IntoElement {
            let shots = stored(vec![
                Shot { name: "First".into(), src: "data:image/png;base64,iVBORw0KGgo=".into() },
                Shot { name: "Second".into(), src: "data:image/png;base64,iVBORw0KGgo=".into() },
            ]);
            pictures(
                move || shots.with(|all| all.clone()),
                0,
                |_, _| {},
                |_, _| {},
                None::<fn(Shot)>,
                || {
                    CLOSED.fetch_add(1, Ordering::SeqCst);
                },
            )
        }

        let mut config = EngineConfig::new(Root::of::<Viewer>());
        config.environment.os = nsh_core::platform::Os::Ios;
        config.viewport = Size::new(Points(1024.0), Points(768.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:pictures")?;
        app.wait_for("text:/^1 of 2$/")?;

        // Short downward drag below threshold snaps back without closing.
        app.drag("id:picture-page-0", Point::new(Points(0.0), Points(40.0)), DragOptions::default())?;
        assert_eq!(CLOSED.load(Ordering::SeqCst), 0, "short drag should snap back");

        // Upward drag does not close.
        app.drag("id:picture-page-0", Point::new(Points(0.0), Points(-200.0)), DragOptions::default())?;
        assert_eq!(CLOSED.load(Ordering::SeqCst), 0, "upward drag should not close");

        // Horizontal swipe still pages to the next picture without closing.
        app.drag("id:picture-page-0", Point::new(Points(-600.0), Points(0.0)), DragOptions::default())?;
        app.wait_for("text:/^2 of 2$/")?;
        assert_eq!(CLOSED.load(Ordering::SeqCst), 0, "horizontal swipe should page, not close");

        // Sliding down past the threshold closes the preview.
        app.drag("id:picture-page-1", Point::new(Points(0.0), Points(220.0)), DragOptions::default())?;
        assert_eq!(CLOSED.load(Ordering::SeqCst), 1, "sliding down should dismiss the viewer");
        Ok(())
    }

    #[test]
    fn mobile_filling_corner_clears_status_bar_safe_area() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn FillingBench() -> impl IntoElement {
            let corner = view().w(px(88.0)).h(px(40.0));
            let body = view().flex_1();
            filling("The computer\u{2019}s screen", corner, body, || {})
        }

        let mut config = EngineConfig::new(Root::of::<FillingBench>());
        config.environment.os = nsh_core::platform::Os::Ios;
        config.viewport = Size::new(Points(390.0), Points(844.0));
        config.environment.safe_area =
            nsh_core::Edges { top: Points(59.0), right: Points(12.0), bottom: Points(34.0), left: Points(12.0) };
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:filling-corner")?;
        let bounds =
            app.screen().layout("id:filling-corner")?.ok_or_else(|| "filling-corner not laid out".to_owned())?.bounds;
        assert!(
            bounds.origin.y.0 >= 59.0 + 7.5,
            "corner controls must sit below top safe area (status bar): {:?}",
            bounds
        );
        assert!(
            bounds.origin.x.0 + bounds.size.width.0 <= 390.0 - 12.0 - 7.5,
            "corner controls must stay inside right safe area: {:?}",
            bounds
        );
        Ok(())
    }

    #[test]
    fn mobile_result_sheet_footer_clears_bottom_and_horizontal_safe_area() -> Result<(), String> {
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn SheetBench() -> impl IntoElement {
            let page = view().flex_1().min_h(px(0.0));
            let foot = view().flex_shrink_0().h(px(56.0)).test_id("sheet-foot");
            let body = view().flex_1().min_h(px(0.0)).child(page).child(foot);
            result_frame_with(Icon::PullRequest, "GitHub", "", None::<View>, || {}, None::<View>, Vec::new(), body)
        }

        let mut config = EngineConfig::new(Root::of::<SheetBench>());
        config.environment.os = nsh_core::platform::Os::Ios;
        config.viewport = Size::new(Points(390.0), Points(844.0));
        config.environment.safe_area =
            nsh_core::Edges { top: Points(59.0), right: Points(12.0), bottom: Points(34.0), left: Points(12.0) };
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:sheet-foot")?;
        let bounds = app.screen().layout("id:sheet-foot")?.ok_or_else(|| "sheet-foot not laid out".to_owned())?.bounds;
        assert!(
            bounds.origin.y.0 + bounds.size.height.0 <= 844.0 - 34.0 + 0.5,
            "sheet footer must sit above bottom safe area (home indicator): {:?}",
            bounds
        );
        assert!(bounds.origin.x.0 >= 12.0 - 0.5, "sheet footer must clear left safe area: {:?}", bounds);
        assert!(
            bounds.origin.x.0 + bounds.size.width.0 <= 390.0 - 12.0 + 0.5,
            "sheet footer must clear right safe area: {:?}",
            bounds
        );
        Ok(())
    }

    #[test]
    fn mobile_result_sheet_puts_middle_beside_tools_on_one_row() -> Result<(), String> {
        use nsh_base::MenuButtonItem;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        use crate::ui::{Size as ButtonSize, Variant, button, picker_button, small_icon_button, system_menu};

        #[component]
        fn ScreenSheetBench() -> impl IntoElement {
            let trigger = picker_button(|| false)
                .test_id("switch-screen-host")
                .child(label("Very Long Studio MacBook Pro Name", Type::Step).min_w(px(0.0)).flex_shrink(1.0).number_of_lines(1));
            let middle = system_menu(
                || "Choose computer".into(),
                || vec![MenuButtonItem::new("mac", "Very Long Studio MacBook Pro Name")],
                |_| {},
                trigger,
            )
            .min_w(px(0.0))
            .flex_shrink(1.0);
            let tools = view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_1()
                .child(button(Variant::Default, ButtonSize::Sm, "Whole screen").test_id("whole-screen"))
                .child(small_icon_button(Icon::Keyboard, || "Type on it".into()).test_id("type-on-it"))
                .child(small_icon_button(Icon::Expand, || "Full screen".into()).test_id("full-screen"));
            let body = view().flex_1().min_h(px(0.0)).test_id("screen-body");
            result_frame_with(Icon::Screen, "Screen", "", Some(middle), || {}, tools, Vec::new(), body)
        }

        let mut config = EngineConfig::new(Root::of::<ScreenSheetBench>());
        config.environment.os = nsh_core::platform::Os::Ios;
        config.viewport = Size::new(Points(375.0), Points(812.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:switch-screen-host")?;
        let picker = app.screen().layout("id:switch-screen-host")?.ok_or("picker missing")?.bounds;
        let whole = app.screen().layout("id:whole-screen")?.ok_or("whole missing")?.bounds;
        let expand = app.screen().layout("id:full-screen")?.ok_or("expand missing")?.bounds;
        let picker_mid_y = picker.origin.y.0 + picker.size.height.0 / 2.0;
        let whole_mid_y = whole.origin.y.0 + whole.size.height.0 / 2.0;
        assert!(
            (picker_mid_y - whole_mid_y).abs() < 1.0,
            "host picker must share one row with tools: picker={picker:?} whole={whole:?}"
        );
        assert!(
            (picker.size.height.0 - whole.size.height.0).abs() < 0.5,
            "host picker height must match Size::Sm button: picker={picker:?} whole={whole:?}"
        );
        assert!(
            picker.origin.x.0 + picker.size.width.0 <= whole.origin.x.0 + 0.5,
            "host picker must sit left of tools without overlapping: picker={picker:?} whole={whole:?}"
        );
        assert!(
            expand.origin.x.0 + expand.size.width.0 <= 375.0 + 0.5,
            "tools must stay inside narrow 375pt phone viewport: expand={expand:?}"
        );
        Ok(())
    }
}
