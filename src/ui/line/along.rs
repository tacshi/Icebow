use nsh_base::{ButtonElement, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{focus_ring, icon_button},
    icons::{Icon, icon},
    motion,
    text::{Type, label},
    tokens::{self, Corner},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Along {
    pub key: SharedString,
    pub name: SharedString,
    pub session: bool,
}

pub fn along_row(
    all: impl Fn() -> Vec<Along> + Copy + 'static,
    on_remove: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
    let tag = move |thing: ReadSignal<Along>, _| {
        let key = thing.with_untracked(|thing| thing.key.clone());
        let name = move || thing.with(|thing| thing.name.clone());
        let glyph = if thing.with_untracked(|thing| thing.session) { Icon::At } else { Icon::Attach };
        let off = nsh_base::button()
            .size(px(20.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(|| tokens::corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().border).text_color(|| theme().foreground))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(SharedString::from(format!("Take off {}", name()))))
            .on_press(move || on_remove(&key))
            .child(icon(Icon::Close, 12.0));
        view()
            .h(px(if tokens::compact() { 30.0 } else { 26.0 }))
            .max_w(px(220.0))
            .flex_row()
            .items_center()
            .gap_1()
            .pl_2()
            .pr_0p5()
            .rounded(|| tokens::corner(Corner::Small))
            .bg(|| theme().muted)
            .accessible(true)
            .label(move || {
                let what = if thing.with(|thing| thing.session) { "Pointed at" } else { "Attached" };
                SharedString::from(format!("{what}: {}", name()))
            })
            .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(glyph, 13.0)))
            .child(
                label(name, Type::Meta)
                    .font_weight(FontWeight::SEMIBOLD)
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0)),
            )
            .child(off)
    };
    when(
        move || !all().is_empty(),
        move || {
            view().flex_row().flex_wrap().gap_1p5().px_3().pt_0p5().child(each(
                all,
                |thing: &Along| thing.key.clone(),
                tag,
            ))
        },
    )
}

pub fn attach_button() -> ButtonElement {
    icon_button(Icon::Attach, "Attach files")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub key: SharedString,
    pub title: SharedString,
    pub under: SharedString,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Offering {
    pub heading: &'static str,
    pub glyph: Icon,
    pub does: &'static str,
}

pub const SESSIONS_OFFERED: Offering =
    Offering { heading: "Point at another session", glyph: Icon::At, does: "Point at" };

pub const COMMANDS_OFFERED: Offering =
    Offering { heading: "The agent\u{2019}s commands", glyph: Icon::Terminal, does: "Use" };

pub fn offer_list(
    offering: Offering,
    offers: impl Fn() -> Vec<Offer> + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
    let row = move |offer: ReadSignal<Offer>, at: ReadSignal<usize>| {
        let key = offer.with_untracked(|offer| offer.key.clone());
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
            .style_when(move || at.get() == 0, |s| s.bg(|| theme().muted.opacity(0.6)))
            .focus_visible(focus_ring)
            .accessibility_label(move || {
                Some(SharedString::from(format!("{} {}", offering.does, offer.with(|offer| offer.title.clone()))))
            })
            .on_press(move || on_pick(&key))
            .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(offering.glyph, 14.0)))
            .child(
                label(move || offer.with(|offer| offer.title.clone()), Type::Step)
                    .font_weight(FontWeight::SEMIBOLD)
                    .number_of_lines(1)
                    .flex_1()
                    .min_w(px(0.0)),
            )
            .child(
                label(move || offer.with(|offer| offer.under.clone()), Type::Micro)
                    .number_of_lines(1)
                    .text_color(|| theme().muted_foreground),
            )
    };
    when(
        move || !offers().is_empty(),
        move || {
            view()
                .mx_1()
                .p_1()
                .gap_0p5()
                .rounded(|| tokens::corner(Corner::Medium))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .child(
                    label(offering.heading, Type::Meta)
                        .px_2()
                        .py_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(|| theme().muted_foreground),
                )
                .child(each(offers, |offer: &Offer| offer.key.clone(), row))
        },
    )
}
