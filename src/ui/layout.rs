use nsh_base::{input, nav_page, nav_stack, theme, title_bar};
use nsh_core::{LayoutAnimation, LayoutCurve, LayoutTransition, element::IntoChild, prelude::*, time::unix_ms};

use super::{
    button::{focus_ring, icon_button, small_icon_button},
    icons::{Icon, icon, icon_of},
    motion,
    status::Tone,
    text::{STRONG, Type, heading, label},
    tokens::{self, Corner},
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

#[derive(Clone, Copy)]
struct Underneath(Signal<f32>);

pub fn leave_room_underneath() {
    provide_context(Underneath(signal(0.0)));
}

pub fn room_below() -> impl Fn() -> f32 + Copy {
    let room = use_context::<Underneath>();
    move || room.map_or(0.0, |room| room.0.get())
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

/// A panel that rises into view while `up` holds and sinks away after: the motion to bind on it,
/// and whether it is on screen, which it stays until it has sunk.
pub fn rising(up: impl Fn() -> bool + 'static) -> (Motion, impl Fn() -> bool + Copy + 'static) {
    let up = computed(up);
    let lift = motion();
    let shown = signal(false);
    effect(move || {
        let rise = up.get();
        untracked(|| {
            if rise {
                let rises = motion::rises();
                for (channel, start) in rises.start_values() {
                    lift.value(channel).set(start);
                }
                shown.set(true);
                let _ = lift.play(rises);
            } else if shown.get() {
                let sunk = lift.play(motion::sinks());
                drop(spawn(async move {
                    if sunk.await && !up.get_untracked() {
                        shown.set(false);
                    }
                }));
            }
        });
    });
    (lift, move || shown.get())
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

const BESIDE: f32 = 272.0;
const CLEAR: f32 = 12.0;

pub fn bar<L, T>(
    lead: impl IntoChild<L>,
    title: impl IntoReactive<SharedString>,
    quiet: impl Fn() -> bool + 'static,
    trail: impl IntoChild<T>,
) -> impl IntoElement {
    let (lead_ends, trail_starts, room) = (signal(0.0_f32), signal(0.0_f32), signal(0.0_f32));
    let middle = (!tokens::compact()).then(|| {
        let clear = move || BESIDE.max(lead_ends.get() + CLEAR).max(room.get() - trail_starts.get() + CLEAR);
        let fits = move || (room.get() - 2.0 * clear()).max(0.0);
        view().absolute().inset_0().pointer_events(PointerEvents::None).items_center().justify_center().child(
            label(title, Type::Step).font_weight(STRONG).number_of_lines(1).style_with(move |s| {
                let s = s.max_w(px(fits()));
                if quiet() { s.text_color(|| theme().muted_foreground) } else { s.text_color(|| theme().foreground) }
            }),
        )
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
    title_bar().h(px(BAR)).child(middle).child(row)
}

fn column<M>(content: impl IntoChild<M>) -> View {
    view().items_center().px(px(tokens::inset())).child(view().w_full().max_w(px(tokens::COLUMN)).child(content))
}

#[allow(clippy::too_many_arguments)]
pub fn frame<T, I, P, O, F, C>(
    bar: impl IntoChild<T>,
    inbox: impl IntoChild<I>,
    pane: impl IntoChild<P>,
    side: impl Fn() -> bool + 'static,
    over: impl IntoChild<O>,
    foot: impl IntoChild<F>,
    cover: impl IntoChild<C>,
    whole: bool,
) -> View {
    let inset = tokens::inset();
    let room = use_context::<Underneath>();
    let tall = signal(0.0_f32);
    let over =
        column(view().relative().child(view().absolute().left_0().right_0().bottom(px(0.0)).child(over))).h(px(0.0));
    let foot = column(foot).pt_2().pb(px(inset)).pointer_events(PointerEvents::BoxNone).on_layout(
        move |bounds: &Bounds<Points>| {
            tall.set(bounds.size.height.0);
            if let Some(room) = room {
                room.0.set(bounds.size.height.0);
            }
        },
    );
    let squeezed = move || {
        let typing = keyboard_height().0;
        typing > 0.0 && window().height.0 - safe_area().top.0 - typing < BAR + tall.get()
    };
    let bar = view().flex_shrink_0().style_when(squeezed, |s| s.hidden()).child(bar);
    let below =
        view().absolute().left_0().right_0().bottom_0().pointer_events(PointerEvents::BoxNone).child(over).child(foot);
    let body = if tokens::panes() {
        let list = view()
            .w(px(INBOX))
            .flex_shrink_0()
            .border_r(px(1.0))
            .border_color(|| theme().border)
            .style_when(move || !side(), |s| s.hidden())
            .child(inbox);
        let beside =
            view().flex_1().min_w(px(0.0)).relative().child(view().flex_1().min_h(px(0.0)).child(pane)).child(below);
        view().flex_1().min_h(px(0.0)).flex_row().child(list).child(beside)
    } else {
        view().flex_1().min_h(px(0.0)).relative().child(view().flex_1().min_h(px(0.0)).child(inbox)).child(below)
    };
    let all = if whole {
        let body = view().flex_1().min_h(px(0.0)).child(body);
        view().flex_1().min_h(px(0.0)).relative().child(bar).child(body).child(cover)
    } else {
        let body = view().flex_1().min_h(px(0.0)).relative().child(body).child(cover);
        view().flex_1().min_h(px(0.0)).child(bar).child(body)
    };
    let shown = || keyboard_height().0 > 0.0;
    view().flex_1().pb_keyboard().bg(|| theme().background).text_color(|| theme().foreground).child(
        view().flex_1().pt_safe_area().px_safe_area().pb_safe_area().style_when(shown, |s| s.pb(px(0.0))).child(all),
    )
}

pub fn result_frame<T, B>(
    glyph: Icon,
    name: impl IntoReactive<SharedString>,
    of: impl IntoReactive<SharedString>,
    on_back: impl Fn() + 'static,
    tools: impl IntoChild<T>,
    body: impl IntoChild<B>,
) -> View {
    let opens = motion().entering(motion::result_opens());
    let tile = view()
        .size(px(28.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .child(icon(glyph, 15.0));
    let named = view()
        .flex_1()
        .min_w(px(0.0))
        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1))
        .child(label(of, Type::Micro).number_of_lines(1).tabular_nums().text_color(|| theme().muted_foreground));
    let bar = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .border_b(px(1.0))
        .border_color(|| theme().border)
        .child(icon_button(Icon::Back, "Back to sessions").on_press(on_back))
        .child(tile)
        .child(named)
        .child(tools);
    view()
        .absolute()
        .inset(px(0.0))
        .bind_motion(&opens)
        .bg(|| theme().background)
        .test_id("result")
        .child(bar)
        .child(view().flex_1().min_h(px(0.0)).child(body))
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
    let list =
        scrolling().flex_1().min_h(px(0.0)).test_id("inbox").child(ends().px_2().pb_1().child(groups).child(folds));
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
    let list = scrolling().test_id("feed").child(list.child(measure().child(groups)).child(measure().child(folds)));
    view().flex_1().min_h(px(0.0)).child(head).child(list)
}

pub fn search_field(
    at: ElementRef,
    typed: impl Fn() -> String + 'static,
    on_type: impl Fn(String) + 'static,
    on_end: impl Fn() + Copy + 'static,
) -> View {
    const ASKS: &str = "Search sessions";
    let field = input()
        .element_ref(&at)
        .test_id("search")
        .auto_focus(true)
        .value(typed)
        .on_change(move |text: &str| on_type(text.to_owned()))
        .on_key_press(move |key: &str| {
            if key == "Escape" {
                on_end();
            }
        })
        .placeholder(ASKS)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(ASKS)
        .return_key_type(ReturnKeyType::Search)
        .auto_correct(false)
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }));
    view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(tokens::control()))
        .mt_1()
        .mb_1p5()
        .pl_2p5()
        .pr_0p5()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .focus_within(|s| s.border_color(|| theme().ring))
        .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::Search, 15.0)))
        .child(field)
        .child(small_icon_button(Icon::Close, || "Stop searching".into()).on_press(on_end))
}

pub fn feed<M>(content: impl IntoChild<M>) -> impl IntoElement {
    let room = room_below();
    scrolling()
        .test_id("feed")
        .child(column(view().gap_3().child(content)).pt_1().style_with(move |s| s.pb(px(20.0 + room()))))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shot {
    pub name: SharedString,
    pub src: SharedString,
}

pub fn pictures(all: impl Fn() -> Vec<Shot> + Copy + 'static, first: usize, on_back: impl Fn() + 'static) -> View {
    let pager = element_ref();
    let width = signal(0.0_f32);
    let at = signal(first);
    let count = move || all().len();
    let go = move |to: usize| {
        let to = to.min(count().saturating_sub(1));
        at.set(to);
        let x = Points(to as f32 * width.get_untracked());
        pager.scroll_to(Point::new(x, Points(0.0)), !reduce_motion());
    };
    let page = move |shot: ReadSignal<(usize, Shot)>, _| {
        let name = move || shot.with(|(_, shot)| shot.name.clone());
        view()
            .w(move || px(width.get()))
            .h_full()
            .p_3()
            .accessible(true)
            .label(move || SharedString::from(format!("Picture: {}", name())))
            .child(
                image(move || nsh_core::element::ImageSrc::from(shot.with(|(_, shot)| shot.src.clone())))
                    .flex_1()
                    .object_fit(nsh_core::ResizeMode::Contain)
                    .fade_duration(motion::INSTANT),
            )
    };
    let strip = scroll()
        .horizontal()
        .paging(true)
        .flex_1()
        .element_ref(&pager)
        .test_id("pictures")
        .on_layout(move |bounds: &Bounds<Points>| {
            width.set(bounds.size.width.0);
            let x = Points(at.get_untracked() as f32 * bounds.size.width.0);
            pager.scroll_to(Point::new(x, Points(0.0)), false);
        })
        .on_scroll(move |moved: &ScrollEvent| {
            let width = width.get_untracked();
            if width > 0.0 {
                let shown = (moved.offset.x.0 / width).round().max(0.0) as usize;
                if shown != at.get_untracked() {
                    at.set(shown);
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
            .pointer_events(PointerEvents::BoxNone)
            .child(step(Icon::ChevronLeft, "Previous picture", |at| at.checked_sub(1)))
            .child(step(Icon::ChevronRight, "Next picture", |at| Some(at + 1)))
    });
    let options = || KeyOptions { when: nsh_core::keymap::When::Always, ..KeyOptions::default() };
    on_key_with("left", options(), move |_| go(at.get_untracked().saturating_sub(1)));
    on_key_with("right", options(), move |_| go(at.get_untracked() + 1));
    let name = move || all().get(at.get()).map(|shot| shot.name.clone()).unwrap_or_default();
    let of = move || SharedString::from(format!("{} of {}", at.get() + 1, count()));
    let body = view().flex_1().relative().child(strip).child(chevrons);
    result_frame(Icon::File, name, of, on_back, None::<View>, body)
}

const FOLLOWS: f32 = 40.0;
const MOVED_BY_PERSON: f64 = 600.0;

pub fn following<M>(
    content: impl IntoChild<M>,
    sent: impl Fn() -> usize + 'static,
    live: impl Fn() -> bool + Copy + 'static,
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
    let body = column(view().gap_4().child(content)).pt_1().style_with(move |s| s.pb(px(20.0 + room()))).on_layout(
        move |_: &Bounds<Points>| {
            if pinned.get_untracked() {
                list.scroll_to_end(false);
            }
        },
    );
    let touched = std::rc::Rc::new(std::cell::Cell::new(f64::MIN));
    let (wheeled, dragged) = (touched.clone(), touched.clone());
    let scroll = scrolling()
        .test_id("feed")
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
        move || !pinned.get(),
        move || {
            let arrives = motion().entering(motion::line_arrives());
            nsh_base::button()
                .bind_motion(&arrives)
                .h(px(30.0))
                .pl_2()
                .pr_3()
                .flex_row()
                .items_center()
                .gap_1()
                .rounded(|| tokens::corner(Corner::Medium))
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
                .child(when(live, || to_the_end(true)))
                .child(when(move || !live(), || to_the_end(false)))
                .child(label("Latest", Type::Meta).font_weight(STRONG))
        },
    );
    let over = view()
        .absolute()
        .left_0()
        .right_0()
        .style_with(move |s| s.bottom(px(10.0 + room())))
        .items_center()
        .pointer_events(PointerEvents::BoxNone);
    view().flex_1().min_h(px(0.0)).relative().child(scroll).child(over.child(latest))
}

fn to_the_end(flowing: bool) -> View {
    let arrow = motion();
    if flowing && !reduce_motion() {
        let _ = arrow.play(motion::arrives_below());
    }
    view()
        .relative()
        .size(px(14.0))
        .child(view().absolute().inset_0().bind_motion(&arrow).child(icon(Icon::ArrowDown, 14.0)))
        .child(view().absolute().inset_0().child(icon(Icon::Baseline, 14.0)))
}

pub fn stack<U, O>(under: impl IntoChild<U>, over: impl IntoChild<O>) -> impl IntoElement {
    nav_stack().flex_1().child(stacked("under", || {}, under)).child(over)
}

pub fn stacked<M>(key: impl Into<SharedString>, on_back: impl Fn() + 'static, content: impl IntoChild<M>) -> Screen {
    nav_page()
        .key(key)
        .header_visible(false)
        .pop_on_back(!is_desktop())
        .on_dismiss(on_back)
        .child(view().flex_1().bg(|| theme().background).child(content))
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
    view()
        .items_center()
        .gap_2()
        .child(heading(title).text_center())
        .child(label(words, Type::Body).text_center().text_pretty().text_color(|| theme().muted_foreground))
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

pub fn home<M>(
    title: impl IntoReactive<SharedString>,
    words: impl IntoReactive<SharedString>,
    recent: impl IntoChild<M>,
) -> View {
    middle(view().w_full().max_w(px(440.0)).gap_6().child(said(title, words)).child(recent))
}

pub fn listing<M>(name: &'static str, rows: impl IntoChild<M>) -> View {
    let name = label(name, Type::Meta).font_weight(STRONG).text_color(|| theme().muted_foreground);
    view().gap_1().child(view().px_2p5().child(name)).child(view().gap_0p5().child(rows))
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

pub fn page<M>(content: impl IntoChild<M>) -> View {
    let inset = tokens::inset();
    view().flex_1().bg(|| theme().background).text_color(|| theme().foreground).child(
        scroll().flex_1().test_id("page").child(
            view()
                .p_safe_area()
                .items_center()
                .child(view().w_full().max_w(px(tokens::COLUMN)).px(px(inset)).py_6().gap_8().child(content)),
        ),
    )
}

pub fn section<M>(title: &'static str, content: impl IntoChild<M>) -> View {
    view()
        .gap_3()
        .child(
            label(title, Type::Meta)
                .font_weight(STRONG)
                .uppercase()
                .letter_spacing(px(0.6))
                .text_color(|| theme().muted_foreground),
        )
        .child(content)
}

pub fn row<M>(content: impl IntoChild<M>) -> View {
    view().flex_row().flex_wrap().items_center().gap_2().child(content)
}
