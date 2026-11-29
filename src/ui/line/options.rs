//! What an agent lets its owner choose, for one session: a button on the Line and, behind it,
//! each of the agent's own options with what it is at, and the list to choose from
//! (DESIGN.md, "The `ui` layer"). What is chosen in Settings stands unless a session says otherwise.

use nsh_base::{PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::focus_ring,
    icons::{Icon, icon},
    motion,
    settings::Pick,
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

/// One of an agent's own options, as a session may choose it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choosable {
    /// What the agent knows it by, and what it calls it.
    pub key: SharedString,
    pub name: SharedString,
    /// What it is at for this session, in a few words.
    pub says: SharedString,
    /// Whether this session has a choice of its own for it.
    pub own: bool,
    /// What it can be set to. The first leaves it as it is in Settings.
    pub choices: Vec<Pick>,
    /// Which of them is chosen, by its key.
    pub chosen: SharedString,
}

/// A row of the list: all of it pressed.
fn row() -> nsh_base::ButtonElement {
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

/// The button, as tall as the Line's other controls, and the list behind it. `title` says
/// which session this is for. The list names each option with what it is at; pressing one shows
/// what it can be set to, and choosing there goes back to the list. The button stands out
/// while the session has a choice of its own. It takes no room while the agent offers nothing.
/// `on_open` hears that the list was opened, for whoever keeps it fresh.
pub fn options_menu(
    title: impl Fn() -> SharedString + Copy + 'static,
    all: impl Fn() -> Vec<Choosable> + Copy + 'static,
    on_open: impl Fn() + Copy + 'static,
    on_choose: impl Fn(&SharedString, &SharedString) + Copy + 'static,
) -> impl IntoElement {
    let listed = signal(false);
    // The option whose choices show, if one was pressed.
    let within = signal(None::<SharedString>);
    let any_own = move || all().iter().any(|option| option.own);
    let trigger = move || {
        nsh_base::button()
            .size(px(tokens::control()))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(|| tokens::corner(Corner::Medium))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
            .focus_visible(focus_ring)
            .accessibility_label(move || {
                let says = if any_own() { ", some chosen for this session" } else { "" };
                Some(SharedString::from(format!("The agent\u{2019}s settings{says}")))
            })
            .style_with(move |s| {
                if any_own() {
                    s.text_color(|| tokens::ink(Ink::Live))
                } else {
                    s.text_color(|| theme().muted_foreground)
                }
            })
            .child(icon(Icon::Sliders, 18.0))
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
    let choices = move |key: SharedString| {
        let of = {
            let key = key.clone();
            move || all().into_iter().find(|option| option.key == key)
        };
        let back = {
            let of = of.clone();
            row()
                .accessibility_label("Back to the agent\u{2019}s settings")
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
                .child(
                    view()
                        .size(px(16.0))
                        .flex_shrink_0()
                        .text_color(|| tokens::ink(Ink::Live))
                        .style_when(move || !is_chosen(), |s| s.opacity(0.0))
                        .child(icon(Icon::Check, 16.0)),
                )
        };
        view().gap_0p5().child(back).child(each(all_of, |one: &Pick| one.key.clone(), choice))
    };
    let list = move || {
        let panel = match within.get() {
            None => untracked(|| options().into_element()),
            Some(key) => untracked(|| choices(key).into_element()),
        };
        view()
            .w(px(300.0))
            .p_1p5()
            .rounded(|| tokens::corner(Corner::Large))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_lg()
            .child(panel)
    };
    when(
        move || !all().is_empty(),
        move || {
            popover()
                .open(move || Some(listed.get()))
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(open, _) = event {
                        // Opened, it starts at the list, with what the host has heard since.
                        if *open {
                            within.set(None);
                            on_open();
                        }
                        listed.set(*open);
                    }
                })
                .placement(Placement::Top)
                .align(Align::End)
                .offset(px(8.0))
                .margin(px(8.0))
                .trigger(trigger())
                .child(dynamic(list))
        },
    )
}
