use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use std::rc::Rc;

use nsh_base::{ButtonElement, PopoverEvent, dialog, popover, theme};
use nsh_core::{ModalPresentation, SheetDetent, keymap::When, platform::Os, prelude::*};

use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{
            NavFocusable, TILE, focus_ring, forge_tile, glyph_tile, hint_on, picked_tile_row, small_icon_button,
            tile_row,
        },
        chip::machine_chip,
        icons::{Icon, icon, icon_of},
        layout::{BarButton, PageBar, keyed_search, stack, stacked},
        motion,
        settings::projects::{FolderBrowser, Listing},
        status::{Reach, computer_glyph, project_mark},
        text::{STRONG, Type, label, path_line},
        tokens::{self, Corner, Ink},
    },
};

const SECTIONS: f32 = 420.0;

/// Synthetic `Computer.key` representing automatic fleet computer routing in `MachinePicker`.
pub const AUTO_MACHINE_KEY: &str = "__auto__";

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudRepo {
    pub key: SharedString,
    pub kind: icebow_proto::ForgeKind,
    pub host: SharedString,
    pub full_name: SharedString,
    pub name: SharedString,
    pub subtitle: SharedString,
    pub description: SharedString,
    pub chosen: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudReposView {
    pub supported: bool,
    pub repos: Vec<CloudRepo>,
    pub loading: bool,
    pub searching_remote: bool,
    pub error: Option<SharedString>,
}

#[derive(Clone)]
pub struct CloudReposPicker {
    pub state: Rc<dyn Fn() -> CloudReposView>,
    pub on_open: Rc<dyn Fn(bool)>,
    pub on_search_remote: Rc<dyn Fn(String)>,
    pub on_pick: Rc<dyn Fn(&CloudRepo)>,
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
    /// Optional connected code-host repositories shown below local folders when the active host
    /// supports managed repositories.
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
        .child(muted(tr("app.line_picker.switch"), Type::Meta))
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

fn matches_cloud_repo(repo: &CloudRepo, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name = repo.name.to_lowercase();
    let full = repo.full_name.to_lowercase();
    let host = repo.host.to_lowercase();
    let desc = repo.description.to_lowercase();
    trimmed.split_whitespace().all(|term| {
        let term = term.to_lowercase();
        name.contains(&term) || full.contains(&term) || host.contains(&term) || desc.contains(&term)
    })
}

fn should_schedule_remote_search(
    trimmed: &str,
    supported: bool,
    has_local: bool,
    has_cloud: bool,
    last_searched: &str,
) -> bool {
    !trimmed.is_empty() && supported && !has_local && !has_cloud && last_searched != trimmed
}

fn cloud_repo_row(
    repo: ReadSignal<CloudRepo>,
    focused: impl Fn() -> bool + Copy + 'static,
    on_pick: impl Fn(&CloudRepo) + Copy + 'static,
) -> View {
    let reach = element_ref();
    effect(move || {
        if focused() {
            reach.reveal(RevealOptions::default().vertical(ScrollAlignment::Nearest).animated(false));
        }
    });
    let name = move || repo.with(|r| r.name.clone());
    let subtitle = move || repo.with(|r| r.subtitle.clone());
    let chosen = move || repo.with(|r| r.chosen);
    let kind = repo.with_untracked(|r| r.kind);
    let pick_press = move || {
        let item = repo.get_untracked();
        on_pick(&item);
    };
    let row = tile_row(forge_tile(kind), name, muted(subtitle, Type::Micro), tick(chosen))
        .selected(chosen)
        .accessibility_label(move || {
            let item = repo.get();
            Some(SharedString::from(format!(
                "{}, {}{}",
                item.name,
                item.subtitle,
                if item.chosen { ", selected" } else { "" }
            )))
        })
        .on_press(pick_press)
        .nav_focus_in_trap(30, 10, false, move || {
            pick_press();
            true
        });
    view()
        .element_ref(&reach)
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_when(move || !focused() && chosen(), |s| s.bg(|| theme().muted.opacity(0.55)))
        .style_when(focused, |s| s.bg(|| tokens::ink(Ink::Selection)))
        .hover(|s| s.bg(|| theme().muted))
        .child(row)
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
        let Self { computers, on_choose, on_pick, on_toggle, on_chat, on_add, browser, listed, cloud } = self;
        let mode = signal(Mode::Folders);
        let query = signal(String::new());
        let highlighted = signal(0usize);
        let navigated = signal(false);
        // Escape cleared what was typed: the popover, which may hear the same key, stays open.
        let escaped = signal(false);
        let remote_search_seq = stored(0_u64);
        let last_remote_query = stored(String::new());
        let cloud = stored(cloud);
        effect(move || {
            if listed.get()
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
        let has_active_chosen = move || chosen_places.with(|list| !list.is_empty());
        let filtered = computed(move || {
            let list = computers();
            query.with(|query| visible_entries(&list, query))
        });
        let cloud_view = computed(move || {
            let state_fn = cloud.with(|c| c.as_ref().map(|p| p.state.clone()));
            state_fn.map(|f| f()).unwrap_or_default()
        });
        let cloud_filtered = computed(move || {
            let q = query.get();
            cloud_view.with(|view| {
                if !view.supported {
                    return Vec::new();
                }
                view.repos.iter().filter(|repo| matches_cloud_repo(repo, &q)).cloned().collect::<Vec<_>>()
            })
        });
        let has_cloud_chosen = move || cloud_view.with(|v| v.repos.iter().any(|r| r.chosen));
        effect(move || {
            if !listed.get() {
                last_remote_query.with(String::clear);
                return;
            }
            let q = query.get();
            let trimmed = q.trim().to_owned();
            if trimmed.is_empty() {
                last_remote_query.with(String::clear);
                return;
            }
            let has_local = filtered.with(|(a, o)| !a.is_empty() || !o.is_empty());
            let has_cloud = cloud_filtered.with(|list| !list.is_empty());
            let supported = cloud_view.with_untracked(|v| v.supported);
            let already = last_remote_query
                .with(|last| !should_schedule_remote_search(&trimmed, supported, has_local, has_cloud, last));
            if already {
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
                if remote_search_seq.with(|s| *s == next_seq) && listed.get_untracked() {
                    on_search_remote(trimmed);
                }
            });
        });
        let total_len =
            move || filtered.with(|(active, other)| active.len() + other.len()) + cloud_filtered.with(Vec::len);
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
                let local_len = filtered.with_untracked(|(active, other)| active.len() + other.len());
                if at < local_len {
                    let picked = filtered.with_untracked(|(active, other)| active.iter().chain(other).nth(at).cloned());
                    if let Some(entry) = picked {
                        pick(&entry.computer_key, &entry.place.key);
                    }
                } else if let Some(on_pick) = cloud.with(|c| c.as_ref().map(|p| p.on_pick.clone()))
                    && let Some(repo) = cloud_filtered.with_untracked(|list| list.get(at - local_len).cloned())
                {
                    on_pick(&repo);
                    close();
                }
            }
            "Escape" if searching() => {
                clear_search();
                escaped.set(true);
            }
            _ => {}
        };

        let folders_view = move || {
            let has_any_places = move || {
                computers().iter().any(|computer| !computer.places.is_empty())
                    || cloud_view.with(|v| v.supported && (!v.repos.is_empty() || v.loading))
            };
            let active_entries = move || filtered.with(|(active, _)| active.clone());
            let other_entries = move || filtered.with(|(_, other)| other.clone());
            let active_len = move || filtered.with(|(active, _)| active.len());
            let local_len = move || filtered.with(|(active, other)| active.len() + other.len());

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
                        .child(
                            muted(tr("app.line_picker.other_devices"), Type::Micro)
                                .font_weight(STRONG)
                                .px_1p5()
                                .py_0p5(),
                        )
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
                        muted(tr("app.line_picker.full_agent_not_tied_to_a_folder"), Type::Micro),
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

            let cloud_section = when(
                move || {
                    cloud_view.with(|v| {
                        v.supported
                            && (v.loading
                                || v.searching_remote
                                || v.error.is_some()
                                || !cloud_filtered.with(Vec::is_empty))
                    })
                },
                move || {
                    let heading_row = view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px_1p5()
                        .py_0p5()
                        .child(
                            muted(tr("app.line_picker.code_hosts"), Type::Micro)
                                .font_weight(STRONG)
                                .role(AccessibilityRole::Header),
                        )
                        .child(when(
                            move || cloud_view.with(|v| !v.loading && !v.searching_remote),
                            move || {
                                small_icon_button(Icon::Refresh, || {
                                    tr("app.line_picker.refresh_code_host_repositories")
                                })
                                .on_press(move || {
                                    last_remote_query.with(String::clear);
                                    if let Some(on_open) = cloud.with(|c| c.as_ref().map(|p| p.on_open.clone())) {
                                        on_open(true);
                                    }
                                })
                            },
                        ));
                    let status_line = dynamic(move || {
                        let view_state = cloud_view.get();
                        if view_state.loading && view_state.repos.is_empty() {
                            return muted(tr("app.line_picker.looking_up_repositories"), Type::Micro)
                                .px_1p5()
                                .py_1()
                                .into_element();
                        }
                        if view_state.searching_remote {
                            return muted(tr("app.line_picker.searching_code_hosts"), Type::Micro)
                                .px_1p5()
                                .py_1()
                                .into_element();
                        }
                        if let Some(err) = view_state.error {
                            return view()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .px_1p5()
                                .py_1()
                                .child(muted(err, Type::Micro).flex_1().text_pretty())
                                .child(
                                    nsh_base::button()
                                        .px_2()
                                        .py_0p5()
                                        .rounded(|| tokens::corner(Corner::Small))
                                        .bg(|| theme().muted)
                                        .text_color(|| theme().foreground)
                                        .on_press(move || {
                                            last_remote_query.with(String::clear);
                                            if let Some(on_open) = cloud.with(|c| c.as_ref().map(|p| p.on_open.clone()))
                                            {
                                                on_open(true);
                                            }
                                        })
                                        .child(label(Tr("common.retry"), Type::Micro).font_weight(STRONG)),
                                )
                                .into_element();
                        }
                        view().into_element()
                    });
                    let rows = each(
                        move || cloud_filtered.get(),
                        |repo: &CloudRepo| repo.key.clone(),
                        move |repo: ReadSignal<CloudRepo>, at: ReadSignal<usize>| {
                            let focused = move || show_highlight() && highlighted.get() == local_len() + at.get();
                            cloud_repo_row(repo, focused, move |picked| {
                                if let Some(on_pick) = cloud.with(|c| c.as_ref().map(|p| p.on_pick.clone())) {
                                    on_pick(picked);
                                }
                                close();
                            })
                        },
                    );
                    view()
                        .gap_0p5()
                        .child(when(move || local_len() > 0 || !searching(), rule))
                        .child(heading_row)
                        .child(status_line)
                        .child(rows)
                },
            );

            let empty = when(
                move || {
                    total_len() == 0
                        && !cloud_view.with(|v| v.supported && (v.loading || v.searching_remote || v.error.is_some()))
                },
                move || {
                    let says = move || empty_says(searching(), several().then(active_name));
                    muted(says, Type::Step).px_1p5().py_1p5().text_pretty()
                },
            );

            let on = when(several, move || muted(active_name, Type::Meta));
            let adding = view().child(rule()).child(
                tile_row(glyph_tile(Icon::Plus), tr("app.line_picker.add_a_folder"), on, view())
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
                    scroll().max_h(px(SECTIONS)).label(Tr("app.line_picker.where_to_work")).child(
                        view()
                            .gap_0p5()
                            .child(just_chat)
                            .child(empty)
                            .child(active_list)
                            .child(other_section)
                            .child(cloud_section),
                    ),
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
                .accessibility_label(tr("app.line_picker.back_to_folders"))
                .on_press(move || mode.set(Mode::Folders))
                .nav_focus_scoped(NavZone::Session, 0, 0, false, move || {
                    mode.set(Mode::Folders);
                    true
                })
                .child(view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronLeft, 15.0)))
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
    // The list of devices has its own way back in the sheet, named Devices.
    let title = move || match mode.get() {
        Mode::Folders | Mode::Devices => tr("app.line_picker.where_to_work"),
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
                        .w(px(tokens::floating(280.0)))
                        .p_1p5()
                        .gap_0p5()
                        .rounded(|| tokens::corner(Corner::Large))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().card)
                        .shadow_lg()
                        .child(muted(tr("app.line_picker.machine"), Type::Meta).font_weight(STRONG).px_1p5().py_1())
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
        .accessibility_label(tr("app.line_picker.no_project_full_agent"))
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
                cloud: None,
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
    fn cloud_remote_search_deduplicates_queries_and_matches_descriptions() {
        assert!(should_schedule_remote_search("legacy", true, false, false, ""));
        assert!(!should_schedule_remote_search("legacy", true, false, false, "legacy"));
        assert!(should_schedule_remote_search("legacy2", true, false, false, "legacy"));
        assert!(!should_schedule_remote_search("legacy", true, false, true, ""));
        assert!(!should_schedule_remote_search("", true, false, false, ""));
        let repo = CloudRepo {
            key: "repo:github.com/acme/alpha".into(),
            kind: icebow_proto::ForgeKind::GitHub,
            host: "github.com".into(),
            full_name: "acme/alpha".into(),
            name: "alpha".into(),
            subtitle: "acme \u{00b7} github.com".into(),
            description: "Payment webhook processor".into(),
            chosen: false,
        };
        assert!(matches_cloud_repo(&repo, "webhook"));
        assert!(!matches_cloud_repo(&repo, "billing"));
    }
}
