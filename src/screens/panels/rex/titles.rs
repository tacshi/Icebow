//! What Rex sessions and their tabs are called.
//!
//! A shell at its prompt goes by its folder (`Icebow`, `~`) and a running program by its name and
//! folder (`claude · Icebow`). A name someone gave, or a title a program set, stays as it is.

use std::collections::HashMap;

use super::{RexPaneRow, RexSessionRow, RexTabRow, RexWindowView, layout::is_default_window_label, query::pane_title};
use crate::{
    i18n::tr_string,
    screens::terminal::short_folder,
    ui::{is_shell_command, looks_like_shell_prompt_title},
};

/// A tab as its row in the sidebar says it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RowTitle {
    pub name: String,
    /// The folder the tab is in, less what `name` already says of it.
    pub path: String,
}

/// Distinct names for the tabs of a session's windows, `+N` for the other panes of a split one.
/// `written` writes a path as the person reads it, with `~` for their home folder.
pub(super) fn window_tab_titles(windows: &[RexWindowView], written: impl Fn(&str) -> String) -> Vec<String> {
    let names = windows.iter().map(|window| window_name(&window.label, window.primary_pane(), &written)).collect();
    number_duplicates(names)
        .into_iter()
        .zip(windows)
        .map(|(name, window)| match window.panes.len() {
            0 | 1 => name,
            panes => format!("{name} +{}", panes - 1),
        })
        .collect()
}

/// What the rows of a session's tabs say, their names as distinct as in the tab strip.
pub(super) fn row_titles(tabs: &[RexTabRow], written: impl Fn(&str) -> String) -> Vec<RowTitle> {
    let (names, paths) = tabs
        .iter()
        .map(|tab| {
            let pane = tab.primary_pane();
            let name = window_name(&tab.window_label, pane, &written);
            let folder = pane.and_then(|pane| pane.pwd.as_deref()).map(&written).unwrap_or_default();
            let path = path_left_out(&folder, &name);
            (name, path)
        })
        .unzip::<_, _, Vec<_>, Vec<_>>();
    number_duplicates(names).into_iter().zip(paths).map(|(name, path)| RowTitle { name, path }).collect()
}

/// Distinct names for panes that each have a tab of their own, as on a phone.
pub(super) fn pane_tab_titles(panes: &[RexPaneRow], written: impl Fn(&str) -> String) -> Vec<String> {
    number_duplicates(panes.iter().map(|pane| tab_title(pane, &written)).collect())
}

fn window_name(label: &str, primary: Option<&RexPaneRow>, written: impl Fn(&str) -> String) -> String {
    match primary {
        _ if !is_default_window_label(label) => label.trim().to_owned(),
        Some(pane) => tab_title(pane, written),
        None => tr_string("app.rex_layout.shell"),
    }
}

/// `path` without its last folder when a tab called `name` already says that folder.
fn path_left_out(path: &str, name: &str) -> String {
    let folder = short_folder(path);
    let said = name.strip_suffix(folder.as_str()).is_some_and(|rest| rest.is_empty() || rest.ends_with(" \u{b7} "));
    if !said {
        return path.to_owned();
    }
    let parent = path.trim_end_matches(['/', '\\']).strip_suffix(folder.as_str()).unwrap_or_default();
    match parent.trim_end_matches(['/', '\\']) {
        "" => parent.to_owned(),
        above => above.to_owned(),
    }
}

fn tab_title(pane: &RexPaneRow, written: impl Fn(&str) -> String) -> String {
    if let Some(given) = pane.given_label().filter(|label| !is_shell_command(label)) {
        return given.to_owned();
    }
    let title = pane.title.as_deref().map(str::trim).filter(|title| !is_shell_title(title));
    let program = match title {
        Some(title) if names_the_program(pane, title) => Some(title.to_owned()),
        Some(title) => return title.to_owned(),
        None => running_program(pane),
    };
    let folder = pane.pwd.as_deref().map(|pwd| short_folder(&written(pwd))).filter(|folder| !folder.is_empty());
    match (program, folder) {
        (Some(program), Some(folder)) => format!("{program} \u{b7} {folder}"),
        (Some(name), None) | (None, Some(name)) => name,
        (None, None) => Some(sidebar_pane_title(pane))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| tr_string("app.rex_layout.shell")),
    }
}

/// Whether a title is only what a shell sets by itself: its prompt, or its own name (`zsh ~/code`).
fn is_shell_title(title: &str) -> bool {
    let (command, rest) = title.split_once(char::is_whitespace).unwrap_or((title, ""));
    looks_like_shell_prompt_title(title) || (is_shell_command(command) && looks_like_shell_prompt_title(rest))
}

/// Whether a title says no more than which program runs, as `claude` does.
fn names_the_program(pane: &RexPaneRow, title: &str) -> bool {
    let detected = pane.detected_tool().map(|tool| tool.display_name());
    detected.into_iter().chain(pane.process.as_deref()).any(|name| name.trim().eq_ignore_ascii_case(title))
}

fn running_program(pane: &RexPaneRow) -> Option<String> {
    pane.process_display_name()
        .or_else(|| pane.process.as_deref().map(|process| process.trim().to_owned()))
        .filter(|name| !name.is_empty() && !is_shell_command(name))
}

/// Numbers the names that more than one tab has (`Icebow 1`, `Icebow 2`).
fn number_duplicates(names: Vec<String>) -> Vec<String> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for name in &names {
        *counts.entry(name).or_default() += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    names
        .iter()
        .map(|name| {
            if counts[name.as_str()] == 1 {
                return name.clone();
            }
            let index = seen.entry(name).or_default();
            *index += 1;
            format!("{name} {index}")
        })
        .collect()
}

/// What a session goes by: its own name (`drifting-savanna`), or its primary pane's when it has none.
pub(in crate::screens) fn sidebar_session_title(row: &RexSessionRow) -> String {
    let sess = row.session_label.trim();
    if !sess.is_empty() {
        return sess.to_owned();
    }
    if let Some(primary) = row.primary_pane() {
        let pane = sidebar_pane_title(primary);
        if !pane.is_empty() {
            return pane;
        }
    }
    row.session_display().to_owned()
}

/// What a pane goes by where its folder is not known, or said apart.
pub(in crate::screens) fn sidebar_pane_title(row: &RexPaneRow) -> String {
    let blk = row.target.block_label.trim();
    if let Some(given) = row.given_label() {
        return given.to_owned();
    }
    if let Some(proc_name) = row.process_display_name() {
        if let Some(title) =
            row.title.as_deref().map(str::trim).filter(|t| !t.is_empty() && !looks_like_shell_prompt_title(t))
        {
            return title.to_owned();
        }
        return proc_name;
    }
    if !blk.is_empty() && blk != row.target.session_label.trim() {
        return blk.to_owned();
    }
    if let Some(title) = row.title.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return title.to_owned();
    }
    pane_title(row)
}
