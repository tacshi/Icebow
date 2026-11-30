use nsh_base::{ButtonElement, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{Size, TILE, Variant, button, glyph_tile, small_icon_button, tile_row},
    icons::{Icon, icon},
    status::{Reach, computer_glyph, project_mark},
    text::{Type, label, path_line},
    tokens::{self, Corner, Ink},
};

const SECTIONS: f32 = 420.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub name: SharedString,
    pub path: SharedString,
    pub repository: bool,
    pub project: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Listing {
    pub at: Option<SharedString>,
    pub up: Option<SharedString>,
    pub folders: Vec<Folder>,
    pub unreadable: Option<SharedString>,
}

#[derive(Clone, Copy)]
pub struct FolderBrowser<Said, Open, Take> {
    pub listing: Said,
    pub on_open: Open,
    pub on_take: Take,
}

fn named(path: &str) -> SharedString {
    let name = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().filter(|name| !name.is_empty());
    SharedString::from(name.unwrap_or(path).to_owned())
}

impl<Said, Open, Take> FolderBrowser<Said, Open, Take>
where
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    fn build(self, on_leave: impl Fn() + Copy + 'static) -> View {
        let Self { listing, on_open, on_take } = self;
        let at = move || listing().and_then(|listing| listing.at);
        let back = move || match listing() {
            Some(Listing { at: Some(_), up, .. }) => on_open(up),
            Some(Listing { at: None, .. }) | None => on_leave(),
        };
        let heading = move || at().map_or_else(|| SharedString::from("Choose a folder"), |at| named(&at));
        let top = view()
            .flex_row()
            .items_center()
            .gap_1()
            .px_0p5()
            .child(small_icon_button(Icon::Back, || "Back".into()).on_press(back))
            .child(
                label(heading, Type::Meta)
                    .number_of_lines(1)
                    .flex_1()
                    .min_w(px(0.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(|| theme().muted_foreground),
            );
        let folder = move |folder: ReadSignal<Folder>, _| {
            let path = folder.with_untracked(|folder| folder.path.clone());
            let glyph = if folder.with_untracked(|folder| folder.repository) { Icon::Branch } else { Icon::Folder };
            let under = when(
                move || folder.with(|folder| folder.project),
                || label("A project already", Type::Meta).text_color(|| theme().muted_foreground),
            );
            let opens = view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronRight, 16.0));
            tile_row(glyph_tile(glyph), move || folder.with(|folder| folder.name.clone()), under, opens)
                .on_press(move || on_open(Some(path.clone())))
        };
        let quiet = |says: SharedString| {
            label(says, Type::Step).px_1p5().py_1().text_pretty().text_color(|| theme().muted_foreground)
        };
        let body = dynamic(move || match listing() {
            None => quiet("Looking\u{2026}".into()).into_element(),
            Some(Listing { unreadable: Some(why), .. }) => quiet(why).into_element(),
            Some(Listing { folders, .. }) if folders.is_empty() => quiet("No folders in here.".into()).into_element(),
            Some(_) => {
                let folders = move || listing().map(|listing| listing.folders).unwrap_or_default();
                scroll()
                    .max_h(px(320.0))
                    .child(view().gap_0p5().child(each(folders, |folder: &Folder| folder.path.clone(), folder)))
                    .into_element()
            }
        });
        let take = when(
            move || at().is_some(),
            move || {
                let says = move || {
                    let already = listing().is_some_and(|listing| {
                        let at = listing.at.clone();
                        listing.up.is_some()
                            && at.is_some_and(|at| listing.folders.iter().any(|f| f.path == at && f.project))
                    });
                    SharedString::from(if already {
                        "Add it again".to_owned()
                    } else {
                        format!("Add {}", at().map(|at| named(&at)).unwrap_or_default())
                    })
                };
                view().pt_1().child(button(Variant::Primary, Size::Md, says).on_press(move || {
                    if let Some(at) = at() {
                        on_take(at);
                        on_leave();
                    }
                }))
            },
        );
        view().gap_1().child(top).child(body).child(take)
    }
}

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

pub struct WherePicker<Computers, Choose, Toggle, Remove, Add, Said, Open, Take> {
    pub computers: Computers,
    pub on_choose: Choose,
    pub on_toggle: Toggle,
    pub on_remove: Remove,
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
    on_remove: impl Fn(&SharedString, &SharedString) + Copy + 'static,
) -> View {
    let key = place.with_untracked(|place| place.key.clone());
    let (pressed, removed, from) = (key.clone(), key, computer.clone());
    let name = move || place.with(|place| place.name.clone());
    let ticked = move || place.with(|place| place.chosen);
    let mark = project_mark(&place.with_untracked(|place| place.name.clone()), TILE);
    let path = path_line(move || place.with(|place| place.path.clone()));
    let remove = small_icon_button(Icon::Close, move || SharedString::from(format!("Remove {}", name())))
        .on_press(move || on_remove(&from, &removed));
    view()
        .flex_row()
        .items_center()
        .gap_0p5()
        .child(
            tile_row(mark, name, path, tick(ticked))
                .accessibility_label(move || spoken(name(), ticked()))
                .on_press(move || on_toggle(&computer, &pressed)),
        )
        .child(remove)
}

impl<Computers, Choose, Toggle, Remove, Add, Said, Open, Take>
    WherePicker<Computers, Choose, Toggle, Remove, Add, Said, Open, Take>
where
    Computers: Fn() -> Vec<Computer> + Copy + 'static,
    Choose: Fn(&SharedString) + Copy + 'static,
    Toggle: Fn(&SharedString, &SharedString) + Copy + 'static,
    Remove: Fn(&SharedString, &SharedString) + Copy + 'static,
    Add: Fn() + Copy + 'static,
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    pub fn build(self, button: ButtonElement) -> impl IntoElement {
        let Self { computers, on_choose, on_toggle, on_remove, on_add, browser } = self;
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
                let place = move |place: ReadSignal<Place>, _| place_row(key.clone(), place, on_toggle, on_remove);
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
                .child(muted("Where to work", Type::Meta).px_1p5().py_1p5().font_weight(FontWeight::SEMIBOLD))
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
