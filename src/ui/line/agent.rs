use nsh_base::{ButtonElement, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{focus_ring, glyph_tile, tile_row},
    icons::{Icon, icon},
    motion,
    settings::Pick,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taker {
    pub key: SharedString,
    pub name: SharedString,
    pub chosen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choosable {
    pub key: SharedString,
    pub name: SharedString,
    pub says: SharedString,
    pub own: bool,
    pub choices: Vec<Pick>,
    pub chosen: SharedString,
}

pub struct AgentMenu<Takers, Take, Title, All, Open, Choose> {
    pub takers: Takers,
    pub on_take: Take,
    pub title: Title,
    pub options: All,
    pub on_open: Open,
    pub on_choose: Choose,
}

fn row() -> ButtonElement {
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
        .focus_visible(focus_ring)
}

fn heading(says: impl IntoReactive<SharedString>) -> Text {
    label(says, Type::Meta).px_2().py_1p5().font_weight(FontWeight::SEMIBOLD).text_color(|| theme().muted_foreground)
}

fn tick(size: f32, shown: impl Fn() -> bool + 'static) -> View {
    view()
        .size(px(size))
        .flex_shrink_0()
        .text_color(|| tokens::ink(Ink::Live))
        .style_when(move || !shown(), |s| s.opacity(0.0))
        .child(icon(Icon::Check, size))
}

impl<Takers, Take, Title, All, Open, Choose> AgentMenu<Takers, Take, Title, All, Open, Choose>
where
    Takers: Fn() -> Vec<Taker> + Copy + 'static,
    Take: Fn(&SharedString) + Copy + 'static,
    Title: Fn() -> SharedString + Copy + 'static,
    All: Fn() -> Vec<Choosable> + Copy + 'static,
    Open: Fn() + Copy + 'static,
    Choose: Fn(&SharedString, &SharedString) + Copy + 'static,
{
    pub fn build(self, chip: ButtonElement) -> impl IntoElement {
        let Self { takers, on_take, title, options: all, on_open, on_choose } = self;
        let listed = signal(false);
        let within = signal(None::<SharedString>);
        let several = move || takers().len() > 1;
        let agents = move || {
            let taker = move |taker: ReadSignal<Taker>, _| {
                let key = taker.with_untracked(|taker| taker.key.clone());
                let ticked = move || taker.with(|taker| taker.chosen);
                let logo = taker.with_untracked(|taker| Icon::of_agent(&taker.name));
                tile_row(
                    glyph_tile(logo),
                    move || taker.with(|taker| taker.name.clone()),
                    None::<View>,
                    tick(18.0, ticked),
                )
                .accessibility_label(move || {
                    let name = taker.with(|taker| taker.name.clone());
                    Some(SharedString::from(if ticked() { format!("{name}, chosen") } else { name.to_string() }))
                })
                .on_press(move || on_take(&key))
            };
            view().gap_0p5().child(heading("Which agent")).child(each(takers, |taker: &Taker| taker.key.clone(), taker))
        };
        let options = move || {
            let option = move |option: ReadSignal<Choosable>, _| {
                let key = option.with_untracked(|option| option.key.clone());
                let name = move || option.with(|option| option.name.clone());
                let says = move || option.with(|option| option.says.clone());
                let own = move || option.with(|option| option.own);
                row()
                    .accessibility_label(move || Some(SharedString::from(format!("{}: {}", name(), says()))))
                    .on_press(move || within.set(Some(key.clone())))
                    .child(label(name, Type::Step).font_weight(FontWeight::SEMIBOLD).number_of_lines(1).flex_shrink_0())
                    .child(view().flex_1())
                    .child(label(says, Type::Step).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)).style_with(
                        move |s| {
                            if own() {
                                s.text_color(|| theme().foreground)
                            } else {
                                s.text_color(|| theme().muted_foreground)
                            }
                        },
                    ))
                    .child(
                        view()
                            .flex_shrink_0()
                            .text_color(|| theme().muted_foreground)
                            .child(icon(Icon::ChevronRight, 14.0)),
                    )
            };
            view().gap_0p5().child(heading(title)).child(each(all, |option: &Choosable| option.key.clone(), option))
        };
        let top = move || {
            let split = move || several() && !all().is_empty();
            view()
                .gap_1()
                .child(when(several, agents))
                .child(when(split, || view().h(px(1.0)).mx_2().bg(|| theme().border)))
                .child(when(move || !all().is_empty(), options))
        };
        let choices = move |key: SharedString| {
            let of = {
                let key = key.clone();
                move || all().into_iter().find(|option| option.key == key)
            };
            let back = {
                let of = of.clone();
                row()
                    .accessibility_label("Back to the agent")
                    .on_press(move || within.set(None))
                    .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::Back, 14.0)))
                    .child(
                        label(move || of().map(|option| option.name).unwrap_or_default(), Type::Meta)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(|| theme().muted_foreground),
                    )
            };
            let all_of = {
                let of = of.clone();
                move || of().map(|option| option.choices).unwrap_or_default()
            };
            let chosen = stored(of);
            let option_key = stored(key);
            let choice = move |one: ReadSignal<Pick>, _| {
                let value = one.with_untracked(|one| one.key.clone());
                let is_chosen = {
                    let value = value.clone();
                    move || chosen.with(|of| of()).is_some_and(|option| option.chosen == value)
                };
                let words = view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(label(move || one.with(|one| one.name.clone()), Type::Step).font_weight(FontWeight::MEDIUM))
                    .child(when(
                        move || one.with(|one| !one.about.is_empty()),
                        move || {
                            label(move || one.with(|one| one.about.clone()), Type::Micro)
                                .text_pretty()
                                .text_color(|| theme().muted_foreground)
                        },
                    ));
                row()
                    .accessibility_label(move || Some(one.with(|one| one.name.clone())))
                    .on_press(move || {
                        on_choose(&option_key.get(), &value);
                        within.set(None);
                    })
                    .child(words)
                    .child(tick(16.0, is_chosen))
            };
            view().gap_0p5().child(back).child(each(all_of, |one: &Pick| one.key.clone(), choice))
        };
        let list = move || {
            let panel = match within.get() {
                None => untracked(|| top().into_element()),
                Some(key) => untracked(|| choices(key).into_element()),
            };
            view()
                .w(px(tokens::floating(320.0)))
                .p_1p5()
                .rounded(|| tokens::corner(Corner::Large))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
                .child(panel)
        };
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    if *open {
                        within.set(None);
                        on_open();
                    }
                    listed.set(*open);
                }
            })
            .placement(Placement::Top)
            .align(Align::Start)
            .offset(px(8.0))
            .margin(px(tokens::MARGIN))
            .trigger(chip)
            .child(dynamic(list))
    }
}
