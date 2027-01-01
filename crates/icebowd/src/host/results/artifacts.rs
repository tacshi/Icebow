//! What a session's agent made for the person: the files it handed over, and its own documents.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
};

use anyhow::{Context, Result};
use icebow_proto::{ArtifactFile, HandedFile, SessionId};

use super::{
    Results,
    readable::{clean_display_path, safe_agent_session_id},
};
use crate::{attached, host::shared::Change, projects::modified_ms};

/// The files each session was last found to have handed over, which its row in the store says
/// too: looking again at a folder nothing came into need not wait for the store.
#[derive(Default)]
pub(super) struct Handed(Mutex<HashMap<SessionId, Vec<HandedFile>>>);

impl Handed {
    fn known(&self) -> MutexGuard<'_, HashMap<SessionId, Vec<HandedFile>>> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn already(&self, session: &SessionId, files: &[HandedFile]) -> bool {
        self.known().get(session).is_some_and(|known| known == files)
    }

    fn told(&self, session: &SessionId, files: &[HandedFile]) {
        self.known().insert(session.clone(), files.to_vec());
    }

    pub(super) fn forget(&self, session: &SessionId) {
        self.known().remove(session);
    }
}

const SESSION_DIR_KINDS: [&str; 3] = ["handed", "received", "shown"];

fn session_dir_candidates_under(home: &Path) -> Vec<(SessionId, PathBuf)> {
    let mut found = Vec::new();
    for kind in SESSION_DIR_KINDS {
        let Ok(entries) = std::fs::read_dir(home.join(kind)) else { continue };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
            let session = SessionId(name);
            if attached::valid_session(&session) {
                found.push((session, entry.path()));
            }
        }
    }
    found
}

/// Returns whether a filename inside an Antigravity `brain/<conv>` directory is a user-facing
/// artifact rather than a dotfile or internal metadata/version sidecar.
fn is_user_facing_brain_artifact(name: &str) -> bool {
    if name.is_empty() || name.starts_with('.') {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".metadata.json") || lower.ends_with(".resolved") {
        return false;
    }
    if let Some((_, suffix)) = lower.rsplit_once(".resolved.")
        && !suffix.is_empty()
        && suffix.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    true
}

fn collect_session_artifacts(
    icebow_home: &Path,
    user_home: Option<&Path>,
    session: &SessionId,
    agent_session: Option<&str>,
) -> Vec<ArtifactFile> {
    let mut dirs: Vec<(PathBuf, &'static str, bool)> = Vec::new();
    if let (Some(home), Some(conv)) = (user_home, safe_agent_session_id(agent_session)) {
        for brain in [
            home.join(".gemini").join("antigravity-cli").join("brain").join(conv),
            home.join(".gemini").join("antigravity").join("brain").join(conv),
        ] {
            if brain.is_dir() {
                dirs.push((brain, "artifact", true));
            }
        }
    }
    if attached::valid_session(session) {
        let handed = icebow_home.join("handed").join(&session.0);
        if handed.is_dir() {
            dirs.push((handed, "handed", false));
        }
    }
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut out: Vec<ArtifactFile> = Vec::new();
    for (dir, source, filter_brain) in dirs {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if !kind.is_file() {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if filter_brain {
                if !is_user_facing_brain_artifact(&name) {
                    continue;
                }
            } else if name.is_empty() || name.starts_with('.') {
                continue;
            }
            let canonical = path.canonicalize().unwrap_or(path);
            if !seen.insert(canonical.clone()) {
                continue;
            }
            out.push(ArtifactFile {
                name,
                path: clean_display_path(&canonical),
                bytes: meta.len(),
                modified_ms: modified_ms(&meta),
                source: source.to_owned(),
            });
        }
    }
    out.sort_by(|a, b| {
        b.modified_ms
            .cmp(&a.modified_ms)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

impl Results {
    pub(in crate::host) fn outbox(&self, session: &SessionId) -> Result<PathBuf> {
        anyhow::ensure!(attached::valid_session(session), "That is not a session on this host.");
        let outbox = self.shared.home().join("handed").join(&session.0);
        std::fs::create_dir_all(&outbox).with_context(|| format!("could not make {}", outbox.display()))?;
        Ok(outbox)
    }

    pub(in crate::host) fn inbox(&self, session: &SessionId) -> Result<PathBuf> {
        anyhow::ensure!(attached::valid_session(session), "That is not a session on this host.");
        let inbox = self.shared.home().join("received").join(&session.0);
        std::fs::create_dir_all(&inbox).with_context(|| format!("could not make {}", inbox.display()))?;
        Ok(inbox)
    }

    /// Removes `session`'s per-session folders (`handed`, `received`, `shown`) if they are empty.
    /// `std::fs::remove_dir` never deletes non-empty directories, so handed or received files stay safe.
    pub(in crate::host) fn prune_empty_session_dirs(&self, session: &SessionId) {
        if !attached::valid_session(session) {
            return;
        }
        for kind in SESSION_DIR_KINDS {
            let dir = self.shared.home().join(kind).join(&session.0);
            if std::fs::symlink_metadata(&dir).is_ok_and(|meta| meta.is_dir()) {
                let _ = std::fs::remove_dir(&dir);
            }
        }
    }

    /// Lists per-session subdirectories under `handed`, `received`, and `shown` that may be pruned
    /// when empty and no longer backed by a live agent.
    pub(in crate::host) fn session_dir_candidates(&self) -> Vec<(SessionId, PathBuf)> {
        session_dir_candidates_under(self.shared.home())
    }

    pub(in crate::host) fn handed_files(&self, session: &SessionId) -> Vec<HandedFile> {
        if !attached::valid_session(session) {
            return Vec::new();
        }
        let Ok(kept) = std::fs::read_dir(self.shared.home().join("handed").join(&session.0)) else { return Vec::new() };
        let file = |entry: std::fs::DirEntry| {
            let kind = entry.file_type().ok()?;
            if !kind.is_file() {
                return None;
            }
            let about = std::fs::symlink_metadata(entry.path()).ok().filter(std::fs::Metadata::is_file)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            Some(HandedFile { name, bytes: about.len(), at: String::new(), place: String::new() })
        };
        let mut files: Vec<HandedFile> = kept.flatten().filter_map(file).collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        files
    }

    /// The files `session` has handed over, when they are not those of the last look.
    pub(in crate::host) fn look_handed(&self, session: &SessionId) -> Option<Vec<HandedFile>> {
        let files = self.handed_files(session);
        if self.handed.already(session, &files) {
            return None;
        }
        let told = self.store().handed(session, &files).ok()?;
        self.handed.told(session, &files);
        self.tell(Change::Shell(told?));
        Some(files)
    }

    /// Lists user-facing artifacts belonging to `session` (Antigravity conversation `brain/`
    /// documents and files handed over by the session), ordered most recently modified first.
    pub(in crate::host) fn session_artifacts(&self, session: &SessionId) -> Result<Vec<ArtifactFile>> {
        self.ensure_here(session)?;
        let agent_session = self.store().agent_session(session).ok().flatten();
        let user_home = crate::projects::home_dir();
        Ok(collect_session_artifacts(self.shared.home(), user_home.as_deref(), session, agent_session.as_deref()))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::readable::{extra_readable_roots_scoped, resolve_readable},
        *,
    };
    use crate::host::shared::Shared;

    #[test]
    fn empty_session_dirs_are_listed_and_pruned_without_touching_files_or_other_dirs() {
        let tmp = std::env::temp_dir().join(format!("icebow-prune-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let shared = Shared::open(&tmp).unwrap();
        let results = Results::new(shared, Vec::new());
        let empty = SessionId("w-1a5sfj".into());
        let kept = SessionId("w-2m7pqe".into());

        let empty_outbox = results.outbox(&empty).unwrap();
        let empty_inbox = results.inbox(&empty).unwrap();
        let empty_shown = tmp.join("shown").join(&empty.0);
        std::fs::create_dir_all(&empty_shown).unwrap();

        let kept_outbox = results.outbox(&kept).unwrap();
        std::fs::write(kept_outbox.join("report.txt"), b"done").unwrap();
        let kept_inbox = results.inbox(&kept).unwrap();

        let unrelated_dir = tmp.join("handed").join("keep-me");
        std::fs::create_dir_all(&unrelated_dir).unwrap();
        let stray_file = tmp.join("handed").join("w-3d7qpe");
        std::fs::write(&stray_file, b"file").unwrap();

        let candidates = results.session_dir_candidates();
        assert!(candidates.iter().any(|(s, p)| *s == empty && *p == empty_outbox));
        assert!(candidates.iter().any(|(s, p)| *s == empty && *p == empty_inbox));
        assert!(candidates.iter().any(|(s, p)| *s == empty && *p == empty_shown));
        assert!(!candidates.iter().any(|(_, p)| *p == unrelated_dir));
        assert!(!candidates.iter().any(|(_, p)| *p == stray_file));

        results.prune_empty_session_dirs(&empty);
        assert!(!empty_outbox.exists());
        assert!(!empty_inbox.exists());
        assert!(!empty_shown.exists());

        results.prune_empty_session_dirs(&kept);
        assert!(kept_outbox.join("report.txt").is_file(), "non-empty outbox must stay");
        assert!(!kept_inbox.exists(), "empty inbox of a session with handed files is still pruned");
        assert!(unrelated_dir.is_dir());
        assert!(stray_file.is_file());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn session_artifacts_collects_brain_and_handed_files_and_filters_internal_noise() {
        assert!(is_user_facing_brain_artifact("implementation_plan.md"));
        assert!(is_user_facing_brain_artifact("walkthrough.md"));
        assert!(!is_user_facing_brain_artifact(".DS_Store"));
        assert!(!is_user_facing_brain_artifact("implementation_plan.md.metadata.json"));
        assert!(!is_user_facing_brain_artifact("implementation_plan.md.resolved"));
        assert!(!is_user_facing_brain_artifact("implementation_plan.md.resolved.0"));
        assert!(is_user_facing_brain_artifact("notes.resolved.md"));

        let tmp = std::env::temp_dir().join(format!("icebow-artifacts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let user_home = tmp.join("user");
        let icebow_home = tmp.join("icebow");
        let session = SessionId("w-77h2vr".into());
        let brain = user_home.join(".gemini/antigravity-cli/brain/conv-77");
        let other_brain = user_home.join(".gemini/antigravity-cli/brain/conv-other");
        let handed = icebow_home.join("handed/w-77h2vr");
        for dir in [&brain, &other_brain, &handed, &brain.join(".system_generated"), &brain.join("scratch")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(brain.join("implementation_plan.md"), "# Plan\n").unwrap();
        std::fs::write(brain.join("implementation_plan.md.metadata.json"), "{}").unwrap();
        std::fs::write(brain.join("implementation_plan.md.resolved.0"), "# Old\n").unwrap();
        std::fs::write(brain.join(".hidden.md"), "hidden").unwrap();
        std::fs::write(brain.join("scratch/tmp.md"), "scratch").unwrap();
        std::fs::write(other_brain.join("other_plan.md"), "other session").unwrap();
        std::fs::write(handed.join("export.md"), "# Export\n").unwrap();
        std::fs::write(handed.join(".dotfile"), "ignore").unwrap();

        let listed = collect_session_artifacts(&icebow_home, Some(&user_home), &session, Some("conv-77"));
        let names: Vec<(&str, &str)> = listed.iter().map(|a| (a.name.as_str(), a.source.as_str())).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&("implementation_plan.md", "artifact")));
        assert!(names.contains(&("export.md", "handed")));

        // Every returned artifact path must be readable via `resolve_readable` for the same session.
        let extra = extra_readable_roots_scoped(&icebow_home, Some(&user_home), &session, Some("conv-77"));
        for artifact in &listed {
            assert!(
                resolve_readable(&[], &extra, Some(&user_home), &artifact.path).is_some(),
                "artifact path {} must be readable via Call::ReadFile",
                artifact.path
            );
        }

        // Without an agent session id, only handed files are listed (never another conversation's brain).
        let handed_only = collect_session_artifacts(&icebow_home, Some(&user_home), &session, None);
        assert_eq!(handed_only.len(), 1);
        assert_eq!(handed_only[0].name, "export.md");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
