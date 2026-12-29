//! The Folder tab of the Right Stage's Files surface: a session's folders as a tree, each folder
//! listed by its host when first opened, with what git says changed marked beside each name.

use crate::i18n::{Tr, tr, tr_args};
use std::collections::HashSet;

use icebow_proto::{FileChangeKind, FileEntry, FileStatus, SessionId};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::changes::{kind_color, kind_letter};
use crate::{
    desk::Desk,
    host::{FileTree, Host},
    keybindings::NavZone,
    ui::{Icon, NavFocusable, Type, icon, label, note, small_icon_button, stage_scroll, tool_button, waiting},
};

const INDENT: f32 = 14.0;

/// One line of the tree: an entry and how deep it sits.
#[derive(Debug, Clone, PartialEq)]
struct Line {
    depth: usize,
    entry: FileEntry,
    open: bool,
    waiting: bool,
}

/// The lines the tree shows: each root, then, under every open folder, what its host listed.
fn lines(tree: &FileTree, open: &HashSet<String>) -> Vec<Line> {
    let mut all = Vec::new();
    let mut ahead: Vec<(usize, FileEntry)> = tree.roots.iter().flatten().rev().map(|root| (0, root.clone())).collect();
    while let Some((depth, entry)) = ahead.pop() {
        let is_open = entry.is_dir && open.contains(&entry.path);
        let listed = is_open.then(|| tree.listed.get(&entry.path)).flatten();
        let waiting = is_open && listed.is_none();
        if let Some(listed) = listed {
            ahead.extend(listed.entries.iter().rev().map(|inside| (depth + 1, inside.clone())));
        }
        all.push(Line { depth, entry, open: is_open, waiting });
    }
    all
}

/// Whether two paths on a host name the same file, as the tree lists it and as the host read it
/// (which may be canonical: verbatim on Windows, or with other slashes).
fn same_path(shown: &str, listed: &str) -> bool {
    let plain = |path: &str| {
        let path = path.strip_prefix(r"\\?\").unwrap_or(path).replace('\\', "/");
        let drive = path.as_bytes().get(1) == Some(&b':');
        if drive { path.to_lowercase() } else { path }
    };
    shown == listed || plain(shown) == plain(listed)
}

fn status_kind(status: FileStatus) -> Option<FileChangeKind> {
    match status {
        FileStatus::Clean => None,
        FileStatus::Changed => Some(FileChangeKind::Changed),
        FileStatus::Added => Some(FileChangeKind::Added),
    }
}

/// What the Folder tab remembers while the Files surface stays registered: which folders are open
/// and whether hidden files show.
#[derive(Clone, Copy)]
pub(super) struct FolderTab {
    desk: Desk,
    open: Signal<HashSet<String>>,
    show_hidden: Signal<bool>,
    of: Signal<Option<(Host, SessionId)>>,
}

impl FolderTab {
    pub(super) fn new(desk: Desk) -> Self {
        let tab = Self { desk, open: signal(HashSet::new()), show_hidden: signal(false), of: signal(None) };
        let stage = desk.stage();
        effect(move || {
            let folder = stage.opened_folder();
            let hidden = tab.show_hidden.get();
            let Some((host, session)) = folder.clone() else { return };
            let switched = tab.of.get_untracked() != folder;
            if switched {
                tab.of.set(folder);
                tab.open.set(HashSet::new());
            }
            untracked(|| {
                host.show_file_tree(&session, hidden);
                if !switched {
                    let open: Vec<String> = tab.open.with_untracked(|open| open.iter().cloned().collect());
                    for path in open {
                        host.list_folder(&path);
                    }
                }
            });
        });
        effect(move || {
            let Some(roots) = stage.opened_folder().and_then(|(host, _)| host.file_tree().roots) else { return };
            if let [only] = roots.as_slice()
                && !tab.open.with_untracked(|open| open.contains(&only.path))
                && tab.open.with_untracked(HashSet::is_empty)
            {
                tab.toggle(only);
            }
        });
        let roots_key = computed(move || {
            let (host, session) = stage.opened_folder()?;
            let summary = host.session(&session)?;
            Some((session, summary.worktree_branch.clone(), summary.project_paths.clone()))
        });
        let last_roots = stored(None);
        effect(move || {
            let now = roots_key.get();
            let moved = last_roots.replace(Some(now.clone())).is_some_and(|before| match (&before, &now) {
                (Some((prev_session, prev_branch, prev_projects)), Some((session, branch, projects))) => {
                    prev_session == session && (prev_branch != branch || prev_projects != projects)
                }
                _ => false,
            });
            if moved && let Some((host, session)) = untracked(|| stage.opened_folder()) {
                tab.open.set(HashSet::new());
                untracked(|| host.reset_file_tree(&session, tab.show_hidden.get_untracked()));
            }
        });
        let changed = computed(move || {
            let (host, session) = stage.opened_folder()?;
            let summary = host.session(&session)?;
            Some((host, session, (summary.changes, summary.state)))
        });
        let last = stored(None);
        effect(move || {
            let now = changed.get();
            // Another session's folders are asked for as it is shown, so only a change within the
            // same session asks again.
            let moved =
                last.replace(now.clone()).zip(now).is_some_and(|((was_at, was, before), (at, session, now))| {
                    was_at == at && was == session && before != now
                });
            if moved && let Some((host, _)) = untracked(|| stage.opened_folder()) {
                host.refresh_file_tree();
            }
        });
        tab
    }

    fn host(&self) -> Option<Host> {
        self.desk.stage().opened_folder().map(|(host, _)| host)
    }

    fn toggle(&self, entry: &FileEntry) {
        let path = entry.path.clone();
        let opening = !self.open.with_untracked(|open| open.contains(&path));
        self.open.update(|open| {
            if opening {
                open.insert(path.clone());
            } else {
                open.remove(&path);
            }
        });
        if opening && let Some(host) = untracked(|| self.host()) {
            host.list_folder(&path);
        }
    }

    /// The session's own folders, as the tree lists them.
    fn roots(&self) -> Vec<String> {
        let roots = self.host().and_then(|host| host.file_tree().roots).unwrap_or_default();
        roots.into_iter().map(|root| root.path).collect()
    }

    /// Whether this desktop can open the session's folders in an editor: on the computer the
    /// session runs on through its daemon, or from another one over SSH.
    fn can_open_in_editor(&self) -> bool {
        let Some(host) = self.host() else { return false };
        if self.roots().is_empty() {
            return false;
        }
        if !host.elsewhere() {
            return true;
        }
        let prefs = self.desk.prefs();
        is_desktop()
            && host
                .host_id()
                .and_then(|id| prefs.ssh_host(&id.0))
                .is_some_and(|ssh| prefs.remote_editor_ssh_uri(&ssh, "/", None).is_some())
    }

    fn open_in_editor_name(&self) -> SharedString {
        match self.host() {
            Some(host) if host.elsewhere() => tr_args(
                "app.files_folder.open_folder_in_editor_ssh",
                &[("editor", &self.desk.prefs().remote_editor_name())],
            ),
            _ => tr("app.files_folder.open_folder_in_editor"),
        }
    }

    /// Opens each of the session's folders in an editor.
    fn open_in_editor(&self) {
        let Some((host, session)) = self.desk.stage().opened_folder() else { return };
        for root in self.roots() {
            if !host.elsewhere() {
                host.open_file(&session, &root);
                continue;
            }
            let prefs = self.desk.prefs();
            let uri = host
                .host_id()
                .and_then(|id| prefs.ssh_host(&id.0))
                .and_then(|ssh| prefs.remote_editor_ssh_uri(&ssh, &root, None));
            if let Some(uri) = uri {
                drop(open_url(&uri));
            }
        }
    }

    pub(super) fn header_tools(&self) -> AnyElement {
        let tab = *self;
        let open_editor = when(
            move || tab.can_open_in_editor(),
            move || {
                small_icon_button(Icon::External, move || tab.open_in_editor_name())
                    .test_id("folder-open-editor")
                    .on_press(move || untracked(|| tab.open_in_editor()))
                    .nav_focus_scoped(NavZone::Stage, 0, 470, false, move || {
                        untracked(|| tab.open_in_editor());
                        true
                    })
            },
        );
        let refresh = move || {
            if let Some(host) = untracked(|| tab.host()) {
                host.refresh_file_tree();
                let open: Vec<String> = tab.open.with_untracked(|open| open.iter().cloned().collect());
                for path in open {
                    host.list_folder(&path);
                }
            }
        };
        let hidden = move || tab.show_hidden.get();
        let flip_hidden = move || tab.show_hidden.update(|shown| *shown = !*shown);
        let hidden_name = move || {
            if tab.show_hidden.get() {
                tr("app.files_folder.hide_hidden_files")
            } else {
                tr("app.files_folder.show_hidden_files")
            }
        };
        view()
            .flex_row()
            .items_center()
            .gap_0p5()
            .child(open_editor)
            .child(
                tool_button(Icon::Eye, hidden_name, hidden)
                    .test_id("folder-hidden")
                    .on_press(flip_hidden)
                    .nav_focus_scoped(NavZone::Stage, 0, 480, false, move || {
                        flip_hidden();
                        true
                    }),
            )
            .child(small_icon_button(Icon::Refresh, || tr("common.refresh")).on_press(refresh).nav_focus_scoped(
                NavZone::Stage,
                0,
                490,
                false,
                move || {
                    refresh();
                    true
                },
            ))
            .into_element()
    }

    pub(super) fn body(&self) -> AnyElement {
        let tab = *self;
        let stage = tab.desk.stage();
        let attached_count = computed(move || {
            let (host, session) = stage.opened_folder()?;
            let count = host.session(&session)?.attached?.files;
            (count > 0).then_some(count)
        });
        let attached_row = when(
            move || attached_count.with(Option::is_some),
            move || {
                let open_attached = move || {
                    if let Some((host, session)) = untracked(|| stage.opened_folder()) {
                        host.open_files(&session, true);
                    }
                };
                let count_text = move || SharedString::from(attached_count.get().unwrap_or(0).to_string());
                let spoken = move || {
                    Some(tr_args("app.files_folder.attached_what", &[("what", &attached_count.get().unwrap_or(0))]))
                };
                view().px_1p5().pt_1p5().pb_1().border_b_1().border_color(|| theme().border.opacity(0.6)).child(
                    crate::ui::pressable()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_h(px(if is_desktop() { 30.0 } else { 38.0 }))
                        .px_2p5()
                        .py_1()
                        .rounded(crate::ui::paint::CORNER_SM)
                        .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
                        .active(|s| s.bg(crate::ui::paint::BORDER))
                        .accessibility_label(spoken)
                        .test_id("files-attached-row")
                        .on_press(open_attached)
                        .nav_focus_scoped(NavZone::Stage, 0, 498, false, move || {
                            open_attached();
                            true
                        })
                        .child(
                            view()
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG)
                                .child(icon(Icon::Attach, 14.0)),
                        )
                        .child(
                            label(Tr("app.files_folder.attached"), Type::Step)
                                .flex_1()
                                .min_w(px(0.0))
                                .number_of_lines(1),
                        )
                        .child(
                            view()
                                .flex_shrink_0()
                                .px_1p5()
                                .rounded_full()
                                .bg(crate::ui::paint::MUTED)
                                .text_color(crate::ui::paint::MUTED_FG)
                                .child(label(count_text, Type::Micro).tabular_nums().font_weight(crate::ui::STRONG)),
                        )
                        .child(
                            view()
                                .flex_shrink_0()
                                .text_color(crate::ui::paint::MUTED_FG)
                                .child(icon(Icon::ChevronRight, 12.0)),
                        ),
                )
            },
        );
        let tree = computed(move || tab.host().map(|host| host.file_tree()).unwrap_or_default());
        let shown = computed(move || tree.with(|tree| tab.open.with(|open| lines(tree, open))));
        let roots_known = move || tree.with(|tree| tree.roots.is_some());
        let empty = move || tree.with(|tree| tree.roots.as_ref().is_some_and(Vec::is_empty));
        let line = move |line: Line, at: usize| {
            let row_num = (1 + at).min(u8::MAX as usize) as u8;
            let Line { depth, entry, open, waiting } = line;
            let press = {
                let entry = entry.clone();
                move || {
                    if entry.is_dir {
                        tab.toggle(&entry);
                    } else {
                        stage.open_folder_file(&entry.path);
                    }
                }
            };
            let chevron = if !entry.is_dir {
                view().w(px(12.0)).into_element()
            } else {
                let glyph = if open { Icon::ChevronDown } else { Icon::ChevronRight };
                view().w(px(12.0)).text_color(crate::ui::paint::MUTED_FG).child(icon(glyph, 11.0)).into_element()
            };
            let glyph = if entry.is_dir { Icon::Folder } else { Icon::of_file(&entry.name) };
            let mark = status_kind(entry.status).map(|kind| {
                let letter = if entry.is_dir { "\u{2022}" } else { kind_letter(kind) };
                text(letter).text_size(px(11.0)).font_weight(FontWeight::BOLD).text_color(move || kind_color(kind))
            });
            let unreadable = (open && !waiting)
                .then(|| tree.with_untracked(|tree| tree.listed.get(&entry.path).and_then(|l| l.unreadable.clone())))
                .flatten();
            let named = label(entry.name.clone(), Type::Step)
                .number_of_lines(1)
                .flex_1()
                .min_w(px(0.0))
                .style_when(move || entry.hidden, |s| s.text_color(crate::ui::paint::MUTED_FG));
            let selected = {
                let path = entry.path.clone();
                move || !entry.is_dir && stage.folder_file().is_some_and(|shown| same_path(&shown, &path))
            };
            let row = crate::ui::pressable()
                .on_press(press.clone())
                .nav_focus_scoped(NavZone::Stage, row_num, 0, false, move || {
                    press();
                    true
                })
                .flex_row()
                .items_center()
                .gap_1p5()
                .pl(px(8.0 + depth as f32 * INDENT))
                .pr_2p5()
                .py_1()
                .rounded(crate::ui::paint::CORNER_SM)
                .active(|s| s.bg(crate::ui::paint::BORDER))
                .hover(|s| s.bg(|| theme().muted.opacity(0.6)))
                .style_when(selected.clone(), |s| s.bg(crate::ui::paint::MUTED))
                .selected(selected)
                .accessibility_label(entry.path.clone())
                .child(chevron)
                .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(glyph, 14.0)))
                .child(named)
                .child(mark);
            let under = waiting.then(|| {
                label(Tr("app.files_folder.listing"), Type::Meta)
                    .pl(px(34.0 + (depth + 1) as f32 * INDENT))
                    .py_0p5()
                    .text_color(crate::ui::paint::MUTED_FG)
            });
            let unreadable = unreadable.map(|why| {
                label(why, Type::Meta)
                    .pl(px(34.0 + (depth + 1) as f32 * INDENT))
                    .pr_2p5()
                    .py_0p5()
                    .text_color(crate::ui::paint::ATTENTION_TEXT)
            });
            view().child(row).child(under).child(unreadable).into_element()
        };
        let rows = dynamic(move || {
            let all = shown.get();
            untracked(|| view().children(all.into_iter().enumerate().map(|(at, l)| line(l, at))).into_element())
        });
        let place = move || {
            let roots = tree.with(|tree| tree.roots.clone().unwrap_or_default());
            let host = tab.host();
            let paths: Vec<String> = roots.iter().map(|root| root.path.clone()).collect();
            let computer = host.map(|host| host.computer_name()).unwrap_or_default();
            SharedString::from(match paths.as_slice() {
                [] => computer.to_string(),
                [one] => format!("{computer} \u{00b7} {one}"),
                several => format!("{computer} \u{00b7} {} folders", several.len()),
            })
        };
        let foot = view()
            .flex_row()
            .items_center()
            .gap_1p5()
            .px_3()
            .py_1p5()
            .border_t_1()
            .border_color(|| theme().border.opacity(0.6))
            .child(view().flex_shrink_0().text_color(crate::ui::paint::MUTED_FG).child(icon(Icon::Computer, 12.0)))
            .child(
                label(place, Type::Micro)
                    .number_of_lines(1)
                    .flex_shrink(1.0)
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::MUTED_FG),
            );
        view()
            .flex_1()
            .min_h(px(0.0))
            .relative()
            .test_id("folder-tree")
            .child(attached_row)
            .child(
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .relative()
                    .child(
                        stage_scroll().label(Tr("app.files_folder.folder")).child(view().px_1p5().py_1p5().child(rows)),
                    )
                    .child(when(move || !roots_known(), || waiting(tr("app.files_folder.listing"))))
                    .child(when(empty, || {
                        view().p_4().child(note(tr("app.files_folder.this_session_works_in_no_folder")))
                    })),
            )
            .child(foot)
            .into_element()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use icebow_proto::FileListing;

    use super::*;

    fn dir(path: &str) -> FileEntry {
        let name = path.rsplit('/').next().unwrap_or(path).to_owned();
        FileEntry { name, path: path.into(), is_dir: true, ..FileEntry::default() }
    }

    fn file(path: &str) -> FileEntry {
        FileEntry { is_dir: false, ..dir(path) }
    }

    #[test]
    fn open_folders_show_what_their_host_listed_beneath_them_and_wait_until_it_has() {
        let listed = HashMap::from([(
            "/w".to_owned(),
            FileListing {
                at: Some("/w".into()),
                entries: vec![dir("/w/src"), file("/w/README.md")],
                ..Default::default()
            },
        )]);
        let mut tree = FileTree::default();
        tree.roots = Some(vec![dir("/w")]);
        tree.listed = listed;
        let shown = |open: &[&str]| {
            let open = open.iter().map(|path| (*path).to_owned()).collect();
            lines(&tree, &open).into_iter().map(|line| (line.depth, line.entry.name, line.waiting)).collect::<Vec<_>>()
        };
        assert_eq!(shown(&[]), [(0, "w".to_owned(), false)]);
        assert_eq!(
            shown(&["/w"]),
            [(0, "w".to_owned(), false), (1, "src".to_owned(), false), (1, "README.md".to_owned(), false)]
        );
        assert_eq!(shown(&["/w", "/w/src"])[1], (1, "src".to_owned(), true));
    }
}
