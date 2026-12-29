//! The current computer's enabled plugin `dock` apps shown in the command palette's Commands and
//! All modes.

use icebow_proto::PluginDockItem;

use super::{Entry, EntryKind, matches_query};
use crate::{
    host::Host,
    i18n::{plugin_dock_label, plugin_name, tr_args_string},
    ui::Emblem,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DockPaletteRow {
    pub host_idx: usize,
    pub plugin: String,
    pub plugin_name: String,
    pub id: String,
    pub label: String,
    pub emblem: Emblem,
    pub canvas: String,
}

/// Every dock app of `host`'s enabled plugins.
pub(super) fn collect_dock(host: Host, host_index: &mut impl FnMut(Host) -> usize) -> Vec<DockPaletteRow> {
    let host_idx = host_index(host);
    let plugins = host.settings().map(|settings| settings.plugins).unwrap_or_default();
    plugins
        .into_iter()
        .filter(|plugin| plugin.enabled)
        .flat_map(|plugin| {
            let name = plugin_name(&plugin.id, &plugin.name).to_string();
            let row = |item: &PluginDockItem| DockPaletteRow {
                host_idx,
                label: plugin_dock_label(&item.plugin, &item.id, &item.label).to_string(),
                plugin: item.plugin.clone(),
                plugin_name: name.clone(),
                id: item.id.clone(),
                emblem: Emblem::of_dock(&plugin, item),
                canvas: item.canvas.clone(),
            };
            plugin.dock.iter().map(row).collect::<Vec<_>>()
        })
        .collect()
}

/// The entries of the `rows` that `query` finds.
pub(super) fn matching_dock(query: &str, rows: &[DockPaletteRow]) -> impl Iterator<Item = Entry> {
    rows.iter().filter(move |row| matches(query, row)).map(entry)
}

fn matches(query: &str, row: &DockPaletteRow) -> bool {
    matches_query(query, &[&row.label, &row.plugin, &row.plugin_name, &row.id, "plugin", "app", "dock"])
}

fn entry(row: &DockPaletteRow) -> Entry {
    Entry {
        key: format!("dock:{}:{}:{}", row.host_idx, row.plugin, row.id),
        title: tr_args_string("app.screens_palette.open_name_2", &[("name", &row.label)]),
        subtitle: tr_args_string("app.screens_palette.plugin_app_name", &[("name", &row.plugin_name)]),
        shortcut: "",
        emblem: row.emblem,
        kind: EntryKind::PluginDock { host_idx: row.host_idx, plugin: row.plugin.clone(), canvas: row.canvas.clone() },
    }
}
