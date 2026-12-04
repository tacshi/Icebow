use serde::{Deserialize, Serialize};

use crate::ProjectId;

/// Where a new session's work goes in each repository it works in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Branching {
    /// In the folder itself, on the branch it has checked out.
    Here,
    /// On a new branch, `gannet/{session}`, in a folder of its own.
    New { from: Base },
    /// On a branch that is there already, here or on the remote, in a folder of its own: in the
    /// first repository chosen, the others staying as they are.
    Existing { branch: String },
    /// On a pull request's head in a folder of its own, including fork PRs (`pull/<n>/head`).
    PullRequest {
        number: u64,
        branch: String,
        #[serde(default)]
        fork: bool,
    },
}

/// What a new branch starts from, in each repository by its own lights.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Base {
    /// The repository's trunk: the remote's when that holds the one here.
    Trunk,
    /// The branch the folder has checked out.
    Current,
}

/// What a project's repository says about its branches, to choose where a new session's work goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Branches {
    pub project: ProjectId,
    /// The branch the folder has checked out, or its commit when it is on none.
    #[serde(default)]
    pub current: Option<String>,
    /// The trunk: the branch `origin/HEAD` names, or else main, master or trunk.
    #[serde(default)]
    pub trunk: Option<String>,
    /// Whether the branch checked out holds work the trunk does not.
    #[serde(default)]
    pub own_work: bool,
    /// Whether the repository's working tree has uncommitted changes.
    #[serde(default)]
    pub dirty: bool,
    /// The branches here, newest first.
    #[serde(default)]
    pub local: Vec<KnownBranch>,
    /// The remote's branches that are not here, newest first.
    #[serde(default)]
    pub remote: Vec<KnownBranch>,
    /// The open pull requests of the repository's own branches.
    #[serde(default)]
    pub pulls: Vec<OpenPull>,
}

/// A branch a session could carry on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownBranch {
    pub name: String,
    /// The folder it is checked out in, where git lets no other folder check it out.
    #[serde(default)]
    pub checked_out: Option<String>,
}

/// An open pull request, carried on by its branch (or `pull/<n>/head` for forks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenPull {
    pub number: u64,
    pub title: String,
    pub branch: String,
    #[serde(default)]
    pub fork: bool,
    #[serde(default)]
    pub draft: bool,
}
