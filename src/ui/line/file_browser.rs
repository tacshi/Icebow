//! Remote host file & folder picker (`RemoteFilePicker`): lets mobile and desktop clients browse
//! any directory on the target paired computer and attach files or folders with zero upload.

use crate::i18n::Tr;
use crate::i18n::{tr, tr_args, tr_args_string, tr_string};
use std::rc::Rc;

use icebow_proto::{BrowseSort, FileEntry, FileListing};
use nsh_base::{ButtonElement, dialog, theme};
use nsh_core::{ModalAnimation, ModalPresentation, SheetDetent, prelude::*, time::unix_ms};

use super::along::file_size;
use crate::{
    keybindings::{NavZone, focus_scope},
    ui::{
        button::{Size, TILE, Variant, button, focus_ring, glyph_tile, small_icon_button},
        icons::{Icon, icon, icon_of},
        layout::{BarButton, PageBar, keyed_search, stack, stacked, waiting},
        motion,
        status::project_mark,
        text::{STRONG, Type, label, path_line},
        tokens::{self, Corner, Ink},
    },
};

const DIALOG_WIDTH: f32 = 540.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PickedRemoteFile {
    pub path: String,
    pub name: SharedString,
    pub is_dir: bool,
    pub bytes: Option<u64>,
}

pub struct RemoteFilePicker<HostName, Connected, Listing, Browse, OnAttach, OnLook> {
    pub host_name: HostName,
    pub connected: Connected,
    pub listing: Listing,
    pub on_browse: Browse,
    pub on_attach: OnAttach,
    /// Opens pictured entries full-screen to look at, by their (`name`, `src`) pairs and the
    /// index of the pressed one, before anything is confirmed.
    pub on_look: OnLook,
    pub open: Signal<bool>,
}

/// `path` as a person reads it in the toolbar: the home folder it sits under shortened to `~`
/// (so `/Users/shibang/Downloads` reads `~/Downloads` and fits beside the `Places`, `Recent` and
/// `Hidden` pills instead of running under them), anything else as written.
fn short_path(path: &str) -> SharedString {
    let slashed = path.replace('\\', "/");
    let mut rest = ["/Users/", "/home/"].iter().find_map(|root| slashed.strip_prefix(root));
    if rest.is_none()
        && slashed.as_bytes().get(1) == Some(&b':')
        && let Some(after_drive) = slashed.get(2..)
    {
        rest = ["/Users/", "/home/"].iter().find_map(|root| after_drive.strip_prefix(root));
    }
    match rest.and_then(|rest| rest.split_once('/').map(|(_, tail)| tail)) {
        Some(tail) => SharedString::from(format!("~/{tail}")),
        None if rest.is_some() => SharedString::from("~"),
        None => SharedString::from(path.to_owned()),
    }
}

/// Where `entry`'s picture itself is served from, when the host registered one for the listing:
/// its `preview` key under the listing's door base `from`. `None` for anything not pictured.
fn preview_url(from: &str, entry: &FileEntry) -> Option<SharedString> {
    if entry.is_dir || entry.preview.is_empty() {
        return None;
    }
    icebow_client::file_url(from, &entry.preview).map(SharedString::from)
}

fn leaf_name(path: &str) -> SharedString {
    let trimmed = path.trim_end_matches(['/', '\\']);
    let leaf = trimmed.rsplit(['/', '\\']).next().filter(|piece| !piece.is_empty());
    SharedString::from(leaf.unwrap_or(path).to_owned())
}

fn format_age(modified_ms: u64, now_ms: u64) -> Option<String> {
    if modified_ms == 0 || now_ms < modified_ms {
        return None;
    }
    let secs = (now_ms - modified_ms) / 1000;
    let text = if secs < 60 {
        tr_string("app.line_file_browser.just_now")
    } else if secs < 3600 {
        tr_args_string("app.line_file_browser.nm_ago", &[("n", &(secs / 60))])
    } else if secs < 86_400 {
        tr_args_string("app.line_file_browser.nh_ago", &[("n", &(secs / 3600))])
    } else if secs < 2 * 86_400 {
        tr_string("app.line_file_browser.yesterday")
    } else {
        tr_args_string("app.line_file_browser.nd_ago", &[("n", &(secs / 86_400))])
    };
    Some(text)
}

fn entry_subtitle(entry: &FileEntry, at_root: bool, now_ms: u64) -> SharedString {
    if at_root {
        return SharedString::from(entry.path.clone());
    }
    if entry.is_dir {
        let kind = if entry.project {
            tr("app.line_file_browser.project")
        } else if entry.repository {
            tr("app.line_file_browser.repository")
        } else {
            tr("app.line_along.folder")
        };
        return match format_age(entry.modified_ms, now_ms) {
            Some(age) => format!("{kind} \u{00b7} {age}").into(),
            None => kind,
        };
    }
    let ext = std::path::Path::new(&entry.name)
        .extension()
        .map_or_else(|| tr_string("app.line_along.file"), |ext| ext.to_string_lossy().to_uppercase());
    let size = file_size(entry.bytes);
    match format_age(entry.modified_ms, now_ms) {
        Some(age) => format!("{ext} \u{00b7} {size} \u{00b7} {age}").into(),
        None => format!("{ext} \u{00b7} {size}").into(),
    }
}

fn group_heading(group: &str) -> SharedString {
    match group {
        "session" => tr("app.line_file_browser.current_session"),
        "place" => tr("app.line_file_browser.quick_places"),
        "project" => tr("app.line_file_browser.projects"),
        "drive" => tr("app.line_file_browser.drives"),
        _ => SharedString::default(),
    }
}

fn matches_query(entry: &FileEntry, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name = entry.name.to_lowercase();
    let path = entry.path.to_lowercase();
    trimmed.split_whitespace().all(|term| {
        let term = term.to_lowercase();
        name.contains(&term) || path.contains(&term)
    })
}

fn muted(says: impl IntoReactive<SharedString>, kind: Type) -> Text {
    label(says, kind).text_color(|| theme().muted_foreground)
}

fn toggle_pill(
    active: impl Fn() -> bool + Copy + 'static,
    glyph: impl Fn() -> Icon + Copy + 'static,
    text: impl Fn() -> SharedString + Copy + 'static,
    spoken: impl Fn() -> SharedString + Copy + 'static,
    on_press: impl Fn() + Copy + 'static,
) -> ButtonElement {
    let scale = motion::press_scale(false);
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(if is_desktop() { 26.0 } else { 30.0 }))
        .px_2()
        .rounded(|| tokens::corner(Corner::Small))
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_with(move |s| {
            if active() {
                s.bg(|| theme().primary.opacity(0.16)).text_color(|| theme().primary)
            } else {
                s.bg(|| theme().muted).text_color(|| theme().muted_foreground)
            }
        })
        .hover(|s| s.bg(|| theme().border.opacity(0.65)))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(spoken()))
        .on_press(on_press)
        .child(icon_of(glyph, 13.0))
        .child(label(text, Type::Micro).font_weight(STRONG))
}

fn selected_pill(item: ReadSignal<PickedRemoteFile>, on_remove: impl Fn(&str) + Copy + 'static) -> ButtonElement {
    let path = item.with_untracked(|item| item.path.clone());
    let name = move || item.with(|item| item.name.clone());
    let glyph = item.with_untracked(|item| if item.is_dir { Icon::Folder } else { Icon::of_file(&item.name) });
    let scale = motion::press_scale(false);
    let remove_path = path.clone();
    nsh_base::button()
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(if is_desktop() { 26.0 } else { 32.0 }))
        .pl_2()
        .pr_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .text_color(|| theme().foreground)
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().border))
        .active(move |s| s.scale(scale))
        .focus_visible(focus_ring)
        .accessibility_label(move || Some(tr_args("app.line_session_picker.remove_name", &[("name", &name())])))
        .on_press(move || on_remove(&remove_path))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(glyph, 13.0)))
        .child(label(name, Type::Micro).font_weight(STRONG).number_of_lines(1).max_w(px(150.0)))
        .child(view().flex_shrink_0().text_color(|| theme().muted_foreground).child(icon(Icon::Close, 11.0)))
}

fn entry_tile(entry: &FileEntry, at_root: bool, preview: Option<SharedString>) -> AnyElement {
    if let Some(src) = preview {
        // The picture itself in the tile's slot, so pictured rows can be told apart and chosen
        // by sight; while it loads (or if it cannot), the muted tile shows.
        return view()
            .size(px(TILE))
            .flex_shrink_0()
            .rounded(|| tokens::corner(Corner::Small))
            .overflow_hidden()
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().muted)
            .child(
                image(nsh_core::element::ImageSrc::from(src))
                    .size_full()
                    .object_fit(nsh_core::ResizeMode::Cover)
                    .fade_duration(180.0),
            )
            .into_element();
    }
    if entry.is_dir && (entry.group == "session" || entry.project) {
        return project_mark(&SharedString::from(entry.name.clone()), TILE).into_element();
    }
    let glyph = if entry.is_dir {
        if at_root && entry.name == "Home" {
            Icon::Home
        } else if entry.repository {
            Icon::Branch
        } else {
            Icon::Folder
        }
    } else {
        Icon::of_file(&entry.name)
    };
    glyph_tile(glyph).into_element()
}

fn check_indicator(picked: impl Fn() -> bool + Copy + 'static) -> View {
    view()
        .size(px(22.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .rounded_full()
        .border_1()
        .transition_all()
        .duration(motion::INSTANT)
        .ease_out()
        .style_with(move |s| {
            if picked() {
                s.bg(|| theme().primary).border_color(|| theme().primary).text_color(|| theme().primary_foreground)
            } else {
                s.bg(|| theme().card.opacity(0.0))
                    .border_color(|| theme().border)
                    .text_color(|| theme().muted_foreground)
            }
        })
        .child(when(picked, || icon(Icon::Check, 13.0)))
}

impl<HostName, Connected, Listing, Browse, OnAttach, OnLook>
    RemoteFilePicker<HostName, Connected, Listing, Browse, OnAttach, OnLook>
where
    HostName: Fn() -> SharedString + Copy + 'static,
    Connected: Fn() -> bool + Copy + 'static,
    Listing: Fn() -> Option<FileListing> + Copy + 'static,
    Browse: Fn(Option<String>, bool, BrowseSort) + Copy + 'static,
    OnAttach: Fn(Vec<PickedRemoteFile>) + Copy + 'static,
    OnLook: Fn(Vec<(SharedString, SharedString)>, usize) + Copy + 'static,
{
    pub fn build(self) -> AnyElement {
        let Self { host_name, connected, listing, on_browse, on_attach, on_look, open } = self;
        let query = signal(String::new());
        let show_hidden = signal(false);
        let sort = signal(BrowseSort::Recent);
        let selected: Signal<Vec<PickedRemoteFile>> = signal(Vec::new());

        let reset = move || {
            batch(|| {
                query.set(String::new());
                show_hidden.set(false);
                sort.set(BrowseSort::Recent);
                selected.set(Vec::new());
            });
        };
        let close = move || {
            open.set(false);
            reset();
        };

        let navigate = move |path: Option<String>| {
            query.set(String::new());
            on_browse(path, show_hidden.get_untracked(), sort.get_untracked());
        };

        let go_up = move || {
            if let Some(FileListing { at: Some(_), up, .. }) = listing() {
                navigate(up);
            }
        };

        let toggle_pick = move |item: PickedRemoteFile| {
            selected.update(|all| {
                if let Some(pos) = all.iter().position(|existing| existing.path == item.path) {
                    all.remove(pos);
                } else {
                    all.push(item);
                }
            });
        };

        let remove_pick = move |path: &str| {
            selected.update(|all| all.retain(|existing| existing.path != path));
        };

        let is_picked = move |path: &str| selected.with(|all| all.iter().any(|item| item.path == path));

        let confirm = move || {
            let items = selected.get_untracked();
            if items.is_empty() {
                return;
            }
            on_attach(items);
            close();
        };

        let content = move || {
            let at = move || listing().and_then(|l| l.at);
            let at_root = move || at().is_none();

            let heading = move || match at() {
                Some(path) => leaf_name(&path),
                None => tr_args("app.line_file_browser.files_on_name", &[("name", &host_name())]),
            };

            let search_bar = {
                let typed = move || query.get();
                let on_type = move |text: String| query.set(text);
                let clear = move || query.set(String::new());
                let on_key = move |key: &str| {
                    if key == "Escape" && !query.with_untracked(String::is_empty) {
                        query.set(String::new());
                    }
                };
                view().child(keyed_search(
                    element_ref(),
                    Tr("app.line_file_browser.filter_files_and_folders"),
                    typed,
                    on_type,
                    clear,
                    on_key,
                    is_desktop(),
                ))
            };

            let toolbar = when(
                move || !at_root(),
                move || {
                    let toggle_sort = move || {
                        let next = match sort.get_untracked() {
                            BrowseSort::Recent => BrowseSort::Name,
                            BrowseSort::Name => BrowseSort::Recent,
                        };
                        sort.set(next);
                        on_browse(at(), show_hidden.get_untracked(), next);
                    };
                    let toggle_hidden = move || {
                        let next = !show_hidden.get_untracked();
                        show_hidden.set(next);
                        on_browse(at(), next, sort.get_untracked());
                    };
                    let go_places = move || navigate(None);
                    let path_text = move || short_path(&at().unwrap_or_default());
                    let sort_label = move || match sort.get() {
                        BrowseSort::Recent => tr("app.line_file_browser.recent"),
                        BrowseSort::Name => tr("app.files.a_to_z"),
                    };
                    let hidden_glyph = move || if show_hidden.get() { Icon::Eye } else { Icon::EyeOff };
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            view()
                                .flex_row()
                                .flex_1()
                                .min_w(px(0.0))
                                .items_center()
                                .gap_1p5()
                                .child(
                                    toggle_pill(
                                        || false,
                                        || Icon::Home,
                                        || tr("app.line_file_browser.places"),
                                        || tr("app.line_file_browser.back_to_quick_places"),
                                        go_places,
                                    )
                                    .flex_shrink_0(),
                                )
                                // The path takes what room the pills leave and ellipsizes there,
                                // never running under `Recent`/`Hidden` at a phone width.
                                .child(path_line(path_text).flex_1().min_w(px(0.0))),
                        )
                        .child(
                            view()
                                .flex_row()
                                .flex_shrink_0()
                                .items_center()
                                .gap_1()
                                .child(toggle_pill(
                                    move || sort.get() == BrowseSort::Recent,
                                    || Icon::Sliders,
                                    sort_label,
                                    move || {
                                        tr_args("app.line_file_browser.sort_order_order", &[("order", &sort_label())])
                                    },
                                    toggle_sort,
                                ))
                                .child(toggle_pill(
                                    move || show_hidden.get(),
                                    hidden_glyph,
                                    || tr("app.line_file_browser.hidden"),
                                    move || {
                                        if show_hidden.get() {
                                            tr("app.line_file_browser.hide_hidden_files")
                                        } else {
                                            tr("app.line_file_browser.show_hidden_files")
                                        }
                                    },
                                    toggle_hidden,
                                )),
                        )
                },
            );

            let filtered_entries = computed(move || {
                let Some(listed) = listing() else { return Vec::new() };
                let q = query.get();
                listed.entries.into_iter().filter(|entry| matches_query(entry, &q)).collect::<Vec<_>>()
            });

            let list_body = dynamic(move || {
                if !connected() && listing().is_none() {
                    return view()
                        .py_6()
                        .px_2()
                        .child(muted(
                            tr_args_string("app.line_file_browser.name_is_offline", &[("name", &host_name())]),
                            Type::Step,
                        ))
                        .into_element();
                }
                match listing() {
                    None => waiting(tr("app.line_file_browser.looking")).into_element(),
                    Some(FileListing { unreadable: Some(why), .. }) => {
                        view().py_4().px_2().child(muted(why, Type::Step).text_pretty()).into_element()
                    }
                    Some(listed) => {
                        let root_view = listed.at.is_none();
                        let door_from = listed.from.clone();
                        let now_ms = unix_ms().max(0.0) as u64;
                        let rows = move || {
                            let entries = filtered_entries.get();
                            let searching = !query.with(String::is_empty);
                            let mut out: Vec<(String, Option<SharedString>, FileEntry, String)> =
                                Vec::with_capacity(entries.len());
                            let mut prev_group = String::new();
                            for entry in entries {
                                let header = if root_view && !searching && entry.group != prev_group {
                                    prev_group = entry.group.clone();
                                    let label = group_heading(&entry.group);
                                    (!label.is_empty()).then_some(label)
                                } else {
                                    None
                                };
                                out.push((entry.path.clone(), header, entry, door_from.clone()));
                            }
                            out
                        };
                        let empty = when(
                            move || filtered_entries.with(Vec::is_empty),
                            move || {
                                let msg = move || {
                                    let q = query.get();
                                    if q.trim().is_empty() {
                                        tr("app.line_file_browser.no_files_in_this_folder")
                                    } else {
                                        tr_args("app.line_file_browser.no_matches_for_query", &[("query", &q.trim())])
                                    }
                                };
                                view().py_6().px_2().child(muted(msg, Type::Step))
                            },
                        );
                        let row_view = move |item: ReadSignal<(String, Option<SharedString>, FileEntry, String)>, _| {
                            dynamic(move || {
                                let (path, header, entry, from) = item.get();
                                let name: SharedString = entry.name.clone().into();
                                let sub = entry_subtitle(&entry, root_view, now_ms);
                                let preview = preview_url(&from, &entry);
                                let tile = entry_tile(&entry, root_view, preview.clone());
                                let is_dir = entry.is_dir;
                                let bytes = (!is_dir).then_some(entry.bytes);
                                let scale = motion::press_scale(false);

                                let main_row: AnyElement = if is_dir {
                                    let open_path = path.clone();
                                    let pick_path = path.clone();
                                    let pick_check_path = stored(path.clone());
                                    let pick_name = name.clone();
                                    let picked = move || pick_check_path.with(|p| is_picked(p));
                                    let folder_pick = PickedRemoteFile {
                                        path: pick_path,
                                        name: pick_name.clone(),
                                        is_dir: true,
                                        bytes: None,
                                    };
                                    let attach_folder_btn = (!root_view).then(move || {
                                        let folder_pick = folder_pick.clone();
                                        let label_name = pick_name.clone();
                                        nsh_base::button()
                                            .flex_shrink_0()
                                            .h(px(if is_desktop() { 26.0 } else { 30.0 }))
                                            .px_2()
                                            .rounded(|| tokens::corner(Corner::Small))
                                            .items_center()
                                            .justify_center()
                                            .transition_all()
                                            .duration(motion::INSTANT)
                                            .ease_out()
                                            .style_with(move |s| {
                                                if picked() {
                                                    s.bg(|| theme().primary).text_color(|| theme().primary_foreground)
                                                } else {
                                                    s.bg(|| theme().muted).text_color(|| theme().muted_foreground)
                                                }
                                            })
                                            .hover(|s| s.bg(|| theme().border))
                                            .active(move |s| s.scale(scale))
                                            .focus_visible(focus_ring)
                                            .accessibility_label(move || {
                                                Some(SharedString::from(if picked() {
                                                    tr_args_string(
                                                        "app.line_file_browser.remove_folder_name",
                                                        &[("name", &label_name)],
                                                    )
                                                } else {
                                                    tr_args_string(
                                                        "app.line_file_browser.attach_folder_name",
                                                        &[("name", &label_name)],
                                                    )
                                                }))
                                            })
                                            .on_press(move || toggle_pick(folder_pick.clone()))
                                            .child(
                                                label(
                                                    move || {
                                                        if picked() {
                                                            tr("app.line_file_browser.added")
                                                        } else {
                                                            tr("app.files.plus_attach")
                                                        }
                                                    },
                                                    Type::Micro,
                                                )
                                                .font_weight(STRONG),
                                            )
                                    });
                                    let open_btn = nsh_base::button()
                                        .flex_row()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .items_center()
                                        .gap_2p5()
                                        .py_1p5()
                                        .px_2()
                                        .min_h(px(if is_desktop() { 40.0 } else { tokens::touch_target() }))
                                        .rounded(|| tokens::corner(Corner::Small))
                                        .transition_all()
                                        .duration(motion::INSTANT)
                                        .ease_out()
                                        .hover(|s| s.bg(|| theme().muted))
                                        .active(|s| s.bg(|| theme().muted))
                                        .focus_visible(focus_ring)
                                        .accessibility_label(Some(tr_args(
                                            "app.line_file_browser.open_folder_name",
                                            &[("name", &name)],
                                        )))
                                        .on_press(move || navigate(Some(open_path.clone())))
                                        .child(tile)
                                        .child(
                                            view()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .child(
                                                    label(name.clone(), Type::Step)
                                                        .font_weight(STRONG)
                                                        .number_of_lines(1),
                                                )
                                                .child(muted(sub, Type::Micro).number_of_lines(1)),
                                        )
                                        .child(
                                            view()
                                                .flex_shrink_0()
                                                .text_color(|| theme().muted_foreground)
                                                .child(icon(Icon::ChevronRight, 16.0)),
                                        );
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap_1()
                                        .pr_1()
                                        .rounded(|| tokens::corner(Corner::Small))
                                        .style_when(picked, |s| s.bg(|| theme().primary.opacity(0.08)))
                                        .child(open_btn)
                                        .child(attach_folder_btn)
                                        .into_element()
                                } else {
                                    let pick_check_path = stored(path.clone());
                                    let picked = move || pick_check_path.with(|p| is_picked(p));
                                    let file_pick = PickedRemoteFile { path, name: name.clone(), is_dir: false, bytes };
                                    let spoken_name = name.clone();
                                    let texts = view()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .child(label(name.clone(), Type::Step).font_weight(STRONG).number_of_lines(1))
                                        .child(muted(sub, Type::Micro).number_of_lines(1));
                                    match preview {
                                        Some(src) => {
                                            // The thumbnail is its own press, beside the row's select
                                            // press (as a folder's `+ Attach` sits beside its open
                                            // press): look at the picture full-screen before
                                            // confirming, without choosing or unchoosing it.
                                            let look_name = name.clone();
                                            let look_btn = nsh_base::button()
                                                .flex_shrink_0()
                                                .items_center()
                                                .justify_center()
                                                .pl_2()
                                                .pr_2p5()
                                                .py_1p5()
                                                .min_h(px(if is_desktop() { 40.0 } else { tokens::touch_target() }))
                                                .rounded(|| tokens::corner(Corner::Small))
                                                .transition_all()
                                                .duration(motion::INSTANT)
                                                .ease_out()
                                                .hover(|s| s.bg(|| theme().muted))
                                                .active(|s| s.bg(|| theme().muted))
                                                .focus_visible(focus_ring)
                                                .accessibility_label(move || {
                                                    Some(tr_args(
                                                        "app.line_file_browser.look_at_name",
                                                        &[("name", &look_name)],
                                                    ))
                                                })
                                                .on_press(move || {
                                                    let shots: Vec<(SharedString, SharedString)> = filtered_entries
                                                        .get_untracked()
                                                        .iter()
                                                        .filter_map(|entry| {
                                                            preview_url(&from, entry)
                                                                .map(|s| (SharedString::from(entry.name.clone()), s))
                                                        })
                                                        .collect();
                                                    let first = shots.iter().position(|(_, s)| *s == src).unwrap_or(0);
                                                    on_look(shots, first);
                                                })
                                                .child(tile);
                                            let select_btn = nsh_base::button()
                                                .flex_1()
                                                .min_w(px(0.0))
                                                .flex_row()
                                                .items_center()
                                                .gap_2p5()
                                                .py_1p5()
                                                .pr_2()
                                                .min_h(px(if is_desktop() { 40.0 } else { tokens::touch_target() }))
                                                .rounded(|| tokens::corner(Corner::Small))
                                                .transition_all()
                                                .duration(motion::INSTANT)
                                                .ease_out()
                                                .hover(|s| s.bg(|| theme().muted))
                                                .active(|s| s.bg(|| theme().muted))
                                                .focus_visible(focus_ring)
                                                .accessibility_label(move || {
                                                    Some(SharedString::from(if picked() {
                                                        format!("{spoken_name}, selected")
                                                    } else {
                                                        tr_args_string(
                                                            "app.line_file_browser.select_name",
                                                            &[("name", &spoken_name)],
                                                        )
                                                    }))
                                                })
                                                .on_press(move || toggle_pick(file_pick.clone()))
                                                .child(texts)
                                                .child(check_indicator(picked));
                                            view()
                                                .flex_row()
                                                .items_center()
                                                .rounded(|| tokens::corner(Corner::Small))
                                                .style_when(picked, |s| s.bg(|| theme().primary.opacity(0.1)))
                                                .child(look_btn)
                                                .child(select_btn)
                                                .into_element()
                                        }
                                        None => nsh_base::button()
                                            .w_full()
                                            .flex_row()
                                            .items_center()
                                            .gap_2p5()
                                            .py_1p5()
                                            .px_2()
                                            .min_h(px(if is_desktop() { 40.0 } else { tokens::touch_target() }))
                                            .rounded(|| tokens::corner(Corner::Small))
                                            .transition_all()
                                            .duration(motion::INSTANT)
                                            .ease_out()
                                            .style_when(picked, |s| s.bg(|| theme().primary.opacity(0.1)))
                                            .hover(|s| s.bg(|| theme().muted))
                                            .active(move |s| s.scale(scale))
                                            .focus_visible(focus_ring)
                                            .accessibility_label(move || {
                                                Some(SharedString::from(if picked() {
                                                    format!("{spoken_name}, selected")
                                                } else {
                                                    tr_args_string(
                                                        "app.line_file_browser.select_name",
                                                        &[("name", &spoken_name)],
                                                    )
                                                }))
                                            })
                                            .on_press(move || toggle_pick(file_pick.clone()))
                                            .child(tile)
                                            .child(texts)
                                            .child(check_indicator(picked))
                                            .into_element(),
                                    }
                                };

                                let section_header = header
                                    .map(|text| muted(text, Type::Micro).font_weight(STRONG).px_2().pt_2p5().pb_0p5());
                                view().child(section_header).child(main_row)
                            })
                        };

                        scroll()
                            .flex_1()
                            .min_h(px(0.0))
                            .keyboard_taps(KeyboardTaps::Always)
                            .label(heading)
                            .child(view().gap_0p5().pb_2().child(empty).child(each(
                                rows,
                                |(path, _, _, _)| path.clone(),
                                row_view,
                            )))
                            .into_element()
                    }
                }
            });

            let selection_strip = when(
                move || selected.with(|all| !all.is_empty()),
                move || {
                    view().flex_row().flex_wrap().gap_1p5().pb_1().child(each(
                        move || selected.get(),
                        |item: &PickedRemoteFile| item.path.clone(),
                        move |item, _| selected_pill(item, remove_pick),
                    ))
                },
            );

            let attach_current_folder = when(
                move || !at_root(),
                move || {
                    let cur_picked = move || at().is_some_and(|p| is_picked(&p));
                    let label_text = move || {
                        if cur_picked() {
                            tr("app.line_file_browser.folder_added")
                        } else {
                            tr("app.line_file_browser.attach_folder")
                        }
                    };
                    button(Variant::Soft, Size::Md, label_text)
                        .accessibility_label(move || {
                            at().map(|p| {
                                tr_args("app.line_file_browser.attach_folder_name", &[("name", &leaf_name(&p))])
                            })
                        })
                        .on_press(move || {
                            if let Some(path) = at() {
                                let name = leaf_name(&path);
                                toggle_pick(PickedRemoteFile { path, name, is_dir: true, bytes: None });
                            }
                        })
                },
            );

            let confirm_label = move || {
                selected.with(|all| match all.as_slice() {
                    [] => tr("app.line_file_browser.select_files_to_attach"),
                    [only] => tr_args("app.line_file_browser.attach_name", &[("name", &only.name)]),
                    many => tr_args("app.line_file_browser.attach_n_items", &[("n", &many.len())]),
                })
            };

            let footer = view()
                .pt_2()
                .border_t_1()
                .border_color(|| theme().border)
                .gap_1p5()
                .child(selection_strip)
                .child(
                    view().flex_row().items_center().gap_2().child(attach_current_folder).child(
                        button(Variant::Primary, Size::Md, confirm_label)
                            .flex_1()
                            .disabled(move || selected.with(Vec::is_empty))
                            .test_id("remote-files-attach")
                            .on_press(confirm),
                    ),
                )
                .child(
                    muted(
                        move || tr_args("app.line_file_browser.stays_on_host_zero_upload", &[("host", &host_name())]),
                        Type::Micro,
                    )
                    .px_0p5(),
                );

            (heading, at_root, search_bar, toolbar, list_body, footer)
        };

        let present = move || {
            if !is_desktop() {
                let (heading, at_root, search_bar, toolbar, list_body, footer) = content();
                let close_btn =
                    BarButton::new("remote-files-close", Icon::Close, "xmark", || tr("common.close"), close);
                let keyboard = || keyboard_height().0 > 0.0;
                let back_row = when(
                    move || !at_root(),
                    move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1p5()
                            .child(small_icon_button(Icon::Back, || tr("app.line_file_browser.back")).on_press(go_up))
                            .child(label(heading, Type::Step).font_weight(STRONG).number_of_lines(1).flex_1())
                    },
                );
                let body = view().flex_1().min_h(px(0.0)).pb_keyboard().child(
                    view()
                        .flex_1()
                        .min_h(px(0.0))
                        .px_safe_area()
                        .pb_safe_area()
                        .style_when(keyboard, |s| s.pb(px(0.0)))
                        .child(
                            view()
                                .flex_1()
                                .min_h(px(0.0))
                                .px_4()
                                .pt_2()
                                .pb_3()
                                .gap_2()
                                .child(back_row)
                                .child(search_bar)
                                .child(toolbar)
                                .child(list_body)
                                .child(footer),
                        ),
                );
                let page = stacked("remote-files", Some(PageBar::new(heading).trail([close_btn])), || {}, body);
                return dialog()
                    .presentation(ModalPresentation::FormSheet)
                    .detents(vec![SheetDetent::Large])
                    .grabber(true)
                    .on_cancel(close)
                    .child(stack(page, None::<View>))
                    .into_element();
            }

            let card = focus_scope(
                NavZone::Session,
                move || open.get(),
                true,
                Some(Rc::new(move || {
                    if listing().and_then(|l| l.at).is_some() {
                        go_up();
                    } else {
                        close();
                    }
                    true
                })),
                move || {
                    let (heading, at_root, search_bar, toolbar, list_body, footer) = content();
                    let header = view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(|| theme().border)
                        .child(
                            view()
                                .flex_row()
                                .flex_1()
                                .min_w(px(0.0))
                                .items_center()
                                .gap_2()
                                .child(when(
                                    move || !at_root(),
                                    move || {
                                        small_icon_button(Icon::Back, || tr("app.line_file_browser.back"))
                                            .on_press(go_up)
                                    },
                                ))
                                .child(when(at_root, || {
                                    view().text_color(|| theme().muted_foreground).child(icon(Icon::Computer, 16.0))
                                }))
                                .child(label(heading, Type::Step).font_weight(STRONG).number_of_lines(1).flex_1()),
                        )
                        .child(small_icon_button(Icon::Close, || tr("common.close")).on_press(close));

                    view()
                        .w(|| px(tokens::floating(DIALOG_WIDTH)))
                        .h(|| px(560.0))
                        .max_h(|| relative(0.84))
                        .overflow_hidden()
                        .rounded(|| tokens::corner(Corner::Large))
                        .border_1()
                        .border_color(|| theme().border)
                        .bg(|| theme().card)
                        .shadow_xl()
                        .test_id("remote-file-picker")
                        .child(header)
                        .child(
                            view()
                                .flex_1()
                                .min_h(px(0.0))
                                .p_3()
                                .gap_2()
                                .child(search_bar)
                                .child(toolbar)
                                .child(list_body)
                                .child(footer),
                        )
                },
            );
            let backdrop = overlay()
                .inset_0()
                .focusable(false)
                .bg(|| tokens::ink(Ink::Scrim).opacity(0.45))
                .test_id("remote-files-backdrop")
                .on_press(close);
            let middle = view()
                .flex_1()
                .items_center()
                .justify_center()
                .p(px(tokens::MARGIN))
                .pointer_events(PointerEvents::BoxNone)
                .child(card);
            let room = overlay()
                .inset_0()
                .pt_safe_area()
                .px_safe_area()
                .pb_safe_area()
                .pointer_events(PointerEvents::BoxNone)
                .child(middle);
            dialog()
                .label(move || tr_args("app.line_file_browser.files_on_name", &[("name", &host_name())]))
                .animation(ModalAnimation::Fade)
                .on_cancel(close)
                .child(backdrop)
                .child(room)
                .into_element()
        };

        when(move || open.get(), present).into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[component]
    fn RemoteFilePickerBench() -> impl IntoElement {
        let open = signal(true);
        let listing: Signal<Option<FileListing>> = signal(Some(FileListing {
            at: None,
            up: None,
            entries: vec![
                FileEntry {
                    name: "Icebow".into(),
                    path: "/Users/me/Code/Icebow".into(),
                    is_dir: true,
                    repository: true,
                    project: true,
                    group: "session".into(),
                    ..FileEntry::default()
                },
                FileEntry {
                    name: "Desktop".into(),
                    path: "/Users/me/Desktop".into(),
                    is_dir: true,
                    group: "place".into(),
                    ..FileEntry::default()
                },
            ],
            unreadable: None,
            from: String::new(),
        }));
        let attached: Signal<Vec<PickedRemoteFile>> = signal(Vec::new());
        let looked: Signal<SharedString> = signal(SharedString::default());
        let browse = move |path: Option<String>, show_hidden: bool, _sort: BrowseSort| {
            if path.as_deref() == Some("/Users/me/Desktop") {
                let mut entries = vec![
                    FileEntry {
                        name: "shot.png".into(),
                        path: "/Users/me/Desktop/shot.png".into(),
                        is_dir: false,
                        bytes: 642_000,
                        modified_ms: 0,
                        preview: "linked/0123456789abcdef0123456789abcdef/shot.png".into(),
                        ..FileEntry::default()
                    },
                    FileEntry {
                        name: "logs".into(),
                        path: "/Users/me/Desktop/logs".into(),
                        is_dir: true,
                        ..FileEntry::default()
                    },
                ];
                if show_hidden {
                    entries.push(FileEntry {
                        name: ".env".into(),
                        path: "/Users/me/Desktop/.env".into(),
                        is_dir: false,
                        bytes: 120,
                        hidden: true,
                        ..FileEntry::default()
                    });
                }
                listing.set(Some(FileListing {
                    at: Some("/Users/me/Desktop".into()),
                    up: None,
                    entries,
                    unreadable: None,
                    from: "http://127.0.0.1:43210/get/benchkey/".into(),
                }));
            }
        };
        let content = move || {
            let picker = RemoteFilePicker {
                host_name: || "RockyMac".into(),
                connected: || true,
                listing: move || listing.get(),
                on_browse: browse,
                on_attach: move |items| attached.set(items),
                on_look: move |all: Vec<(SharedString, SharedString)>, first: usize| {
                    looked.set(all.get(first).map(|(name, _)| name.clone()).unwrap_or_default())
                },
                open,
            }
            .build();
            let status = text(move || {
                let names: Vec<String> = attached.with(|all| all.iter().map(|i| i.name.to_string()).collect());
                format!("Picked: {}", names.join(", "))
            });
            let looking = text(move || format!("Looking: {}", looked.get()));
            view().size_full().p_4().child(status).child(looking).child(picker)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(content)
    }

    #[test]
    fn remote_file_picker_browses_toggles_hidden_multi_selects_and_attaches() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<RemoteFilePickerBench>());
        config.environment.os = Os::MacOs;
        config.viewport = nsh_core::Size { width: px(900.0), height: px(700.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        app.wait_for("text:Files on RockyMac").unwrap();
        app.wait_for("text:Current session").unwrap();
        app.wait_for("label:Open folder Desktop").unwrap();

        // Drill into Desktop.
        app.press("label:Open folder Desktop").unwrap();
        app.wait_for("label:Select shot.png").unwrap();
        app.wait_for("label:Attach folder logs").unwrap();

        // The picture's thumbnail is its own press: looking at it full-screen before confirming
        // neither chooses nor unchooses it.
        app.press("label:Look at shot.png").unwrap();
        app.wait_for("text:Looking: shot.png").unwrap();

        // Reveal hidden files and select `.env`, `shot.png`, and `logs` folder.
        app.press("label:Show hidden files").unwrap();
        app.wait_for("label:Select .env").unwrap();
        app.press("label:Select shot.png").unwrap();
        app.press("label:Select .env").unwrap();
        app.press("label:Attach folder logs").unwrap();

        // Confirm attaches all 3 items and closes the dialog.
        app.press("id:remote-files-attach").unwrap();
        app.wait_for("text:Picked: shot.png, .env, logs").unwrap();
    }

    #[test]
    fn remote_file_picker_toolbar_path_stays_clear_of_the_pills_at_phone_width() {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};

        let mut config = EngineConfig::new(Root::of::<RemoteFilePickerBench>());
        config.environment.os = Os::Ios;
        config.viewport = nsh_core::Size { width: px(390.0), height: px(844.0) };
        let mut app = nsh_testing::Headless::start(config).unwrap();

        app.wait_for("label:Open folder Desktop").unwrap();
        app.press("label:Open folder Desktop").unwrap();
        app.wait_for("label:Select shot.png").unwrap();

        // The folder path ellipsizes in the room the pills leave it, at a phone width: it never
        // runs under `Recent` (the overlap this guards).
        let path = app.screen().layout("text:~/Desktop").unwrap().expect("toolbar path laid out").bounds;
        let recent = app.screen().layout("label:Sort order: Recent").unwrap().expect("sort pill laid out").bounds;
        let path_right = path.origin.x.0 + path.size.width.0;
        assert!(
            path_right <= recent.origin.x.0 + 0.5,
            "path {path:?} (right {path_right}) runs under Recent {recent:?} at phone width"
        );
    }

    #[test]
    fn toolbar_paths_read_from_home_as_tilde_and_otherwise_as_written() {
        assert_eq!(short_path("/Users/shibang/Downloads"), "~/Downloads");
        assert_eq!(short_path("/Users/shibang/Code/Icebow"), "~/Code/Icebow");
        assert_eq!(short_path("/Users/shibang"), "~");
        assert_eq!(short_path("/home/ada/Pictures"), "~/Pictures");
        assert_eq!(short_path(r"C:\Users\ada\Downloads"), "~/Downloads");
        assert_eq!(short_path("/Volumes/Data/pics"), "/Volumes/Data/pics");
        assert_eq!(short_path(""), "");
    }
}
