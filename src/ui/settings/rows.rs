//! Core Settings layout primitives: cards, rules, group headings, setting rows, notes,
//! toggles, status pills, action buttons, and OS allowance rows.

use nsh_base::{ButtonElement, switch, theme};
use nsh_core::{element::IntoChild, prelude::*};

use crate::ui::{
    button::{NavFocusable, Size, Variant, button, focus_ring, glyph_tile, mobile_hit_slop},
    icons::{Icon, icon},
    motion,
    text::{STRONG, Type, label},
    tokens::{self, Corner, Ink, grouped},
};

/// The card a group of settings is in: the system's grouped card on a phone or a tablet, and a
/// subtle bordered card on a computer so every group reads as one cohesive unit.
pub(super) fn card<M>(rows: impl IntoChild<M>) -> View {
    let rows = view().child(rows);
    if grouped() {
        rows.w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .px_4()
            .py_1p5()
            .rounded(|| tokens::corner(Corner::Large))
            .bg(tokens::grouped_card)
    } else {
        rows.w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .px_4()
            .py_0p5()
            .rounded(|| tokens::corner(Corner::Large))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
    }
}

/// What a group holds other than rows of settings, with room around it in a computer's card: the
/// system's cards on a phone or a tablet have their own.
pub fn spaced<M>(content: impl IntoChild<M>) -> View {
    let room = view().child(content);
    if grouped() { room } else { room.py_2p5() }
}

/// The line between two rows of a card.
pub fn rule() -> View {
    if grouped() {
        return view().h(px(0.5)).bg(|| theme().border);
    }
    view().h(px(1.0)).bg(|| theme().border)
}

/// An inset hairline rule aligned to the text column after a leading 30pt icon tile.
pub fn rule_inset() -> View {
    view().pl(px(40.0)).child(rule())
}

pub fn group_of<M>(name: impl IntoReactive<SharedString>, rows: impl IntoChild<M>) -> View {
    if grouped() {
        let name = label(name, Type::Meta).px_4().text_color(|| theme().muted_foreground);
        return view().mt_6().gap_1p5().child(name).child(card(rows));
    }
    let name = label(name, Type::Body).font_weight(STRONG).px_1();
    view().mb_6().gap_2().child(name).child(card(rows))
}

/// Like [`group_of`], with an optional quiet footnote tucked directly beneath the card.
pub fn group_of_with_footnote<M, F>(
    name: impl IntoReactive<SharedString>,
    rows: impl IntoChild<M>,
    footnote: impl IntoChild<F>,
) -> View {
    if grouped() {
        let name = label(name, Type::Meta).px_4().text_color(|| theme().muted_foreground);
        return view().mt_6().gap_1p5().child(name).child(card(rows)).child(footnote);
    }
    let name = label(name, Type::Body).font_weight(STRONG).px_1();
    view().mb_6().gap_2().child(name).child(card(rows)).child(footnote)
}

/// Quiet explanatory footnote aligned with a settings group's heading.
pub fn group_footnote(says: impl IntoReactive<SharedString>) -> View {
    let text = label(says, Type::Micro).text_pretty().text_color(|| theme().muted_foreground);
    if grouped() { view().px_4().child(text) } else { view().px_1().child(text) }
}

/// A row of Settings: `name` and `about` beside `control`, or stacked above `control` when
/// `stacked` is `true` so multi-button or wide-button controls never crowd the explanatory note.
pub fn setting<C>(
    name: impl IntoReactive<SharedString>,
    about: impl IntoReactive<SharedString>,
    control: impl IntoChild<C>,
    stacked: bool,
) -> View {
    if stacked {
        let words = if grouped() {
            view().gap_1().child(label(name, Type::Body)).child(described(about))
        } else {
            view().gap_0p5().child(label(name, Type::Body).font_weight(FontWeight::MEDIUM)).child(described(about))
        };
        return if grouped() {
            view().py_2().gap_3().child(words).child(control)
        } else {
            view().py_3().gap_3().child(words).child(control)
        };
    }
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

fn described(about: impl IntoReactive<SharedString>) -> impl IntoElement {
    let about = about.into_reactive();
    let said = about.clone();
    when(move || !said.get().is_empty(), move || note(about.clone()))
}

pub fn note(says: impl IntoReactive<SharedString>) -> Text {
    label(says, Type::Step).text_pretty().text_color(|| theme().muted_foreground)
}

/// An inline toggle switch styled with Icebow's semantic tokens.
pub fn toggle(
    name: impl Into<SharedString>,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    let name: SharedString = name.into();
    let track = move || if checked() { tokens::ink(Ink::Live) } else { theme().muted_foreground.opacity(0.72) };
    let thumb = if is_desktop() { 16.0 } else { 22.0 };
    let travel = 18.0;
    let hit = if is_desktop() {
        EdgeInsets::all(px(0.0))
    } else {
        crate::ui::button::mobile_hit_slop(thumb + 4.0, tokens::touch_target())
    };
    switch()
        .hit_slop(hit)
        .checked(checked)
        .on_change(move |value: &bool| on_change(*value))
        .nav_focus_ring_in_scope_when(
            2,
            100,
            false,
            || true,
            move || {
                let next = !untracked(checked);
                on_change(next);
                true
            },
        )
        .accessibility_label(move || Some(name.clone()))
        .rounded_full()
        .focus_visible(focus_ring)
        .track_style(move |s| {
            s.w(px(thumb + travel + 4.0)).h(px(thumb + 4.0)).p(px(2.0)).rounded_full().bg(track).transition_colors()
        })
        .thumb_style(move |s| {
            s.w(px(thumb))
                .h(px(thumb))
                .rounded_full()
                .bg(move || if checked() { theme().primary_foreground } else { theme().card })
                .shadow_sm()
                .translate_x(move || if checked() { px(travel) } else { px(0.0) })
                .transition_transform()
        })
}

/// A compact live status line tucked inside a setting row's description column.
fn inline_status(live: impl Fn() -> bool + Copy + 'static, says: impl IntoReactive<SharedString>) -> View {
    view()
        .pt_0p5()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(
            view()
                .w(px(7.0))
                .h(px(7.0))
                .rounded_full()
                .flex_shrink_0()
                .bg(move || if live() { tokens::ink(Ink::Live) } else { theme().border }),
        )
        .child(label(says, Type::Meta).flex_1().min_w(px(0.0)).text_pretty().text_color(|| theme().muted_foreground))
}

/// A setting row whose description column also carries an inline live status indicator, keeping
/// state directly bound to its control without adding a separate ruled row.
pub fn setting_with_status<C>(
    name: impl IntoReactive<SharedString>,
    about: impl IntoReactive<SharedString>,
    live: impl Fn() -> bool + Copy + 'static,
    status: impl IntoReactive<SharedString>,
    control: impl IntoChild<C>,
    stacked: bool,
) -> View {
    let status_line = inline_status(live, status);
    if stacked {
        let words = if grouped() {
            view().gap_1().child(label(name, Type::Body)).child(described(about)).child(status_line)
        } else {
            view()
                .gap_0p5()
                .child(label(name, Type::Body).font_weight(FontWeight::MEDIUM))
                .child(described(about))
                .child(status_line)
        };
        return if grouped() {
            view().py_2().gap_3().child(words).child(control)
        } else {
            view().py_3().gap_3().child(words).child(control)
        };
    }
    if grouped() {
        let named = view()
            .flex_row()
            .items_center()
            .gap_3()
            .child(label(name, Type::Body).flex_1().min_w(px(0.0)))
            .child(view().flex_shrink_0().child(control));
        return view().py_2().gap_1().child(named).child(described(about)).child(status_line);
    }
    let words = view()
        .flex_1()
        .min_w(px(0.0))
        .gap_0p5()
        .child(label(name, Type::Body).font_weight(FontWeight::MEDIUM))
        .child(described(about))
        .child(status_line);
    if tokens::compact() {
        view().py_3().gap_2().child(words).child(view().child(control))
    } else {
        view().py_3().flex_row().items_center().gap_6().child(words).child(view().flex_shrink_0().child(control))
    }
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
        .child(label(says, Type::Step).flex_1().min_w(px(0.0)).text_pretty().text_color(|| theme().muted_foreground))
}

/// A word or two marking a row: the agent new sessions start with, words the person changed,
/// or a muted tag (`quiet = true`) when disabled.
pub(in crate::ui) fn pill(says: &'static str, quiet: bool) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.0))
        .rounded_full()
        .bg(move || if quiet { theme().muted } else { tokens::ink(Ink::LiveWash) })
        .text_color(move || if quiet { theme().muted_foreground } else { tokens::ink(Ink::Live) })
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
                    let key_remote = key.clone();
                    let spoken = SharedString::from(format!("{} {called}", act.trim_end_matches('\u{2026}')));
                    row_button(act, false)
                        .accessibility_label(move || Some(spoken.clone()))
                        .on_press(move || on_act(&key))
                        .nav_focus_in_scope(2, 200, false, move || {
                            on_act(&key_remote);
                            true
                        })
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
            .child(setting(move || words().0, move || words().1, end, false))
            .child(how)
    };
    view().accessible(true).label(name).child(each(all, |one: &Allowance| one.key.clone(), row))
}

fn quiet_word(says: &'static str) -> Text {
    label(says, Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground)
}

pub(super) fn named_row<E>(
    lead: impl IntoElement,
    name: impl IntoReactive<SharedString>,
    under: impl IntoElement,
    end: impl IntoChild<E>,
) -> View {
    let named = view()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1))
        .child(under);
    view()
        .flex_row()
        .items_center()
        .gap_2p5()
        .py_1p5()
        .child(lead)
        .child(named)
        .child(view().flex_shrink_0().child(end))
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

pub fn row_button(says: impl IntoReactive<SharedString>, danger: bool) -> ButtonElement {
    let variant = if danger { Variant::Danger } else { Variant::Default };
    button(variant, Size::Sm, says)
}

/// A compact settings-row toggle button (such as `Edit` / `Done`) that stays on the standard
/// `Size::Sm` geometry and visibly marks its active/expanded state.
pub fn row_toggle_button(
    says: impl IntoReactive<SharedString>,
    active: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    button(Variant::Default, Size::Sm, says)
        .selected(active)
        .style_when(active, |s| s.bg(|| theme().muted).border_color(|| theme().ring))
}

/// Visual tone for the status dot inside [`card_status_header`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusPillTone {
    Live,
    Muted,
    Error,
}

/// Compact single-band header inside a Settings card: title and optional status pill on the
/// leading side, compact controls on the trailing side, and an optional quiet description below.
pub fn card_status_header<C>(
    title: impl IntoReactive<SharedString>,
    subtitle: impl IntoReactive<SharedString>,
    pill: impl Fn() -> Option<(StatusPillTone, SharedString)> + Copy + 'static,
    controls: impl IntoChild<C>,
) -> View {
    let badge = dynamic(move || {
        let (tone, text) = pill()?;
        Some(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_2()
                .py(px(2.0))
                .rounded_full()
                .bg(|| theme().muted)
                .flex_shrink_0()
                .child(view().size(px(6.0)).rounded_full().flex_shrink_0().bg(move || match tone {
                    StatusPillTone::Live => tokens::ink(Ink::Success),
                    StatusPillTone::Error => theme().destructive,
                    StatusPillTone::Muted => theme().border,
                }))
                .child(
                    label(text, Type::Micro)
                        .font_weight(FontWeight::MEDIUM)
                        .tabular_nums()
                        .number_of_lines(1)
                        .text_color(move || match tone {
                            StatusPillTone::Error => theme().destructive,
                            StatusPillTone::Live | StatusPillTone::Muted => theme().muted_foreground,
                        }),
                ),
        )
    });
    let heading = if grouped() {
        label(title, Type::Body).font_weight(STRONG).number_of_lines(1)
    } else {
        label(title, Type::Body).font_weight(FontWeight::MEDIUM).number_of_lines(1)
    };
    let top = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(view().flex_row().items_center().gap_2().flex_1().min_w(px(0.0)).child(heading).child(badge))
        .child(view().flex_shrink_0().child(controls));
    let pad = if grouped() { view().py_2().gap_1() } else { view().py_2p5().gap_1() };
    pad.child(top).child(described(subtitle))
}

/// Square icon button matching `Size::Sm` row-button height (`32pt` on touch with 44pt hit-slop,
/// `30pt` on desktop) for compact Settings card actions (such as `+`, Bell alerts, or Options).
pub fn row_icon_button(
    glyph: impl Fn() -> Icon + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    let side = if is_desktop() { 30.0 } else { 32.0 };
    let scale = motion::press_scale(true);
    let btn = nsh_base::button()
        .size(px(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(|| tokens::corner(Corner::Medium))
        .border_1()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_visible(focus_ring)
        .disabled_style(|s| s.opacity(0.5))
        .selected(active)
        .style_when(active, |s| {
            s.bg(|| tokens::ink(Ink::LiveWash))
                .border_color(|| tokens::ink(Ink::LiveWash))
                .text_color(|| theme().foreground)
        })
        .style_when(
            move || !active(),
            |s| {
                s.bg(|| if grouped() { theme().card } else { theme().background })
                    .border_color(|| theme().border)
                    .text_color(|| theme().muted_foreground)
            },
        )
        .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
        .active(move |s| s.bg(|| theme().border).scale(scale))
        .accessibility_label(move || Some(spoken()))
        .child(dynamic(move || icon(glyph(), 14.0)));
    if is_desktop() { btn } else { btn.hit_slop(mobile_hit_slop(side, tokens::touch_target())) }
}
