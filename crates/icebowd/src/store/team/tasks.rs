//! What a team has to do, kept with its board.

use std::collections::HashSet;

use anyhow::{Result, bail};
use icebow_proto::{
    Event, MAX_TASK_DETAILS_BYTES, MAX_TASK_TITLE_CHARS, MAX_TEAM_TASKS, SessionId, TeamTask, TeamTaskEdit,
    TeamTaskStatus,
};
use rusqlite::{Connection, Transaction, params};

use super::{ensure_team_row_in, recompute_root_meta_in};
use crate::store::{database::immediate_tx, now_ms, row_in};

/// What came of changing a team's tasks.
#[derive(Debug, Clone)]
pub(crate) struct TaskEdited {
    pub task: TeamTask,
    /// The status it had; nothing for a new one.
    pub was: Option<TeamTaskStatus>,
    /// The tasks that can be started now and could not before.
    pub ready: Vec<TeamTask>,
    /// How the team's root session shows now, when that changed.
    pub event: Option<Event>,
}

/// The tasks of the team rooted in `root_row`, by number, without those taken off the list.
pub(super) fn tasks_in(db: &Connection, root_row: i64) -> Result<Vec<TeamTask>> {
    let mut stmt = db.prepare_cached(
        "SELECT t.id, t.title, t.details, t.status, t.owner, t.after_json, t.added_by, t.updated_ms,
                COALESCE(r.reviewer, '')
         FROM team_tasks t
         LEFT JOIN team_task_reviewers r
            ON r.root_session_id = t.root_session_id AND r.task_id = t.id
         WHERE t.root_session_id = ?1 AND t.status != 'removed'
         ORDER BY t.id ASC",
    )?;
    let named = |raw: String| (!raw.is_empty()).then_some(SessionId(raw));
    let tasks = stmt
        .query_map([root_row], |row| {
            Ok(TeamTask {
                id: row.get(0)?,
                title: row.get(1)?,
                details: row.get(2)?,
                status: TeamTaskStatus::named(&row.get::<_, String>(3)?),
                owner: named(row.get(4)?),
                reviewer: named(row.get(8)?),
                after: serde_json::from_str(&row.get::<_, String>(5)?).unwrap_or_default(),
                added_by: named(row.get(6)?),
                updated_ms: row.get::<_, i64>(7)?.max(0) as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(tasks)
}

fn keep_in(tx: &Transaction<'_>, root_row: i64, task: &TeamTask) -> Result<()> {
    let text = |id: &Option<SessionId>| id.as_ref().map(|id| id.0.clone()).unwrap_or_default();
    tx.execute(
        "INSERT INTO team_tasks (root_session_id, id, title, details, status, owner, after_json, added_by, updated_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(root_session_id, id) DO UPDATE SET
            title = excluded.title, details = excluded.details, status = excluded.status, owner = excluded.owner,
            after_json = excluded.after_json, updated_ms = excluded.updated_ms",
        params![
            root_row,
            task.id,
            task.title,
            task.details,
            task.status.as_str(),
            text(&task.owner),
            serde_json::to_string(&task.after)?,
            text(&task.added_by),
            task.updated_ms as i64,
        ],
    )?;
    match task.reviewer.as_ref().filter(|id| !id.0.is_empty()) {
        Some(reviewer) if task.status != TeamTaskStatus::Removed => {
            tx.execute(
                "INSERT INTO team_task_reviewers (root_session_id, task_id, reviewer)
                 VALUES (?1, ?2, ?3)
                 ON CONFLICT(root_session_id, task_id) DO UPDATE SET reviewer = excluded.reviewer",
                params![root_row, task.id, reviewer.0],
            )?;
        }
        _ => {
            tx.execute(
                "DELETE FROM team_task_reviewers WHERE root_session_id = ?1 AND task_id = ?2",
                params![root_row, task.id],
            )?;
        }
    }
    Ok(())
}

fn title_of(raw: &str) -> Result<String> {
    let title = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty() {
        bail!("A task needs a title.");
    }
    if title.chars().count() > MAX_TASK_TITLE_CHARS {
        bail!("A task's title takes up to {MAX_TASK_TITLE_CHARS} characters: put the rest in its details.");
    }
    Ok(title)
}

/// Whether `from` comes after `to`, directly or through other tasks.
fn comes_after(tasks: &[TeamTask], from: u32, to: u32) -> bool {
    let mut next = vec![from];
    let mut seen = HashSet::new();
    while let Some(id) = next.pop() {
        if id == to {
            return true;
        }
        if seen.insert(id)
            && let Some(task) = tasks.iter().find(|task| task.id == id)
        {
            next.extend(&task.after);
        }
    }
    false
}

/// Sets what `edit` says of `task`, which is one of `tasks`, for `by`: a member, or the person.
fn change(
    task: &mut TeamTask,
    edit: &TeamTaskEdit,
    by: Option<&SessionId>,
    reviewer_only: bool,
    tasks: &[TeamTask],
    members: &[SessionId],
) -> Result<()> {
    if let Some(title) = &edit.title {
        task.title = title_of(title)?;
    }
    if let Some(details) = &edit.details {
        let details = details.trim();
        if details.len() > MAX_TASK_DETAILS_BYTES {
            bail!("A task's details take up to {} KB.", MAX_TASK_DETAILS_BYTES / 1024);
        }
        details.clone_into(&mut task.details);
    }
    if let Some(after) = &edit.after {
        let mut after = after.clone();
        after.sort_unstable();
        after.dedup();
        for id in &after {
            if !tasks.iter().any(|other| other.id == *id) {
                bail!("There is no task {id} for this one to come after.");
            }
            if comes_after(tasks, *id, task.id) {
                bail!("Task {} cannot come after task {id}, which comes after it.", task.id);
            }
        }
        task.after = after;
    }
    if let Some(status) = edit.status {
        if status == TeamTaskStatus::Unknown {
            bail!("That is no status a task can have.");
        }
        task.status = status;
        match status {
            // It is for anybody again.
            TeamTaskStatus::Todo => {
                task.owner = None;
                task.reviewer = None;
            }
            TeamTaskStatus::Doing => {
                if task.owner.is_none() && !reviewer_only {
                    task.owner = by.cloned();
                }
                task.reviewer = None;
            }
            TeamTaskStatus::Removed => {
                task.reviewer = None;
            }
            _ => {}
        }
    }
    if let Some(owner) = &edit.owner {
        if !owner.0.is_empty() && !members.contains(owner) {
            bail!("`{}` is not a session of this team.", owner.0);
        }
        task.owner = (!owner.0.is_empty()).then(|| owner.clone());
    }
    if let Some(reviewer) = &edit.reviewer {
        if !reviewer.0.is_empty() {
            if task.status != TeamTaskStatus::Review {
                bail!("A reviewer can only be assigned while a task is in review.");
            }
            if !members.contains(reviewer) {
                bail!("`{}` is not a session of this team.", reviewer.0);
            }
        }
        task.reviewer = (!reviewer.0.is_empty()).then(|| reviewer.clone());
    }
    Ok(())
}

/// Adds or changes a task of the team led by `root`, for the member `by`, or for the person.
pub(super) fn edit_in(
    db: &mut Connection,
    root: &SessionId,
    by: Option<&SessionId>,
    edit: &TeamTaskEdit,
) -> Result<TaskEdited> {
    let now = now_ms();
    let tx = immediate_tx(db)?;
    let root_row = row_in(&tx, root)?;
    ensure_team_row_in(&tx, root_row, now)?;
    let mut tasks = tasks_in(&tx, root_row)?;
    let ready = |tasks: &[TeamTask]| -> HashSet<u32> {
        tasks.iter().filter(|task| task.is_ready(tasks)).map(|task| task.id).collect()
    };
    let ready_before = ready(&tasks);
    let mut members: Vec<SessionId> = tx
        .prepare_cached("SELECT member_key FROM team_members WHERE root_session_id = ?1")?
        .query_map([root_row], |row| row.get(0).map(SessionId))?
        .collect::<rusqlite::Result<_>>()?;
    members.push(root.clone());

    let (mut task, reviewer_only) = match edit.task {
        Some(id) => {
            let Some(task) = tasks.iter().find(|task| task.id == id) else { bail!("There is no task {id}.") };
            let mut reviewer_only = false;
            if let Some(by) = by
                && !task.is_open_to(by, root)
            {
                match task.allows_reviewer_edit(by, edit) {
                    Some(true) => reviewer_only = true,
                    Some(false) => bail!(
                        "As reviewer of task {id}, you can only update its status (done, doing, or todo) or clear \
                         yourself as reviewer while it is in review."
                    ),
                    None => bail!(
                        "Only the lead, or the session that does or added task {id}, can change it. Tell them on the \
                         board instead."
                    ),
                }
            }
            if edit.seen_ms.is_some_and(|seen| seen != task.updated_ms) {
                bail!("Task {id} was changed meanwhile. Read the board to see how it stands.");
            }
            // Atomically reject reserving a Review task when an existing non-root reviewer is
            // currently live (e.g. a waiting reviewer resumed while launch approval was pending).
            if task.status == TeamTaskStatus::Review
                && edit.seen_ms.is_some()
                && let Some(new_rev) = edit.reviewer.as_ref().filter(|r| !r.0.is_empty())
                && by.is_some_and(|caller| caller == new_rev)
                && let Some(existing) = task.reviewer.as_ref().filter(|r| *r != root)
                && super::members_in(&tx, root)?.iter().any(|m| m.session == *existing && super::is_live_state(m.state))
            {
                bail!("@{} is reviewing task {id} now.", existing.0);
            }
            (task.clone(), reviewer_only)
        }
        None => {
            if edit.title.is_none() {
                bail!("A new task needs a `title`. To change one, give its number.");
            }
            if tasks.len() >= MAX_TEAM_TASKS {
                bail!("A team has up to {MAX_TEAM_TASKS} tasks: remove some that are done first.");
            }
            let last: u32 = tx.query_row(
                "SELECT COALESCE(MAX(id), 0) FROM team_tasks WHERE root_session_id = ?1",
                [root_row],
                |r| r.get(0),
            )?;
            (TeamTask { id: last + 1, added_by: by.cloned(), ..TeamTask::default() }, false)
        }
    };
    let was = edit.task.map(|_| task.status);
    change(&mut task, edit, by, reviewer_only, &tasks, &members)?;
    // Later than before even within a millisecond, for `seen_ms` to tell the two apart.
    task.updated_ms = (now.max(0) as u64).max(task.updated_ms + 1);
    keep_in(&tx, root_row, &task)?;

    let removed = task.status == TeamTaskStatus::Removed;
    tasks.retain(|other| other.id != task.id);
    if removed {
        // Nothing waits for what is not to be done.
        for other in tasks.iter_mut().filter(|other| other.after.contains(&task.id)) {
            other.after.retain(|id| *id != task.id);
            keep_in(&tx, root_row, other)?;
        }
    } else {
        tasks.push(task.clone());
        tasks.sort_unstable_by_key(|task| task.id);
    }
    let ready_now = ready(&tasks);
    let ready = tasks.into_iter().filter(|t| ready_now.contains(&t.id) && !ready_before.contains(&t.id)).collect();

    tx.execute("UPDATE teams SET updated_ms = ?2 WHERE root_session_id = ?1", params![root_row, now])?;
    let event = recompute_root_meta_in(&tx, root_row)?;
    tx.commit()?;
    Ok(TaskEdited { task, was, ready, event })
}

#[cfg(test)]
mod tests {
    use super::{
        super::tests::{open_test_session, temp_store},
        *,
    };
    use icebow_proto::SessionState;

    use crate::store::{Store, TeamInfo, TeamMut, TeamOp, TeamQuery};

    fn edit(store: &mut Store, root: &SessionId, by: Option<&SessionId>, edit: TeamTaskEdit) -> Result<TaskEdited> {
        match store.team_mutate(TeamOp::EditTask { root, by, edit: &edit })? {
            TeamMut::TaskEdited(edited) => Ok(*edited),
            _ => panic!("expected TaskEdited"),
        }
    }

    fn new(title: &str, after: &[u32]) -> TeamTaskEdit {
        TeamTaskEdit { title: Some(title.into()), after: Some(after.to_vec()), ..TeamTaskEdit::default() }
    }

    fn now(id: u32, status: TeamTaskStatus) -> TeamTaskEdit {
        TeamTaskEdit { task: Some(id), status: Some(status), ..TeamTaskEdit::default() }
    }

    fn ready(edited: &TaskEdited) -> Vec<u32> {
        edited.ready.iter().map(|task| task.id).collect()
    }

    #[test]
    fn finishing_or_removing_a_task_makes_ready_what_waited_only_for_it() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Offline mail", "Working");
        let by = Some(&root);

        let first = edit(&mut store, &root, by, new("  Store\ndrafts ", &[])).unwrap();
        assert_eq!((first.task.id, first.task.title.as_str(), ready(&first)), (1, "Store drafts", vec![1]));
        let Some(Event::Session { session, .. }) = first.event else { panic!("a team without members shows now") };
        assert!(session.team.is_some_and(|team| team.is_root && team.total_members == 0 && team.has_tasks));

        assert_eq!(ready(&edit(&mut store, &root, by, new("Send drafts", &[1])).unwrap()), [0; 0]);
        edit(&mut store, &root, by, new("List drafts", &[1])).unwrap();
        edit(&mut store, &root, by, new("Test it", &[2, 3])).unwrap();

        assert_eq!(ready(&edit(&mut store, &root, by, now(1, TeamTaskStatus::Done)).unwrap()), [2, 3]);
        assert_eq!(ready(&edit(&mut store, &root, by, now(2, TeamTaskStatus::Done)).unwrap()), [0; 0]);
        assert_eq!(ready(&edit(&mut store, &root, by, now(3, TeamTaskStatus::Removed)).unwrap()), [4]);
        assert_eq!(edit(&mut store, &root, by, new("Another", &[])).unwrap().task.id, 5);

        let query = TeamQuery::Snapshot { session: &root, since_post: None, max_wakes: 24 };
        let TeamInfo::Snapshot(Some(snap)) = store.team_query(query).unwrap() else { panic!("expected a team") };
        assert_eq!(snap.tasks.iter().map(|task| task.id).collect::<Vec<_>>(), [1, 2, 4, 5]);
        assert_eq!(snap.tasks[2].after, [2]);
    }

    #[test]
    fn the_tasks_of_a_team_go_with_its_lead_and_are_not_those_of_a_later_one() {
        let mut store = temp_store();
        let cleared = open_test_session(&mut store, "Private plans", "Working");
        edit(&mut store, &cleared, None, new("Secret", &[])).unwrap();
        store.settle(&cleared, SessionState::Done, "Done").unwrap();
        store.archive(&cleared, true).unwrap();
        assert_eq!(store.clear_archived(None, &HashSet::new()).unwrap().cleared_archived, 1);

        let later = open_test_session(&mut store, "Offline mail", "Working");
        assert_eq!(edit(&mut store, &later, None, new("First", &[])).unwrap().task.id, 1);
        let query = TeamQuery::Snapshot { session: &later, since_post: None, max_wakes: 24 };
        let TeamInfo::Snapshot(Some(snap)) = store.team_query(query).unwrap() else { panic!("expected a team") };
        assert_eq!(snap.tasks.iter().map(|task| task.title.as_str()).collect::<Vec<_>>(), ["First"]);
    }

    #[test]
    fn a_member_changes_what_it_does_or_added_and_the_lead_and_the_person_change_all() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Offline mail", "Working");
        let [one, two] = ["Drafts", "Tests"].map(|title| open_test_session(&mut store, title, "Working"));
        for member in [&one, &two] {
            store.team_mutate(TeamOp::RegisterLocal { root: &root, parent: &root, member }).unwrap();
        }
        edit(&mut store, &root, Some(&root), new("Store drafts", &[])).unwrap();
        let give = |to: &SessionId| TeamTaskEdit { owner: Some(to.clone()), ..now(1, TeamTaskStatus::Doing) };
        assert!(edit(&mut store, &root, Some(&one), give(&one)).is_err(), "it was not given to it");
        assert!(edit(&mut store, &root, None, give(&SessionId("w-other".into()))).is_err(), "no session of the team");
        assert_eq!(edit(&mut store, &root, Some(&root), give(&one)).unwrap().task.owner, Some(one.clone()));

        assert!(edit(&mut store, &root, Some(&two), now(1, TeamTaskStatus::Done)).is_err());
        edit(&mut store, &root, Some(&one), now(1, TeamTaskStatus::Review)).unwrap();
        let again = edit(&mut store, &root, None, now(1, TeamTaskStatus::Todo)).unwrap();
        assert_eq!((again.task.owner.clone(), ready(&again)), (None, vec![1]), "it is for anybody again");

        let added = edit(&mut store, &root, Some(&two), new("Clean up", &[])).unwrap().task;
        assert_eq!(added.added_by, Some(two.clone()));
        let taken = edit(&mut store, &root, Some(&two), now(added.id, TeamTaskStatus::Doing)).unwrap();
        assert_eq!(taken.task.owner, Some(two), "who starts a task does it");
    }

    #[test]
    fn a_change_that_goes_by_an_earlier_state_of_the_task_is_refused() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Offline mail", "Working");
        let seen = edit(&mut store, &root, None, new("Store drafts", &[])).unwrap().task.updated_ms;
        let take = || TeamTaskEdit { seen_ms: Some(seen), ..now(1, TeamTaskStatus::Doing) };
        let taken = edit(&mut store, &root, Some(&root), take()).unwrap();
        assert_eq!((taken.was, taken.task.status), (Some(TeamTaskStatus::Todo), TeamTaskStatus::Doing));
        assert!(taken.task.updated_ms > seen);
        assert!(edit(&mut store, &root, Some(&root), take()).unwrap_err().to_string().contains("changed meanwhile"));
    }

    #[test]
    fn tasks_that_would_wait_for_each_other_and_ones_without_a_title_are_refused() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Offline mail", "Working");
        for after in [&[][..], &[1], &[2]] {
            edit(&mut store, &root, None, new("Step", after)).unwrap();
        }
        let after =
            |id, after: &[u32]| TeamTaskEdit { task: Some(id), after: Some(after.to_vec()), ..TeamTaskEdit::default() };
        for bad in
            [after(1, &[3]), after(1, &[1]), after(1, &[9]), after(9, &[]), new("  ", &[]), TeamTaskEdit::default()]
        {
            assert!(edit(&mut store, &root, None, bad.clone()).is_err(), "{bad:?}");
        }
        assert!(edit(&mut store, &root, None, new(&"x".repeat(MAX_TASK_TITLE_CHARS + 1), &[])).is_err());
        assert_eq!(edit(&mut store, &root, None, after(3, &[1, 1])).unwrap().task.after, [1]);
    }

    #[test]
    fn reviewer_is_persisted_in_companion_table_and_clears_on_todo_or_doing() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Lead", "Working");
        let impl_s = open_test_session(&mut store, "Implementer", "Working");
        let rev_s = open_test_session(&mut store, "Reviewer", "Working");
        for member in [&impl_s, &rev_s] {
            store.team_mutate(TeamOp::RegisterLocal { root: &root, parent: &root, member }).unwrap();
        }
        edit(&mut store, &root, Some(&root), new("Ship workflow", &[])).unwrap();
        edit(
            &mut store,
            &root,
            Some(&root),
            TeamTaskEdit { owner: Some(impl_s.clone()), ..now(1, TeamTaskStatus::Doing) },
        )
        .unwrap();
        edit(&mut store, &root, Some(&impl_s), now(1, TeamTaskStatus::Review)).unwrap();

        // Unknown session cannot be assigned as reviewer.
        let bad_rev =
            TeamTaskEdit { task: Some(1), reviewer: Some(SessionId("w-stranger".into())), ..TeamTaskEdit::default() };
        assert!(edit(&mut store, &root, Some(&root), bad_rev).is_err());

        // Assigning reviewer keeps status == Review and preserves owner.
        let assigned = edit(
            &mut store,
            &root,
            Some(&root),
            TeamTaskEdit { task: Some(1), reviewer: Some(rev_s.clone()), ..TeamTaskEdit::default() },
        )
        .unwrap();
        assert_eq!(
            (assigned.task.status, assigned.task.owner.as_ref(), assigned.task.reviewer.as_ref()),
            (TeamTaskStatus::Review, Some(&impl_s), Some(&rev_s))
        );

        // Snapshot reloads reviewer via companion table join.
        let snap = |store: &Store| {
            let query = TeamQuery::Snapshot { session: &root, since_post: None, max_wakes: 24 };
            let TeamInfo::Snapshot(Some(snap)) = store.team_query(query).unwrap() else { panic!("expected team") };
            snap.tasks[0].clone()
        };
        assert_eq!(snap(&store).reviewer, Some(rev_s.clone()));

        // Reviewer cannot remove, rewrite title/details/owner/after, or reassign reviewer.
        let other_s = open_test_session(&mut store, "Other", "Working");
        store.team_mutate(TeamOp::RegisterLocal { root: &root, parent: &root, member: &other_s }).unwrap();
        for forbidden in [
            now(1, TeamTaskStatus::Removed),
            TeamTaskEdit { task: Some(1), title: Some("Hijacked".into()), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(1), details: Some("Altered".into()), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(1), owner: Some(rev_s.clone()), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(1), after: Some(vec![]), ..TeamTaskEdit::default() },
            TeamTaskEdit { task: Some(1), reviewer: Some(other_s.clone()), ..TeamTaskEdit::default() },
        ] {
            assert!(
                edit(&mut store, &root, Some(&rev_s), forbidden.clone()).is_err(),
                "reviewer must not be allowed to apply {forbidden:?}"
            );
        }

        // Reviewer can update status (e.g. return it to Doing, which clears reviewer automatically).
        let back_to_doing = edit(&mut store, &root, Some(&rev_s), now(1, TeamTaskStatus::Doing)).unwrap();
        assert_eq!(
            (back_to_doing.task.status, back_to_doing.task.owner.as_ref(), back_to_doing.task.reviewer.as_ref()),
            (TeamTaskStatus::Doing, Some(&impl_s), None)
        );
        assert_eq!(snap(&store).reviewer, None);

        // Assigning a non-empty reviewer in non-Review statuses (Todo, Doing, Done, Removed) is rejected!
        for bad_status in [TeamTaskStatus::Todo, TeamTaskStatus::Doing, TeamTaskStatus::Done, TeamTaskStatus::Removed] {
            let bad = edit(
                &mut store,
                &root,
                Some(&root),
                TeamTaskEdit { reviewer: Some(rev_s.clone()), ..now(1, bad_status) },
            );
            assert!(bad.is_err(), "setting reviewer on {bad_status:?} must fail");
        }
        // Creating a new Todo task with a reviewer is also rejected.
        let new_with_rev = edit(
            &mut store,
            &root,
            Some(&root),
            TeamTaskEdit { title: Some("Draft".into()), reviewer: Some(rev_s.clone()), ..TeamTaskEdit::default() },
        );
        assert!(new_with_rev.is_err());

        // Move back to Review, assign reviewer, then reviewer marks Done: historical reviewer stays
        // read-only on Done and reviewer can NO LONGER edit the completed task.
        edit(&mut store, &root, Some(&impl_s), now(1, TeamTaskStatus::Review)).unwrap();
        edit(
            &mut store,
            &root,
            Some(&root),
            TeamTaskEdit { task: Some(1), reviewer: Some(rev_s.clone()), ..TeamTaskEdit::default() },
        )
        .unwrap();
        let completed = edit(&mut store, &root, Some(&rev_s), now(1, TeamTaskStatus::Done)).unwrap();
        assert_eq!(
            (completed.task.status, completed.task.owner.as_ref(), completed.task.reviewer.as_ref()),
            (TeamTaskStatus::Done, Some(&impl_s), Some(&rev_s))
        );
        assert!(
            edit(&mut store, &root, Some(&rev_s), now(1, TeamTaskStatus::Doing)).is_err(),
            "historical reviewer must not edit task after Done"
        );
        assert!(
            edit(
                &mut store,
                &root,
                Some(&root),
                TeamTaskEdit { task: Some(1), reviewer: Some(other_s.clone()), ..TeamTaskEdit::default() }
            )
            .is_err(),
            "cannot assign a new reviewer while task is Done"
        );

        // Transitioning to Todo clears both owner and reviewer.
        let reset = edit(&mut store, &root, Some(&root), now(1, TeamTaskStatus::Todo)).unwrap();
        assert_eq!((reset.task.owner, reset.task.reviewer), (None, None));
        assert_eq!(snap(&store).reviewer, None);
    }

    #[test]
    fn reserving_review_task_atomically_rejects_active_reviewer_even_with_matching_seen_ms() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Lead", "Working");
        let impl_s = open_test_session(&mut store, "Implementer", "Working");
        let rev_s = open_test_session(&mut store, "Reviewer", "Working");
        for member in [&impl_s, &rev_s] {
            store.team_mutate(TeamOp::RegisterLocal { root: &root, parent: &root, member }).unwrap();
        }
        edit(&mut store, &root, Some(&root), new("Verify auth", &[])).unwrap();
        edit(
            &mut store,
            &root,
            Some(&root),
            TeamTaskEdit { owner: Some(impl_s.clone()), ..now(1, TeamTaskStatus::Doing) },
        )
        .unwrap();
        edit(&mut store, &root, Some(&impl_s), now(1, TeamTaskStatus::Review)).unwrap();
        let assigned = edit(
            &mut store,
            &root,
            Some(&root),
            TeamTaskEdit { task: Some(1), reviewer: Some(rev_s.clone()), ..TeamTaskEdit::default() },
        )
        .unwrap();
        let seen_ms = assigned.task.updated_ms;

        // While rev_s is Running (active), self-reservation with matching seen_ms is rejected atomically.
        let reserve = TeamTaskEdit {
            task: Some(1),
            reviewer: Some(root.clone()),
            seen_ms: Some(seen_ms),
            ..TeamTaskEdit::default()
        };
        let err = edit(&mut store, &root, Some(&root), reserve.clone()).unwrap_err().to_string();
        assert!(err.contains("is reviewing task 1 now"), "{err}");

        // Once rev_s settles (Done -> Waiting), the exact same reservation succeeds.
        store.settle(&rev_s, icebow_proto::SessionState::Done, "Finished round 1").unwrap();
        let reserved = edit(&mut store, &root, Some(&root), reserve).unwrap();
        assert_eq!(reserved.task.reviewer, Some(root));
    }

    #[test]
    fn reviewer_moving_unowned_task_to_doing_does_not_acquire_ownership() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Lead", "Working");
        let rev_s = open_test_session(&mut store, "Reviewer", "Working");
        store.team_mutate(TeamOp::RegisterLocal { root: &root, parent: &root, member: &rev_s }).unwrap();

        // Lead adds an unowned task, moves it directly to Review (owner = None), and assigns rev_s.
        edit(&mut store, &root, Some(&root), new("Unowned audit", &[])).unwrap();
        edit(
            &mut store,
            &root,
            Some(&root),
            TeamTaskEdit { reviewer: Some(rev_s.clone()), ..now(1, TeamTaskStatus::Review) },
        )
        .unwrap();

        // Reviewer sends it back to Doing: must NOT auto-assign owner = Some(rev_s)!
        let returned = edit(&mut store, &root, Some(&rev_s), now(1, TeamTaskStatus::Doing)).unwrap();
        assert_eq!(
            (returned.task.status, returned.task.owner, returned.task.reviewer),
            (TeamTaskStatus::Doing, None, None)
        );

        // Because rev_s did not become owner, it MUST NOT have full edit rights afterwards.
        assert!(
            edit(
                &mut store,
                &root,
                Some(&rev_s),
                TeamTaskEdit { task: Some(1), title: Some("Hijacked".into()), ..TeamTaskEdit::default() }
            )
            .is_err()
        );
        assert!(edit(&mut store, &root, Some(&rev_s), now(1, TeamTaskStatus::Done)).is_err());
    }
}
