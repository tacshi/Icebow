//! A session moving to another of the person's computers, to go on there. The computer it is on packs
//! it up, sends it and only then lets go of it, so one that does not get there is still where it was.

use serde::{Deserialize, Serialize};

use crate::{
    git::ForgeRemote,
    id::{HostId, SessionId},
};

/// How long the computer a session left keeps its copy, so moving back is quick.
pub const COPY_KEPT_MS: u64 = 7 * 24 * 60 * 60 * 1000;

const STOPPED_TO_GO_ON: &str = "Stopped to go on at ";

/// What a session says whose turn was stopped to go on with it at `computer`.
pub fn stopped_to_go_on(computer: &str) -> String {
    format!("{STOPPED_TO_GO_ON}{computer}.")
}

/// Whether `says` is why a turn stopped that goes on wherever its session ends up, as
/// [`stopped_to_go_on`] has it: it neither failed nor was it stopped by the person.
pub fn is_stopped_to_go_on(says: &str) -> bool {
    says.starts_with(STOPPED_TO_GO_ON)
}

/// How far a session has moved, as each computer it touches tells it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveStage {
    /// It moves once the turn it is in ends.
    Waits,
    /// The other computer gets a repository it has no copy of.
    Fetching,
    Packing,
    Sending,
    /// The other computer makes its folder.
    SettingUp,
    /// It is there. This computer has let go of it, and the other is told to go on.
    Starting,
    /// It did not get there, and goes on where it was.
    Stayed,
    /// It goes on there: what is here is a copy.
    Left,
    /// It came here from the other computer.
    Came,
    #[default]
    #[serde(other)]
    Unknown,
}

/// A session's move, kept with the session: `computer` is the other one, as this one knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMove {
    pub stage: MoveStage,
    pub host: HostId,
    pub computer: String,
    /// The agent it goes on with there, by the name to show.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub sent: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub total: u64,
    /// Why it stayed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default)]
    pub at_ms: u64,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

impl SessionMove {
    /// Whether it is on its way: nothing new begins in it until it is there or stays.
    pub fn under_way(&self) -> bool {
        self.stage == MoveStage::Starting || (self.can_cancel() && self.stage != MoveStage::Waits)
    }

    /// Whether the person can still call it off.
    pub fn can_cancel(&self) -> bool {
        matches!(
            self.stage,
            MoveStage::Waits | MoveStage::Fetching | MoveStage::Packing | MoveStage::Sending | MoveStage::SettingUp
        )
    }

    /// Whether the session goes on at the other computer, and what is here is only a copy.
    pub fn is_copy(&self) -> bool {
        self.stage == MoveStage::Left
    }

    /// When the copy here goes, for one that is a copy.
    pub fn kept_until_ms(&self) -> Option<u64> {
        self.is_copy().then(|| self.at_ms.saturating_add(COPY_KEPT_MS))
    }
}

/// What a person does about a session's move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum MoveAct {
    /// Asks what would come along, which [`MoveLook`] answers.
    Look,
    /// Moves it to `to`, once its turn ends or, for `now`, stopping the turn to go on with it there.
    Begin {
        to: HostId,
        /// The agent to go on with, by its id there; without one, the agent it has.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        now: bool,
        /// Brings the files of [`MoveLook::left_out`] too.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        left_out: bool,
    },
    /// Calls it off while it can be, or puts away that it stayed.
    Cancel,
}

/// What would come along if a session moved, and what would not.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveLook {
    /// The agent it has, by the id the same one has on another computer.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent: String,
    /// Whether that agent remembers it there, rather than being told what came before.
    #[serde(default)]
    pub remembers: bool,
    /// Files with changes that are not committed.
    #[serde(default)]
    pub files: u32,
    /// Commits that are on no remote.
    #[serde(default)]
    pub commits: u32,
    /// Files git leaves out that its work may need, as `.env.local`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
    /// What runs for it here and stops.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stops: Vec<MoveStop>,
    /// The computers this one can send it to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reaches: Vec<HostId>,
    /// Why it cannot move at all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// Something that runs for a session on the computer it leaves, and stops as it moves.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveStop {
    pub name: String,
    /// The port it serves, for a dev server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
}

/// What the computer a session is on asks of the one it moves to, or of the one its team is led from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum MoveInAct {
    /// Asks whether it can go on there, which [`MoveMet`] answers.
    Meet {
        #[serde(default)]
        repos: Vec<MovedRepo>,
        /// Gets the repositories it has no copy of, which can take a while.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        fetch: bool,
        /// The agent it is to go on with, by its id.
        agent: String,
        /// The agent that remembers it, by its kind, as `claude`: none when none could.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        memory: Option<String>,
        /// The team it stays a member of.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        team: Option<MovedTeam>,
    },
    /// Sets it up from what was attached as `parcel`, without going on with it yet.
    TakeIn { parcel: String },
    /// Goes on with what `parcel` was set up as: the other computer has let go of it.
    GoOn { parcel: String },
    /// Clears `parcel` and what was set up from it: it does not come.
    Drop { parcel: String },
    /// Says to the computer that the team of `root` is led from, which it is a member of, that it moves
    /// to `to`, for the team to reach it there.
    TeamFollows {
        root: SessionId,
        to: HostId,
        /// The name of `to`, and the agent it goes on with there.
        computer: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        agent_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        agent_name: String,
        /// It went on there. Otherwise this only asks whether the team could follow it there.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        gone: bool,
    },
}

/// The team a session that moves is a member of. It stays one: its board is where it was.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedTeam {
    /// The session that leads it.
    pub root: SessionId,
    /// The computer its lead and its board are on, and the name of that.
    pub host: HostId,
    pub computer: String,
}

/// A repository of a session that moves, for the other computer to find its own copy of.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovedRepo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<ForgeRemote>,
    /// Its first commit, to know a copy with no remote by.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

/// How a session can go on at the computer that answers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveMet {
    /// The commits it has already of each repository asked about, in the same order: none of one it
    /// has no copy of.
    #[serde(default)]
    pub have: Vec<Option<Vec<String>>>,
    /// The agent it goes on with, by the name to show.
    #[serde(default)]
    pub agent: String,
    /// Whether that agent can pick up what the one here remembers.
    #[serde(default)]
    pub remembers: bool,
    /// Whether the session stays in the team it was said to be in: an older Icebow leaves that out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keeps_team: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(stage: MoveStage) -> SessionMove {
        let (host, computer) = (HostId("h1".into()), "ROCKYPC".to_owned());
        SessionMove { stage, host, computer, agent: String::new(), sent: 0, total: 0, why: None, at_ms: 1_000 }
    }

    #[test]
    fn a_move_can_be_called_off_until_the_other_computer_has_it() {
        for stage in
            [MoveStage::Waits, MoveStage::Fetching, MoveStage::Packing, MoveStage::Sending, MoveStage::SettingUp]
        {
            assert!(at(stage).can_cancel(), "{stage:?}");
        }
        for stage in [MoveStage::Starting, MoveStage::Left, MoveStage::Came, MoveStage::Unknown] {
            assert!(!at(stage).can_cancel(), "{stage:?}");
        }
        assert!(at(MoveStage::Starting).under_way() && !at(MoveStage::Waits).under_way());
    }

    #[test]
    fn a_copy_says_when_it_goes_and_a_stage_added_later_still_reads() {
        assert_eq!(at(MoveStage::Left).kept_until_ms(), Some(1_000 + COPY_KEPT_MS));
        assert_eq!(at(MoveStage::Came).kept_until_ms(), None);
        let newer = r#"{"stage":"resting_on_the_way","host":"h1","computer":"ROCKYPC","at_ms":1}"#;
        assert_eq!(serde_json::from_str::<SessionMove>(newer).unwrap().stage, MoveStage::Unknown);
    }

    #[test]
    fn a_turn_stopped_for_a_move_is_told_from_one_the_person_stopped() {
        assert!(is_stopped_to_go_on(&stopped_to_go_on("ROCKYPC")));
        assert!(!is_stopped_to_go_on("Stopped by you."));
    }

    #[test]
    fn an_older_icebow_says_nothing_of_the_team_it_is_asked_about() {
        let met: MoveMet = serde_json::from_str(r#"{"have":[],"agent":"Claude Code","remembers":true}"#).unwrap();
        assert!(met.remembers && !met.keeps_team);
        let older = r#"{"act":"meet","repos":[],"agent":"codex-acp"}"#;
        let MoveInAct::Meet { team, .. } = serde_json::from_str(older).unwrap() else { panic!("it asks") };
        assert_eq!(team, None);
    }
}
