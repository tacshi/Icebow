//! What an agent is still to be told: what came before in the session, and which folders and access
//! it has now. It goes ahead of the next words, whichever way they are sent, and waits past a
//! command, which an agent runs only when nothing comes before it.

use std::path::PathBuf;

use super::Said;
use crate::agent::{Before, Did, is_command};

#[derive(Default)]
pub(super) struct Untold {
    before: Option<Before>,
    folders: FolderDeltas,
    access: Option<&'static str>,
}

impl Untold {
    /// Leaves the agent to be told what came `before`, after any it already is to be told.
    pub(super) fn owe(&mut self, before: Before) {
        match &mut self.before {
            Some(owed) => {
                owed.text = format!("{}\n\n{}", owed.text, before.text);
                add_files(&mut owed.files, before.files);
            }
            None => self.before = Some(before),
        }
    }

    pub(super) fn owes_before(&self) -> bool {
        self.before.is_some()
    }

    pub(super) fn folders_changed(&mut self, added: Vec<(String, PathBuf)>, removed: Vec<(String, PathBuf)>) {
        for (name, path) in added {
            self.folders.record_added(name, path);
        }
        for (name, path) in removed {
            self.folders.record_removed(name, path);
        }
    }

    pub(super) fn access_changed(&mut self, read_only: bool) {
        self.access = Some(if read_only {
            "[Icebow] Sidecar permissions changed to Read-only: inspect files and diffs only; do not edit files or run mutating commands."
        } else {
            "[Icebow] Sidecar permissions changed to Workspace: you may now edit files and run commands."
        });
    }

    /// Puts all of it ahead of `said`, unless that is a command.
    pub(super) fn go_before(&mut self, said: &mut Said, did: &impl Fn(u64, Did)) {
        if is_command(&said.text) {
            return;
        }
        let mut told = Vec::new();
        if let Some(before) = self.before.take() {
            did(said.turn, Did::BeforeWaits(false));
            told.push(before.text);
            let files = std::mem::replace(&mut said.files, before.files);
            add_files(&mut said.files, files);
        }
        told.extend(self.folders.take_notice());
        told.extend(self.access.take().map(str::to_owned));
        if told.is_empty() {
            return;
        }
        if !said.text.is_empty() {
            told.push(std::mem::take(&mut said.text));
        }
        said.text = told.join("\n\n");
    }
}

fn add_files(files: &mut Vec<PathBuf>, more: Vec<PathBuf>) {
    for file in more {
        if !files.contains(&file) {
            files.push(file);
        }
    }
}

/// Net added/removed context repositories since the last message sent to the agent.
#[derive(Default)]
struct FolderDeltas {
    entries: Vec<(PathBuf, String, bool)>,
}

impl FolderDeltas {
    fn record_added(&mut self, name: String, path: PathBuf) {
        if let Some(pos) = self.entries.iter().position(|(p, _, _)| *p == path) {
            if !self.entries[pos].2 {
                self.entries.remove(pos);
            }
            return;
        }
        self.entries.push((path, name, true));
    }

    fn record_removed(&mut self, name: String, path: PathBuf) {
        if let Some(pos) = self.entries.iter().position(|(p, _, _)| *p == path) {
            if self.entries[pos].2 {
                self.entries.remove(pos);
            }
            return;
        }
        self.entries.push((path, name, false));
    }

    fn take_notice(&mut self) -> Option<String> {
        if self.entries.is_empty() {
            return None;
        }
        let entries = std::mem::take(&mut self.entries);
        let added: Vec<String> =
            entries.iter().filter(|(_, _, add)| *add).map(|(p, n, _)| format!("{n} ({})", p.display())).collect();
        let removed: Vec<String> =
            entries.iter().filter(|(_, _, add)| !*add).map(|(p, n, _)| format!("{n} ({})", p.display())).collect();
        let mut parts = Vec::new();
        if !added.is_empty() {
            let label = if added.len() == 1 { "added repository" } else { "added repositories" };
            parts.push(format!("{label}: {}", added.join(", ")));
        }
        if !removed.is_empty() {
            let label = if removed.len() == 1 { "removed repository" } else { "removed repositories" };
            parts.push(format!("{label}: {}", removed.join(", ")));
        }
        Some(format!("[Session context updated — {}.]", parts.join("; ")))
    }
}
