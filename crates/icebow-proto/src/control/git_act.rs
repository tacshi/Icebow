use serde::{Deserialize, Serialize};

use crate::session::{FileChangeKind, GitWork};

/// A repository a session works in, as it stands now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkout {
    /// Which of the session's folders it is.
    pub at: u32,
    pub name: String,
    /// The branch checked out: none on a commit of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default)]
    pub work: GitWork,
    /// What is not committed.
    #[serde(default)]
    pub files: Vec<LooseFile>,
    /// How many times this session's changes were put aside here and not brought back yet.
    #[serde(default)]
    pub stashes: u32,
    /// Whether Icebow can open a pull request from here itself.
    #[serde(default)]
    pub opens_pulls: bool,
}

/// A file with changes that are not committed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LooseFile {
    pub path: String,
    pub kind: FileChangeKind,
}

/// What a person does to a session's repository themselves, without its agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum GitAct {
    /// Commits all changes, and pushes them too for `push`.
    Commit {
        message: String,
        #[serde(default)]
        push: bool,
    },
    Push,
    /// Pushes the branch and opens a pull request from it into the default branch.
    OpenPull {
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        draft: bool,
    },
    /// Takes files back to the last commit, after keeping a copy of them.
    Discard {
        paths: Vec<String>,
    },
    /// Puts all changes aside.
    Stash,
    /// Brings back what was put aside last.
    Unstash,
}
