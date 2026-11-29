use nsh_base::{ButtonElement, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::tile_row,
    icons::{Icon, icon},
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taker {
    pub key: SharedString,
    pub name: SharedString,
    pub under: SharedString,
    pub chosen: bool,
}

pub struct AgentPicker<Takers, Choose> {
    pub takers: Takers,
    pub on_choose: Choose,
}

impl<Takers, Choose> AgentPicker<Takers, Choose>
where
    Takers: Fn() -> Vec<Taker> + Copy + 'static,
    Choose: Fn(&SharedString) + Copy + 'static,
{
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
