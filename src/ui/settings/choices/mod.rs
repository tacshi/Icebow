//! Single-choice selection controls for Settings: segmented bars, host scope switcher,
//! icon swatches, radio option rows, and dropdown/system-menu pickers.

mod searchable;
pub use searchable::{SearchPick, searchable_pick};

use crate::ui::room;
use std::rc::Rc;

use nsh_base::{
    ButtonElement, MenuButtonItem, PopoverEvent, SliderValue, TabElement, TabsElement, popover, tab, tabs, theme,
};
use nsh_core::{geometry::Axis, platform::Os, prelude::*};
use nsh_system_controls::{SegmentedControlItem, segmented_control};

use super::rows::{card, row_button, setting};
use crate::{
    keybindings::{NavZone, current_focus_scope, focus_scope},
    ui::{
        button::{NavFocusable, Size, focus_ring},
        icons::{Icon, data_url, icon},
        layout::system_menu,
        motion,
        text::{Type, label},
        tokens::{self, Ink, grouped},
    },
};

/// Touch hit slop that expands a compact visual control of `height` to at least
/// [`room::touch_target`] vertically (and gives 4pt horizontal breathing room) on touch devices,
/// staying zero on pointer-driven desktops.
pub fn touch_hit_slop(height: f32) -> EdgeInsets {
    if is_desktop() {
        return EdgeInsets::all(px(0.0));
    }
    let reach_y = ((room::touch_target() - height) / 2.0).max(0.0);
    EdgeInsets { top: px(reach_y), right: px(4.0), bottom: px(reach_y), left: px(4.0) }
}

/// How far apart lines of wrapped controls are, which are pressed as far beyond their edges as
/// `slop` says: no line takes the presses meant for the next.
fn lines_apart(slop: EdgeInsets, least: f32) -> Points {
    px((slop.top.0 + slop.bottom.0).max(least))
}

/// Shared horizontal segmented track built on `nsh_base::tabs()`, using Icebow's `Segment` token,
/// hairline border, and `2pt` inner padding so nested `segment_tab` items, each `tab_height` high,
/// read concentrically.
pub fn segment_track(name: &'static str, tab_height: f32) -> TabsElement {
    tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(move || Some(crate::i18n::tr_or_literal(name)))
        .flex_row()
        .flex_wrap()
        .max_w(relative(1.0))
        .items_center()
        .gap_x(px(2.0))
        .gap_y(lines_apart(touch_hit_slop(tab_height), 2.0))
        .p(px(2.0))
        .rounded(px(8.0))
        .bg(crate::ui::paint::SEGMENT)
        .border(px(0.5))
        .border_color(|| theme().border.opacity(0.65))
}

/// One styled segment inside [`segment_track`], built on `nsh_base::tab()` with keyboard focus
/// ring, `SegmentActive` selected elevation, and full `44pt` mobile touch targets via `hit_slop`.
pub fn segment_tab(selected: impl Fn() -> bool + Copy + 'static, height: f32) -> TabElement {
    let min_w = if is_desktop() { 0.0 } else { room::touch_target() };
    let slop = touch_hit_slop(height);
    tab()
        .selected(selected)
        .flex_row()
        .items_center()
        .justify_center()
        .gap_1()
        .h(px(height))
        .min_w(px(min_w))
        .px_2()
        .rounded(px(6.0))
        .when(!is_desktop(), |t| t.hit_slop(slop))
        .text_color(crate::ui::paint::MUTED_FG)
        .transition_colors()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
        .focus_visible(focus_ring)
        .style_when(selected, |s| {
            s.bg(crate::ui::paint::SEGMENT_ACTIVE).text_color(crate::ui::paint::FOREGROUND).shadow_sm()
        })
}

/// Visual layout of a [`segmented`] control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentedStyle {
    /// Natural-width segments with text and optional icons.
    Standard,
    /// Compact text segments for dense headers such as the Command Palette search bar.
    Compact,
    /// Expands to fill available width, distributing extra space evenly across segments.
    Fill,
    /// Compact icon-only segments for docked toolbars, preserving accessible labels.
    Icons,
}

type StaticChoiceFn = Stored<Rc<dyn Fn() -> &'static str>>;
type OnStaticChoiceFn = Stored<Rc<dyn Fn(&'static str)>>;

pub fn segmented<S: IntoReactive<SharedString> + 'static>(
    name: &'static str,
    style: SegmentedStyle,
    ways: Vec<(&'static str, Option<Icon>, S)>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> AnyElement {
    segmented_named(move || crate::i18n::tr_or_literal(name), style, ways, chosen, on_choose)
}

pub fn segmented_named<S: IntoReactive<SharedString> + 'static>(
    name: impl IntoReactive<SharedString>,
    style: SegmentedStyle,
    ways: Vec<(&'static str, Option<Icon>, S)>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> AnyElement {
    let name = name.into_reactive();
    let ways: Vec<(&'static str, Option<Icon>, Reactive<SharedString>)> =
        ways.into_iter().map(|(key, glyph, says)| (key, glyph, says.into_reactive())).collect();
    let chosen: StaticChoiceFn = stored(Rc::new(chosen));
    let on_choose: OnStaticChoiceFn = stored(Rc::new(on_choose));
    match style {
        SegmentedStyle::Icons => segmented_icon_bar(name, ways, chosen, on_choose),
        SegmentedStyle::Standard => segmented_text_bar(name, ways, chosen, on_choose, false, false),
        SegmentedStyle::Compact => segmented_text_bar(name, ways, chosen, on_choose, false, true),
        SegmentedStyle::Fill => segmented_text_bar(name, ways, chosen, on_choose, true, false),
    }
}

fn segmented_icon_bar(
    name: Reactive<SharedString>,
    ways: Vec<(&'static str, Option<Icon>, Reactive<SharedString>)>,
    chosen: StaticChoiceFn,
    on_choose: OnStaticChoiceFn,
) -> AnyElement {
    let chosen = move || chosen.get()();
    let on_choose = move |key| on_choose.get()(key);
    let seg_h = if is_desktop() { 22.0 } else { room::control() - 6.0 };
    let way = move |(key, glyph, says): (&'static str, Option<Icon>, Reactive<SharedString>)| {
        let on = move || chosen() == key;
        tab()
            .selected(on)
            .accessibility_label(move || Some(says.get()))
            .on_press(move || on_choose(key))
            .flex_row()
            .items_center()
            .justify_center()
            .h(px(seg_h))
            .px_2()
            .rounded(crate::ui::paint::CORNER_SM)
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
            .active(|s| s.bg(|| tokens::ink(Ink::SegmentActive).opacity(0.6)))
            .focus_visible(focus_ring)
            .style_when(on, |s| {
                s.bg(|| tokens::ink(Ink::SegmentActive)).text_color(crate::ui::paint::FOREGROUND).shadow_sm()
            })
            .nav_focus_in_scope(2, 100, false, move || {
                on_choose(key);
                true
            })
            .child(glyph.map(|glyph| icon(glyph, 13.5)))
    };
    tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(move || Some(name.get()))
        .flex_row()
        .self_start()
        .flex_shrink_0()
        .gap_0p5()
        .p(px(2.0))
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(|| tokens::ink(Ink::Segment))
        .child(ways.into_iter().map(way).collect::<Vec<_>>())
        .into_element()
}

fn segmented_text_bar(
    name: Reactive<SharedString>,
    ways: Vec<(&'static str, Option<Icon>, Reactive<SharedString>)>,
    chosen: StaticChoiceFn,
    on_choose: OnStaticChoiceFn,
    fill: bool,
    compact: bool,
) -> AnyElement {
    let chosen = move || chosen.get()();
    let on_choose = move |key| on_choose.get()(key);
    if grouped() && os() == Os::Ios {
        let keys: Vec<&'static str> = ways.iter().map(|(key, ..)| *key).collect();
        let at = keys.clone();
        let labels: Vec<Reactive<SharedString>> = ways.into_iter().map(|(_, _, says)| says).collect();
        let items = move || labels.iter().map(|says| SegmentedControlItem::new(says.get())).collect::<Vec<_>>();
        let control = segmented_control()
            .max_w(relative(1.0))
            .items(items)
            .selected_index(move || at.iter().position(|key| *key == chosen()).unwrap_or_default() as u32)
            .on_change(move |index: &u32| keys.get(*index as usize).copied().into_iter().for_each(on_choose));
        return if fill { control.w_full().into_element() } else { control.into_element() };
    }
    let seg_h = if compact { if is_desktop() { 24.0 } else { 28.0 } } else { room::control() - 6.0 };
    let text_step = if compact { if is_desktop() { Type::Micro } else { Type::Meta } } else { Type::Step };
    let pad = if compact { 2.0 } else { 3.0 };
    let tab_hit_slop = (!is_desktop()).then(|| {
        let reach_y = ((room::touch_target() - seg_h) / 2.0).max(0.0);
        EdgeInsets { top: px(reach_y), right: px(0.0), bottom: px(reach_y), left: px(0.0) }
    });
    let tab_min_w = if !is_desktop() && !fill { room::touch_target() } else { 0.0 };
    let way = move |(key, glyph, says): (&'static str, Option<Icon>, Reactive<SharedString>)| {
        let on = move || chosen() == key;
        tab()
            .selected(on)
            .on_press(move || on_choose(key))
            .flex_row()
            .min_w(px(tab_min_w))
            .flex_shrink(1.0)
            .when(fill, |t| t.flex_grow(1.0))
            .items_center()
            .justify_center()
            .gap_1p5()
            .h(px(seg_h))
            .when(compact && is_desktop(), |t| t.px_2())
            .when(compact && !is_desktop(), |t| t.px_3())
            .when(!compact, |t| t.px_2p5())
            .rounded(crate::ui::paint::CORNER_SM)
            .when(tab_hit_slop.is_some(), |t| t.hit_slop(tab_hit_slop.unwrap()))
            .text_color(crate::ui::paint::MUTED_FG)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
            .active(|s| s.bg(|| tokens::ink(Ink::SegmentActive).opacity(0.6)))
            .focus_visible(focus_ring)
            .style_when(on, |s| {
                s.bg(|| tokens::ink(Ink::SegmentActive)).text_color(crate::ui::paint::FOREGROUND).shadow_sm()
            })
            .nav_focus_in_scope(2, 100, false, move || {
                on_choose(key);
                true
            })
            .child(glyph.map(|glyph| view().flex_shrink_0().child(icon(glyph, if compact { 12.5 } else { 14.0 }))))
            .child(
                label(says, text_step)
                    .font_weight(FontWeight::MEDIUM)
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0)),
            )
    };
    tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(move || Some(name.get()))
        .flex_row()
        // Out of room, the segments take another line and keep their names whole. A header's row
        // has one line, where names give way instead.
        .when(!fill && !compact, |t| t.flex_wrap())
        .max_w(relative(1.0))
        .when(tab_hit_slop.is_none(), |t| t.overflow_hidden())
        .when(!fill, |t| t.self_start())
        .when(fill, |t| t.self_stretch())
        .gap_x_0p5()
        .gap_y(tab_hit_slop.map_or(px(2.0), |slop| lines_apart(slop, 2.0)))
        .p(px(pad))
        .rounded(crate::ui::paint::CORNER_MD)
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
    let wide = computed(move || all().len() > if room::compact() { 3 } else { 4 });
    let control = dynamic(move || {
        if wide.get() {
            let picker =
                pick(PickStyle::Standard, move || crate::i18n::tr_or_literal(name), all, chosen, || false, on_choose);
            return card(setting(move || crate::i18n::tr_or_literal(name), "", picker, false)).into_element();
        }
        if grouped() && os() == Os::Ios {
            let items = move || all().into_iter().map(|one| SegmentedControlItem::new(one.name)).collect::<Vec<_>>();
            let index = move || all().iter().position(|one| one.key == chosen()).unwrap_or_default() as u32;
            return segmented_control()
                .w_full()
                .max_w(relative(1.0))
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
        let seg_h = room::control() - 6.0;
        let tab_hit_slop = (!is_desktop()).then(|| {
            let reach_y = ((room::touch_target() - seg_h) / 2.0).max(0.0);
            EdgeInsets { top: px(reach_y), right: px(0.0), bottom: px(reach_y), left: px(0.0) }
        });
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
                .h(px(seg_h))
                .px_3()
                .rounded(crate::ui::paint::CORNER_SM)
                .when(tab_hit_slop.is_some(), |t| t.hit_slop(tab_hit_slop.unwrap()))
                .text_color(crate::ui::paint::MUTED_FG)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
                .active(move |s| s.scale(scale))
                .focus_visible(focus_ring)
                .style_when(on, |s| s.bg(crate::ui::paint::CARD).text_color(crate::ui::paint::FOREGROUND).shadow_sm())
                .nav_focus_in_scope(2, 50, false, move || {
                    on_choose(&key.get());
                    true
                })
                .child(view().flex_shrink_0().child(icon(glyph, 14.0)))
                .child(
                    label(move || one.with(|one| one.name.clone()), Type::Step)
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0)),
                )
        };
        tabs()
            .orientation(Some(Axis::Horizontal))
            .accessibility_label(move || Some(crate::i18n::tr_or_literal(name)))
            .flex_row()
            .self_start()
            .max_w(relative(1.0))
            .gap_0p5()
            .p(px(3.0))
            .rounded(crate::ui::paint::CORNER_MD)
            .bg(crate::ui::paint::MUTED)
            .child(each(all, |one: &Pick| one.key.clone(), item))
            .into_element()
    });
    if grouped() { view().mt_2().mb_4().child(control) } else { view().mb_5().child(control) }
}

/// A slider from 5 to 100 in steps of 5, named `name`: `on_choose` hears each step as it is passed.
pub fn share_slider(
    name: impl IntoReactive<SharedString>,
    shown: impl Fn() -> u8 + Copy + 'static,
    on_choose: impl Fn(u8) + Copy + 'static,
) -> impl IntoElement {
    let name = name.into_reactive();
    nsh_base::slider()
        .value(move || Some(SliderValue::Single(f64::from(shown()))))
        .min(5.0)
        .max(100.0)
        .step(5.0)
        .accessibility_label(move || Some(name.get()))
        .on_change(move |value: &SliderValue| on_choose(value.end().round().clamp(5.0, 100.0) as u8))
        .track_style(|s| s.h(px(20.0)).justify_center())
        .indicator_style(|s| s.h(px(4.0)).w_full().rounded_full().bg(crate::ui::paint::BORDER))
        .range_style(|s| s.rounded_full().bg(crate::ui::paint::PRIMARY))
        .thumb_style(|s| {
            s.size(px(16.0))
                .rounded_full()
                .bg(crate::ui::paint::CARD)
                .border_2()
                .border_color(crate::ui::paint::PRIMARY)
                .shadow_xs()
        })
}

const SWATCH: f32 = 52.0;
const ICON_CORNER: f32 = 0.2237;
const RING_GAP: f32 = 3.0;
const RING: f32 = 2.0;
const RINGED: f32 = SWATCH + 2.0 * (RING_GAP + RING);

/// One width for every swatch, whatever its name, so wrapped rows stay in columns: three fit beside
/// each other on the narrowest phone, and a longest word fits at every text size. In a wide font
/// the person chose, a word that doesn't fit makes its own swatch wider.
fn swatch_column() -> f32 {
    72.0 * font_scale().max(1.0)
}

pub fn swatches<S: IntoReactive<SharedString> + 'static>(
    name: &'static str,
    icons: Vec<(&'static str, S, String)>,
    chosen: impl Fn() -> &'static str + Copy + 'static,
    on_choose: impl Fn(&'static str) + Copy + 'static,
) -> impl IntoElement {
    let swatch = move |(key, says, markup): (&'static str, S, String)| {
        let says = says.into_reactive();
        let says_spoken = says.clone();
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
                    s.border_color(crate::ui::paint::LIVE)
                } else {
                    s.border_color(|| theme().border.opacity(0.0))
                }
            })
            .child(
                view().relative().child(mark(&markup, SWATCH)).child(
                    view()
                        .absolute()
                        .left_0()
                        .top_0()
                        .size(px(SWATCH))
                        .rounded(px(SWATCH * ICON_CORNER))
                        .border(px(1.0))
                        .border_color(crate::ui::paint::BORDER),
                ),
            );
        let spoken = move || {
            let label_text = says_spoken.get();
            Some(if on.get() {
                crate::i18n::tr_args("app.settings_general.name_chosen", &[("name", &label_text)])
            } else {
                label_text
            })
        };
        nsh_base::button()
            .min_w(auto())
            .style_with(|s| s.basis(px(swatch_column())))
            // From the start of its column, which is where the heading above starts. A name is in
            // the middle under its picture until it is wider, and then goes on past it.
            .items_start()
            .gap_1()
            .rounded(crate::ui::paint::CORNER_LG)
            .focus_visible(focus_ring)
            .accessibility_label(spoken)
            .on_press(move || on_choose(key))
            .nav_focus_in_scope(2, 100, false, move || {
                on_choose(key);
                true
            })
            .child(ring)
            .child(
                label(says, Type::Step)
                    .min_w(px(RINGED))
                    .max_w(relative(1.0))
                    .text_center()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(crate::ui::paint::MUTED_FG)
                    .style_when(move || on.get(), |s| s.text_color(crate::ui::paint::FOREGROUND)),
            )
    };
    view()
        .accessible(true)
        .label(move || crate::i18n::tr_or_literal(name))
        .flex_row()
        .flex_wrap()
        .gap_x_2()
        .gap_y_3()
        .child(icons.into_iter().map(swatch).collect::<Vec<_>>())
}

fn mark(markup: &str, side: f32) -> View {
    view()
        .size(px(side))
        .flex_shrink_0()
        .rounded(px(side * ICON_CORNER))
        .overflow_hidden()
        .child(svg(data_url(markup)).size(px(side)))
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
                if on.get() { s.border_color(crate::ui::paint::LIVE) } else { s.border_color(crate::ui::paint::BORDER) }
            })
            .child(
                view()
                    .size(px(8.0))
                    .rounded_full()
                    .bg(crate::ui::paint::LIVE)
                    .style_when(move || !on.get(), |s| s.opacity(0.0)),
            );
        let glyph = way.with_untracked(|way| way.glyph).map(|glyph| view().flex_shrink_0().child(icon(glyph, 16.0)));
        let name = view().flex_row().items_center().gap_1p5().child(glyph).child(
            label(move || way.with(|way| way.name.clone()), Type::Body)
                .flex_1()
                .min_w(px(0.0))
                .font_weight(FontWeight::MEDIUM),
        );
        let words = view().flex_1().min_w(px(0.0)).gap_0p5().child(name).child(when(
            move || way.with(|way| !way.about.is_empty()),
            move || {
                label(move || way.with(|way| way.about.clone()), Type::Step)
                    .text_pretty()
                    .text_color(crate::ui::paint::MUTED_FG)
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
                    .text_color(crate::ui::paint::MUTED_FG)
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
                let key_remote = key.clone();
                view().flex_shrink_0().pr(px(10.0)).child(
                    row_button(move || way.with(|way| way.act.clone()), false)
                        .on_press(move || on_act(&key))
                        .nav_focus_in_trap(2, 200, false, move || {
                            on_act(&key_remote);
                            true
                        }),
                )
            },
        );
        let key_remote = key.clone();
        let row = nsh_base::button()
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .gap_3()
            .px_2p5()
            .py_2()
            .rounded(crate::ui::paint::CORNER_MD)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
            .focus_visible(focus_ring)
            .disabled(move || way.with(|way| !way.open))
            .disabled_style(|s| s.opacity(0.55))
            .accessibility_label(spoken)
            .on_press(move || on_choose(&key))
            .nav_focus_in_trap_when(
                2,
                100,
                false,
                move || way.with(|way| way.open),
                move || {
                    on_choose(&key_remote);
                    true
                },
            )
            .child(mark)
            .child(words)
            .child(says);
        view().flex_row().items_center().gap_2().mx(px(-10.0)).child(row).child(act)
    };
    view().accessible(true).label(move || crate::i18n::tr_or_literal(name)).gap_0p5().child(each(
        all,
        |way: &Way| way.key.clone(),
        way,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub key: SharedString,
    pub name: SharedString,
    pub about: SharedString,
}

/// How tall a list of choices grows before it scrolls.
pub(super) const PICK_LIST: f32 = 360.0;

/// Visual layout and popover placement of a [`pick`] control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickStyle {
    /// Standard bordered trigger opening downward (system menu when grouped).
    Standard,
    /// Borderless soft-tinted compact trigger for Stage sub-toolbars (system menu when grouped).
    Quiet,
    /// Compact [`Size::Sm`] trigger opening upward from a bottom bar (system menu on mobile/tablet).
    Compact,
}

type OnPickFn = Stored<Rc<dyn Fn(&SharedString)>>;

struct PickInput {
    name: Stored<Rc<dyn Fn() -> SharedString>>,
    all: Stored<Rc<dyn Fn() -> Vec<Pick>>>,
    chosen: Stored<Rc<dyn Fn() -> SharedString>>,
    disabled: Stored<Rc<dyn Fn() -> bool>>,
    on_pick: OnPickFn,
}

pub fn pick(
    style: PickStyle,
    name: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<Pick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    pick_inner(
        style,
        PickInput {
            name: stored(Rc::new(name)),
            all: stored(Rc::new(all)),
            chosen: stored(Rc::new(chosen)),
            disabled: stored(Rc::new(disabled)),
            on_pick: stored(Rc::new(on_pick)),
        },
    )
}

fn pick_inner(style: PickStyle, input: PickInput) -> AnyElement {
    let PickInput { name, all, chosen, disabled, on_pick } = input;
    let name = move || name.get()();
    let all = move || all.get()();
    let chosen = move || chosen.get()();
    let disabled = move || disabled.get()();
    let on_pick = move |key: &SharedString| on_pick.get()(key);
    let says = move || all().into_iter().find(|one| one.key == chosen()).map_or_else(chosen, |one| one.name);
    let spoken = move || SharedString::from(format!("{}: {}", name(), says()));
    let listed = signal(false);
    let items = move || pick_items(&all(), &chosen());
    let choose = move |key: &str| {
        if !disabled() {
            on_pick(&SharedString::from(key.to_owned()));
        }
    };
    if matches!(style, PickStyle::Standard | PickStyle::Quiet) && grouped() {
        // The value at the row's end, as the system's pop-up buttons show it.
        let trigger = view()
            .flex_row()
            .items_center()
            .gap_1()
            .min_h(px(32.0))
            .max_w(px(190.0))
            .min_w(px(0.0))
            .text_color(crate::ui::paint::MUTED_FG)
            .child(
                label(says, Type::Body)
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .child(view().flex_shrink_0().child(icon(Icon::ChevronDown, 14.0)));
        return system_menu(spoken, items, choose, trigger)
            .disabled(disabled)
            .disabled_style(|s| s.opacity(0.5))
            .into_element();
    }
    let trigger = pick_trigger(style, says, spoken, listed, disabled);
    if style == PickStyle::Compact && !is_desktop() {
        return system_menu(spoken, items, choose, trigger)
            .disabled(disabled)
            .disabled_style(|s| s.opacity(0.5))
            .into_element();
    }
    pick_popover(style, trigger, listed, name, all, chosen, disabled, on_pick)
}

fn pick_trigger(
    style: PickStyle,
    says: impl Fn() -> SharedString + Copy + 'static,
    spoken: impl Fn() -> SharedString + Copy + 'static,
    listed: Signal<bool>,
    disabled: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    if style == PickStyle::Compact {
        let scale = motion::press_scale(false);
        let trigger = nsh_base::button()
            .h(px(Size::Sm.height()))
            .max_w(px(220.0))
            .min_w(px(0.0))
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .gap_1p5()
            .pl_2p5()
            .pr_2()
            .rounded(crate::ui::paint::CORNER_MD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::CARD)
            .text_color(crate::ui::paint::FOREGROUND)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale))
            .focus_visible(focus_ring)
            .disabled(disabled)
            .disabled_style(|s| s.opacity(0.5))
            .selected(move || listed.get())
            .style_when(move || listed.get(), |s| s.bg(crate::ui::paint::MUTED))
            .accessibility_label(move || Some(spoken()))
            .child(label(says, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
            .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronDown, 14.0)));
        return if is_desktop() { trigger } else { trigger.min_w(px(room::touch_target())) };
    }
    let quiet = style == PickStyle::Quiet;
    let trigger_h = if quiet { if is_desktop() { 26.0 } else { 30.0 } } else { room::control() };
    nsh_base::button()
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
                    .rounded(crate::ui::paint::CORNER_MD)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
            },
        )
        .style_when(
            move || quiet,
            |s| s.pl_2().pr_1p5().rounded(crate::ui::paint::CORNER_SM).bg(|| theme().muted.opacity(0.6)),
        )
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(|s| s.bg(crate::ui::paint::BORDER))
        .focus_visible(focus_ring)
        .disabled(disabled)
        .disabled_style(|s| s.opacity(0.5))
        .selected(move || listed.get())
        .style_when(move || listed.get(), |s| s.bg(crate::ui::paint::MUTED))
        .accessibility_label(move || Some(spoken()))
        .child(
            // Where the trigger is held wider than a short name, the chevron is still at its end.
            label(says, if quiet { Type::Meta } else { Type::Step })
                .style_when(move || quiet, |s| s.font_weight(FontWeight::MEDIUM))
                .number_of_lines(1)
                .flex_grow(1.0)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronDown, 13.0)))
}

#[allow(clippy::too_many_arguments)]
fn pick_popover(
    style: PickStyle,
    trigger: ButtonElement,
    listed: Signal<bool>,
    name: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<Pick> + Copy + 'static,
    chosen: impl Fn() -> SharedString + Copy + 'static,
    disabled: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    let (placement, align, min_width) = if style == PickStyle::Compact {
        (Placement::Top, Align::Start, 220.0)
    } else {
        (Placement::Bottom, Align::End, 240.0)
    };
    let trigger_w = signal(0.0_f32);
    let zone = current_focus_scope().map_or(NavZone::Session, |scope| scope.zone);
    let trigger = trigger
        .on_layout(move |bounds: &Bounds<Points>| {
            let w = bounds.size.width.0;
            if (trigger_w.get_untracked() - w).abs() > 0.5 {
                trigger_w.set(w);
            }
        })
        .nav_focus_in_scope_when(
            2,
            100,
            false,
            move || !disabled(),
            move || {
                listed.update(|now| *now = !*now && !disabled());
                true
            },
        );
    let rows = move || {
        focus_scope(
            zone,
            move || listed.get(),
            true,
            Some(Rc::new(move || {
                listed.set(false);
                true
            })),
            move || {
                let keyed = move || all().into_iter().enumerate().collect::<Vec<_>>();
                let row = move |entry: ReadSignal<(usize, Pick)>, _| {
                    let (idx, key) = entry.with_untracked(|(idx, one)| (*idx, one.key.clone()));
                    let item_name = move || entry.with(|(_, one)| one.name.clone());
                    let about = computed(move || entry.with(|(_, one)| one.about.clone()));
                    let is_chosen = computed({
                        let key = key.clone();
                        move || chosen() == key
                    });
                    let spoken_item = move || SharedString::from(format!("{}: {}", name(), item_name()));
                    let select_it = {
                        let key = key.clone();
                        move || {
                            if !disabled() {
                                on_pick(&key);
                            }
                            listed.set(false);
                        }
                    };
                    let select_nav = select_it.clone();
                    let words = view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(label(item_name, Type::Step).font_weight(FontWeight::MEDIUM))
                        .child(when(
                            move || !about.get().is_empty(),
                            move || {
                                label(move || about.get(), Type::Micro)
                                    .text_pretty()
                                    .text_color(crate::ui::paint::MUTED_FG)
                            },
                        ));
                    nsh_base::button()
                        .role(AccessibilityRole::Option)
                        .selected(move || is_chosen.get())
                        .accessibility_label(move || Some(spoken_item()))
                        .on_press(select_it)
                        .nav_focus_in_trap(idx.min(250) as u8, 10, is_chosen.get_untracked(), move || {
                            select_nav();
                            true
                        })
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .py_1p5()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .transition_all()
                        .duration(motion::INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(crate::ui::paint::MUTED))
                        .active(|s| s.bg(crate::ui::paint::BORDER))
                        .focus_visible(focus_ring)
                        .style_when(move || is_chosen.get(), |s| s.bg(|| theme().accent.opacity(0.6)))
                        .child(words)
                        .child(
                            view()
                                .size(px(16.0))
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::LIVE)
                                .style_when(move || !is_chosen.get(), |s| s.opacity(0.0))
                                .child(icon(Icon::Check, 16.0)),
                        )
                };
                scroll().max_h(px(PICK_LIST - 12.0)).child(
                    view().role(AccessibilityRole::Listbox).label(name).gap_0p5().child(each(
                        keyed,
                        |(_, one): &(usize, Pick)| one.key.clone(),
                        row,
                    )),
                )
            },
        )
    };
    let pop = popover()
        .open(move || Some(listed.get()))
        .on_open_change(move |event: &PopoverEvent| {
            if let PopoverEvent::OpenChange(open, _) = event {
                listed.set(*open && !disabled());
            }
        })
        .placement(placement)
        .align(align)
        .offset(px(6.0))
        .margin(px(room::MARGIN))
        .trigger(trigger)
        .child(
            view()
                .style_with(move |s| s.min_w(px(room::floating(min_width).max(trigger_w.get()))))
                .max_h(px(PICK_LIST))
                .p_1p5()
                .rounded(crate::ui::paint::CORNER_LG)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .bg(crate::ui::paint::POPOVER)
                .text_color(crate::ui::paint::POPOVER_FG)
                .shadow_lg()
                .child(rows()),
        );
    motion::animate_popover(pop, placement, align).into_element()
}

/// The choices as the system's menu shows them, one of them checked.
pub(super) fn pick_items(all: &[Pick], chosen: &str) -> Vec<MenuButtonItem> {
    let one = |one: &Pick| MenuButtonItem::new(one.key.clone(), one.name.clone()).checked(one.key == chosen);
    vec![MenuButtonItem::section("", all.iter().map(one)).single_selection(true)]
}
