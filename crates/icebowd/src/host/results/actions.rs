//! Plugin action helpers for [`super::Results`]: reading one file or one changed file's diff
//! with the size caps required by `plugins.action`.

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};
use icebow_proto::SessionId;

use super::{ReadableFile, Results, clean_display_path, image_mime_for, is_known_binary_file, read_utf8_capped};
use crate::{attached, files, store::Kept};

/// Selects the checkpointed repository snapshots for `turn` (or all turns merged, earliest
/// `before` to latest `after`).
pub(super) fn places_for_turn(kept: Vec<(u64, Kept)>, chosen: u64, all_turns: bool) -> Vec<Kept> {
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
    /// Reads `path` within `session`'s authorized folders for a `file` plugin action.
    /// Returns `(display_path, Some((text, cut)))` for text files (capped at 64 KB),
    /// or `(display_path, None)` for binary/image files.
    pub(in crate::host) fn read_file_for_action(
        &self,
        session: &SessionId,
        path: &str,
    ) -> Result<(String, Option<(String, bool)>)> {
        if !attached::valid_session(session) || self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.")
        }
        let (found, _) = self.resolve_session_file(session, path)?;
        let ReadableFile { file, .. } = found.context("That file is not available from this session.")?;
        let display_path = clean_display_path(&file);
        if image_mime_for(&file).is_some() || is_known_binary_file(&file) {
            return Ok((display_path, None));
        }
        let text = read_utf8_capped(&file, icebow_proto::MAX_ACTION_TEXT_BYTES)?;
        Ok((display_path, text))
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
        if !attached::valid_session(session) || self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.")
        }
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
                let (patch, cap_cut) =
                    crate::host::plugins::cut_utf8_bytes(&raw_patch, icebow_proto::MAX_ACTION_PATCH_BYTES);
                return Ok((patch.to_owned(), git_cut || cap_cut));
            }
            bail!("That changed file is no longer in this session's diff.");
        })
        .await?
    }
}
