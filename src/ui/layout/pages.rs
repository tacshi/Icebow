use super::*;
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

    /// A system navigation bar title paired with a quiet single-line subtitle underneath (e.g.
    /// host, project, and branch on phone sessions where the bottom composer is a single capsule).
    pub fn with_subtitle<S>(title: impl Fn() -> SharedString + 'static, subtitle: impl IntoChild<S>) -> Self {
        let title = computed(title);
        let view = view()
            .test_id("session-bar-title")
            .min_w_0()
            .when(os() == nsh_core::platform::Os::Ios, |v| v.items_center())
            .justify_center()
            .child(
                label(move || title.get(), Type::Step)
                    .font_weight(STRONG)
                    .number_of_lines(1)
                    .text_color(|| theme().foreground),
            )
            .child(subtitle)
            .into_element();
        Self { title: Box::new(move || title.get()), title_view: Some(view), lead: None, trail: Vec::new() }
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
        // The bar is Alton's own background: under it, the system's would
        // show its own white, not the page's. Its title takes Alton's ink:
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
    nav_stack().flex_1().min_h(px(0.0)).child(under).child(over)
}

/// A page of a stack, under the system's `bar` where it draws one (phones).
pub fn stacked<M>(
    key: impl Into<SharedString>,
    bar: Option<PageBar>,
    on_back: impl Fn() + 'static,
    content: impl IntoChild<M>,
) -> NavPage {
    let content = view().flex_1().min_h(px(0.0)).bg(tokens::page()).child(content);
    // Laid out under the system's bar, its top is where the bar ends.
    let content = match use_context::<Overhead>().filter(|_| bar.is_some()) {
        Some(overhead) => content.on_layout(move |laid: &Bounds<Points>| overhead.set_reach(laid.origin.y.0)),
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

/// Minimum keyboard height that collapses the centered home layout to the bottom of the pane.
/// Smaller bars (such as iPadOS's floating shortcut/input-assistant strip) leave plenty of room
/// below the lifted Line and should not yank the composer down to the bottom edge.
const HOME_KEYBOARD_COLLAPSE: f32 = 120.0;

/// A home page holding the Line in its middle, as a computer's or tablet's pane does: `title`
/// above it and `under` below it. The Line rises there from the bottom while the page shows, and
/// goes back down after (or while a docked software keyboard is up).
pub fn home_around_line<M>(title: impl IntoReactive<SharedString>, under: impl IntoChild<M>) -> View {
    let room = use_context::<Underneath>();
    let held = room_below();
    let below_height = signal(0.0_f32);
    let keyboard_collapses = || keyboard_height().0 >= HOME_KEYBOARD_COLLAPSE;
    if let Some(room) = room {
        effect(move || {
            let target = if keyboard_collapses() { 0.0 } else { below_height.get() };
            room.set_lift(target);
        });
        cleanup(move || {
            room.clear_lift();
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
        .style_when(keyboard_collapses, |s| s.hidden())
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
            .active(|s| s.bg(|| theme().border))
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
