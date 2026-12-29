//! Connected code-host repositories shown in the command palette's Repos and All modes.

use icebow_proto::ForgeRemote;
use nsh_core::prelude::*;

use super::{Entry, EntryKind, Mode, Open, PaletteView, matches_query};
use crate::{
    desk::{CloudRepo, Desk, cloud_repo_subtitle},
    host::{Host, remote_short_name},
    ui::Icon,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CloudRepoPaletteRow {
    pub host_idx: usize,
    pub remote: ForgeRemote,
    pub name: String,
    pub subtitle: String,
    pub description: String,
}

pub(super) fn cloud_repo_entry(row: &CloudRepoPaletteRow) -> Entry {
    Entry {
        key: format!("cloud:{}:{}/{}", row.host_idx, row.remote.host, row.remote.repo),
        title: row.name.clone(),
        subtitle: row.subtitle.clone(),
        shortcut: "",
        emblem: Icon::Code.into(),
        kind: EntryKind::CloudRepo { host_idx: row.host_idx, remote: row.remote.clone() },
    }
}

pub(super) fn cloud_repo_matches(query: &str, row: &CloudRepoPaletteRow) -> bool {
    matches_query(query, &[&row.name, &row.remote.repo, &row.remote.host, &row.description])
}

pub(super) fn should_schedule_palette_remote_search(
    mode: Mode,
    trimmed: &str,
    supported: bool,
    has_cloud: bool,
    last_searched: &str,
) -> bool {
    if mode == Mode::Commands || trimmed.is_empty() || !supported || last_searched == trimmed {
        return false;
    }
    match mode {
        Mode::Repos => trimmed.chars().count() >= 2 || !has_cloud,
        Mode::All => !has_cloud,
        Mode::Commands => false,
    }
}

pub(super) fn install_remote_search_effect(
    open: Open,
    query: Signal<String>,
    snapshot: Memo<(PaletteView, Vec<Host>)>,
    desk: Desk,
) {
    let remote_search_seq = stored(0_u64);
    let last_remote_query = stored(String::new());
    effect(move || {
        let Some(current_mode) = open.get() else {
            last_remote_query.with(String::clear);
            return;
        };
        if current_mode == Mode::Commands {
            return;
        }
        let q = query.get();
        let trimmed = q.trim().to_owned();
        if trimmed.is_empty() {
            last_remote_query.with(String::clear);
            return;
        }
        let has_cloud = snapshot.with(|(v, _)| v.entries.iter().any(|e| matches!(e.kind, EntryKind::CloudRepo { .. })));
        let supported = untracked(|| !desk.cloud_hosts().is_empty());
        let should_search = last_remote_query
            .with(|last| should_schedule_palette_remote_search(current_mode, &trimmed, supported, has_cloud, last));
        if !should_search {
            return;
        }
        last_remote_query.with(|last| last.clone_from(&trimmed));
        let next_seq = remote_search_seq.with(|s| {
            *s = s.wrapping_add(1);
            *s
        });
        set_timeout(std::time::Duration::from_millis(300), move || {
            if remote_search_seq.with(|s| *s == next_seq) && open.with_untracked(Option::is_some) {
                desk.search_cloud_repos(&trimmed);
            }
        });
    });
}

/// The repositories no computer has checked out: one that a computer has is among the projects.
pub(super) fn collect_cloud_repos(desk: Desk, host_index: &mut impl FnMut(Host) -> usize) -> Vec<CloudRepoPaletteRow> {
    let current = desk.current();
    let uncloned = desk.cloud_repos().repos.into_iter().filter(|row| !row.checked_out);
    uncloned
        .map(|CloudRepo { host, repo, .. }| {
            let elsewhere = (host != current).then(|| host.computer_name());
            CloudRepoPaletteRow {
                host_idx: host_index(host),
                name: remote_short_name(&repo.full_name),
                subtitle: cloud_repo_subtitle(&repo, elsewhere.as_deref()),
                remote: ForgeRemote { kind: repo.kind, host: repo.host, repo: repo.full_name },
                description: repo.description,
            }
        })
        .collect()
}
