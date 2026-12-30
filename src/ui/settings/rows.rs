//! Core Settings layout primitives: cards, rules, group headings, setting rows, notes,
//! toggles, status pills, action buttons, and OS allowance rows.

use crate::ui::room;
use std::rc::Rc;

use crate::i18n::Tr;
use nsh_base::{ButtonElement, switch, theme};
use nsh_core::{element::IntoChild, prelude::*};

use crate::ui::{
    button::{
        NavFocusable, Size, Variant, button, focus_ring, glyph_tile, hint_on, icon_text_button_of, mobile_hit_slop,
    },
    icons::{Icon, icon, icon_of},
    motion,
    text::{STRONG, Type, label},
    tokens::{self, Ink, grouped},
};

type BoolFn = Stored<Rc<dyn Fn() -> bool>>;
type ActFn = Stored<Rc<dyn Fn(&SharedString)>>;
type StatusPillFn = Stored<Rc<dyn Fn() -> Option<(StatusPillTone, SharedString)>>>;

/// The card a group of settings is in: the system's grouped card on a phone or a tablet, and a
/// subtle bordered card on a computer so every group reads as one cohesive unit.
pub(super) fn card<M>(rows: impl IntoChild<M>) -> View {
    card_inner(view().child(rows))
}

fn card_inner(rows: View) -> View {
    if grouped() {
        rows.w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .px_4()
            .py_1p5()
            .rounded(crate::ui::paint::CORNER_LG)
            .bg(tokens::grouped_card)
    } else {
        rows.w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .px_4()
            .py_0p5()
            .rounded(crate::ui::paint::CORNER_LG)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .bg(crate::ui::paint::CARD)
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
        return view().h(px(0.5)).bg(crate::ui::paint::BORDER);
    }
    view().h(px(1.0)).bg(crate::ui::paint::BORDER)
}

/// An inset hairline rule aligned to the text column after a leading 30pt icon tile.
pub fn rule_inset() -> View {
    view().pl(px(40.0)).child(rule())
}

pub fn group_of<M>(name: impl IntoReactive<SharedString>, rows: impl IntoChild<M>) -> View {
    group_of_inner(name.into_reactive(), view().child(rows))
}

fn group_of_inner(name: Reactive<SharedString>, rows: View) -> View {
    if grouped() {
        let name = label(name, Type::Meta).px_4().text_color(crate::ui::paint::MUTED_FG);
        return view().mt_6().gap_1p5().child(name).child(card_inner(rows));
    }
    let name = label(name, Type::Body).font_weight(STRONG).px_1();
    view().mb_6().gap_2().child(name).child(card_inner(rows))
}

/// Like [`group_of`], with an optional trailing action aligned opposite the section heading.
pub fn group_of_with_action<M, A>(
    name: impl IntoReactive<SharedString>,
    action: impl IntoChild<A>,
    rows: impl IntoChild<M>,
) -> View {
    group_of_action_inner(name.into_reactive(), view().flex_shrink_0().child(action), view().child(rows))
}

fn group_of_action_inner(name: Reactive<SharedString>, action: View, rows: View) -> View {
    if grouped() {
        let header = view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_4()
            .child(label(name, Type::Meta).flex_1().min_w(px(0.0)).text_color(crate::ui::paint::MUTED_FG))
            .child(action);
        return view().mt_6().gap_1p5().child(header).child(card_inner(rows));
    }
    let header = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_1()
        .child(label(name, Type::Body).font_weight(STRONG).flex_1().min_w(px(0.0)))
        .child(action);
    view().mb_6().gap_2().child(header).child(card_inner(rows))
}

/// Like [`group_of`], with an optional quiet footnote tucked directly beneath the card.
pub fn group_of_with_footnote<M, F>(
    name: impl IntoReactive<SharedString>,
    rows: impl IntoChild<M>,
    footnote: impl IntoChild<F>,
) -> View {
    group_of(name, rows).child(footnote)
}

/// What stands on the page itself rather than in a card, in line with the groups' headings.
pub fn off_card<M>(content: impl IntoChild<M>) -> View {
    let inset = if grouped() { view().px_4() } else { view().px_1() };
    inset.child(content)
}

/// Quiet explanatory footnote aligned with a settings group's heading.
pub fn group_footnote(says: impl IntoReactive<SharedString>) -> View {
    group_footnote_inner(says.into_reactive())
}

fn group_footnote_inner(says: Reactive<SharedString>) -> View {
    off_card(label(says, Type::Micro).text_pretty().text_color(crate::ui::paint::MUTED_FG))
}

fn setting_words(name: Reactive<SharedString>, about: Reactive<SharedString>) -> View {
    if grouped() {
        view().gap_1().child(label(name, Type::Body)).child(described(about))
    } else {
        view().gap_0p5().child(label(name, Type::Body).font_weight(FontWeight::MEDIUM)).child(described(about))
    }
}

fn setting_row<C>(
    name: Reactive<SharedString>,
    about: Reactive<SharedString>,
    status: Option<View>,
    control: impl IntoChild<C>,
    stacked: bool,
) -> View {
    if stacked {
        let mut words = setting_words(name, about);
        if let Some(status) = status {
            words = words.child(status);
        }
        return if grouped() {
            view().py_2().gap_3().child(words).child(control)
        } else {
            view().py_3().gap_3().child(words).child(control)
        };
    }
    let shrink_control = if grouped() {
        view().flex_shrink_0().child(control)
    } else {
        view().style_when(|| !room::compact(), |s| s.flex_shrink_0()).child(control)
    };
    setting_row_unstacked(name, about, status, shrink_control)
}

fn setting_row_unstacked(
    name: Reactive<SharedString>,
    about: Reactive<SharedString>,
    status: Option<View>,
    shrink_control: View,
) -> View {
    if grouped() {
        // A row of the system's lists: the name, the control at its end,
        // and what it does under both.
        let named = view()
            .flex_row()
            .items_center()
            .gap_3()
            .child(label(name, Type::Body).flex_1().min_w(px(0.0)))
            .child(shrink_control);
        let mut row = view().py_2().gap_1().child(named).child(described(about));
        if let Some(status) = status {
            row = row.child(status);
        }
        return row;
    }
    let mut words = setting_words(name, about).flex_1().min_w(px(0.0));
    if let Some(status) = status {
        words = words.child(status);
    }
    view()
        .py_3()
        .style_with(|s| if room::compact() { s.flex_col().gap_2() } else { s.flex_row().items_center().gap_6() })
        .child(words)
        .child(shrink_control)
}

/// A row of Settings: `name` and `about` beside `control`, or stacked above `control` when
/// `stacked` is `true` so multi-button or wide-button controls never crowd the explanatory note.
pub fn setting<C>(
    name: impl IntoReactive<SharedString>,
    about: impl IntoReactive<SharedString>,
    control: impl IntoChild<C>,
    stacked: bool,
) -> View {
    setting_row(name.into_reactive(), about.into_reactive(), None, control, stacked)
}

fn described(about: Reactive<SharedString>) -> AnyElement {
    let said = about.clone();
    when(move || !said.get().is_empty(), move || note(about.clone())).into_element()
}

pub fn note(says: impl IntoReactive<SharedString>) -> Text {
    label(says.into_reactive(), Type::Step).text_pretty().text_color(crate::ui::paint::MUTED_FG)
}

/// An inline toggle switch styled with Icebow's semantic tokens.
pub fn toggle(
    name: impl IntoReactive<SharedString>,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    toggle_when(name, || true, checked, on_change)
}

/// A [`toggle`] that is faded and cannot be pressed while `usable` is not so.
pub fn toggle_when(
    name: impl IntoReactive<SharedString>,
    usable: impl Fn() -> bool + Copy + 'static,
    checked: impl Fn() -> bool + Copy + 'static,
    on_change: impl Fn(bool) + Copy + 'static,
) -> impl IntoElement {
    toggle_inner(name.into_reactive(), stored(Rc::new(usable)), stored(Rc::new(checked)), stored(Rc::new(on_change)))
}

fn toggle_inner(
    name: Reactive<SharedString>,
    usable: BoolFn,
    checked: BoolFn,
    on_change: Stored<Rc<dyn Fn(bool)>>,
) -> AnyElement {
    let usable = move || usable.get()();
    let checked = move || checked.get()();
    let on_change = move |val| on_change.get()(val);
    let track = move || if checked() { tokens::ink(Ink::Live) } else { theme().muted_foreground.opacity(0.72) };
    let thumb = if is_desktop() { 16.0 } else { 22.0 };
    let travel = 18.0;
    let hit = if is_desktop() {
        EdgeInsets::all(px(0.0))
    } else {
        crate::ui::button::mobile_hit_slop(thumb + 4.0, room::touch_target())
    };
    switch()
        .hit_slop(hit)
        .checked(checked)
        .disabled(move || !usable())
        .style_when(move || !usable(), |s| s.opacity(0.45))
        .on_change(move |value: &bool| on_change(*value))
        .nav_focus_ring_in_scope_when(2, 100, false, usable, move || {
            let next = !untracked(checked);
            on_change(next);
            true
        })
        .accessibility_label(move || Some(name.get()))
        .rounded_full()
        .focus_visible(focus_ring)
        .track_style(move |s| {
            s.w(px(thumb + travel + 4.0))
                .h(px(thumb + 4.0))
                .p(px(2.0))
                .rounded_full()
                .bg(track)
                .transition_colors()
                .duration(crate::ui::motion::duration_ms(crate::ui::motion::INSTANT))
        })
        .thumb_style(move |s| {
            s.w(px(thumb))
                .h(px(thumb))
                .rounded_full()
                .bg(move || if checked() { theme().primary_foreground } else { theme().card })
                .shadow_sm()
                .translate_x(move || if checked() { px(travel) } else { px(0.0) })
                .transition_transform()
                .duration(crate::ui::motion::duration_ms(crate::ui::motion::INSTANT))
        })
        .into_element()
}

fn status_dot(live: BoolFn) -> View {
    view()
        .w(px(7.0))
        .h(px(7.0))
        .rounded_full()
        .flex_shrink_0()
        .bg(move || if live.get()() { tokens::ink(Ink::Live) } else { theme().border })
}

/// A compact live status line tucked inside a setting row's description column.
fn inline_status(live: BoolFn, says: Reactive<SharedString>) -> View {
    view()
        .pt_0p5()
        .flex_row()
        .items_center()
        .gap_1p5()
        .child(status_dot(live))
        .child(label(says, Type::Meta).flex_1().min_w(px(0.0)).text_pretty().text_color(crate::ui::paint::MUTED_FG))
}

/// A setting row whose description column also carries an inline live status indicator, keeping
/// state directly bound to its control without adding a separate ruled row. An empty status shows none.
pub fn setting_with_status<C>(
    name: impl IntoReactive<SharedString>,
    about: impl IntoReactive<SharedString>,
    live: impl Fn() -> bool + Copy + 'static,
    status: impl IntoReactive<SharedString>,
    control: impl IntoChild<C>,
    stacked: bool,
) -> View {
    let (live, status) = (stored(Rc::new(live) as Rc<dyn Fn() -> bool>), status.into_reactive());
    let says = status.clone();
    let status = view().child(when(move || !says.get().is_empty(), move || inline_status(live, status.clone())));
    setting_row(name.into_reactive(), about.into_reactive(), Some(status), control, stacked)
}

/// A calm live status line inside a Settings card (e.g. active Keep awake assertion).
pub fn status_note(live: impl Fn() -> bool + Copy + 'static, says: impl IntoReactive<SharedString>) -> View {
    status_note_inner(stored(Rc::new(live)), says.into_reactive())
}

fn status_note_inner(live: BoolFn, says: Reactive<SharedString>) -> View {
    view()
        .py_2p5()
        .flex_row()
        .items_center()
        .gap_2()
        .child(status_dot(live))
        .child(label(says, Type::Step).flex_1().min_w(px(0.0)).text_pretty().text_color(crate::ui::paint::MUTED_FG))
}

/// A word or two marking a row: the agent new sessions start with, words the person changed,
/// or a muted tag (`quiet = true`) when disabled.
pub(in crate::ui) fn pill(says: impl IntoReactive<SharedString>, quiet: bool) -> View {
    pill_inner(says.into_reactive(), quiet)
}

fn pill_inner(says: Reactive<SharedString>, quiet: bool) -> View {
    view()
        .flex_shrink_0()
        .max_w(relative(1.0))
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
    /// The system's own name for it, where `name` says it in plain words.
    pub known_as: SharedString,
    pub allowed: Option<bool>,
    pub how: SharedString,
    pub act: SharedString,
}

pub fn allowances(
    name: &'static str,
    all: impl Fn() -> Vec<Allowance> + Copy + 'static,
    on_act: impl Fn(&SharedString) + Copy + 'static,
) -> View {
    allowances_inner(name, stored(Rc::new(all)), stored(Rc::new(on_act)))
}

fn allowances_inner(name: &'static str, all: Stored<Rc<dyn Fn() -> Vec<Allowance>>>, on_act: ActFn) -> View {
    let all = move || all.get()();
    let on_act = move |key: &SharedString| on_act.get()(key);
    let row = move |one: ReadSignal<Allowance>, at: ReadSignal<usize>| {
        let end = dynamic(move || {
            let (allowed, act, called) = one.with(|one| (one.allowed, one.act.clone(), one.name.clone()));
            untracked(|| match (allowed, act.is_empty()) {
                (Some(true), _) => view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .text_color(crate::ui::paint::LIVE)
                    .child(icon(Icon::Check, 14.0))
                    .child(label(Tr("app.settings_rows.allowed"), Type::Meta).font_weight(FontWeight::MEDIUM))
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
                (Some(false), true) => quiet_word(Tr("app.settings_rows.not_allowed")).into_element(),
                (None, true) => quiet_word(Tr("app.settings_rows.not_known")).into_element(),
            })
        });
        let words = move || one.with(|one| (one.name.clone(), one.about.clone()));
        let known_as = when(
            move || one.with(|one| !one.known_as.is_empty()),
            move || {
                view().pb_1p5().child(
                    label(move || one.with(|one| one.known_as.clone()), Type::Meta)
                        .text_color(crate::ui::paint::MUTED_FG),
                )
            },
        );
        let how = when(
            move || one.with(|one| one.allowed != Some(true) && !one.how.is_empty()),
            move || view().pb_1p5().child(note(move || one.with(|one| one.how.clone()))),
        );
        view()
            .child(when(move || at.get() > 0, rule))
            .child(setting(move || words().0, move || words().1, end, false))
            .child(known_as)
            .child(how)
    };
    view().accessible(true).label(move || crate::i18n::tr_or_literal(name)).child(each(
        all,
        |one: &Allowance| one.key.clone(),
        row,
    ))
}

fn quiet_word(says: impl IntoReactive<SharedString>) -> Text {
    label(says.into_reactive(), Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG)
}

pub(super) fn named_row<E>(
    lead: impl IntoElement,
    name: impl IntoReactive<SharedString>,
    under: impl IntoElement,
    end: impl IntoChild<E>,
) -> View {
    named_row_inner(lead.into_element(), name.into_reactive(), under.into_element(), view().flex_shrink_0().child(end))
}

fn named_row_inner(lead: AnyElement, name: Reactive<SharedString>, under: AnyElement, end: View) -> View {
    let named = view()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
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
    listed_inner(
        glyph,
        name.into_reactive(),
        under.into_reactive(),
        stored(Rc::new(live)),
        view().flex_shrink_0().child(end),
    )
}

fn listed_inner(
    glyph: Icon,
    name: Reactive<SharedString>,
    under: Reactive<SharedString>,
    live: BoolFn,
    end: View,
) -> View {
    let state = label(under, Type::Micro).number_of_lines(1).style_with(move |s| {
        if live.get()() { s.text_color(crate::ui::paint::LIVE) } else { s.text_color(crate::ui::paint::MUTED_FG) }
    });
    named_row_inner(glyph_tile(glyph).into_element(), name, state.into_element(), end)
}

pub fn row_button(says: impl IntoReactive<SharedString>, danger: bool) -> ButtonElement {
    let variant = if danger { Variant::Danger } else { Variant::Default };
    button(variant, Size::Sm, says.into_reactive())
}

/// A compact settings-row toggle button (such as `Edit` / `Done`) that stays on the standard
/// `Size::Sm` geometry and visibly marks its active/expanded state.
pub fn row_toggle_button(
    says: impl IntoReactive<SharedString>,
    active: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    row_toggle_button_inner(says.into_reactive(), stored(Rc::new(active)))
}

fn row_toggle_button_inner(says: Reactive<SharedString>, active: BoolFn) -> ButtonElement {
    let active = move || active.get()();
    button(Variant::Default, Size::Sm, says)
        .selected(active)
        .style_when(active, |s| s.bg(crate::ui::paint::MUTED).border_color(crate::ui::paint::RING))
}

/// A soft icon+label toggle button (such as `Preview combined instructions`) that stays on the
/// standard `Size::Sm` geometry without competing visually with a commit button on the same row.
pub fn soft_toggle_button(
    glyph: impl Fn() -> Icon + Copy + 'static,
    says: impl IntoReactive<SharedString>,
    active: impl Fn() -> bool + Copy + 'static,
) -> ButtonElement {
    soft_toggle_button_inner(glyph, says.into_reactive(), stored(Rc::new(active)))
}

fn soft_toggle_button_inner(
    glyph: impl Fn() -> Icon + Copy + 'static,
    says: Reactive<SharedString>,
    active: BoolFn,
) -> ButtonElement {
    let active = move || active.get()();
    icon_text_button_of(Variant::Soft, Size::Sm, glyph, says)
        .border_1()
        .border_color(move || if active() { theme().border } else { transparent_black().into() })
        .selected(active)
        .style_when(active, |s| s.bg(crate::ui::paint::MUTED))
}

/// Inset read-only preview surface inside a Settings card (e.g. combined custom instructions),
/// visually distinct from an editable input while keeping text selectable.
pub fn preview_box(body: impl IntoReactive<SharedString>) -> View {
    view()
        .p_3()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(|| theme().muted.opacity(0.45))
        .child(
            label(body.into_reactive(), Type::Step)
                .text_pretty()
                .selectable(true)
                .text_color(crate::ui::paint::FOREGROUND),
        )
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
    card_status_header_inner(
        title.into_reactive(),
        subtitle.into_reactive(),
        stored(Rc::new(pill)),
        view().flex_shrink_0().child(controls),
    )
}

fn card_status_header_inner(
    title: Reactive<SharedString>,
    subtitle: Reactive<SharedString>,
    pill: StatusPillFn,
    controls: View,
) -> View {
    let badge = dynamic(move || {
        let (tone, text) = pill.get()()?;
        Some(
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .px_2()
                .py(px(2.0))
                .rounded_full()
                .bg(crate::ui::paint::MUTED)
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
        label(title, Type::Body).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0))
    } else {
        label(title, Type::Body).font_weight(FontWeight::MEDIUM).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0))
    };
    let top = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .child(view().flex_row().items_center().gap_2().flex_1().min_w(px(0.0)).child(heading).child(badge))
        .child(controls);
    let pad = if grouped() { view().py_2().gap_1() } else { view().py_2p5().gap_1() };
    pad.child(top).child(described(subtitle))
}

/// Shared geometry, focus ring, disabled treatment, accessible label, and reactive glyph for
/// square Settings row icon buttons.
fn base_row_icon_button(
    side: f32,
    corner: tokens::RadiusFn,
    glyph: Stored<Rc<dyn Fn() -> Icon>>,
    glyph_size: f32,
    active: BoolFn,
    spoken: Stored<Rc<dyn Fn() -> SharedString>>,
) -> ButtonElement {
    nsh_base::button()
        .size(px(side))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded(corner)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .focus_visible(focus_ring)
        .disabled_style(|s| s.opacity(0.5))
        .selected(move || active.get()())
        .accessibility_label(move || Some(spoken.get()()))
        .child(icon_of(move || glyph.get()(), glyph_size))
}

/// Square icon button matching `Size::Sm` row-button height (`32pt` on touch with 44pt hit-slop,
/// `30pt` on desktop) for compact Settings card actions (such as `+`, Bell alerts, or Options).
pub fn row_icon_button(
    glyph: impl Fn() -> Icon + Copy + 'static,
    active: impl Fn() -> bool + Copy + 'static,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    row_icon_button_inner(stored(Rc::new(glyph)), stored(Rc::new(active)), stored(Rc::new(spoken)))
}

fn row_icon_button_inner(
    glyph: Stored<Rc<dyn Fn() -> Icon>>,
    active: BoolFn,
    spoken: Stored<Rc<dyn Fn() -> SharedString>>,
) -> ButtonElement {
    let is_active = move || active.get()();
    let side = if is_desktop() { 30.0 } else { 32.0 };
    let scale = motion::press_scale(true);
    let btn = base_row_icon_button(side, crate::ui::paint::CORNER_MD, glyph, 14.0, active, spoken)
        .border_1()
        .style_when(is_active, |s| {
            s.bg(|| tokens::ink(Ink::LiveWash))
                .border_color(|| tokens::ink(Ink::LiveWash))
                .text_color(crate::ui::paint::FOREGROUND)
        })
        .style_when(
            move || !is_active(),
            |s| {
                s.bg(|| if grouped() { theme().card } else { theme().background })
                    .border_color(crate::ui::paint::BORDER)
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        )
        .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
        .active(move |s| s.bg(crate::ui::paint::BORDER).scale(scale));
    if is_desktop() { btn } else { btn.hit_slop(mobile_hit_slop(side, room::touch_target())) }
}

/// Visual tone for a borderless Settings row icon button ([`row_ghost_icon_button`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowIconTone {
    /// Quiet muted glyph that fills with `muted` on hover and highlights in `live` when active.
    Neutral,
    /// Quiet muted glyph at rest on desktop (destructive on hover/press) and destructive at rest
    /// on touch devices where there is no hover cue before a tap.
    Danger,
}

/// Borderless ghost square icon button (`30pt` on desktop, full platform touch target
/// `44pt`/`48dp` on touch devices so adjacent buttons never overlap) for Settings headers and
/// list rows, with a desktop hover tooltip and accessible name.
pub fn row_ghost_icon_button(
    glyph: impl Fn() -> Icon + Copy + 'static,
    tone: RowIconTone,
    active: impl Fn() -> bool + Copy + 'static,
    tip: impl Fn() -> SharedString + Copy + 'static,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    row_ghost_icon_button_inner(
        stored(Rc::new(glyph)),
        tone,
        stored(Rc::new(active)),
        stored(Rc::new(tip)),
        stored(Rc::new(spoken)),
    )
}

/// A [`row_ghost_icon_button`] that copies something: its glyph turns to a check, and its tooltip
/// says so, while `copied` holds.
pub fn row_copy_button(
    copied: Signal<bool>,
    tip: impl Fn() -> SharedString + Copy + 'static,
    spoken: impl Fn() -> SharedString + 'static,
) -> ButtonElement {
    row_ghost_icon_button(
        move || if copied.get() { Icon::Check } else { Icon::Copy },
        RowIconTone::Neutral,
        || false,
        move || if copied.get() { crate::i18n::tr("common.copied") } else { tip() },
        move || if copied.get() { crate::i18n::tr("common.copied") } else { spoken() },
    )
}

fn row_ghost_icon_button_inner(
    glyph: Stored<Rc<dyn Fn() -> Icon>>,
    tone: RowIconTone,
    active: BoolFn,
    tip: Stored<Rc<dyn Fn() -> SharedString>>,
    spoken: Stored<Rc<dyn Fn() -> SharedString>>,
) -> ButtonElement {
    let is_active = move || active.get()();
    let desktop = is_desktop();
    let side = if desktop { 30.0 } else { room::touch_target() };
    let glyph_size = if desktop { 15.0 } else { 16.0 };
    let scale = motion::press_scale(true);
    let rest_color = match tone {
        RowIconTone::Danger if !desktop => crate::ui::paint::DESTRUCTIVE,
        RowIconTone::Neutral | RowIconTone::Danger => crate::ui::paint::MUTED_FG,
    };
    let btn = base_row_icon_button(side, crate::ui::paint::CORNER_SM, glyph, glyph_size, active, spoken)
        .style_when(is_active, |s| s.bg(crate::ui::paint::LIVE_WASH).text_color(crate::ui::paint::LIVE))
        .style_when(move || !is_active(), move |s| s.text_color(rest_color));
    let btn = match tone {
        RowIconTone::Neutral => btn
            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
            .active(move |s| s.bg(crate::ui::paint::BORDER).text_color(crate::ui::paint::FOREGROUND).scale(scale)),
        RowIconTone::Danger => btn
            .hover(|s| s.bg(crate::ui::paint::DANGER_WASH).text_color(crate::ui::paint::DESTRUCTIVE))
            .active(move |s| {
                s.bg(|| theme().destructive.opacity(0.22)).text_color(crate::ui::paint::DESTRUCTIVE).scale(scale)
            }),
    };
    if desktop { btn.child(hint_on(move || tip.get()(), Placement::Top)) } else { btn }
}
