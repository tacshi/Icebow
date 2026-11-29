use nsh_base::{ButtonElement, theme};
use nsh_core::{LayoutAnimation, LayoutCurve, LayoutTransition, prelude::*};

use crate::ui::{
    button::{corner_icon_button, focus_ring, icon_button},
    icons::{Icon, icon},
    motion,
    text::{Type, label},
    tokens::{self, Corner},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shown {
    File,
    Folder,
    Session,
    Picture(SharedString),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Along {
    pub key: SharedString,
    pub name: SharedString,
    pub under: SharedString,
    pub shown: Shown,
}

impl Along {
    fn says(&self) -> SharedString {
        let what = if self.shown == Shown::Session { "Pointed at" } else { "Attached" };
        format!("{what}: {}", self.name).into()
    }
}

fn side() -> f32 {
    if tokens::compact() { 64.0 } else { 56.0 }
}

fn card(thing: ReadSignal<Along>, glyph: Icon) -> View {
    let name = move || thing.with(|thing| thing.name.clone());
    let under = move || thing.with(|thing| thing.under.clone());
    view()
        .h(px(side()))
        .max_w(px(240.0))
        .flex_row()
        .items_center()
        .gap_2p5()
        .pl_3()
        .pr_7()
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| theme().muted)
        .child(
            view()
                .size(px(32.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(|| tokens::corner(Corner::Small))
                .bg(|| theme().card)
                .text_color(|| theme().muted_foreground)
                .child(icon(glyph, 16.0)),
        )
        .child(
            view()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .child(label(name, Type::Step).font_weight(FontWeight::SEMIBOLD).number_of_lines(1))
                .child(label(under, Type::Meta).number_of_lines(1).text_color(|| theme().muted_foreground)),
        )
}

fn thumbnail(src: SharedString, failed: Signal<bool>) -> View {
    view()
        .size(px(side()))
        .rounded(|| tokens::corner(Corner::Medium))
        .overflow_hidden()
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted)
        .child(
            image(src)
                .size_full()
                .object_fit(nsh_core::ResizeMode::Cover)
                .fade_duration(motion::INSTANT)
                .on_error(move |_: &str| failed.set(true)),
        )
}

pub fn along_row(
    all: impl Fn() -> Vec<Along> + Copy + 'static,
    on_remove: impl Fn(&SharedString) + Copy + 'static,
) -> impl IntoElement {
    let take_off = move |key: &SharedString| {
        if !reduce_motion() {
            let glides = LayoutTransition::new(LayoutCurve::EaseInEaseOut, motion::BASE);
            animate_layout(LayoutAnimation { create: None, update: Some(glides), delete: None });
        }
        on_remove(key);
    };
    let tile = move |thing: ReadSignal<Along>, _| {
        let key = thing.with_untracked(|thing| thing.key.clone());
        let name = move || thing.with(|thing| thing.name.clone());
        let failed = signal(false);
        let face = dynamic(move || match thing.with(|thing| thing.shown.clone()) {
            Shown::Picture(src) if !failed.get() => thumbnail(src, failed),
            Shown::Picture(_) | Shown::File => card(thing, Icon::File),
            Shown::Folder => card(thing, Icon::Folder),
            Shown::Session => card(thing, Icon::At),
        });
        let off = corner_icon_button(Icon::Close, move || format!("Take off {}", name()).into())
            .absolute()
            .top_1()
            .right_1()
            .on_press(move || take_off(&key));
        let arrives = motion().entering(motion::along_arrives());
        view()
            .relative()
            .bind_motion(&arrives)
            .accessible(true)
            .label(move || thing.with(Along::says))
            .child(face)
            .child(off)
    };
    when(
        move || !all().is_empty(),
        move || view().flex_row().flex_wrap().gap_2().child(each(all, |thing: &Along| thing.key.clone(), tile)),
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
