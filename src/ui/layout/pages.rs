use crate::i18n::Tr;
use crate::ui::room;
use nsh_core::HeaderTitleAlign;

use super::*;
enum PageTitle {
    Plain(Memo<BarTitle>),
    WithSubtitle(Memo<BarTitle>, AnyElement),
    Custom(AnyElement),
}

/// Horizontal width reserved in a system navigation bar for the leading back or sidebar button,
/// its outer margin, and breathing room beside the title.
const BAR_LEAD_RESERVE: f32 = 76.0;
/// Horizontal width reserved on the trailing side when no trailing bar buttons are shown.
const BAR_TRAIL_EMPTY_RESERVE: f32 = 20.0;
/// Base outer margin and gap on the trailing side when one or more bar buttons are shown.
const BAR_TRAIL_BASE_RESERVE: f32 = 36.0;
/// Per-button width inside a bar button pill/group (matches iOS Liquid Glass pills and Android
/// 48pt action buttons).
const BAR_BUTTON_WIDTH: f32 = 54.0;
/// Minimum title width budget so an unusually narrow viewport never collapses the title completely.
const BAR_TITLE_MIN_WIDTH: f32 = 80.0;

/// Usable horizontal width of a `PageBar` from its measured page width and the window's horizontal
/// safe room. Inside `frame` the stack is already inset by horizontal safe areas (`measured <=
/// across`), whereas inside a full-screen modal `measured` spans the whole window and still has to
/// stay clear of side safe areas (such as iPhone Duo's outer vertical status bar).
pub(super) fn bar_width_for_budget(measured: f32, in_panes: bool, across: f32) -> f32 {
    if measured > 0.0 { if in_panes { measured } else { measured.min(across) } } else { across }
}

/// Maximum width for a `PageBar` custom title view so long session titles truncate cleanly between
/// the leading and trailing navigation bar buttons instead of bleeding behind them.
pub(super) fn bar_title_max_width(bar_width: f32, lead_count: usize, trail_count: usize) -> f32 {
    let lead = BAR_LEAD_RESERVE + BAR_BUTTON_WIDTH * (lead_count.saturating_sub(1) as f32);
    let trail = if trail_count == 0 {
        BAR_TRAIL_EMPTY_RESERVE
    } else {
        BAR_TRAIL_BASE_RESERVE + BAR_BUTTON_WIDTH * (trail_count as f32)
    };
    (bar_width - lead - trail).max(BAR_TITLE_MIN_WIDTH)
}

/// The bar the system draws over a page of a stack on a phone: its title,
/// buttons at its start and buttons at its end. It steps aside while the
/// keyboard leaves it no room.
pub struct PageBar {
    title: Box<dyn Fn() -> SharedString>,
    title_view: Option<PageTitle>,
    title_align: HeaderTitleAlign,
    lead: Vec<BarButton>,
    trail: Vec<BarButton>,
    animation: Option<ScreenAnimation>,
}

impl PageBar {
    pub fn new(title: impl Fn() -> SharedString + 'static) -> Self {
        Self {
            title: Box::new(title),
            title_view: None,
            title_align: HeaderTitleAlign::Left,
            lead: Vec::new(),
            trail: Vec::new(),
            animation: None,
        }
    }

    /// A `BarTitle` (including loading/away badges) paired with a quiet single-line subtitle
    /// underneath (e.g. host, project, and branch on phone sessions where the bottom composer is a
    /// single capsule).
    pub fn titled_with_subtitle<S>(title: impl Fn() -> BarTitle + 'static, subtitle: impl IntoChild<S>) -> Self {
        let title = computed(title);
        let subtitle = view().flex_row().flex_shrink(1.0).min_w_0().items_center().child(subtitle).into_element();
        Self {
            title: Box::new(move || title.with(BarTitle::full)),
            title_view: Some(PageTitle::WithSubtitle(title, subtitle)),
            title_align: HeaderTitleAlign::Left,
            lead: Vec::new(),
            trail: Vec::new(),
            animation: None,
        }
    }

    pub fn titled(title: impl Fn() -> BarTitle + 'static) -> Self {
        let title = computed(title);
        Self {
            title: Box::new(move || title.with(BarTitle::full)),
            title_view: Some(PageTitle::Plain(title)),
            title_align: HeaderTitleAlign::Left,
            lead: Vec::new(),
            trail: Vec::new(),
            animation: None,
        }
    }

    pub fn with_title_view(self, view: impl IntoElement) -> Self {
        Self { title_view: Some(PageTitle::Custom(view.into_element())), title_align: HeaderTitleAlign::Center, ..self }
    }

    /// The buttons at the bar's start, in the order they read.
    pub fn lead(self, buttons: impl IntoIterator<Item = BarButton>) -> Self {
        Self { lead: buttons.into_iter().collect(), ..self }
    }

    /// The buttons at the bar's end, in the order they read.
    pub fn trail(self, buttons: impl IntoIterator<Item = BarButton>) -> Self {
        Self { trail: buttons.into_iter().collect(), ..self }
    }

    /// Transition animation used when this page enters and leaves its navigation stack.
    pub fn animation(self, animation: ScreenAnimation) -> Self {
        Self { animation: Some(animation), ..self }
    }

    /// This bar over `page`, on `ground`.
    fn over(
        self,
        page: NavPage,
        ground: impl Fn() -> AdaptiveColor + Copy + 'static,
        page_width: Signal<f32>,
    ) -> NavPage {
        let Self { title, title_view, title_align, lead, trail, animation } = self;
        let squeezed = squeezed();
        let lead_for_budget = lead.clone();
        let trail_for_budget = trail.clone();
        let budget = computed(move || {
            let measured = page_width.get();
            let bar_width = bar_width_for_budget(measured, room::panes(), room::across());
            let visible_lead = lead_for_budget.iter().filter(|button| button.visible()).count();
            let visible_trail = trail_for_budget.iter().filter(|button| button.visible()).count();
            bar_title_max_width(bar_width, visible_lead, visible_trail)
        });
        // The bar is Icebow's own background: under it, the system's would
        // show its own white, not the page's. Its title takes Icebow's ink:
        // Android's own follows the system theme, black on a dark page.
        let page = page
            .header_visible(move || !squeezed())
            .title(title)
            .header_title_align(title_align)
            .header_style_with(move |s| {
                s.bg(ground).text_color(crate::ui::paint::FOREGROUND).tint_color(|| theme().foreground)
            })
            .header_shadow_visible(false);
        let page = match animation {
            Some(animation) => page.animation(animation),
            None => page,
        };
        let page = match title_view {
            Some(PageTitle::Plain(title)) => page.header_title(
                bar_label(title, Type::Title, || false)
                    .test_id("page-bar-title")
                    .overflow_hidden()
                    .style_with(move |s| s.max_w(px(budget.get()))),
            ),
            Some(PageTitle::WithSubtitle(title, subtitle)) => page.header_title(
                view()
                    .test_id("session-bar-title")
                    .min_w_0()
                    .overflow_hidden()
                    .style_with(move |s| s.max_w(px(budget.get())))
                    .when(os() == nsh_core::platform::Os::Ios, |v| v.items_center())
                    .justify_center()
                    .child(
                        bar_label(title, Type::Step, || false)
                            .test_id("session-bar-title-line")
                            .style_with(move |s| s.max_w(px(budget.get()))),
                    )
                    .child(
                        view()
                            .flex_row()
                            .min_w_0()
                            .items_center()
                            .style_with(move |s| s.max_w(px(budget.get())))
                            .child(subtitle),
                    ),
            ),
            Some(PageTitle::Custom(view)) => page.header_title(view),
            None => page,
        };
        let page = if lead.is_empty() {
            page
        } else {
            let items = lead.clone();
            let items = move || items.iter().filter_map(BarButton::item).collect::<Vec<_>>();
            let row = view().flex_row().items_center().gap_0p5();
            let drawn = lead.into_iter().fold(row, |row, button| row.child(button.drawn()));
            page.header_left_items(items).header_left(drawn)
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
    stacked_in(nav_page(), content, key, bar, tokens::page(), on_back)
}

/// A page of the app itself, [`stacked`]: the picture chosen is behind what it holds and behind its
/// bar. Each has its own, so none shows through another as they move.
pub fn stacked_over_picture<M>(
    key: impl Into<SharedString>,
    bar: Option<PageBar>,
    on_back: impl Fn() + 'static,
    content: impl IntoChild<M>,
) -> NavPage {
    over_picture_from(|| safe_area().left.0, key, bar, on_back, content)
}

/// The page of a tablet's pane, [`stacked_over_picture`]: it starts where the frame's columns before
/// it end, and its picture goes on from theirs.
pub fn pane_over_picture<M>(key: impl Into<SharedString>, bar: Option<PageBar>, content: impl IntoChild<M>) -> NavPage {
    over_picture_from(hinge::pane_from(), key, bar, || {}, content)
}

/// The side panel, `panel`, with the picture chosen behind it.
pub fn panel_over_picture(panel: View) -> View {
    tokens::pictured_panel(panel, hinge::status_height())
}

fn over_picture_from<M>(
    from: impl Fn() -> f32 + Copy + 'static,
    key: impl Into<SharedString>,
    bar: Option<PageBar>,
    on_back: impl Fn() + 'static,
    content: impl IntoChild<M>,
) -> NavPage {
    let content = view().flex_1().min_h(px(0.0)).child(content);
    let page = nav_page().child(tokens::page_ground(from, hinge::status_height()));
    stacked_in(page, content, key, bar, tokens::bar_ground, on_back)
}

fn stacked_in(
    page: NavPage,
    content: View,
    key: impl Into<SharedString>,
    bar: Option<PageBar>,
    bar_ground: impl Fn() -> AdaptiveColor + Copy + 'static,
    on_back: impl Fn() + 'static,
) -> NavPage {
    let page_width = signal(0.0_f32);
    // Laid out under the system's bar: its top is where the bar ends and its width is the bar's
    // width (whether full-screen on a phone or a detail pane on a tablet).
    let content = if bar.is_some() {
        let overhead = use_context::<Overhead>();
        content.on_layout(move |laid: &Bounds<Points>| {
            if let Some(overhead) = overhead {
                overhead.set_reach(laid.origin.y.0);
            }
            let width = laid.size.width.0;
            if (page_width.get_untracked() - width).abs() > 0.5 {
                page_width.set(width);
            }
        })
    } else {
        content
    };
    let page = page.key(key).pop_on_back(!is_desktop()).on_dismiss(on_back).child(content);
    match bar {
        Some(bar) => bar.over(page, bar_ground, page_width),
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

/// A [`notice`] that is a whole page of the frame, down to its bottom. On a tabletop what it says
/// stands above the fold, and `more`, which is pressed, lies below it.
pub fn page_notice<M>(
    title: impl IntoReactive<SharedString>,
    words: impl IntoReactive<SharedString>,
    more: impl IntoChild<M>,
) -> View {
    let deck = deck();
    let page_height = signal(0.0_f32);
    let above = view().w_full().justify_center().child(said(title, words)).style_with(move |s| match deck() {
        Some((under, _)) => s.min_h(px((page_height.get() - under).max(0.0))).py_4(),
        None => s,
    });
    let fold = view()
        .flex_shrink_0()
        .style_with(move |s| s.h(px(deck().map_or(0.0, |(_, hinge)| hinge))))
        .pointer_events(PointerEvents::None);
    let below = view().mt_2().w_full().items_center().style_when(move || deck().is_some(), |s| s.mt_0().pt_4());
    let content = view()
        .w_full()
        .max_w(px(NOTICE))
        .style_when(move || deck().is_some(), |s| s.flex_1())
        .child(above)
        .child(fold)
        .child(below.child(more));
    middle_with(content, true).on_layout(move |bounds: &Bounds<Points>| page_height.set(bounds.size.height.0))
}

/// How far the page reaches below the top of a tabletop's fold, and how much of that is the fold,
/// while what stays at the bottom lies below it.
fn deck() -> impl Fn() -> Option<(f32, f32)> + Copy {
    let shelf = hinge::shelf();
    move || match shelf() {
        Shelf::Deck { under, hinge } => Some((under, hinge)),
        Shelf::Open | Shelf::Above { .. } => None,
    }
}

/// Calm full-page loading view while reaching paired computer(s) on cold launch.
/// Shows a centered spinner and headline immediately, lists each computer when multiple are
/// paired, and gently reveals a recovery hint + action once the offline grace period elapses.
pub fn connecting_notice<A>(
    headline: impl Fn() -> SharedString + Copy + 'static,
    peers: impl Fn() -> Vec<(SharedString, bool)> + Copy + 'static,
    settled: impl Fn() -> bool + Copy + 'static,
    settled_note: impl Fn() -> SharedString + Copy + 'static,
    action: impl Fn() -> A + Copy + 'static,
) -> View
where
    A: IntoElement + 'static,
{
    let peer_rows = computed(peers);
    let peer_card = when(
        move || peer_rows.with(|rows| rows.len() > 1),
        move || {
            let rows = dynamic(move || {
                let items = peer_rows.get();
                untracked(|| {
                    let count = items.len();
                    let list = items.into_iter().enumerate().fold(view().w_full(), |col, (idx, (name, is_settled))| {
                        let status = is_settled.then(|| {
                            view()
                                .flex_shrink_0()
                                .child(label(Tr("common.offline"), Type::Meta).text_color(crate::ui::paint::MUTED_FG))
                        });
                        let row = view()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .style_when(
                                move || idx + 1 < count,
                                |s| s.border_b(px(1.0)).border_color(crate::ui::paint::BORDER),
                            )
                            .child(
                                view()
                                    .flex_row()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .items_center()
                                    .gap_2()
                                    .child(status::computer_glyph(|| status::Reach::Away, 14.0))
                                    .child(
                                        label(name, Type::Meta)
                                            .font_weight(FontWeight::MEDIUM)
                                            .number_of_lines(1)
                                            .flex_shrink(1.0)
                                            .min_w(px(0.0))
                                            .text_color(crate::ui::paint::FOREGROUND),
                                    ),
                            )
                            .child(status);
                        col.child(row)
                    });
                    list.into_element()
                })
            });
            view()
                .mt_2()
                .w_full()
                .max_w(px(280.0))
                .rounded(crate::ui::paint::CORNER_MD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::CARD)
                .overflow_hidden()
                .child(rows)
        },
    );
    let recovery = when(settled, move || {
        let arrives = motion().entering(motion::line_arrives());
        view()
            .mt_3()
            .items_center()
            .gap_3()
            .bind_motion(&arrives)
            .child(label(settled_note, Type::Meta).text_center().text_pretty().text_color(crate::ui::paint::MUTED_FG))
            .child(action())
    });
    let body = view()
        .w_full()
        .max_w(px(NOTICE))
        .items_center()
        .gap_2p5()
        .role(AccessibilityRole::Status)
        .test_id("connecting-notice")
        .child(status::muted_ring(22.0))
        .child(
            label(headline, Type::Body)
                .font_weight(FontWeight::MEDIUM)
                .text_center()
                .text_color(crate::ui::paint::FOREGROUND),
        )
        .child(peer_card)
        .child(recovery);
    middle(body)
}

const NOTICE: f32 = 320.0;

fn said(title: impl IntoReactive<SharedString>, words: impl IntoReactive<SharedString>) -> View {
    let words = words.into_reactive();
    let has_words = words.clone();
    view().items_center().gap_2().child(heading(title).text_center()).child(when(
        move || !has_words.get().is_empty(),
        move || label(words.clone(), Type::Body).text_center().text_pretty().text_color(crate::ui::paint::MUTED_FG),
    ))
}

fn middle(content: View) -> View {
    middle_with(content, false)
}

/// `content` in the middle of its page. `spans` as [`hinge::Page::spans`]: over a tabletop's fold
/// it has the whole page, to lay itself around the fold.
fn middle_with(content: View, spans: bool) -> View {
    let arrives = motion().entering(motion::line_arrives());
    let room = hinge::covered_below();
    let deck = deck();
    let scrolled = element_ref();
    hinge::show_page(hinge::Page { view: scrolled, scrolls: true, spans });
    let middle = view()
        .min_h(relative(1.0))
        .items_center()
        .justify_center()
        .px(px(room::INSET))
        .style_with(move |s| {
            if spans && deck().is_some() { s.pt(px(0.0)).pb(px(room())) } else { s.pt_8().pb(px(32.0 + room())) }
        })
        .child(content.bind_motion(&arrives));
    view().flex_1().child(scrolling().element_ref(&scrolled).fading_edge_length(touch_bottom_fade).child(middle))
}

pub fn home<M>(title: impl IntoReactive<SharedString>, recent: impl IntoChild<M>) -> View {
    middle(view().w_full().max_w(px(HOME)).gap_6().child(heading(title).text_center()).child(recent))
}

const HOME: f32 = room::COLUMN;

/// Minimum keyboard height that collapses the centered home layout to the bottom of the pane.
/// Smaller bars (such as iPadOS's floating shortcut/input-assistant strip) leave plenty of room
/// below the lifted Line and should not yank the composer down to the bottom edge.
const HOME_KEYBOARD_COLLAPSE: f32 = 120.0;

/// A home page holding the Line in its middle, as a computer's or tablet's pane does: `title`
/// above it and `under` below it. The Line rises there from the bottom while the page shows, and
/// goes back down after (or while a docked software keyboard is up). On a tabletop `title` stands
/// above the fold, and the Line and `under` below it.
pub fn home_around_line<M>(title: impl IntoReactive<SharedString>, under: impl IntoChild<M>) -> View {
    let room = use_context::<Underneath>();
    let held = hinge::foot_height();
    let deck = deck();
    hinge::spans_fold();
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
        .px(px(room::INSET))
        .pb_6()
        .child(heading(title).text_center());
    let fold = view().flex_shrink_0().style_with(move |s| s.h(px(deck().map_or(0.0, |(_, hinge)| hinge))));
    let line = view().flex_shrink_0().style_with(move |s| s.h(px(held())));
    let under = view().w_full().max_w(px(HOME)).child(under);
    // Below the fold there may be less room than `under` takes, and nowhere to push the Line: it
    // scrolls there.
    let under = if is_desktop() {
        under.into_element()
    } else {
        scroll()
            .w_full()
            .flex_shrink_0()
            .scrollable(move || deck().is_some())
            .style_when(move || deck().is_some(), |s| s.flex_shrink(1.0).min_h(px(0.0)))
            .child(view().items_center().child(under))
            .into_element()
    };
    let below = view()
        .flex_1()
        .flex_grow(3.0)
        .flex_shrink_0()
        .items_center()
        .px(px(room::INSET))
        .pb_8()
        .style_with(move |s| match deck() {
            Some((reach, hinge)) => s.flex_none().basis(px((reach - hinge - held()).max(0.0))).pb_2(),
            None => s,
        })
        .style_when(keyboard_collapses, |s| s.hidden())
        .on_layout(move |bounds: &Bounds<Points>| {
            let height = bounds.size.height.0;
            if below_height.get_untracked() != height {
                below_height.set(height);
            }
        })
        .child(under);
    view().flex_1().bind_motion(&arrives).child(above).child(fold).child(line).child(below)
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
            .rounded(crate::ui::paint::CORNER_SM)
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .active(|s| s.bg(crate::ui::paint::BORDER))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(more()))
            .on_press(on_more)
            .nav_focus_in_scope(12, 10, false, move || {
                on_more();
                true
            })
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
        .child(view().bind_motion(&shows).child(label(words, Type::Step).text_color(crate::ui::paint::MUTED_FG)))
}

pub fn toast(content: impl IntoReactive<SharedString>) -> View {
    let text = content.into_reactive();
    let hidden_for = signal(None::<SharedString>);
    let arrives = motion().entering(motion::line_arrives());
    view()
        .bind_motion(&arrives)
        .items_center()
        .px_3()
        .pb_2()
        .style_when(
            {
                let text = text.clone();
                move || hidden_for.get().as_ref() == Some(&text.get())
            },
            |s| s.hidden(),
        )
        .child(
            nsh_base::button()
                .max_w(px(520.0))
                .px_3p5()
                .py_2()
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(|| tokens::ink(Ink::Toast))
                .shadow_md()
                .pointer_events(PointerEvents::Auto)
                .role(AccessibilityRole::Status)
                .on_press({
                    let text = text.clone();
                    move || hidden_for.set(Some(text.get()))
                })
                .child(
                    label(text, Type::Meta)
                        .number_of_lines(4)
                        .text_pretty()
                        .text_color(|| tokens::ink(Ink::ToastForeground)),
                ),
        )
}

/// What is `told`, while something is, as a [`toast`] near the lower edge of what lies over the
/// pages: on the right page of a book.
pub fn toast_over(told: impl Fn() -> Option<SharedString> + Copy + 'static) -> impl IntoElement {
    toast_from(told, page_left)
}

/// A capsule that floats over the pages and any dialog on them for as long as something is `told`:
/// `glyph`, what is told, and the buttons `acts` makes, which take the focus by
/// [`NavFocusable::nav_focus_in_scope`]. `place` says how far from which edge it is.
pub fn floating_pill<E: IntoElement + 'static>(
    id: &'static str,
    glyph: Icon,
    told: impl Fn() -> Option<SharedString> + Copy + 'static,
    place: impl Fn(View) -> View + Copy + 'static,
    acts: impl Fn() -> E + Copy + 'static,
) -> impl IntoElement {
    let (lift, on_screen) = arriving(move || told().is_some());
    // What was told last is still read while it leaves.
    let words = signal(SharedString::default());
    effect(move || {
        if let Some(told) = told() {
            words.set(told);
        }
    });
    when(on_screen, move || {
        place(view().absolute().left(move || px(page_left())).right_0())
            .px_3()
            .items_center()
            .pointer_events(PointerEvents::BoxNone)
            .child(
                view()
                    .bind_motion(&lift)
                    .max_w(px(520.0))
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .pl_3()
                    .pr_1p5()
                    .py_1()
                    .rounded_full()
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .shadow_lg()
                    .test_id(id)
                    .child(view().flex_shrink_0().text_color(|| tokens::ink(Ink::Live)).child(icon(glyph, 14.0)))
                    .child(
                        label(move || words.get(), Type::Step)
                            .font_weight(FontWeight::MEDIUM)
                            .number_of_lines(1)
                            .flex_shrink(1.0)
                            .min_w(px(0.0))
                            .text_color(crate::ui::paint::FOREGROUND),
                    )
                    .child(crate::keybindings::floating_scope(crate::keybindings::NavZone::Session, move || {
                        view().flex_row().flex_shrink_0().items_center().gap_2().child(acts())
                    })),
            )
    })
}

/// Where what lies over the pages begins: at the right page of a book, clear of its fold.
fn page_left() -> f32 {
    hinge::columns_in(room::fold_posture(), false, false).lead
}

/// As [`toast_over`], in a sheet, which the system places.
pub(super) fn toast_in_sheet(told: impl Fn() -> Option<SharedString> + Copy + 'static) -> impl IntoElement {
    toast_from(told, || 0.0)
}

fn toast_from(
    told: impl Fn() -> Option<SharedString> + Copy + 'static,
    left: impl Fn() -> f32 + Copy + 'static,
) -> impl IntoElement {
    let below = room_below();
    when(
        move || told().is_some(),
        move || {
            view()
                .absolute()
                .left(move || px(left()))
                .right_0()
                .bottom(move || px(below().max(safe_area().bottom.0) + 16.0))
                .pb_keyboard()
                .pointer_events(PointerEvents::BoxNone)
                .child(toast(move || told().unwrap_or_default()))
        },
    )
}

pub fn row<M>(content: impl IntoChild<M>) -> View {
    view().flex_row().flex_wrap().items_center().gap_2().child(content)
}
