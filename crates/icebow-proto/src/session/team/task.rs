//! What a team has to do: its tasks, who does each, and what it comes after.

use serde::{Deserialize, Serialize};

use crate::id::SessionId;

/// Most tasks a team has at once.
pub const MAX_TEAM_TASKS: usize = 100;
/// Longest title of a task, in characters.
pub const MAX_TASK_TITLE_CHARS: usize = 200;
/// Longest details of a task, in UTF-8 bytes.
pub const MAX_TASK_DETAILS_BYTES: usize = 4 * 1024;

/// How far a team's task is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamTaskStatus {
    #[default]
    Todo,
    Doing,
    Review,
    Done,
    /// Taken off the list. Its number is not given to another task.
    Removed,
    #[serde(other)]
    Unknown,
}

impl TeamTaskStatus {
    /// Its name where it is kept and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Todo => "todo",
            Self::Doing => "doing",
            Self::Review => "review",
            Self::Done => "done",
            Self::Removed => "removed",
            Self::Unknown => "unknown",
        }
    }

    /// The status of this name.
    pub fn named(name: &str) -> Self {
        match name {
            "todo" => Self::Todo,
            "doing" => Self::Doing,
            "review" => Self::Review,
            "done" => Self::Done,
            "removed" => Self::Removed,
            _ => Self::Unknown,
        }
    }
}

/// One task of a team.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TeamTask {
    /// Its number in the team, from 1.
    pub id: u32,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub details: String,
    #[serde(default)]
    pub status: TeamTaskStatus,
    /// The session that does it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<SessionId>,
    /// The session that reviews it while it is in review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<SessionId>,
    /// The tasks that have to be done first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub after: Vec<u32>,
    /// The session that added it, or nobody when the person did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_by: Option<SessionId>,
    #[serde(default)]
    pub updated_ms: u64,
}

impl TeamTask {
    /// The tasks among `all` that have to be done before this one can start.
    pub fn waits_for(&self, all: &[TeamTask]) -> Vec<u32> {
        let done = |id: &u32| all.iter().any(|task| task.id == *id && task.status == TeamTaskStatus::Done);
        self.after.iter().copied().filter(|id| !done(id)).collect()
    }

    /// Whether somebody can start on it now.
    pub fn is_ready(&self, all: &[TeamTask]) -> bool {
        self.status == TeamTaskStatus::Todo && self.waits_for(all).is_empty()
    }

    /// Whether `member` of the team led by `lead` may edit any field of it: the lead may change
    /// every task, and others those they do or added.
    pub fn is_open_to(&self, member: &SessionId, lead: &SessionId) -> bool {
        member == lead || self.owner.as_ref() == Some(member) || self.added_by.as_ref() == Some(member)
    }

    /// Whether `member` is the currently assigned reviewer of an active `In review` task.
    fn is_active_reviewer(&self, member: &SessionId) -> bool {
        self.status == TeamTaskStatus::Review && self.reviewer.as_ref() == Some(member)
    }

    /// Evaluates a reviewer-only edit from `member` (who is not the lead, owner, or creator):
    /// - `None` when `member` is not the active reviewer of this `In review` task.
    /// - `Some(true)` when the edit only updates `status` (`Todo`, `Doing`, `Review`, or `Done`)
    ///   or clears its own `reviewer` field.
    /// - `Some(false)` when an active reviewer attempts any disallowed change (removal, rewriting
    ///   `title`/`details`/`owner`/`after`, or reassigning `reviewer`).
    pub fn allows_reviewer_edit(&self, member: &SessionId, edit: &TeamTaskEdit) -> Option<bool> {
        if !self.is_active_reviewer(member) {
            return None;
        }
        if edit.title.is_some() || edit.details.is_some() || edit.owner.is_some() || edit.after.is_some() {
            return Some(false);
        }
        if let Some(status) = edit.status
            && !matches!(
                status,
                TeamTaskStatus::Todo | TeamTaskStatus::Doing | TeamTaskStatus::Review | TeamTaskStatus::Done
            )
        {
            return Some(false);
        }
        if let Some(reviewer) = &edit.reviewer
            && !reviewer.0.is_empty()
        {
            return Some(false);
        }
        Some(true)
    }
}

/// A task to add, or what to change of one. What is left out stays as it is.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TeamTaskEdit {
    /// The task to change; a new one without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TeamTaskStatus>,
    /// The session to do it; an empty one for nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<SessionId>,
    /// The session to review it; an empty one for nobody.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<SessionId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<Vec<u32>>,
    /// The `updated_ms` of the task as it was seen: refused if it changed since then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_ms: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_is_ready_once_all_it_comes_after_is_done() {
        let task = |id, status, after: &[u32]| TeamTask { id, status, after: after.to_vec(), ..TeamTask::default() };
        let mut all = vec![
            task(1, TeamTaskStatus::Done, &[]),
            task(2, TeamTaskStatus::Review, &[1]),
            task(3, TeamTaskStatus::Todo, &[1, 2]),
        ];
        assert_eq!(all[2].waits_for(&all), [2]);
        assert!(!all[2].is_ready(&all));
        all[1].status = TeamTaskStatus::Done;
        assert!(all[2].is_ready(&all));
        assert!(!all[1].is_ready(&all), "what is done is not to be started");
    }

    #[test]
    fn a_status_from_a_newer_icebow_is_unknown_and_what_is_left_out_of_an_edit_is_not_sent() {
        let task: TeamTask = serde_json::from_str(r#"{"id":1,"title":"Sync","status":"parked"}"#).unwrap();
        assert_eq!(task.status, TeamTaskStatus::Unknown);
        assert_eq!(task.reviewer, None);
        let edit = TeamTaskEdit { task: Some(1), status: Some(TeamTaskStatus::Done), ..TeamTaskEdit::default() };
        assert_eq!(serde_json::to_string(&edit).unwrap(), r#"{"task":1,"status":"done"}"#);
        for name in ["todo", "doing", "review", "done", "removed", "unknown"] {
            let status = TeamTaskStatus::named(name);
            assert_eq!((status.as_str(), serde_json::to_value(status).unwrap()), (name, name.into()));
        }
    }

    #[test]
    fn reviewer_round_trips_and_has_strictly_scoped_review_only_edit_permissions() {
        let lead = SessionId("w-lead".into());
        let owner = SessionId("w-impl".into());
        let reviewer = SessionId("w-rev".into());
        let other = SessionId("w-other".into());
        let mut task = TeamTask {
            id: 4,
            title: "Audit auth".into(),
            status: TeamTaskStatus::Review,
            owner: Some(owner.clone()),
            reviewer: Some(reviewer.clone()),
            ..TeamTask::default()
        };
        let encoded = serde_json::to_string(&task).unwrap();
        assert!(encoded.contains(r#""reviewer":"w-rev""#), "{encoded}");
        let decoded: TeamTask = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, task);

        // Full edit access (`is_open_to`) stays restricted to lead / owner / creator (NOT reviewer).
        assert!(task.is_open_to(&lead, &lead));
        assert!(task.is_open_to(&owner, &lead));
        assert!(!task.is_open_to(&reviewer, &lead));
        assert!(!task.is_open_to(&other, &lead));
        assert!(task.is_active_reviewer(&reviewer));

        // While In review, reviewer may update status (Done/Doing/Todo/Review) or clear its own reviewer.
        for allowed in [
            TeamTaskEdit { task: Some(4), status: Some(TeamTaskStatus::Done), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(4), status: Some(TeamTaskStatus::Doing), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(4), status: Some(TeamTaskStatus::Todo), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(4), reviewer: Some(SessionId(String::new())), ..TeamTaskEdit::default() },
        ] {
            assert_eq!(task.allows_reviewer_edit(&reviewer, &allowed), Some(true), "must allow {allowed:?}");
            assert_eq!(task.allows_reviewer_edit(&other, &allowed), None, "must block non-reviewer {allowed:?}");
        }

        // Reviewer can NEVER remove, rewrite title/details/owner/after, or reassign reviewer.
        for forbidden in [
            TeamTaskEdit { task: Some(4), status: Some(TeamTaskStatus::Removed), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(4), title: Some("Hijacked".into()), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(4), details: Some("Changed".into()), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(4), owner: Some(reviewer.clone()), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(4), after: Some(vec![1]), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(4), reviewer: Some(other.clone()), ..TeamTaskEdit::default() },
        ] {
            assert_eq!(task.allows_reviewer_edit(&reviewer, &forbidden), Some(false), "must forbid {forbidden:?}");
        }

        // Once Done, historical reviewer has ZERO edit permissions.
        task.status = TeamTaskStatus::Done;
        assert!(!task.is_active_reviewer(&reviewer));
        assert_eq!(
            task.allows_reviewer_edit(
                &reviewer,
                &TeamTaskEdit { task: Some(4), status: Some(TeamTaskStatus::Doing), ..TeamTaskEdit::default() }
            ),
            None
        );

        let edit = TeamTaskEdit { task: Some(4), reviewer: Some(reviewer), ..TeamTaskEdit::default() };
        assert_eq!(serde_json::to_string(&edit).unwrap(), r#"{"task":4,"reviewer":"w-rev"}"#);
    }
}
