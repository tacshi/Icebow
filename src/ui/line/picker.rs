//! Where to work: which computer the next session runs on and in which of its folders, as one
//! checklist opened from the Line's where chip (DESIGN.md, "The `ui` layer"). A folder is on
//! one computer, so ticking it chooses that computer too: on a device that sees several, the
//! folders stand under each computer, and the one way to have none is this computer's.

use nsh_base::{ButtonElement, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{small_icon_button, tile_row},
    chip::dot,
    icons::{Icon, icon},
    text::{Type, label, path_line},
    tokens::{self, Corner, Ink},
};

/// One project in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    /// What its owner knows it by.
    pub key: SharedString,
    pub name: SharedString,
    /// Where it is on its computer.
    pub path: SharedString,
    pub repository: bool,
    /// Whether the next request will run in it.
    pub chosen: bool,
}

/// One computer the device sees, with its projects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
    /// What its owner knows it by.
    pub key: SharedString,
    pub name: SharedString,
    /// Whether it is heard now, and a few words when it is not.
    pub here: bool,
    pub says: SharedString,
    /// Whether the next request runs on it.
    pub chosen: bool,
    pub places: Vec<Place>,
}

/// What the picker needs from its screen.
pub struct WherePicker<Computers, Toggle, Nowhere, Remove, Add, AddComputer> {
    /// Every computer the device sees, with its projects. One alone is not named.
    pub computers: Computers,
    /// The person ticked or unticked a project of a computer, each by its key: the next request
    /// runs on that computer.
    pub on_toggle: Toggle,
    /// The person chose no folder, on the first computer: this one, where it is a host.
    pub on_none: Nowhere,
    /// The person asked for a project of a computer to be forgotten. Its folder is left alone.
    pub on_remove: Remove,
    /// The person asked to add a folder of this computer's. `None` where that cannot be asked: a
    /// folder is picked on the host's own screen.
    pub on_add: Option<Add>,
    /// The person asked to add another computer.
    pub on_add_computer: AddComputer,
}

impl<Computers, Toggle, Nowhere, Remove, Add, AddComputer>
    WherePicker<Computers, Toggle, Nowhere, Remove, Add, AddComputer>
where
    Computers: Fn() -> Vec<Computer> + Copy + 'static,
    Toggle: Fn(&SharedString, &SharedString) + Copy + 'static,
    Nowhere: Fn() + Copy + 'static,
    Remove: Fn(&SharedString, &SharedString) + Copy + 'static,
    Add: Fn() + Copy + 'static,
    AddComputer: Fn() + Copy + 'static,
{
    /// The picker, opening from `button` (the where chip) and staying open while projects are
    /// ticked. Choosing another computer, or asking for another, closes it.
    pub fn build(self, button: ButtonElement) -> impl IntoElement {
        let Self { computers, on_toggle, on_none, on_remove, on_add, on_add_computer } = self;
        let listed = signal(false);
        let several = move || computers().len() > 1;
        let list = move || {
            // One computer's projects, each a row with its tick and a way to forget it.
            let places = move |computer: ReadSignal<Computer>| {
                let at = computer.with_untracked(|computer| computer.key.clone());
                let project = move |place: ReadSignal<Place>, _| {
                    let key = place.with_untracked(|place| place.key.clone());
                    let (on, pressed, removed) = (at.clone(), key.clone(), key);
                    let gone_from = on.clone();
                    let glyph =
                        if place.with_untracked(|place| place.repository) { Icon::Branch } else { Icon::Folder };
                    let ticked = move || computer.with(|computer| computer.chosen) && place.with(|place| place.chosen);
                    let tick = view()
                        .size(px(18.0))
                        .text_color(|| tokens::ink(Ink::Live))
                        .style_when(move || !ticked(), |s| s.opacity(0.0))
                        .child(icon(Icon::Check, 18.0));
                    let path = path_line(move || place.with(|place| place.path.clone()));
                    view()
                        .flex_row()
                        .items_center()
                        .gap_0p5()
                        .child(
                            tile_row(glyph, move || place.with(|place| place.name.clone()), path, tick)
                                .accessibility_label(move || {
                                    let name = place.with(|place| place.name.clone());
                                    Some(SharedString::from(if ticked() {
                                        format!("{name}, chosen")
                                    } else {
                                        name.to_string()
                                    }))
                                })
                                .on_press(move || {
                                    // Another computer's folder takes the Line there: the list
                                    // has done its part.
                                    if !computer.with_untracked(|computer| computer.chosen) {
                                        listed.set(false);
                                    }
                                    on_toggle(&on, &pressed);
                                }),
                        )
                        .child(
                            small_icon_button(Icon::Close, move || {
                                SharedString::from(format!("Remove {}", place.with(|place| place.name.clone())))
                            })
                            .on_press(move || on_remove(&gone_from, &removed)),
                        )
                };
                view().gap_0p5().child(each(
                    move || computer.with(|computer| computer.places.clone()),
                    |place: &Place| place.key.clone(),
                    project,
                ))
            };
            // Where there are several, each computer with folders is named over them, with
            // whether it is heard.
            let named = move |computer: ReadSignal<Computer>| {
                let name = move || computer.with(|computer| computer.name.clone());
                let says = move || computer.with(|computer| computer.says.clone());
                let here = move || computer.with(|computer| computer.here);
                let head = view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_1p5()
                    .pt_2()
                    .pb_1()
                    .child(dot(here))
                    .child(
                        label(name, Type::Meta)
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(label(says, Type::Micro).text_color(|| theme().muted_foreground));
                view().gap_0p5().child(head).child(places(computer))
            };
            let computer = move |computer: ReadSignal<Computer>, _| {
                if several() { named(computer).into_element() } else { places(computer).into_element() }
            };
            // Only those with folders: one is chosen by a folder of its.
            let shown = move || {
                let all = computers();
                let several = all.len() > 1;
                all.into_iter().filter(|computer| !several || !computer.places.is_empty()).collect::<Vec<_>>()
            };
            // One way to have no folder, on the first computer: this one, where it is a host.
            // Work for another computer with no folder of its goes by this one's agent, which
            // asks that computer to do it.
            let nowhere = when(several, move || {
                let none = move || {
                    computers()
                        .first()
                        .is_some_and(|first| first.chosen && first.places.iter().all(|place| !place.chosen))
                };
                let tick = view()
                    .size(px(18.0))
                    .text_color(|| tokens::ink(Ink::Live))
                    .style_when(move || !none(), |s| s.opacity(0.0))
                    .child(icon(Icon::Check, 18.0));
                let row = tile_row(Icon::Folder, "No folder", None::<View>, tick)
                    .accessibility_label(move || {
                        Some(SharedString::from(if none() { "No folder, chosen" } else { "No folder" }))
                    })
                    .on_press(move || {
                        listed.set(false);
                        on_none();
                    });
                // As wide as a folder's way to be forgotten, so the ticks stand in one column.
                view().flex_row().items_center().gap_0p5().child(row).child(view().size(px(28.0)).flex_shrink_0())
            });
            let none = when(
                move || computers().iter().all(|computer| computer.places.is_empty()),
                || {
                    label(
                        "No projects yet. A project is a folder you already have. Tern works in it where it is.",
                        Type::Step,
                    )
                    .px_1p5()
                    .pb_1p5()
                    .text_pretty()
                    .text_color(|| theme().muted_foreground)
                },
            );
            let add = on_add
                .map(|on_add| tile_row(Icon::Plus, "Add a folder\u{2026}", None::<View>, view()).on_press(on_add));
            let add_computer = when(several, move || {
                tile_row(Icon::Plus, "Add a computer\u{2026}", None::<View>, view()).on_press(move || {
                    listed.set(false);
                    on_add_computer();
                })
            });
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
                    label("Where to work", Type::Meta)
                        .px_1p5()
                        .py_1p5()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(|| theme().muted_foreground),
                )
                .child(nowhere)
                .child(none)
                .child(each(shown, |computer: &Computer| computer.key.clone(), computer))
                .child(view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border))
                .child(add)
                .child(add_computer)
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
