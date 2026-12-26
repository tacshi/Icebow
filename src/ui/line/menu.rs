//! What the Line's menus are made of on a computer: the card they float on, their headings, rows
//! that choose, what a choice says, and the tick on the one chosen.

use crate::ui::room;
use nsh_base::ButtonElement;
use nsh_core::prelude::*;

use crate::ui::{
    button::focus_ring,
    icons::{Icon, icon},
    motion,
    text::{STRONG, Type, label},
};

/// The card a menu floats on, `wide` across.
pub(super) fn card(wide: f32) -> View {
    view()
        .w(px(room::floating(wide)))
        .p_1p5()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::POPOVER)
        .text_color(crate::ui::paint::POPOVER_FG)
        .shadow_lg()
}

pub(super) fn heading(says: impl IntoReactive<SharedString>) -> Text {
    label(says, Type::Meta).px_2().py_1p5().font_weight(STRONG).text_color(crate::ui::paint::MUTED_FG)
}

pub(super) fn row() -> ButtonElement {
    nsh_base::button()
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
}

/// A choice's name, and under it what it means when there is something to say.
pub(super) fn words(
    name: impl Fn() -> SharedString + 'static,
    about: impl Fn() -> SharedString + Copy + 'static,
) -> View {
    view().flex_1().min_w(px(0.0)).child(label(name, Type::Step).font_weight(FontWeight::MEDIUM)).child(when(
        move || !about().is_empty(),
        move || label(about, Type::Meta).text_pretty().text_color(crate::ui::paint::MUTED_FG),
    ))
}

pub(super) fn tick(size: f32, shown: impl Fn() -> bool + 'static) -> View {
    view()
        .size(px(size))
        .flex_shrink_0()
        .text_color(crate::ui::paint::LIVE)
        .style_when(move || !shown(), |s| s.opacity(0.0))
        .child(icon(Icon::Check, size))
}
