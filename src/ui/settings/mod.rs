use alton_proto::Instruction;
use nsh_base::{ButtonElement, MenuButtonItem, PopoverEvent, input, popover, switch, tab, tabs, theme};
use nsh_core::{AutoFill, element::IntoChild, geometry::Axis, keymap::When, platform::Os, prelude::*};
use nsh_system_controls::{SegmentedControlItem, segmented_control};

use super::{
    button::{
        Size, TILE, Variant, button, focus_ring, glyph_tile, icon_button, small_icon_button, system_menu, tile_row,
    },
    icons::{Icon, icon, icon_of},
    layout::quiet_search,
    motion,
    status::project_mark,
    text::{STRONG, Type, label, mono, path_line},
    tokens::{self, Brand, Corner, Ink, brand, grouped},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub key: &'static str,
    pub name: &'static str,
    pub glyph: Icon,
    /// The heading it is listed under beside the part shown on a computer: none for the first.
    pub under: Option<&'static str>,
    /// What it holds, in the words the search of Settings finds it by.
    pub holds: &'static str,
}

impl Part {
    /// Whether each word typed in the search of Settings is in its name or in what it holds.
    fn found(&self, typed: &str) -> bool {
        let words = format!("{} {}", self.name, self.holds).to_lowercase();
        typed.to_lowercase().split_whitespace().all(|word| words.contains(word))
    }
}

/// How wide the parts of Settings are beside the part shown, on a computer.
const PARTS: f32 = 224.0;
/// How wide what a part shows runs at most.
const MEASURE: f32 = 720.0;
/// How wide and how high Settings stands over the window on a computer, at most.
const OVER: (f32, f32) = (1040.0, 760.0);
/// How much of the window shows around Settings when there is room for its parts beside it.
const AROUND: f32 = 32.0;
/// How far what a part shows stands in from the sides of Settings over a wide window.
const SIDES: f32 = 28.0;
/// The height of the bar that names the part shown.
const HEAD: f32 = 52.0;

/// The parts of Settings on the sheet's first page, each opening its own,
/// as rows of the system's lists: a line between them from the name on.
/// `beside`, the list stands beside the part `chosen` (a wide tablet): its
/// row is marked, and none leads anywhere else.
pub fn settings_list(
    parts: Vec<Part>,
    beside: bool,
    chosen: impl Fn() -> Option<&'static str> + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
) -> View {
    let last = parts.len().saturating_sub(1);
    let row = move |(at, part): (usize, Part)| {
        let opens =
            (!beside).then(|| view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronRight, 16.0)));
        let named = view()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .flex_row()
            .items_center()
            .gap_3()
            .style_when(move || at < last, |s| s.border_b(px(0.5)).border_color(|| theme().border))
            .child(label(part.name, Type::Body).flex_1().number_of_lines(1))
            .child(opens);
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_3()
            .h(px(ROW))
            .mx(px(-8.0))
            .px_2()
            .rounded(|| tokens::corner(Corner::Medium))
            .style_when(move || chosen() == Some(part.key), |s| s.bg(|| theme().muted))
            .accessibility_label(part.name)
            .on_press(move || on_show(part.key))
            .child(glyph_tile(part.glyph))
            .child(named)
    };
    card(view().child(parts.into_iter().enumerate().map(row).collect::<Vec<_>>()))
}

/// A row of the system's lists.
const ROW: f32 = 52.0;

/// A page of the sheet: it scrolls, and the keyboard goes as it does.
pub fn grouped_page<M>(content: impl IntoChild<M>) -> impl IntoElement {
    let inner = view()
        .pt_2()
        .style_with(|s| {
            let edges = safe_area();
            let bottom = if keyboard_height().0 > 0.0 { 0.0 } else { edges.bottom.0 };
            s.pl(px(tokens::inset() + edges.left.0)).pr(px(tokens::inset() + edges.right.0)).pb(px(32.0 + bottom))
        })
        .child(content);
    view().flex_1().min_h(px(0.0)).pb_keyboard().child(
        scroll()
            .flex_1()
            .min_h(px(0.0))
            .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
            .keyboard_taps(KeyboardTaps::Handled)
            .test_id("settings-body")
            .child(inner),
    )
}

/// The card a group of settings is in: the system's on a phone or a tablet. On a computer the rows
/// sit on the page under their group's name, apart by lines ([`rule`]).
fn card<M>(rows: impl IntoChild<M>) -> View {
    let rows = view().child(rows);
    if grouped() {
        rows.px_4().py_1p5().rounded(|| tokens::corner(Corner::Large)).bg(tokens::grouped_card)
    } else {
        rows
    }
}

/// What a group holds other than rows of settings, with room around it in a computer's card: the
/// system's cards on a phone or a tablet have their own.
pub fn spaced<M>(content: impl IntoChild<M>) -> View {
    let room = view().child(content);
    if grouped() { room } else { room.py_2() }
}

/// The line between two rows of a card.
pub fn rule() -> View {
    if grouped() {
        return view().h(px(0.5)).bg(|| theme().border);
    }
    view().h(px(1.0)).bg(|| theme().border)
}

/// Settings on a computer: over the window, which is dimmed around it, with the parts listed
/// beside the part shown under the search that finds them, or across its top in a narrow window,
/// and the part named after Settings in its bar. A press beside it closes it, as its cross does.
/// Live host status pinned at the top of the desktop Settings sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostStatus {
    pub name: SharedString,
    pub detail: SharedString,
    pub online: bool,
}

#[allow(clippy::too_many_arguments)]
pub fn settings_frame<B>(
    parts: Vec<Part>,
    shown: impl Fn() -> &'static str + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
    on_close: impl Fn() + Copy + 'static,
    status: impl Fn() -> HostStatus + Copy + 'static,
    on_status: impl Fn() + Copy + 'static,
    card_motion: &Motion,
    backdrop_motion: &Motion,
    interactive: impl Fn() -> bool + Copy + 'static,
    body: impl IntoChild<B>,
) -> View {
    let wide = tokens::panes();
    let sides = if wide { SIDES } else { tokens::inset() };
    // The section shown names what scrolls, for screen readers: the button that opens Settings is
    // called that already.
    let sections: Vec<Part> = parts.clone();
    let section = move || {
        let shown = sections.iter().find(|part| part.key == shown()).map_or("Settings", |part| part.name);
        SharedString::from(shown)
    };
    let quiet = |says: &'static str| label(says, Type::Body).text_color(|| theme().muted_foreground);
    let crumbs = view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_2()
        .child(quiet("Settings"))
        .child(quiet("/"))
        .child(label(section.clone(), Type::Body).font_weight(FontWeight::MEDIUM).number_of_lines(1));
    let head = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .h(px(HEAD))
        .pl(px(sides))
        .pr_2p5()
        .border_b(px(1.0))
        .border_color(|| theme().border)
        .child(crumbs)
        .child(icon_button(Icon::Close, "Close Settings").on_press(on_close));
    let held = scroll()
        .flex_1()
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .keyboard_taps(KeyboardTaps::Handled)
        .test_id("settings-body")
        .label(section)
        .child(view().px(px(sides)).pt_7().pb_8().child(view().w_full().max_w(px(MEASURE)).child(body)));
    let (side, across) = if wide {
        (Some(beside(parts, shown, on_show, status, on_status)), None)
    } else {
        (None, Some(across(parts, shown, on_show)))
    };
    let page = view().flex_1().min_w(px(0.0)).child(head).child(across).child(held);
    let card = view()
        .w_full()
        .h_full()
        .max_w(px(OVER.0))
        .max_h(px(OVER.1))
        .flex_row()
        .overflow_hidden()
        .rounded(|| tokens::corner(Corner::Largest))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().background)
        .shadow_2xl()
        .bind_motion(card_motion)
        .test_id("settings")
        .child(side)
        .child(page);
    let backdrop = view()
        .absolute()
        .inset_0()
        .focusable(false)
        .bg(|| tokens::ink(Ink::Scrim).opacity(0.3))
        .bind_motion(backdrop_motion)
        .style_when(move || !interactive(), |s| s.pointer_events(PointerEvents::None))
        .test_id("settings-backdrop")
        .on_press(on_close);
    let room = view()
        .absolute()
        .inset_0()
        .items_center()
        .justify_center()
        .p(px(if wide { AROUND } else { tokens::MARGIN }))
        .pointer_events(PointerEvents::BoxNone)
        .child(card);
    view()
        .absolute()
        .inset_0()
        .style_when(move || !interactive(), |s| s.pointer_events(PointerEvents::None))
        .child(backdrop)
        .child(room)
}

/// One part of Settings to show, among the others: its glyph `marked` beside the part shown.
fn part_tab(
    part: Part,
    marked: bool,
    shown: impl Fn() -> &'static str + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let chosen = move || shown() == part.key;
    tab()
        .selected(chosen)
        .on_press(move || on_show(part.key))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2p5()
        .h(px(tokens::control()))
        .px(px(if marked { 10.0 } else { 12.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border.opacity(0.0))
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .focus_visible(focus_ring)
        .style_when(chosen, |s| {
            s.bg(|| theme().card).border_color(|| theme().border).text_color(|| theme().foreground).shadow_sm()
        })
        .child(marked.then(|| icon(part.glyph, 16.0)))
        .child(label(part.name, Type::Body).font_weight(FontWeight::MEDIUM).number_of_lines(1))
}

/// The parts of Settings beside the part shown, under their headings, and the search at their top
/// that finds them by what they hold: `/` takes the keyboard to it.
fn beside(
    parts: Vec<Part>,
    shown: impl Fn() -> &'static str + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
    status: impl Fn() -> HostStatus + Copy + 'static,
    on_status: impl Fn() + Copy + 'static,
) -> View {
    let host_card =
        nsh_base::button()
            .flex_row()
            .items_center()
            .gap_2p5()
            .px_2p5()
            .py_2()
            .rounded(|| tokens::corner(Corner::Medium))
            .border_1()
            .border_color(|| theme().border.opacity(0.6))
            .bg(|| theme().card.opacity(0.8))
            .hover(|s| s.bg(|| theme().card).border_color(|| theme().border))
            .focus_visible(focus_ring)
            .test_id("settings-host-status")
            .accessibility_label(move || {
                let current = status();
                Some(SharedString::from(format!("{}: {}", current.name, current.detail)))
            })
            .on_press(on_status)
            .child(
                view()
                    .size(px(28.0))
                    .rounded(|| tokens::corner(Corner::Small))
                    .bg(|| theme().muted)
                    .items_center()
                    .justify_center()
                    .relative()
                    .child(view().text_color(|| theme().foreground).child(icon(Icon::Computer, 14.0)))
                    .child(view().absolute().bottom(px(3.0)).right(px(3.0)).size(px(7.0)).rounded_full().bg(
                        move || if status().online { tokens::ink(Ink::Live) } else { tokens::ink(Ink::Attention) },
                    )),
            )
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(label(move || status().name, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1))
                    .child(
                        label(move || status().detail, Type::Micro)
                            .number_of_lines(1)
                            .text_color(|| theme().muted_foreground),
                    ),
            );
    let typed = signal(String::new());
    let at = element_ref();
    on_key_with("/", KeyOptions { when: When::NotEditing, ..KeyOptions::default() }, move |_| at.focus());
    let ends = move || typed.set(String::new());
    let search = quiet_search(at, "Search settings", move || typed.get(), move |text| typed.set(text), ends)
        .child(when(move || typed.with(String::is_empty), || key_hint("/")));
    let all = stored(parts);
    let listed = dynamic(move || {
        let found: Vec<Part> =
            all.with(|parts| typed.with(|typed| parts.iter().filter(|part| part.found(typed)).copied().collect()));
        untracked(|| {
            if found.is_empty() {
                return view().px_2p5().py_2().child(note("Nothing in Settings goes by that.")).into_element();
            }
            let mut rows = Vec::new();
            let mut under = None;
            for part in found {
                if part.under != under {
                    under = part.under;
                    rows.extend(under.map(|heading| part_heading(heading).into_element()));
                }
                rows.push(part_tab(part, true, shown, on_show).into_element());
            }
            tabs()
                .orientation(Some(Axis::Vertical))
                .accessibility_label("Sections of Settings")
                .gap_0p5()
                .child(rows)
                .into_element()
        })
    });
    view()
        .w(px(PARTS))
        .flex_shrink_0()
        .bg(|| theme().muted.opacity(0.45))
        .border_r(px(1.0))
        .border_color(|| theme().border)
        .child(view().px_2().pt_2p5().pb_1().child(host_card))
        .child(view().px_2().pt_1().pb_1p5().child(search))
        .child(scroll().flex_1().child(view().px_2().pb_3().child(listed)))
}

fn part_heading(name: &'static str) -> Text {
    label(name, Type::Meta)
        .font_weight(FontWeight::MEDIUM)
        .px_2p5()
        .pt_4()
        .pb_1()
        .text_color(|| theme().muted_foreground)
}

/// The key that does something, as the keyboard shows it.
fn key_hint(key: &'static str) -> View {
    view()
        .flex_shrink_0()
        .mr_1p5()
        .min_w(px(20.0))
        .h(px(20.0))
        .px_1()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().background)
        .child(mono(key, Type::Micro).text_color(|| theme().muted_foreground))
}

/// The parts of Settings across its top, in a window with no room for them beside the part shown.
fn across(
    parts: Vec<Part>,
    shown: impl Fn() -> &'static str + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
) -> Scroll {
    let names = tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label("Sections of Settings")
        .flex_row()
        .gap_0p5()
        .px(px(tokens::inset() - 6.0))
        .py_1p5()
        .child(parts.into_iter().map(|part| part_tab(part, false, shown, on_show)).collect::<Vec<_>>());
    scroll().horizontal().flex_shrink_0().border_b(px(1.0)).border_color(|| theme().border).child(names)
}

pub fn group_of<M>(name: impl IntoReactive<SharedString>, rows: impl IntoChild<M>) -> View {
    if grouped() {
        let name = label(name, Type::Meta).px_4().text_color(|| theme().muted_foreground);
        return view().mt_6().gap_1p5().child(name).child(card(rows));
    }
    view().mb_8().gap_1().child(label(name, Type::Title).font_weight(STRONG)).child(card(rows))
}

pub fn setting<C>(
    name: impl IntoReactive<SharedString>,
    about: impl IntoReactive<SharedString>,
    control: impl IntoChild<C>,
) -> View {
    if grouped() {
        // A row of the system's lists: the name, the control at its end,
        // and what it does under both.
        let named = view()
            .flex_row()
            .items_center()
            .gap_3()
            .child(label(name, Type::Body).flex_1().min_w(px(0.0)))
            .child(view().flex_shrink_0().child(control));
        return view().py_2().gap_1().child(named).child(described(about));
    }
    let words = view()
        .flex_1()
        .min_w(px(0.0))
        .gap_0p5()
        .child(label(name, Type::Body).font_weight(FontWeight::MEDIUM))
        .child(described(about));
    if tokens::compact() {
        view().py_3().gap_2().child(words).child(view().child(control))
    } else {
        view().py_3().flex_row().items_center().gap_6().child(words).child(view().flex_shrink_0().child(control))
    }
}

/// A setting block whose action buttons sit below its heading and description, so
/// multi-button or wide-button controls never crowd the explanatory note.
pub fn setting_actions<C>(
    name: impl IntoReactive<SharedString>,
    about: impl IntoReactive<SharedString>,
    actions: impl IntoChild<C>,
) -> View {
    let words = if grouped() {
        view().gap_1().child(label(name, Type::Body)).child(described(about))
    } else {
        view().gap_0p5().child(label(name, Type::Body).font_weight(FontWeight::MEDIUM)).child(described(about))
    };
    if grouped() {
        view().py_2().gap_3().child(words).child(actions)
    } else {
        view().py_3().gap_3().child(words).child(actions)
    }
}

fn described(about: impl IntoReactive<SharedString>) -> impl IntoElement {
    let about = about.into_reactive();
    let said = about.clone();
    when(move || !said.get().is_empty(), move || note(about.clone()))
}

pub fn note(says: impl IntoReactive<SharedString>) -> Text {
    label(says, Type::Step).text_pretty().text_color(|| theme().muted_foreground)
}

/// An inline toggle switch styled with Alton's semantic tokens.
pub fn toggle(
    name: impl Into<SharedString>,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    let name: SharedString = name.into();
    switch()
        .checked(checked)
        .on_change(move |value: &bool| on_change(*value))
        .accessibility_label(move || Some(name.clone()))
        .rounded_full()
        .focus_visible(focus_ring)
        .track_style(move |s| {
            s.w(px(40.0))
                .h(px(22.0))
                .p(px(2.0))
                .rounded_full()
                .bg(move || if checked() { tokens::ink(Ink::Live) } else { theme().muted })
                .border_1()
                .border_color(move || if checked() { tokens::ink(Ink::Live) } else { theme().border })
                .transition_colors()
        })
        .thumb_style(move |s| {
            s.w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .bg(|| tokens::ink(Ink::ScrimForeground))
                .shadow_sm()
                .translate_x(move || if checked() { px(18.0) } else { px(0.0) })
                .transition_transform()
        })
}

/// A calm live status line inside a Settings card (e.g. active Keep awake assertion).
pub fn status_note(live: impl Fn() -> bool + Copy + 'static, says: impl IntoReactive<SharedString>) -> View {
    view()
        .py_2p5()
        .flex_row()
        .items_center()
        .gap_2()
        .child(
            view()
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .flex_shrink_0()
                .bg(move || if live() { tokens::ink(Ink::Live) } else { theme().border }),
        )
        .child(label(says, Type::Step).text_pretty().text_color(|| theme().muted_foreground))
}

pub fn segmented(
    name: &'static str,
    ways: Vec<(&'static str, Icon, &'static str)>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> AnyElement {
    let ways = ways.into_iter().map(|(key, glyph, says)| (key, Some(glyph), says)).collect();
    segmented_of(name, ways, chosen, on_choose, false)
}

/// A segmented control that expands to fill the width given to it, distributing extra space evenly
/// across its segments without shrinking them below their natural labels.
pub fn segmented_fill(
    name: &'static str,
    ways: Vec<(&'static str, Icon, &'static str)>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> AnyElement {
    let ways = ways.into_iter().map(|(key, glyph, says)| (key, Some(glyph), says)).collect();
    segmented_of(name, ways, chosen, on_choose, true)
}

/// A compact icon-only segmented control for docked toolbars where space is shared with a file
/// stepper, preserving full accessible labels per segment.
pub fn segmented_icons(
    name: &'static str,
    ways: Vec<(&'static str, Icon, &'static str)>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> AnyElement {
    let seg_h = if is_desktop() { 22.0 } else { tokens::control() - 6.0 };
    let way = move |(key, glyph, says): (&'static str, Icon, &'static str)| {
        let on = move || chosen() == key;
        tab()
            .selected(on)
            .accessibility_label(says)
            .on_press(move || on_choose(key))
            .flex_row()
            .items_center()
            .justify_center()
            .h(px(seg_h))
            .px_2()
            .rounded(|| tokens::corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.text_color(|| theme().foreground))
            .active(|s| s.bg(|| tokens::ink(Ink::SegmentActive).opacity(0.6)))
            .focus_visible(focus_ring)
            .style_when(on, |s| s.bg(|| tokens::ink(Ink::SegmentActive)).text_color(|| theme().foreground).shadow_sm())
            .child(icon(glyph, 13.5))
    };
    tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(name)
        .flex_row()
        .self_start()
        .flex_shrink_0()
        .gap_0p5()
        .p(px(2.0))
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| tokens::ink(Ink::Segment))
        .child(ways.into_iter().map(way).collect::<Vec<_>>())
        .into_element()
}

/// A segmented control with text labels alone, when icons beside them would duplicate a neighbouring
/// control or crowd a narrow pane.
pub fn segmented_words(
    name: &'static str,
    ways: Vec<(&'static str, &'static str)>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> AnyElement {
    let ways = ways.into_iter().map(|(key, says)| (key, None, says)).collect();
    segmented_of(name, ways, chosen, on_choose, false)
}

fn segmented_of(
    name: &'static str,
    ways: Vec<(&'static str, Option<Icon>, &'static str)>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
    fill: bool,
) -> AnyElement {
    if grouped() && os() == Os::Ios {
        let keys: Vec<&'static str> = ways.iter().map(|(key, ..)| *key).collect();
        let at = keys.clone();
        let items: Vec<_> = ways.iter().map(|(_, _, says)| SegmentedControlItem::new(*says)).collect();
        let control = segmented_control()
            .items(items)
            .selected_index(move || at.iter().position(|key| *key == chosen()).unwrap_or_default() as u32)
            .on_change(move |index: &u32| keys.get(*index as usize).copied().into_iter().for_each(on_choose));
        return if fill { control.w_full().into_element() } else { control.into_element() };
    }
    let way = move |(key, glyph, says): (&'static str, Option<Icon>, &'static str)| {
        let on = move || chosen() == key;
        tab()
            .selected(on)
            .on_press(move || on_choose(key))
            .flex_row()
            .when(fill, |t| t.flex_grow(1.0))
            .items_center()
            .justify_center()
            .gap_1p5()
            .h(px(tokens::control() - 6.0))
            .px_2p5()
            .rounded(|| tokens::corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.text_color(|| theme().foreground))
            .active(|s| s.bg(|| tokens::ink(Ink::SegmentActive).opacity(0.6)))
            .focus_visible(focus_ring)
            .style_when(on, |s| s.bg(|| tokens::ink(Ink::SegmentActive)).text_color(|| theme().foreground).shadow_sm())
            .child(glyph.map(|glyph| icon(glyph, 14.0)))
            .child(label(says, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1))
    };
    tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(name)
        .flex_row()
        .when(!fill, |t| t.self_start())
        .when(fill, |t| t.self_stretch())
        .gap_0p5()
        .p(px(3.0))
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| tokens::ink(Ink::Segment))
        .child(ways.into_iter().map(way).collect::<Vec<_>>())
        .into_element()
}

/// Switches which host a per-computer settings section shows (Agents, Instructions): segmented
/// tabs when a few computers are paired, or a single picker row without a redundant heading when
/// many are.
pub fn scope_pick(
    name: &'static str,
    glyph: Icon,
    all: impl Fn() -> Vec<Pick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    on_choose: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    let limit = if tokens::compact() { 3 } else { 4 };
    let wide = computed(move || all().len() > limit);
    let control = dynamic(move || {
        if wide.get() {
            let picker = pick(move || SharedString::from(name), all, chosen, on_choose);
            return card(setting(name, "", picker)).into_element();
        }
        if grouped() && os() == Os::Ios {
            let items = move || all().into_iter().map(|one| SegmentedControlItem::new(one.name)).collect::<Vec<_>>();
            let index = move || all().iter().position(|one| one.key == chosen()).unwrap_or_default() as u32;
            return segmented_control()
                .items(items)
                .selected_index(index)
                .on_change(move |at: &u32| {
                    if let Some(one) = all().get(*at as usize) {
                        on_choose(&one.key);
                    }
                })
                .into_element();
        }
        let scale = motion::press_scale(false);
        let item = move |one: ReadSignal<Pick>, _| {
            let key = stored(one.with_untracked(|one| one.key.clone()));
            let on = move || chosen() == key.get();
            tab()
                .selected(on)
                .on_press(move || on_choose(&key.get()))
                .flex_row()
                .items_center()
                .justify_center()
                .gap_1p5()
                .min_w(px(0.0))
                .flex_shrink(1.0)
                .h(px(tokens::control() - 6.0))
                .px_3()
                .rounded(|| tokens::corner(Corner::Small))
                .text_color(|| theme().muted_foreground)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.text_color(|| theme().foreground))
                .active(move |s| s.scale(scale))
                .focus_visible(focus_ring)
                .style_when(on, |s| s.bg(|| theme().card).text_color(|| theme().foreground).shadow_sm())
                .child(view().flex_shrink_0().child(icon(glyph, 14.0)))
                .child(
                    label(move || one.with(|one| one.name.clone()), Type::Step)
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1),
                )
        };
        tabs()
            .orientation(Some(Axis::Horizontal))
            .accessibility_label(name)
            .flex_row()
            .self_start()
            .max_w(relative(1.0))
            .gap_0p5()
            .p(px(3.0))
            .rounded(|| tokens::corner(Corner::Medium))
            .bg(|| theme().muted)
            .child(each(all, |one: &Pick| one.key.clone(), item))
            .into_element()
    });
    if grouped() { view().mt_2().mb_4().child(control) } else { view().mb_5().child(control) }
}

const SWATCH: f32 = 52.0;
const ICON_CORNER: f32 = 0.2237;
const RING_GAP: f32 = 3.0;
const RING: f32 = 2.0;

pub fn swatches(
    name: &'static str,
    icons: Vec<(&'static str, &'static str, (Brand, Brand, Brand))>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let swatch = move |(key, says, colors): (&'static str, &'static str, (Brand, Brand, Brand))| {
        let on = computed(move || chosen() == key);
        let ring = view()
            .p(px(RING_GAP))
            .border(px(RING))
            .rounded(px(SWATCH * ICON_CORNER + RING_GAP + RING))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .style_with(move |s| {
                if on.get() {
                    s.border_color(|| tokens::ink(Ink::Live))
                } else {
                    s.border_color(|| theme().border.opacity(0.0))
                }
            })
            .child(
                view().relative().child(mark(colors, SWATCH)).child(
                    view()
                        .absolute()
                        .left_0()
                        .top_0()
                        .size(px(SWATCH))
                        .rounded(px(SWATCH * ICON_CORNER))
                        .border(px(1.0))
                        .border_color(|| theme().border),
                ),
            );
        let spoken = move || Some(SharedString::from(if on.get() { format!("{says}, chosen") } else { says.into() }));
        nsh_base::button()
            .items_center()
            .gap_1()
            .rounded(|| tokens::corner(Corner::Large))
            .focus_visible(focus_ring)
            .accessibility_label(spoken)
            .on_press(move || on_choose(key))
            .child(ring)
            .child(
                label(says, Type::Step)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(|| theme().muted_foreground)
                    .style_when(move || on.get(), |s| s.text_color(|| theme().foreground)),
            )
    };
    view()
        .accessible(true)
        .label(name)
        .flex_row()
        .flex_wrap()
        .gap_3()
        .child(icons.into_iter().map(swatch).collect::<Vec<_>>())
}

fn mark((tile, line, dot): (Brand, Brand, Brand), side: f32) -> View {
    let unit = side / 64.0 * 0.9;
    let at = move |units: f32| px(side * 0.05 + units * unit);
    view()
        .relative()
        .size(px(side))
        .flex_shrink_0()
        .rounded(px(side * ICON_CORNER))
        .bg(move || brand(tile))
        .child(
            view()
                .absolute()
                .left(at(9.0))
                .top(at(39.0))
                .w(px(46.0 * unit))
                .h(px(9.0 * unit))
                .rounded_full()
                .bg(move || brand(line)),
        )
        .child(
            view().absolute().left(at(34.0)).top(at(15.5)).size(px(16.0 * unit)).rounded_full().bg(move || brand(dot)),
        )
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Way {
    pub key: SharedString,
    pub glyph: Option<Icon>,
    pub name: SharedString,
    pub about: SharedString,
    pub says: SharedString,
    pub open: bool,
    pub act: SharedString,
}

pub fn ways(
    name: &'static str,
    all: impl Fn() -> Vec<Way> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    on_choose: impl Fn(&SharedString) + Copy + 'static,
    on_act: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    let way = move |way: ReadSignal<Way>, _| {
        let key = way.with_untracked(|way| way.key.clone());
        let on = {
            let key = key.clone();
            computed(move || chosen() == key)
        };
        let mark = view()
            .size(px(16.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded_full()
            .border(px(1.5))
            .style_with(move |s| {
                if on.get() { s.border_color(|| tokens::ink(Ink::Live)) } else { s.border_color(|| theme().border) }
            })
            .child(
                view()
                    .size(px(8.0))
                    .rounded_full()
                    .bg(|| tokens::ink(Ink::Live))
                    .style_when(move || !on.get(), |s| s.opacity(0.0)),
            );
        let glyph = way.with_untracked(|way| way.glyph).map(|glyph| icon(glyph, 16.0));
        let name = view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .child(glyph)
            .child(label(move || way.with(|way| way.name.clone()), Type::Body).font_weight(FontWeight::MEDIUM));
        let words = view().flex_1().min_w(px(0.0)).gap_0p5().child(name).child(when(
            move || way.with(|way| !way.about.is_empty()),
            move || {
                label(move || way.with(|way| way.about.clone()), Type::Step)
                    .text_pretty()
                    .text_color(|| theme().muted_foreground)
            },
        ));
        let says = when(
            move || way.with(|way| !way.says.is_empty()),
            move || {
                label(move || way.with(|way| way.says.clone()), Type::Meta)
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .max_w(relative(0.4))
                    .text_color(|| theme().muted_foreground)
            },
        );
        let spoken = move || {
            let (name, says) = way.with(|way| (way.name.clone(), way.says.clone()));
            let state = if on.get() { ", chosen" } else { "" };
            Some(SharedString::from(if says.is_empty() {
                format!("{name}{state}")
            } else {
                format!("{name}, {says}{state}")
            }))
        };
        let act = when(
            move || way.with(|way| !way.act.is_empty()),
            move || {
                let key = way.with_untracked(|way| way.key.clone());
                view()
                    .pr(px(10.0))
                    .child(row_button(move || way.with(|way| way.act.clone())).on_press(move || on_act(&key)))
            },
        );
        let row = nsh_base::button()
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .gap_3()
            .px_2p5()
            .py_2()
            .rounded(|| tokens::corner(Corner::Medium))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .focus_visible(focus_ring)
            .disabled(move || way.with(|way| !way.open))
            .disabled_style(|s| s.opacity(0.55))
            .accessibility_label(spoken)
            .on_press(move || on_choose(&key))
            .child(mark)
            .child(words)
            .child(says);
        view().flex_row().items_center().gap_2().mx(px(-10.0)).child(row).child(act)
    };
    view().accessible(true).label(name).gap_0p5().child(each(all, |way: &Way| way.key.clone(), way))
}

/// A word or two marking a row: the agent new sessions start with, words the person changed.
pub(super) fn pill(says: &'static str) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.0))
        .rounded_full()
        .bg(|| tokens::ink(Ink::LiveWash))
        .text_color(|| tokens::ink(Ink::Live))
        .child(label(says, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1))
}

pub(super) fn quiet_pill(says: &'static str) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.0))
        .rounded_full()
        .bg(|| theme().muted)
        .text_color(|| theme().muted_foreground)
        .child(label(says, Type::Micro).font_weight(FontWeight::MEDIUM).number_of_lines(1))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Allowance {
    pub key: SharedString,
    pub name: SharedString,
    pub about: SharedString,
    pub allowed: Option<bool>,
    pub how: SharedString,
    pub act: SharedString,
}

pub fn allowances(
    name: &'static str,
    all: impl Fn() -> Vec<Allowance> + Copy + 'static,
    on_act: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    let row = move |one: ReadSignal<Allowance>, at: ReadSignal<usize>| {
        let end = dynamic(move || {
            let (allowed, act, called) = one.with(|one| (one.allowed, one.act.clone(), one.name.clone()));
            untracked(|| match (allowed, act.is_empty()) {
                (Some(true), _) => view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .text_color(|| tokens::ink(Ink::Live))
                    .child(icon(Icon::Check, 14.0))
                    .child(label("Allowed", Type::Meta).font_weight(FontWeight::MEDIUM))
                    .into_element(),
                (_, false) => {
                    let key = one.with_untracked(|one| one.key.clone());
                    let spoken = SharedString::from(format!("{} {called}", act.trim_end_matches('\u{2026}')));
                    row_button(act)
                        .accessibility_label(move || Some(spoken.clone()))
                        .on_press(move || on_act(&key))
                        .into_element()
                }
                (Some(false), true) => quiet_word("Not allowed").into_element(),
                (None, true) => quiet_word("Not known").into_element(),
            })
        });
        let words = move || one.with(|one| (one.name.clone(), one.about.clone()));
        let how = when(
            move || one.with(|one| one.allowed != Some(true) && !one.how.is_empty()),
            move || view().pb_1p5().child(note(move || one.with(|one| one.how.clone()))),
        );
        view()
            .child(when(move || at.get() > 0, rule))
            .child(setting(move || words().0, move || words().1, end))
            .child(how)
    };
    view().accessible(true).label(name).child(each(all, |one: &Allowance| one.key.clone(), row))
}

fn quiet_word(says: &'static str) -> Text {
    label(says, Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground)
}

/// What the person types in place of words kept elsewhere, until they keep it or let it go.
#[derive(Clone, Copy)]
struct Typing<Kept, Keep> {
    typed: Signal<Option<String>>,
    kept: Kept,
    on_keep: Keep,
}

impl<Kept, Keep> Typing<Kept, Keep>
where
    Kept: Fn() -> SharedString + Copy + 'static,
    Keep: Fn(String) + Copy + 'static,
{
    fn new(kept: Kept, on_keep: Keep) -> Self {
        Self { typed: signal(None), kept, on_keep }
    }

    /// What its field shows: what is typed, else what is kept.
    fn shown(self) -> String {
        self.typed.get().unwrap_or_else(|| (self.kept)().to_string())
    }

    fn type_in(self, text: &str) {
        self.typed.set(Some(text.to_owned()));
    }

    fn differs(self) -> bool {
        self.typed.with(|typed| typed.as_ref().is_some_and(|typed| typed.trim() != (self.kept)().trim()))
    }

    fn keep(self) {
        if let Some(text) = self.typed.get_untracked().filter(|_| self.differs()) {
            (self.on_keep)(text.trim().to_owned());
        }
        self.let_go();
        dismiss_keyboard();
    }

    fn let_go(self) {
        self.typed.set(None);
    }
}

pub fn kept_field(
    name: impl Into<SharedString>,
    kept: impl Fn() -> SharedString + Copy + 'static,
    invites: &'static str,
    plain: bool,
    on_keep: impl Fn(String) + Copy + 'static,
) -> View {
    let typing = Typing::new(kept, on_keep);
    let field = input()
        .value(move || typing.shown())
        .on_change(move |text: &str| typing.type_in(text))
        .on_submit(move |_: &str| typing.keep())
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(name.into())
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .px_3()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card);
    let field = if plain { field.auto_capitalize(AutoCapitalize::None).auto_correct(false) } else { field };
    let save =
        button(Variant::Default, Size::Md, "Save").disabled(move || !typing.differs()).on_press(move || typing.keep());
    view().flex_row().items_center().gap_2().child(field).child(save)
}

pub(crate) struct MaskedFieldCopy {
    pub saved_note: &'static str,
    pub show_dot: bool,
    pub change_label: &'static str,
    pub clear_label: &'static str,
    pub placeholder: &'static str,
    pub password_autofill: bool,
    pub trim_input: bool,
}

/// Shared masked write-only credential control used by Face ID unlock passwords and plugin Keychain secrets.
pub(crate) fn masked_secret_field(
    field_label: impl Fn() -> SharedString + Copy + 'static,
    kept: impl Fn() -> bool + Copy + 'static,
    busy: impl Fn() -> bool + Copy + 'static,
    copy: MaskedFieldCopy,
    on_save: impl Fn(String) + Copy + 'static,
    on_clear: impl Fn() + Copy + 'static,
) -> View {
    let editing = signal(false);
    let typed = signal(String::new());
    let trim_input = copy.trim_input;
    let commit = move || {
        let raw = typed.get_untracked();
        let val = if trim_input { raw.trim().to_owned() } else { raw };
        if val.is_empty() || busy() {
            return;
        }
        typed.set(String::new());
        editing.set(false);
        dismiss_keyboard();
        on_save(val);
    };
    let saved_note = copy.saved_note;
    let show_dot = copy.show_dot;
    let change_lbl = copy.change_label;
    let clear_lbl = copy.clear_label;
    let saved = when(
        move || kept() && !editing.get(),
        move || {
            let mut row = view().flex_row().items_center().gap_2();
            if show_dot {
                row = row.child(view().size(px(7.0)).rounded_full().bg(|| tokens::ink(Ink::Success)));
            }
            row.child(note(saved_note).flex_1().min_w(px(0.0)))
                .child(row_button(change_lbl).on_press(move || editing.set(true)))
                .child(danger_row_button(clear_lbl).on_press(move || {
                    editing.set(false);
                    typed.set(String::new());
                    on_clear();
                }))
        },
    );
    let placeholder = copy.placeholder;
    let autofill = copy.password_autofill;
    let entry = when(
        move || !kept() || editing.get(),
        move || {
            let mut field = input()
                .value(move || typed.get())
                .on_change(move |text: &str| typed.set(text.to_owned()))
                .on_submit(move |_: &str| commit())
                .masked(true)
                .auto_capitalize(AutoCapitalize::None)
                .auto_correct(false)
                .placeholder(placeholder)
                .placeholder_color(|| color(theme().muted_foreground))
                .caret_color(|| color(theme().ring))
                .label(field_label())
                .flex_1()
                .min_w(px(0.0))
                .h(px(tokens::control()))
                .px_3()
                .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
                .rounded(|| tokens::corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card);
            if autofill {
                field = field.auto_fill(AutoFill::Password);
            }
            let save = button(Variant::Default, Size::Md, "Save")
                .disabled(move || busy() || typed.with(|s| if trim_input { s.trim().is_empty() } else { s.is_empty() }))
                .on_press(commit);
            let cancel = when(
                move || editing.get(),
                move || {
                    row_button("Cancel").on_press(move || {
                        typed.set(String::new());
                        editing.set(false);
                        dismiss_keyboard();
                    })
                },
            );
            view().flex_row().items_center().gap_2().child(field).child(save).child(cancel)
        },
    );
    view().gap_1p5().child(saved).child(entry)
}

/// A masked password control for pre-saving, changing, or forgetting a computer's Face ID unlock
/// password in Settings.
pub fn unlock_password_field(
    kept: Signal<bool>,
    saving: Signal<bool>,
    on_save: impl Fn(String) + Copy + 'static,
    on_forget: impl Fn() + Copy + 'static,
) -> View {
    masked_secret_field(
        || SharedString::from("Face ID unlock password"),
        move || kept.get(),
        move || saving.get(),
        MaskedFieldCopy {
            saved_note: "Password saved for Face ID unlock.",
            show_dot: false,
            change_label: "Change",
            clear_label: "Forget",
            placeholder: "Computer password for Face ID unlock",
            password_autofill: true,
            trim_input: false,
        },
        on_save,
        on_forget,
    )
}

/// How tall a field of words starts, and how tall it grows before it scrolls.
const WORDS: (f32, f32) = (88.0, 280.0);

/// Words the person may change, in a field of several lines called `name`: Save keeps what they
/// typed and Cancel lets it go; once their words differ from `altons`, Alton's own (none for
/// words wholly theirs), a button puts Alton's back.
pub fn kept_words(
    name: SharedString,
    kept: impl Fn() -> SharedString + Copy + 'static,
    altons: impl Fn() -> SharedString + Copy + 'static,
    invites: &'static str,
    on_keep: impl Fn(String) + Copy + 'static,
) -> View {
    kept_words_with(name, kept, altons, invites, on_keep, None::<View>)
}

fn kept_words_with<E>(
    name: SharedString,
    kept: impl Fn() -> SharedString + Copy + 'static,
    altons: impl Fn() -> SharedString + Copy + 'static,
    invites: &'static str,
    on_keep: impl Fn(String) + Copy + 'static,
    leading: impl IntoChild<E>,
) -> View {
    let typing = Typing::new(kept, on_keep);
    let field = input()
        .multiline(true)
        .value(move || typing.shown())
        .on_change(move |text: &str| typing.type_in(text))
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(name)
        .min_h(px(WORDS.0))
        .max_h(px(WORDS.1))
        .px_3()
        .py_2()
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().background);
    let theirs = move || !altons().is_empty() && kept().trim() != altons().trim();
    let back = when(
        move || theirs() && !typing.differs(),
        move || row_button("Use Alton\u{2019}s words").on_press(move || on_keep(altons().to_string())),
    );
    let cancel = when(move || typing.differs(), move || row_button("Cancel").on_press(move || typing.let_go()));
    let save =
        button(Variant::Default, Size::Sm, "Save").disabled(move || !typing.differs()).on_press(move || typing.keep());
    let acts = view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(leading)
        .child(view().flex_1())
        .child(back)
        .child(cancel)
        .child(save);
    view().gap_2().child(field).child(acts)
}

/// Scope and word count shown on the compact second line of an instruction row.
fn piece_meta(piece: &Instruction) -> SharedString {
    let words = piece.yours.as_deref().unwrap_or(&piece.altons).split_whitespace().count();
    let count = if words == 1 { "1 word".to_owned() } else { format!("{words} words") };
    if piece.goes_to.is_empty() {
        SharedString::from(count)
    } else {
        SharedString::from(format!("{} \u{b7} {count}", piece.goes_to))
    }
}

/// The pieces of what Alton tells agents that the person may change, as a compact foldable list:
/// each row toggles with a switch (matching Agents) and unfolds to edit or remove the template.
/// Removed templates can be restored from a menu below the list.
pub fn habits(
    all: impl Fn() -> Vec<Instruction> + Copy + 'static,
    on_keep: impl Fn(&str, String) + Copy + 'static,
    on_switch: impl Fn(&str, bool) + Copy + 'static,
    on_delete: impl Fn(&str) + Copy + 'static,
    on_restore: impl Fn(&str) + Copy + 'static,
) -> View {
    let open: Signal<Option<String>> = signal(None);
    let active = move || all().into_iter().filter(|piece| !piece.deleted).collect::<Vec<_>>();
    let removed = move || all().into_iter().filter(|piece| piece.deleted).collect::<Vec<_>>();
    let row = move |piece: ReadSignal<Instruction>, at: ReadSignal<usize>| {
        view().child(when(move || at.get() > 0, rule)).child(habit(piece, open, on_keep, on_switch, on_delete))
    };
    let empty = when(
        move || active().is_empty(),
        || view().py_3().child(note("All templates removed. Restore any of them below.")),
    );
    let restore = when(
        move || !removed().is_empty(),
        move || {
            view()
                .child(when(move || !active().is_empty(), rule))
                .child(view().py_2p5().flex_row().items_center().child(restore_templates(removed, on_restore)))
        },
    );
    view().child(each(active, |piece: &Instruction| piece.id.clone(), row)).child(empty).child(restore)
}

/// A compact foldable instruction row: chevron, title, status pills, scope/word count, and a
/// switch consistent with Agents. Unfolds to show the editor, reset, and Delete.
fn habit(
    piece: ReadSignal<Instruction>,
    open: Signal<Option<String>>,
    on_keep: impl Fn(&str, String) + Copy + 'static,
    on_switch: impl Fn(&str, bool) + Copy + 'static,
    on_delete: impl Fn(&str) + Copy + 'static,
) -> View {
    let id = stored(piece.with_untracked(|piece| piece.id.clone()));
    let name = SharedString::from(piece.with_untracked(|piece| piece.name.clone()));
    let text = move |part: fn(&Instruction) -> String| move || SharedString::from(piece.with(part));
    let off = move || piece.with(|piece| piece.off);
    let opened = computed(move || open.with(|open| open.as_deref() == Some(id.get().as_str())));
    let chevron = move || if opened.get() { Icon::ChevronDown } else { Icon::ChevronRight };
    let spoken = {
        let name = name.clone();
        move || {
            let state = if opened.get() { "Hide details" } else { "Show details" };
            Some(SharedString::from(format!("{name}. {state}")))
        }
    };
    let title = view()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap_1p5()
        .child(
            label(name.clone(), Type::Body)
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1)
                .style_when(off, |s| s.text_color(|| theme().muted_foreground)),
        )
        .child(when(move || !off() && piece.with(|piece| piece.yours.is_some()), || pill("Yours")))
        .child(when(move || !off() && piece.with(|piece| piece.moved), || pill("Updated")))
        .child(when(off, || quiet_pill("Off")));
    let meta =
        label(move || piece.with(piece_meta), Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground);
    let fold = nsh_base::button()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_2p5()
        .py_2p5()
        .pr_2()
        .focus_visible(focus_ring)
        .accessibility_label(spoken)
        .on_press(move || open.update(|open| *open = if opened.get_untracked() { None } else { Some(id.get()) }))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon_of(chevron, 14.0)))
        .child(view().flex_1().min_w(px(0.0)).gap_0p5().child(title).child(meta));
    let switch = view().flex_shrink_0().pl_2().child(toggle(
        format!("Use {}", name),
        move || !off(),
        move |on| {
            if !on && opened.get_untracked() {
                open.set(None);
            }
            on_switch(&id.get(), !on);
        },
    ));
    let head = view()
        .flex_row()
        .items_center()
        .px_2p5()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.45)))
        .child(fold)
        .child(switch);
    let kept = text(|piece| piece.yours.clone().unwrap_or_else(|| piece.altons.clone()));
    let details = when(
        move || opened.get(),
        move || {
            let moved = when(
                move || !off() && piece.with(|piece| piece.moved),
                move || {
                    let mine = move || piece.with(|piece| piece.yours.clone().unwrap_or_default());
                    view()
                        .gap_1p5()
                        .p_3()
                        .rounded(|| tokens::corner(Corner::Medium))
                        .bg(|| tokens::ink(Ink::AttentionWash))
                        .child(label(
                            "Alton\u{2019}s own words for this changed since you put yours in their place. They now say:",
                            Type::Step,
                        ))
                        .child(
                            label(text(|piece| piece.altons.clone()), Type::Step)
                                .text_pretty()
                                .text_color(|| theme().muted_foreground),
                        )
                        .child(
                            view().flex_row().child(row_button("Keep mine").on_press(move || on_keep(&id.get(), mine()))),
                        )
                },
            );
            let altons = text(|piece| piece.altons.clone());
            let delete = danger_row_button("Delete").on_press(move || {
                open.set(None);
                on_delete(&id.get());
            });
            let words = kept_words_with(
                name.clone(),
                kept,
                altons,
                "Empty turns it off.",
                move |words| on_keep(&id.get(), words),
                delete,
            );
            view().pl(px(34.0)).pr_2p5().pb_3().pt_0p5().gap_2().child(moved).child(words)
        },
    );
    let at = piece.with_untracked(|piece| format!("instruction-{}", piece.id));
    view()
        .test_id(&at)
        .mx(px(-10.0))
        .rounded(|| tokens::corner(Corner::Medium))
        .overflow_hidden()
        .style_when(move || opened.get(), |s| s.bg(|| theme().muted.opacity(0.35)))
        .child(head)
        .child(details)
}

/// A menu for restoring removed template instructions individually or all at once.
fn restore_templates(
    removed: impl Fn() -> Vec<Instruction> + Copy + 'static,
    on_restore: impl Fn(&str) + Copy + 'static,
) -> AnyElement {
    let listed = signal(false);
    let trigger_text = move || {
        let count = removed().len();
        SharedString::from(format!("Restore removed ({count})"))
    };
    let spoken = trigger_text;
    let trigger = nsh_base::button()
        .h(px(Size::Sm.height()))
        .flex_row()
        .items_center()
        .gap_1p5()
        .pl_2p5()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .selected(move || listed.get())
        .style_when(move || listed.get(), |s| s.bg(|| theme().muted))
        .accessibility_label(move || Some(spoken()))
        .child(label(trigger_text, Type::Step).number_of_lines(1))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronDown, 14.0)));
    if !is_desktop() {
        let items = move || {
            let list = removed();
            let many = list.len() > 1;
            let mut entries: Vec<MenuButtonItem> =
                list.into_iter().map(|piece| MenuButtonItem::new(piece.id, piece.name)).collect();
            if many {
                entries.push(MenuButtonItem::new("*", "Restore all"));
            }
            entries
        };
        return system_menu(spoken, items, move |id: &str| on_restore(id), trigger).into_element();
    }
    let list = move || {
        let item_row = move |piece: ReadSignal<Instruction>, _| {
            let id = stored(piece.with_untracked(|p| p.id.clone()));
            let name = move || SharedString::from(piece.with(|p| p.name.clone()));
            nsh_base::button()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2p5()
                .py_1p5()
                .rounded(|| tokens::corner(Corner::Small))
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .accessibility_label(move || Some(SharedString::from(format!("Restore {}", name()))))
                .on_press(move || {
                    listed.set(false);
                    on_restore(&id.get());
                })
                .child(label(name, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1))
        };
        let restore_all = when(
            move || removed().len() > 1,
            move || {
                view().child(view().my_1().child(rule())).child(
                    nsh_base::button()
                        .flex_row()
                        .items_center()
                        .px_2p5()
                        .py_1p5()
                        .rounded(|| tokens::corner(Corner::Small))
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(|| theme().muted))
                        .focus_visible(focus_ring)
                        .accessibility_label("Restore all")
                        .on_press(move || {
                            listed.set(false);
                            on_restore("*");
                        })
                        .child(label("Restore all", Type::Step).font_weight(FontWeight::MEDIUM)),
                )
            },
        );
        let choices = view()
            .p_1p5()
            .gap_0p5()
            .child(each(removed, |piece: &Instruction| piece.id.clone(), item_row))
            .child(restore_all);
        view()
            .w(px(tokens::floating(240.0)))
            .rounded(|| tokens::corner(Corner::Large))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_lg()
            .overflow_hidden()
            .child(scroll().max_h(px(PICK_LIST)).child(choices))
    };
    motion::animate_popover(
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    listed.set(*open);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::Start)
            .offset(px(6.0))
            .margin(px(tokens::MARGIN))
            .trigger(trigger)
            .child(dynamic(list)),
        Placement::Bottom,
        Align::Start,
    )
    .into_element()
}

/// The pieces of what Alton tells agents that say how Alton works, in Alton's words, folded
/// until opened.
pub fn workings(all: impl Fn() -> Vec<Instruction> + Copy + 'static) -> View {
    let open: Signal<Option<String>> = signal(None);
    let row = move |piece: ReadSignal<Instruction>, at: ReadSignal<usize>| {
        let id = stored(piece.with_untracked(|piece| piece.id.clone()));
        let name = SharedString::from(piece.with_untracked(|piece| piece.name.clone()));
        let opened = computed(move || open.with(|open| open.as_deref() == Some(id.get().as_str())));
        let chevron = move || if opened.get() { Icon::ChevronDown } else { Icon::ChevronRight };
        let spoken = {
            let name = name.clone();
            move || {
                let state = if opened.get() { "Hide details" } else { "Show details" };
                Some(SharedString::from(format!("{name}. {state}")))
            }
        };
        let meta = label(move || piece.with(piece_meta), Type::Meta)
            .number_of_lines(1)
            .text_color(|| theme().muted_foreground);
        let fold = nsh_base::button()
            .w_full()
            .flex_row()
            .items_center()
            .gap_2p5()
            .px_2p5()
            .py_2p5()
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.45)))
            .focus_visible(focus_ring)
            .accessibility_label(spoken)
            .on_press(move || open.update(|open| *open = if opened.get_untracked() { None } else { Some(id.get()) }))
            .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon_of(chevron, 14.0)))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(label(name, Type::Body).font_weight(FontWeight::MEDIUM).number_of_lines(1))
                    .child(meta),
            );
        let words = when(
            move || opened.get(),
            move || {
                view().pl(px(34.0)).pr_2p5().pb_3().pt_0p5().child(
                    label(move || SharedString::from(piece.with(|piece| piece.altons.clone())), Type::Step)
                        .text_pretty()
                        .text_color(|| theme().muted_foreground),
                )
            },
        );
        let at_id = piece.with_untracked(|piece| format!("instruction-{}", piece.id));
        let item = view()
            .test_id(&at_id)
            .mx(px(-10.0))
            .rounded(|| tokens::corner(Corner::Medium))
            .overflow_hidden()
            .style_when(move || opened.get(), |s| s.bg(|| theme().muted.opacity(0.35)))
            .child(fold)
            .child(words);
        view().child(when(move || at.get() > 0, rule)).child(item)
    };
    view().child(each(all, |piece: &Instruction| piece.id.clone(), row))
}

fn named_row<E>(
    lead: impl IntoElement,
    name: impl IntoReactive<SharedString>,
    under: impl IntoElement,
    end: impl IntoChild<E>,
) -> View {
    let named = view()
        .flex_1()
        .min_w(px(0.0))
        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1))
        .child(under);
    view().flex_row().items_center().gap_2p5().py_1p5().child(lead).child(named).child(end)
}

pub fn listed<E>(
    glyph: Icon,
    name: impl IntoReactive<SharedString>,
    under: impl IntoReactive<SharedString>,
    live: impl Fn() -> bool + 'static,
    end: impl IntoChild<E>,
) -> View {
    let state = label(under, Type::Micro).number_of_lines(1).style_with(move |s| {
        if live() { s.text_color(|| tokens::ink(Ink::Live)) } else { s.text_color(|| theme().muted_foreground) }
    });
    named_row(glyph_tile(glyph), name, state, end)
}

pub fn row_button(says: impl IntoReactive<SharedString>) -> ButtonElement {
    button(Variant::Default, Size::Sm, says)
}

pub fn danger_row_button(says: impl IntoReactive<SharedString>) -> ButtonElement {
    button(Variant::Danger, Size::Sm, says)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub key: SharedString,
    pub name: SharedString,
    pub about: SharedString,
}

/// How tall a list of choices grows before it scrolls.
const PICK_LIST: f32 = 360.0;

pub fn pick(
    name: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<Pick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    pick_with(false, name, all, chosen, on_pick)
}

/// Borderless soft-tinted compact picker trigger for Stage sub-toolbars, avoiding stacked boxes.
pub fn quiet_pick(
    name: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<Pick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    pick_with(true, name, all, chosen, on_pick)
}

fn pick_with(
    quiet: bool,
    name: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<Pick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    let says = move || all().into_iter().find(|one| one.key == chosen()).map_or_else(chosen, |one| one.name);
    let listed = signal(false);
    let trigger_h = if quiet { if is_desktop() { 26.0 } else { 30.0 } } else { tokens::control() };
    let trigger = nsh_base::button()
        .h(px(trigger_h))
        .max_w(px(240.0))
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_1p5()
        .style_when(
            move || !quiet,
            |s| {
                s.pl_2p5()
                    .pr_2()
                    .rounded(|| tokens::corner(Corner::Medium))
                    .border_1()
                    .border_color(|| theme().border)
                    .bg(|| theme().card)
            },
        )
        .style_when(
            move || quiet,
            |s| s.pl_2().pr_1p5().rounded(|| tokens::corner(Corner::Small)).bg(|| theme().muted.opacity(0.6)),
        )
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("{}: {}", name(), says()))))
        .child(
            label(says, if quiet { Type::Meta } else { Type::Step })
                .style_when(move || quiet, |s| s.font_weight(FontWeight::MEDIUM))
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronDown, 13.0)));
    if grouped() {
        // The value at the row's end, as the system's pop-up buttons show it.
        let trigger = view()
            .flex_row()
            .items_center()
            .gap_1()
            .min_h(px(32.0))
            .text_color(|| theme().muted_foreground)
            .child(label(says, Type::Body).number_of_lines(1).text_color(|| theme().muted_foreground))
            .child(icon(Icon::ChevronDown, 14.0));
        let spoken = move || SharedString::from(format!("{}: {}", name(), says()));
        let items = move || pick_items(&all(), &chosen());
        let choose = move |key: &str| on_pick(&SharedString::from(key.to_owned()));
        return system_menu(spoken, items, choose, trigger).into_element();
    }
    let list = move || {
        let row = move |one: ReadSignal<Pick>, _| {
            let key = one.with_untracked(|one| one.key.clone());
            let is_chosen = {
                let key = key.clone();
                move || chosen() == key
            };
            let words = view()
                .flex_1()
                .min_w(px(0.0))
                .child(label(move || one.with(|one| one.name.clone()), Type::Step).font_weight(FontWeight::MEDIUM))
                .child(when(
                    move || one.with(|one| !one.about.is_empty()),
                    move || {
                        label(move || one.with(|one| one.about.clone()), Type::Micro)
                            .text_pretty()
                            .text_color(|| theme().muted_foreground)
                    },
                ));
            nsh_base::button()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded(|| tokens::corner(Corner::Small))
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .accessibility_label(move || {
                    Some(SharedString::from(format!("{}: {}", name(), one.with(|one| one.name.clone()))))
                })
                .on_press(move || {
                    listed.set(false);
                    on_pick(&key);
                })
                .child(words)
                .child(
                    view()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .text_color(|| tokens::ink(Ink::Live))
                        .style_when(move || !is_chosen(), |s| s.opacity(0.0))
                        .child(icon(Icon::Check, 16.0)),
                )
        };
        // Many choices scroll, rather than run off the window.
        let choices = view().p_1p5().gap_0p5().child(each(all, |one: &Pick| one.key.clone(), row));
        view()
            .w(px(tokens::floating(280.0)))
            .rounded(|| tokens::corner(Corner::Large))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_lg()
            .overflow_hidden()
            .child(scroll().max_h(px(PICK_LIST)).child(choices))
    };
    motion::animate_popover(
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    listed.set(*open);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::End)
            .offset(px(6.0))
            .margin(px(tokens::MARGIN))
            .trigger(trigger)
            .child(dynamic(list)),
        Placement::Bottom,
        Align::End,
    )
    .into_element()
}

/// A compact picker matching [`Size::Sm`] buttons in height and surface, opening upward from a
/// bottom bar (and as the system's menu on phones and tablets).
pub fn pick_sm(
    name: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<Pick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    let says = move || all().into_iter().find(|one| one.key == chosen()).map_or_else(chosen, |one| one.name);
    let spoken = move || SharedString::from(format!("{}: {}", name(), says()));
    let listed = signal(false);
    let scale = motion::press_scale(false);
    let trigger = nsh_base::button()
        .h(px(Size::Sm.height()))
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap_1p5()
        .pl_2p5()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .active(move |s| s.bg(|| theme().border).scale(scale))
        .focus_visible(focus_ring)
        .disabled(disabled)
        .disabled_style(|s| s.opacity(0.5))
        .selected(move || listed.get())
        .style_when(move || listed.get(), |s| s.bg(|| theme().muted))
        .accessibility_label(move || Some(spoken()))
        .child(label(says, Type::Step).number_of_lines(1))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronDown, 14.0)));
    let trigger = if is_desktop() { trigger } else { trigger.min_w(px(tokens::touch_target())) };
    if !is_desktop() {
        let items = move || pick_items(&all(), &chosen());
        let choose = move |key: &str| {
            if !disabled() {
                on_pick(&SharedString::from(key.to_owned()));
            }
        };
        return system_menu(spoken, items, choose, trigger).into_element();
    }
    let list = move || {
        let row = move |one: ReadSignal<Pick>, _| {
            let key = one.with_untracked(|one| one.key.clone());
            let is_chosen = {
                let key = key.clone();
                move || chosen() == key
            };
            let words = view()
                .flex_1()
                .min_w(px(0.0))
                .child(label(move || one.with(|one| one.name.clone()), Type::Step).font_weight(FontWeight::MEDIUM))
                .child(when(
                    move || one.with(|one| !one.about.is_empty()),
                    move || {
                        label(move || one.with(|one| one.about.clone()), Type::Micro)
                            .text_pretty()
                            .text_color(|| theme().muted_foreground)
                    },
                ));
            nsh_base::button()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded(|| tokens::corner(Corner::Small))
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .accessibility_label(move || {
                    Some(SharedString::from(format!("{}: {}", name(), one.with(|one| one.name.clone()))))
                })
                .on_press(move || {
                    listed.set(false);
                    on_pick(&key);
                })
                .child(words)
                .child(
                    view()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .text_color(|| tokens::ink(Ink::Live))
                        .style_when(move || !is_chosen(), |s| s.opacity(0.0))
                        .child(icon(Icon::Check, 16.0)),
                )
        };
        let choices = view().p_1p5().gap_0p5().child(each(all, |one: &Pick| one.key.clone(), row));
        view()
            .w(px(tokens::floating(240.0)))
            .rounded(|| tokens::corner(Corner::Large))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_lg()
            .overflow_hidden()
            .child(scroll().max_h(px(PICK_LIST)).child(choices))
    };
    motion::animate_popover(
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    listed.set(*open && !disabled());
                }
            })
            .placement(Placement::Top)
            .align(Align::Start)
            .offset(px(6.0))
            .margin(px(tokens::MARGIN))
            .trigger(trigger)
            .child(dynamic(list)),
        Placement::Top,
        Align::Start,
    )
    .into_element()
}

/// The choices as the system's menu shows them, one of them checked.
fn pick_items(all: &[Pick], chosen: &str) -> Vec<MenuButtonItem> {
    let one = |one: &Pick| MenuButtonItem::new(one.key.clone(), one.name.clone()).checked(one.key == chosen);
    vec![MenuButtonItem::section("", all.iter().map(one)).single_selection(true)]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub name: SharedString,
    pub path: SharedString,
    pub repository: bool,
    pub project: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    pub at: Option<SharedString>,
    pub up: Option<SharedString>,
    pub folders: Vec<Folder>,
    pub unreadable: Option<SharedString>,
}

#[derive(Clone, Copy)]
pub struct FolderBrowser<Said, Open, Take> {
    pub listing: Said,
    pub on_open: Open,
    pub on_take: Take,
}

impl From<alton_proto::FolderListing> for Listing {
    fn from(said: alton_proto::FolderListing) -> Self {
        let folder = |entry: alton_proto::FolderEntry| Folder {
            name: entry.name.into(),
            path: entry.path.into(),
            repository: entry.repository,
            project: entry.project,
        };
        Self {
            at: said.at.map(Into::into),
            up: said.up.map(Into::into),
            folders: said.folders.into_iter().map(folder).collect(),
            unreadable: said.unreadable.map(Into::into),
        }
    }
}

fn named(path: &str) -> SharedString {
    let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty());
    SharedString::from(name.unwrap_or(path).to_owned())
}

impl<Said, Open, Take> FolderBrowser<Said, Open, Take>
where
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    pub fn build(self, on_leave: impl Fn() + Copy + 'static) -> View {
        let Self { listing, on_open, on_take } = self;
        let at = move || listing().and_then(|listing| listing.at);
        let back = move || match listing() {
            Some(Listing { at: Some(_), up, .. }) => on_open(up),
            Some(Listing { at: None, .. }) | None => on_leave(),
        };
        let heading = move || at().map_or_else(|| SharedString::from("Choose a folder"), |at| named(&at));
        let top = view()
            .flex_row()
            .items_center()
            .gap_1()
            .px_0p5()
            .child(small_icon_button(Icon::Back, || "Back".into()).on_press(back))
            .child(
                label(heading, Type::Meta)
                    .number_of_lines(1)
                    .flex_1()
                    .min_w(px(0.0))
                    .font_weight(STRONG)
                    .text_color(|| theme().muted_foreground),
            );
        let folder = move |folder: ReadSignal<Folder>, _| {
            let path = folder.with_untracked(|folder| folder.path.clone());
            let glyph = if folder.with_untracked(|folder| folder.repository) { Icon::Branch } else { Icon::Folder };
            let under = when(
                move || folder.with(|folder| folder.project),
                || label("A project already", Type::Meta).text_color(|| theme().muted_foreground),
            );
            let opens = view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronRight, 16.0));
            tile_row(glyph_tile(glyph), move || folder.with(|folder| folder.name.clone()), under, opens)
                .on_press(move || on_open(Some(path.clone())))
        };
        let quiet = |says: SharedString| {
            label(says, Type::Step).px_1p5().py_1().text_pretty().text_color(|| theme().muted_foreground)
        };
        let body = dynamic(move || match listing() {
            None => quiet("Looking\u{2026}".into()).into_element(),
            Some(Listing { unreadable: Some(why), .. }) => quiet(why).into_element(),
            Some(Listing { folders, .. }) if folders.is_empty() => quiet("No folders in here.".into()).into_element(),
            Some(_) => {
                let folders = move || listing().map(|listing| listing.folders).unwrap_or_default();
                scroll()
                    .max_h(px(320.0))
                    .label("Folders")
                    .child(view().gap_0p5().child(each(folders, |folder: &Folder| folder.path.clone(), folder)))
                    .into_element()
            }
        });
        let take = when(
            move || at().is_some(),
            move || {
                let says = move || {
                    let already = listing().is_some_and(|listing| {
                        let at = listing.at.clone();
                        listing.up.is_some()
                            && at.is_some_and(|at| listing.folders.iter().any(|f| f.path == at && f.project))
                    });
                    SharedString::from(if already {
                        "Add it again".to_owned()
                    } else {
                        format!("Add {}", at().map(|at| named(&at)).unwrap_or_default())
                    })
                };
                view().pt_1().child(button(Variant::Primary, Size::Md, says).on_press(move || {
                    if let Some(at) = at() {
                        on_take(at);
                        on_leave();
                    }
                }))
            },
        );
        view().gap_1().child(top).child(body).child(take)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    pub key: SharedString,
    pub name: SharedString,
    pub path: SharedString,
}

#[derive(Clone, Copy)]
pub struct Projects<List, Here, Remove, Add, Said, Open, Take> {
    pub projects: List,
    pub here: Here,
    pub browsed: bool,
    pub on_remove: Remove,
    pub on_add: Add,
    pub browser: FolderBrowser<Said, Open, Take>,
}

impl<List, Here, Remove, Add, Said, Open, Take> Projects<List, Here, Remove, Add, Said, Open, Take>
where
    List: Fn() -> Vec<Kept> + Copy + 'static,
    Here: Fn() -> bool + Copy + 'static,
    Remove: Fn(&SharedString) + Copy + 'static,
    Add: Fn() + Copy + 'static,
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    pub fn rows(self) -> View {
        let Self { projects, here, browsed, on_remove, on_add, browser } = self;
        let browsing = signal(false);
        let project = move |kept: ReadSignal<Kept>, _| {
            let key = kept.with_untracked(|kept| kept.key.clone());
            let name = move || kept.with(|kept| kept.name.clone());
            let remove = danger_row_button("Remove")
                .disabled(move || !here())
                .accessibility_label(move || Some(SharedString::from(format!("Remove {}", name()))))
                .on_press(move || on_remove(&key));
            let mark = project_mark(&kept.with_untracked(|kept| kept.name.clone()), TILE);
            named_row(mark, name, path_line(move || kept.with(|kept| kept.path.clone())), remove)
        };
        let none = when(move || projects().is_empty(), || note("No projects yet."));
        let away = when(move || !here(), || note("Away just now. Its projects can be changed once it is back."));
        let add = dynamic(move || {
            if browsing.get() {
                return view()
                    .mt_1()
                    .p_1p5()
                    .rounded(|| tokens::corner(Corner::Large))
                    .border_1()
                    .border_color(|| theme().border)
                    .child(browser.build(move || browsing.set(false)))
                    .into_element();
            }
            let start = move || {
                if browsed {
                    (browser.on_open)(None);
                    browsing.set(true);
                } else {
                    on_add();
                }
            };
            let add = tile_row(glyph_tile(Icon::Plus), "Add a folder\u{2026}", None::<View>, view())
                .disabled(move || !here())
                .disabled_style(|s| s.opacity(0.55))
                .on_press(start);
            view().mx(px(-6.0)).child(add).into_element()
        });
        view()
            .gap_1()
            .child(none)
            .child(view().child(each(projects, |kept: &Kept| kept.key.clone(), project)))
            .child(away)
            .child(add)
    }
}

#[cfg(test)]
mod tests;
