//! Remote computers' screens shown in the command palette's Commands and All modes.

use super::{Entry, EntryKind, matches_query};
use crate::{desk::Desk, host::Host, i18n::tr_string, screens::looking, ui::Icon};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ScreenPaletteRow {
    pub host_idx: usize,
    pub computer: String,
    pub title: String,
    pub asking: bool,
}

/// Every remote computer whose screen can be viewed now.
pub(super) fn collect_screens(desk: Desk, host_index: &mut impl FnMut(Host) -> usize) -> Vec<ScreenPaletteRow> {
    looking::screen_hosts(desk)
        .into_iter()
        .map(|host| ScreenPaletteRow {
            host_idx: host_index(host),
            computer: host.computer_name().to_string(),
            title: looking::view_name(host).to_string(),
            asking: host.asking(),
        })
        .collect()
}

/// The entries of the `rows` that `query` finds.
pub(super) fn matching_screens(query: &str, rows: &[ScreenPaletteRow]) -> impl Iterator<Item = Entry> {
    rows.iter().filter(move |row| matches_query(query, &[&row.title, &row.computer, "screen"])).map(entry)
}

fn entry(row: &ScreenPaletteRow) -> Entry {
    Entry {
        key: format!("screen:{}", row.host_idx),
        title: row.title.clone(),
        subtitle: if row.asking {
            tr_string("app.screens_palette.its_system_is_asking")
        } else {
            tr_string("app.screens_palette.another_computers_screen")
        },
        shortcut: "",
        emblem: Icon::Screen.into(),
        kind: EntryKind::Screen { host_idx: row.host_idx, asking: row.asking },
    }
}
