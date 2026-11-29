//! Where to work: the folders of the computer the Line speaks to, as one checklist opened from
//! the Line's where chip (DESIGN.md, "The `ui` layer"). Which computer that is, is chosen in the
//! bar.

use nsh_base::{ButtonElement, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{small_icon_button, tile_row},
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

/// What the picker needs from its screen.
pub struct WherePicker<Places, Toggle, Remove, Add> {
    /// The computer's projects, in the order they were added.
    pub places: Places,
    /// The person ticked or unticked one, by its key.
    pub on_toggle: Toggle,
    /// The person asked for one to be forgotten. Its folder is left alone.
    pub on_remove: Remove,
    /// The person asked to add a folder. `None` where that cannot be asked: a folder is picked
    /// on its computer's own screen.
    pub on_add: Option<Add>,
}

impl<Places, Toggle, Remove, Add> WherePicker<Places, Toggle, Remove, Add>
where
    Places: Fn() -> Vec<Place> + Copy + 'static,
    Toggle: Fn(&SharedString) + Copy + 'static,
    Remove: Fn(&SharedString) + Copy + 'static,
    Add: Fn() + Copy + 'static,
{
    /// The picker, opening from `button` (the where chip) and staying open while projects are
    /// ticked.
    pub fn build(self, button: ButtonElement) -> impl IntoElement {
        let Self { places, on_toggle, on_remove, on_add } = self;
        let listed = signal(false);
        let list = move || {
            // Each project a row with its tick and a way to forget it.
            let project = move |place: ReadSignal<Place>, _| {
                let key = place.with_untracked(|place| place.key.clone());
                let (pressed, removed) = (key.clone(), key);
                let glyph = if place.with_untracked(|place| place.repository) { Icon::Branch } else { Icon::Folder };
                let ticked = move || place.with(|place| place.chosen);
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
                            .on_press(move || on_toggle(&pressed)),
                    )
                    .child(
                        small_icon_button(Icon::Close, move || {
                            SharedString::from(format!("Remove {}", place.with(|place| place.name.clone())))
                        })
                        .on_press(move || on_remove(&removed)),
                    )
            };
            let none = when(
                move || places().is_empty(),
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
            let add = on_add.map(|on_add| {
                view()
                    .child(view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border))
                    .child(tile_row(Icon::Plus, "Add a folder\u{2026}", None::<View>, view()).on_press(on_add))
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
                .child(none)
                .child(view().gap_0p5().child(each(places, |place: &Place| place.key.clone(), project)))
                .child(add)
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
