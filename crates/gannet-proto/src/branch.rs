use serde::{Deserialize, Serialize};

use crate::ProjectId;

/// Where a new session's work goes in each repository it works in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind")]
pub enum Branching {
    /// In the folder itself, on the branch it has checked out.
    Here,
    /// On a new branch, `gannet/{session}`, in a folder of its own.
    New { from: Base },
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
}
