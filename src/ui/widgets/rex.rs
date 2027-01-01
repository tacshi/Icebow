//! The rows of the `Rex` sidebar and mobile list:
//! - Compact filter icon button + popover/menu (`All` / `Active` + `Hide empty sessions`).
//! - A server's caption: its icon and name, with what can be done to it at the end.
//! - A session's row, which folds the tabs under it. A session with one tab has none: the tab's row
//!   stands for both.
//! - A tab's row: Rex's green `>_` tile or the icon of what runs in it, its name, what there is to
//!   know about it, its OSC 7501 status, and touch swipe actions.
//!
//! What a row offers shows under the pointer or the keyboard's focus. A finger has neither, so there
//! a caption's and a session's buttons stay, and a tab's are in its swipes and its menu.

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use crate::ui::room;
use std::rc::Rc;

use nsh_base::{ButtonElement, MenuButtonItem, PopoverEvent, popover, theme};
use nsh_core::{
    element::{IntoChild, StyleRefinement},
    prelude::*,
};

use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, focus_ring, hint_on, sized_icon_button},
        icons::{Icon, ToolIcon, icon, icon_of, terminal_badge, tool_badge},
        layout::system_menu,
        motion,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
        widgets::{RowSwipes, SwipeAct},
    },
};

const SWIPE_ACT_W: f32 = 64.0;
const LEADING_MAX: f32 = 88.0;

/// Visual state tier of a Rex tab row in the sidebar/list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RexTabTone {
    Blocked,
    Error,
    Working,
    Done,
    Idle,
}

impl RexTabTone {
    pub fn dot_color(self) -> AdaptiveColor {
        match self {
            Self::Blocked => tokens::ink(Ink::Attention),
            Self::Working => tokens::ink(Ink::Live),
            Self::Error => theme().destructive,
            Self::Done => tokens::ink(Ink::Success),
            Self::Idle => theme().muted_foreground.opacity(0.45),
        }
    }

    pub fn text_color(self) -> AdaptiveColor {
        match self {
            Self::Blocked => tokens::ink(Ink::AttentionText),
            Self::Working => tokens::ink(Ink::Live),
            Self::Error => theme().destructive,
            Self::Done | Self::Idle => theme().muted_foreground,
        }
    }
}

/// One icon tile in a Rex sidebar tab row's stacked deck: either Rex's own green-on-dark `>_` tile
/// for a plain shell or a recognized running tool / coding agent app tile (e.g. Homebrew, Claude).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RexIconBadge {
    Terminal,
    Tool(ToolIcon),
}

/// Snapshot of display state rendered by [`rex_tab_row`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RexTabFace {
    pub primary: SharedString,
    pub detail: SharedString,
    pub detail_attention: bool,
    /// Ordered front-to-back badges for the tab's panes (1 for single pane, up to 3 stacked for split tabs).
    pub badges: Vec<RexIconBadge>,
    pub tone: RexTabTone,
    pub status_word: Option<SharedString>,
    pub pane_count: usize,
    pub host_badge: Option<SharedString>,
    pub can_ack: bool,
    pub spoken: SharedString,
}

/// Compact `ListFilter` icon button for the `Rex` sidebar search row: opens an anchored filter
/// popover on desktop (or native system menu on touch) with `All` / `Active` selection and a
/// `Hide empty sessions` toggle, showing an accent dot whenever a filter is active.
#[allow(clippy::too_many_arguments)]
pub fn rex_filter_button(
    active_only: impl Fn() -> bool + Copy + 'static,
    active_count: impl Fn() -> usize + Copy + 'static,
    hide_empty: impl Fn() -> bool + Copy + 'static,
    empty_count: impl Fn() -> usize + Copy + 'static,
    on_set_active: impl Fn(bool) + Copy + 'static,
    on_toggle_empty: impl Fn() + Copy + 'static,
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> AnyElement {
    let is_filtered = move || active_only() || hide_empty();
    let spoken = move || match (active_only(), hide_empty()) {
        (false, false) => tr("app.widgets_rex.filter_rex"),
        (true, false) => tr("app.widgets_rex.filter_rex_active_only"),
        (false, true) => tr("app.widgets_rex.filter_rex_hiding_empty_sessions"),
        (true, true) => tr("app.widgets_rex.filter_rex_active_only_hiding_empty_sess"),
    };
    let tip = move || match (active_only(), hide_empty()) {
        (false, false) => tr("app.widgets_rex.filter_rex"),
        (true, false) => tr("app.widgets_rex.filter_rex_active"),
        (false, true) => tr("app.widgets_rex.filter_rex_hiding_empty"),
        (true, true) => tr("app.widgets_rex.filter_rex_active_hiding_empty"),
    };

    // On the corner of the icon, in the middle of a button of `side`.
    let dot = move |side: f32| {
        when(is_filtered, move || {
            view()
                .test_id("rex-filter-dot")
                .absolute()
                .top(px(side / 2.0 - 11.0))
                .right(px(side / 2.0 - 11.0))
                .size(px(6.0))
                .rounded_full()
                .bg(crate::ui::paint::LIVE)
                .pointer_events(PointerEvents::None)
        })
    };

    if !is_desktop() {
        let side = room::touch_target();
        let face = view()
            .size(px(side))
            .relative()
            .items_center()
            .justify_center()
            .child(icon(Icon::Filter, 16.0))
            .child(dot(side));
        return system_menu(
            spoken,
            move || {
                let active_title = match active_count() {
                    0 => tr_string("app.widgets_rex.active"),
                    n => tr_args_string("app.widgets_rex.active_n", &[("n", &n)]),
                };
                let mut sections = vec![
                    MenuButtonItem::section(
                        tr("common.show"),
                        vec![
                            MenuButtonItem::new("all", tr("app.widgets_rex.all")).checked(!active_only()),
                            MenuButtonItem::new("active", active_title).checked(active_only()),
                        ],
                    )
                    .single_selection(true),
                ];
                if empty_count() > 0 || hide_empty() {
                    sections.push(MenuButtonItem::section(
                        "",
                        vec![
                            MenuButtonItem::new("hide-empty", tr("app.widgets_rex.hide_empty_sessions"))
                                .checked(hide_empty()),
                        ],
                    ));
                }
                sections
            },
            move |picked| match picked {
                "all" => on_set_active(false),
                "active" => on_set_active(true),
                "hide-empty" => on_toggle_empty(),
                _ => {}
            },
            face,
        )
        .test_id("rex-filter-button")
        .flex_shrink_0()
        .rounded(crate::ui::paint::CORNER_MD)
        .text_color(move || if is_filtered() { theme().foreground } else { theme().muted_foreground })
        .style_when(is_filtered, |s| s.bg(crate::ui::paint::MUTED))
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .into_element();
    }

    let open = signal(false);
    let scale = motion::press_scale(true);
    let wash = move || if on_sidebar() { tokens::ink(Ink::SidebarAccent) } else { theme().muted };
    let lit = move || open.get() || is_filtered();

    let trigger = nsh_base::button()
        .test_id("rex-filter-button")
        .accessibility_label(move || Some(spoken()))
        .selected(is_filtered)
        .size(px(30.0))
        .relative()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_MD)
        .text_color(move || if lit() { theme().foreground } else { theme().muted_foreground })
        .style_when(lit, move |s| s.bg(wash))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(move |s| s.bg(wash).text_color(crate::ui::paint::FOREGROUND))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .nav_focus_scoped(NavZone::Sidebar, 2, 10, false, move || {
            open.update(|v| *v = !*v);
            true
        })
        .child(icon(Icon::Filter, 15.0))
        .child(dot(30.0))
        .child(when(move || !open.get(), move || hint_on(tip, Placement::Bottom)));

    let make_row = move |id: &'static str,
                         caption: SharedString,
                         checked: Rc<dyn Fn() -> bool>,
                         count: Option<Rc<dyn Fn() -> usize>>,
                         order: u16,
                         first: bool,
                         on_pick: Rc<dyn Fn()>| {
        let checked_icon = Rc::clone(&checked);
        let checked_sel = Rc::clone(&checked);
        let on_pick_nav = Rc::clone(&on_pick);
        let badge = count.map(|c| {
            let c_show = Rc::clone(&c);
            let c_text = Rc::clone(&c);
            when(
                move || c_show() > 0,
                move || {
                    let c_text = Rc::clone(&c_text);
                    label(move || SharedString::from(c_text().to_string()), Type::Micro)
                        .tabular_nums()
                        .font_weight(STRONG)
                        .px_1p5()
                        .py(px(1.0))
                        .rounded_full()
                        .bg(crate::ui::paint::MUTED)
                        .text_color(crate::ui::paint::MUTED_FG)
                },
            )
        });
        nsh_base::button()
            .test_id(id)
            .selected(move || checked_sel())
            .accessibility_label({
                let caption = caption.clone();
                move || Some(caption.clone())
            })
            .w_full()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2p5()
            .py_1p5()
            .rounded(crate::ui::paint::CORNER_SM)
            .text_color(crate::ui::paint::FOREGROUND)
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .active(|s| s.bg(|| theme().border.opacity(0.75)))
            .focus_visible(focus_ring)
            .on_press(move || {
                open.set(false);
                on_pick();
            })
            .nav_focus_in_trap(0, order, first, move || {
                open.set(false);
                on_pick_nav();
                true
            })
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        view()
                            .size(px(14.0))
                            .items_center()
                            .justify_center()
                            .child(when(move || checked_icon(), || icon(Icon::Check, 13.0))),
                    )
                    .child(label(caption, Type::Step)),
            )
            .child(badge)
    };

    let show_empty_row = move || empty_count() > 0 || hide_empty();
    let menu_body = move || {
        focus_scope(
            NavZone::Sidebar,
            move || open.get(),
            true,
            Some(Rc::new(move || {
                open.set(false);
                true
            })),
            move || {
                let all_item = make_row(
                    "rex-filter-all",
                    tr("app.widgets_rex.all"),
                    Rc::new(move || !active_only()),
                    None,
                    10,
                    true,
                    Rc::new(move || on_set_active(false)),
                );
                let active_item = make_row(
                    "rex-filter-active",
                    tr("app.widgets_rex.active"),
                    Rc::new(active_only),
                    Some(Rc::new(active_count)),
                    20,
                    false,
                    Rc::new(move || on_set_active(true)),
                );
                let empty_section = when(show_empty_row, move || {
                    let item = make_row(
                        "rex-toggle-empty",
                        tr("app.widgets_rex.hide_empty_sessions"),
                        Rc::new(hide_empty),
                        None,
                        30,
                        false,
                        Rc::new(on_toggle_empty),
                    );
                    view()
                        .w_full()
                        .child(view().my_0p5().mx_1().h(px(1.0)).bg(|| theme().border.opacity(0.8)))
                        .child(item)
                });
                view()
                    .test_id("rex-filter-popover")
                    .w(px(200.0))
                    .p_1()
                    .gap_0p5()
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::POPOVER)
                    .shadow_lg()
                    .child(
                        label(Tr("common.show"), Type::Micro)
                            .font_weight(STRONG)
                            .px_2p5()
                            .pt_1()
                            .pb_0p5()
                            .text_color(crate::ui::paint::MUTED_FG),
                    )
                    .child(all_item)
                    .child(active_item)
                    .child(empty_section)
            },
        )
    };

    motion::animate_popover(
        popover()
            .open(move || Some(open.get()))
            .on_open_change(move |ev: &PopoverEvent| {
                if let PopoverEvent::OpenChange(next, _) = ev {
                    open.set(*next);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::End)
            .offset(px(6.0))
            .margin(px(8.0))
            .trigger(trigger)
            .child(dynamic(menu_body)),
        Placement::Bottom,
        Align::End,
    )
    .into_element()
}

/// Side of a button at the end of a caption or a row: all of a finger's target on touch, as what
/// stands under a caption would take the presses that land outside it.
fn row_button_side() -> f32 {
    if is_desktop() { 22.0 } else { room::touch_target() }
}

/// The space between two of those buttons.
fn row_button_gap() -> f32 {
    if is_desktop() { 2.0 } else { 0.0 }
}

/// How far the last of those buttons is from the end of its row.
fn row_buttons_end() -> f32 {
    if is_desktop() { 4.0 } else { 0.0 }
}

/// How much of a row's end `count` buttons take.
fn row_buttons_room(count: usize) -> f32 {
    if count == 0 { 0.0 } else { row_buttons_end() + count as f32 * (row_button_side() + row_button_gap()) }
}

/// How far a row's content is from its edge.
fn row_inset() -> f32 {
    if is_desktop() { 8.0 } else { 10.0 }
}

/// The column of icons that the names in the list line up after.
fn icon_slot() -> f32 {
    if is_desktop() { 26.0 } else { 36.0 }
}

fn row_wash() -> AdaptiveColor {
    if is_desktop() && room::panes() { tokens::ink(Ink::SidebarAccent) } else { theme().muted }
}

/// A small button at the end of a caption or a row, such as the `+` that adds a tab to a session.
pub fn rex_row_button(glyph: Icon, spoken: impl Fn() -> SharedString + Copy + 'static) -> ButtonElement {
    sized_icon_button(glyph, if is_desktop() { 14.0 } else { 16.0 }, row_button_side(), 0.0, spoken)
}

/// The `...` among a caption's [`rex_row_button`]s, which opens a menu of `items`. `open` says
/// whether that is open, where the app draws it.
pub fn rex_row_menu(
    test_id: &str,
    name: impl Fn() -> SharedString + 'static,
    items: impl Fn() -> Vec<MenuButtonItem> + 'static,
    on_select: impl Fn(&str) + 'static,
    open: Signal<bool>,
) -> AnyElement {
    let face = view().size(px(row_button_side())).items_center().justify_center().child(icon(Icon::More, 16.0));
    system_menu(name, items, on_select, face)
        .on_shown(move |shown: &bool| open.set(*shown))
        .test_id(test_id)
        .flex_shrink_0()
        .rounded(crate::ui::paint::CORNER_SM)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .into_element()
}

/// The buttons at the end of a row (a `group()`), side by side. With a pointer they show while it is
/// on the row or the row has the focus, and what they cover goes by the same rule ([`makes_way`]).
fn row_buttons(buttons: View) -> View {
    let buttons = buttons.flex_row().flex_shrink_0().items_center().gap(px(row_button_gap()));
    if !is_desktop() {
        return buttons;
    }
    buttons
        .opacity(0.0)
        .pointer_events(PointerEvents::None)
        .group_hover(show_row_buttons)
        .group_focus_within(show_row_buttons)
}

fn show_row_buttons(s: StyleRefinement) -> StyleRefinement {
    s.opacity(1.0).pointer_events(PointerEvents::BoxNone)
}

/// Fades what a row shows where its [`row_buttons`] come.
fn makes_way(s: StyleRefinement) -> StyleRefinement {
    s.group_hover(|s| s.opacity(0.0)).group_focus_within(|s| s.opacity(0.0))
}

/// [`row_buttons`] over the end of a row that is a button itself, and so cannot have them inside it.
fn row_buttons_over(buttons: View) -> View {
    row_buttons(buttons).absolute().top(px(0.0)).bottom(px(0.0)).right(px(row_buttons_end()))
}

/// The caption above a server's sessions: its icon and name, a dot while it is offline, and the
/// `buttons` in a view of their own, which stay while `held`.
pub fn rex_server_header(
    glyph: impl IntoReactive<Icon>,
    name: impl IntoReactive<SharedString>,
    connected: impl Fn() -> bool + Copy + 'static,
    buttons: View,
    held: impl Fn() -> bool + 'static,
) -> View {
    let touch = !is_desktop();
    let glyph = glyph.into_reactive();
    let status_dot = when(
        move || !connected(),
        || view().size(px(6.0)).flex_shrink_0().rounded_full().bg(|| theme().muted_foreground.opacity(0.5)),
    );
    let lead = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .text_color(crate::ui::paint::MUTED_FG)
        .child(
            view()
                .w(px(icon_slot()))
                .flex_shrink_0()
                .items_center()
                .child(icon_of(move || glyph.get(), if touch { 17.0 } else { 14.0 })),
        )
        .child(
            label(name, if touch { Type::Step } else { Type::Meta })
                .font_weight(STRONG)
                .number_of_lines(1_u32)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .child(status_dot);

    view()
        .group()
        .flex_row()
        .min_h(px(room::section_header_height().max(row_button_side())))
        .items_center()
        .gap_2()
        .pl(px(row_inset()))
        .pr(px(row_buttons_end()))
        .child(lead)
        .child(row_buttons(buttons).style_when(held, show_row_buttons))
}

/// What a session's row says: its `mark`, name, and how many tabs it has.
fn session_line(
    mark: impl IntoReactive<Icon>,
    name: impl Fn() -> SharedString + 'static,
    tab_count: impl Fn() -> usize + 'static,
) -> View {
    let touch = !is_desktop();
    let mark = mark.into_reactive();
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .child(
            view()
                .w(px(icon_slot()))
                .flex_shrink_0()
                .items_center()
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon_of(move || mark.get(), if touch { 15.0 } else { 13.0 })),
        )
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_baseline()
                .gap_2()
                .child(
                    label(name, if touch { Type::Body } else { Type::Step })
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(crate::ui::paint::FOREGROUND),
                )
                .child(
                    label(
                        move || SharedString::from(tab_count().to_string()),
                        if touch { Type::Meta } else { Type::Micro },
                    )
                    .tabular_nums()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG),
                ),
        )
}

fn session_line_height() -> f32 {
    if is_desktop() { 28.0 } else { room::touch_target() }
}

/// The row of a session whose tabs are all in view under it, as in what a search found.
pub fn rex_session_caption(name: impl Fn() -> SharedString + 'static, tab_count: impl Fn() -> usize + 'static) -> View {
    view().flex_row().w_full().min_h(px(session_line_height())).px(px(row_inset())).child(session_line(
        Icon::Rex,
        name,
        tab_count,
    ))
}

/// The row of a session with several tabs: pressing it folds or unfolds them, and `button` adds one.
pub fn rex_session_header(
    key: &str,
    name: impl Fn() -> SharedString + Copy + 'static,
    tab_count: impl Fn() -> usize + Copy + 'static,
    expanded: impl Fn() -> bool + Copy + 'static,
    button: ButtonElement,
    on_toggle: impl Fn() + Copy + 'static,
) -> View {
    let spoken = move || {
        let count = SharedString::from(tab_count().to_string());
        tr_args("i18n_fixes.rex_session_spoken", &[("name", &name()), ("count", &count)])
    };
    let toggle = nsh_base::button()
        .test_id(&format!("{key}-toggle"))
        .flex_row()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(session_line_height()))
        .items_center()
        .pl(px(row_inset()))
        .pr(px(row_buttons_room(1)))
        .rounded(crate::ui::paint::CORNER_MD)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .when(is_desktop(), |b| b.group_hover(|s| s.bg(|| row_wash().opacity(0.6))))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .expanded(move || Some(expanded()))
        .on_press(on_toggle)
        .child(session_line(
            computed(move || if expanded() { Icon::ChevronDown } else { Icon::ChevronRight }),
            name,
            tab_count,
        ));
    view().w_full().relative().group().child(toggle).child(row_buttons_over(view().child(button)))
}

/// The tabs of a session, on a rail that comes down from its row's chevron.
pub fn rex_tab_tree<M>(tabs: impl IntoChild<M>) -> View {
    view()
        .ml(px(row_inset() + icon_slot() / 2.0 - 1.0))
        .pl(px(4.0))
        .border_l(px(1.5))
        .border_color(crate::ui::paint::BORDER)
        .child(tabs)
}

/// The row of a session or a server with nothing in it yet, which starts it when pressed.
pub fn rex_empty_row(
    test_id: &str,
    name: Option<Memo<SharedString>>,
    says: Tr,
    spoken: impl Fn() -> SharedString + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let touch = !is_desktop();
    nsh_base::button()
        .test_id(test_id)
        .w_full()
        .min_h(px(row_height()))
        .flex_row()
        .items_center()
        .gap_2()
        .px(px(row_inset()))
        .rounded(crate::ui::paint::CORNER_MD)
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| row_wash().opacity(0.6)).text_color(crate::ui::paint::FOREGROUND))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .on_press(on_press)
        .child(view().w(px(icon_slot())).flex_shrink_0().items_center().child(icon(Icon::Plus, 14.0)))
        .child(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_baseline()
                .gap_2()
                .child(name.map(|name| {
                    label(move || name.get(), if touch { Type::Title } else { Type::Step })
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1_u32)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(crate::ui::paint::FOREGROUND)
                }))
                .child(label(says, if touch { Type::Body } else { Type::Meta }).number_of_lines(1_u32).flex_shrink_0()),
        )
}

const MAX_STACKED_BADGES: usize = 3;
/// How wide a shell tile's light rim is, and the hairline around it.
const RIM: f32 = 0.5;

/// One tile of the deck, `side` wide: a tool's is square, a plain shell's shorter, as in Rex. A
/// shell's tile `behind` another goes without its rim, which would be all that peeks out of it.
fn render_badge_tile(badge: RexIconBadge, side: f32, radius: f32, behind: bool) -> View {
    match badge {
        RexIconBadge::Terminal if behind => view().flex_shrink_0().child(terminal_badge(side)),
        RexIconBadge::Terminal => view()
            .flex_shrink_0()
            .p(px(RIM))
            .rounded(px(radius))
            .border(px(RIM))
            .border_color(|| theme().foreground.opacity(0.18))
            .bg(crate::ui::paint::CARD)
            .child(terminal_badge(side - 4.0 * RIM)),
        RexIconBadge::Tool(tool) => view()
            .size(px(side))
            .flex_shrink_0()
            .overflow_hidden()
            .items_center()
            .justify_center()
            .rounded(px(radius))
            .border_1()
            .border_color(|| theme().border.opacity(0.28))
            .child(tool_badge(tool, side)),
    }
}

/// Stacked app-badge deck leading each Rex tab row: displays a single rounded-square tile for
/// single-pane tabs, or up to 3 vertically stacked cards (front active pane lifted over peeking
/// sibling panes with a crisp row-surface cutout ring) matching Rex's official client.
fn rex_tab_icon_stack(
    key: &str,
    badges: impl Fn() -> Vec<RexIconBadge> + Copy + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
) -> View {
    let touch = !is_desktop();
    let slot = icon_slot();
    let key_owned = key.to_owned();
    let badges_memo = computed(badges);

    view().size(px(slot)).flex_shrink_0().items_center().justify_center().child(dynamic(move || {
        let list = badges_memo.get();
        let count = list.len().clamp(1, MAX_STACKED_BADGES);
        let front = list.first().copied().unwrap_or(RexIconBadge::Terminal);

        if count == 1 {
            let (side, radius) = if touch { (32.0, 9.0) } else { (22.0, 6.0) };
            return render_badge_tile(front, side, radius, false)
                .test_id(&format!("{key_owned}-badge-0"))
                .into_element();
        }

        let ring_wrap = move |inner: View, pad: f32, radius: f32, top: Option<f32>, bottom: Option<f32>, left: f32| {
            let mut wrap = view()
                .absolute()
                .left(px(left))
                .p(px(pad))
                .rounded(px(radius + pad))
                .bg(move || row_surface_bg(selected()))
                .transition_colors()
                .duration(motion::INSTANT)
                .ease_out()
                .child(inner);
            if let Some(t) = top {
                wrap = wrap.top(px(t));
            }
            if let Some(b) = bottom {
                wrap = wrap.bottom(px(b));
            }
            wrap
        };

        if count == 2 {
            let back = list[1];
            let (back_side, back_r, back_top, back_left, front_side, front_r, ring_pad, front_left) = if touch {
                (26.0, 7.5, 0.5, 5.0, 30.0, 8.5, 1.5, 1.5)
            } else {
                (18.0, 5.0, 0.5, 4.0, 21.0, 5.5, 1.5, 1.0)
            };
            let back_tile = render_badge_tile(back, back_side, back_r, true)
                .test_id(&format!("{key_owned}-badge-1"))
                .absolute()
                .top(px(back_top))
                .left(px(back_left))
                .opacity(0.92);
            let front_tile =
                render_badge_tile(front, front_side, front_r, false).test_id(&format!("{key_owned}-badge-0"));
            let front_wrapped = ring_wrap(front_tile, ring_pad, front_r, None, Some(0.0), front_left);
            return view().relative().size(px(slot)).child(back_tile).child(front_wrapped).into_element();
        }

        // 3 stacked panes (capped at 3 visible cards).
        let mid = list[1];
        let back = list[2];
        let (b2_side, b2_r, b2_left, b1_side, b1_r, b1_pad, b1_top, b1_left, f_side, f_r, f_pad, f_left) = if touch {
            (20.0, 6.0, 8.0, 25.0, 7.0, 1.0, 3.0, 4.5, 29.0, 8.5, 1.5, 2.0)
        } else {
            (14.0, 4.0, 6.0, 18.0, 5.0, 1.0, 2.0, 3.0, 20.0, 5.5, 1.5, 1.5)
        };
        let back_tile = render_badge_tile(back, b2_side, b2_r, true)
            .test_id(&format!("{key_owned}-badge-2"))
            .absolute()
            .top(px(0.0))
            .left(px(b2_left))
            .opacity(0.72);
        let mid_tile =
            render_badge_tile(mid, b1_side, b1_r, true).test_id(&format!("{key_owned}-badge-1")).opacity(0.92);
        let mid_wrapped = ring_wrap(mid_tile, b1_pad, b1_r, Some(b1_top), None, b1_left);
        let front_tile = render_badge_tile(front, f_side, f_r, false).test_id(&format!("{key_owned}-badge-0"));
        let front_wrapped = ring_wrap(front_tile, f_pad, f_r, None, Some(0.0), f_left);
        view().relative().size(px(slot)).child(back_tile).child(mid_wrapped).child(front_wrapped).into_element()
    }))
}

fn row_surface_bg(selected: bool) -> AdaptiveColor {
    if selected {
        tokens::ink(Ink::Selection)
    } else if is_desktop() && room::panes() {
        tokens::ink(Ink::Sidebar)
    } else {
        theme().background
    }
}

fn row_height() -> f32 {
    if is_desktop() { 32.0 } else { 48.0 }
}

/// The row of a Rex window: the icon of what runs in it, its name, what there is to know about it,
/// how many panes it is split into, and its status. With a pointer the status makes way for the row's
/// buttons, Acknowledge and `add` when it stands for its whole session; a finger has `swipes`.
#[allow(clippy::too_many_arguments)]
pub fn rex_tab_row(
    key: &str,
    face: impl Fn() -> RexTabFace + Copy + 'static,
    selected: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
    on_ack: impl Fn() + Copy + 'static,
    add: Option<ButtonElement>,
    swipes: Option<RowSwipes>,
) -> View {
    let face = computed(face);
    let touch = !is_desktop();
    let has_add = add.is_some();
    let primary_step = if touch { Type::Title } else { Type::Step };
    let detail_step = if touch { Type::Body } else { Type::Meta };
    let status_step = if touch { Type::Meta } else { Type::Micro };

    let lead_icon = rex_tab_icon_stack(key, move || face.with(|f| f.badges.clone()), selected);

    let host_chip = when(
        move || face.with(|f| f.host_badge.is_some()),
        move || {
            label(move || face.with(|f| f.host_badge.clone().unwrap_or_default()), Type::Micro)
                .flex_shrink_0()
                .number_of_lines(1_u32)
                .px_1p5()
                .py(px(1.0))
                .rounded_full()
                .bg(crate::ui::paint::MUTED)
                .text_color(crate::ui::paint::MUTED_FG)
        },
    );

    let detail_el = when(
        move || face.with(|f| !f.detail.is_empty()),
        move || {
            label(move || face.with(|f| f.detail.clone()), detail_step)
                .flex_grow(1.0)
                .flex_shrink(room::GIVES_WAY)
                .min_w(px(0.0))
                .number_of_lines(1_u32)
                .style_with(move |s| {
                    if face.with(|f| f.detail_attention) {
                        s.font_weight(FontWeight::MEDIUM).text_color(crate::ui::paint::ATTENTION_TEXT)
                    } else {
                        s.text_color(crate::ui::paint::MUTED_FG)
                    }
                })
        },
    );

    let middle = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .items_baseline()
        .gap_1p5()
        .child(
            label(move || face.with(|f| f.primary.clone()), primary_step)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1_u32)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                // A path gives way to the name; a question has to stay readable beside it.
                .style_when(
                    move || face.with(|f| f.detail_attention),
                    move |s| s.max_w(px(if touch { 200.0 } else { 150.0 })),
                )
                .text_color(crate::ui::paint::FOREGROUND),
        )
        .child(detail_el)
        .child(host_chip);

    let split_badge = when(
        move || face.with(|f| f.pane_count > 1),
        move || {
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_0p5()
                .px_1p5()
                .py(px(1.0))
                .rounded_full()
                .bg(crate::ui::paint::MUTED)
                .text_color(crate::ui::paint::MUTED_FG)
                .child(icon(Icon::SideBySide, 10.0))
                .child(
                    label(move || SharedString::from(face.with(|f| f.pane_count.to_string())), Type::Micro)
                        .tabular_nums()
                        .font_weight(FontWeight::MEDIUM),
                )
        },
    );

    let can_ack = move || face.with(|f| f.can_ack);
    let buttons = move || if touch { 0 } else { usize::from(can_ack()) + usize::from(has_add) };
    let status_el = move || {
        when(
            move || face.with(|f| f.tone != RexTabTone::Idle),
            move || {
                let word = when(
                    move || face.with(|f| f.status_word.is_some()),
                    move || {
                        label(move || face.with(|f| f.status_word.clone().unwrap_or_default()), status_step)
                            .number_of_lines(1_u32)
                            .style_with(move |s| {
                                let tone = face.with(|f| f.tone);
                                let s = s.text_color(move || tone.text_color());
                                if matches!(tone, RexTabTone::Blocked | RexTabTone::Working | RexTabTone::Error) {
                                    s.font_weight(STRONG)
                                } else {
                                    s
                                }
                            })
                    },
                );
                view()
                    .flex_row()
                    .flex_shrink_0()
                    .items_center()
                    .gap_1()
                    .style_when(move || buttons() > 0, makes_way)
                    .child(
                        view()
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(move || face.with(|f| f.tone.dot_color())),
                    )
                    .child(word)
            },
        )
    };

    // As wide as the buttons that come over it, so that nothing moves when they do.
    let end = when(
        move || buttons() > 0 || face.with(|f| f.tone != RexTabTone::Idle),
        move || {
            view()
                .flex_row()
                .flex_shrink_0()
                .justify_end()
                .style_with(move |s| s.min_w(px((row_buttons_room(buttons()) - row_inset()).max(0.0))))
                .child(status_el())
        },
    );
    let trailing = view().flex_row().flex_shrink_0().items_center().gap_1p5().child(split_badge).child(end);

    let build_row_btn = move |on_click: Box<dyn Fn()>| {
        nsh_base::button()
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .min_h(px(row_height()))
            .flex_row()
            .items_center()
            .gap_2()
            .px(px(row_inset()))
            .rounded(crate::ui::paint::CORNER_MD)
            // A swiped row slides over its actions, and has to cover them.
            .when(touch, |b| b.bg(crate::ui::paint::BACKGROUND))
            .transition_colors()
            .duration(motion::INSTANT)
            .ease_out()
            .when(!touch, |b| b.group_hover(|s| s.bg(|| row_wash().opacity(0.6))))
            .style_when(selected, |s| {
                s.bg(crate::ui::paint::SELECTION).group_hover(|s| s.bg(crate::ui::paint::SELECTION))
            })
            .active(|s| s.bg(crate::ui::paint::BORDER))
            .focus_visible(focus_ring)
            .test_id(key)
            .accessibility_label(move || Some(face.with(|f| f.spoken.clone())))
            .selected(selected)
            .on_press(on_click)
            .child(lead_icon)
            .child(middle)
            .child(trailing)
    };

    let Some(swipes) = swipes.filter(|_| touch) else {
        let row = view().w_full().relative().group().child(build_row_btn(Box::new(on_press)));
        if touch {
            return row;
        }
        let ack_test_id = format!("{key}-ack");
        let ack_btn = when(can_ack, move || {
            rex_row_button(Icon::Settle, || tr("app.widgets_rex.acknowledge")).test_id(&ack_test_id).on_press(on_ack)
        });
        return row.child(row_buttons_over(view().child(ack_btn).child(add)));
    };

    let row_id = stored(key.to_owned());
    let open_row = swipes.open_row;
    let is_swiped = move || row_id.with(|k| open_row.with(|cur| cur.as_deref() == Some(k.as_str())));
    let dragging = signal(false);
    let drag_x = animated_value(0.0);

    effect(move || {
        let mine = row_id.with(|k| open_row.with(|cur| cur.as_deref() == Some(k.as_str())));
        if !mine && !dragging.get_untracked() {
            if reduce_motion() {
                drag_x.set(0.0);
            } else {
                let _ = drag_x.spring(0.0, motion::swipe_spring(0.0));
            }
        }
    });

    let leading_fn = swipes.leading;
    let trailing_fn = swipes.trailing;
    let leading_for_end = Rc::clone(&leading_fn);
    let trailing_for_end = Rc::clone(&trailing_fn);
    let leading_for_cond = Rc::clone(&leading_fn);
    let leading_for_ui = Rc::clone(&leading_fn);
    let trailing_for_ui = Rc::clone(&trailing_fn);
    let leading_enabled = Rc::clone(&leading_fn);
    let trailing_enabled = Rc::clone(&trailing_fn);

    let can_swipe = move || leading_enabled().is_some() || !trailing_enabled().is_empty();

    let clamped_x =
        drag_x.node().interpolate(&[-3.0 * SWIPE_ACT_W - 20.0, LEADING_MAX], &[-3.0 * SWIPE_ACT_W - 20.0, LEADING_MAX]);

    let leading_tray = when(
        move || dragging.get() && leading_for_cond().is_some(),
        move || {
            let Some(act) = leading_for_ui() else { return view().into_element() };
            let tone = act.tone;
            let glyph = act.glyph;
            let text_label = act.label;
            view()
                .absolute()
                .inset_0()
                .flex_row()
                .items_center()
                .justify_start()
                .pointer_events(PointerEvents::None)
                .child(
                    view()
                        .h_full()
                        .w(px(LEADING_MAX))
                        .items_center()
                        .justify_center()
                        .gap_0p5()
                        .bg(move || tone.bg())
                        .text_color(move || tone.fg())
                        .child(icon(glyph, 16.0))
                        .child(label(text_label, Type::Micro).font_weight(STRONG)),
                )
                .into_element()
        },
    );

    let trailing_for_open = Rc::clone(&trailing_for_ui);
    let make_trailing_tray = move |acts: Vec<SwipeAct>, interactive: bool| {
        if acts.is_empty() {
            return view().into_element();
        }
        let buttons: Vec<AnyElement> = acts
            .into_iter()
            .map(|act| {
                let act_id = format!("{}-swipe-{}", row_id.get(), act.key);
                let press = act.on_press;
                let tone = act.tone;
                let glyph = act.glyph;
                let text_label = act.label;
                nsh_base::button()
                    .h_full()
                    .w(px(SWIPE_ACT_W))
                    .items_center()
                    .justify_center()
                    .gap_0p5()
                    .bg(move || tone.bg())
                    .text_color(move || tone.fg())
                    .focus_visible(focus_ring)
                    .test_id(&act_id)
                    .accessibility_label(move || Some(SharedString::from(text_label)))
                    .on_press(move || {
                        open_row.set(None);
                        drag_x.set(0.0);
                        press();
                    })
                    .child(icon(glyph, 16.0))
                    .child(label(text_label, Type::Micro).font_weight(STRONG))
                    .into_element()
            })
            .collect();
        view()
            .absolute()
            .inset_0()
            .flex_row()
            .items_stretch()
            .justify_end()
            .pointer_events(if interactive { PointerEvents::BoxNone } else { PointerEvents::None })
            .child(view().flex_row().items_stretch().overflow_hidden().children(buttons))
            .into_element()
    };

    let trailing_tray_behind = when(move || dragging.get(), move || make_trailing_tray(trailing_for_ui(), false));
    let trailing_tray_open =
        when(move || is_swiped() && !dragging.get(), move || make_trailing_tray(trailing_for_open(), true));

    let on_row_press = move || {
        if is_swiped() {
            open_row.set(None);
            if reduce_motion() {
                drag_x.set(0.0);
            } else {
                let _ = drag_x.spring(0.0, motion::swipe_spring(0.0));
            }
            return;
        }
        if open_row.with_untracked(Option::is_some) {
            open_row.set(None);
        }
        on_press();
    };

    let row_btn = build_row_btn(Box::new(on_row_press));

    let foreground = view()
        .w_full()
        .bind_translate_x(&clamped_x)
        .pan_values(Some(&drag_x), None)
        .pan_activation(PanActivation::default().active_offset_x(px(12.0)).fail_offset_y(px(8.0)))
        .pan_enabled(can_swipe)
        .on_pan_start(move |_: &PanEvent| {
            dragging.set(true);
            let mine = row_id.get();
            if open_row.with_untracked(|cur| cur.as_deref().is_some_and(|k| k != mine)) {
                open_row.set(None);
            }
        })
        .on_pan_end(move |event: &PanEvent| {
            dragging.set(false);
            let was_open = is_swiped();
            let pos = event.value_x.unwrap_or(event.translation.x.0);
            let delta = event.translation.x.0;
            let vx = event.velocity_x;
            let trailing_acts = trailing_for_end();
            let trailing_w = (trailing_acts.len() as f32) * SWIPE_ACT_W;
            if !was_open
                && pos > 0.0
                && let Some(lead_act) = leading_for_end()
                && motion::swipe_committed(event.cancelled, pos, vx, LEADING_MAX, motion::SwipeRule::HORIZONTAL_ROW)
            {
                haptic(Haptic::Impact(HapticImpact::Light));
                open_row.set(None);
                if reduce_motion() {
                    drag_x.set(0.0);
                } else {
                    let _ = drag_x.spring(0.0, motion::swipe_spring(vx));
                }
                (lead_act.on_press)();
                return;
            }
            if trailing_w > 0.0 {
                let should_open = if was_open {
                    let closing = delta > 0.0
                        && motion::swipe_committed(
                            event.cancelled,
                            delta,
                            vx,
                            trailing_w.max(120.0),
                            motion::SwipeRule::HORIZONTAL_ROW,
                        );
                    !closing && pos < -trailing_w * 0.45
                } else {
                    pos < 0.0
                        && motion::swipe_committed(
                            event.cancelled,
                            -pos,
                            -vx,
                            trailing_w,
                            motion::SwipeRule::HORIZONTAL_ROW,
                        )
                };
                if should_open {
                    open_row.set(Some(row_id.get()));
                    if reduce_motion() {
                        drag_x.set(-trailing_w);
                    } else {
                        let _ = drag_x.spring(-trailing_w, motion::swipe_spring(vx));
                    }
                    return;
                }
            }
            if was_open {
                open_row.set(None);
            }
            if reduce_motion() {
                drag_x.set(0.0);
            } else {
                let _ = drag_x.spring(0.0, motion::swipe_spring(vx));
            }
        })
        .child(row_btn);

    view()
        .w_full()
        .relative()
        .overflow_hidden()
        .rounded(crate::ui::paint::CORNER_MD)
        .child(leading_tray)
        .child(trailing_tray_behind)
        .child(foreground)
        .child(trailing_tray_open)
}

/// Connection status tone for a Rex server row in `Settings → Network`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RexSettingsTone {
    Connected,
    Paused,
    Error,
}

/// Compact single-band header inside the `Settings → Network → Rex` card: delegates to the shared
/// [`crate::ui::settings::rows::card_status_header`] so Network cards share one header rhythm.
pub fn rex_settings_header<C>(
    title: impl IntoReactive<SharedString>,
    subtitle: impl IntoReactive<SharedString>,
    pill: impl Fn() -> Option<(bool, SharedString)> + Copy + 'static,
    controls: impl IntoChild<C>,
) -> View {
    use crate::ui::settings::rows::{StatusPillTone, card_status_header};
    card_status_header(
        title,
        subtitle,
        move || {
            let (live, count) = pill()?;
            Some((if live { StatusPillTone::Live } else { StatusPillTone::Muted }, count))
        },
        controls,
    )
}

/// Square icon button matching `Size::Sm` row-button height; delegates to
/// [`crate::ui::settings::rows::row_icon_button`].
pub fn rex_settings_icon_button(
    glyph: impl Fn() -> Icon + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    crate::ui::settings::rows::row_icon_button(glyph, active, spoken)
}

/// Single-row Rex server entry for `Settings → Network`: leading 30pt icon tile with live status
/// dot, compact title + status tag and endpoint lines, optional error message, and trailing
/// actions anchored on the same row (never stacked below on mobile).
pub fn rex_settings_server_row<A>(
    glyph: Icon,
    title: impl Into<SharedString>,
    status_tag: impl Into<SharedString>,
    endpoint: impl Into<SharedString>,
    tone: RexSettingsTone,
    error_detail: Option<SharedString>,
    actions: impl IntoChild<A>,
) -> View {
    let dot_bg = move || match tone {
        RexSettingsTone::Connected => tokens::ink(Ink::Success),
        RexSettingsTone::Error => theme().destructive,
        RexSettingsTone::Paused => theme().border,
    };
    let dot_ring = move || if tokens::grouped() { tokens::grouped_card() } else { theme().card };
    let tile = view()
        .relative()
        .size(px(30.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .text_color(crate::ui::paint::MUTED_FG)
        .child(icon(glyph, 15.0))
        .child(
            view()
                .absolute()
                .right(px(-2.0))
                .bottom(px(-2.0))
                .size(px(9.0))
                .rounded_full()
                .border(px(2.0))
                .border_color(dot_ring)
                .bg(dot_bg)
                .pointer_events(PointerEvents::None),
        );

    let title_str: SharedString = title.into();
    let tag_str = SharedString::from(format!("\u{00b7} {}", status_tag.into()));
    let endpoint_str: SharedString = endpoint.into();
    let name_line = view()
        .flex_row()
        .items_center()
        .gap_1p5()
        .min_w(px(0.0))
        .child(label(title_str, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(label(tag_str, Type::Micro).number_of_lines(1).flex_shrink_0().text_color(move || match tone {
            RexSettingsTone::Error => theme().destructive,
            RexSettingsTone::Connected | RexSettingsTone::Paused => theme().muted_foreground,
        }));
    let err_line = error_detail.map(rex_error_with_links);
    let meta = view()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .gap_0p5()
        .child(name_line)
        .child(label(endpoint_str, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
        .child(err_line);

    view()
        .flex_row()
        .items_center()
        .gap_2p5()
        .py_2()
        .child(tile)
        .child(meta)
        .child(view().flex_row().items_center().gap_1p5().flex_shrink_0().child(actions))
}

/// Renders a Rex/SSH error or login message with tappable `https://` links, and promotes a
/// primary `Open` button whenever the message contains exactly one safe `https://` link.
pub fn rex_error_with_links(err: SharedString) -> View {
    let urls: Vec<String> =
        icebow_proto::extract_https_urls(&err).into_iter().filter(|u| crate::ui::is_safe_http_url(u)).collect();
    let msg = label(err, Type::Micro).text_pretty().text_color(crate::ui::paint::DESTRUCTIVE);
    if urls.is_empty() {
        return view().child(msg);
    }
    let scale = motion::press_scale(true);
    if urls.len() == 1 {
        let single_url = urls[0].clone();
        let link_url = single_url.clone();
        let link_label = SharedString::from(single_url.clone());
        let link_btn = nsh_base::button()
            .test_id("rex-ssh-login-link")
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .rounded(crate::ui::paint::CORNER_SM)
            .text_color(crate::ui::paint::LIVE)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.opacity(0.8))
            .active(move |s| s.scale(scale))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(SharedString::from(format!("Open {link_url}"))))
            .on_press({
                let u = single_url.clone();
                move || {
                    drop(open_url(u.clone()));
                }
            })
            .child(label(move || link_label.clone(), Type::Micro).number_of_lines(1_u32));
        let open_btn = crate::ui::button(crate::ui::Variant::Primary, crate::ui::Size::Xs, tr("common.open"))
            .test_id("rex-ssh-login-open")
            .on_press(move || {
                drop(open_url(single_url.clone()));
            });
        return view()
            .gap_1p5()
            .child(msg)
            .child(view().flex_row().flex_wrap().items_center().gap_2().child(open_btn).child(link_btn));
    }

    let chips = view().flex_row().flex_wrap().items_center().gap_1p5().children(urls.into_iter().enumerate().map(
        move |(idx, url)| {
            let text = SharedString::from(url.clone());
            let spoken = SharedString::from(format!("Open {url}"));
            nsh_base::button()
                .test_id(&format!("rex-ssh-login-link-{idx}"))
                .px_2()
                .py_0p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::MUTED)
                .text_color(crate::ui::paint::LIVE)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().border.opacity(0.6)))
                .active(move |s| s.scale(scale))
                .focus_visible(focus_ring)
                .accessibility_label(move || Some(spoken.clone()))
                .on_press(move || {
                    drop(open_url(url.clone()));
                })
                .child(label(move || text.clone(), Type::Micro).number_of_lines(1_u32))
        },
    ));
    view().gap_1p5().child(msg).child(chips)
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    };

    use nsh_core::{
        geometry::Points,
        platform::{Idiom, Os},
    };
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    use super::*;

    #[test]
    fn rex_rows_filter_bar_collapse_and_add_tab_work_on_ios_and_desktop() -> Result<(), String> {
        static PICKED: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
        static ADDED: OnceLock<Arc<AtomicUsize>> = OnceLock::new();
        let picked = PICKED.get_or_init(|| Arc::new(Mutex::new(Vec::new()))).clone();
        let added = ADDED.get_or_init(|| Arc::new(AtomicUsize::new(0))).clone();

        #[component]
        fn RexRowsBench() -> impl IntoElement {
            let active_only = signal(false);
            let hide_empty = signal(false);
            let expanded = signal(true);
            let picked = PICKED.get().unwrap().clone();
            let added = ADDED.get().unwrap().clone();

            let body = move || {
                let picked_0 = picked.clone();
                let picked_1 = picked.clone();
                let added_btn = added.clone();
                let add_btn = rex_row_button(Icon::Plus, || "New tab in default".into())
                    .test_id("rex-session-add-rockymac-default")
                    .on_press(move || {
                        added_btn.fetch_add(1, Ordering::Relaxed);
                    });
                let header = rex_session_header(
                    "rex-session-rockymac-default",
                    || "default".into(),
                    || 2,
                    move || expanded.get(),
                    add_btn,
                    move || expanded.update(|v| *v = !*v),
                );
                let tabs_card = when(
                    move || expanded.get(),
                    move || {
                        let picked_0 = picked_0.clone();
                        let picked_1 = picked_1.clone();
                        let row0 = rex_tab_row(
                            "rex-tab-0",
                            || RexTabFace {
                                primary: "zsh".into(),
                                detail: "~/Code/personal/rust/Icebow".into(),
                                detail_attention: false,
                                badges: vec![RexIconBadge::Terminal],
                                tone: RexTabTone::Idle,
                                status_word: None,
                                pane_count: 1,
                                host_badge: None,
                                can_ack: false,
                                spoken: "zsh, ~/Code/personal/rust/Icebow, Idle".into(),
                            },
                            || false,
                            move || picked_0.lock().unwrap().push("tab-0".into()),
                            || {},
                            None,
                            None,
                        );
                        let row1 = rex_tab_row(
                            "rex-tab-1",
                            || RexTabFace {
                                primary: "claude".into(),
                                detail: "Allow cargo test?".into(),
                                detail_attention: true,
                                badges: vec![RexIconBadge::Tool(ToolIcon::Claude), RexIconBadge::Terminal],
                                tone: RexTabTone::Blocked,
                                status_word: Some("Blocked".into()),
                                pane_count: 2,
                                host_badge: None,
                                can_ack: false,
                                spoken: "claude, Allow cargo test?, Blocked".into(),
                            },
                            || false,
                            move || picked_1.lock().unwrap().push("tab-1".into()),
                            || {},
                            None,
                            None,
                        );
                        rex_tab_tree([row0, row1])
                    },
                );
                let empty_section = when(
                    move || !hide_empty.get() && !active_only.get(),
                    || {
                        rex_empty_row(
                            "empty-session",
                            None,
                            Tr("app.rex_sidebar.no_tabs"),
                            || "New tab in empty".into(),
                            || {},
                        )
                    },
                );
                view()
                    .w(px(window().width.0))
                    .h(px(window().height.0))
                    .p_3()
                    .gap_3()
                    .child(view().flex_row().items_center().justify_end().child(rex_filter_button(
                        move || active_only.get(),
                        || 1,
                        move || hide_empty.get(),
                        || 1,
                        move |next| active_only.set(next),
                        move || hide_empty.update(|v| *v = !*v),
                        || true,
                    )))
                    .child(rex_server_header(Icon::Computer, "This Mac", || true, view(), || false))
                    .child(empty_section)
                    .child(view().w_full().gap_1p5().child(header).child(tabs_card))
            };
            if is_desktop() {
                nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
            } else {
                body().into_element()
            }
        }

        for (os, idiom, width, min_row_h) in
            [(Os::Ios, Idiom::Phone, 390.0_f32, 48.0_f32), (Os::MacOs, Idiom::Desktop, 320.0_f32, 32.0_f32)]
        {
            picked.lock().unwrap().clear();
            added.store(0, Ordering::Relaxed);

            let mut cfg = EngineConfig::new(Root::of::<RexRowsBench>());
            cfg.environment.os = os;
            cfg.environment.idiom = idiom;
            cfg.environment.reduce_motion = true;
            cfg.viewport = nsh_core::Size::new(Points(width), Points(640.0));
            let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
            app.wait_for("id:rex-filter-button")?;
            app.wait_for("id:empty-session")?;
            app.wait_for("id:rex-tab-0")?;
            app.wait_for("id:rex-tab-1")?;

            let tab0 = app.screen().layout("id:rex-tab-0")?.ok_or("missing tab 0")?.bounds;
            let tab1 = app.screen().layout("id:rex-tab-1")?.ok_or("missing tab 1")?.bounds;
            assert!(tab0.size.height.0 >= min_row_h - 0.5, "tab 0 height below target on {os:?}: {tab0:?}");
            assert!(tab1.origin.y.0 >= tab0.origin.y.0 + tab0.size.height.0, "tabs must stack cleanly without overlap");

            // Single-pane tab renders one centered badge; split tab renders front + peeking back badge above it.
            app.wait_for("id:rex-tab-0-badge-0")?;
            assert_eq!(app.screen().count("id:rex-tab-0-badge-1")?, 0);
            let front1 = app.screen().layout("id:rex-tab-1-badge-0")?.ok_or("missing front badge")?.bounds;
            let back1 = app.screen().layout("id:rex-tab-1-badge-1")?.ok_or("missing back badge")?.bounds;
            assert!(
                back1.origin.y.0 < front1.origin.y.0,
                "stacked back badge must peek above front badge on {os:?}: back={back1:?}, front={front1:?}"
            );
            assert!(
                back1.size.width.0 < front1.size.width.0,
                "stacked back badge must be narrower than front badge on {os:?}: back={back1:?}, front={front1:?}"
            );

            // Tapping a tab row triggers selection; tapping `+` triggers add-tab.
            app.press("id:rex-tab-1")?;
            assert_eq!(picked.lock().unwrap().as_slice(), &["tab-1"]);
            if idiom == Idiom::Desktop {
                app.hover("id:rex-session-rockymac-default-toggle")?;
            }
            app.press("id:rex-session-add-rockymac-default")?;
            assert_eq!(added.load(Ordering::Relaxed), 1);
            app.wait_for("id:rex-tab-1")?;
            if idiom == Idiom::Phone {
                let add = app.screen().layout("id:rex-session-add-rockymac-default")?.ok_or("missing `+`")?.bounds;
                assert!(add.size.width.0 >= 44.0 && add.size.height.0 >= 44.0, "a finger must hit `+`: {add:?}");
            }

            if idiom == Idiom::Desktop {
                // Opening the filter popover and switching to Active hides the empty session and lights the dot.
                assert_eq!(app.screen().count("id:rex-filter-dot")?, 0);
                app.press("id:rex-filter-button")?;
                app.wait_for("id:rex-filter-popover")?;
                app.press("id:rex-filter-active")?;
                assert_eq!(app.screen().count("id:empty-session")?, 0);
                app.wait_for("id:rex-filter-dot")?;
                // Re-open popover -> switch back to All -> restores it and clears dot.
                app.press("id:rex-filter-button")?;
                app.wait_for("id:rex-filter-all")?;
                app.press("id:rex-filter-all")?;
                app.wait_for("id:empty-session")?;
                assert_eq!(app.screen().count("id:rex-filter-dot")?, 0);
                // Re-open popover -> toggle Hide empty sessions -> hides it and lights dot.
                app.press("id:rex-filter-button")?;
                app.wait_for("id:rex-toggle-empty")?;
                app.press("id:rex-toggle-empty")?;
                assert_eq!(app.screen().count("id:empty-session")?, 0);
                app.wait_for("id:rex-filter-dot")?;
                // Re-open popover -> uncheck Hide empty sessions -> restores it and clears dot.
                app.press("id:rex-filter-button")?;
                app.wait_for("id:rex-toggle-empty")?;
                app.press("id:rex-toggle-empty")?;
                app.wait_for("id:empty-session")?;
                assert_eq!(app.screen().count("id:rex-filter-dot")?, 0);
            }

            // Tapping the session collapse toggle hides the tabs, and tapping again restores it.
            app.press("id:rex-session-rockymac-default-toggle")?;
            assert_eq!(app.screen().count("id:rex-tab-0")?, 0);
            app.press("id:rex-session-rockymac-default-toggle")?;
            app.wait_for("id:rex-tab-0")?;
        }
        Ok(())
    }

    #[test]
    fn rex_settings_rows_keep_trailing_actions_inline_and_toggle_bell() -> Result<(), String> {
        use crate::ui::settings::rows::{group_footnote, group_of_with_footnote, row_button, rule, rule_inset};

        #[component]
        fn RexSettingsBench() -> impl IntoElement {
            let alerts_on = signal(true);
            let body = move || {
                let controls = view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(row_button("Open", false).test_id("rex-open-btn"))
                    .child(
                        rex_settings_icon_button(|| Icon::Plus, || false, || SharedString::from("Add a Rex server"))
                            .test_id("rex-add-btn"),
                    );
                let header = rex_settings_header(
                    "Rex servers",
                    "Two-way messaging over built-in Tailscale.",
                    || Some((true, SharedString::from("1/2"))),
                    controls,
                );
                let bell = rex_settings_icon_button(
                    move || if alerts_on.get() { Icon::Bell } else { Icon::BellOff },
                    move || alerts_on.get(),
                    move || {
                        SharedString::from(if alerts_on.get() {
                            "Phone alerts on for RockyMac"
                        } else {
                            "Phone alerts off for RockyMac"
                        })
                    },
                )
                .test_id("rex-bell-rockymac")
                .on_press(move || alerts_on.update(|v| *v = !*v));
                let menu = rex_settings_icon_button(
                    || Icon::More,
                    || false,
                    || SharedString::from("More actions for Rex server RockyMac"),
                )
                .test_id("rex-menu-rockymac");
                let row1 = view().test_id("rex-row-rockymac").child(rex_settings_server_row(
                    Icon::Terminal,
                    "RockyMac",
                    "1 session",
                    "rockymac-rex.taild4099.ts.net",
                    RexSettingsTone::Connected,
                    None,
                    view().flex_row().items_center().gap_1p5().child(bell).child(menu),
                ));
                let menu2 = rex_settings_icon_button(
                    || Icon::More,
                    || false,
                    || SharedString::from("More actions for Rex server BWG"),
                )
                .test_id("rex-menu-bwg");
                let row2 = view().test_id("rex-row-bwg").child(rex_settings_server_row(
                    Icon::Terminal,
                    "BWG",
                    "Paused",
                    "ssh://shibang@66.112.219.194 \u{00b7} via RockyMac",
                    RexSettingsTone::Paused,
                    None,
                    menu2,
                ));
                view().w_full().p_4().child(group_of_with_footnote(
                    "Rex \u{00b7} RockyMac",
                    view().child(header).child(rule()).child(row1).child(rule_inset()).child(row2),
                    group_footnote(
                        "Tap the bell on a connected server to notify your phone when a Rex pane needs approval, \
                         finishes, or errors.",
                    ),
                ))
            };
            if is_desktop() {
                nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
            } else {
                body().into_element()
            }
        }

        for (os, idiom, width) in [(Os::Ios, Idiom::Phone, 390.0_f32), (Os::MacOs, Idiom::Desktop, 800.0_f32)] {
            let mut cfg = EngineConfig::new(Root::of::<RexSettingsBench>());
            cfg.environment.os = os;
            cfg.environment.idiom = idiom;
            cfg.environment.reduce_motion = true;
            cfg.viewport = nsh_core::Size::new(Points(width), Points(640.0));
            let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
            app.wait_for("id:rex-bell-rockymac")?;
            app.wait_for("id:rex-menu-bwg")?;

            // Header controls sit on the trailing edge beside the title, not stacked below.
            let open_btn = app.screen().layout("id:rex-open-btn")?.ok_or("missing Open")?.bounds;
            let add_btn = app.screen().layout("id:rex-add-btn")?.ok_or("missing Add")?.bounds;
            assert!(
                (open_btn.origin.y.0 - add_btn.origin.y.0).abs() <= 1.0,
                "{os:?}: Open and + buttons must align on one row: {open_btn:?} vs {add_btn:?}"
            );
            assert!(add_btn.origin.x.0 > open_btn.origin.x.0, "{os:?}: + must trail Open");

            // Server trailing actions sit on the right side of the row, never orphaned on the left below.
            let row1 = app.screen().layout("id:rex-row-rockymac")?.ok_or("missing row1")?.bounds;
            let bell = app.screen().layout("id:rex-bell-rockymac")?.ok_or("missing bell")?.bounds;
            let menu = app.screen().layout("id:rex-menu-rockymac")?.ok_or("missing menu")?.bounds;
            assert!(
                bell.origin.x.0 > row1.origin.x.0 + row1.size.width.0 * 0.5,
                "{os:?}: bell must sit on trailing half of row: {bell:?} in {row1:?}"
            );
            assert!(menu.origin.x.0 > bell.origin.x.0, "{os:?}: menu must trail bell");
            assert!(
                (bell.origin.y.0 - menu.origin.y.0).abs() <= 1.0,
                "{os:?}: bell and menu must align horizontally: {bell:?} vs {menu:?}"
            );
            assert!(row1.size.height.0 < 72.0, "{os:?}: compact server row must not stack actions below: {row1:?}");

            // BWG menu is also trailing on the right side of its compact row.
            let row2 = app.screen().layout("id:rex-row-bwg")?.ok_or("missing row2")?.bounds;
            let menu2 = app.screen().layout("id:rex-menu-bwg")?.ok_or("missing menu2")?.bounds;
            assert!(
                menu2.origin.x.0 > row2.origin.x.0 + row2.size.width.0 * 0.5,
                "{os:?}: BWG menu must sit on trailing side of row: {menu2:?} in {row2:?}"
            );

            // Pressing the bell toggles Phone alerts on -> off -> on.
            app.wait_for("label:Phone alerts on for RockyMac")?;
            app.press("id:rex-bell-rockymac")?;
            app.wait_for("label:Phone alerts off for RockyMac")?;
            app.press("id:rex-bell-rockymac")?;
            app.wait_for("label:Phone alerts on for RockyMac")?;
        }
        Ok(())
    }

    #[test]
    fn ssh_login_error_surfaces_open_button_for_single_https_link_and_chips_for_multiple() -> Result<(), String> {
        #[component]
        fn SshLinksBench() -> impl IntoElement {
            view()
                .w(px(390.0))
                .h(px(400.0))
                .p_3()
                .gap_3()
                .child(rex_error_with_links(SharedString::from(
                    "To authenticate, visit:\nhttps://login.tailscale.com/a/9f4c21a8e0",
                )))
                .child(rex_error_with_links(SharedString::from(
                    "Auth: https://sso.example.com/a and docs: https://docs.example.com/ssh",
                )))
        }
        let mut config = EngineConfig::new(Root::of::<SshLinksBench>());
        config.environment.os = Os::Ios;
        config.viewport = Size::new(Points(390.0), Points(400.0));
        let mut app = Headless::start(config).map_err(|e| e.to_string())?;
        app.wait_for("id:rex-ssh-login-open")?;
        app.wait_for("id:rex-ssh-login-link")?;
        app.wait_for("id:rex-ssh-login-link-0")?;
        app.wait_for("id:rex-ssh-login-link-1")?;
        Ok(())
    }
}
