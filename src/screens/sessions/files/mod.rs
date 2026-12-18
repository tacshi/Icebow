//! The Right Stage's Files surface: a session's folders, what it changed, and the files it handed
//! over or was given, as three tabs of one surface. A file opened from the folders shows beside the
//! tree while the surface is wide; while it is narrow, it shows in place of the tabs, with a way
//! back to them.

use icebow_proto::SessionId;
use nsh_base::{tab, tabs, theme};
use nsh_core::{geometry::Axis, prelude::*};

mod changes;
mod diff_comment;
mod folder;
mod handed;

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{ActionId, NavZone},
    screens::panels::file::FileSurface,
    stage::{
        FilesTab, Presentation, Stage, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec,
    },
    ui::{
        BarButton, Corner, GhDetailTab, GitHubTone, Icon, LineField, NavFocusable, STRONG, Type, action_tooltip,
        bindable, corner, icon, icon_of, label, note, panes, small_icon_button, tool_button,
    },
};
use changes::ChangesTab;
use folder::FolderTab;
use handed::HandedTab;
pub(super) use handed::looked_at;

const FOLDER: &str = "folder";
const CHANGES: &str = "changes";
const HANDED: &str = "handed";
/// How wide the folder tree stands beside an opened file.
const TREE_W: f32 = 280.0;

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

    /// Whether the surface is wide enough to show an opened file beside the folder tree.
    fn wide(ctx: SurfaceContext) -> bool {
        panes() && ctx.presentation.get() == Presentation::Full
    }

    fn part(desk: Desk, ctx: SurfaceContext) -> Memo<Part> {
        let stage = desk.stage();
        computed(
            move || {
                if stage.shows_folder_file() && !Self::wide(ctx) { Part::File } else { Part::Tab(stage.files_tab()) }
            },
        )
    }

    /// The Folder tab while the surface is wide: the tree, and beside it the file opened from it.
    fn folder_beside(desk: Desk, folder: FolderTab, ctx: SurfaceContext) -> AnyElement {
        let stage = desk.stage();
        let shown = dynamic(move || {
            if !stage.shows_folder_file() {
                return view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p_4()
                    .child(note("Pick a file to see it here."))
                    .into_element();
            }
            untracked(|| {
                let file = FileSurface::new(desk);
                let close = move || stage.leave_folder_file();
                let bar = view()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(36.0))
                    .px_1p5()
                    .border_b_1()
                    .border_color(|| theme().border.opacity(0.6))
                    .child(file.header_leading(ctx))
                    .child(file.header_tools(ctx))
                    .child(
                        small_icon_button(Icon::Close, || "Close file".into())
                            .test_id("folder-file-close")
                            .on_press(close)
                            .nav_focus_scoped(NavZone::Stage, 0, 495, false, move || {
                                close();
                                true
                            }),
                    );
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .child(bar)
                    .child(view().flex_1().min_h(px(0.0)).child(file.body(ctx)))
                    .into_element()
            })
        });
        view()
            .flex_row()
            .flex_1()
            .min_h(px(0.0))
            .child(
                view()
                    .w(px(TREE_W))
                    .flex_shrink_0()
                    .min_h(px(0.0))
                    .border_r_1()
                    .border_color(|| theme().border.opacity(0.6))
                    .child(folder.body()),
            )
            .child(view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(shown))
            .into_element()
    }

    /// The tabs the Files surface offers for what the session has: always its folders, and its
    /// changes and handed or attached files once it has some (or one of those is chosen).
    fn items(counts: Option<&Counts>, chosen: FilesTab) -> Vec<GhDetailTab> {
        let badge = |count: u32| (count > 0).then(|| (SharedString::from(count.to_string()), GitHubTone::Neutral));
        let mut items = vec![GhDetailTab { key: FOLDER, glyph: Icon::Folder, label: "Folder", badge: None }];
        let changed = counts.map_or(0, |counts| counts.changed);
        if changed > 0 || chosen == FilesTab::Changes {
            items.push(GhDetailTab { key: CHANGES, glyph: Icon::Changes, label: "Changes", badge: badge(changed) });
        }
        let handed = counts.and_then(|counts| counts.handed);
        if handed.is_some() || chosen == FilesTab::Handed {
            let given_only = counts.is_some_and(|counts| counts.given_only);
            let (glyph, called) = if given_only { (Icon::Attach, "Attached") } else { (Icon::File, "Handed") };
            items.push(GhDetailTab { key: HANDED, glyph, label: called, badge: handed.and_then(badge) });
        }
        items
    }

    /// The surface's title while it has only its folders to show, and otherwise its tabs, in the
    /// header row so they take no row of their own.
    fn title_or_tabs(desk: Desk) -> AnyElement {
        let stage = desk.stage();
        let counts = computed(move || Self::counts(desk));
        let shape = computed(move || (counts.get(), stage.files_tab()));
        let choose = move |key: &'static str| {
            if let Some((host, session)) = untracked(|| stage.opened_folder()) {
                stage.show_files_tab(host, &session, tab_of(key));
            }
        };
        dynamic(move || {
            let (counts, chosen) = shape.get();
            let items = Self::items(counts.as_ref(), chosen);
            untracked(|| {
                if items.len() < 2 {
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
                let strip = items.into_iter().enumerate().map(|(at, item)| header_tab(item, at, stage, choose));
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        scroll().horizontal().child(
                            tabs()
                                .orientation(Some(Axis::Horizontal))
                                .accessibility_label("Files sections")
                                .flex_row()
                                .items_center()
                                .gap_0p5()
                                .child(strip.collect::<Vec<_>>()),
                        ),
                    )
                    .into_element()
            })
        })
        .into_element()
    }
}

/// One of the Files surface's tabs, compact enough for the header row.
fn header_tab(
    item: GhDetailTab,
    at: usize,
    stage: Stage,
    choose: impl Fn(&'static str) + Copy + 'static,
) -> AnyElement {
    let key = item.key;
    let on = move || key_of(stage.files_tab()) == key;
    let spoken = match &item.badge {
        Some((count, _)) => SharedString::from(format!("{}, {count}", item.label)),
        None => SharedString::from(item.label),
    };
    let badge = item.badge.map(|(count, _)| {
        view()
            .flex_shrink_0()
            .px_1p5()
            .rounded_full()
            .bg(|| theme().muted)
            .text_color(|| theme().muted_foreground)
            .child(label(move || count.clone(), Type::Micro).tabular_nums().font_weight(STRONG))
    });
    tab()
        .flex_shrink_0()
        .selected(on)
        .on_press(move || choose(key))
        .flex_row()
        .items_center()
        .gap_1p5()
        .h(px(26.0))
        .px_2()
        .rounded(|| corner(Corner::Small))
        .text_color(|| theme().muted_foreground)
        .hover(|s| s.text_color(|| theme().foreground).bg(|| theme().muted.opacity(0.6)))
        .style_when(on, |s| s.text_color(|| theme().foreground).bg(|| theme().muted))
        .accessibility_label(move || Some(spoken.clone()))
        .test_id(match key {
            FOLDER => "files-tab-folder",
            CHANGES => "files-tab-changes",
            _ => "files-tab-handed",
        })
        .child(icon(item.glyph, 13.0))
        .child(label(item.label, Type::Meta).number_of_lines(1).style_when(on, |s| s.font_weight(STRONG)))
        .child(badge)
        .nav_focus_scoped(NavZone::Stage, 0, 10 + at as u16, false, move || {
            choose(key);
            true
        })
        .into_element()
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
        let part = Self::part(desk, ctx);
        let in_file = computed(move || part.get() == Part::File);
        Some(
            dynamic(move || {
                if !in_file.get() {
                    return untracked(|| Self::title_or_tabs(desk));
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
        let part = Self::part(desk, ctx);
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
        let part = Self::part(desk, ctx);
        let wide = computed(move || Self::wide(ctx));
        let shown = dynamic(move || {
            let part = part.get();
            let wide = wide.get();
            untracked(|| match part {
                Part::File => FileSurface::new(desk).body(ctx),
                Part::Tab(FilesTab::Folder) if wide => Self::folder_beside(desk, folder, ctx),
                Part::Tab(FilesTab::Folder) => folder.body(),
                Part::Tab(FilesTab::Changes) => ChangesTab::new(desk).body(ctx),
                Part::Tab(FilesTab::Handed) => HandedTab::new(desk).body(ctx),
            })
        });
        view()
            .flex_1()
            .min_h(px(0.0))
            .test_id("files-surface")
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

/// The session bar's workspace tool on a computer: Files, whose Changes tab tells what the
/// session changed.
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
    view().flex_row().items_center().gap_0p5().child(when(has_session, files))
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
