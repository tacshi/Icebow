//! The page and its sections: one column, one inset.

use nsh_base::{nav_page, nav_stack, theme, title_bar};
use nsh_core::{LayoutAnimation, LayoutCurve, LayoutTransition, element::IntoChild, prelude::*};

use super::{
    button::{focus_ring, icon_button},
    icons::{Icon, icon, icon_of},
    motion,
    status::Tone,
    text::{Type, heading, label},
    tokens::{self, Corner},
};

/// A screen that suits its window: `build` runs again when the window changes form (a phone's
/// column, a column, two panes), where sizes and what stands beside what differ. What a screen
/// keeps across that (its connection, what is typed) it makes before calling this.
pub fn for_form<E: IntoElement>(build: impl Fn() -> E + 'static) -> impl IntoElement {
    let form = computed(|| (tokens::compact(), tokens::panes()));
    let built = std::cell::Cell::new(false);
    dynamic(move || {
        let _form = form.get();
        // A window dragged across a form's line is still being dragged when its screen is
        // built again. On a Mac the host puts off placing and drawing views made during a
        // drag, and labels made then stayed blank after it. Asked to animate this change's
        // layout it places them at once, and the new form comes in over a moment.
        if built.replace(true) {
            let arrives = LayoutTransition::new(LayoutCurve::EaseOut, motion::INSTANT);
            animate_layout(LayoutAnimation { create: Some(arrives), update: None, delete: None });
        }
        untracked(&build)
    })
}

/// Whether the window has two panes now. Read while building: [`for_form`] builds again when
/// it changes.
pub fn panes() -> bool {
    tokens::panes()
}

/// A body that scrolls lets go of the keyboard as a phone's own lists do: a drag down takes the
/// keyboard with it, and so does a tap on nothing. A tap on a row or a field does what it says.
fn scrolling() -> Scroll {
    scroll().flex_1().keyboard_dismiss_mode(KeyboardDismissMode::Interactive).keyboard_taps(KeyboardTaps::Handled)
}

/// A group of sessions in the inbox under its name, with how many it holds. `empty` is what it
/// says with none, for a group that is always there.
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
        .child(label(name, Type::Meta).font_weight(FontWeight::SEMIBOLD).text_color(ink))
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

/// A group that folds to its name and count: the settled sessions. Its content shows either way;
/// its owner decides what that is while it is folded.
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
        .rounded(|| tokens::corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .accessibility_label(move || {
            Some(SharedString::from(format!("{name}: {}, {}", count(), if open() { "shown" } else { "folded" })))
        })
        .on_press(on_toggle)
        .child(icon_of(move || if open() { Icon::ChevronDown } else { Icon::ChevronRight }, 14.0))
        .child(label(name, Type::Meta).font_weight(FontWeight::SEMIBOLD))
        .child(label(move || SharedString::from(count().to_string()), Type::Meta));
    view().gap_0p5().child(head).child(content)
}

/// How tall the bar is. On a computer it is the window's title bar, and the window is told so.
pub const BAR: f32 = 44.0;

/// The room the bar's title leaves at each end, for the window's buttons and the host's name at
/// one and the bar's buttons at the other. The same at both, so the title is in the middle.
const BESIDE: f32 = 272.0;

/// The bar across the top of a screen. On a computer it is the window's own title bar: it moves
/// the window when dragged and keeps clear of the window's buttons. `lead` sits at its start,
/// `title` in its middle (left out of a narrow window, where there is no room), `trail` at its
/// end. A `quiet` title is the app's name, not something of the person's.
pub fn bar<L, T>(
    lead: impl IntoChild<L>,
    title: impl IntoReactive<SharedString>,
    quiet: impl Fn() -> bool + 'static,
    trail: impl IntoChild<T>,
) -> impl IntoElement {
    let middle = (!tokens::compact()).then(|| {
        // Over the whole bar, so the title is in the middle of the window whatever is beside it.
        // It lies over the bar's ends too, and lets every press through to them.
        view()
            .absolute()
            .inset_0()
            .pointer_events(PointerEvents::None)
            .items_center()
            .justify_center()
            .px(px(BESIDE))
            .child(label(title, Type::Step).font_weight(FontWeight::SEMIBOLD).number_of_lines(1).style_with(move |s| {
                if quiet() { s.text_color(|| theme().muted_foreground) } else { s.text_color(|| theme().foreground) }
            }))
    });
    // The title bar keeps its own content clear of the window's buttons, so the inset from the
    // window's edges belongs to the row inside it.
    title_bar().h(px(BAR)).child(middle).child(
        view()
            .flex_1()
            .h_full()
            .flex_row()
            .items_center()
            .px_3()
            .child(view().flex_row().items_center().child(lead))
            .child(view().flex_1())
            .child(view().flex_row().items_center().gap_1().child(trail)),
    )
}

/// The one column, centered in a wider window, inside the page inset.
fn column<M>(content: impl IntoChild<M>) -> View {
    view().items_center().px(px(tokens::inset())).child(view().w_full().max_w(px(tokens::COLUMN)).child(content))
}

/// A screen that fills its window: its bar on top ([`bar`]), and under it the inbox and the
/// Line. In one column the inbox is the whole body and the Line its foot. In two panes the
/// inbox stands at the side (while `side` says so) and `pane`, the open session, takes the rest,
/// with the Line under it. `over` floats just above the Line and takes no room: a toast.
/// `cover` lies over everything under the bar: a result that is open ([`result_frame`]). On a
/// phone, where `whole` says so, it lies over the bar too and has the whole screen: nothing
/// under it moves to make room, and the result's own bar is the only one.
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
    let over =
        column(view().relative().child(view().absolute().left_0().right_0().bottom(px(0.0)).child(over))).h(px(0.0));
    let foot = column(foot).pt_2().pb(px(inset));
    let body = if tokens::panes() {
        let list = view()
            .w(px(INBOX))
            .flex_shrink_0()
            .border_r(px(1.0))
            .border_color(|| theme().border)
            .style_when(move || !side(), |s| s.hidden())
            .child(inbox);
        let beside =
            view().flex_1().min_w(px(0.0)).child(view().flex_1().min_h(px(0.0)).child(pane)).child(over).child(foot);
        view().flex_1().min_h(px(0.0)).flex_row().child(list).child(beside)
    } else {
        view().flex_1().min_h(px(0.0)).child(view().flex_1().min_h(px(0.0)).child(inbox)).child(over).child(foot)
    };
    // The cover goes over the body alone, or over the bar and the body together.
    let all = if whole {
        let body = view().flex_1().min_h(px(0.0)).child(body);
        view().flex_1().min_h(px(0.0)).relative().child(bar).child(body).child(cover)
    } else {
        let body = view().flex_1().min_h(px(0.0)).relative().child(body).child(cover);
        view().flex_1().min_h(px(0.0)).child(bar).child(body)
    };
    // The keyboard takes the bottom of the screen and the home indicator's strip with it: the
    // Line then stands on the keyboard, whole, and not half under it.
    let shown = || keyboard_height().0 > 0.0;
    view().flex_1().pb_keyboard().bg(|| theme().background).text_color(|| theme().foreground).child(
        view().flex_1().pt_safe_area().px_safe_area().pb_safe_area().style_when(shown, |s| s.pb(px(0.0))).child(all),
    )
}

/// A result, opened: it covers the sessions and the Line. A thin bar (back, what it is, what of,
/// and `tools` at its end) and the result under it, edge to edge. The result is a page the
/// host serves, so the app needs no viewer of its own for it.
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
        .child(label(name, Type::Step).font_weight(FontWeight::SEMIBOLD).number_of_lines(1))
        .child(label(of, Type::Micro).number_of_lines(1).tabular_nums().text_color(|| theme().muted_foreground));
    let bar = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        // On the page's own ground, with a line under it: on a phone it is the screen's only
        // bar, and a tint of its own would stop short of the status bar above it.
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

/// How wide the inbox is beside the open session.
const INBOX: f32 = 300.0;

/// What the inbox's list holds, at least as tall as the list: `groups` at its top and `folds`
/// at its bottom, as far apart as the room allows. Once the groups fill the list, the folds
/// come after them and scroll with them.
fn ends() -> View {
    view().min_h(relative(1.0)).pt_1().pb_5().justify_between().gap_3()
}

/// The inbox at the side of two panes: one scrolling list, closer to its edges than a page's
/// column is, with `groups` at its top and `folds` at its bottom ([`ends`]), and `foot` in a row
/// that stays under it.
pub fn side_list<G, D, F>(
    groups: impl IntoChild<G>,
    folds: impl IntoChild<D>,
    foot: impl IntoChild<F>,
) -> impl IntoElement {
    let list = scrolling().flex_1().min_h(px(0.0)).test_id("inbox").child(ends().px_2().child(groups).child(folds));
    view().flex_1().min_h(px(0.0)).child(list).child(view().flex_row().items_center().px_2().py_2().child(foot))
}

/// The inbox as one column's body: the same list as at the side ([`side_list`]), in the
/// page's column.
pub fn column_list<G, D>(groups: impl IntoChild<G>, folds: impl IntoChild<D>) -> impl IntoElement {
    let measure = || view().w_full().max_w(px(tokens::COLUMN));
    let list = ends().items_center().px(px(tokens::inset()));
    scrolling().test_id("feed").child(list.child(measure().child(groups)).child(measure().child(folds)))
}

/// A frame's body that is one scrolling column: an open session, or what a result lists.
pub fn feed<M>(content: impl IntoChild<M>) -> impl IntoElement {
    scrolling().test_id("feed").child(column(view().gap_3().child(content)).pt_1().pb_5())
}

/// One column's body as the system's own pages: `under` stays, and a page put in `over`
/// ([`stacked`]) is pushed over it. On a phone going back from that page is then the system's
/// as well as the bar's: a swipe from the screen's left edge.
pub fn stack<U, O>(under: impl IntoChild<U>, over: impl IntoChild<O>) -> impl IntoElement {
    nav_stack().flex_1().child(stacked("under", || {}, under)).child(over)
}

/// A page of a [`stack`], named by `key`. It has no header of its own: the screen's bar
/// stands above the stack. `on_back` hears that the person went back the system's way, for
/// the screen to take the page out. On a computer the system's way back (the mouse's back
/// button, Escape) leaves the page where it is: going back there is the screen's own.
pub fn stacked<M>(key: impl Into<SharedString>, on_back: impl Fn() + 'static, content: impl IntoChild<M>) -> Screen {
    nav_page()
        .key(key)
        .header_visible(false)
        .pop_on_back(!is_desktop())
        .on_dismiss(on_back)
        .child(view().flex_1().bg(|| theme().background).child(content))
}

/// A frame's body when there is nothing to list: a few words in its middle, and `more` under
/// them (a command to run).
pub fn notice<M>(
    title: impl IntoReactive<SharedString>,
    words: impl IntoReactive<SharedString>,
    more: impl IntoChild<M>,
) -> View {
    // What stands under the words has the column's width to use, and is centred in it if it
    // takes less: so a field there is as wide whatever is said under it.
    let words = said(title, words).child(view().mt_2().w_full().items_center().child(more));
    middle(view().w_full().max_w(px(NOTICE)).child(words))
}

/// A notice's measure: its heading, its sentence and what stands under them share it, so a
/// field there is as wide as the words above it and has room at its sides on a phone.
const NOTICE: f32 = 320.0;

/// A title and a sentence under it, centred: what a [`notice`] and the [`home`] page open with.
fn said(title: impl IntoReactive<SharedString>, words: impl IntoReactive<SharedString>) -> View {
    view()
        .items_center()
        .gap_2()
        .child(heading(title).text_center())
        .child(label(words, Type::Body).text_center().text_pretty().text_color(|| theme().muted_foreground))
}

/// `content` in the middle of a frame's body, arriving as a line does. It scrolls, though it
/// seldom has to: what it holds may be a field, and a tap beside that lets go of the keyboard
/// as it does in a list. On a short screen the keyboard may also leave it less room than it
/// takes.
fn middle(content: View) -> View {
    let arrives = motion().entering(motion::line_arrives());
    let middle = view()
        .min_h(relative(1.0))
        .items_center()
        .justify_center()
        .px(px(tokens::inset()))
        .py_8()
        .child(content.bind_motion(&arrives));
    view().flex_1().child(scrolling().child(middle))
}

/// A frame's body with no session open and something to go back to: the words a [`notice`] would
/// say, and under them `recent`, lists ([`listing`]) set to the words' measure and read from
/// its edge.
pub fn home<M>(
    title: impl IntoReactive<SharedString>,
    words: impl IntoReactive<SharedString>,
    recent: impl IntoChild<M>,
) -> View {
    middle(view().w_full().max_w(px(440.0)).gap_6().child(said(title, words)).child(recent))
}

/// A short list on the [`home`] page, under its name.
pub fn listing<M>(name: &'static str, rows: impl IntoChild<M>) -> View {
    let name = label(name, Type::Meta).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().muted_foreground);
    view().gap_1().child(view().px_2p5().child(name)).child(view().gap_0p5().child(rows))
}

/// A frame's body while what it shows is on its way: a few quiet words in its middle, which a
/// short wait never shows.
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

/// A sentence about what just happened, above the Line for a moment.
pub fn toast(content: impl IntoReactive<SharedString>) -> View {
    let arrives = motion().entering(motion::line_arrives());
    view().bind_motion(&arrives).items_center().pb_2().child(
        view()
            .px_3p5()
            .py_2p5()
            .rounded(|| tokens::corner(Corner::Medium))
            .bg(|| theme().foreground)
            .shadow_lg()
            .child(label(content, Type::Step).text_color(|| theme().background)),
    )
}

/// A scrolling page: the background, and a single column that centers in a wide window.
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

/// A titled group on a page.
pub fn section<M>(title: &'static str, content: impl IntoChild<M>) -> View {
    view()
        .gap_3()
        .child(
            label(title, Type::Meta)
                .font_weight(FontWeight::SEMIBOLD)
                .uppercase()
                .letter_spacing(px(0.6))
                .text_color(|| theme().muted_foreground),
        )
        .child(content)
}

/// Controls side by side, wrapping when they run out of room.
pub fn row<M>(content: impl IntoChild<M>) -> View {
    view().flex_row().flex_wrap().items_center().gap_2().child(content)
}
