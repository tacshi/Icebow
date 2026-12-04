use nsh_base::{ButtonElement, PopoverEvent, dialog, popover, theme};
use nsh_core::{ModalPresentation, SheetDetent, prelude::*};

use crate::ui::{
    button::{BarButton, TILE, focus_ring, glyph_tile, tile_row},
    icons::{Icon, icon},
    layout::{PageBar, keyed_search, stack, stacked},
    motion,
    settings::{FolderBrowser, Listing},
    status::{Reach, computer_glyph, project_mark},
    text::{STRONG, Type, label, path_line},
    tokens::{self, Corner, Ink},
};

const SECTIONS: f32 = 420.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Folders,
    Devices,
    Browsing,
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    computer_key: SharedString,
    computer_name: SharedString,
    place: Place,
}

impl Entry {
    fn id(&self) -> SharedString {
        format!("{}:{}", self.computer_key, self.place.key).into()
    }
}

pub struct WherePicker<Computers, Choose, Toggle, Add, Said, Open, Take> {
    pub computers: Computers,
    pub on_choose: Choose,
    pub on_toggle: Toggle,
    pub on_add: Add,
    pub browser: FolderBrowser<Said, Open, Take>,
    /// Whether the list is open: its chip opens it, and so may what else offers it.
    pub listed: Signal<bool>,
}

fn matches_place(place: &Place, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name = place.name.to_lowercase();
    let path = place.path.to_lowercase();
    trimmed.split_whitespace().all(|term| {
        let term = term.to_lowercase();
        name.contains(&term) || path.contains(&term)
    })
}

fn active_computer(computers: &[Computer]) -> Option<&Computer> {
    computers.iter().find(|computer| computer.chosen).or_else(|| computers.first())
}

/// Splits visible folder entries into `(active_device, other_devices)`.
/// When `query` is empty, only the active device's folders are returned;
/// when searching, matching folders from other devices are returned second.
fn visible_entries(computers: &[Computer], query: &str) -> (Vec<Entry>, Vec<Entry>) {
    let Some(active) = active_computer(computers) else {
        return (Vec::new(), Vec::new());
    };
    let searching = !query.trim().is_empty();
    let active_entries = active
        .places
        .iter()
        .filter(|place| matches_place(place, query))
        .map(|place| Entry {
            computer_key: active.key.clone(),
            computer_name: active.name.clone(),
            place: place.clone(),
        })
        .collect();
    if !searching {
        return (active_entries, Vec::new());
    }
    let other_entries = computers
        .iter()
        .filter(|computer| computer.key != active.key)
        .flat_map(|computer| {
            computer.places.iter().filter(|place| matches_place(place, query)).map(|place| Entry {
                computer_key: computer.key.clone(),
                computer_name: computer.name.clone(),
                place: place.clone(),
            })
        })
        .collect();
    (active_entries, other_entries)
}

fn folder_count(count: usize) -> String {
    match count {
        0 => "No folders".to_owned(),
        1 => "1 folder".to_owned(),
        n => format!("{n} folders"),
    }
}

fn computer_subtitle(says: &str, count: usize) -> SharedString {
    let folders = folder_count(count);
    if says.is_empty() { folders.into() } else { format!("{says} \u{00B7} {folders}").into() }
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

fn reach_dot(here: impl Fn() -> bool + 'static) -> View {
    view()
        .size(px(7.0))
        .flex_shrink_0()
        .rounded_full()
        .bg(move || if here() { tokens::ink(Ink::Live) } else { theme().muted_foreground.opacity(0.45) })
}

/// What opens the list of devices, named for the one chosen: a pill in the popover's head, a
/// row of its own in the phone's sheet.
fn switcher(
    name: impl Fn() -> SharedString + Copy + 'static,
    here: impl Fn() -> bool + Copy + 'static,
    on_open: impl Fn() + 'static,
) -> ButtonElement {
    let desktop = is_desktop();
    let switch = nsh_base::button()
        .test_id("where-device")
        .flex_row()
        .items_center()
        .rounded(|| tokens::corner(Corner::Small))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().muted.opacity(0.45))
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("Switch device, {}", name()))))
        .on_press(on_open);
    if desktop {
        return switch
            .flex_shrink_0()
            .gap_1p5()
            .h(px(26.0))
            .px_2()
            .child(reach_dot(here))
            .child(label(name, Type::Meta).font_weight(STRONG).number_of_lines(1).max_w(px(130.0)))
            .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronDown, 12.0)));
    }
    let named = view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .child(reach_dot(here))
        .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1));
    let switch_to = view()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .gap_1()
        .text_color(|| theme().muted_foreground)
        .child(muted("Switch", Type::Meta))
        .child(icon(Icon::ChevronRight, 14.0));
    switch.justify_between().gap_2().min_h(px(tokens::touch_target())).px_3().child(named).child(switch_to)
}

fn device_badge(name: SharedString) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py_0p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .child(muted(name, Type::Micro).number_of_lines(1))
}

fn computer_row(computer: ReadSignal<Computer>, on_pick: impl Fn(&SharedString) + Copy + 'static) -> ButtonElement {
    let key = computer.with_untracked(|computer| computer.key.clone());
    let ticked = move || computer.with(|computer| computer.chosen);
    let name = move || computer.with(|computer| computer.name.clone());
    let reach = move || if computer.with(|computer| computer.here) { Reach::Here } else { Reach::Away };
    let glyph =
        view().size(px(TILE)).flex_shrink_0().items_center().justify_center().child(computer_glyph(reach, 18.0));
    let subtitle =
        muted(move || computer.with(|computer| computer_subtitle(&computer.says, computer.places.len())), Type::Micro);
    tile_row(glyph, name, subtitle, tick(ticked))
        .style_when(move || computer.with(|computer| computer.chosen), |s| s.bg(|| theme().muted.opacity(0.6)))
        .accessibility_label(move || spoken(name(), ticked()))
        .on_press(move || on_pick(&key))
}

fn spoken_entry(name: SharedString, device: Option<&SharedString>, chosen: bool) -> Option<SharedString> {
    match device {
        Some(device) => spoken(format!("{name}, {device}").into(), chosen),
        None => spoken(name, chosen),
    }
}

/// A folder in the list; `focused` while the arrow keys are on it, when it scrolls into view.
fn entry_row(
    entry: ReadSignal<Entry>,
    other_device: bool,
    focused: impl Fn() -> bool + Copy + 'static,
    on_toggle: impl Fn(&SharedString, &SharedString) + Copy + 'static,
) -> ButtonElement {
    let (computer_key, place_key, place_name, computer_name) = entry.with_untracked(|entry| {
        (entry.computer_key.clone(), entry.place.key.clone(), entry.place.name.clone(), entry.computer_name.clone())
    });
    let name = move || entry.with(|entry| entry.place.name.clone());
    let ticked = move || entry.with(|entry| entry.place.chosen);
    let mark = project_mark(&place_name, TILE);
    let path = path_line(move || entry.with(|entry| entry.place.path.clone()));
    let spoken_device = other_device.then(|| computer_name.clone());
    let end = if other_device {
        view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1p5()
            .child(device_badge(computer_name))
            .child(tick(ticked))
    } else {
        tick(ticked)
    };
    let reach = element_ref();
    effect(move || {
        if focused() {
            reach.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest));
        }
    });
    tile_row(mark, name, path, end)
        .element_ref(&reach)
        .style_when(focused, |s| s.bg(|| theme().muted))
        .accessibility_label(move || spoken_entry(name(), spoken_device.as_ref(), ticked()))
        .on_press(move || on_toggle(&computer_key, &place_key))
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
    pub fn build(self, button: ButtonElement) -> AnyElement {
        let Self { computers, on_choose, on_toggle, on_add, browser, listed } = self;
        let mode = signal(Mode::Folders);
        let query = signal(String::new());
        let highlighted = signal(0usize);
        let navigated = signal(false);
        // Escape cleared what was typed: the popover, which may hear the same key, stays open.
        let escaped = signal(false);
        let several = move || computers().len() > 1;
        let chosen = move || {
            let list = computers();
            active_computer(&list).cloned()
        };
        let filtered = computed(move || {
            let list = computers();
            query.with(|query| visible_entries(&list, query))
        });
        let total_len = move || filtered.with(|(active, other)| active.len() + other.len());
        let clear_search = move || {
            query.set(String::new());
            highlighted.set(0);
            navigated.set(false);
        };
        let reset = move || {
            mode.set(Mode::Folders);
            clear_search();
        };
        let searching = move || !query.with(String::is_empty);
        // The highlight shows once something is typed or the arrow keys moved it; Enter takes it
        // only then.
        let show_highlight = move || searching() || navigated.get();
        // A folder on another device makes that device the chosen one, which moves the folder up to
        // the first section: the highlight goes with it.
        let toggle = move |computer: &SharedString, place: &SharedString| {
            on_toggle(computer, place);
            let id = format!("{computer}:{place}");
            let at = filtered
                .with_untracked(|(active, other)| active.iter().chain(other).position(|e| e.id().as_str() == id));
            highlighted.set(at.unwrap_or(0));
        };
        let add = move || match chosen() {
            Some(computer) if computer.browsed => {
                (browser.on_open)(None);
                mode.set(Mode::Browsing);
            }
            Some(_) => on_add(),
            None => {}
        };
        let on_key = move |key: &str| match key {
            "ArrowDown" | "ArrowUp" => {
                let len = total_len();
                if len == 0 {
                    return;
                }
                let at = highlighted.get_untracked();
                // The first press shows the highlight where it starts, on the first folder.
                let to = match (show_highlight(), key) {
                    (false, _) => 0,
                    (true, "ArrowDown") => (at + 1).min(len - 1),
                    (true, _) => at.saturating_sub(1),
                };
                highlighted.set(to);
                navigated.set(true);
            }
            "Enter" if show_highlight() => {
                let at = highlighted.get_untracked();
                let picked = filtered.with_untracked(|(active, other)| active.iter().chain(other).nth(at).cloned());
                if let Some(entry) = picked {
                    toggle(&entry.computer_key, &entry.place.key);
                }
            }
            "Escape" if searching() => {
                clear_search();
                escaped.set(true);
            }
            _ => {}
        };

        let folders_view = move || {
            let has_any_places = move || computers().iter().any(|computer| !computer.places.is_empty());
            let active_entries = move || filtered.with(|(active, _)| active.clone());
            let other_entries = move || filtered.with(|(_, other)| other.clone());
            let active_len = move || filtered.with(|(active, _)| active.len());

            let active_name = move || chosen().map(|computer| computer.name).unwrap_or_default();
            let active_here = move || chosen().is_some_and(|computer| computer.here);
            let open_devices = move || mode.set(Mode::Devices);

            let header = if is_desktop() {
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_1p5()
                    .py_1()
                    .child(muted("Where to work", Type::Meta).font_weight(STRONG))
                    .child(when(several, move || switcher(active_name, active_here, open_devices)))
                    .into_element()
            } else {
                when(several, move || view().pb_1().child(switcher(active_name, active_here, open_devices)))
                    .into_element()
            };

            let search_bar = when(has_any_places, move || {
                let typed = move || query.get();
                let on_type = move |text: String| {
                    query.set(text);
                    highlighted.set(0);
                    escaped.set(false);
                };
                // On a phone the keyboard would cover the list as the sheet opens.
                view().mx_1().mb_1().child(keyed_search(
                    element_ref(),
                    "Search folders",
                    typed,
                    on_type,
                    clear_search,
                    on_key,
                    is_desktop(),
                ))
            });

            let active_list = each(
                active_entries,
                |entry: &Entry| entry.id(),
                move |entry: ReadSignal<Entry>, at: ReadSignal<usize>| {
                    entry_row(entry, false, move || show_highlight() && highlighted.get() == at.get(), toggle)
                },
            );
            let other_section = when(
                move || filtered.with(|(_, other)| !other.is_empty()),
                move || {
                    view()
                        .gap_0p5()
                        .child(when(move || active_len() > 0, rule))
                        .child(muted("Other devices", Type::Micro).font_weight(STRONG).px_1p5().py_0p5())
                        .child(each(
                            other_entries,
                            |entry: &Entry| entry.id(),
                            move |entry: ReadSignal<Entry>, at: ReadSignal<usize>| {
                                let focused = move || show_highlight() && highlighted.get() == active_len() + at.get();
                                entry_row(entry, true, focused, toggle)
                            },
                        ))
                },
            );

            let empty = when(
                move || total_len() == 0,
                move || {
                    let says = move || empty_says(searching(), several().then(active_name));
                    muted(says, Type::Step).px_1p5().py_1p5().text_pretty()
                },
            );

            let on = when(several, move || muted(active_name, Type::Meta));
            let adding = view()
                .child(rule())
                .child(tile_row(glyph_tile(Icon::Plus), "Add a folder\u{2026}", on, view()).on_press(add));

            view()
                .gap_0p5()
                .child(header)
                .child(search_bar)
                .child(empty)
                .child(
                    scroll()
                        .max_h(px(SECTIONS))
                        .label("Where to work")
                        .child(view().gap_0p5().child(active_list).child(other_section)),
                )
                .child(adding)
        };

        let devices_view = move || {
            let pick = move |key: &SharedString| {
                on_choose(key);
                reset();
            };
            let back = nsh_base::button()
                .test_id("where-devices-back")
                .flex_row()
                .items_center()
                .gap_1()
                .px_1p5()
                .py_1()
                .rounded(|| tokens::corner(Corner::Small))
                .text_color(|| theme().foreground)
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| theme().muted))
                .focus_visible(focus_ring)
                .accessibility_label("Back to folders")
                .on_press(move || mode.set(Mode::Folders))
                .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronLeft, 15.0)))
                .child(label("Devices", Type::Step).font_weight(STRONG));

            view().gap_0p5().child(view().flex_row().items_center().child(back)).child(rule()).child(
                scroll().max_h(px(SECTIONS)).label("Devices").child(view().gap_0p5().child(each(
                    computers,
                    |computer: &Computer| computer.key.clone(),
                    move |computer: ReadSignal<Computer>, _| computer_row(computer, pick),
                ))),
            )
        };

        let shown = move || {
            dynamic(move || match mode.get() {
                Mode::Folders => folders_view().into_element(),
                Mode::Devices => devices_view().into_element(),
                Mode::Browsing => browser.build(move || mode.set(Mode::Folders)).into_element(),
            })
        };
        if !is_desktop() {
            return sheet(button, listed, mode, reset, shown).into_element();
        }
        let list = move || {
            let shown = shown();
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
        crate::ui::motion::animate_popover(
            popover()
                .open(move || Some(listed.get()))
                // Escape clears what is typed first, and only then closes the popover.
                .close_on_escape(move || !searching() && !escaped.get())
                .on_open_change(move |event: &PopoverEvent| match event {
                    PopoverEvent::OpenChange(open, _) => {
                        listed.set(*open);
                        if !*open {
                            reset();
                        }
                    }
                    PopoverEvent::Cancel => {
                        if searching() {
                            clear_search();
                        }
                        escaped.set(false);
                    }
                    _ => {}
                })
                .placement(Placement::Top)
                .align(Align::Start)
                .offset(px(8.0))
                .margin(px(tokens::MARGIN))
                .trigger(button)
                .child(dynamic(list)),
            Placement::Top,
            Align::Start,
        )
        .into_element()
    }
}

/// What the folder list says with nothing in it: whether something is typed, and the chosen
/// device's name when there are several.
fn empty_says(searching: bool, device: Option<SharedString>) -> SharedString {
    match (searching, device) {
        (true, _) => "No matching folders.".into(),
        (false, Some(device)) => format!("No folders on {device} yet.").into(),
        (false, None) => "No projects yet.".into(),
    }
}

/// On a phone or a tablet the picker is the system's sheet, resting at
/// half the screen or all of it, under a bar of its own.
fn sheet<E: IntoElement>(
    button: ButtonElement,
    listed: Signal<bool>,
    mode: Signal<Mode>,
    reset: impl Fn() + Copy + 'static,
    shown: impl Fn() -> E + Copy + 'static,
) -> impl IntoElement {
    let close = move || {
        listed.set(false);
        reset();
    };
    // The list of devices has its own way back in the sheet, named Devices.
    let title = move || {
        SharedString::from(match mode.get() {
            Mode::Folders | Mode::Devices => "Where to work",
            Mode::Browsing => "Add a folder",
        })
    };
    let sheet = move || {
        let done = BarButton::new("done-choosing", Icon::Check, "checkmark", || "Done".into(), close);
        let keyboard = || keyboard_height().0 > 0.0;
        let body = view().flex_1().min_h(px(0.0)).pb_keyboard().child(
            view()
                .flex_1()
                .min_h(px(0.0))
                .px_safe_area()
                .pb_safe_area()
                .style_when(keyboard, |s| s.pb(px(0.0)))
                .child(view().p_4().child(shown())),
        );
        let page = stacked("where", Some(PageBar::new(title).trail([done])), || {}, body);
        dialog()
            .presentation(ModalPresentation::FormSheet)
            .detents(vec![SheetDetent::Medium, SheetDetent::Large])
            .grabber(true)
            .on_cancel(close)
            .child(stack(page, None::<View>))
    };
    view().child(button.on_press(move || listed.set(true))).child(when(move || listed.get(), sheet))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_computers() -> Vec<Computer> {
        vec![
            Computer {
                key: "pc".into(),
                name: "ROCKYPC".into(),
                here: true,
                says: "Connected".into(),
                chosen: true,
                browsed: false,
                places: vec![
                    Place {
                        key: "p1".into(),
                        name: "Gannet".into(),
                        path: "C:/Code/Gannet".into(),
                        repository: true,
                        chosen: true,
                    },
                    Place {
                        key: "p2".into(),
                        name: "Leaflet".into(),
                        path: "C:/Code/Leaflet".into(),
                        repository: true,
                        chosen: false,
                    },
                ],
            },
            Computer {
                key: "mac".into(),
                name: "This Mac".into(),
                here: true,
                says: "".into(),
                chosen: false,
                browsed: true,
                places: vec![
                    Place {
                        key: "m1".into(),
                        name: "Gannet".into(),
                        path: "~/Code/personal/rust/Gannet".into(),
                        repository: true,
                        chosen: false,
                    },
                    Place {
                        key: "m2".into(),
                        name: "MirrorPhone".into(),
                        path: "~/Code/personal/swift/MirrorPhone".into(),
                        repository: true,
                        chosen: false,
                    },
                ],
            },
        ]
    }

    #[test]
    fn visible_entries_scopes_to_active_device_and_searches_across_devices() {
        let computers = sample_computers();

        // Empty query shows only the active device's folders.
        let (active, other) = visible_entries(&computers, "");
        assert_eq!(active.len(), 2);
        assert!(active.iter().all(|e| e.computer_key == "pc"));
        assert!(other.is_empty());

        // Query matching both devices splits into active first, then other devices.
        let (active, other) = visible_entries(&computers, "gan");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].computer_name, "ROCKYPC");
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].computer_name, "This Mac");

        // Query matching path on another device finds it under other devices.
        let (active, other) = visible_entries(&computers, "swift mirror");
        assert!(active.is_empty());
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].place.name, "MirrorPhone");
        assert_eq!(other[0].computer_name, "This Mac");
    }

    #[test]
    fn computer_subtitle_combines_status_and_folder_count() {
        assert_eq!(computer_subtitle("", 0), "No folders");
        assert_eq!(computer_subtitle("", 1), "1 folder");
        assert_eq!(computer_subtitle("Connected", 3), "Connected \u{00B7} 3 folders");
    }

    #[test]
    fn empty_list_says_why() {
        assert_eq!(empty_says(true, Some("ROCKYPC".into())), "No matching folders.");
        assert_eq!(empty_says(false, Some("ROCKYPC".into())), "No folders on ROCKYPC yet.");
        assert_eq!(empty_says(false, None), "No projects yet.");
    }

    #[component]
    fn PickerBench() -> impl IntoElement {
        let computers = signal(sample_computers());
        let listed = signal(false);

        let on_choose = move |computer_key: &SharedString| {
            let target = computer_key.clone();
            computers.update(|list| {
                for c in list.iter_mut() {
                    c.chosen = c.key == target;
                }
            });
        };
        let on_toggle = move |computer_key: &SharedString, place_key: &SharedString| {
            let ckey = computer_key.clone();
            let pkey = place_key.clone();
            computers.update(|list| {
                for c in list.iter_mut() {
                    c.chosen = c.key == ckey;
                    if c.key == ckey {
                        for p in c.places.iter_mut() {
                            if p.key == pkey {
                                p.chosen = !p.chosen;
                            }
                        }
                    }
                }
            });
        };

        let content = move || {
            let trigger = nsh_base::button().test_id("open-where").child(text(move || {
                computers.with(|list| {
                    let active = active_computer(list).map(|c| c.name.as_str()).unwrap_or("");
                    SharedString::from(format!("Where: {active}"))
                })
            }));

            let picker = WherePicker {
                computers: move || computers.get(),
                on_choose,
                on_toggle,
                on_add: || {},
                browser: FolderBrowser { listing: || None, on_open: |_| {}, on_take: |_| {} },
                listed,
            };

            view().size_full().p_6().items_start().justify_end().child(picker.build(trigger))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn where_picker_swaps_devices_and_searches_across_devices() {
        let mut app = bench();
        // Default view shows only ROCKYPC's folders, not This Mac's.
        app.wait_for("label:Leaflet").unwrap();
        assert_eq!(app.screen().count("label:MirrorPhone").unwrap(), 0);

        // Tap the device pill to swap in the Devices view, then switch to This Mac.
        app.press("id:where-device").unwrap();
        app.wait_for("label:ROCKYPC, chosen").unwrap();
        app.wait_for("label:This Mac").unwrap();
        app.press("label:This Mac").unwrap();

        // Returns to folder list scoped to This Mac.
        app.wait_for("label:MirrorPhone").unwrap();
        assert_eq!(app.screen().count("label:Leaflet").unwrap(), 0);

        // Cross-device search finds Leaflet on ROCKYPC while viewing This Mac.
        app.type_text("label:Search folders", "leaf").unwrap();
        app.wait_for("text:Other devices").unwrap();
        app.wait_for("label:Leaflet, ROCKYPC").unwrap();

        // Clicking it switches to ROCKYPC and toggles Leaflet on.
        app.press("label:Leaflet, ROCKYPC").unwrap();
        app.wait_for("label:Leaflet, chosen").unwrap();
        app.wait_for("text:Where: ROCKYPC").unwrap();

        // Clear search returns to ROCKYPC's full list.
        app.press("label:Stop searching").unwrap();
        app.wait_for("label:Gannet, chosen").unwrap();
        app.wait_for("label:Leaflet, chosen").unwrap();
    }

    fn bench() -> nsh_testing::Headless {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<PickerBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(800.0), height: px(600.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("id:open-where").unwrap();
        app.press("id:open-where").unwrap();
        app.wait_for("label:Gannet, chosen").unwrap();
        app
    }

    #[test]
    fn where_picker_enter_takes_only_the_highlighted_folder() {
        let mut app = bench();

        // Nothing is highlighted before anything is typed, so Enter leaves the folders as they are.
        app.submit("label:Search folders").unwrap();
        app.wait_for("label:Gannet, chosen").unwrap();
        app.wait_for("label:Leaflet").unwrap();

        // Typing highlights the first match, MirrorPhone on This Mac: Enter takes it and makes This
        // Mac the chosen device; the field keeps the keyboard, and the highlight follows the folder,
        // so Enter again lets it go.
        app.type_text("label:Search folders", "mirror").unwrap();
        app.wait_for("label:MirrorPhone, This Mac").unwrap();
        app.submit("label:Search folders").unwrap();
        app.wait_for("text:Where: This Mac").unwrap();
        app.wait_for("label:MirrorPhone, chosen").unwrap();
        app.submit("label:Search folders").unwrap();
        app.wait_for("label:MirrorPhone").unwrap();
        assert_eq!(app.screen().count("label:MirrorPhone, chosen").unwrap(), 0);
    }
}
