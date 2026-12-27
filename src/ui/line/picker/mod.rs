use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use crate::ui::room;
use std::rc::Rc;

use nsh_base::{ButtonElement, PopoverEvent, dialog, popover, theme};
use nsh_core::{ModalPresentation, SheetDetent, keymap::When, platform::Os, prelude::*};

mod cloud;

use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{NavFocusable, TILE, focus_ring, glyph_tile, hint_on, picked_tile_row, tile_row},
        chip::machine_chip,
        icons::{Icon, icon, icon_of},
        layout::{BarButton, PageBar, keyed_search, stack, stacked},
        motion,
        settings::projects::{FolderBrowser, Listing},
        status::{Reach, computer_glyph, project_mark},
        text::{STRONG, Type, label, path_line},
        tokens::{self, Ink},
    },
};
use cloud::{
    CLOUD_SECTIONS, cloud_entry_row, cloud_repos_view, should_schedule_cloud_remote_search, split_cloud_repos,
};
pub use cloud::{CloudRepo, CloudReposPicker, CloudReposStatus, CloudReposView};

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
        .flex_shrink_0()
        .px_1p5()
        .py_0p5()
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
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
                        let title = tr("app.line_files.projects");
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
                    glyph_tile(Icon::Agent),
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
    shortcut: Option<&'static str>,
    on_chat: impl Fn() + Copy + 'static,
) -> AnyElement {
    let under = muted(subtitle, Type::Meta).number_of_lines(1);
    let key_hint = shortcut.map(|s| muted(s, Type::Meta).number_of_lines(1));
    picked_tile_row(glyph_tile(Icon::Agent), tr("app.line_picker.no_project"), under, view().child(key_hint), picked)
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
mod tests {
    use super::*;

    fn sample_computers() -> Vec<Computer> {
        vec![
            Computer {
                key: "pc".into(),
                name: "ROCKYPC".into(),
                here: true,
                says: "Connected".into(),
                match_note: None,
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
                match_note: None,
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

        // Empty query shows only the active device's folders unless `include_other_devices` is set.
        let (active, other) = visible_entries(&computers, "", false);
        assert_eq!(active.len(), 2);
        assert!(active.iter().all(|e| e.computer_key == "pc"));
        assert!(other.is_empty());

        let (active_all, other_all) = visible_entries(&computers, "", true);
        assert_eq!(active_all.len(), 2);
        assert_eq!(other_all.len(), 2);
        assert!(other_all.iter().all(|e| e.computer_key == "mac"));

        // Query matching both devices splits into active first, then other devices.
        let (active, other) = visible_entries(&computers, "ice", false);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].computer_name, "ROCKYPC");
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].computer_name, "This Mac");

        // Query matching path on another device finds it under other devices.
        let (active, other) = visible_entries(&computers, "swift mirror", false);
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
                all_devices: None,
                cloud: None,
            };

            view().size_full().p_6().items_start().justify_end().child(picker.build(trigger))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn where_picker_swaps_devices_and_searches_across_devices() {
        let mut app = bench();
        // Default view shows ROCKYPC's section header and folders, with an inline button to expand
        // other computers' projects without needing to type a search query.
        app.wait_for("text:ROCKYPC \u{00B7} 2").unwrap();
        app.wait_for("id:where-show-other-devices").unwrap();
        app.wait_for("label:Leaflet").unwrap();
        assert_eq!(app.screen().count("label:MirrorPhone").unwrap(), 0);

        // Expanding other computers reveals This Mac's folders directly below ROCKYPC's.
        app.press("id:where-show-other-devices").unwrap();
        app.wait_for("label:MirrorPhone, This Mac").unwrap();

        // Tap the device pill to swap in the Devices view, then switch to This Mac (which resets
        // back to single-computer scope).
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
        app.wait_for("text:/^Other devices/").unwrap();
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
    fn where_picker_just_chat_clears_selected_folder_and_closes() {
        let mut app = bench();
        app.wait_for("id:where-just-chat").unwrap();
        app.press("id:where-just-chat").unwrap();
        app.wait_for("text:Where: ROCKYPC []").unwrap();
        app.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();
    }

    #[component]
    fn AddFolderBench() -> impl IntoElement {
        use crate::ui::settings::projects::Folder;

        let computers = signal(sample_computers());
        let listed = signal(false);
        let listing = signal(None::<Listing>);
        let added_local = signal(0usize);

        let on_choose = move |computer_key: &SharedString| {
            let target = computer_key.clone();
            computers.update(|list| {
                for c in list.iter_mut() {
                    c.chosen = c.key == target;
                }
            });
        };
        let on_open_folder = move |path: Option<SharedString>| {
            let next = match path {
                None => Listing {
                    at: None,
                    up: None,
                    folders: vec![Folder {
                        name: "FreshApp".into(),
                        path: "~/Code/FreshApp".into(),
                        repository: true,
                        project: false,
                    }],
                    unreadable: None,
                    not_project: false,
                },
                Some(dir) => {
                    Listing { at: Some(dir), up: None, folders: Vec::new(), unreadable: None, not_project: false }
                }
            };
            listing.set(Some(next));
        };
        let on_take_folder = move |path: SharedString| {
            computers.update(|list| {
                for c in list.iter_mut() {
                    if c.chosen {
                        for p in c.places.iter_mut() {
                            p.chosen = false;
                        }
                        c.places.push(Place {
                            key: "fresh".into(),
                            name: "FreshApp".into(),
                            path: path.clone(),
                            repository: true,
                            chosen: true,
                        });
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
                    SharedString::from(format!("Where: {device} [{picked}] local-adds={}", added_local.get()))
                })
            }));
            let picker = WherePicker {
                computers: move || computers.get(),
                on_choose,
                on_pick: |_: &SharedString, _: &SharedString| {},
                on_toggle: |_: &SharedString, _: &SharedString| {},
                on_chat: || {},
                on_add: move || added_local.update(|n| *n += 1),
                browser: FolderBrowser {
                    listing: move || listing.get(),
                    on_open: on_open_folder,
                    on_take: on_take_folder,
                },
                listed,
                all_devices: None,
                cloud: None,
            };
            view().size_full().p_6().items_start().justify_end().child(picker.build(trigger))
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn where_picker_add_folder_closes_after_taking_and_back_returns_to_folders() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        // Mobile sheet browsing a remote computer (`This Mac`, `browsed: true`):
        // - Back at browser root returns to the folder list without closing the sheet.
        // - Adding a folder replaces selection with that folder and dismisses the sheet.
        let mut mobile_cfg = EngineConfig::new(Root::of::<AddFolderBench>());
        mobile_cfg.environment.os = Os::Ios;
        mobile_cfg.viewport = Size { width: px(390.0), height: px(844.0) };
        let mut mobile = nsh_testing::Headless::start(mobile_cfg).unwrap();

        mobile.wait_for("id:open-where").unwrap();
        mobile.press("id:open-where").unwrap();
        mobile.press("id:where-device").unwrap();
        mobile.press("label:This Mac").unwrap();
        mobile.wait_for("id:where-add-folder").unwrap();

        mobile.press("id:where-add-folder").unwrap();
        mobile.wait_for("text:FreshApp").unwrap();
        mobile.press("label:Back").unwrap();
        mobile.wait_for("id:where-add-folder").unwrap();
        mobile.wait_for("id:done-choosing").unwrap();

        mobile.press("id:where-add-folder").unwrap();
        mobile.wait_for("text:FreshApp").unwrap();
        mobile.press("text:FreshApp").unwrap();
        mobile.wait_for("text:Add FreshApp").unwrap();
        mobile.press("text:Add FreshApp").unwrap();
        mobile.wait_for("text:Where: This Mac [FreshApp] local-adds=0").unwrap();
        mobile.wait_for_gone("id:done-choosing", std::time::Duration::from_secs(2)).unwrap();

        // Desktop popover on a local computer (`ROCKYPC`, `browsed: false`):
        // clicking Add a folder closes the popover and invokes `on_add`.
        let mut desktop_cfg = EngineConfig::new(Root::of::<AddFolderBench>());
        desktop_cfg.environment.os = Os::MacOs;
        desktop_cfg.viewport = Size { width: px(800.0), height: px(600.0) };
        let mut desktop = nsh_testing::Headless::start(desktop_cfg).unwrap();

        desktop.wait_for("id:open-where").unwrap();
        desktop.press("id:open-where").unwrap();
        desktop.wait_for("id:where-add-folder").unwrap();
        desktop.press("id:where-add-folder").unwrap();
        desktop.wait_for("text:Where: ROCKYPC [Icebow] local-adds=1").unwrap();
        desktop.wait_for_gone("label:Search folders", std::time::Duration::from_secs(2)).unwrap();
    }

    #[component]
    fn MachineAndChatBench() -> impl IntoElement {
        let computers = signal(vec![
            Computer {
                key: AUTO_MACHINE_KEY.into(),
                name: "Auto \u{00b7} This Mac".into(),
                here: true,
                says: "Best health, load & quota".into(),
                match_note: None,
                chosen: true,
                browsed: false,
                places: vec![],
            },
            Computer {
                key: "mac".into(),
                name: "This Mac".into(),
                here: true,
                says: "".into(),
                match_note: None,
                chosen: false,
                browsed: false,
                places: vec![],
            },
            Computer {
                key: "pc".into(),
                name: "ROCKYPC".into(),
                here: true,
                says: "".into(),
                match_note: None,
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
        };

        let content = move || {
            let status = text(move || {
                let active = computers.with(|list| active_computer(list).map(|c| c.name.clone())).unwrap_or_default();
                let mode = if folderless.get() { "No project" } else { "Project" };
                SharedString::from(format!("State: {active} · {mode}"))
            });
            let machine = MachinePicker { computers: move || computers.get(), on_choose }.build();
            let row = just_chat_row(
                || SharedString::from("Full agent \u{00b7} routes to the best computer"),
                move || folderless.get(),
                Some("\u{2318}0"),
                move || folderless.set(true),
            );
            view().size_full().p_6().gap_4().justify_end().child(status).child(machine).child(row)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn just_chat_row_stays_single_row_and_machine_picker_switches_between_auto_and_pinned() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<MachineAndChatBench>());
        config.environment.os = Os::MacOs;
        config.viewport = Size { width: px(800.0), height: px(600.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        app.wait_for("text:State: Auto \u{00b7} This Mac · Project").unwrap();
        assert_eq!(app.screen().count("id:just-chat-machine-mac").unwrap(), 0);
        app.press("id:just-chat-row").unwrap();
        app.wait_for("text:State: Auto \u{00b7} This Mac · No project").unwrap();

        app.press("id:machine-chip").unwrap();
        app.wait_for("text:Best health, load & quota").unwrap();
        app.press("label:ROCKYPC").unwrap();
        app.wait_for("text:State: ROCKYPC · No project").unwrap();

        app.press("id:machine-chip").unwrap();
        app.press("label:Auto \u{00b7} This Mac").unwrap();
        app.wait_for("text:State: Auto \u{00b7} This Mac · No project").unwrap();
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

        app.wait_for("id:just-chat-row").unwrap();
        app.press("id:just-chat-row").unwrap();
        app.wait_for("text:State: Auto \u{00b7} This Mac · No project").unwrap();

        app.press("id:machine-chip").unwrap();
        app.wait_for("id:done-machine").unwrap();
        app.press("label:ROCKYPC").unwrap();
        app.wait_for("text:State: ROCKYPC · No project").unwrap();
        app.wait_for_gone("id:done-machine", std::time::Duration::from_secs(2)).unwrap();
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
                        match_note: Some("Has Icebow".into()),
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
                        match_note: None,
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
                all_devices: None,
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
                cloud: None,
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

    #[test]
    fn computer_subtitle_prefers_project_match_note_when_present() {
        assert_eq!(computer_subtitle("", 3, None).as_str(), "3 folders");
        assert_eq!(computer_subtitle("Offline", 3, None).as_str(), "Offline \u{00B7} 3 folders");
        assert_eq!(computer_subtitle("", 3, Some("Has Icebow")).as_str(), "Has Icebow");
        assert_eq!(computer_subtitle("Offline", 3, Some("Has Icebow")).as_str(), "Offline \u{00B7} Has Icebow");
    }

    #[test]
    fn cloud_remote_search_fires_on_partial_matches_and_deduplicates_queries() {
        use cloud::matches_cloud_repo;

        // 2+ char queries fire even when cached matches exist so older repos outside the warm
        // cache remain discoverable; identical queries are deduplicated.
        assert!(should_schedule_cloud_remote_search("legacy", CloudReposStatus::Ready, false, ""));
        assert!(should_schedule_cloud_remote_search("legacy", CloudReposStatus::Ready, true, ""));
        assert!(!should_schedule_cloud_remote_search("legacy", CloudReposStatus::Ready, true, "legacy"));
        assert!(should_schedule_cloud_remote_search("legacy2", CloudReposStatus::Ready, true, "legacy"));
        // Single-char queries only hit remote when the cache has no matches.
        assert!(!should_schedule_cloud_remote_search("a", CloudReposStatus::Ready, true, ""));
        assert!(should_schedule_cloud_remote_search("z", CloudReposStatus::Ready, false, ""));
        assert!(!should_schedule_cloud_remote_search("legacy", CloudReposStatus::NoCodeHost, false, ""));
        assert!(!should_schedule_cloud_remote_search("", CloudReposStatus::Ready, false, ""));
        let repo = CloudRepo {
            key: "repo:github.com/acme/alpha".into(),
            computer: SharedString::default(),
            kind: icebow_proto::ForgeKind::GitHub,
            host: "github.com".into(),
            full_name: "acme/alpha".into(),
            name: "alpha".into(),
            subtitle: "acme \u{00b7} github.com".into(),
            description: "Payment webhook processor".into(),
            local: false,
            chosen: false,
        };
        assert!(matches_cloud_repo(&repo, "webhook"));
        assert!(!matches_cloud_repo(&repo, "billing"));
    }
}
