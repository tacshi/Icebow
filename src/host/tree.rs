//! The folders a session works in, as the Right Stage's Files tree shows them: listed one folder at
//! a time as each is opened, through the same `files.browse` call the composer's file picker uses.

use std::collections::{HashMap, HashSet};

use icebow_proto::{BrowseSort, Call, FileEntry, FileListing, SessionId};

use super::Host;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum BrowseTarget {
    Picker,
    Tree { session: SessionId, at: Option<String>, show_hidden: bool },
}

/// What a host has listed of one session's folders.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct FileTree {
    /// The session whose folders these are.
    pub session: Option<SessionId>,
    pub show_hidden: bool,
    /// The session's own folders, once the host has said which they are.
    pub roots: Option<Vec<FileEntry>>,
    /// Each folder listed so far, by its path on the host.
    pub listed: HashMap<String, FileListing>,
    /// What has been asked and not heard yet: `None` stands for the session's own folders.
    asked: HashSet<Option<String>>,
}

impl FileTree {
    pub(crate) fn is_waiting_on(&self, path: &str) -> bool {
        self.asked.contains(&Some(path.to_owned()))
    }

    pub(super) fn clear_inflight(&mut self) {
        self.asked.clear();
    }

    /// Takes in a listing the tree asked for, and says whether it was one.
    fn hear(&mut self, listing: &FileListing) -> bool {
        if !self.asked.remove(&listing.at) {
            return false;
        }
        match &listing.at {
            None => {
                let own = listing.entries.iter().filter(|entry| entry.group == "session" && entry.is_dir);
                self.roots = Some(own.cloned().collect());
            }
            Some(at) => {
                self.listed.insert(at.clone(), listing.clone());
            }
        }
        true
    }
}

impl Host {
    pub(crate) fn file_tree(&self) -> FileTree {
        self.tree.get()
    }

    /// Lists `session`'s own folders, starting over when the session or the hidden files choice
    /// differs from what the tree last showed.
    pub(crate) fn show_file_tree(&self, session: &SessionId, show_hidden: bool) {
        let same = self.tree.with_untracked(|tree| {
            tree.session.as_ref() == Some(session) && tree.show_hidden == show_hidden && tree.roots.is_some()
        });
        if same {
            return;
        }
        self.reset_file_tree(session, show_hidden);
    }

    /// Drops any cached roots and folder listings and asks the host for `session`'s current folders.
    /// Used when the session's own folders move (for example, once a worktree is created or merged).
    pub(crate) fn reset_file_tree(&self, session: &SessionId, show_hidden: bool) {
        self.tree.set(FileTree { session: Some(session.clone()), show_hidden, ..FileTree::default() });
        self.ask_tree(None);
    }

    /// Lists the folder at `path` unless the tree has it or has asked for it.
    pub(crate) fn list_folder(&self, path: &str) {
        let known = self.tree.with_untracked(|tree| tree.listed.contains_key(path) || tree.is_waiting_on(path));
        if !known {
            self.ask_tree(Some(path.to_owned()));
        }
    }

    /// Asks again for the session's folders and every folder listed so far, keeping what is shown
    /// until the new listings arrive.
    pub(crate) fn refresh_file_tree(&self) {
        let open: Vec<String> = self.tree.with_untracked(|tree| tree.listed.keys().cloned().collect());
        self.ask_tree(None);
        for path in open {
            self.ask_tree(Some(path));
        }
    }

    fn ask_tree(&self, path: Option<String>) {
        let (session, show_hidden) = self.tree.with_untracked(|tree| (tree.session.clone(), tree.show_hidden));
        let Some(session) = session else { return };
        self.tree.update(|tree| {
            tree.asked.insert(path.clone());
        });
        let call_session = path.is_none().then(|| session.clone());
        if self.ask(Call::BrowseFiles {
            path: path.clone(),
            session: call_session,
            show_hidden,
            sort: BrowseSort::Name,
        }) {
            self.browse_queue.with(|q| q.push_back(BrowseTarget::Tree { session, at: path, show_hidden }));
        } else {
            self.tree.update(|tree| {
                tree.asked.remove(&path);
            });
        }
    }

    /// Hands a listing to the consumer that asked for it (either the Files tree or the composer's
    /// remote file picker), ignoring stale responses from an earlier session or visibility toggle.
    pub(super) fn hear_browsed(&self, listing: FileListing) {
        let matched = self.browse_queue.with(|q| {
            let pos = q.iter().position(|target| match target {
                BrowseTarget::Picker => true,
                BrowseTarget::Tree { at, .. } => *at == listing.at,
            });
            pos.and_then(|idx| q.remove(idx))
        });
        match matched {
            Some(BrowseTarget::Picker) => {
                self.file_listing.set(Some(listing));
            }
            Some(BrowseTarget::Tree { session, show_hidden, .. }) => {
                let current_matches = self
                    .tree
                    .with_untracked(|tree| tree.session.as_ref() == Some(&session) && tree.show_hidden == show_hidden);
                if current_matches {
                    self.tree.update(|tree| {
                        tree.hear(&listing);
                    });
                }
            }
            None => {
                let mut for_tree = false;
                self.tree.update(|tree| for_tree = tree.hear(&listing));
                if !for_tree || self.file_listing.with_untracked(Option::is_none) {
                    self.file_listing.set(Some(listing));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, group: &str, is_dir: bool) -> FileEntry {
        FileEntry { name: name.into(), path: format!("/w/{name}"), is_dir, group: group.into(), ..FileEntry::default() }
    }

    #[test]
    fn the_tree_keeps_only_what_it_asked_for_and_only_the_sessions_own_folders_as_roots() {
        let mut tree = FileTree::default();
        let places = FileListing {
            entries: vec![entry("Icebow", "session", true), entry("Desktop", "place", true)],
            ..FileListing::default()
        };
        assert!(!tree.hear(&places), "nothing was asked yet");
        tree.asked.insert(None);
        assert!(tree.hear(&places));
        let roots: Vec<_> = tree.roots.iter().flatten().map(|root| root.name.as_str()).collect();
        assert_eq!(roots, ["Icebow"]);

        tree.asked.insert(Some("/w/Icebow".into()));
        assert!(tree.is_waiting_on("/w/Icebow"));
        let inside = FileListing { at: Some("/w/Icebow".into()), ..FileListing::default() };
        assert!(tree.hear(&inside));
        assert!(!tree.is_waiting_on("/w/Icebow") && tree.listed.contains_key("/w/Icebow"));
        assert!(!tree.hear(&FileListing { at: Some("/w/other".into()), ..FileListing::default() }));
    }
}
