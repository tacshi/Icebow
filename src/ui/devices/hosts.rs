//! The other side of pairing: the computers a device sees. On the Line, the one the next
//! request will run on, and behind it a list of them all, each with whether it is heard
//! (DESIGN.md, "The `ui` layer").

use nsh_base::{PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{focus_ring, tile_row},
    icons::{Icon, icon},
    motion,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

/// One computer in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
    /// What its owner knows it by.
    pub key: SharedString,
    pub name: SharedString,
    /// Whether it is heard now, and a few words when it is not.
    pub here: bool,
    pub says: SharedString,
    /// Whether it is the one the next request will run on.
    pub chosen: bool,
}

/// A dot for whether a computer is heard.
fn dot(here: impl Fn() -> bool + 'static) -> View {
    view().size(px(7.0)).flex_shrink_0().rounded_full().style_with(move |s| {
        if here() { s.bg(|| tokens::ink(Ink::Live)) } else { s.bg(|| theme().muted_foreground.opacity(0.45)) }
    })
}

/// Which computer an open session runs on. That was settled when it started, so this only says
/// it: words in the chip's place and at its height, with nothing that looks pressable.
pub fn computer_mark(name: impl Fn() -> SharedString + Copy + 'static) -> View {
    view()
        .h(px(tokens::control()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .gap_1p5()
        .pl_3()
        .text_color(|| theme().muted_foreground)
        .accessible(true)
        .label(move || SharedString::from(format!("Runs on {}", name())))
        .child(icon(Icon::Computer, 14.0))
        .child(label(name, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
}

/// Which computer the next request will run on, on a device that sees several: a button as
/// tall as the Line's other controls, with a dot for whether that computer is heard. Pressed,
/// it lists every computer the device sees; choosing one has the Line speak to it. Under
/// them, a way to add one.
pub fn computer_chip(
    all: impl Fn() -> Vec<Computer> + Copy + 'static,
    on_choose: impl Fn(&SharedString) + Copy + 'static,
    on_add: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let chosen = move || all().into_iter().find(|seen| seen.chosen);
    let name = move || chosen().map(|seen| seen.name).unwrap_or_default();
    let listed = signal(false);
    let trigger = nsh_base::button()
        .h(px(tokens::control()))
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .max_w(px(200.0))
        .items_center()
        .gap_1p5()
        .pl_3()
        .pr_2()
        .rounded(|| tokens::corner(Corner::Medium))
        .bg(|| theme().muted)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().border))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("Computer: {}", name()))))
        .child(dot(move || chosen().is_some_and(|seen| seen.here)))
        .child(label(name, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(view().flex_shrink_0().child(icon(Icon::ChevronDown, 14.0)));
    let list = move || {
        let row = move |seen: ReadSignal<Computer>, _| {
            let key = seen.with_untracked(|seen| seen.key.clone());
            let tick = view()
                .size(px(16.0))
                .flex_shrink_0()
                .text_color(|| tokens::ink(Ink::Live))
                .style_when(move || seen.with(|seen| !seen.chosen), |s| s.opacity(0.0))
                .child(icon(Icon::Check, 16.0));
            let words = view()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    label(move || seen.with(|seen| seen.name.clone()), Type::Step)
                        .font_weight(FontWeight::SEMIBOLD)
                        .number_of_lines(1),
                )
                .child(when(
                    move || seen.with(|seen| !seen.says.is_empty()),
                    move || {
                        label(move || seen.with(|seen| seen.says.clone()), Type::Micro)
                            .number_of_lines(1)
                            .text_color(|| theme().muted_foreground)
                    },
                ));
            nsh_base::button()
                .flex_row()
                .items_center()
                .gap_2p5()
                .px_2()
                .py_1p5()
                .rounded(|| tokens::corner(Corner::Small))
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .accessibility_label(move || {
                    let (name, chosen) = seen.with(|seen| (seen.name.clone(), seen.chosen));
                    Some(SharedString::from(if chosen { format!("{name}, chosen") } else { format!("Run on {name}") }))
                })
                .on_press(move || {
                    listed.set(false);
                    on_choose(&key);
                })
                .child(
                    view().w(px(16.0)).flex_shrink_0().items_center().child(dot(move || seen.with(|seen| seen.here))),
                )
                .child(words)
                .child(tick)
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
            .child(
                label("Which computer", Type::Meta)
                    .px_2()
                    .py_1p5()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(|| theme().muted_foreground),
            )
            .child(each(all, |seen: &Computer| seen.key.clone(), row))
            .child(view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border))
            .child(tile_row(Icon::Plus, "Add a computer\u{2026}", None::<View>, view()).on_press(move || {
                listed.set(false);
                on_add();
            }))
    };
    popover()
        .open(move || Some(listed.get()))
        .on_open_change(move |event: &PopoverEvent| {
            if let PopoverEvent::OpenChange(open, _) = event {
                listed.set(*open);
            }
        })
        .placement(Placement::Top)
        .align(Align::Start)
        .offset(px(8.0))
        .margin(px(8.0))
        .trigger(trigger)
        .child(dynamic(list))
}
