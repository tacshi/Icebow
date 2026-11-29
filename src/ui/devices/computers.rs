//! The computer the Line speaks to, named in the bar, and the list it opens: every computer this
//! device sees, the one the next session runs on ticked, a way to add one, and on a host's own
//! screen the devices it trusts (DESIGN.md, "ComputerPicker").

use nsh_base::{PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::focus_ring,
    chip::dot,
    icons::{Icon, icon},
    motion,
    status::{Reach, host_mark},
    text::{Type, label},
    tokens::{self, Corner, Ink},
};

/// One computer the device sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
    /// What its owner knows it by.
    pub key: SharedString,
    pub name: SharedString,
    /// Whether it is heard now, and a few words when it is not.
    pub here: bool,
    pub says: SharedString,
    /// Whether the Line speaks to it.
    pub chosen: bool,
}

/// What the picker needs from its screen.
pub struct ComputerPicker<Computers, Choose> {
    /// Every computer the device sees, this one first where it is a host.
    pub computers: Computers,
    /// The person chose a computer, by its key: the Line speaks to it from now on.
    pub on_choose: Choose,
}

/// A small heading in the list.
fn heading(says: &'static str) -> impl IntoElement {
    label(says, Type::Meta).px_1p5().py_1p5().font_weight(FontWeight::SEMIBOLD).text_color(|| theme().muted_foreground)
}

impl<Computers, Choose> ComputerPicker<Computers, Choose>
where
    Computers: Fn() -> Vec<Computer> + Copy + 'static,
    Choose: Fn(&SharedString) + Copy + 'static,
{
    /// The chosen computer's name with its dot, and the list it opens. `add` is the way to add a
    /// computer; `devices`, on a host's own screen, its devices and the way to add one. `shown`
    /// is whether the list is open: the name opens it, and the screen may close it, as once a
    /// computer is added.
    pub fn build<Add, Devices, A, D>(self, shown: Signal<bool>, add: Add, devices: Option<Devices>) -> impl IntoElement
    where
        Add: Fn() -> A + Copy + 'static,
        A: IntoElement,
        Devices: Fn() -> D + Copy + 'static,
        D: IntoElement,
    {
        let Self { computers, on_choose } = self;
        let chosen = move || computers().into_iter().find(|computer| computer.chosen);
        let name = move || chosen().map(|computer| computer.name).unwrap_or_default();
        let reach = move || if chosen().is_some_and(|computer| computer.here) { Reach::Here } else { Reach::Away };
        // Beside its name, only why it cannot be heard: the list says the rest.
        let says = move || chosen().filter(|computer| !computer.here).map(|computer| computer.says).unwrap_or_default();
        let trigger = nsh_base::button()
            .flex_row()
            .items_center()
            .gap_1()
            .py_1()
            .pr_1p5()
            .rounded(|| tokens::corner(Corner::Small))
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted))
            .focus_visible(focus_ring)
            .accessibility_label(move || Some(SharedString::from(format!("{}, choose a computer", name()))))
            .child(host_mark(name, reach, says))
            .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronDown, 14.0)));
        let list = move || {
            let computer = move |computer: ReadSignal<Computer>, _| {
                let key = computer.with_untracked(|computer| computer.key.clone());
                let ticked = move || computer.with(|computer| computer.chosen);
                let tick = view()
                    .size(px(18.0))
                    .text_color(|| tokens::ink(Ink::Live))
                    .style_when(move || !ticked(), |s| s.opacity(0.0))
                    .child(icon(Icon::Check, 18.0));
                let name = move || computer.with(|computer| computer.name.clone());
                nsh_base::button()
                    .flex_row()
                    .items_center()
                    .gap_2p5()
                    .p_1p5()
                    .rounded(|| tokens::corner(Corner::Small))
                    .transition_all()
                    .duration(motion::INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(|| theme().muted))
                    .focus_visible(focus_ring)
                    .accessibility_label(move || {
                        Some(SharedString::from(if ticked() {
                            format!("{}, chosen", name())
                        } else {
                            name().to_string()
                        }))
                    })
                    .child(
                        view()
                            .size(px(30.0))
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .child(dot(move || computer.with(|computer| computer.here))),
                    )
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(label(name, Type::Step).font_weight(FontWeight::SEMIBOLD).number_of_lines(1))
                            .child(when(
                                move || computer.with(|computer| !computer.says.is_empty()),
                                move || {
                                    label(move || computer.with(|computer| computer.says.clone()), Type::Micro)
                                        .text_color(|| theme().muted_foreground)
                                },
                            )),
                    )
                    .child(tick)
                    .on_press(move || {
                        shown.set(false);
                        on_choose(&key);
                    })
            };
            let rule = || view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border);
            let devices = devices.map(|devices| view().child(rule()).child(heading("Devices")).child(devices()));
            view()
                .w(px(320.0))
                .p_1p5()
                .gap_0p5()
                .rounded(|| tokens::corner(Corner::Large))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
                .child(heading("Computers"))
                .child(each(computers, |computer: &Computer| computer.key.clone(), computer))
                .child(view().px_1p5().child(add()))
                .child(devices)
        };
        popover()
            .open(move || Some(shown.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    shown.set(*open);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::Start)
            .offset(px(8.0))
            .margin(px(8.0))
            .trigger(trigger)
            .child(dynamic(list))
    }
}
