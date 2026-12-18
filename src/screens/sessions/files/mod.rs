//! The Right Stage's Files surface: a session's folders, what it changed, and the files it handed
//! over or was given, as three tabs of one surface. A file opened from the folders shows in place
//! of the tabs, with a way back to them.

use icebow_proto::SessionId;
use nsh_base::theme;
use nsh_core::prelude::*;

mod changes;
mod diff_comment;
mod folder;
mod handed;

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{ActionId, NavZone},
    screens::panels::file::FileSurface,
    stage::{FilesTab, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        BarButton, Corner, GhDetailTab, GitHubTone, Icon, LineField, NavFocusable, STRONG, Type, action_tooltip,
        bindable, corner, gh_detail_tabs_in_stage, icon, icon_of, label, pressable, small_icon_button, tool_button,
    },
};
use changes::ChangesTab;
use folder::FolderTab;
use handed::HandedTab;
pub(super) use handed::looked_at;

const FOLDER: &str = "folder";
const CHANGES: &str = "changes";
const HANDED: &str = "handed";

fn key_of(tab: FilesTab) -> &'static str {
    match tab {
        FilesTab::Folder => FOLDER,
        FilesTab::Changes => CHANGES,
        FilesTab::Handed => HANDED,
    }
}

fn tab_of(key: &str) -> FilesTab {
    match key {
        CHANGES => FilesTab::Changes,
        HANDED => FilesTab::Handed,
        _ => FilesTab::Folder,
    }
}

/// How many files a part of the Files surface holds, and what its tab is called, for the session
/// the surface shows.
#[derive(Clone, Debug, PartialEq)]
struct Counts {
    changed: u32,
    handed: Option<u32>,
    given_only: bool,
}

/// Which part the Files surface shows: one of its tabs, or a file opened from the folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Tab(FilesTab),
    File,
}

pub(in crate::screens) struct FilesSurface {
    desk: Desk,
    folder: FolderTab,
}

impl FilesSurface {
    pub(in crate::screens) fn new(desk: Desk) -> Self {
        Self { desk, folder: FolderTab::new(desk) }
    }

    fn counts(desk: Desk) -> Option<Counts> {
        let (host, session) = desk.stage().opened_folder()?;
        let summary = host.session(&session)?;
        let handed = summary.handed.as_ref().map(|handed| handed.files);
        let attached = summary.attached.as_ref().map(|attached| attached.files);
        Some(Counts {
            changed: summary.changes.as_ref().map_or(0, |changes| changes.files),
            handed: handed.or(attached),
            given_only: handed.is_none() && attached.is_some(),
        })
    }

    fn part(desk: Desk) -> Memo<Part> {
        let stage = desk.stage();
        computed(move || if stage.shows_folder_file() { Part::File } else { Part::Tab(stage.files_tab()) })
    }

    fn tabs(desk: Desk) -> AnyElement {
        let stage = desk.stage();
        let counts = computed(move || Self::counts(desk));
        let choose = move |key: &'static str| {
            if let Some((host, session)) = untracked(|| stage.opened_folder()) {
                stage.show_files_tab(host, &session, tab_of(key));
            }
        };
        dynamic(move || {
            let counts = counts.get();
            let chosen = stage.files_tab();
            let badge = |count: u32| (count > 0).then(|| (SharedString::from(count.to_string()), GitHubTone::Neutral));
            let mut items = vec![GhDetailTab { key: FOLDER, glyph: Icon::Folder, label: "Folder", badge: None }];
            let changed = counts.as_ref().map_or(0, |counts| counts.changed);
            if changed > 0 || chosen == FilesTab::Changes {
                items.push(GhDetailTab { key: CHANGES, glyph: Icon::Changes, label: "Changes", badge: badge(changed) });
            }
            let handed = counts.as_ref().and_then(|counts| counts.handed);
            if handed.is_some() || chosen == FilesTab::Handed {
                let given_only = counts.as_ref().is_some_and(|counts| counts.given_only);
                let (glyph, called) = if given_only { (Icon::Attach, "Attached") } else { (Icon::File, "Handed") };
                items.push(GhDetailTab { key: HANDED, glyph, label: called, badge: handed.and_then(badge) });
            }
            untracked(|| {
                view()
                    .border_b_1()
                    .border_color(|| theme().border.opacity(0.6))
                    .child(gh_detail_tabs_in_stage(items, move || key_of(stage.files_tab()), choose))
                    .into_element()
            })
        })
        .into_element()
    }
}

impl Surface for FilesSurface {
    fn spec(&self) -> SurfaceSpec {
        let desk = self.desk;
        let stage = desk.stage();
        SurfaceSpec {
            id: SurfaceId::files(),
            scope: SurfaceScope::Host,
            title: computed(|| SharedString::from("Files")),
            close_label: computed(|| SharedString::from("Close files")),
            icon: Icon::Folder,
            symbol: "folder",
            min_width: 380.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || stage.opened_folder().is_some()),
            badge: computed(move || {
                let changed = Self::counts(desk)?.changed as usize;
                (changed > 0).then_some(SurfaceBadge::Count(changed))
            }),
        }
    }

    fn header_leading(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let stage = desk.stage();
        let part = Self::part(desk);
        let in_file = computed(move || part.get() == Part::File);
        Some(
            dynamic(move || {
                if !in_file.get() {
                    return view()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .gap_1p5()
                        .pl_1p5()
                        .child(
                            view()
                                .flex_shrink_0()
                                .text_color(|| theme().muted_foreground)
                                .child(icon_of(|| Icon::Folder, 13.0)),
                        )
                        .child(label("Files", Type::Meta).font_weight(STRONG).flex_shrink_0())
                        .into_element();
                }
                untracked(|| {
                    let back = move || stage.leave_folder_file();
                    view()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .child(
                            small_icon_button(Icon::ChevronLeft, || "Back to files".into())
                                .test_id("folder-file-back")
                                .on_press(back)
                                .nav_focus_scoped(NavZone::Stage, 0, 5, false, move || {
                                    back();
                                    true
                                }),
                        )
                        .child(FileSurface::new(desk).header_leading(ctx))
                        .into_element()
                })
            })
            .into_element(),
        )
    }

    fn header_tools(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let folder = self.folder;
        let part = Self::part(desk);
        Some(
            dynamic(move || {
                let part = part.get();
                untracked(|| match part {
                    Part::File => FileSurface::new(desk).header_tools(ctx).unwrap_or_else(|| view().into_element()),
                    Part::Tab(FilesTab::Folder) => folder.header_tools(),
                    Part::Tab(FilesTab::Changes) => ChangesTab::new(desk).header_tools(),
                    Part::Tab(FilesTab::Handed) => HandedTab::new(desk).header_tools(),
                })
            })
            .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let folder = self.folder;
        let part = Self::part(desk);
        let shown = dynamic(move || {
            let part = part.get();
            untracked(|| match part {
                Part::File => FileSurface::new(desk).body(ctx),
                Part::Tab(FilesTab::Folder) => folder.body(),
                Part::Tab(FilesTab::Changes) => ChangesTab::new(desk).body(ctx),
                Part::Tab(FilesTab::Handed) => HandedTab::new(desk).body(ctx),
            })
        });
        view()
            .flex_1()
            .min_h(px(0.0))
            .test_id("files-surface")
            .child(when(move || part.get() != Part::File, move || Self::tabs(desk)))
            .child(view().flex_1().min_h(px(0.0)).child(shown))
            .into_element()
    }
}

/// The session open on the computer spoken to, which the Files tools act on.
fn spoken_to(desk: Desk) -> Option<(Host, SessionId)> {
    let host = desk.current();
    host.open_session().map(|session| (host, session.id))
}

fn changed_count(desk: Desk) -> u32 {
    spoken_to(desk)
        .and_then(|(host, id)| host.session(&id))
        .and_then(|session| session.changes)
        .map_or(0, |changes| changes.files)
}

fn showing(desk: Desk, tab: FilesTab) -> bool {
    let stage = desk.stage();
    stage.is_surface_visible(&SurfaceId::files())
        && stage.files_tab() == tab
        && spoken_to(desk).is_some_and(|open| stage.opened_folder() == Some(open))
}

/// Shows or puts away `tab` of the Files surface for the open session, and gives the line back
/// its focus when the surface goes away on a computer.
fn toggle(desk: Desk, field: Option<LineField>, tab: FilesTab) -> bool {
    let Some((host, session)) = untracked(|| spoken_to(desk)) else { return false };
    if !desk.stage().toggle_files_tab(host, &session, tab)
        && is_desktop()
        && let Some(field) = field
    {
        field.focus();
    }
    true
}

/// Lets the Files shortcut show or put away the open session's folders from anywhere.
pub(super) fn bind_toggle(desk: Desk, field: LineField) {
    if let Some(kb) = crate::keybindings::current_keybindings() {
        kb.register_action(ActionId::StageToggleFiles, move || {
            let stage = desk.stage();
            if untracked(|| stage.is_surface_visible(&SurfaceId::files())) {
                stage.close_surface(&SurfaceId::files());
                if is_desktop() {
                    field.focus();
                }
                return true;
            }
            toggle(desk, Some(field), FilesTab::Folder)
        });
    }
}

/// The session bar's workspace tools on a computer: Files, and Changes with how many files the
/// session changed, while it changed any.
pub(super) fn buttons(desk: Desk, field: LineField) -> impl IntoElement {
    let has_session = move || spoken_to(desk).is_some();
    let files = move || {
        bindable(
            ActionId::StageToggleFiles,
            tool_button(Icon::Folder, action_tooltip(|| "Files".into(), ActionId::StageToggleFiles), move || {
                showing(desk, FilesTab::Folder)
            })
            .test_id("files-button")
            .on_press(move || {
                toggle(desk, Some(field), FilesTab::Folder);
            })
            .nav_focus_scoped(NavZone::Session, 0, 280, false, move || toggle(desk, Some(field), FilesTab::Folder)),
        )
    };
    let changes = move || {
        let count = move || changed_count(desk);
        let open = move || showing(desk, FilesTab::Changes);
        pressable()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(26.0))
            .px_2()
            .rounded(|| corner(Corner::Small))
            .text_color(|| theme().muted_foreground)
            .hover(|s| s.bg(|| theme().muted).text_color(|| theme().foreground))
            .style_when(open, |s| s.bg(|| theme().muted).text_color(|| theme().foreground))
            .selected(open)
            .test_id("changes-button")
            .accessibility_label(move || {
                let count = count();
                Some(SharedString::from(if count == 1 {
                    "Changes: 1 file".to_owned()
                } else {
                    format!("Changes: {count} files")
                }))
            })
            .on_press(move || {
                toggle(desk, Some(field), FilesTab::Changes);
            })
            .nav_focus_scoped(NavZone::Session, 0, 290, false, move || toggle(desk, Some(field), FilesTab::Changes))
            .child(icon(Icon::Changes, 14.0))
            .child(
                label(move || SharedString::from(count().to_string()), Type::Micro).tabular_nums().font_weight(STRONG),
            )
    };
    view()
        .flex_row()
        .items_center()
        .gap_0p5()
        .child(when(has_session, files))
        .child(when(move || changed_count(desk) > 0, changes))
}

/// The Files tool in the system's bar over a session (phones and tablets).
pub(super) fn bar_button(desk: Desk) -> BarButton {
    let name = move || {
        let count = changed_count(desk);
        SharedString::from(match count {
            0 => "Files".to_owned(),
            1 => "Files: 1 changed".to_owned(),
            count => format!("Files: {count} changed"),
        })
    };
    BarButton::new("files-button", Icon::Folder, "folder", name, move || {
        toggle(desk, None, FilesTab::Folder);
    })
    .shown_when(move || spoken_to(desk).is_some())
    .open_while(move || desk.stage().is_surface_open(&SurfaceId::files()), "folder.fill")
    .badge(move || {
        let count = changed_count(desk);
        (count > 0).then(|| SharedString::from(count.to_string()))
    })
}
