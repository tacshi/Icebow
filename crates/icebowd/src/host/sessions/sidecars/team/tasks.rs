//! A team's tasks: changing them, telling the lead what became ready, and handing one to a session
//! that is started for it.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Call, Item, NO_POSTS, SessionId, StepDetail, StepKind, TeamMemberState, TeamSnapshot, TeamTask, TeamTaskEdit,
    TeamTaskStatus,
};
use serde_json::{Value, json};

use super::{Caller, board::Sleeper};
use crate::{
    host::{sessions::Sessions, shared::Change},
    store::{TaskEdited, TeamMut, TeamOp},
};

/// The word to the lead when `edited` entered review, was started by the person without an active
/// owner, or made tasks ready (combined into one note).
pub(super) fn lead_note(edited: &TaskEdited, by_person: bool, has_live_owner: bool) -> Option<String> {
    let named = |task: &TeamTask| format!("task {} ({})", task.id, task.title);
    let entered_review = edited.task.status == TeamTaskStatus::Review && edited.was != Some(TeamTaskStatus::Review);
    let person_started = by_person
        && edited.task.status == TeamTaskStatus::Doing
        && edited.was != Some(TeamTaskStatus::Doing)
        && !has_live_owner;
    let mut parts: Vec<String> = Vec::new();
    if entered_review {
        parts.push(format!("In review: {}. Ready to review.", named(&edited.task)));
    }
    if person_started {
        parts.push(format!("Started by you: {}.", named(&edited.task)));
    }
    if !edited.ready.is_empty() {
        parts.push(ready_note(edited));
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// The word to the lead that `edited` made tasks ready.
fn ready_note(edited: &TaskEdited) -> String {
    let named = |task: &TeamTask| format!("task {} ({})", task.id, task.title);
    let ready = edited.ready.iter().map(named).collect::<Vec<_>>().join(", ");
    match edited.task.status {
        TeamTaskStatus::Done => format!("Done: {}. Ready to start: {ready}.", named(&edited.task)),
        _ => format!("Ready to start: {ready}."),
    }
}

/// What was done to `task`, which was `was` before if it is not new, for the chat of the agent that
/// did it. The app says it in the person's language, by the `host.*` sentence it matches.
pub(super) fn moment_of(was: Option<TeamTaskStatus>, task: &TeamTask) -> String {
    let TeamTask { id, title, .. } = task;
    let Some(was) = was else { return format!("Added task {id}: {title}") };
    match task.status {
        now if now == was => format!("Changed task {id}: {title}"),
        TeamTaskStatus::Todo => format!("Moved task {id} back to To do: {title}"),
        TeamTaskStatus::Doing => format!("Started task {id}: {title}"),
        TeamTaskStatus::Review => format!("Moved task {id} to In review: {title}"),
        TeamTaskStatus::Done => format!("Finished task {id}: {title}"),
        TeamTaskStatus::Removed => format!("Removed task {id}: {title}"),
        TeamTaskStatus::Unknown => format!("Changed task {id}: {title}"),
    }
}

/// Why `task` of the team that `snap` shows cannot be handed to a new session by `asker`.
fn held_back(task: &TeamTask, snap: &TeamSnapshot, asker: &SessionId) -> Option<String> {
    let id = task.id;
    if !task.is_open_to(asker, &snap.root) {
        return Some(format!("Only the lead, or the session that does or added task {id}, can hand it out."));
    }
    if task.status == TeamTaskStatus::Done {
        return Some(format!("Task {id} is done already."));
    }
    if let Some(first) = task.waits_for(&snap.tasks).first() {
        return Some(format!("Task {id} comes after task {first}, which is not done yet."));
    }
    let works =
        |state| matches!(state, TeamMemberState::Starting | TeamMemberState::Working | TeamMemberState::NeedsYou);
    if task.status == TeamTaskStatus::Review {
        let reviewer = task.reviewer.as_ref()?;
        if *reviewer == snap.root {
            return (*reviewer != *asker)
                .then(|| format!("The lead is reviewing task {id}. Ask it on the board to hand it to you."));
        }
        let at_work = snap.members.iter().any(|member| member.session == *reviewer && works(member.state));
        return at_work.then(|| format!("@{} is reviewing task {id} now.", reviewer.0));
    }
    let owner = task.owner.as_ref().filter(|owner| *owner != asker)?;
    if *owner == snap.root {
        return Some(format!("The lead has task {id}. Ask it on the board to hand it to you."));
    }
    let at_work = snap.members.iter().any(|member| member.session == *owner && works(member.state));
    at_work.then(|| format!("@{} works on task {id} now.", owner.0))
}

impl Sessions {
    /// Verifies that the team's root computer actually applied an `In review` reviewer reservation
    /// instead of silently dropping the unknown `reviewer` field (as an older Icebow root would).
    fn verify_taken_review_task(was: &TeamTask, taken: &TeamTask, asker: &SessionId) -> Result<()> {
        if taken.status != TeamTaskStatus::Review || taken.owner != was.owner || taken.reviewer.as_ref() != Some(asker)
        {
            bail!(
                "The team's root computer runs an older Icebow that cannot assign a reviewer to an In review task \
                 yet; update Icebow there first."
            );
        }
        Ok(())
    }
    /// Adds or changes a task of the team of `session`, and says so in its chat when its agent did it.
    pub(super) async fn board_task(
        self: &Arc<Self>,
        session: &SessionId,
        edit: TeamTaskEdit,
        caller: Caller<'_>,
    ) -> Result<Value> {
        // One that another computer passed on for its agent was checked, and is told of, there.
        if !matches!(caller, Caller::Agent) {
            return self.change_task(session, edit, caller).await;
        }
        self.reject_if_read_only_role(session, "board")?;
        let changed = self.change_task(session, edit, caller).await?;
        if let Ok(task) = serde_json::from_value(changed["task"].clone()) {
            let was = changed["was"].as_str().map(TeamTaskStatus::named);
            let detail = StepDetail { kind: Some(StepKind::Plan), ..StepDetail::default() };
            let said = Item::Step { text: moment_of(was, &task), moment: true, detail: Some(detail) };
            let _ = self.record(session, said, None);
        }
        Ok(changed)
    }

    /// Changes a task on the computer its team is rooted on, and tells the lead of what became ready.
    async fn change_task(
        self: &Arc<Self>,
        session: &SessionId,
        edit: TeamTaskEdit,
        caller: Caller<'_>,
    ) -> Result<Value> {
        let membership = self.query_team_membership(session)?;
        if let Some(member) = &membership
            && let Some(root_host) = &member.root_host
        {
            caller.needs_own_agent()?;
            let author_session = Some(session.clone());
            let call = Call::BoardTask { session: member.root.clone(), edit, from_user: false, author_session };
            return self.ask_team_host(root_host, call).await.context(
                "Could not change the task on the team's root computer. It may be offline, or have an older Icebow.",
            );
        }
        let root = self.team_rooted_here(session, membership.as_ref())?;
        let speaker = self.speaker(&root, session, &self.query_team_members(&root)?, caller)?;
        let member = (!speaker.is_person()).then(|| SessionId(speaker.id.clone()));
        let edited = self.edit_task(&root, member.as_ref(), &edit)?;
        let has_live_owner = speaker.is_person()
            && edited.task.status == TeamTaskStatus::Doing
            && edited.task.owner.as_ref().is_some_and(|owner| {
                *owner != root
                    && self.query_team_snapshot(&root, NO_POSTS).ok().flatten().is_some_and(|snap| {
                        snap.members.iter().any(|m| {
                            m.session == *owner
                                && matches!(
                                    m.state,
                                    TeamMemberState::Starting | TeamMemberState::Working | TeamMemberState::NeedsYou
                                )
                        })
                    })
            });
        // The lead knows what it did itself.
        if member.as_ref() != Some(&root)
            && let Some(note) = lead_note(&edited, speaker.is_person(), has_live_owner)
        {
            self.post_to_board(&root, "system", "System", &note)?;
            let lead = Sleeper { root: root.clone(), session: root.clone(), host: None };
            self.wake_members(&root, vec![lead], speaker.is_person()).await?;
        }
        self.show_team(&root)?;
        let ready: Vec<u32> = edited.ready.iter().map(|task| task.id).collect();
        let mut changed = json!({ "task": edited.task, "ready": ready });
        if let Some(was) = edited.was {
            changed["was"] = json!(was);
        }
        Ok(changed)
    }

    pub(super) fn edit_task(
        &self,
        root: &SessionId,
        by: Option<&SessionId>,
        edit: &TeamTaskEdit,
    ) -> Result<TaskEdited> {
        let TeamMut::TaskEdited(edited) = self.store().team_mutate(TeamOp::EditTask { root, by, edit })? else {
            bail!("unexpected outcome of changing a task")
        };
        if let Some(event) = edited.event.clone() {
            self.shared.tell(Change::Shell(event));
        }
        Ok(*edited)
    }

    /// The task `id` of the team of `asker`, which it is about to start a session for.
    pub(in crate::host) async fn task_to_hand(self: &Arc<Self>, asker: &SessionId, id: u32) -> Result<TeamTask> {
        let read = self.team_read_async(asker, NO_POSTS).await?;
        let snap: TeamSnapshot = serde_json::from_value(read["team"].clone()).context("The team could not be read.")?;
        let Some(task) = snap.tasks.iter().find(|task| task.id == id) else {
            bail!("There is no task {id} on the team board.")
        };
        match held_back(task, &snap, asker) {
            Some(why) => bail!(why),
            None => Ok(task.clone()),
        }
    }

    /// Takes `task`, as [`Self::task_to_hand`] gave it, for `asker` while it starts a session for it,
    /// so that nobody else does meanwhile. Gives the task as it is now.
    ///
    /// For an `In review` task, revalidates live reviewer state before reserving `reviewer` while
    /// keeping `status == Review` and preserving `owner` (the implementer), and verifies that the
    /// root host actually recorded the reservation.
    pub(in crate::host) async fn take_task(self: &Arc<Self>, asker: &SessionId, task: &TeamTask) -> Result<TeamTask> {
        let read = self.team_read_async(asker, NO_POSTS).await?;
        let snap: TeamSnapshot = serde_json::from_value(read["team"].clone()).context("The team could not be read.")?;
        let Some(current) = snap.tasks.iter().find(|t| t.id == task.id) else {
            bail!("There is no task {} on the team board.", task.id);
        };
        if current.updated_ms != task.updated_ms {
            bail!("Task {} was changed meanwhile. Read the board to see how it stands.", task.id);
        }
        if let Some(why) = held_back(current, &snap, asker) {
            bail!(why);
        }
        let edit = if task.status == TeamTaskStatus::Review {
            TeamTaskEdit {
                task: Some(task.id),
                reviewer: Some(asker.clone()),
                seen_ms: Some(task.updated_ms),
                ..TeamTaskEdit::default()
            }
        } else {
            TeamTaskEdit {
                task: Some(task.id),
                status: Some(TeamTaskStatus::Doing),
                owner: Some(asker.clone()),
                seen_ms: Some(task.updated_ms),
                ..TeamTaskEdit::default()
            }
        };
        let taken = self.board_task(asker, edit, Caller::Agent).await?;
        let taken: TeamTask = serde_json::from_value(taken["task"].clone()).context("The task could not be read.")?;
        if task.status == TeamTaskStatus::Review {
            Self::verify_taken_review_task(task, &taken, asker)?;
        }
        Ok(taken)
    }

    /// Puts a task that `asker` took back to how it was, for no session was started for it. One that
    /// was changed since it was `taken` stays as it is.
    pub(in crate::host) async fn give_back_task(self: &Arc<Self>, asker: &SessionId, was: &TeamTask, taken: &TeamTask) {
        let edit = if was.status == TeamTaskStatus::Review {
            TeamTaskEdit {
                task: Some(was.id),
                reviewer: Some(was.reviewer.clone().unwrap_or_else(|| SessionId(String::new()))),
                seen_ms: Some(taken.updated_ms),
                ..TeamTaskEdit::default()
            }
        } else {
            TeamTaskEdit {
                task: Some(was.id),
                status: Some(was.status),
                owner: Some(was.owner.clone().unwrap_or_else(|| SessionId(String::new()))),
                reviewer: Some(was.reviewer.clone().unwrap_or_else(|| SessionId(String::new()))),
                seen_ms: Some(taken.updated_ms),
                ..TeamTaskEdit::default()
            }
        };
        if let Err(why) = self.board_task(asker, edit, Caller::Agent).await {
            crate::host_log!("task {} was not given back by {}: {why:#}", was.id, asker.0);
        }
    }

    /// Gives task `id` to `child`, a new member that `parent` took it for (as `owner` when `Doing`,
    /// or as `reviewer` when `Review` without changing `status` or `owner`).
    pub(super) fn hand_task(&self, root: &SessionId, parent: &SessionId, child: &SessionId, id: u32) {
        let handed = || -> Result<()> {
            let snap = self.query_team_snapshot(root, NO_POSTS)?.context("The team is gone.")?;
            let Some(task) = snap.tasks.iter().find(|task| task.id == id) else { bail!("there is no task {id}.") };
            let edit = match task.status {
                TeamTaskStatus::Doing if task.owner.as_ref() == Some(parent) => TeamTaskEdit {
                    task: Some(id),
                    owner: Some(child.clone()),
                    seen_ms: Some(task.updated_ms),
                    ..TeamTaskEdit::default()
                },
                TeamTaskStatus::Review if task.reviewer.as_ref() == Some(parent) => TeamTaskEdit {
                    task: Some(id),
                    reviewer: Some(child.clone()),
                    seen_ms: Some(task.updated_ms),
                    ..TeamTaskEdit::default()
                },
                _ => bail!("@{} no longer has it.", parent.0),
            };
            self.edit_task(root, Some(parent), &edit).map(drop)
        };
        if let Err(why) = handed() {
            crate::host_log!("task {id} was not given to {}: {why:#}", child.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_taken_review_task_rejects_older_root_dropping_reviewer_or_mutating_status() {
        let lead = SessionId("w-lead".into());
        let owner = SessionId("w-impl".into());
        let candidate = TeamTask {
            id: 1,
            title: "Check race".into(),
            status: TeamTaskStatus::Review,
            owner: Some(owner),
            reviewer: None,
            ..TeamTask::default()
        };

        let mut older_root_reply = candidate.clone();
        older_root_reply.reviewer = None;
        let compat_err =
            Sessions::verify_taken_review_task(&candidate, &older_root_reply, &lead).unwrap_err().to_string();
        assert!(compat_err.contains("older Icebow"), "{compat_err}");

        let mut wrong_status = candidate.clone();
        wrong_status.status = TeamTaskStatus::Doing;
        wrong_status.reviewer = Some(lead.clone());
        assert!(Sessions::verify_taken_review_task(&candidate, &wrong_status, &lead).is_err());

        let mut wrong_owner = candidate.clone();
        wrong_owner.owner = Some(lead.clone());
        wrong_owner.reviewer = Some(lead.clone());
        assert!(Sessions::verify_taken_review_task(&candidate, &wrong_owner, &lead).is_err());

        let mut valid_reply = candidate.clone();
        valid_reply.reviewer = Some(lead.clone());
        assert!(Sessions::verify_taken_review_task(&candidate, &valid_reply, &lead).is_ok());
    }
}
