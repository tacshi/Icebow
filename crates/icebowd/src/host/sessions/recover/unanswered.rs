//! What the person said while a turn ran that may not have been answered: a turn that was stopped, or
//! whose session moved to another computer, leaves it to the next one, whose agent is told it again.

use std::path::PathBuf;

use anyhow::Result;
use icebow_proto::{Item, SessionId};

use crate::host::sessions::Sessions;

const MOST_STEER_ENTRY_CHARS: usize = 8_000;
const MOST_STEER_TOTAL_CHARS: usize = 24_000;

fn cut_steer(text: &str, limit: usize) -> String {
    let kept: String = text.chars().take(limit).collect();
    if kept.len() < text.len() { format!("{}\n[\u{2026} the rest is left out]", kept.trim_end()) } else { kept }
}

/// What the agent is told when the person says `asked` after a turn that left `steers` unanswered.
pub(in crate::host::sessions) fn told_before(steers: &str, asked: &str) -> String {
    let left = format!(
        "This is Icebow: before the previous turn stopped, the person also sent the following message(s) that \
         may not have been answered yet (oldest first):\n\n{steers}\n\nAddress them if you have not already, \
         along with"
    );
    if asked.trim().is_empty() {
        format!("{left} the files attached now.")
    } else {
        format!("{left} their new message now:\n{asked}")
    }
}

impl Sessions {
    /// Formats unanswered mid-turn user messages (`from: None`) steered into an unfinished turn,
    /// oldest first, together with any attached or quoted files.
    pub(in crate::host::sessions) fn unanswered_user_steers(
        &self,
        session: &SessionId,
    ) -> Result<Option<(String, Vec<PathBuf>)>> {
        let steers = self.store().unanswered_steers(session)?;
        if steers.is_empty() {
            return Ok(None);
        }
        let home = self.shared.home();
        let mut entries: Vec<(String, Vec<PathBuf>)> = Vec::new();
        for timed in steers {
            let Item::Said { text, about, from: None, files, .. } = timed.item else { continue };
            let (told_about, quoted) = self.quoted_pictures(Some(session), &about);
            let mut paths: Vec<PathBuf> = files
                .iter()
                .filter_map(|file| {
                    if !file.place.is_empty() {
                        let p = PathBuf::from(&file.place);
                        return p.exists().then_some(p);
                    }
                    crate::attached::kept_file(home, &file.at, &file.name)
                })
                .collect();
            for path in quoted {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
            let asked = crate::attached::asked_about(&told_about, text.trim());
            let body = cut_steer(asked.trim(), MOST_STEER_ENTRY_CHARS);
            if body.is_empty() && paths.is_empty() {
                continue;
            }
            let mut entry = if body.is_empty() { String::from("The person attached:") } else { body };
            for path in &paths {
                entry.push_str("\nAttached: ");
                entry.push_str(&path.to_string_lossy());
            }
            entries.push((entry, paths));
        }
        if entries.is_empty() {
            return Ok(None);
        }
        let mut size = 0;
        let mut kept: Vec<(String, Vec<PathBuf>)> = Vec::new();
        for one in entries.into_iter().rev() {
            size += one.0.len() + 2;
            if size > MOST_STEER_TOTAL_CHARS && !kept.is_empty() {
                break;
            }
            kept.push(one);
        }
        let mut texts = Vec::with_capacity(kept.len());
        let mut all_files = Vec::new();
        for (text, paths) in kept.into_iter().rev() {
            texts.push(text);
            for path in paths {
                if !all_files.contains(&path) {
                    all_files.push(path);
                }
            }
        }
        Ok(Some((texts.join("\n\n---\n\n"), all_files)))
    }
}
