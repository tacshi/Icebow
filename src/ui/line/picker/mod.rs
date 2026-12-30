use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use crate::ui::room;
use std::rc::Rc;

use nsh_base::{ButtonElement, PopoverEvent, dialog, popover, theme};
use nsh_core::{ModalPresentation, SheetDetent, keymap::When, platform::Os, prelude::*};

mod cloud;
mod moving;

use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, focus_ring, glyph_tile, hint_on, no_project_tile, picked_tile_row, tile_row},
        chip::machine_chip,
        icons::{Icon, icon, icon_of},
        layout::{BarButton, PageBar, keyed_search, stack, stacked},
        motion,
        settings::projects::{FolderBrowser, Listing},
        status::{Reach, computer_glyph, project_mark},
        text::{STRONG, Type, label, path_line},
        tokens::{self, Ink, TILE},
    },
};
use cloud::{
    CLOUD_SECTIONS, cloud_entry_row, cloud_repos_view, should_schedule_cloud_remote_search, split_cloud_repos,
};
pub use cloud::{CloudRepo, CloudReposPicker, CloudReposStatus, CloudReposView};
pub use moving::{MoveAgent, MoveChoice, MoveComputer, MovePicker, MoveShown, MoveSwitch, MoveTiming};

const SECTIONS: f32 = CLOUD_SECTIONS;

/// Synthetic `Computer.key` representing automatic fleet computer routing in `MachinePicker`.
pub const AUTO_MACHINE_KEY: &str = "__auto__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Folders,
    Devices,
    Browsing,
    CloudRepos,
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
    pub match_note: Option<SharedString>,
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
    /// When set to `true` (e.g. opened from "All projects (N)"), displays projects from other
    /// paired computers below the active computer even before a search query is entered.
    pub all_devices: Option<Signal<bool>>,
    /// Optional connected code-host repository browser pinned alongside "Add a folder…".
    pub cloud: Option<CloudReposPicker>,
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
/// When `query` is empty and `include_other_devices` is `false`, only the active device's folders
/// are returned; when searching or showing all projects across computers, matching folders from
/// other devices are returned second.
fn visible_entries(computers: &[Computer], query: &str, include_other_devices: bool) -> (Vec<Entry>, Vec<Entry>) {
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
    if !searching && !include_other_devices {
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
        0 => tr_string("app.line_picker.no_folders"),
        1 => "1 folder".to_owned(),
        n => format!("{n} folders"),
    }
}

fn computer_subtitle(says: &str, count: usize, match_note: Option<&str>) -> SharedString {
    let detail = match match_note.filter(|s| !s.is_empty()) {
        Some(note) => note.to_owned(),
        None => folder_count(count),
    };
    if says.is_empty() { detail.into() } else { format!("{says} \u{00B7} {detail}").into() }
}

fn tick(ticked: impl Fn() -> bool + 'static) -> View {
    view()
        .size(px(18.0))
        .text_color(crate::ui::paint::LIVE)
        .style_when(move || !ticked(), |s| s.opacity(0.0))
        .child(icon(Icon::Check, 18.0))
}

fn muted(says: impl IntoReactive<SharedString>, kind: Type) -> Text {
    label(says, kind).text_color(crate::ui::paint::MUTED_FG)
}

fn rule() -> View {
    view().h(px(1.0)).mx_1p5().my_1().bg(crate::ui::paint::BORDER)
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
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(|| theme().muted.opacity(0.75))
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .active(|s| s.bg(|| theme().border.opacity(0.65)))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(tr_args("app.line_picker.switch_device_name", &[("name", &name())])))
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
            .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronDown, 12.0)));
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
        .text_color(crate::ui::paint::MUTED_FG)
        .child(muted(tr("app.line_picker.switch"), Type::Meta))
        .child(icon(Icon::ChevronRight, 14.0));
    switch.justify_between().gap_2().min_h(px(room::touch_target())).px_3().child(named).child(switch_to)
}

fn device_badge(name: SharedString) -> View {
    view()
        .flex_row()
        .flex_shrink_0()
        .max_w(relative(0.4))
        .px_1p5()
        .py_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .child(muted(name, Type::Micro).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
}

fn computer_row(computer: ReadSignal<Computer>, on_pick: impl Fn(&SharedString) + Copy + 'static) -> ButtonElement {
    let key = computer.with_untracked(|computer| computer.key.clone());
    let key_remote = key.clone();
    let ticked = move || computer.with(|computer| computer.chosen);
    let name = move || computer.with(|computer| computer.name.clone());
    let reach = move || if computer.with(|computer| computer.here) { Reach::Here } else { Reach::Away };
    let glyph =
        view().size(px(TILE)).flex_shrink_0().items_center().justify_center().child(computer_glyph(reach, 18.0));
    let is_auto = key.as_str() == AUTO_MACHINE_KEY;
    let subtitle = muted(
        move || {
            computer.with(|computer| {
                if is_auto {
                    computer.says.clone()
                } else {
                    computer_subtitle(&computer.says, computer.places.len(), computer.match_note.as_deref())
                }
            })
        },
        Type::Micro,
    );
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
    let unselect = move || tr_args("app.line_picker.unselect_name", &[("name", &name())]);
    let desktop = is_desktop();
    let scale = motion::press_scale(false);
    let mut pill = nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .text_color(crate::ui::paint::FOREGROUND)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(crate::ui::paint::BORDER))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(unselect()))
        .on_press(move || on_toggle(&computer_key, &place_key))
        .nav_focus_in_trap(1, 5, false, move || {
            on_toggle(&computer_key_nav, &place_key_nav);
            true
        })
        .child(view().size(px(6.0)).flex_shrink_0().rounded_full().bg(crate::ui::paint::LIVE))
        .child(label(name, Type::Micro).font_weight(STRONG).number_of_lines(1).max_w(px(140.0)))
        .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Close, 11.0)));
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
        .rounded(crate::ui::paint::CORNER_SM)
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
        main = main.min_h(px(room::touch_target()));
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
                SharedString::from(if ticked() {
                    tr_args_string("app.line_picker.unselect_name", &[("name", &n)])
                } else {
                    tr_args_string("app.line_picker.also_work_in_n", &[("n", &n)])
                })
            };
            let tip = move || {
                let n = name();
                SharedString::from(if ticked() {
                    tr_args_string("app.line_picker.unselect_name", &[("name", &n)])
                } else {
                    tr_args_string("app.line_picker.also_work_in_n_note", &[("n", &n), ("note", &add_shortcut())])
                })
            };
            let scale = motion::press_scale(true);
            let glyph_size = if desktop { 15.0 } else { 18.0 };
            let mut btn = nsh_base::button()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(crate::ui::paint::CORNER_SM)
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
                btn = btn.size(px(room::touch_target()));
            }
            btn
        })
    });

    view()
        .element_ref(&reach)
        .flex_row()
        .items_center()
        .gap_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_when(move || !focused() && ticked(), |s| s.bg(|| theme().muted.opacity(0.55)))
        .style_when(focused, |s| s.bg(crate::ui::paint::SELECTION))
        .hover(|s| s.bg(crate::ui::paint::MUTED))
        .child(main)
        .child(accessory)
}

type ChooseComputerFn = Stored<Rc<dyn Fn(&SharedString)>>;
type PickPlaceFn = Stored<Rc<dyn Fn(&SharedString, &SharedString)>>;

struct WherePickerInner {
    computers: Stored<Rc<dyn Fn() -> Vec<Computer>>>,
    on_choose: ChooseComputerFn,
    on_pick: PickPlaceFn,
    on_toggle: PickPlaceFn,
    on_chat: Stored<Rc<dyn Fn()>>,
    on_add: Stored<Rc<dyn Fn()>>,
    browser: crate::ui::settings::projects::ErasedFolderBrowser,
    listed: Signal<bool>,
    all_devices: Option<Signal<bool>>,
    cloud: Option<CloudReposPicker>,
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
        let Self { computers, on_choose, on_pick, on_toggle, on_chat, on_add, browser, listed, all_devices, cloud } =
            self;
        build_where_picker(
            WherePickerInner {
                computers: stored(Rc::new(computers)),
                on_choose: stored(Rc::new(on_choose)),
                on_pick: stored(Rc::new(on_pick)),
                on_toggle: stored(Rc::new(on_toggle)),
                on_chat: stored(Rc::new(on_chat)),
                on_add: stored(Rc::new(on_add)),
                browser: browser.erase(),
                listed,
                all_devices,
                cloud,
            },
            button,
        )
    }
}

fn build_where_picker(picker: WherePickerInner, button: ButtonElement) -> AnyElement {
    let WherePickerInner {
        computers,
        on_choose,
        on_pick,
        on_toggle,
        on_chat,
        on_add,
        browser,
        listed,
        all_devices,
        cloud,
    } = picker;
    let computers = move || computers.get()();
    let on_choose = move |key: &SharedString| on_choose.get()(key);
    let on_pick = move |device: &SharedString, place: &SharedString| on_pick.get()(device, place);
    let on_toggle = move |device: &SharedString, place: &SharedString| on_toggle.get()(device, place);
    let on_chat = move || on_chat.get()();
    let on_add = move || on_add.get()();
    let has_cloud_picker = cloud.is_some();
    let mode = signal(Mode::Folders);
    let query = signal(String::new());
    let highlighted = signal(0usize);
    let navigated = signal(false);
    let cloud_query = signal(String::new());
    let cloud_highlighted = signal(0usize);
    let cloud_navigated = signal(false);
    // Escape handled by an inner field or sub-view: suppress the popover's close for this key.
    let escaped = signal(false);
    let remote_search_seq = stored(0_u64);
    let last_remote_query = stored(String::new());
    let cloud = stored(cloud);
    let cloud_view = computed(move || {
        let state_fn = cloud.with(|c| c.as_ref().map(|p| p.state.clone()));
        state_fn.map(|f| f()).unwrap_or_default()
    });
    effect(move || {
        if listed.get()
            && cloud_view.with_untracked(CloudReposView::ready)
            && let Some(on_open) = cloud.with(|c| c.as_ref().map(|p| p.on_open.clone()))
        {
            on_open(false);
        }
    });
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
    let show_all_devices = all_devices.unwrap_or_else(|| signal(false));
    let has_active_chosen = move || chosen_places.with(|list| !list.is_empty());
    let filtered = computed(move || {
        let list = computers();
        let include_other = show_all_devices.get();
        query.with(|query| visible_entries(&list, query, include_other))
    });
    let has_cloud_chosen = move || {
        cloud_view.with(|v| v.ready() && (v.chosen_name.is_some() || v.repos.iter().any(|r| r.chosen && !r.local)))
    };
    effect(move || {
        if !listed.get() || mode.get() != Mode::CloudRepos {
            last_remote_query.with(String::clear);
            return;
        }
        let q = cloud_query.get();
        let trimmed = q.trim().to_owned();
        if trimmed.is_empty() {
            last_remote_query.with(String::clear);
            return;
        }
        let (status, has_cached) = cloud_view.with(|v| {
            let (remote, local) = split_cloud_repos(&v.repos, &trimmed);
            (v.status, !remote.is_empty() || !local.is_empty())
        });
        let should_search =
            last_remote_query.with(|last| should_schedule_cloud_remote_search(&trimmed, status, has_cached, last));
        if !should_search {
            return;
        }
        let Some(on_search_remote) = cloud.with(|c| c.as_ref().map(|p| p.on_search_remote.clone())) else {
            return;
        };
        last_remote_query.with(|last| last.clone_from(&trimmed));
        let next_seq = remote_search_seq.with(|s| {
            *s = s.wrapping_add(1);
            *s
        });
        set_timeout(std::time::Duration::from_millis(300), move || {
            if remote_search_seq.with(|s| *s == next_seq)
                && listed.get_untracked()
                && mode.get_untracked() == Mode::CloudRepos
            {
                on_search_remote(trimmed);
            }
        });
    });
    let local_total_len = move || filtered.with(|(active, other)| active.len() + other.len());
    let clear_search = move || {
        query.set(String::new());
        highlighted.set(0);
        navigated.set(false);
    };
    let clear_cloud_search = move || {
        cloud_query.set(String::new());
        cloud_highlighted.set(0);
        cloud_navigated.set(false);
    };
    let leave_cloud = move || {
        clear_cloud_search();
        mode.set(Mode::Folders);
    };
    let reset = move || {
        mode.set(Mode::Folders);
        show_all_devices.set(false);
        clear_search();
        clear_cloud_search();
    };
    let close = move || {
        listed.set(false);
        reset();
    };
    let mark_escaped = move || {
        escaped.set(true);
        set_timeout(std::time::Duration::from_millis(0), move || {
            let _ = escaped.try_set(false);
        });
    };
    let open_cloud = move || {
        let status = cloud_view.with_untracked(|v| v.status);
        if !matches!(status, CloudReposStatus::Ready | CloudReposStatus::NoCodeHost) {
            return;
        }
        let carried = if status == CloudReposStatus::Ready { query.get_untracked() } else { String::new() };
        cloud_query.set(carried);
        cloud_highlighted.set(0);
        cloud_navigated.set(false);
        mode.set(Mode::CloudRepos);
        if status == CloudReposStatus::Ready
            && let Some(on_open) = cloud.with(|c| c.as_ref().map(|p| p.on_open.clone()))
        {
            on_open(false);
        }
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
        let at =
            filtered.with_untracked(|(active, other)| active.iter().chain(other).position(|e| e.id().as_str() == id));
        if let Some(at) = at {
            highlighted.set(at);
        }
    };
    let add = move || match chosen() {
        Some(computer) if computer.browsed => {
            browser.open(None);
            mode.set(Mode::Browsing);
        }
        Some(_) => {
            close();
            on_add();
        }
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
            let len = local_total_len();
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
            } else if searching() && has_cloud_picker && cloud_view.with_untracked(CloudReposView::ready) {
                open_cloud();
            }
        }
        "Escape" if searching() => {
            clear_search();
            mark_escaped();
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
                .child(muted(tr("app.line_picker.where_to_work"), Type::Meta).font_weight(STRONG))
                .child(when(several, move || switcher(active_name, active_here, open_devices)))
                .into_element()
        } else {
            when(several, move || view().pb_1().child(switcher(active_name, active_here, open_devices))).into_element()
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
                Tr("app.line_picker.search_folders"),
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
            chosen_places
                .with(|list| list.len() > 1 || (filtering && list.iter().any(|(_, place)| !matches_place(place, &q))))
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

        let other_unfiltered_len = move || {
            let list = computers();
            let Some(active) = active_computer(&list) else {
                return 0;
            };
            let active_key = active.key.clone();
            list.into_iter().filter(|c| c.key != active_key).map(|c| c.places.len()).sum::<usize>()
        };
        let active_section_header = when(
            move || active_len() > 0,
            move || {
                let heading = move || {
                    let count = active_len();
                    if several() {
                        let name = active_name();
                        SharedString::from(format!("{name} \u{00B7} {count}"))
                    } else {
                        let title = tr("app.line_file_browser.projects");
                        SharedString::from(format!("{title} \u{00B7} {count}"))
                    }
                };
                let expand_others = when(
                    move || !searching() && !show_all_devices.get() && other_unfiltered_len() > 0,
                    move || {
                        let more_label = move || {
                            let label_txt = tr("app.line_picker.other_devices");
                            let count = other_unfiltered_len();
                            SharedString::from(format!("{label_txt} ({count})"))
                        };
                        nsh_base::button()
                            .test_id("where-show-other-devices")
                            .flex_row()
                            .items_center()
                            .gap_0p5()
                            .px_1p5()
                            .py_0p5()
                            .rounded(crate::ui::paint::CORNER_SM)
                            .text_color(crate::ui::paint::MUTED_FG)
                            .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                            .active(|s| s.bg(crate::ui::paint::BORDER))
                            .focus_visible(focus_ring)
                            .accessibility_label(move || Some(more_label()))
                            .on_press(move || show_all_devices.set(true))
                            .child(label(more_label, Type::Micro))
                            .child(icon(Icon::ChevronRight, 11.0))
                    },
                );
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_1p5()
                    .py_0p5()
                    .child(muted(heading, Type::Micro).font_weight(STRONG))
                    .child(expand_others)
            },
        );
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
                let other_heading = move || {
                    let count = filtered.with(|(_, other)| other.len());
                    let title = tr("app.line_picker.other_devices");
                    SharedString::from(format!("{title} \u{00B7} {count}"))
                };
                view()
                    .gap_0p5()
                    .child(when(move || active_len() > 0 || !searching(), rule))
                    .child(muted(other_heading, Type::Micro).font_weight(STRONG).px_1p5().py_0p5())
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
                let chat_chosen = move || !has_active_chosen() && !has_cloud_chosen();
                let row = tile_row(
                    no_project_tile(),
                    tr("app.line_picker.no_project"),
                    muted(tr("app.sessions_pages.needs_no_folder"), Type::Micro),
                    tick(chat_chosen),
                )
                .test_id("where-just-chat")
                .selected(chat_chosen)
                .style_when(chat_chosen, |s| s.bg(|| theme().muted.opacity(0.55)))
                .accessibility_label(move || spoken(tr("app.line_picker.no_project"), chat_chosen()))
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
            move || local_total_len() == 0,
            move || {
                let says = move || empty_says(searching(), several().then(active_name));
                muted(says, Type::Step).px_1p5().py_1p5().text_pretty()
            },
        );

        let desktop = is_desktop();
        let on = when(several, move || muted(active_name, Type::Meta));
        let add_row = tile_row(glyph_tile(Icon::Plus), tr("app.line_picker.add_a_folder"), on, view())
            .test_id("where-add-folder")
            .when(!desktop, |b| b.min_h(px(room::touch_target())))
            .on_press(add)
            .nav_focus_in_trap(200, 10, false, move || {
                add();
                true
            });
        let cloud_row = has_cloud_picker.then(|| cloud_entry_row(cloud_view, query, several, active_name, open_cloud));
        let footer_actions = view().gap_0p5().child(rule()).child(cloud_row).child(add_row);

        view()
            .gap_0p5()
            .child(header)
            .child(search_bar)
            .child(selected_strip)
            .child(
                scroll().max_h(px(SECTIONS)).label(Tr("app.line_picker.where_to_work")).child(
                    view()
                        .gap_0p5()
                        .child(just_chat)
                        .child(empty)
                        .child(active_section_header)
                        .child(active_list)
                        .child(other_section),
                ),
            )
            .child(footer_actions)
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
            .rounded(crate::ui::paint::CORNER_SM)
            .text_color(crate::ui::paint::FOREGROUND)
            .transition_all()
            .duration(motion::INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .focus_visible(focus_ring)
            .accessibility_label(tr("app.line_picker.back_to_folders"))
            .on_press(move || mode.set(Mode::Folders))
            .nav_focus_scoped(NavZone::Session, 0, 0, false, move || {
                mode.set(Mode::Folders);
                true
            })
            .child(view().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::ChevronLeft, 15.0)))
            .child(label(Tr("app.line_picker.devices"), Type::Step).font_weight(STRONG));

        view().gap_0p5().child(view().flex_row().items_center().child(back)).child(rule()).child(
            scroll().max_h(px(SECTIONS)).label(Tr("app.line_picker.devices")).child(view().gap_0p5().child(each(
                computers,
                |computer: &Computer| computer.key.clone(),
                move |computer: ReadSignal<Computer>, _| computer_row(computer, pick),
            ))),
        )
    };

    let shown = move || {
        let active_name = move || chosen().map(|computer| computer.name).unwrap_or_default();
        dynamic(move || match mode.get() {
            Mode::Folders => folders_view().into_element(),
            Mode::Devices => devices_view().into_element(),
            Mode::Browsing => browser.build_with_after_take(move || mode.set(Mode::Folders), close).into_element(),
            Mode::CloudRepos => cloud_repos_view(
                cloud,
                cloud_view,
                cloud_query,
                cloud_highlighted,
                cloud_navigated,
                last_remote_query,
                several,
                active_name,
                leave_cloud,
                close,
                mark_escaped,
            )
            .into_element(),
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
                if mode.get_untracked() == Mode::CloudRepos {
                    leave_cloud();
                } else if mode.get_untracked() != Mode::Folders {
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
                    .w(px(room::floating(320.0)))
                    .p_1p5()
                    .gap_0p5()
                    .rounded(crate::ui::paint::CORNER_LG)
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::CARD)
                    .shadow_lg()
                    .child(shown)
            },
        )
    };
    motion::animate_popover(
        popover()
            .open(move || Some(listed.get()))
            // Escape clears what is typed or leaves a sub-view first, and only then closes the popover.
            .close_on_escape(move || mode.get() == Mode::Folders && !searching() && !escaped.get())
            .on_open_change(move |event: &PopoverEvent| {
                if let PopoverEvent::OpenChange(open, _) = event {
                    listed.set(*open);
                    if !*open {
                        reset();
                    }
                }
            })
            .on_cancel(move || {
                if escaped.get_untracked() {
                    escaped.set(false);
                } else if mode.get_untracked() == Mode::CloudRepos {
                    if !cloud_query.with_untracked(String::is_empty) {
                        clear_cloud_search();
                    } else {
                        leave_cloud();
                    }
                } else if mode.get_untracked() != Mode::Folders {
                    mode.set(Mode::Folders);
                } else if searching() {
                    clear_search();
                }
            })
            .placement(Placement::Top)
            .align(Align::Start)
            .offset(px(8.0))
            .margin(px(room::MARGIN))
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

/// What the folder list says with nothing in it: whether something is typed, and the chosen
/// device's name when there are several.
fn empty_says(searching: bool, device: Option<SharedString>) -> SharedString {
    match (searching, device) {
        (true, _) => tr("app.line_picker.no_matching_folders"),
        (false, Some(device)) => tr_args("app.line_picker.no_folders_on_device_yet", &[("device", &device)]),
        (false, None) => tr("app.line_picker.no_projects_yet"),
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
    // The Devices and Cloud repos sub-views have their own back headers inside the sheet.
    let title = move || match mode.get() {
        Mode::Folders | Mode::Devices | Mode::CloudRepos => tr("app.line_picker.where_to_work"),
        Mode::Browsing => tr("app.line_picker.add_a_folder_2"),
    };
    let sheet = move || {
        let done = BarButton::new("done-choosing", Icon::Check, "checkmark", || tr("common.done"), close);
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
            scroll().max_h(px(SECTIONS)).label(Tr("app.line_picker.machines")).child(view().gap_0p5().child(each(
                computers,
                |computer: &Computer| computer.key.clone(),
                move |computer: ReadSignal<Computer>, _| computer_row(computer, pick),
            )))
        };
        if !is_desktop() {
            let sheet_view = move || {
                let done = BarButton::new("done-machine", Icon::Check, "checkmark", || tr("common.done"), close);
                let body =
                    view().flex_1().min_h(px(0.0)).px_safe_area().pb_safe_area().child(view().p_4().child(rows()));
                let page =
                    stacked("machine", Some(PageBar::new(|| tr("app.line_picker.machine")).trail([done])), || {}, body);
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
                        .w(px(room::floating(280.0)))
                        .p_1p5()
                        .gap_0p5()
                        .rounded(crate::ui::paint::CORNER_LG)
                        .border_1()
                        .border_color(crate::ui::paint::BORDER)
                        .bg(crate::ui::paint::CARD)
                        .shadow_lg()
                        .child(muted(tr("app.line_picker.machine"), Type::Meta).font_weight(STRONG).px_1p5().py_1())
                        .child(rows())
                },
            )
        };
        motion::animate_popover(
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
                .margin(px(room::MARGIN))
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

/// The `No project` row on the start page.
/// Always stays a single-tap row; switching or pinning a computer lives in `MachinePicker` under
/// the composer.
pub fn just_chat_row(
    subtitle: impl Fn() -> SharedString + Copy + 'static,
    picked: impl Fn() -> bool + Copy + 'static,
    shortcut: Option<SharedString>,
    on_chat: impl Fn() + Copy + 'static,
) -> AnyElement {
    let under = muted(subtitle, Type::Meta).number_of_lines(1);
    let key_hint = shortcut.map(|s| muted(s, Type::Meta).number_of_lines(1));
    picked_tile_row(no_project_tile(), tr("app.line_picker.no_project"), under, view().child(key_hint), picked)
        .test_id("just-chat-row")
        .accessibility_label(tr("app.line_picker.no_project_needs_no_folder"))
        .on_press(on_chat)
        .nav_focus_scoped(NavZone::Session, 1, 10, false, move || {
            on_chat();
            true
        })
        .into_element()
}

#[cfg(test)]
mod tests;
