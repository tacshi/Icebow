//! Settings (DESIGN.md, "The `ui` layer"): a cover over the sessions with a bar of its own, its
//! sections by name, and what a section is made of. Nothing here is on a card: a section is a
//! heading and rows with a line between them.

use nsh_base::{ButtonElement, PopoverEvent, input, popover, tab, tabs, theme};
use nsh_core::{element::IntoChild, geometry::Axis, prelude::*};

use super::{
    button::{Size, Variant, button, focus_ring, icon_button},
    icons::{Icon, icon},
    motion,
    text::{Type, label},
    tokens::{self, Brand, Corner, Ink, brand},
};

/// One section of Settings: what the app knows it by, its name, and its glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub key: &'static str,
    pub name: &'static str,
    pub glyph: Icon,
}

/// How wide the list of sections is beside what a section holds.
const PARTS: f32 = 196.0;
/// The widest a section's rows get: a line of its sentences stays readable.
const MEASURE: f32 = 560.0;

/// Settings, opened: it covers the sessions and the Line, as a result does. A thin bar (back, and
/// what this is), and under it the sections by name and the one that is `shown`: the names at
/// the side where there is room for two panes, and in a row across the top where there is not.
pub fn settings_frame<B>(
    parts: Vec<Part>,
    shown: impl Fn() -> &'static str + Copy + 'static,
    on_show: impl Fn(&'static str) + Copy + 'static,
    on_back: impl Fn() + 'static,
    body: impl IntoChild<B>,
) -> View {
    let opens = motion().entering(motion::result_opens());
    let wide = tokens::panes();
    let bar = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .px_2p5()
        .py_1p5()
        .border_b(px(1.0))
        .border_color(|| theme().border)
        .child(icon_button(Icon::Back, "Close Settings").on_press(on_back))
        .child(label("Settings", Type::Step).font_weight(FontWeight::SEMIBOLD));
    let named = move |part: Part| {
        let chosen = move || shown() == part.key;
        let one = tab()
            .selected(chosen)
            .on_press(move || on_show(part.key))
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_2()
            .h(px(tokens::control()))
            .rounded(|| tokens::corner(Corner::Medium))
            .text_color(|| theme().muted_foreground)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .focus_visible(focus_ring)
            .style_when(chosen, |s| s.bg(|| theme().muted).text_color(|| theme().foreground));
        let one = if wide { one.px_2p5().child(icon(part.glyph, 16.0)) } else { one.px_3() };
        one.child(label(part.name, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1))
    };
    let names = tabs()
        .orientation(Some(if wide { Axis::Vertical } else { Axis::Horizontal }))
        .accessibility_label("Sections of Settings")
        .gap_0p5()
        .child(parts.into_iter().map(named).collect::<Vec<_>>());
    let held = scroll()
        .flex_1()
        .keyboard_dismiss_mode(KeyboardDismissMode::Interactive)
        .keyboard_taps(KeyboardTaps::Handled)
        .test_id("settings-body")
        .child(view().px(px(tokens::inset())).pt_4().pb_8().child(view().w_full().max_w(px(MEASURE)).child(body)));
    let under = if wide {
        let side =
            view().w(px(PARTS)).flex_shrink_0().p_2().border_r(px(1.0)).border_color(|| theme().border).child(names);
        view().flex_1().min_h(px(0.0)).flex_row().child(side).child(held)
    } else {
        // More sections than a phone is wide: the row scrolls sideways.
        let across = scroll()
            .horizontal()
            .flex_shrink_0()
            .border_b(px(1.0))
            .border_color(|| theme().border)
            .child(names.flex_row().px(px(tokens::inset() - 6.0)).py_1p5());
        view().flex_1().min_h(px(0.0)).child(across).child(held)
    };
    view()
        .absolute()
        .inset(px(0.0))
        .bind_motion(&opens)
        .bg(|| theme().background)
        .test_id("settings")
        .child(bar)
        .child(under)
}

/// What a section opens with: its name, and a sentence that says what is chosen in it.
pub fn part_head(name: impl IntoReactive<SharedString>, about: impl IntoReactive<SharedString>) -> View {
    view()
        .gap_1()
        .pb_2()
        .child(label(name, Type::Head))
        .child(label(about, Type::Body).text_pretty().text_color(|| theme().muted_foreground))
}

/// A group of rows under a small name, with a line above it.
pub fn group_of<M>(name: impl IntoReactive<SharedString>, rows: impl IntoChild<M>) -> View {
    let name = label(name, Type::Meta).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().muted_foreground);
    view().mt_4().pt_4().gap_2().border_t(px(1.0)).border_color(|| theme().border).child(name).child(rows)
}

/// One thing to choose: what it is, a sentence about it, and the control that chooses, which
/// stands at the row's end where there is room and under the words where there is not.
pub fn setting<C>(
    name: impl IntoReactive<SharedString>,
    about: impl IntoReactive<SharedString>,
    control: impl IntoChild<C>,
) -> View {
    let words = view()
        .flex_1()
        .min_w(px(0.0))
        .gap_0p5()
        .child(label(name, Type::Body).font_weight(FontWeight::MEDIUM))
        .child(label(about, Type::Step).text_pretty().text_color(|| theme().muted_foreground));
    if tokens::compact() {
        view().py_1p5().gap_2().child(words).child(view().child(control))
    } else {
        view().py_1p5().flex_row().items_center().gap_4().child(words).child(view().flex_shrink_0().child(control))
    }
}

/// A sentence that says how something stands, where nothing is chosen.
pub fn note(says: impl IntoReactive<SharedString>) -> Text {
    label(says, Type::Step).text_pretty().text_color(|| theme().muted_foreground)
}

/// One of a few ways, side by side: the one chosen stands out. `ways` are each what its owner
/// knows it by, its glyph and its name.
pub fn segmented(
    name: &'static str,
    ways: Vec<(&'static str, Icon, &'static str)>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let way = move |(key, glyph, says): (&'static str, Icon, &'static str)| {
        let on = move || chosen() == key;
        tab()
            .selected(on)
            .on_press(move || on_choose(key))
            .flex_row()
            .items_center()
            .justify_center()
            .gap_1p5()
            .h(px(tokens::control() - 6.0))
            .px_3()
            .rounded(|| tokens::corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .focus_visible(focus_ring)
            .style_when(on, |s| s.bg(|| theme().card).text_color(|| theme().foreground).shadow_sm())
            .child(icon(glyph, 14.0))
            .child(label(says, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1))
    };
    tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(name)
        .flex_row()
        .self_start()
        .gap_0p5()
        .p(px(3.0))
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| theme().muted)
        .child(ways.into_iter().map(way).collect::<Vec<_>>())
}

/// How wide an icon is among [`swatches`].
const SWATCH: f32 = 52.0;
/// How round an icon's corners are, as a part of its side: the system's own icon shape.
const ICON_CORNER: f32 = 0.2237;
/// The ring around the icon chosen: how far it stands from the icon, and how thick it is.
const RING_GAP: f32 = 3.0;
const RING: f32 = 2.0;

/// One icon among a few, each shown as it looks: the mark in its colors, its name under it,
/// and a teal ring around the one chosen. `icons` are each what its owner knows it by, its
/// name, and its tile's, Line's and dot's colors.
pub fn swatches(
    name: &'static str,
    icons: Vec<(&'static str, &'static str, (Brand, Brand, Brand))>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let swatch = move |(key, says, colors): (&'static str, &'static str, (Brand, Brand, Brand))| {
        let on = computed(move || chosen() == key);
        // The ring's corners follow the icon's: its radius, and the gap and ring outside it.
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
                // A hairline at the icon's edge, over it: an ink icon on a dark page keeps its shape.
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

/// Tern's mark (DESIGN.md, "The mark") on its tile, `side` points square: a live dot held over
/// the Line, in the tile's, Line's and dot's colors. It is laid out on the 64-unit square the
/// app's icons are drawn on (`docs/brand/icons.py`), so a choice of icon looks as the icon will.
fn mark((tile, line, dot): (Brand, Brand, Brand), side: f32) -> View {
    // The mark takes 90% of the tile, about its centre.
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

/// One way among several, where each needs a sentence: a mark that is filled for the one
/// chosen, its name, the sentence, and a few words at its end (`says`: "Not installed"). It may
/// have a button of its own past those, for what has to be done before it can be chosen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Way {
    pub key: SharedString,
    /// A glyph before its name, where it has one: an agent's maker's logo.
    pub glyph: Option<Icon>,
    pub name: SharedString,
    pub about: SharedString,
    pub says: SharedString,
    /// Whether it can be chosen now.
    pub open: bool,
    /// What its own button says ("Install"), or empty for none.
    pub act: SharedString,
}

/// Such ways as a list, one chosen. A way that is not `open` is shown, and not pressed; a way's
/// own button is pressed whether it is open or not, and `on_act` is told which way's it was.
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
        // A way is known by its key, so its glyph never changes under it.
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
        // A few words at the row's end. They give way to the way's own name and sentence.
        let says = label(move || way.with(|way| way.says.clone()), Type::Meta)
            .number_of_lines(1)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .max_w(relative(0.4))
            .text_color(|| theme().muted_foreground);
        let spoken = move || {
            let (name, says) = way.with(|way| (way.name.clone(), way.says.clone()));
            let state = if on.get() { ", chosen" } else { "" };
            Some(SharedString::from(if says.is_empty() {
                format!("{name}{state}")
            } else {
                format!("{name}, {says}{state}")
            }))
        };
        // Its own button, past the row it acts for: pressed, it chooses nothing.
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
        // The row reaches past the words on either side, so what it lights on hover frames them.
        view().flex_row().items_center().gap_2().mx(px(-10.0)).child(row).child(act)
    };
    view().accessible(true).label(name).gap_0p5().child(each(all, |way: &Way| way.key.clone(), way))
}

/// Something a computer's system allows a program, or does not, as a row: what it is, a sentence
/// about it, and at the row's end a tick where it is allowed, else its own button or a word that
/// says how it stands. While it is not allowed, how a person allows it is under the row.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Allowance {
    pub key: SharedString,
    pub name: SharedString,
    pub about: SharedString,
    /// Whether it is allowed: `None` where the system does not say.
    pub allowed: Option<bool>,
    /// How a person allows it, said while it is not allowed.
    pub how: SharedString,
    /// What its own button says ("Allow…"), or empty for none.
    pub act: SharedString,
}

/// Such rows as a list. `on_act` is told whose button was pressed.
pub fn allowances(
    name: &'static str,
    all: impl Fn() -> Vec<Allowance> + Copy + 'static,
    on_act: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    let row = move |one: ReadSignal<Allowance>, _| {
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
        view().child(setting(move || words().0, move || words().1, end)).child(how)
    };
    view().accessible(true).label(name).child(each(all, |one: &Allowance| one.key.clone(), row))
}

/// A few words at a row's end, where there is nothing to press.
fn quiet_word(says: &'static str) -> Text {
    label(says, Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground)
}

/// A line of text to give, and a button that keeps it. `kept` is what stands now; the button
/// is for pressing once what is typed differs, and Return in the field does the same.
pub fn kept_field(
    name: &'static str,
    kept: impl Fn() -> SharedString + Copy + 'static,
    invites: &'static str,
    plain: bool,
    on_keep: impl Fn(String) + Copy + 'static,
) -> View {
    let typed = signal(None::<String>);
    let now = move || typed.get().unwrap_or_else(|| kept().to_string());
    let differs = move || typed.with(|typed| typed.as_ref().is_some_and(|typed| typed.trim() != kept().trim()));
    let keep = move || {
        if let Some(text) = typed.get_untracked().filter(|_| differs()) {
            on_keep(text.trim().to_owned());
        }
        typed.set(None);
        dismiss_keyboard();
    };
    let field = input()
        .value(now)
        .on_change(move |text: &str| typed.set(Some(text.to_owned())))
        .on_submit(move |_: &str| keep())
        .placeholder(invites)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().ring))
        .label(name)
        .flex_1()
        .min_w(px(0.0))
        .h(px(tokens::control()))
        .px_3()
        // 16pt on a phone, so the system does not zoom the field.
        .text_size(px(if tokens::compact() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card);
    // A command or an address is not prose: a keyboard must leave it as it is typed.
    let field = if plain { field.auto_capitalize(AutoCapitalize::None).auto_correct(false) } else { field };
    let save = button(Variant::Default, Size::Md, "Save").disabled(move || !differs()).on_press(keep);
    view().flex_row().items_center().gap_2().child(field).child(save)
}

/// A row that names something there is one of: a glyph on a tile, its name, a line under it,
/// and what `end` puts last. Nothing of it is pressed but what `end` holds.
pub fn listed<E>(
    glyph: Icon,
    name: impl IntoReactive<SharedString>,
    under: impl IntoReactive<SharedString>,
    live: impl Fn() -> bool + 'static,
    end: impl IntoChild<E>,
) -> View {
    let tile = view()
        .size(px(30.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .text_color(|| theme().muted_foreground)
        .child(icon(glyph, 16.0));
    let state = label(under, Type::Micro).number_of_lines(1).style_with(move |s| {
        if live() { s.text_color(|| tokens::ink(Ink::Live)) } else { s.text_color(|| theme().muted_foreground) }
    });
    let named = view()
        .flex_1()
        .min_w(px(0.0))
        .child(label(name, Type::Step).font_weight(FontWeight::SEMIBOLD).number_of_lines(1))
        .child(state);
    view().flex_row().items_center().gap_2p5().py_1p5().child(tile).child(named).child(end)
}

/// A quiet button at the end of such a row.
pub fn row_button(says: impl IntoReactive<SharedString>) -> ButtonElement {
    button(Variant::Default, Size::Sm, says)
}

/// One thing a [`pick`] can be set to: what its owner knows it by, its name, and a few words
/// about it, if there are any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub key: SharedString,
    pub name: SharedString,
    pub about: SharedString,
}

/// One thing among a list too long to lay out: a button that says what is chosen, and behind
/// it the list, each by name with a few words under it and a tick on the one chosen. `name`
/// is what is being chosen, for whoever cannot see the row it stands on.
pub fn pick(
    name: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<Pick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
    // What is chosen, by its name in the list, or as it is called if the list has no name for it.
    let says = move || all().into_iter().find(|one| one.key == chosen()).map_or_else(chosen, |one| one.name);
    let listed = signal(false);
    let trigger = nsh_base::button()
        .h(px(Size::Sm.height()))
        .max_w(px(240.0))
        .flex_row()
        .flex_shrink_0()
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
        .accessibility_label(move || Some(SharedString::from(format!("{}: {}", name(), says()))))
        .child(label(says, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronDown, 14.0)));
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
        view()
            .w(px(280.0))
            .p_1p5()
            .gap_0p5()
            .rounded(|| tokens::corner(Corner::Large))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_lg()
            .child(each(all, |one: &Pick| one.key.clone(), row))
    };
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
        .margin(px(8.0))
        .trigger(trigger)
        .child(dynamic(list))
}
