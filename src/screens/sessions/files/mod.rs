//! The Right Stage's Files surface: a session's folders and what it changed, as two sections of
//! one surface. A file opened from the folders shows beside the tree while the surface is wide;
//! while it is narrow, it shows in place of the tree, with a way back to it.

use std::rc::Rc;

use crate::i18n::{Tr, tr, tr_args_string, tr_string};
use icebow_proto::SessionId;
use nsh_base::{tab, tabs, theme};
use nsh_core::{geometry::Axis, prelude::*};

mod changes;
mod diff_comment;
mod folder;
mod git;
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
        BarAction, BarButton, FoldPosture, INSTANT, Icon, Ink, LineField, NavFocusable, STRONG, Type, action_tooltip,
        bindable, fold_posture, icon, icon_of, ink, label, note, panes, small_icon_button, tool_button, touch_target,
    },
};
use changes::ChangesTab;
use folder::FolderTab;
pub(in crate::screens) use handed::HandedSurface;
pub(super) use handed::looked_at;

const FOLDER: &str = "folder";
const CHANGES: &str = "changes";
/// How wide the folder tree stands beside an opened file.
const TREE_W: f32 = 280.0;

fn key_of(tab: FilesTab) -> &'static str {
    match tab {
        FilesTab::Folder => FOLDER,
        FilesTab::Changes => CHANGES,
    }
}

fn tab_of(key: &str) -> FilesTab {
    match key {
        CHANGES => FilesTab::Changes,
        _ => FilesTab::Folder,
    }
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

    fn changed_files(desk: Desk) -> u32 {
        let Some((host, session)) = desk.stage().opened_folder() else { return 0 };
        host.session(&session).and_then(|summary| summary.changes).map_or(0, |changes| changes.files)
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

    /// Narrow-mode file view with its own local header bar (used when the Stage switcher bar owns
    /// Row 2 so the file's back button, path, and actions stay directly above the file body).
    fn file_with_local_bar(desk: Desk, ctx: SurfaceContext) -> AnyElement {
        let stage = desk.stage();
        let file = FileSurface::new(desk);
        let back = move || stage.leave_folder_file();
        let bar_h = if is_desktop() { 34.0 } else { touch_target() };
        let bar = view()
            .flex_row()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .h(px(bar_h))
            .px(px(if is_desktop() { 6.0 } else { 8.0 }))
            .border_b_1()
            .border_color(|| theme().border.opacity(0.6))
            .child(
                small_icon_button(Icon::ChevronLeft, || tr("app.sessions_files.back_to_files"))
                    .test_id("folder-file-back")
                    .on_press(back)
                    .nav_focus_scoped(NavZone::Stage, 0, 5, false, move || {
                        back();
                        true
                    }),
            )
            .child(file.header_leading(ctx))
            .child(file.header_tools(ctx));
        view()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .child(bar)
            .child(view().flex_1().min_h(px(0.0)).child(file.body(ctx)))
            .into_element()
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
                    .child(note(tr("app.sessions_files.pick_a_file_to_see_it_here")))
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
                        small_icon_button(Icon::Close, || tr("app.sessions_files.close_file"))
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
        let book_hinge = move || fold_posture().hinge_width();
        let tree_width = move || match fold_posture() {
            FoldPosture::Book { left_width, .. } => left_width,
            _ => TREE_W,
        };
        let hinge_spacer = view()
            .flex_shrink_0()
            .style_with(move |s| s.w(px(book_hinge())))
            .pointer_events(PointerEvents::None)
            .accessibility_elements_hidden(true)
            .test_id("files-book-hinge");
        view()
            .flex_row()
            .flex_1()
            .min_h(px(0.0))
            .child(
                view()
                    .style_with(move |s| s.w(px(tree_width())))
                    .flex_shrink_0()
                    .min_h(px(0.0))
                    .style_when(
                        move || book_hinge() == 0.0,
                        |s| s.border_r_1().border_color(|| theme().border.opacity(0.6)),
                    )
                    .child(folder.body()),
            )
            .child(hinge_spacer)
            .child(view().flex_1().min_w(px(0.0)).min_h(px(0.0)).child(shown))
            .into_element()
    }

    /// The sections the Files surface offers for what the session has: always its folders, and its
    /// changes once it has some (or Changes is currently chosen).
    fn items(changed: u32, chosen: FilesTab) -> Vec<Section> {
        let mut items =
            vec![Section { key: FOLDER, glyph: Icon::Folder, label: tr("app.line_along.folder"), count: None }];
        if changed > 0 || chosen == FilesTab::Changes {
            items.push(Section {
                key: CHANGES,
                glyph: Icon::Changes,
                label: tr("app.sessions_files.changes"),
                count: (changed > 0).then(|| changed.to_string().into()),
            });
        }
        items
    }

    /// The surface's title while it has only its folders to show, and otherwise its tabs, in the
    /// single-surface header row so they take no row of their own.
    fn title_or_tabs(desk: Desk) -> AnyElement {
        let stage = desk.stage();
        let changed = computed(move || Self::changed_files(desk));
        let shape = computed(move || (changed.get(), stage.files_tab()));
        let choose = move |key: &'static str| {
            let next = tab_of(key);
            if next == FilesTab::Folder {
                stage.leave_folder_file();
            }
            if let Some((host, session)) = untracked(|| stage.opened_folder()) {
                stage.show_files_tab(host, &session, next);
            }
        };
        dynamic(move || {
            let (changed, chosen) = shape.get();
            let items = Self::items(changed, chosen);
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
                                .text_color(crate::ui::paint::MUTED_FG)
                                .child(icon_of(|| Icon::Folder, 13.0)),
                        )
                        .child(label(Tr("app.line_along.files"), Type::Meta).font_weight(STRONG).flex_shrink_0())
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
                                .accessibility_label(tr("app.sessions_files.files_sections"))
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

    /// Inline content inside the active `Files` pill in the Stage switcher bar: renders the plain
    /// `Files` label when only Folder exists, or expands into a concentric `Folder | Changes N`
    /// segmented pill when the session has changes.
    fn switcher_tab_content(desk: Desk) -> AnyElement {
        let stage = desk.stage();
        let changed = computed(move || Self::changed_files(desk));
        let shape = computed(move || (changed.get(), stage.files_tab()));
        let choose = move |key: &'static str| {
            let next = tab_of(key);
            if next == FilesTab::Folder {
                stage.leave_folder_file();
            }
            if let Some((host, session)) = untracked(|| stage.opened_folder()) {
                stage.show_files_tab(host, &session, next);
            }
        };
        let desktop = is_desktop();
        let tab_icon_size = if desktop { 12.0 } else { 15.0 };
        let tab_text_type = if desktop { Type::Meta } else { Type::Step };
        let tab_v_slop = if desktop { 0.0 } else { 4.0 };
        dynamic(move || {
            let (changed, chosen) = shape.get();
            let items = Self::items(changed, chosen);
            untracked(|| {
                if items.len() < 2 {
                    return crate::ui::pressable()
                        .flex_row()
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .h_full()
                        .items_center()
                        .gap(px(if desktop { 4.0 } else { 6.0 }))
                        .pl(px(if desktop { 8.0 } else { 10.0 }))
                        .pr(px(if desktop { 4.0 } else { 6.0 }))
                        .rounded(crate::ui::paint::CORNER_SM)
                        .hit_slop(EdgeInsets {
                            top: px(tab_v_slop),
                            right: px(0.0),
                            bottom: px(tab_v_slop),
                            left: px(0.0),
                        })
                        .text_color(crate::ui::paint::FOREGROUND)
                        .role(AccessibilityRole::Tab)
                        .selected(|| true)
                        .accessibility_label(|| Some(tr("app.line_along.files")))
                        .test_id("stage-tab-files")
                        .on_press(move || stage.focus_surface(SurfaceId::files()))
                        .child(view().flex_shrink_0().child(icon_of(|| Icon::Folder, tab_icon_size)))
                        .child(
                            label(Tr("app.line_along.files"), tab_text_type)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0)),
                        )
                        .into_element();
                }
                let strip = items.into_iter().enumerate().map(|(at, item)| inline_tab(item, at, stage, choose));
                tabs()
                    .orientation(Some(Axis::Horizontal))
                    .accessibility_label(tr("app.sessions_files.files_sections"))
                    .test_id("stage-tab-files")
                    .flex_row()
                    .items_center()
                    .h_full()
                    .gap(px(2.0))
                    .pl(px(if desktop { 2.0 } else { 3.0 }))
                    .pr(px(2.0))
                    .child(strip.collect::<Vec<_>>())
                    .into_element()
            })
        })
        .into_element()
    }
}

/// One of the Files surface's sections, and how many files it has to show.
struct Section {
    key: &'static str,
    glyph: Icon,
    label: SharedString,
    count: Option<SharedString>,
}

/// One of the Files surface's tabs inside the single-surface header row.
fn header_tab(item: Section, at: usize, stage: Stage, choose: impl Fn(&'static str) + Copy + 'static) -> AnyElement {
    let key = item.key;
    let on = move || key_of(stage.files_tab()) == key;
    let spoken = match &item.count {
        Some(count) => SharedString::from(format!("{}, {count}", item.label)),
        None => item.label.clone(),
    };
    let badge = item.count.map(|count| {
        view()
            .flex_shrink_0()
            .px_1p5()
            .rounded_full()
            .bg(crate::ui::paint::MUTED)
            .text_color(crate::ui::paint::MUTED_FG)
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
        .rounded(crate::ui::paint::CORNER_SM)
        .transition_colors()
        .duration(INSTANT)
        .text_color(crate::ui::paint::MUTED_FG)
        .hover(|s| s.text_color(crate::ui::paint::FOREGROUND).bg(|| theme().muted.opacity(0.6)))
        .style_when(on, |s| s.text_color(crate::ui::paint::FOREGROUND).bg(crate::ui::paint::MUTED))
        .accessibility_label(move || Some(spoken.clone()))
        .test_id(match key {
            FOLDER => "files-tab-folder",
            _ => "files-tab-changes",
        })
        .child(icon(item.glyph, 13.0))
        .child(label(item.label.clone(), Type::Meta).number_of_lines(1).style_when(on, |s| s.font_weight(STRONG)))
        .child(badge)
        .nav_focus_scoped(NavZone::Stage, 0, 10 + at as u16, false, move || {
            choose(key);
            true
        })
        .into_element()
}

/// One concentric section segment inside the expanded active `Files` switcher pill.
fn inline_tab(item: Section, at: usize, stage: Stage, choose: impl Fn(&'static str) + Copy + 'static) -> AnyElement {
    let key = item.key;
    let on = move || key_of(stage.files_tab()) == key;
    let desktop = is_desktop();
    let seg_h = if desktop { 22.0 } else { 30.0 };
    let icon_sz = if desktop { 12.0 } else { 14.0 };
    let text_ty = if desktop { Type::Meta } else { Type::Step };
    let v_slop = if desktop { 0.0 } else { 7.0 };
    let spoken = match &item.count {
        Some(count) => SharedString::from(format!("{}, {count}", item.label)),
        None => item.label.clone(),
    };
    let badge = item.count.map(|count| {
        view()
            .flex_shrink_0()
            .px_1p5()
            .rounded_full()
            .bg(move || if on() { ink(Ink::Selection) } else { theme().foreground.opacity(0.08) })
            .text_color(move || if on() { theme().foreground } else { theme().muted_foreground })
            .child(label(move || count.clone(), Type::Micro).tabular_nums().font_weight(STRONG))
    });
    tab()
        .flex_shrink_0()
        .selected(on)
        .on_press(move || choose(key))
        .flex_row()
        .items_center()
        .gap(px(if desktop { 4.0 } else { 5.0 }))
        .h(px(seg_h))
        .px(px(if desktop { 7.0 } else { 9.0 }))
        .rounded(px(5.0))
        .hit_slop(EdgeInsets { top: px(v_slop), right: px(0.0), bottom: px(v_slop), left: px(0.0) })
        .transition_colors()
        .duration(INSTANT)
        .text_color(crate::ui::paint::MUTED_FG)
        .hover(|s| s.text_color(crate::ui::paint::FOREGROUND))
        .style_when(on, |s| s.text_color(crate::ui::paint::FOREGROUND).bg(|| ink(Ink::SegmentActive)))
        .accessibility_label(move || Some(spoken.clone()))
        .test_id(match key {
            FOLDER => "files-tab-folder",
            _ => "files-tab-changes",
        })
        .child(icon(item.glyph, icon_sz))
        .child(label(item.label.clone(), text_ty).number_of_lines(1).style_when(on, |s| s.font_weight(STRONG)))
        .child(badge)
        .nav_focus_scoped(NavZone::Stage, 0, 150 + at as u16, false, move || {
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
            title: computed(|| tr("app.line_along.files")),
            close_label: computed(|| tr("app.sessions_files.close_files")),
            icon: Icon::Folder,
            symbol: "folder",
            min_width: 380.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || stage.opened_folder().is_some()),
            badge: computed(move || {
                let changed = Self::changed_files(desk) as usize;
                (changed > 0).then_some(SurfaceBadge::Count(changed))
            }),
        }
    }

    fn active_tab_content(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        if Self::changed_files(self.desk) == 0 {
            return None;
        }
        Some(untracked(|| Self::switcher_tab_content(self.desk)))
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
                            small_icon_button(Icon::ChevronLeft, || tr("app.sessions_files.back_to_files"))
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

    fn header_tools_visible(&self, ctx: SurfaceContext) -> bool {
        let stage = self.desk.stage();
        let part =
            if stage.shows_folder_file() && !Self::wide(ctx) { Part::File } else { Part::Tab(stage.files_tab()) };
        match part {
            Part::File => !ctx.in_switcher.get(),
            Part::Tab(FilesTab::Folder) => true,
            Part::Tab(FilesTab::Changes) => stage.opened_changes().is_some_and(|(_, shown)| !shown.openers.is_empty()),
        }
    }

    fn header_tools(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let folder = self.folder;
        let part = Self::part(desk, ctx);
        Some(
            dynamic(move || {
                let part = part.get();
                let in_switcher = ctx.in_switcher.get();
                untracked(|| match part {
                    Part::File if in_switcher => view().into_element(),
                    Part::File => FileSurface::new(desk).header_tools(ctx).unwrap_or_else(|| view().into_element()),
                    Part::Tab(FilesTab::Folder) => folder.header_tools(),
                    Part::Tab(FilesTab::Changes) => ChangesTab::new(desk).header_tools(),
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
            let in_switcher = ctx.in_switcher.get();
            untracked(|| match part {
                Part::File if in_switcher => Self::file_with_local_bar(desk, ctx),
                Part::File => FileSurface::new(desk).body(ctx),
                Part::Tab(FilesTab::Folder) if wide => Self::folder_beside(desk, folder, ctx),
                Part::Tab(FilesTab::Folder) => folder.body(),
                Part::Tab(FilesTab::Changes) => ChangesTab::new(desk).body(ctx),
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

fn is_files_open(desk: Desk) -> bool {
    let stage = desk.stage();
    stage.is_surface_visible(&SurfaceId::files())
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

fn toggle_files_surface(desk: Desk, field: Option<LineField>) -> bool {
    let stage = desk.stage();
    if untracked(|| is_files_open(desk)) {
        stage.close_surface(&SurfaceId::files());
        if is_desktop()
            && let Some(field) = field
        {
            field.focus();
        }
        return true;
    }
    toggle(desk, field, FilesTab::Folder)
}

/// Lets the Files shortcut show or put away the open session's folders from anywhere.
pub(super) fn bind_toggle(desk: Desk, field: LineField) {
    if let Some(kb) = crate::keybindings::current_keybindings() {
        kb.register_action(ActionId::StageToggleFiles, move || toggle_files_surface(desk, Some(field)));
    }
}

/// The session bar's workspace tool on a computer: Files, whose Changes tab tells what the
/// session changed.
pub(super) fn buttons(desk: Desk, field: LineField) -> impl IntoElement {
    let has_session = move || spoken_to(desk).is_some();
    let base_name = move || {
        let count = changed_count(desk);
        SharedString::from(match count {
            0 => tr_string("app.line_along.files"),
            1 => tr_string("app.sessions_files.changes_1_file"),
            count => tr_args_string("app.sessions_files.changes_count_files", &[("count", &count)]),
        })
    };
    let files = move || {
        bindable(
            ActionId::StageToggleFiles,
            tool_button(Icon::Folder, action_tooltip(base_name, ActionId::StageToggleFiles), move || {
                is_files_open(desk)
            })
            .test_id("files-button")
            .on_press(move || {
                toggle_files_surface(desk, Some(field));
            })
            .nav_focus_scoped(NavZone::Session, 0, 280, false, move || toggle_files_surface(desk, Some(field))),
        )
    };
    view().flex_row().items_center().gap_0p5().child(when(has_session, files))
}

const BAR_KEY: &str = "files-button";

fn bar_name(desk: Desk) -> SharedString {
    SharedString::from(match changed_count(desk) {
        0 => tr_string("app.line_along.files"),
        1 => tr_string("app.sessions_files.files_1_changed"),
        count => tr_args_string("app.sessions_files.files_count_changed", &[("count", &count)]),
    })
}

/// The Files tool in the system's bar over a session (tablets).
pub(super) fn bar_button(desk: Desk) -> BarButton {
    let name = move || bar_name(desk);
    BarButton::new(BAR_KEY, Icon::Folder, "folder", name, move || {
        toggle_files_surface(desk, None);
    })
    .shown_when(move || spoken_to(desk).is_some())
    .open_while(move || desk.stage().is_surface_open(&SurfaceId::files()), "folder.fill")
}

/// The Files tool as a row of the session's menu (phones), while there is a session to act on.
pub(super) fn bar_action(desk: Desk) -> Option<BarAction> {
    spoken_to(desk)?;
    Some(BarAction {
        key: BAR_KEY.into(),
        icon: Icon::Folder,
        symbol: "folder",
        name: bar_name(desk),
        checked: is_files_open(desk),
        press: Rc::new(move || {
            toggle_files_surface(desk, None);
        }),
    })
}
