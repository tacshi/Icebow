use nsh_base::{ButtonElement, PopoverEvent, input, popover, tab, tabs, theme};
use nsh_core::{element::IntoChild, geometry::Axis, prelude::*};

use super::{
    button::{Size, Variant, button, focus_ring, icon_button},
    icons::{Icon, icon},
    motion,
    text::{Type, label},
    tokens::{self, Brand, Corner, Ink, brand},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub key: &'static str,
    pub name: &'static str,
    pub glyph: Icon,
}

const PARTS: f32 = 196.0;
const MEASURE: f32 = 560.0;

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

pub fn part_head(name: impl IntoReactive<SharedString>, about: impl IntoReactive<SharedString>) -> View {
    view()
        .gap_1()
        .pb_2()
        .child(label(name, Type::Head))
        .child(label(about, Type::Body).text_pretty().text_color(|| theme().muted_foreground))
}

pub fn group_of<M>(name: impl IntoReactive<SharedString>, rows: impl IntoChild<M>) -> View {
    let name = label(name, Type::Meta).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().muted_foreground);
    view().mt_4().pt_4().gap_2().border_t(px(1.0)).border_color(|| theme().border).child(name).child(rows)
}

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

pub fn note(says: impl IntoReactive<SharedString>) -> Text {
    label(says, Type::Step).text_pretty().text_color(|| theme().muted_foreground)
}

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

fn quiet_word(says: &'static str) -> Text {
    label(says, Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground)
}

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
        .text_size(px(if tokens::fingers() { 16.0 } else { 14.0 }))
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card);
    let field = if plain { field.auto_capitalize(AutoCapitalize::None).auto_correct(false) } else { field };
    let save = button(Variant::Default, Size::Md, "Save").disabled(move || !differs()).on_press(keep);
    view().flex_row().items_center().gap_2().child(field).child(save)
}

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

pub fn row_button(says: impl IntoReactive<SharedString>) -> ButtonElement {
    button(Variant::Default, Size::Sm, says)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub key: SharedString,
    pub name: SharedString,
    pub about: SharedString,
}

pub fn pick(
    name: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<Pick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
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
            .w(px(tokens::floating(280.0)))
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
        .margin(px(tokens::MARGIN))
        .trigger(trigger)
        .child(dynamic(list))
}
