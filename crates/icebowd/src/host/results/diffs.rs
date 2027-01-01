//! What a session changed in the folders it works in, shown as diffs or opened in an editor.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use icebow_proto::{FileChangeKind, Patched, PatchedFile, PatchedProject, PatchedTurn, SessionId};
use serde_json::{Value, json};

use super::Results;
use crate::{
    files::{self, How},
    host::{
        plugins::{self, PluginOpenTarget},
        shared::Screen,
    },
    store::Kept,
};

const MOST_OPENED: usize = 12;

fn kind_of(how: How) -> FileChangeKind {
    match how {
        How::Added => FileChangeKind::Added,
        How::Changed => FileChangeKind::Changed,
        How::Removed => FileChangeKind::Removed,
    }
}

/// Selects the checkpointed repository snapshots for `turn` (or all turns merged, earliest
/// `before` to latest `after`).
fn places_for_turn(kept: Vec<(u64, Kept)>, chosen: u64, all_turns: bool) -> Vec<Kept> {
    if all_turns {
        // `kept` is ordered by turn DESC, position ASC:
        // first entry per position has latest `after`; last entry has earliest `before`.
        let mut merged: BTreeMap<u32, Kept> = BTreeMap::new();
        for (_, place) in kept {
            merged
                .entry(place.position)
                .and_modify(|existing| {
                    existing.before = place.before.clone();
                })
                .or_insert(place);
        }
        merged.into_values().collect()
    } else {
        kept.into_iter().filter(|(number, _)| *number == chosen).map(|(_, place)| place).collect()
    }
}

impl Results {
    pub(in crate::host) fn ensure_changes(&self, session: &SessionId) -> Result<()> {
        if self.store().kept(session, None)?.is_empty() {
            bail!("That session has changed no files.")
        }
        Ok(())
    }

    /// What a session changed, as diffs: one turn or all of them, each project with its changed
    /// files, and the whole patch or only the one file asked for.
    pub(in crate::host) async fn patched(
        &self,
        session: &SessionId,
        turn: Option<u64>,
        all_turns: bool,
        project: Option<u32>,
        file: Option<String>,
    ) -> Result<Value> {
        let kept = self.store().kept(session, None)?;
        let mut turns: Vec<PatchedTurn> = Vec::new();
        for (number, _) in &kept {
            if turns.last().is_none_or(|known| known.turn != *number) {
                let said = self.store().said(session, *number).unwrap_or_default();
                turns.push(PatchedTurn { turn: *number, said });
            }
        }
        let latest = turns.first().map(|known| known.turn).context("That session has changed no files.")?;
        let chosen = turn.filter(|asked| turns.iter().any(|known| known.turn == *asked)).unwrap_or(latest);
        let places = places_for_turn(kept, chosen, all_turns);
        let scratch = self.shared.home().join("tmp");
        let projects = tokio::task::spawn_blocking(move || {
            let patched = |place: Kept| {
                let after = place.stands(&scratch, all_turns)?;
                let of_this = project.is_none_or(|at| at == place.position);
                let (changed, text, cut, shown) = match &file {
                    None => {
                        let all = files::compared(&place.path, &place.before, &after).ok()?;
                        (all.files, all.patch, all.cut, None)
                    }
                    Some(path) => {
                        let changed = files::changed(&place.path, &place.before, &after).unwrap_or_default();
                        if of_this {
                            let (text, cut) = files::diff(&place.path, &place.before, &after, path).ok()?;
                            (changed, text, cut, Some(path.clone()))
                        } else {
                            (changed, String::new(), false, None)
                        }
                    }
                };
                let listed = changed.into_iter().map(|item| PatchedFile {
                    path: item.path,
                    kind: kind_of(item.how),
                    added: item.lines.map(|(added, _)| added),
                    removed: item.lines.map(|(_, removed)| removed),
                });
                Some(PatchedProject {
                    at: place.position,
                    name: place.name,
                    text,
                    cut,
                    files: listed.collect(),
                    file: shown,
                })
            };
            // Each project is a repository of its own, so none waits for another's diff.
            std::thread::scope(|apart| {
                let looking: Vec<_> = places.into_iter().map(|place| apart.spawn(|| patched(place))).collect();
                looking.into_iter().filter_map(|one| one.join().ok().flatten()).collect::<Vec<_>>()
            })
        })
        .await?;
        Ok(json!({ "patched": Patched { session: session.clone(), turn: chosen, all_turns, turns, projects } }))
    }

    /// Reads one changed file's unified diff for a `diff` plugin action, capped at 256 KB.
    pub(in crate::host) async fn diff_for_action(
        &self,
        session: &SessionId,
        path: &str,
        turn: Option<u64>,
        all_turns: bool,
        project: Option<u32>,
    ) -> Result<(String, bool)> {
        self.ensure_here(session)?;
        let kept = self.store().kept(session, None)?;
        let latest = kept.first().map(|(number, _)| *number).context("That session has changed no files.")?;
        let chosen = turn.filter(|asked| kept.iter().any(|(number, _)| number == asked)).unwrap_or(latest);
        let places = places_for_turn(kept, chosen, all_turns);
        let scratch = self.shared.home().join("tmp");
        let target_path = path.to_owned();
        tokio::task::spawn_blocking(move || -> Result<(String, bool)> {
            for place in places {
                if let Some(at) = project
                    && place.position != at
                {
                    continue;
                }
                let Some(after) = place.stands(&scratch, all_turns) else { continue };
                let changed = files::changed(&place.path, &place.before, &after).unwrap_or_default();
                if !changed.iter().any(|item| item.path == target_path) {
                    continue;
                }
                let (raw_patch, git_cut) = files::diff(&place.path, &place.before, &after, &target_path)?;
                let (patch, cap_cut) = plugins::cut_utf8_bytes(&raw_patch, icebow_proto::MAX_ACTION_PATCH_BYTES);
                return Ok((patch.to_owned(), git_cut || cap_cut));
            }
            bail!("That changed file is no longer in this session's diff.");
        })
        .await?
    }

    pub(in crate::host) fn open_in(&self, session: &SessionId, opener: &str, screen: Screen) -> Result<()> {
        if !self.openers(screen).iter().any(|offered| offered.id == opener) {
            bail!("This host cannot open things there.")
        }
        self.choose_opener(opener)?;
        let kept = self.store().kept(session, None)?;
        let Some(latest) = kept.first().map(|(turn, _)| *turn) else { bail!("That session has changed no files.") };
        let is_plugin_opener = opener.starts_with("plugin:");
        let editor = if is_plugin_opener { None } else { Some(self.editors.iter().find(|editor| editor.id == opener)) };
        for (_, repository) in kept.into_iter().filter(|(turn, _)| *turn == latest) {
            let Some(after) = repository.stands(&self.shared.home().join("tmp"), false) else { continue };
            let compared = files::compared(&repository.path, &repository.before, &after)?;
            let line = |file: &files::Changed| compared.starts.get(&file.path).copied();
            let still_there = compared.files.iter().filter(|file| file.how != How::Removed).take(MOST_OPENED);
            let landings: Vec<_> = still_there.map(|file| (repository.path.join(&file.path), line(file))).collect();
            if is_plugin_opener {
                if let Some(plugins) = self.plugins.get() {
                    let changed = compared.files.iter();
                    let changed_files: Vec<(String, Option<u32>, FileChangeKind)> =
                        changed.map(|file| (file.path.clone(), line(file), kind_of(file.how))).collect();
                    plugins.open_in(
                        opener,
                        screen != Screen::Elsewhere,
                        PluginOpenTarget {
                            session,
                            worktree: &repository.path,
                            landings: &landings,
                            changed_files: &changed_files,
                            patch_text: &compared.patch,
                        },
                    )?;
                }
            } else if let Some(Some(ed)) = editor {
                ed.open(&repository.path, &landings)?;
            }
        }
        Ok(())
    }
}
