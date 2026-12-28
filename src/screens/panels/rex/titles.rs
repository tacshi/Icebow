//! What the tabs of a Rex session are called.
//!
//! A shell at its prompt goes by its folder (`Icebow`, `~`) and a running program by its name and
//! folder (`claude · Icebow`). A name someone gave, or a title a program set, stays as it is.

use std::collections::HashMap;

use super::{RexPaneRow, RexWindowView, layout::is_default_window_label, sidebar::sidebar_pane_title};
use crate::{
    i18n::tr_string,
    screens::terminal::folder_name,
    ui::{is_shell_command, looks_like_shell_prompt_title},
};

/// Distinct names for the tabs of a session's windows, `+N` for the other panes of a split one.
/// `written` writes a path as the person reads it, with `~` for their home folder.
pub(super) fn window_tab_titles(windows: &[RexWindowView], written: impl Fn(&str) -> String) -> Vec<String> {
    let names = windows
        .iter()
        .map(|window| match window.primary_pane() {
            _ if !is_default_window_label(&window.label) => window.label.trim().to_owned(),
            Some(pane) => tab_title(pane, &written),
            None => tr_string("app.rex_layout.shell"),
        })
        .collect();
    number_duplicates(names)
        .into_iter()
        .zip(windows)
        .map(|(name, window)| match window.panes.len() {
            0 | 1 => name,
            panes => format!("{name} +{}", panes - 1),
        })
        .collect()
}

/// Distinct names for panes that each have a tab of their own, as on a phone.
pub(super) fn pane_tab_titles(panes: &[RexPaneRow], written: impl Fn(&str) -> String) -> Vec<String> {
    number_duplicates(panes.iter().map(|pane| tab_title(pane, &written)).collect())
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

/// The last part of a path, or all of it for the root, which has none.
fn short_folder(path: &str) -> String {
    Some(folder_name(path)).filter(|name| !name.is_empty()).unwrap_or_else(|| path.to_owned())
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
