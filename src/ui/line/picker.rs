use nsh_base::{ButtonElement, PopoverEvent, popover, theme};
use nsh_core::prelude::*;

use crate::ui::{
    button::{Size, TILE, Variant, button, glyph_tile, small_icon_button, tile_row},
    icons::{Icon, icon},
    status::project_mark,
    text::{Type, label, path_line},
    tokens::{self, Corner, Ink},
};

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

pub enum Adding<Add, Said, Open, Take> {
    Here(Add),
    There(FolderBrowser<Said, Open, Take>),
}

pub struct WherePicker<Places, Toggle, Remove, Add, Said, Open, Take> {
    pub places: Places,
    pub on_toggle: Toggle,
    pub on_remove: Remove,
    pub adding: Adding<Add, Said, Open, Take>,
}

impl<Places, Toggle, Remove, Add, Said, Open, Take> WherePicker<Places, Toggle, Remove, Add, Said, Open, Take>
where
    Places: Fn() -> Vec<Place> + Copy + 'static,
    Toggle: Fn(&SharedString) + Copy + 'static,
    Remove: Fn(&SharedString) + Copy + 'static,
    Add: Fn() + Copy + 'static,
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    pub fn build(self, button: ButtonElement) -> impl IntoElement {
        let Self { places, on_toggle, on_remove, adding } = self;
        let listed = signal(false);
        let browsing = signal(false);
        let (on_add, browser) = match adding {
            Adding::Here(add) => (Some(add), None),
            Adding::There(browser) => (None, Some(browser)),
        };
        let on_add = move || match (on_add, browser) {
            (Some(add), _) => add(),
            (None, Some(browser)) => {
                (browser.on_open)(None);
                browsing.set(true);
            }
            (None, None) => {}
        };
        let checklist = move || {
            let project = move |place: ReadSignal<Place>, _| {
                let key = place.with_untracked(|place| place.key.clone());
                let (pressed, removed) = (key.clone(), key);
                let mark = project_mark(&place.with_untracked(|place| place.name.clone()), TILE);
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
                        tile_row(mark, move || place.with(|place| place.name.clone()), path, tick)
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
            let add = view()
                .child(view().h(px(1.0)).mx_1p5().my_1().bg(|| theme().border))
                .child(tile_row(glyph_tile(Icon::Plus), "Add a folder\u{2026}", None::<View>, view()).on_press(on_add));
            view()
                .gap_0p5()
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
        let list = move || {
            let shown = dynamic(move || match (browser, browsing.get()) {
                (Some(browser), true) => browser.build(move || browsing.set(false)).into_element(),
                _ => checklist().into_element(),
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
