//! What a session says of its move to another computer: that it waits to, how far it is, that it did
//! not get there, and that it is there.

use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    i18n::{Tr, tr_args},
    ui::{
        button::{NavFocusable, Size, Variant, button},
        icons::{Icon, icon},
        motion, room,
        text::{STRONG, Type, label},
        tokens::{self, Ink},
    },
};

/// A session on its way.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OnItsWay {
    pub from: SharedString,
    pub to: SharedString,
    /// How it is going, in words, and how much of the way is behind it.
    pub says: SharedString,
    pub share: f32,
    pub can_cancel: bool,
}

fn muted(says: impl IntoReactive<SharedString>, size: Type) -> Text {
    label(says, size).text_color(crate::ui::paint::MUTED_FG)
}

fn action(
    variant: Variant,
    name: &'static str,
    id: &'static str,
    order: u16,
    on_press: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let by_key = move || {
        on_press();
        true
    };
    let filled = matches!(variant, Variant::Primary);
    let button = button(variant, Size::Sm, Tr(name)).test_id(id).on_press(on_press);
    match filled {
        true => button.nav_focus_ring_in_scope(10, order, false, by_key),
        false => button.nav_focus_in_scope(10, order, false, by_key),
    }
}

fn card() -> View {
    let arrives = motion().entering(motion::request_arrives());
    view()
        .bind_motion(&arrives)
        .p_3p5()
        .gap_3()
        .rounded(crate::ui::paint::CORNER_LG)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
}

/// Both computers, with the way between them filling up, and what is being done.
pub fn on_its_way_card(shown: impl Fn() -> OnItsWay + Copy + 'static, on_cancel: impl Fn() + Copy + 'static) -> View {
    let computer = |live: bool| {
        let ink = move || if live { tokens::ink(Ink::Live) } else { theme().muted_foreground };
        view()
            .size(px(36.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(crate::ui::paint::CORNER_MD)
            .bg(crate::ui::paint::MUTED)
            .text_color(ink)
            .child(icon(Icon::Computer, 18.0))
    };
    let track =
        view().flex_1().min_w(px(0.0)).h(px(4.0)).rounded_full().overflow_hidden().bg(crate::ui::paint::MUTED).child(
            view()
                .h_full()
                .rounded_full()
                .bg(crate::ui::paint::LIVE)
                .transition_all()
                .duration(motion::BASE)
                .ease_out()
                .style_with(move |s| s.w(relative(shown().share.clamp(0.02, 1.0)))),
        );
    let names = view()
        .flex_row()
        .justify_between()
        .gap_3()
        .child(muted(move || shown().from, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(muted(move || shown().to, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)));
    let way = view()
        .gap_1p5()
        .accessible(true)
        .role(AccessibilityRole::Progressbar)
        .label(move || {
            let OnItsWay { to, says, .. } = shown();
            SharedString::from(format!("{}, {says}", tr_args("app.moving.moving_to_name", &[("name", &to)])))
        })
        .child(view().flex_row().items_center().gap_3().child(computer(true)).child(track).child(computer(false)))
        .child(names);
    let cancel = when(
        move || shown().can_cancel,
        move || action(Variant::Default, "common.cancel", "move-cancel", 10, on_cancel),
    );
    let doing = view()
        .flex_row()
        .items_center()
        .gap_3()
        .min_h(px(room::small()))
        .child(label(move || shown().says, Type::Step).tabular_nums().flex_1().min_w(px(0.0)).text_pretty())
        .child(cancel);
    card().test_id("move-on-its-way").child(way).child(doing)
}

/// That a session did not get there: that it is `still` where it was, and `why`, when that is known.
pub fn stayed_card(
    title: impl IntoReactive<SharedString>,
    still: impl IntoReactive<SharedString>,
    why: impl Fn() -> SharedString + Copy + 'static,
    on_retry: impl Fn() + Copy + 'static,
    on_keep: impl Fn() + Copy + 'static,
) -> View {
    let choices = view()
        .flex_row()
        .flex_wrap()
        .gap_2()
        .child(action(Variant::Primary, "common.try_again", "move-again", 10, on_retry))
        .child(action(Variant::Default, "app.moving.keep_it_here", "move-keep", 20, on_keep));
    let says = view()
        .gap_1()
        .child(label(title, Type::Body).font_weight(STRONG).text_pretty())
        .child(muted(still, Type::Step).text_pretty())
        .child(when(move || !why().is_empty(), move || muted(why, Type::Meta).text_pretty()));
    card().test_id("move-stayed").bg(crate::ui::paint::ATTENTION_WASH).child(says).child(choices)
}

/// The line a session has once it moved, with a `note` under it, if any, and the way back.
pub fn moved_line(
    says: impl IntoReactive<SharedString>,
    note: impl Fn() -> SharedString + Copy + 'static,
    on_back: Option<impl Fn() + Copy + 'static>,
) -> View {
    let rule = || view().flex_1().min_w(px(12.0)).h(px(1.0)).bg(|| theme().border.opacity(0.7));
    let back = on_back.map(|on_back| action(Variant::Ghost, "app.moving.move_back", "move-back", 10, on_back));
    let center = view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .text_color(crate::ui::paint::MUTED_FG)
        .child(icon(Icon::Computer, 13.0).flex_shrink_0())
        .child(muted(says, Type::Meta).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(back);
    let arrives = motion().entering(motion::line_arrives());
    view()
        .bind_motion(&arrives)
        .test_id("moved-line")
        .w_full()
        .gap_0p5()
        .child(view().w_full().flex_row().items_center().gap_2p5().child(rule()).child(center).child(rule()))
        .child(when(move || !note().is_empty(), move || muted(note, Type::Meta).text_center().text_pretty()))
}

/// That a session moves once its turn ends, over the message box.
pub fn moves_strip(
    says: impl IntoReactive<SharedString>,
    on_now: impl Fn() + Copy + 'static,
    on_cancel: impl Fn() + Copy + 'static,
) -> View {
    let rises = motion().entering(motion::words_rise());
    view()
        .bind_motion(&rises)
        .test_id("moves-strip")
        .w_full()
        .flex_row()
        .items_center()
        .gap_2()
        .pl_3()
        .pr_1p5()
        .py_1()
        .rounded(crate::ui::paint::CORNER_MD)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::CARD)
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::MoveTo, 14.0)))
        .child(label(says, Type::Meta).number_of_lines(2).text_pretty().flex_1().min_w(px(0.0)))
        .child(action(Variant::Ghost, "app.moving.move_now", "move-now", 10, on_now))
        .child(action(Variant::Ghost, "common.cancel", "move-cancel", 20, on_cancel))
}
