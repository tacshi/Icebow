use nsh_base::{ButtonElement, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{TILE, glyph_tile, tile_row},
    icons::{Icon, icon},
    settings::{FolderBrowser, Listing},
    status::{Reach, computer_glyph, project_mark},
    text::{STRONG, Type, label, path_line},
    tokens::{self, Corner, Ink},
};

const SECTIONS: f32 = 420.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub key: SharedString,
    pub name: SharedString,
    pub path: SharedString,
    pub repository: bool,
    pub chosen: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Computer {
    pub key: SharedString,
    pub name: SharedString,
    pub here: bool,
    pub says: SharedString,
    pub chosen: bool,
    pub browsed: bool,
    pub places: Vec<Place>,
}

pub struct WherePicker<Computers, Choose, Toggle, Add, Said, Open, Take> {
    pub computers: Computers,
    pub on_choose: Choose,
    pub on_toggle: Toggle,
    pub on_add: Add,
    pub browser: FolderBrowser<Said, Open, Take>,
}

fn tick(ticked: impl Fn() -> bool + 'static) -> View {
    view()
        .size(px(18.0))
        .text_color(|| tokens::ink(Ink::Live))
        .style_when(move || !ticked(), |s| s.opacity(0.0))
        .child(icon(Icon::Check, 18.0))
}

fn muted(says: impl IntoReactive<SharedString>, kind: Type) -> Text {
    label(says, kind).text_color(|| theme().muted_foreground)
}

fn rule() -> View {
    view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border)
}

fn spoken(name: SharedString, chosen: bool) -> Option<SharedString> {
    Some(if chosen { format!("{name}, chosen").into() } else { name })
}

fn computer_row(computer: ReadSignal<Computer>, on_choose: impl Fn(&SharedString) + Copy + 'static) -> ButtonElement {
    let key = computer.with_untracked(|computer| computer.key.clone());
    let ticked = move || computer.with(|computer| computer.chosen);
    let name = move || computer.with(|computer| computer.name.clone());
    let reach = move || if computer.with(|computer| computer.here) { Reach::Here } else { Reach::Away };
    let glyph =
        view().size(px(TILE)).flex_shrink_0().items_center().justify_center().child(computer_glyph(reach, 18.0));
    let says = when(
        move || computer.with(|computer| !computer.says.is_empty()),
        move || muted(move || computer.with(|computer| computer.says.clone()), Type::Micro),
    );
    tile_row(glyph, name, says, tick(ticked))
        .accessibility_label(move || spoken(name(), ticked()))
        .on_press(move || on_choose(&key))
}

fn place_row(
    computer: SharedString,
    place: ReadSignal<Place>,
    on_toggle: impl Fn(&SharedString, &SharedString) + Copy + 'static,
) -> ButtonElement {
    let key = place.with_untracked(|place| place.key.clone());
    let name = move || place.with(|place| place.name.clone());
    let ticked = move || place.with(|place| place.chosen);
    let mark = project_mark(&place.with_untracked(|place| place.name.clone()), TILE);
    let path = path_line(move || place.with(|place| place.path.clone()));
    tile_row(mark, name, path, tick(ticked))
        .accessibility_label(move || spoken(name(), ticked()))
        .on_press(move || on_toggle(&computer, &key))
}

impl<Computers, Choose, Toggle, Add, Said, Open, Take> WherePicker<Computers, Choose, Toggle, Add, Said, Open, Take>
where
    Computers: Fn() -> Vec<Computer> + Copy + 'static,
    Choose: Fn(&SharedString) + Copy + 'static,
    Toggle: Fn(&SharedString, &SharedString) + Copy + 'static,
    Add: Fn() + Copy + 'static,
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    pub fn build(self, button: ButtonElement) -> impl IntoElement {
        let Self { computers, on_choose, on_toggle, on_add, browser } = self;
        let listed = signal(false);
        let browsing = signal(false);
        let several = move || computers().len() > 1;
        let chosen = move || computers().into_iter().find(|computer| computer.chosen);
        let add = move || match chosen() {
            Some(computer) if computer.browsed => {
                (browser.on_open)(None);
                browsing.set(true);
            }
            Some(_) => on_add(),
            None => {}
        };
        let checklist = move || {
            let section = move |computer: ReadSignal<Computer>, at: ReadSignal<usize>| {
                let key = computer.with_untracked(|computer| computer.key.clone());
                let places = move || computer.with(|computer| computer.places.clone());
                let place = move |place: ReadSignal<Place>, _| place_row(key.clone(), place, on_toggle);
                let head = when(several, move || {
                    view().child(when(move || at.get() > 0, rule)).child(computer_row(computer, on_choose))
                });
                let listed = view().gap_0p5().style_when(several, |s| s.pl_3()).child(each(
                    places,
                    |place: &Place| place.key.clone(),
                    place,
                ));
                view().gap_0p5().child(head).child(listed)
            };
            let none = when(
                move || computers().iter().all(|computer| computer.places.is_empty()),
                || {
                    muted(
                        "No projects yet. A project is a folder you already have. Tern works in it where it is.",
                        Type::Step,
                    )
                    .px_1p5()
                    .pb_1p5()
                    .text_pretty()
                },
            );
            let on = when(several, move || {
                muted(move || chosen().map(|computer| computer.name).unwrap_or_default(), Type::Meta)
            });
            let adding = view()
                .child(rule())
                .child(tile_row(glyph_tile(Icon::Plus), "Add a folder\u{2026}", on, view()).on_press(add));
            view()
                .gap_0p5()
                .child(muted("Where to work", Type::Meta).px_1p5().py_1p5().font_weight(STRONG))
                .child(none)
                .child(scroll().max_h(px(SECTIONS)).child(view().gap_0p5().child(each(
                    computers,
                    |computer: &Computer| computer.key.clone(),
                    section,
                ))))
                .child(adding)
        };
        let list = move || {
            let shown = dynamic(move || match browsing.get() {
                true => browser.build(move || browsing.set(false)).into_element(),
                false => checklist().into_element(),
            });
            view()
                .w(px(tokens::floating(320.0)))
                .p_1p5()
                .gap_0p5()
                .rounded(|| tokens::corner(Corner::Large))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().card)
                .shadow_lg()
                .child(shown)
        };
        popover()
            .open(move || Some(listed.get()))
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    listed.set(*open);
                    if !*open {
                        browsing.set(false);
                    }
                }
            })
            .placement(Placement::Top)
            .align(Align::Start)
            .offset(px(8.0))
            .margin(px(tokens::MARGIN))
            .trigger(button)
            .child(dynamic(list))
    }
}
