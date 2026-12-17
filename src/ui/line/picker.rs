use std::rc::Rc;

use nsh_base::{ButtonElement, PopoverEvent, dialog, popover, theme};
use nsh_core::{
    ModalPresentation, SheetDetent,
    keymap::When,
    platform::{Idiom, Os},
    prelude::*,
};

use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{BarButton, NavFocusable, TILE, focus_ring, glyph_tile, hint_on, picked_tile_row, tile_row},
        chip::machine_chip,
        icons::{Icon, icon, icon_of},
        layout::{PageBar, keyed_search, stack, stacked},
        motion,
        settings::projects::{FolderBrowser, Listing},
        status::{Reach, computer_glyph, project_mark},
        text::{STRONG, Type, label, path_line},
        tokens::{self, Corner, Ink},
    },
};

const SECTIONS: f32 = 420.0;
const MAX_INLINE_MACHINES: usize = 3;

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
pub struct ChatMachine {
    pub key: SharedString,
    pub name: SharedString,
    pub here: bool,
    pub says: SharedString,
    pub chosen: bool,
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

pub struct WherePicker<Computers, Choose, Pick, Toggle, Chat, Add, Said, Open, Take> {
    pub computers: Computers,
    pub on_choose: Choose,
    /// Replaces the chosen folders with just this one (and switches to its device if needed).
    pub on_pick: Pick,
    /// Adds or removes this folder on the active device without closing the picker.
    pub on_toggle: Toggle,
    /// Clears chosen folders on the active device so the next session runs without a project.
    pub on_chat: Chat,
    pub on_add: Add,
    pub browser: FolderBrowser<Said, Open, Take>,
    /// Whether the list is open: its chip opens it, and so may what else offers it.
    pub listed: Signal<bool>,
}

/// Direct 1-click machine picker attached to the split `machine_chip` under the composer when
/// multiple paired computers exist.
pub struct MachinePicker<Computers, Choose> {
    pub computers: Computers,
    pub on_choose: Choose,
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
    let on_open = Rc::new(on_open);
    let on_open_remote = Rc::clone(&on_open);
    let switch = nsh_base::button()
        .test_id("where-device")
        .flex_row()
        .items_center()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted.opacity(0.75))
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted))
        .active(|s| s.bg(|| theme().border.opacity(0.65)))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(SharedString::from(format!("Switch device, {}", name()))))
        .on_press(move || on_open())
        .nav_focus_scoped(NavZone::Session, 0, 10, false, move || {
            on_open_remote();
            true
        });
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
        .child(label(name, Type::Step).flex_1().min_w(px(0.0)).font_weight(STRONG).number_of_lines(1));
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
    let key_remote = key.clone();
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
        .nav_focus_scoped(NavZone::Session, 1, 0, computer.with_untracked(|c| c.chosen), move || {
            on_pick(&key_remote);
            true
        })
}

fn spoken_entry(name: SharedString, device: Option<&SharedString>, chosen: bool) -> Option<SharedString> {
    match device {
        Some(device) => spoken(format!("{name}, {device}").into(), chosen),
        None => spoken(name, chosen),
    }
}

fn add_shortcut() -> &'static str {
    if os() == Os::MacOs { "\u{2318}\u{21B5}" } else { "Ctrl+\u{21B5}" }
}

/// A compact removable chip for a chosen folder shown above the list when multiple folders are
/// selected or when search hides an active selection.
fn selected_pill(
    item: ReadSignal<(SharedString, Place)>,
    on_toggle: impl Fn(&SharedString, &SharedString) + Copy + 'static,
) -> ButtonElement {
    let (computer_key, place_key) = item.with_untracked(|(c, p)| (c.clone(), p.key.clone()));
    let (computer_key_nav, place_key_nav) = (computer_key.clone(), place_key.clone());
    let name = move || item.with(|(_, p)| p.name.clone());
    let unselect = move || SharedString::from(format!("Unselect {}", name()));
    let desktop = is_desktop();
    let scale = motion::press_scale(false);
    let mut pill = nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().border))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(unselect()))
        .on_press(move || on_toggle(&computer_key, &place_key))
        .nav_focus_in_trap(1, 5, false, move || {
            on_toggle(&computer_key_nav, &place_key_nav);
            true
        })
        .child(view().size(px(6.0)).flex_shrink_0().rounded_full().bg(|| tokens::ink(Ink::Live)))
        .child(label(name, Type::Micro).font_weight(STRONG).number_of_lines(1).max_w(px(140.0)))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::Close, 11.0)));
    if desktop {
        pill = pill.h(px(24.0)).pl_2().pr_1p5().child(hint_on(unselect, Placement::Top));
    } else {
        pill = pill.min_h(px(32.0)).pl_2p5().pr_2();
    }
    pill
}

/// A folder in the list: one unified surface where pressing the row switches to only this folder
/// and closes, while the inlaid trailing `+` / `✓` button adds or removes it without closing.
fn entry_row(
    entry: ReadSignal<Entry>,
    other_device: bool,
    focused: impl Fn() -> bool + Copy + 'static,
    has_active_chosen: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString, &SharedString) + Copy + 'static,
    on_toggle: impl Fn(&SharedString, &SharedString) + Copy + 'static,
) -> View {
    let (computer_key, place_key, place_name, computer_name) = entry.with_untracked(|entry| {
        (entry.computer_key.clone(), entry.place.key.clone(), entry.place.name.clone(), entry.computer_name.clone())
    });
    let name = move || entry.with(|entry| entry.place.name.clone());
    let ticked = move || entry.with(|entry| entry.place.chosen);
    let mark = project_mark(&place_name, TILE);
    let path = path_line(move || entry.with(|entry| entry.place.path.clone()));
    let spoken_device = other_device.then(|| computer_name.clone());
    let reach = element_ref();
    effect(move || {
        if focused() {
            reach.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest));
        }
    });

    let pick_computer = computer_key.clone();
    let pick_place = place_key.clone();
    let pick_computer_remote = computer_key.clone();
    let pick_place_remote = place_key.clone();
    let desktop = is_desktop();
    let mut main = nsh_base::button()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        .gap_2p5()
        .p_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .focus_visible(focus_ring)
        .selected(ticked)
        .accessibility_label(move || spoken_entry(name(), spoken_device.as_ref(), ticked()))
        .on_press(move || on_pick(&pick_computer, &pick_place))
        .nav_focus_scoped(NavZone::Session, 2, 0, entry.with_untracked(|e| e.place.chosen), move || {
            on_pick(&pick_computer_remote, &pick_place_remote);
            true
        })
        .child(mark)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(label(name, Type::Step).font_weight(STRONG).number_of_lines(1))
                .child(path),
        );
    if !desktop {
        main = main.min_h(px(tokens::touch_target()));
    }
    if other_device {
        main = main.child(device_badge(computer_name));
    }

    let accessory = (!other_device).then(move || {
        let show = move || ticked() || has_active_chosen();
        when(show, move || {
            let toggle_computer = computer_key.clone();
            let toggle_place = place_key.clone();
            let toggle_computer_remote = computer_key.clone();
            let toggle_place_remote = place_key.clone();
            let spoken_action = move || {
                let n = name();
                SharedString::from(if ticked() { format!("Unselect {n}") } else { format!("Also work in {n}") })
            };
            let tip = move || {
                let n = name();
                SharedString::from(if ticked() {
                    format!("Unselect {n}")
                } else {
                    format!("Also work in {n} ({})", add_shortcut())
                })
            };
            let scale = motion::press_scale(true);
            let glyph_size = if desktop { 15.0 } else { 18.0 };
            let mut btn = nsh_base::button()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(|| tokens::corner(Corner::Small))
                .text_color(
                    move || {
                        if ticked() { tokens::ink(Ink::Live) } else { theme().muted_foreground.opacity(0.65) }
                    },
                )
                .transition_all()
                .duration(motion::INSTANT)
                .ease_out()
                .hover(move |s| {
                    s.bg(|| theme().card.opacity(0.85))
                        .text_color(move || if ticked() { tokens::ink(Ink::Live) } else { theme().foreground })
                })
                .active(move |s| s.scale(scale))
                .focus_visible(focus_ring)
                .accessibility_label(move || Some(spoken_action()))
                .on_press(move || on_toggle(&toggle_computer, &toggle_place))
                .nav_focus_scoped(NavZone::Session, 2, 10, false, move || {
                    on_toggle(&toggle_computer_remote, &toggle_place_remote);
                    true
                })
                .child(icon_of(move || if ticked() { Icon::Check } else { Icon::Plus }, glyph_size));
            if desktop {
                btn = btn.size(px(28.0)).mr_1().child(hint_on(tip, Placement::Top));
            } else {
                btn = btn.size(px(tokens::touch_target()));
            }
            btn
        })
    });

    view()
        .element_ref(&reach)
        .flex_row()
        .items_center()
        .gap_0p5()
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_when(move || !focused() && ticked(), |s| s.bg(|| theme().muted.opacity(0.55)))
        .style_when(focused, |s| s.bg(|| tokens::ink(Ink::Selection)))
        .hover(|s| s.bg(|| theme().muted))
        .child(main)
        .child(accessory)
}

impl<Computers, Choose, Pick, Toggle, Chat, Add, Said, Open, Take>
    WherePicker<Computers, Choose, Pick, Toggle, Chat, Add, Said, Open, Take>
where
    Computers: Fn() -> Vec<Computer> + Copy + 'static,
    Choose: Fn(&SharedString) + Copy + 'static,
    Pick: Fn(&SharedString, &SharedString) + Copy + 'static,
    Toggle: Fn(&SharedString, &SharedString) + Copy + 'static,
    Chat: Fn() + Copy + 'static,
    Add: Fn() + Copy + 'static,
    Said: Fn() -> Option<Listing> + Copy + 'static,
    Open: Fn(Option<SharedString>) + Copy + 'static,
    Take: Fn(SharedString) + Copy + 'static,
{
    pub fn build(self, button: ButtonElement) -> AnyElement {
        let Self { computers, on_choose, on_pick, on_toggle, on_chat, on_add, browser, listed } = self;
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
        let chosen_places = computed(move || {
            chosen()
                .map(|c| {
                    let ckey = c.key;
                    c.places.into_iter().filter(|p| p.chosen).map(|p| (ckey.clone(), p)).collect::<Vec<_>>()
                })
                .unwrap_or_default()
        });
        let has_active_chosen = move || chosen_places.with(|list| !list.is_empty());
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
        let close = move || {
            listed.set(false);
            reset();
        };
        let searching = move || !query.with(String::is_empty);
        // The highlight shows once something is typed or the arrow keys moved it; Enter takes it
        // only then.
        let show_highlight = move || searching() || navigated.get();
        let pick = move |computer: &SharedString, place: &SharedString| {
            on_pick(computer, place);
            close();
        };
        let toggle = move |computer: &SharedString, place: &SharedString| {
            on_toggle(computer, place);
            let id = format!("{computer}:{place}");
            let at = filtered
                .with_untracked(|(active, other)| active.iter().chain(other).position(|e| e.id().as_str() == id));
            if let Some(at) = at {
                highlighted.set(at);
            }
        };
        let add = move || match chosen() {
            Some(computer) if computer.browsed => {
                (browser.on_open)(None);
                mode.set(Mode::Browsing);
            }
            Some(_) => on_add(),
            None => {}
        };
        if is_desktop() {
            let folders_open = computed(move || listed.get() && mode.get() == Mode::Folders);
            effect(move || {
                if folders_open.get() {
                    untracked(|| {
                        let options = KeyOptions { when: When::Always, ..KeyOptions::default() };
                        on_key_with("mod+enter", options, move |_| {
                            if !show_highlight() {
                                return;
                            }
                            let at = highlighted.get_untracked();
                            let picked = filtered.with_untracked(|(active, other)| {
                                if at < active.len() {
                                    Some((active[at].clone(), false))
                                } else {
                                    other.get(at - active.len()).cloned().map(|e| (e, true))
                                }
                            });
                            if let Some((entry, other_device)) = picked {
                                if other_device {
                                    pick(&entry.computer_key, &entry.place.key);
                                } else {
                                    toggle(&entry.computer_key, &entry.place.key);
                                }
                            }
                        });
                    });
                }
            });
        }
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
                    pick(&entry.computer_key, &entry.place.key);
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

            let show_selected_strip = move || {
                let q = query.get();
                let filtering = !q.trim().is_empty();
                chosen_places.with(|list| {
                    list.len() > 1 || (filtering && list.iter().any(|(_, place)| !matches_place(place, &q)))
                })
            };
            let selected_strip = when(show_selected_strip, move || {
                view()
                    .gap_1()
                    .child(
                        view()
                            .test_id("where-selected")
                            .flex_row()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .px_1()
                            .pt_0p5()
                            .child(each(
                                move || chosen_places.get(),
                                |(ckey, place): &(SharedString, Place)| format!("{ckey}:{}", place.key),
                                move |item: ReadSignal<(SharedString, Place)>, _| selected_pill(item, toggle),
                            )),
                    )
                    .child(rule())
            });

            let active_list = each(
                active_entries,
                |entry: &Entry| entry.id(),
                move |entry: ReadSignal<Entry>, at: ReadSignal<usize>| {
                    entry_row(
                        entry,
                        false,
                        move || show_highlight() && highlighted.get() == at.get(),
                        has_active_chosen,
                        pick,
                        toggle,
                    )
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
                                entry_row(entry, true, focused, has_active_chosen, pick, toggle)
                            },
                        ))
                },
            );

            let just_chat = when(
                move || !searching(),
                move || {
                    let chat_chosen = move || !has_active_chosen();
                    let row = tile_row(
                        glyph_tile(Icon::Agent),
                        "No project",
                        muted("Full agent, not tied to a folder", Type::Micro),
                        tick(chat_chosen),
                    )
                    .test_id("where-just-chat")
                    .selected(chat_chosen)
                    .style_when(chat_chosen, |s| s.bg(|| theme().muted.opacity(0.55)))
                    .accessibility_label(move || spoken("No project".into(), chat_chosen()))
                    .on_press(move || {
                        on_chat();
                        close();
                    })
                    .nav_focus_in_trap(1, 10, untracked(chat_chosen), move || {
                        on_chat();
                        close();
                        true
                    });
                    view().gap_0p5().child(row).child(when(move || active_len() > 0, rule))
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
            let adding =
                view().child(rule()).child(
                    tile_row(glyph_tile(Icon::Plus), "Add a folder\u{2026}", on, view())
                        .on_press(add)
                        .nav_focus_in_trap(200, 10, false, move || {
                            add();
                            true
                        }),
                );

            view()
                .gap_0p5()
                .child(header)
                .child(search_bar)
                .child(selected_strip)
                .child(
                    scroll()
                        .max_h(px(SECTIONS))
                        .label("Where to work")
                        .child(view().gap_0p5().child(just_chat).child(empty).child(active_list).child(other_section)),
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
                .nav_focus_scoped(NavZone::Session, 0, 0, false, move || {
                    mode.set(Mode::Folders);
                    true
                })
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
            focus_scope(
                NavZone::Session,
                move || listed.get(),
                true,
                Some(Rc::new(move || {
                    if mode.get_untracked() != Mode::Folders {
                        mode.set(Mode::Folders);
                    } else {
                        listed.set(false);
                        reset();
                    }
                    true
                })),
                move || {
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
                },
            )
        };
        super::motion::animate_popover(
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
                .trigger(button.nav_focus_scoped(crate::keybindings::NavZone::Session, 2, 20, false, move || {
                    let next = !listed.get_untracked();
                    listed.set(next);
                    if !next {
                        reset();
                    }
                    true
                }))
                .child(dynamic(list)),
            Placement::Top,
            Align::Start,
        )
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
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
    view()
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .items_center()
        .child(button.on_press(move || listed.set(true)))
        .child(when(move || listed.get(), sheet))
}

impl<Computers, Choose> MachinePicker<Computers, Choose>
where
    Computers: Fn() -> Vec<Computer> + Copy + 'static,
    Choose: Fn(&SharedString) + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self { computers, on_choose } = self;
        let open = signal(false);
        let chosen = move || {
            let list = computers();
            active_computer(&list).cloned()
        };
        let active_name = move || chosen().map(|computer| computer.name).unwrap_or_default();
        let active_here = move || chosen().is_some_and(|computer| computer.here);
        let close = move || open.set(false);
        let pick = move |key: &SharedString| {
            on_choose(key);
            close();
        };
        let trigger = machine_chip(active_name, active_here, move || open.get());
        let rows = move || {
            scroll().max_h(px(SECTIONS)).label("Machines").child(view().gap_0p5().child(each(
                computers,
                |computer: &Computer| computer.key.clone(),
                move |computer: ReadSignal<Computer>, _| computer_row(computer, pick),
            )))
        };
        if !is_desktop() {
            let sheet_view = move || {
                let done = BarButton::new("done-machine", Icon::Check, "checkmark", || "Done".into(), close);
                let body =
                    view().flex_1().min_h(px(0.0)).px_safe_area().pb_safe_area().child(view().p_4().child(rows()));
                let page = stacked("machine", Some(PageBar::new(|| "Machine".into()).trail([done])), || {}, body);
                dialog()
                    .presentation(ModalPresentation::FormSheet)
                    .detents(vec![SheetDetent::Medium])
                    .grabber(true)
                    .on_cancel(close)
                    .child(stack(page, None::<View>))
            };
            return view()
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .child(trigger.on_press(move || open.set(true)))
                .child(when(move || open.get(), sheet_view))
                .into_element();
        }
        let panel = move || {
            focus_scope(
                NavZone::Session,
                move || open.get(),
                true,
                Some(Rc::new(move || {
                    open.set(false);
                    true
                })),
                move || {
                    view()
                        .w(px(tokens::floating(280.0)))
                        .p_1p5()
                        .gap_0p5()
                        .rounded(|| tokens::corner(Corner::Large))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().card)
                        .shadow_lg()
                        .child(muted("Machine", Type::Meta).font_weight(STRONG).px_1p5().py_1())
                        .child(rows())
                },
            )
        };
        super::motion::animate_popover(
            popover()
                .open(move || Some(open.get()))
                .close_on_escape(true)
                .on_open_change(move |event: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(is_open, _) = event {
                        open.set(*is_open);
                    }
                })
                .placement(Placement::Top)
                .align(Align::Start)
                .offset(px(8.0))
                .margin(px(tokens::MARGIN))
                .trigger(trigger.nav_focus_scoped(crate::keybindings::NavZone::Session, 2, 10, false, move || {
                    open.update(|now| *now = !*now);
                    true
                }))
                .child(dynamic(panel)),
            Placement::Top,
            Align::Start,
        )
        .flex_row()
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .into_element()
    }
}

/// Splits paired machines into `(inline, overflow)` for the `No project` row.
/// Up to `max_inline` machines fit inline; when more exist, `max_inline - 1` stay inline
/// (always keeping the currently chosen machine visible) and the rest move to `+N`.
fn split_inline_machines(machines: &[ChatMachine], max_inline: usize) -> (Vec<ChatMachine>, Vec<ChatMachine>) {
    if machines.len() <= max_inline || max_inline == 0 {
        return (machines.to_vec(), Vec::new());
    }
    let keep = max_inline.saturating_sub(1);
    if keep == 0 {
        return (Vec::new(), machines.to_vec());
    }
    let chosen_at = machines.iter().position(|m| m.chosen);
    let mut inline = Vec::with_capacity(keep);
    let mut overflow = Vec::with_capacity(machines.len() - keep);
    if let Some(at) = chosen_at
        && at >= keep
    {
        for (idx, machine) in machines.iter().enumerate() {
            if idx < keep - 1 || idx == at {
                inline.push(machine.clone());
            } else {
                overflow.push(machine.clone());
            }
        }
    } else {
        inline.extend_from_slice(&machines[..keep]);
        overflow.extend_from_slice(&machines[keep..]);
    }
    (inline, overflow)
}

fn spoken_chat_machine(name: &str, here: bool, says: &str, active: bool) -> SharedString {
    let mut text = format!("No project on {name}");
    if !here && !says.is_empty() {
        text.push_str(", ");
        text.push_str(says);
    }
    if active {
        text.push_str(", chosen");
    }
    text.into()
}

fn chat_machine_tip(name: &str, here: bool, says: &str) -> SharedString {
    if !here && !says.is_empty() {
        format!("No project on {name} \u{00b7} {says}").into()
    } else {
        format!("No project on {name}").into()
    }
}

fn wide_ios_chat_row() -> bool {
    os() == Os::Ios && !tokens::compact()
}

fn hide_chat_machine_pills() -> bool {
    !is_desktop() && (idiom() == Idiom::Phone || tokens::compact())
}

fn chat_machine_button() -> ButtonElement {
    let button = nsh_base::button().flex_row().flex_shrink_0().items_center().px_2();
    if wide_ios_chat_row() {
        let height = crate::ui::button::Size::Xs.height();
        let reach = px((tokens::touch_target() - height) / 2.0);
        button.h(px(height)).hit_slop(EdgeInsets { top: reach, bottom: reach, ..Default::default() })
    } else {
        button.h(px(tokens::small()))
    }
}

fn chat_machine_pill(
    machine: ReadSignal<ChatMachine>,
    picked: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> ButtonElement {
    let key = machine.with_untracked(|m| m.key.clone());
    let key_nav = key.clone();
    let name = move || machine.with(|m| m.name.clone());
    let here = move || machine.with(|m| m.here);
    let says = move || machine.with(|m| m.says.clone());
    let active = move || picked() && machine.with(|m| m.chosen);
    let scale = motion::press_scale(false);
    let desktop = is_desktop();
    let label_node =
        label(name, Type::Meta).number_of_lines(1).max_w(px(120.0)).style_when(active, |s| s.font_weight(STRONG));
    let check =
        when(active, || view().flex_shrink_0().text_color(|| tokens::ink(Ink::Live)).child(icon(Icon::Check, 13.0)));
    let mut pill = chat_machine_button()
        .test_id(&format!("just-chat-machine-{key}"))
        .gap_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .border_1()
        .border_color(move || if active() { tokens::ink(Ink::Live) } else { theme().border })
        .bg(move || if active() { tokens::ink(Ink::LiveWash) } else { theme().card.opacity(0.75) })
        .text_color(move || if active() || here() { theme().foreground } else { theme().muted_foreground })
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(move |s| {
            s.bg(move || if active() { tokens::ink(Ink::LiveWash) } else { theme().card }).border_color(move || {
                if active() { tokens::ink(Ink::Live) } else { theme().muted_foreground.opacity(0.45) }
            })
        })
        .active(move |s| s.bg(|| theme().border.opacity(0.7)).scale(scale))
        .focus_visible(focus_ring)
        .selected(active)
        .accessibility_label(move || Some(spoken_chat_machine(&name(), here(), &says(), active())))
        .on_press(move || on_pick(&key))
        .nav_focus_scoped(NavZone::Session, 1, 12, false, move || {
            on_pick(&key_nav);
            true
        })
        .child(reach_dot(here))
        .child(label_node)
        .child(check);
    if desktop {
        pill = pill.child(hint_on(move || chat_machine_tip(&name(), here(), &says()), Placement::Top));
    }
    pill
}

fn chat_overflow_row(
    machine: ReadSignal<ChatMachine>,
    picked: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> ButtonElement {
    let key = machine.with_untracked(|m| m.key.clone());
    let key_nav = key.clone();
    let name = move || machine.with(|m| m.name.clone());
    let here = move || machine.with(|m| m.here);
    let says = move || machine.with(|m| m.says.clone());
    let active = move || picked() && machine.with(|m| m.chosen);
    let initial_active = untracked(active);
    let reach = move || if here() { Reach::Here } else { Reach::Away };
    let glyph =
        view().size(px(TILE)).flex_shrink_0().items_center().justify_center().child(computer_glyph(reach, 18.0));
    let subtitle = muted(
        move || {
            let note = says();
            if note.is_empty() { SharedString::from("Connected") } else { note }
        },
        Type::Micro,
    );
    tile_row(glyph, name, subtitle, tick(active))
        .selected(active)
        .style_when(active, |s| s.bg(|| theme().muted.opacity(0.6)))
        .accessibility_label(move || Some(spoken_chat_machine(&name(), here(), &says(), active())))
        .on_press(move || on_pick(&key))
        .nav_focus_in_trap(1, 10, initial_active, move || {
            on_pick(&key_nav);
            true
        })
}

fn chat_machine_overflow(
    overflow: impl Fn() -> Vec<ChatMachine> + Copy + 'static,
    picked: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    let open = signal(false);
    let close = move || open.set(false);
    let pick = move |key: &SharedString| {
        on_pick(key);
        close();
    };
    let count = move || overflow().len();
    let label_text = move || SharedString::from(format!("+{}", count()));
    let spoken = move || {
        let n = count();
        SharedString::from(if n == 1 { "1 more machine".to_owned() } else { format!("{n} more machines") })
    };
    let scale = motion::press_scale(false);
    let trigger = chat_machine_button()
        .test_id("just-chat-machines-more")
        .gap_1()
        .rounded(|| tokens::corner(Corner::Small))
        .border_1()
        .border_color(|| theme().border)
        .bg(move || if open.get() { theme().muted } else { theme().card.opacity(0.75) })
        .text_color(|| theme().muted_foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| {
            s.bg(|| theme().card)
                .border_color(|| theme().muted_foreground.opacity(0.45))
                .text_color(|| theme().foreground)
        })
        .active(move |s| s.bg(|| theme().border.opacity(0.7)).scale(scale))
        .focus_visible(focus_ring)
        .selected(move || open.get())
        .accessibility_label(move || Some(spoken()))
        .child(label(label_text, Type::Meta).font_weight(STRONG).tabular_nums())
        .child(icon(Icon::ChevronDown, 12.0));

    let rows = move || {
        scroll().max_h(px(SECTIONS)).label("More machines").child(view().gap_0p5().child(each(
            overflow,
            |m: &ChatMachine| m.key.clone(),
            move |m: ReadSignal<ChatMachine>, _| chat_overflow_row(m, picked, pick),
        )))
    };

    if !is_desktop() {
        let sheet_view = move || {
            let done = BarButton::new("done-chat-machines", Icon::Check, "checkmark", || "Done".into(), close);
            let body = view().flex_1().min_h(px(0.0)).px_safe_area().pb_safe_area().child(view().p_4().child(rows()));
            let page =
                stacked("chat-machines", Some(PageBar::new(|| "No project on".into()).trail([done])), || {}, body);
            dialog()
                .presentation(ModalPresentation::FormSheet)
                .detents(vec![SheetDetent::Medium])
                .grabber(true)
                .on_cancel(close)
                .child(stack(page, None::<View>))
        };
        return view()
            .child(trigger.on_press(move || open.set(true)))
            .child(when(move || open.get(), sheet_view))
            .into_element();
    }

    let panel = move || {
        view()
            .w(px(tokens::floating(260.0)))
            .p_1p5()
            .gap_0p5()
            .rounded(|| tokens::corner(Corner::Large))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().card)
            .shadow_lg()
            .child(muted("No project on", Type::Meta).font_weight(STRONG).px_1p5().py_1())
            .child(rows())
    };
    super::motion::animate_popover(
        popover()
            .open(move || Some(open.get()))
            .close_on_escape(true)
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(is_open, _) = event {
                    open.set(*is_open);
                }
            })
            .placement(Placement::Bottom)
            .align(Align::End)
            .offset(px(6.0))
            .margin(px(tokens::MARGIN))
            .trigger(trigger.nav_focus_scoped(NavZone::Session, 1, 15, false, move || {
                open.update(|is_open| *is_open = !*is_open);
                true
            }))
            .child(focus_scope(
                NavZone::Session,
                move || open.get(),
                true,
                Some(Rc::new(move || {
                    close();
                    true
                })),
                move || dynamic(panel),
            )),
        Placement::Bottom,
        Align::End,
    )
    .into_element()
}

/// The `No project` row on the start page.
/// With a single computer—or on phones and compact mobile views, where the machine dropdown sits
/// directly below—it stays the classic single-tap row; on desktop and wide tablets with multiple
/// paired computers it embeds direct 1-click machine pills on the right (collapsing 4+ machines
/// into a `+N` overflow menu).
pub fn just_chat_row(
    machines: impl Fn() -> Vec<ChatMachine> + Copy + 'static,
    picked: impl Fn() -> bool + Copy + 'static,
    shortcut: Option<&'static str>,
    on_chat: impl Fn() + Copy + 'static,
    on_pick_machine: impl Fn(&SharedString) + Copy + 'static,
) -> AnyElement {
    let show_pills = computed(move || machines().len() > 1 && !hide_chat_machine_pills());
    let compact_layout = computed(|| tokens::fingers() && !wide_ios_chat_row());
    dynamic(move || {
        let with_pills = show_pills.get();
        let is_compact = compact_layout.get();
        untracked(move || {
            let under = muted("Full agent, not tied to a folder", Type::Meta).number_of_lines(1);
            let key_hint = shortcut.map(|s| muted(s, Type::Meta).number_of_lines(1));
            if !with_pills {
                return picked_tile_row(glyph_tile(Icon::Agent), "No project", under, view().child(key_hint), picked)
                    .test_id("just-chat-row")
                    .accessibility_label("No project, full agent")
                    .on_press(on_chat)
                    .nav_focus_scoped(NavZone::Session, 1, 10, false, move || {
                        on_chat();
                        true
                    })
                    .into_element();
            }

            let split = computed(move || split_inline_machines(&machines(), MAX_INLINE_MACHINES));
            let inline = move || split.with(|(inline, _)| inline.clone());
            let overflow = computed(move || split.with(|(_, rest)| rest.clone()));
            let has_overflow = move || overflow.with(|rest| !rest.is_empty());

            let pressed = signal(false);
            let main = nsh_base::button()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .items_center()
                .gap_2p5()
                .p_1p5()
                .rounded(|| tokens::corner(Corner::Small))
                .focus_visible(focus_ring)
                .selected(picked)
                .accessibility_label("No project, full agent")
                .on_press_down(move || pressed.set(true))
                .on_press_up(move || pressed.set(false))
                .on_press(on_chat)
                .nav_focus_scoped(NavZone::Session, 1, 10, false, move || {
                    on_chat();
                    true
                })
                .child(glyph_tile(Icon::Agent))
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(label("No project", Type::Step).font_weight(STRONG).number_of_lines(1))
                        .child(under),
                );

            let pills = view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .when(is_compact, |row| row.flex_wrap())
                .when(!is_compact, |row| row.flex_shrink_0())
                .child(each(
                    inline,
                    |m: &ChatMachine| m.key.clone(),
                    move |m: ReadSignal<ChatMachine>, _| chat_machine_pill(m, picked, on_pick_machine),
                ))
                .child(when(has_overflow, move || {
                    chat_machine_overflow(move || overflow.get(), picked, on_pick_machine)
                }));

            let row_surface = |v: View| {
                v.test_id("just-chat-row")
                    .rounded(|| tokens::corner(Corner::Small))
                    .transition_all()
                    .duration(motion::INSTANT)
                    .ease_out()
                    .style_when(picked, |s| s.bg(|| tokens::ink(Ink::Selection)))
                    .style_when(move || !picked() && pressed.get(), |s| s.bg(|| theme().border))
                    .hover(move |s| {
                        s.bg(move || {
                            if picked() {
                                tokens::ink(Ink::Selection)
                            } else if pressed.get() {
                                theme().border
                            } else {
                                theme().muted
                            }
                        })
                    })
            };

            if is_compact {
                return row_surface(view().gap_1().pb_1p5())
                    .child(
                        view().flex_row().items_center().child(main).child(key_hint.map(|h| view().pr_1p5().child(h))),
                    )
                    .child(view().px_1p5().child(pills))
                    .into_element();
            }

            let trail = view().flex_row().flex_shrink_0().items_center().gap_2().pr_1p5().child(pills).child(key_hint);

            row_surface(view().flex_row().items_center().gap_2()).child(main).child(trail).into_element()
        })
    })
    .into_element()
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
                        name: "Icebow".into(),
                        path: "C:/Code/Icebow".into(),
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
                        name: "Icebow".into(),
                        path: "~/Code/personal/rust/Icebow".into(),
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
        let (active, other) = visible_entries(&computers, "ice");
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
        let on_pick = move |computer_key: &SharedString, place_key: &SharedString| {
            let ckey = computer_key.clone();
            let pkey = place_key.clone();
            computers.update(|list| {
                for c in list.iter_mut() {
                    c.chosen = c.key == ckey;
                    for p in c.places.iter_mut() {
                        p.chosen = c.key == ckey && p.key == pkey;
                    }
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
                    let active = active_computer(list);
                    let device = active.map(|c| c.name.as_str()).unwrap_or("");
                    let picked = active
                        .map(|c| {
                            c.places.iter().filter(|p| p.chosen).map(|p| p.name.as_str()).collect::<Vec<_>>().join(", ")
                        })
                        .unwrap_or_default();
                    SharedString::from(format!("Where: {device} [{picked}]"))
                })
            }));

            let on_chat = move || {
                computers.update(|list| {
                    if let Some(active) = list.iter_mut().find(|c| c.chosen) {
                        for p in active.places.iter_mut() {
                            p.chosen = false;
                        }
                    }
                });
            };
            let picker = WherePicker {
                computers: move || computers.get(),
                on_choose,
                on_pick,
                on_toggle,
                on_chat,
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

        // Cross-device search finds Leaflet on ROCKYPC while viewing This Mac; other-device rows
        // have no `+` button since a session runs on one computer.
        app.type_text("label:Search folders", "leaf").unwrap();
        app.wait_for("text:Other devices").unwrap();
        app.wait_for("label:Leaflet, ROCKYPC").unwrap();
        assert_eq!(app.screen().count("label:Also work in Leaflet").unwrap(), 0);

        // Clicking it switches to ROCKYPC, replaces selection with only Leaflet, and closes.
        app.press("label:Leaflet, ROCKYPC").unwrap();
        app.wait_for("text:Where: ROCKYPC [Leaflet]").unwrap();
        app.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();

        // Reopening shows only Leaflet chosen (Icebow was replaced).
        app.press("id:open-where").unwrap();
        app.wait_for("label:Leaflet, chosen").unwrap();
        assert_eq!(app.screen().count("label:Icebow, chosen").unwrap(), 0);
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
        app.wait_for("label:Icebow, chosen").unwrap();
        app
    }

    #[test]
    fn where_picker_search_shows_hidden_selection_and_row_click_switches() {
        let mut app = bench();

        // When only Icebow is chosen and visible, no selected strip is needed.
        assert_eq!(app.screen().count("id:where-selected").unwrap(), 0);

        // Searching "leaf" filters out Icebow, so the Selected strip keeps Icebow visible.
        app.type_text("label:Search folders", "leaf").unwrap();
        app.wait_for("id:where-selected").unwrap();
        app.wait_for("id:where-selected >> label:Unselect Icebow").unwrap();

        // Pressing Leaflet's row switches directly to Leaflet and closes the popover.
        app.press("label:Leaflet").unwrap();
        app.wait_for("text:Where: ROCKYPC [Leaflet]").unwrap();
        app.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn where_picker_plus_adds_without_closing_and_selected_strip_unselects() {
        let mut app = bench();

        // Clicking `+` on Leaflet adds it alongside Icebow and keeps the popover open.
        app.wait_for("label:Also work in Leaflet").unwrap();
        app.press("label:Also work in Leaflet").unwrap();
        app.wait_for("text:Where: ROCKYPC [Icebow, Leaflet]").unwrap();
        app.wait_for("label:Icebow, chosen").unwrap();
        app.wait_for("label:Leaflet, chosen").unwrap();

        // With 2 folders chosen, the Selected strip shows both as removable chips.
        app.wait_for("id:where-selected >> label:Unselect Icebow").unwrap();
        app.wait_for("id:where-selected >> label:Unselect Leaflet").unwrap();

        // Removing Icebow from the Selected strip leaves only Leaflet and hides the strip again.
        app.press("id:where-selected >> label:Unselect Icebow").unwrap();
        app.wait_for("text:Where: ROCKYPC [Leaflet]").unwrap();
        app.wait_for_gone("id:where-selected", std::time::Duration::from_secs(2)).unwrap();
        app.wait_for("label:Also work in Icebow").unwrap();
    }

    #[test]
    fn where_picker_enter_switches_and_closes_while_unhighlighted_enter_does_nothing() {
        let mut app = bench();

        // Nothing is highlighted before anything is typed, so Enter leaves the folders as they are
        // and keeps the popover open.
        app.submit("label:Search folders").unwrap();
        app.wait_for("label:Icebow, chosen").unwrap();
        app.wait_for("label:Leaflet").unwrap();

        // Typing highlights the first match, MirrorPhone on This Mac: Enter switches to it and
        // closes the popover.
        app.type_text("label:Search folders", "mirror").unwrap();
        app.wait_for("label:MirrorPhone, This Mac").unwrap();
        app.submit("label:Search folders").unwrap();
        app.wait_for("text:Where: This Mac [MirrorPhone]").unwrap();
        app.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn where_picker_mod_enter_adds_active_device_folder_without_closing() {
        let mut app = bench();

        // Typing "leaf" highlights Leaflet on the active device; Cmd+Enter adds it without closing.
        app.type_text("label:Search folders", "leaf").unwrap();
        app.wait_for("label:Leaflet").unwrap();
        app.press_key("cmd+enter").unwrap();
        app.wait_for("text:Where: ROCKYPC [Icebow, Leaflet]").unwrap();
        app.wait_for("label:Leaflet, chosen").unwrap();
        app.wait_for("id:where-selected >> label:Unselect Icebow").unwrap();
        app.wait_for("id:where-selected >> label:Unselect Leaflet").unwrap();
    }

    #[test]
    fn where_picker_mobile_sheet_plus_stays_open_and_row_switches_and_dismisses() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<PickerBench>());
        config.environment.os = Os::Ios;
        config.viewport = Size { width: px(390.0), height: px(844.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        app.wait_for("id:open-where").unwrap();
        app.press("id:open-where").unwrap();
        app.wait_for("label:Icebow, chosen").unwrap();

        // Tapping `+` adds Leaflet without dismissing the sheet and reveals the Selected strip.
        app.press("label:Also work in Leaflet").unwrap();
        app.wait_for("text:Where: ROCKYPC [Icebow, Leaflet]").unwrap();
        app.wait_for("id:where-selected >> label:Unselect Icebow").unwrap();
        app.wait_for("id:done-choosing").unwrap();

        // Tapping a row replaces the selection with only Leaflet and dismisses the sheet.
        app.press("label:Leaflet, chosen").unwrap();
        app.wait_for("text:Where: ROCKYPC [Leaflet]").unwrap();
        app.wait_for_gone("id:done-choosing", std::time::Duration::from_secs(2)).unwrap();
    }

    #[test]
    fn split_inline_machines_keeps_chosen_visible_when_overflowing() {
        let mk = |key: &'static str, chosen: bool| ChatMachine {
            key: key.into(),
            name: key.into(),
            here: true,
            says: "".into(),
            chosen,
        };
        let three = vec![mk("a", true), mk("b", false), mk("c", false)];
        let (inline, rest) = split_inline_machines(&three, MAX_INLINE_MACHINES);
        assert_eq!(inline.len(), 3);
        assert!(rest.is_empty());

        let four_first = vec![mk("a", true), mk("b", false), mk("c", false), mk("d", false)];
        let (inline, rest) = split_inline_machines(&four_first, MAX_INLINE_MACHINES);
        assert_eq!(inline.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(rest.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), vec!["c", "d"]);

        let four_last = vec![mk("a", false), mk("b", false), mk("c", false), mk("d", true)];
        let (inline, rest) = split_inline_machines(&four_last, MAX_INLINE_MACHINES);
        assert_eq!(inline.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), vec!["a", "d"]);
        assert_eq!(rest.iter().map(|m| m.key.as_str()).collect::<Vec<_>>(), vec!["b", "c"]);
    }

    #[test]
    fn where_picker_just_chat_clears_selected_folder_and_closes() {
        let mut app = bench();
        app.wait_for("id:where-just-chat").unwrap();
        app.press("id:where-just-chat").unwrap();
        app.wait_for("text:Where: ROCKYPC []").unwrap();
        app.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();
    }

    #[component]
    fn MachineAndChatBench() -> impl IntoElement {
        let computers = signal(vec![
            Computer {
                key: "mac".into(),
                name: "This Mac".into(),
                here: true,
                says: "".into(),
                chosen: true,
                browsed: false,
                places: vec![Place {
                    key: "m1".into(),
                    name: "Icebow".into(),
                    path: "~/Code/Icebow".into(),
                    repository: true,
                    chosen: true,
                }],
            },
            Computer {
                key: "pc".into(),
                name: "ROCKYPC".into(),
                here: true,
                says: "".into(),
                chosen: false,
                browsed: true,
                places: vec![Place {
                    key: "p1".into(),
                    name: "Icebow".into(),
                    path: "E:\\projects\\Icebow".into(),
                    repository: true,
                    chosen: false,
                }],
            },
            Computer {
                key: "linux".into(),
                name: "LinuxBox".into(),
                here: true,
                says: "".into(),
                chosen: false,
                browsed: true,
                places: vec![],
            },
            Computer {
                key: "mini".into(),
                name: "Mac Mini".into(),
                here: false,
                says: "Disconnected".into(),
                chosen: false,
                browsed: true,
                places: vec![],
            },
        ]);
        let folderless = signal(false);

        let on_choose = move |computer_key: &SharedString| {
            let target = computer_key.clone();
            computers.update(|list| {
                for c in list.iter_mut() {
                    c.chosen = c.key == target;
                }
            });
            folderless.set(true);
        };

        let content = move || {
            let chat_machines = move || {
                computers.with(|list| {
                    list.iter()
                        .map(|c| ChatMachine {
                            key: c.key.clone(),
                            name: c.name.clone(),
                            here: c.here,
                            says: c.says.clone(),
                            chosen: c.chosen,
                        })
                        .collect::<Vec<_>>()
                })
            };
            let status = text(move || {
                let active = computers.with(|list| active_computer(list).map(|c| c.name.clone())).unwrap_or_default();
                let mode = if folderless.get() { "No project" } else { "Project" };
                SharedString::from(format!("State: {active} · {mode}"))
            });
            let machine = MachinePicker { computers: move || computers.get(), on_choose }.build();
            let row = just_chat_row(
                chat_machines,
                move || folderless.get(),
                Some("\u{2318}0"),
                move || folderless.set(true),
                on_choose,
            );
            view().size_full().p_6().gap_4().justify_end().child(status).child(machine).child(row)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn just_chat_row_inline_pills_and_overflow_switch_machine_in_one_click() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<MachineAndChatBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(800.0), height: px(600.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        app.wait_for("text:State: This Mac · Project").unwrap();
        // Inline pills for first 2 machines + overflow `+2` for the rest.
        app.wait_for("id:just-chat-machine-mac").unwrap();
        app.wait_for("id:just-chat-machine-pc").unwrap();
        app.wait_for("id:just-chat-machines-more").unwrap();

        // One click on ROCKYPC switches both machine and No project immediately.
        app.press("id:just-chat-machine-pc").unwrap();
        app.wait_for("text:State: ROCKYPC · No project").unwrap();
        app.wait_for("label:No project on ROCKYPC, chosen").unwrap();

        // Overflow menu opens and lets the user pick an overflow machine (LinuxBox),
        // which then stays visible as an inline pill.
        app.press("id:just-chat-machines-more").unwrap();
        app.wait_for("label:No project on LinuxBox").unwrap();
        app.press("label:No project on LinuxBox").unwrap();
        app.wait_for("text:State: LinuxBox · No project").unwrap();
        app.wait_for("id:just-chat-machine-linux").unwrap();

        // Split machine chip switches machine directly and closes immediately.
        app.press("id:machine-chip").unwrap();
        app.wait_for("label:This Mac").unwrap();
        app.press("label:This Mac").unwrap();
        app.wait_for("text:State: This Mac · No project").unwrap();
    }

    #[test]
    fn just_chat_row_hover_uses_unified_row_surface_and_reactive_pill_states() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<MachineAndChatBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(800.0), height: px(600.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("text:State: This Mac · Project").unwrap();

        let is_transparent = |bg: Option<u32>| bg.is_none_or(|c| c & 0xff == 0);
        let main = "label:No project, full agent";

        // At rest while unselected, both the outer row and inner label button are transparent.
        let rest_row = app.screen().view_style("id:just-chat-row").unwrap().unwrap();
        let rest_main = app.screen().view_style(main).unwrap().unwrap();
        assert!(is_transparent(rest_row.background_color), "unselected row at rest should be transparent");
        assert!(is_transparent(rest_main.background_color), "inner main button should stay transparent");

        // Hovering the No project side tints the whole outer row without painting a split inner box.
        app.hover(main).unwrap();
        app.settle();
        let hovered_unselected_row = app.screen().view_style("id:just-chat-row").unwrap().unwrap();
        let hovered_unselected_main = app.screen().view_style(main).unwrap().unwrap();
        assert!(
            hovered_unselected_row.background_color.is_some_and(|c| c & 0xff > 0),
            "hovering unselected row should tint the unified outer row"
        );
        assert!(
            is_transparent(hovered_unselected_main.background_color),
            "inner main button must not paint a separate half-row hover box, got {:?}",
            hovered_unselected_main.background_color
        );

        // Selecting No project while still hovering it switches the unified row to selection fill
        // and leaves the inner main button transparent (no two-tone split seam).
        app.press(main).unwrap();
        app.wait_for("text:State: This Mac · No project").unwrap();
        app.hover(main).unwrap();
        app.settle();
        let hovered_selected_row = app.screen().view_style("id:just-chat-row").unwrap().unwrap();
        let hovered_selected_main = app.screen().view_style(main).unwrap().unwrap();
        assert!(
            is_transparent(hovered_selected_main.background_color),
            "selected main button must remain transparent under hover, got {:?}",
            hovered_selected_main.background_color
        );

        // Moving the pointer off the row keeps the exact same selection surface.
        app.hover("id:machine-chip").unwrap();
        app.settle();
        let rest_selected_row = app.screen().view_style("id:just-chat-row").unwrap().unwrap();
        assert!(rest_selected_row.background_color.is_some_and(|c| c & 0xff > 0));
        assert_eq!(
            hovered_selected_row.background_color, rest_selected_row.background_color,
            "hovering a selected No project row should preserve its unified selection fill"
        );

        // Switching to ROCKYPC updates both pills' hover styles reactively (no stale mount-time hover).
        app.press("id:just-chat-machine-pc").unwrap();
        app.wait_for("text:State: ROCKYPC · No project").unwrap();
        app.hover("id:machine-chip").unwrap();
        app.settle();
        let pc_active_rest = app.screen().view_style("id:just-chat-machine-pc").unwrap().unwrap();

        app.hover("id:just-chat-machine-pc").unwrap();
        app.settle();
        let pc_active_hovered = app.screen().view_style("id:just-chat-machine-pc").unwrap().unwrap();
        assert_eq!(
            pc_active_hovered.background_color, pc_active_rest.background_color,
            "hovering the newly active machine pill should keep its active fill"
        );
        assert_eq!(
            pc_active_hovered.border_colors, pc_active_rest.border_colors,
            "hovering the newly active machine pill should keep its active border"
        );

        app.hover("id:just-chat-machine-mac").unwrap();
        app.settle();
        let mac_inactive_hovered = app.screen().view_style("id:just-chat-machine-mac").unwrap().unwrap();
        assert_ne!(
            mac_inactive_hovered.border_colors, pc_active_rest.border_colors,
            "hovering the previously active machine pill should use inactive hover border"
        );
    }

    #[test]
    fn just_chat_row_wide_ios_keeps_small_machine_buttons_on_the_right() {
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<MachineAndChatBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Pad;
        config.viewport = Size { width: px(820.0), height: px(1024.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();
        app.wait_for("id:just-chat-machines-more").unwrap();
        let row = app.screen().layout("id:just-chat-row").unwrap().unwrap().bounds;
        for id in ["just-chat-machine-mac", "just-chat-machine-pc", "just-chat-machines-more"] {
            let pill = app.screen().layout(&format!("id:{id}")).unwrap().unwrap().bounds;
            assert_eq!(pill.size.height.0, 28.0);
            assert!(pill.origin.x.0 > row.origin.x.0 + row.size.width.0 / 2.0);
            assert!((pill.origin.y.0 + 14.0 - row.origin.y.0 - row.size.height.0 / 2.0).abs() < 1.0);
        }
        app.press("id:just-chat-machine-pc").unwrap();
        app.wait_for("text:State: ROCKYPC · No project").unwrap();
    }

    #[test]
    fn machine_picker_mobile_sheet_switches_and_dismisses() {
        use nsh_core::platform::{Idiom, Os};
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<MachineAndChatBench>());
        config.environment.os = Os::Ios;
        config.environment.idiom = Idiom::Phone;
        config.viewport = Size { width: px(390.0), height: px(844.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        // On iPhone, inline No-project machine pills are hidden because the machine dropdown sits
        // directly below; tapping No project still switches to a folderless session.
        app.wait_for("id:just-chat-row").unwrap();
        assert_eq!(app.screen().count("id:just-chat-machine-mac").unwrap(), 0);
        assert_eq!(app.screen().count("id:just-chat-machine-pc").unwrap(), 0);
        assert_eq!(app.screen().count("id:just-chat-machines-more").unwrap(), 0);
        app.press("id:just-chat-row").unwrap();
        app.wait_for("text:State: This Mac · No project").unwrap();

        app.wait_for("id:machine-chip").unwrap();
        app.press("id:machine-chip").unwrap();
        app.wait_for("id:done-machine").unwrap();
        app.press("label:ROCKYPC").unwrap();
        app.wait_for("text:State: ROCKYPC · No project").unwrap();
        app.wait_for_gone("id:done-machine", std::time::Duration::from_secs(2)).unwrap();

        // On phones the machine chip stays 28pt visually compact above the capsule while keeping
        // a 44pt touch target via vertical hit_slop.
        let chip_bounds = app.screen().layout("id:machine-chip").unwrap().unwrap().bounds;
        assert!(
            (chip_bounds.size.height.0 - 28.0).abs() < 0.5 && chip_bounds.size.width.0 >= 44.0,
            "machine chip should stay 28pt compact visually on phone, got {chip_bounds:?}"
        );

        // Staying on iPhone in landscape still keeps the machine pills hidden.
        app.set_environment("iphone landscape", |env| {
            env.window = Size::new(Points(844.0), Points(390.0));
        })
        .unwrap();
        app.settle();
        assert_eq!(app.screen().count("id:just-chat-machine-mac").unwrap(), 0);
        assert_eq!(app.screen().count("id:just-chat-machines-more").unwrap(), 0);
    }

    #[test]
    fn machine_picker_escape_dismisses_and_offline_status_is_spoken() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<MachineAndChatBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(800.0), height: px(600.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        // Open machine chip popover and dismiss with Escape without changing selection.
        app.wait_for("id:machine-chip").unwrap();
        app.press("id:machine-chip").unwrap();
        app.wait_for("label:ROCKYPC").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for_gone("label:Mac Mini", std::time::Duration::from_secs(2)).unwrap();
        app.wait_for("text:State: This Mac · Project").unwrap();

        // Offline machine inside the overflow menu exposes its status in its accessible label
        // rather than relying on dot color alone.
        app.press("id:just-chat-machines-more").unwrap();
        app.wait_for("label:No project on Mac Mini, Disconnected").unwrap();
        app.press_key("escape").unwrap();
        app.wait_for_gone("label:No project on Mac Mini, Disconnected", std::time::Duration::from_secs(2)).unwrap();
    }

    #[component]
    fn SingleMachineChatBench() -> impl IntoElement {
        let folderless = signal(false);
        let machines = move || {
            vec![ChatMachine { key: "mac".into(), name: "This Mac".into(), here: true, says: "".into(), chosen: true }]
        };
        let content = move || {
            let status = text(move || if folderless.get() { "Mode: No project" } else { "Mode: Project" });
            let row = just_chat_row(
                machines,
                move || folderless.get(),
                Some("\u{2318}0"),
                move || folderless.set(true),
                |_| {},
            );
            view().size_full().p_6().gap_4().child(status).child(row)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn single_machine_just_chat_row_hides_machine_pills() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<SingleMachineChatBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(800.0), height: px(600.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        app.wait_for("label:No project, full agent").unwrap();
        assert_eq!(app.screen().count("id:just-chat-machine-mac").unwrap(), 0);
        assert_eq!(app.screen().count("id:just-chat-machines-more").unwrap(), 0);
        app.press("label:No project, full agent").unwrap();
        app.wait_for("text:Mode: No project").unwrap();
    }

    #[component]
    fn PhoneNewSessionScopeBench() -> impl IntoElement {
        use crate::ui::{
            chip::{where_chip, where_chip_group},
            line::{BranchChoice, BranchMenu},
        };

        let long_name = signal(false);
        let body = move || {
            let computers = move || {
                let folder_name: SharedString =
                    if long_name.get() { "VeryLongProjectRepositoryName".into() } else { "Icebow".into() };
                vec![
                    Computer {
                        key: "mac".into(),
                        name: "RockyMac".into(),
                        here: true,
                        says: "".into(),
                        chosen: true,
                        browsed: false,
                        places: vec![Place {
                            key: "p1".into(),
                            name: folder_name,
                            path: "~/Code/Icebow".into(),
                            repository: true,
                            chosen: true,
                        }],
                    },
                    Computer {
                        key: "pc".into(),
                        name: "ROCKYPC".into(),
                        here: true,
                        says: "".into(),
                        chosen: false,
                        browsed: true,
                        places: vec![],
                    },
                ]
            };
            let machine = MachinePicker { computers, on_choose: |_: &SharedString| {} }.build();
            let picker = WherePicker {
                computers,
                listed: signal(false),
                on_choose: |_: &SharedString| {},
                on_pick: |_: &SharedString, _: &SharedString| {},
                on_toggle: |_: &SharedString, _: &SharedString| {},
                on_chat: || {},
                on_add: || {},
                browser: FolderBrowser {
                    listing: || None,
                    on_open: |_: Option<SharedString>| {},
                    on_take: |_: SharedString| {},
                },
            };
            let chip = where_chip(
                || None,
                move || vec![if long_name.get() { "VeryLongProjectRepositoryName".into() } else { "Icebow".into() }],
                || None,
            )
            .test_id("where-chip");
            let folder_chip = where_chip_group(picker.build(chip), || true, || {});
            let where_row = view()
                .flex_row()
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .items_center()
                .gap(px(4.0))
                .child(machine)
                .child(folder_chip);
            let branch = BranchMenu {
                ways: || {
                    vec![BranchChoice {
                        key: "trunk".into(),
                        title: "A new branch from the trunk".into(),
                        about: "In a folder of its own".into(),
                        chosen: true,
                        enabled: true,
                    }]
                },
                others: Vec::<BranchChoice>::new,
                on_take: |_: &SharedString| {},
                on_open: || {},
            }
            .build(|| "New from the trunk".into(), || "Branch: a new one from the trunk".into());

            let scope = view()
                .test_id("scope-row")
                .flex_1()
                .flex_row()
                .min_w(px(0.0))
                .overflow_hidden()
                .items_center()
                .gap(px(4.0))
                .child(where_row)
                .child(branch);

            view()
                .size_full()
                .px_4()
                .py_6()
                .gap_3()
                .child(
                    nsh_base::button()
                        .test_id("toggle-long-folder")
                        .on_press(move || long_name.update(|v| *v = !*v))
                        .child(text("Toggle long")),
                )
                .child(view().flex_row().items_center().min_w(px(0.0)).px_1().child(scope))
        };
        if is_desktop() {
            nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
        } else {
            body().into_element()
        }
    }

    #[test]
    fn phone_new_session_scope_chips_do_not_overlap_clear_and_branch_icons() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        for (os, width) in [(Os::Ios, 390.0), (Os::Ios, 320.0), (Os::MacOs, 340.0)] {
            let mut config = EngineConfig::new(Root::of::<PhoneNewSessionScopeBench>());
            config.environment.os = os;
            config.viewport = Size { width: px(width), height: px(600.0) };
            let mut app = nsh_testing::Headless::start(config).unwrap();

            for step in ["short-folder", "long-folder"] {
                app.wait_for("id:machine-chip").unwrap();
                app.wait_for("id:where-chip").unwrap();
                app.wait_for("label:Switch to No project").unwrap();
                app.wait_for("label:Branch: a new one from the trunk").unwrap();

                let row = app.screen().layout("id:scope-row").unwrap().unwrap().bounds;
                let machine = app.screen().layout("id:machine-chip").unwrap().unwrap().bounds;
                let folder = app.screen().layout("id:where-chip").unwrap().unwrap().bounds;
                let clear = app.screen().layout("label:Switch to No project").unwrap().unwrap().bounds;
                let branch = app.screen().layout("label:Branch: a new one from the trunk").unwrap().unwrap().bounds;

                assert!(
                    machine.origin.x.0 + machine.size.width.0 <= folder.origin.x.0 + 0.5,
                    "{os:?}@{width} ({step}): machine overlaps folder: machine={machine:?}, folder={folder:?}"
                );
                assert!(
                    folder.origin.x.0 + folder.size.width.0 <= clear.origin.x.0 + 0.5,
                    "{os:?}@{width} ({step}): folder overlaps clear 'x': folder={folder:?}, clear={clear:?}"
                );
                assert!(
                    clear.origin.x.0 + clear.size.width.0 <= branch.origin.x.0 + 0.5,
                    "{os:?}@{width} ({step}): clear 'x' overlaps branch chip: clear={clear:?}, branch={branch:?}"
                );
                assert!(
                    branch.origin.x.0 + branch.size.width.0 <= row.origin.x.0 + row.size.width.0 + 0.5,
                    "{os:?}@{width} ({step}): branch overflows scope row: branch={branch:?}, row={row:?}"
                );

                if step == "short-folder" {
                    app.press("id:toggle-long-folder").unwrap();
                    app.settle();
                }
            }
        }
    }
}
