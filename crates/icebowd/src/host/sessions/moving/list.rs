//! What a session takes along, as the parcel it goes in says, and what each part is called in there.

use icebow_proto::{MovedRepo, MovedTeam};
use serde::{Deserialize, Serialize};

use crate::{agent::memory::Remembered, files::carry::Carried, store::PackedSession};

/// The name of the file a parcel is sent as.
pub(super) const PARCEL: &str = "session.parcel";
/// The folders of files a session has in Icebow's own, each by session.
pub(super) const KEPT: [&str; 3] = ["handed", "received", "shown"];
/// The files said with a message, each in a folder of its own.
pub(super) const ATTACHED: &str = "attached";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct List {
    /// The computer it comes from: its name, its system and where its Icebow keeps things.
    pub computer: String,
    pub system: String,
    pub home: String,
    pub places: Vec<Sent>,
    pub session: PackedSession,
    /// The team it stays a member of.
    #[serde(default)]
    pub team: Option<MovedTeam>,
    /// The agent to go on with, as it was asked for.
    pub agent: String,
    /// The memory of its agent, when that comes along.
    #[serde(default)]
    pub remembered: Option<Remembered>,
    /// Its turn was stopped to go on with it there.
    #[serde(default)]
    pub goes_on: bool,
    /// What does not come along, by name.
    #[serde(default)]
    pub left_behind: Vec<String>,
    /// What ran for it and has stopped, by name.
    #[serde(default)]
    pub stopped: Vec<String>,
}

/// A repository in a parcel.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct Sent {
    pub position: u32,
    /// Where the session worked in it, and the project's own folder.
    pub path: String,
    pub origin: String,
    pub repo: MovedRepo,
    pub carried: Carried,
    /// Whether Icebow made the branch it is on.
    #[serde(default)]
    pub made: bool,
    /// The files that come along though git leaves them out.
    #[serde(default)]
    pub brought: Vec<String>,
}

impl Sent {
    /// What its commits are called.
    pub(super) fn bundle(&self) -> String {
        format!("git/{}.bundle", self.position)
    }

    /// The folder of the files that were `brought`.
    pub(super) fn left_out(&self) -> String {
        format!("left-out/{}", self.position)
    }
}
