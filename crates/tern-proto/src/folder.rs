//! A host's folders as a device is shown them, to pick one to add as a project
//! (`folders.list`): a phone has no picker of its own for another computer's files.

use serde::{Deserialize, Serialize};

/// One folder, as a device lists it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderEntry {
    /// What it is called: its own name, or, among the places to begin from, what a person calls
    /// that place ("Home", "C:").
    pub name: String,
    /// Where it is on the host, in full, as the host writes paths.
    pub path: String,
    /// Whether it is a Git repository.
    #[serde(default)]
    pub repository: bool,
    /// Whether it is a project of the host's already.
    #[serde(default)]
    pub project: bool,
}

/// The folders in one folder of the host, or the places to begin from.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderListing {
    /// The folder listed, in full; `None` for the places to begin from.
    #[serde(default)]
    pub at: Option<String>,
    /// The folder it is in, to go up to; `None` at the top of a disk, and for the places.
    #[serde(default)]
    pub up: Option<String>,
    /// Its folders, by name: those a person keeps, not the system's own or hidden ones.
    #[serde(default)]
    pub folders: Vec<FolderEntry>,
    /// Why the host could not look in it, in words a person can act on, when it could not:
    /// its system did not let it, or is asking its owner on its own screen.
    #[serde(default)]
    pub unreadable: Option<String>,
}
