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
    let owner = task.owner.as_ref().filter(|owner| *owner != asker)?;
    if *owner == snap.root {
        return Some(format!("The lead has task {id}. Ask it on the board to hand it to you."));
    }
    let works =
        |state| matches!(state, TeamMemberState::Starting | TeamMemberState::Working | TeamMemberState::NeedsYou);
    let at_work = snap.members.iter().any(|member| member.session == *owner && works(member.state));
    at_work.then(|| format!("@{} works on task {id} now.", owner.0))
}

impl Sessions {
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
        // The lead knows what it did itself.
        if member.as_ref() != Some(&root) && !edited.ready.is_empty() {
            self.post_to_board(&root, "system", "System", &ready_note(&edited))?;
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
    pub(in crate::host) async fn take_task(self: &Arc<Self>, asker: &SessionId, task: &TeamTask) -> Result<TeamTask> {
        let edit = TeamTaskEdit {
            task: Some(task.id),
            status: Some(TeamTaskStatus::Doing),
            owner: Some(asker.clone()),
            seen_ms: Some(task.updated_ms),
            ..TeamTaskEdit::default()
        };
        let taken = self.board_task(asker, edit, Caller::Agent).await?;
        serde_json::from_value(taken["task"].clone()).context("The task could not be read.")
    }

    /// Puts a task that `asker` took back to how it was, for no session was started for it. One that
    /// was changed since it was `taken` stays as it is.
    pub(in crate::host) async fn give_back_task(self: &Arc<Self>, asker: &SessionId, was: &TeamTask, taken: &TeamTask) {
        let edit = TeamTaskEdit {
            task: Some(was.id),
            status: Some(was.status),
            owner: Some(was.owner.clone().unwrap_or_else(|| SessionId(String::new()))),
            seen_ms: Some(taken.updated_ms),
            ..TeamTaskEdit::default()
        };
        if let Err(why) = self.board_task(asker, edit, Caller::Agent).await {
            crate::host_log!("task {} was not given back by {}: {why:#}", was.id, asker.0);
        }
    }

    /// Gives task `id` to `child`, a new member that `parent` took it for.
    pub(super) fn hand_task(&self, root: &SessionId, parent: &SessionId, child: &SessionId, id: u32) {
        let handed = || -> Result<()> {
            let snap = self.query_team_snapshot(root, NO_POSTS)?.context("The team is gone.")?;
            let held = |task: &&TeamTask| task.id == id && task.status == TeamTaskStatus::Doing;
            let Some(task) = snap.tasks.iter().find(held).filter(|task| task.owner.as_ref() == Some(parent)) else {
                bail!("@{} no longer has it.", parent.0)
            };
            let (task, seen_ms) = (Some(id), Some(task.updated_ms));
            let edit = TeamTaskEdit { task, owner: Some(child.clone()), seen_ms, ..TeamTaskEdit::default() };
            self.edit_task(root, Some(parent), &edit).map(drop)
        };
        if let Err(why) = handed() {
            crate::host_log!("task {id} was not given to {}: {why:#}", child.0);
        }
    }
}
