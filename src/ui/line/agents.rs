//! Which agent takes the next session: the agents installed on the computer the Line speaks to,
//! as one list opened from the Line's agent chip (DESIGN.md, "AgentPicker"). A session keeps the
//! agent it began with, so with one open there is nothing to choose.

use nsh_base::{ButtonElement, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::tile_row,
    icons::{Icon, icon},
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

/// One agent in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taker {
    /// What its computer knows it by.
    pub key: SharedString,
    pub name: SharedString,
    /// A few words under its name: that it is the one Settings has, its version.
    pub under: SharedString,
    /// Whether the next session goes to it.
    pub chosen: bool,
}

/// What the picker needs from its screen.
pub struct AgentPicker<Takers, Choose> {
    /// The computer's installed agents, in the order it prefers them.
    pub takers: Takers,
    /// The person chose one, by its key.
    pub on_choose: Choose,
}

impl<Takers, Choose> AgentPicker<Takers, Choose>
where
    Takers: Fn() -> Vec<Taker> + Copy + 'static,
    Choose: Fn(&SharedString) + Copy + 'static,
{
    /// The picker, opening from `button` (the agent chip) and closing once one is chosen.
    pub fn build(self, button: ButtonElement) -> impl IntoElement {
        let Self { takers, on_choose } = self;
        let listed = signal(false);
        let list = move || {
            let taker = move |taker: ReadSignal<Taker>, _| {
                let key = taker.with_untracked(|taker| taker.key.clone());
                let ticked = move || taker.with(|taker| taker.chosen);
                let tick = view()
                    .size(px(18.0))
                    .text_color(|| tokens::ink(Ink::Live))
                    .style_when(move || !ticked(), |s| s.opacity(0.0))
                    .child(icon(Icon::Check, 18.0));
                let under = label(move || taker.with(|taker| taker.under.clone()), Type::Meta)
                    .number_of_lines(1)
                    .text_color(|| theme().muted_foreground);
                let logo = taker.with_untracked(|taker| Icon::of_agent(&taker.name));
                tile_row(logo, move || taker.with(|taker| taker.name.clone()), Some(under), tick)
                    .accessibility_label(move || {
                        let name = taker.with(|taker| taker.name.clone());
                        Some(SharedString::from(if ticked() { format!("{name}, chosen") } else { name.to_string() }))
                    })
                    .on_press(move || {
                        on_choose(&key);
                        listed.set(false);
                    })
            };
            view()
                .w(px(320.0))
                .p_1p5()
                .gap_0p5()
                .rounded(|| tokens::corner(Corner::Large))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
                .child(
                    label("Which agent", Type::Meta)
                        .px_1p5()
                        .py_1p5()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(|| theme().muted_foreground),
                )
                .child(view().gap_0p5().child(each(takers, |taker: &Taker| taker.key.clone(), taker)))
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
            .trigger(button)
            .child(dynamic(list))
    }
}
