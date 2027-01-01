//! Unified team state model: resolves the Lead session alongside child members and team tasks so
//! the docked Team roster, Wide sidebar, Tasks tab, Stage badge, and toolbars agree on whether the
//! team is live, waiting, failed, or genuinely done.

use icebow_proto::{
    Chosen, SessionId, SessionState, SessionSummary, TeamMember, TeamMemberState, TeamSnapshot, TeamTask,
    TeamTaskStatus, notice::has_background_tasks,
};
use nsh_core::prelude::SharedString;

use super::{PillTone, member_display_name, member_is_active, member_state_label};
use crate::{
    host::Host,
    i18n::{tr, tr_args, tr_args_string, tr_string},
    ui::TreeTone,
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct MemberCounts {
    pub working: usize,
    pub needs_you: usize,
    pub waiting: usize,
    pub stopped: usize,
    pub failed: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TasksTabActivity {
    Quiet,
    Running,
    NeedsYou,
}

pub(super) fn is_working(state: TeamMemberState) -> bool {
    matches!(state, TeamMemberState::Starting | TeamMemberState::Working)
}

pub(super) fn is_failed(state: TeamMemberState) -> bool {
    matches!(state, TeamMemberState::Failed | TeamMemberState::Unknown)
}

/// Display state of `member`: promotes an unsettled waiting turn to `Working` while finite
/// background jobs (commands, subagents) are still running, without affecting the daemon's
/// live-session limit or task handoff rules.
pub(super) fn effective_state(member: &TeamMember) -> TeamMemberState {
    if member.state == TeamMemberState::Waiting && has_background_tasks(&member.tasks) {
        TeamMemberState::Working
    } else {
        member.state
    }
}

pub(super) fn member_is_display_active(member: &TeamMember) -> bool {
    member_is_active(effective_state(member))
}

pub(super) fn count_members(members: &[TeamMember]) -> MemberCounts {
    let mut counts = MemberCounts::default();
    for member in members {
        match effective_state(member) {
            TeamMemberState::Starting | TeamMemberState::Working => counts.working += 1,
            TeamMemberState::NeedsYou => counts.needs_you += 1,
            TeamMemberState::Waiting => counts.waiting += 1,
            TeamMemberState::Stopped => counts.stopped += 1,
            TeamMemberState::Failed | TeamMemberState::Unknown => counts.failed += 1,
        }
    }
    counts
}

fn chosen_value(chosen: &[Chosen], key: &str) -> Option<String> {
    chosen.iter().find(|c| c.id.eq_ignore_ascii_case(key)).map(|c| c.value.clone()).filter(|v| !v.trim().is_empty())
}

/// Builds a [`TeamMember`] view of the team's Lead (`team.root`) from its live [`SessionSummary`].
/// Uses the same turn-state rules as child members (plus retry/gave-up state), without promoting
/// passive PR/CI offers to `NeedsYou`.
pub(super) fn lead_member_from_summary(lead: &SessionSummary, fallback_title: &str) -> TeamMember {
    let put_away = lead.settled || lead.archived;
    let turn_state = match lead.state {
        SessionState::Stopped if lead.retrying() && !put_away => SessionState::Running,
        SessionState::Stopped if lead.gave_up() => SessionState::Waiting,
        state => state,
    };
    let state = TeamMemberState::from_session(turn_state, lead.settled, lead.turns, &lead.says);
    let title = if lead.title.trim().is_empty() { fallback_title.to_owned() } else { lead.title.clone() };
    let request_title = lead.request.as_ref().map(|r| r.title.trim().to_owned()).filter(|s| !s.is_empty());
    let created_ms = if lead.created_ms > 0 { lead.created_ms } else { lead.since_ms };
    TeamMember {
        session: lead.id.clone(),
        parent: None,
        title,
        host: None,
        computer: String::new(),
        agent_id: String::new(),
        agent_name: lead.agent.clone(),
        model: chosen_value(&lead.chosen, "model"),
        effort: chosen_value(&lead.chosen, "thought_level")
            .or_else(|| chosen_value(&lead.chosen, "reasoning_effort"))
            .or_else(|| chosen_value(&lead.chosen, "effort")),
        branch: lead.worktree_branch.clone(),
        state,
        activity: lead.says.clone(),
        request_title,
        tasks: lead.tasks.clone(),
        created_ms,
        updated_ms: lead.updated_ms,
    }
}

/// Looks up the team's Lead session reactively on `root_host` without cloning the whole snapshot.
pub(super) fn lead_member_for(root_host: Host, root: &SessionId, fallback_title: &str) -> Option<TeamMember> {
    root_host.session(root).map(|lead| lead_member_from_summary(&lead, fallback_title))
}

/// Looks up the team's Lead session reactively on `root_host`.
pub(super) fn lead_member(root_host: Host, team: &TeamSnapshot) -> Option<TeamMember> {
    lead_member_for(root_host, &team.root, &team.title)
}

pub(super) fn task_status_name(status: TeamTaskStatus) -> SharedString {
    match status {
        TeamTaskStatus::Todo | TeamTaskStatus::Unknown => tr("app.sessions_team.task_todo"),
        TeamTaskStatus::Doing => tr("app.sessions_team.task_doing"),
        TeamTaskStatus::Review => tr("app.sessions_team.task_review"),
        TeamTaskStatus::Done => tr("common.done"),
        TeamTaskStatus::Removed => tr("common.remove"),
    }
}

/// How many of `tasks` are done.
pub(super) fn done_line_in(tasks: &[TeamTask]) -> SharedString {
    let done = tasks.iter().filter(|task| task.status == TeamTaskStatus::Done).count();
    tr_args("app.sessions_team.n_of_m_done", &[("done", &done), ("all", &tasks.len())])
}

/// How many of the team's tasks are done.
pub(super) fn done_line(team: &TeamSnapshot) -> SharedString {
    done_line_in(&team.tasks)
}

/// How many of `tasks` are not done yet.
pub(super) fn left_to_do_in(tasks: &[TeamTask]) -> usize {
    tasks.iter().filter(|task| task.status != TeamTaskStatus::Done).count()
}

/// How many of the team's tasks are not done yet.
pub(super) fn left_to_do(team: &TeamSnapshot) -> usize {
    left_to_do_in(&team.tasks)
}

/// Live display state of `task`'s owner, checking both child members and the Lead session.
pub(super) fn owner_state_from(
    task: &TeamTask,
    root: &SessionId,
    members: &[TeamMember],
    lead: Option<&TeamMember>,
) -> Option<TeamMemberState> {
    let owner = task.owner.as_ref()?;
    if let Some(member) = members.iter().find(|m| m.session == *owner) {
        return Some(effective_state(member));
    }
    if owner == root {
        return lead.map(effective_state);
    }
    None
}

/// Live display state of `task`'s owner in `team`.
pub(super) fn owner_state(task: &TeamTask, team: &TeamSnapshot, lead: Option<&TeamMember>) -> Option<TeamMemberState> {
    owner_state_from(task, &team.root, &team.members, lead)
}

/// Live display state of `task`'s reviewer, checking both child members and the Lead session.
pub(super) fn reviewer_state_from(
    task: &TeamTask,
    root: &SessionId,
    members: &[TeamMember],
    lead: Option<&TeamMember>,
) -> Option<TeamMemberState> {
    let reviewer = task.reviewer.as_ref()?;
    if let Some(member) = members.iter().find(|m| m.session == *reviewer) {
        return Some(effective_state(member));
    }
    if reviewer == root {
        return lead.map(effective_state);
    }
    None
}

/// Live display state of `task`'s reviewer in `team`.
pub(super) fn reviewer_state(
    task: &TeamTask,
    team: &TeamSnapshot,
    lead: Option<&TeamMember>,
) -> Option<TeamMemberState> {
    reviewer_state_from(task, &team.root, &team.members, lead)
}

/// Whether `session` owns any unfinished team task (`Todo`, `Doing`, or `Review`).
pub(super) fn has_open_owned_task_in(session: &SessionId, tasks: &[TeamTask]) -> bool {
    tasks.iter().any(|task| {
        !matches!(task.status, TeamTaskStatus::Done | TeamTaskStatus::Removed) && task.owner.as_ref() == Some(session)
    })
}

/// Whether `session` owns an in-progress `Doing` task (which becomes abandoned if the session stops).
fn has_doing_owned_task_in(session: &SessionId, tasks: &[TeamTask]) -> bool {
    tasks.iter().any(|task| task.status == TeamTaskStatus::Doing && task.owner.as_ref() == Some(session))
}

/// The most relevant task owned by `session` to surface as an inline `#N Status` chip on its row:
/// prefers `Doing`, then `Review`, then `Todo`, then its most recently updated `Done` task.
pub(super) fn primary_task_for<'a>(session: &SessionId, tasks: &'a [TeamTask]) -> Option<&'a TeamTask> {
    let mut best_open: Option<(u8, u32, &'a TeamTask)> = None;
    let mut best_done: Option<(u64, u32, &'a TeamTask)> = None;
    for task in tasks {
        if task.owner.as_ref() != Some(session) || task.status == TeamTaskStatus::Removed {
            continue;
        }
        if task.status == TeamTaskStatus::Done {
            let key = (task.updated_ms, task.id);
            if best_done.is_none_or(|(ms, id, _)| key > (ms, id)) {
                best_done = Some((task.updated_ms, task.id, task));
            }
        } else {
            let rank = match task.status {
                TeamTaskStatus::Doing => 0,
                TeamTaskStatus::Review => 1,
                TeamTaskStatus::Todo | TeamTaskStatus::Unknown => 2,
                TeamTaskStatus::Done | TeamTaskStatus::Removed => continue,
            };
            let key = (rank, task.id);
            if best_open.is_none_or(|(r, id, _)| key < (r, id)) {
                best_open = Some((rank, task.id, task));
            }
        }
    }
    best_open.map(|(_, _, t)| t).or_else(|| best_done.map(|(_, _, t)| t))
}

/// Short `#N Status` label for `session`'s primary owned task, plus its semantic pill tone.
pub(super) fn primary_task_badge(
    session: &SessionId,
    tasks: &[TeamTask],
    owner_state: TeamMemberState,
) -> Option<(String, PillTone)> {
    let task = primary_task_for(session, tasks)?;
    let tone = match task.status {
        TeamTaskStatus::Doing if member_is_active(owner_state) => PillTone::Live,
        TeamTaskStatus::Doing if matches!(owner_state, TeamMemberState::Stopped | TeamMemberState::Failed) => {
            PillTone::Danger
        }
        TeamTaskStatus::Review => PillTone::Review,
        TeamTaskStatus::Done => PillTone::Done,
        _ => PillTone::Neutral,
    };
    Some((format!("#{} {}", task.id, task_status_name(task.status)), tone))
}

/// Short `#N Status` label for `session`'s primary owned task, plus whether it is actively running.
pub(super) fn primary_task_tag(session: &SessionId, tasks: &[TeamTask], active_owner: bool) -> Option<(String, bool)> {
    let task = primary_task_for(session, tasks)?;
    let live = task.status == TeamTaskStatus::Doing && active_owner;
    Some((format!("#{} {}", task.id, task_status_name(task.status)), live))
}

/// Screen-reader label for a Lead or child member row, including its Lead role, primary task tag,
/// live display state, and whether it is currently open (`Viewing`) or pressable (`inspect`).
pub(super) fn spoken_member_label(
    member: &TeamMember,
    tasks: &[TeamTask],
    is_lead: bool,
    viewing_here: bool,
    inspect_action: bool,
) -> SharedString {
    let state = effective_state(member);
    let mut subject = member_display_name(member);
    if is_lead {
        subject.push_str(", ");
        subject.push_str(&tr_string("app.sessions_team.lead"));
    }
    if let Some((tag, _)) = primary_task_tag(&member.session, tasks, member_is_active(state)) {
        subject.push_str(", ");
        subject.push_str(&tag);
    }
    let state_word = member_state_label(state);
    if viewing_here {
        SharedString::from(format!("{subject}, {state_word}, {}", tr_string("app.sessions_team.viewing")))
    } else if inspect_action {
        SharedString::from(tr_args_string(
            "app.sessions_team.m_title_state_inspect_session",
            &[("m_title", &subject), ("state", &state_word)],
        ))
    } else {
        SharedString::from(format!("{subject}, {state_word}"))
    }
}

/// The highest-priority unfinished task in `tasks` (`Doing`, then `Review`, then ready `Todo`,
/// then any waiting `Todo`), shown in the Team card's footer link to Tasks.
pub(super) fn next_open_task_in(tasks: &[TeamTask]) -> Option<&TeamTask> {
    tasks.iter().filter(|task| !matches!(task.status, TeamTaskStatus::Done | TeamTaskStatus::Removed)).min_by_key(
        |task| {
            let rank = match task.status {
                TeamTaskStatus::Doing => 0,
                TeamTaskStatus::Review => 1,
                TeamTaskStatus::Todo | TeamTaskStatus::Unknown if task.is_ready(tasks) => 2,
                TeamTaskStatus::Todo | TeamTaskStatus::Unknown => 3,
                TeamTaskStatus::Done | TeamTaskStatus::Removed => 4,
            };
            (rank, task.id)
        },
    )
}

/// Whether any task is actively being worked on or blocked on user approval.
pub(super) fn tasks_tab_activity_from(
    root: &SessionId,
    members: &[TeamMember],
    tasks: &[TeamTask],
    lead: Option<&TeamMember>,
) -> TasksTabActivity {
    let mut running = false;
    for task in tasks {
        if !matches!(task.status, TeamTaskStatus::Doing | TeamTaskStatus::Review) {
            continue;
        }
        match owner_state_from(task, root, members, lead) {
            Some(TeamMemberState::NeedsYou) => return TasksTabActivity::NeedsYou,
            Some(state) if task.status == TeamTaskStatus::Doing && is_working(state) => running = true,
            _ => {}
        }
        if task.status == TeamTaskStatus::Review {
            match reviewer_state_from(task, root, members, lead) {
                Some(TeamMemberState::NeedsYou) => return TasksTabActivity::NeedsYou,
                Some(state) if is_working(state) => running = true,
                _ => {}
            }
        }
    }
    if running { TasksTabActivity::Running } else { TasksTabActivity::Quiet }
}

pub(super) fn tasks_tab_activity(team: &TeamSnapshot, lead: Option<&TeamMember>) -> TasksTabActivity {
    tasks_tab_activity_from(&team.root, &team.members, &team.tasks, lead)
}

pub(super) fn team_any_active_from(members: &[TeamMember], lead: Option<&TeamMember>) -> bool {
    lead.is_some_and(member_is_display_active) || members.iter().any(member_is_display_active)
}

pub(super) fn team_any_working_from(members: &[TeamMember], lead: Option<&TeamMember>) -> bool {
    lead.is_some_and(|l| is_working(effective_state(l))) || members.iter().any(|m| is_working(effective_state(m)))
}

pub(super) fn team_any_working(team: &TeamSnapshot, lead: Option<&TeamMember>) -> bool {
    team_any_working_from(&team.members, lead)
}

pub(super) fn team_any_needs_you_from(members: &[TeamMember], lead: Option<&TeamMember>) -> bool {
    lead.is_some_and(|l| effective_state(l) == TeamMemberState::NeedsYou)
        || members.iter().any(|m| effective_state(m) == TeamMemberState::NeedsYou)
}

pub(super) fn team_any_needs_you(team: &TeamSnapshot, lead: Option<&TeamMember>) -> bool {
    team_any_needs_you_from(&team.members, lead)
}

/// Visual tone for one member row (Lead or child):
/// - Resting members that finished their turns without an open owned task show a muted check (`QuietDone`).
/// - Resting or stopped members that still own an open task never show a green check: a stopped owner
///   of a `Doing` task shows red `Failed` (matching Tasks' "Owner stopped"), and other open tasks show
///   a quiet `Idle` dot.
/// - The Lead shows green `Done` once every team task is complete.
pub(super) fn member_row_tone_from(member: &TeamMember, tasks: &[TeamTask], is_lead: bool) -> TreeTone {
    match effective_state(member) {
        TeamMemberState::Starting | TeamMemberState::Working => TreeTone::Running,
        TeamMemberState::NeedsYou => TreeTone::Attention,
        TeamMemberState::Failed | TeamMemberState::Unknown => TreeTone::Failed,
        TeamMemberState::Stopped => {
            if has_doing_owned_task_in(&member.session, tasks) {
                TreeTone::Failed
            } else if has_open_owned_task_in(&member.session, tasks) {
                TreeTone::Idle
            } else {
                TreeTone::Done
            }
        }
        TeamMemberState::Waiting => {
            if is_lead && !tasks.is_empty() && left_to_do_in(tasks) == 0 {
                TreeTone::Done
            } else if has_open_owned_task_in(&member.session, tasks) {
                TreeTone::Idle
            } else {
                TreeTone::QuietDone
            }
        }
    }
}

pub(super) fn member_row_tone(member: &TeamMember, team: &TeamSnapshot, is_lead: bool) -> TreeTone {
    member_row_tone_from(member, &team.tasks, is_lead)
}

/// Header tone of the Team card. Never reports green `Done` while the Lead works, any member
/// works, any member failed, or unfinished team tasks remain.
pub(super) fn team_header_tone_from(members: &[TeamMember], tasks: &[TeamTask], lead: Option<&TeamMember>) -> TreeTone {
    let counts = count_members(members);
    let lead_failed = lead.is_some_and(|l| is_failed(effective_state(l)));
    if team_any_working_from(members, lead) {
        TreeTone::Running
    } else if team_any_needs_you_from(members, lead) {
        TreeTone::Attention
    } else if counts.failed > 0 || lead_failed {
        TreeTone::Failed
    } else if !tasks.is_empty() {
        if left_to_do_in(tasks) == 0 { TreeTone::Done } else { TreeTone::Idle }
    } else if !members.is_empty() && counts.stopped == members.len() {
        TreeTone::Done
    } else {
        TreeTone::Idle
    }
}

pub(super) fn tasks_left_label(left: usize) -> String {
    if left == 1 {
        tr_string("app.sessions_team.one_task_left")
    } else {
        tr_args_string("app.sessions_team.n_tasks_left", &[("n", &left)])
    }
}

pub(super) fn tasks_open_label(open: usize) -> SharedString {
    if open == 1 {
        tr("app.sessions_team.one_task_open")
    } else {
        SharedString::from(tr_args_string("app.sessions_team.n_tasks_open", &[("n", &open)]))
    }
}

/// Compact summary of the whole team (Lead, child members, failures, and tasks) shown in the Team
/// card header, wide header, and toolbar tooltip.
pub(super) fn team_summary_line_from(
    members: &[TeamMember],
    tasks: &[TeamTask],
    lead: Option<&TeamMember>,
) -> SharedString {
    let counts = count_members(members);
    let lead_state = lead.map(effective_state);
    let lead_working = lead_state.is_some_and(is_working);
    let lead_needs_you = lead_state == Some(TeamMemberState::NeedsYou);
    let lead_failed = lead_state.is_some_and(is_failed);
    let has_tasks = !tasks.is_empty();
    let left = left_to_do_in(tasks);

    let mut parts = Vec::new();
    if counts.working > 0 {
        let total = counts.working + usize::from(lead_working);
        parts.push(tr_args_string("app.sessions_team.n_working", &[("n", &total)]));
    } else if lead_working {
        parts.push(tr_string("app.sessions_team.lead_working"));
    }

    if counts.needs_you > 0 {
        let total = counts.needs_you + usize::from(lead_needs_you);
        parts.push(tr_args_string("app.sessions_team.n_needs_you", &[("n", &total)]));
    } else if lead_needs_you {
        parts.push(tr_string("app.sessions_team.lead_needs_you"));
    }

    if counts.failed > 0 {
        let total = counts.failed + usize::from(lead_failed);
        parts.push(tr_args_string("app.sessions_team.n_failed", &[("n", &total)]));
    } else if lead_failed {
        parts.push(tr_string("app.sessions_team.lead_failed"));
    }

    if has_tasks {
        if !parts.is_empty() {
            parts.push(done_line_in(tasks).to_string());
        } else if left == 0 {
            parts.push(tr_string("app.sessions_team.all_tasks_done"));
        } else if members.is_empty() {
            parts.push(done_line_in(tasks).to_string());
        } else {
            if counts.waiting > 0 {
                parts.push(tr_args_string("app.sessions_team.n_waiting", &[("n", &counts.waiting)]));
            } else if counts.stopped > 0 {
                parts.push(tr_args_string("app.sessions_team.n_stopped", &[("n", &counts.stopped)]));
            }
            parts.push(tasks_left_label(left));
        }
    } else if parts.is_empty() {
        if members.is_empty() {
            return tr("app.sessions_team.no_members_yet");
        }
        if counts.waiting > 0 {
            parts.push(tr_args_string("app.sessions_team.n_waiting", &[("n", &counts.waiting)]));
        } else if counts.stopped > 0 {
            parts.push(tr_args_string("app.sessions_team.n_stopped", &[("n", &counts.stopped)]));
        }
    }

    SharedString::from(parts.join(" \u{00b7} "))
}

pub(super) fn team_summary_line(team: &TeamSnapshot, lead: Option<&TeamMember>) -> SharedString {
    team_summary_line_from(&team.members, &team.tasks, lead)
}

/// Memoizable `(earliest_ms, max_updated_ms)` bounds for the team's elapsed timer, anchored to
/// when the first child started (falling back to Lead when no children exist yet).
pub(super) fn team_elapsed_bounds(members: &[TeamMember], lead: Option<&TeamMember>) -> Option<(u64, Option<u64>)> {
    let earliest = members
        .iter()
        .filter(|m| m.created_ms > 0)
        .map(|m| m.created_ms)
        .min()
        .or_else(|| lead.filter(|l| l.created_ms > 0).map(|l| l.created_ms))?;
    let max_updated =
        members.iter().chain(lead.iter().copied()).filter(|m| m.updated_ms >= earliest).map(|m| m.updated_ms).max();
    Some((earliest, max_updated))
}

/// Computes elapsed duration from pre-memoized [`team_elapsed_bounds`] without cloning the team.
pub(super) fn team_elapsed_from_bounds(bounds: Option<(u64, Option<u64>)>, active: bool, now_ms: u64) -> Option<u64> {
    let (earliest, max_updated) = bounds?;
    let end = if active { max_updated.map_or(now_ms, |u| now_ms.max(u)) } else { max_updated? };
    Some(end.saturating_sub(earliest))
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Ci, CiState, SessionState, Task, TaskState};

    use super::{super::tests::sample_snapshot, *};
    use crate::screens::sessions::inbox::gone;

    fn task(id: u32, status: TeamTaskStatus, owner: Option<&str>) -> TeamTask {
        TeamTask {
            id,
            title: format!("Task {id}"),
            status,
            owner: owner.map(|o| SessionId(o.into())),
            ..TeamTask::default()
        }
    }

    fn lead(state: SessionState, says: &str) -> SessionSummary {
        SessionSummary {
            state,
            settled: false,
            turns: 3,
            says: says.into(),
            created_ms: 50,
            updated_ms: 1_200,
            ..gone(&SessionId("w-root".into()))
        }
    }

    fn running_bg_task(kind: &str) -> Task {
        Task {
            id: "bg1".into(),
            name: "cargo clippy".into(),
            kind: kind.into(),
            state: TaskState::Running,
            says: String::new(),
            since_ms: 0,
            ended_ms: 0,
            can_stop: true,
        }
    }

    #[test]
    fn header_never_turns_green_while_lead_works_or_tasks_remain() {
        let mut team = sample_snapshot();
        for member in &mut team.members {
            member.state = TeamMemberState::Waiting;
            member.tasks.clear();
        }
        team.tasks = vec![
            task(1, TeamTaskStatus::Done, Some("w-fe")),
            task(2, TeamTaskStatus::Done, Some("w-gpu")),
            task(3, TeamTaskStatus::Doing, Some("w-root")),
        ];

        // Scenario 1: Lead working on task #3 while all child members wait.
        let running_lead = lead_member_from_summary(&lead(SessionState::Running, "cargo test"), &team.title);
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, Some(&running_lead)), TreeTone::Running);
        assert_eq!(team_summary_line(&team, Some(&running_lead)).as_str(), "Lead working \u{00b7} 2 of 3 done");
        assert_eq!(tasks_tab_activity(&team, Some(&running_lead)), TasksTabActivity::Running);
        assert_eq!(member_row_tone(&team.members[0], &team, false), TreeTone::QuietDone);
        assert_eq!(member_row_tone(&running_lead, &team, true), TreeTone::Running);

        // Scenario 2: Lead idle, 1 task still open -> calm Idle, NOT green Done.
        let idle_lead = lead_member_from_summary(&lead(SessionState::Done, "Waiting"), &team.title);
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, Some(&idle_lead)), TreeTone::Idle);
        assert_eq!(team_summary_line(&team, Some(&idle_lead)).as_str(), "2 waiting \u{00b7} 1 task left");
        assert_eq!(tasks_tab_activity(&team, Some(&idle_lead)), TasksTabActivity::Quiet);
        assert_eq!(member_row_tone(&idle_lead, &team, true), TreeTone::Idle);

        // Scenario 4: All tasks done and nobody working -> green Done!
        team.tasks[2].status = TeamTaskStatus::Done;
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, Some(&idle_lead)), TreeTone::Done);
        assert_eq!(team_summary_line(&team, Some(&idle_lead)).as_str(), "All tasks done");
        assert_eq!(member_row_tone(&idle_lead, &team, true), TreeTone::Done);
    }

    #[test]
    fn background_jobs_keep_lead_and_child_live_in_display_without_daemon_state_change() {
        let mut team = sample_snapshot();
        for member in &mut team.members {
            member.state = TeamMemberState::Waiting;
            member.tasks.clear();
        }
        team.tasks = vec![task(1, TeamTaskStatus::Doing, Some("w-root"))];
        let mut summary = lead(SessionState::Done, "Checks running");
        summary.tasks.push(running_bg_task("command"));
        let bg_lead = lead_member_from_summary(&summary, &team.title);
        assert_eq!(bg_lead.state, TeamMemberState::Waiting);
        assert_eq!(effective_state(&bg_lead), TeamMemberState::Working);
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, Some(&bg_lead)), TreeTone::Running);
        assert_eq!(tasks_tab_activity(&team, Some(&bg_lead)), TasksTabActivity::Running);

        // Daemon/monitor watches do not promote a resting member to Working.
        team.members[0].tasks.push(running_bg_task("daemon"));
        assert_eq!(effective_state(&team.members[0]), TeamMemberState::Waiting);
        // Finite command tasks do promote a resting child member to Working for display.
        team.members[0].tasks = vec![running_bg_task("command")];
        assert_eq!(effective_state(&team.members[0]), TeamMemberState::Working);
    }

    #[test]
    fn stopped_owner_of_open_task_never_gets_green_check() {
        let mut team = sample_snapshot();
        team.members[0].state = TeamMemberState::Stopped;
        team.members[1].state = TeamMemberState::Stopped;
        team.tasks = vec![
            task(1, TeamTaskStatus::Doing, Some("w-fe")),
            task(2, TeamTaskStatus::Review, Some("w-gpu")),
            task(3, TeamTaskStatus::Done, Some("w-root")),
        ];
        assert_eq!(member_row_tone(&team.members[0], &team, false), TreeTone::Failed);
        assert_eq!(member_row_tone(&team.members[1], &team, false), TreeTone::Idle);
        let stopped_lead = lead_member_from_summary(&lead(SessionState::Stopped, "Stopped by you."), &team.title);
        assert_eq!(member_row_tone(&stopped_lead, &team, true), TreeTone::Done);
    }

    #[test]
    fn failures_are_named_in_summary_and_never_say_all_tasks_done() {
        let mut team = sample_snapshot();
        for member in &mut team.members {
            member.tasks.clear();
        }
        team.members[0].state = TeamMemberState::Failed;
        team.members[1].state = TeamMemberState::Waiting;
        team.tasks = vec![task(1, TeamTaskStatus::Done, Some("w-fe")), task(2, TeamTaskStatus::Done, Some("w-gpu"))];
        let idle_lead = lead_member_from_summary(&lead(SessionState::Done, "Finished"), &team.title);
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, Some(&idle_lead)), TreeTone::Failed);
        assert_eq!(team_summary_line(&team, Some(&idle_lead)).as_str(), "1 failed \u{00b7} 2 of 2 done");

        // Lead failed while children wait and a task remains.
        team.members[0].state = TeamMemberState::Waiting;
        team.tasks[1].status = TeamTaskStatus::Doing;
        let failed_lead = lead_member_from_summary(&lead(SessionState::Stopped, "Error: agent crashed"), &team.title);
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, Some(&failed_lead)), TreeTone::Failed);
        assert_eq!(team_summary_line(&team, Some(&failed_lead)).as_str(), "Lead failed \u{00b7} 1 of 2 done");
    }

    #[test]
    fn passive_pr_offer_on_lead_does_not_block_all_tasks_done() {
        let mut team = sample_snapshot();
        for member in &mut team.members {
            member.state = TeamMemberState::Waiting;
            member.tasks.clear();
        }
        team.tasks = vec![task(1, TeamTaskStatus::Done, Some("w-fe"))];
        let mut summary = lead(SessionState::Done, "Ready for PR");
        summary.ci = Some(Ci {
            state: CiState::PrOffered,
            branch: "main".into(),
            commit: "abc1234".into(),
            failed: Vec::new(),
            url: String::new(),
            since_ms: 0,
            pr: None,
        });
        let offered_lead = lead_member_from_summary(&summary, &team.title);
        assert_eq!(effective_state(&offered_lead), TeamMemberState::Waiting);
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, Some(&offered_lead)), TreeTone::Done);
        assert_eq!(team_summary_line(&team, Some(&offered_lead)).as_str(), "All tasks done");
    }

    #[test]
    fn spoken_member_label_names_lead_and_task_tag() {
        let team = sample_snapshot();
        let tasks = vec![task(4, TeamTaskStatus::Doing, Some("w-root"))];
        let running_lead = lead_member_from_summary(&lead(SessionState::Running, "cargo test"), &team.title);
        assert_eq!(
            spoken_member_label(&running_lead, &tasks, true, false, true).as_str(),
            "Ship Team & Board, Lead, #4 Doing, Working, inspect session"
        );
        assert_eq!(
            spoken_member_label(&running_lead, &tasks, true, true, false).as_str(),
            "Ship Team & Board, Lead, #4 Doing, Working, Viewing"
        );
    }

    #[test]
    fn primary_task_prefers_open_over_done_and_latest_done() {
        let mut d1 = task(1, TeamTaskStatus::Done, Some("w-fe"));
        d1.updated_ms = 10;
        let mut d2 = task(2, TeamTaskStatus::Done, Some("w-fe"));
        d2.updated_ms = 20;
        let tasks = vec![d1, d2];
        assert_eq!(primary_task_for(&SessionId("w-fe".into()), &tasks).map(|t| t.id), Some(2));

        let mut with_open = tasks;
        with_open.push(task(3, TeamTaskStatus::Review, Some("w-fe")));
        assert_eq!(primary_task_for(&SessionId("w-fe".into()), &with_open).map(|t| t.id), Some(3));
        with_open.push(task(4, TeamTaskStatus::Doing, Some("w-fe")));
        assert_eq!(primary_task_for(&SessionId("w-fe".into()), &with_open).map(|t| t.id), Some(4));
    }

    #[test]
    fn team_without_tasks_preserves_counts_and_is_idle_while_waiting() {
        let mut team = sample_snapshot();
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, None), TreeTone::Running);
        assert_eq!(team_summary_line(&team, None).as_str(), "1 working \u{00b7} 1 needs you");

        for member in &mut team.members {
            member.state = TeamMemberState::Waiting;
            member.tasks.clear();
        }
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, None), TreeTone::Idle);
        assert_eq!(team_summary_line(&team, None).as_str(), "2 waiting");

        for member in &mut team.members {
            member.state = TeamMemberState::Stopped;
        }
        assert_eq!(team_header_tone_from(&team.members, &team.tasks, None), TreeTone::Done);
        assert_eq!(team_summary_line(&team, None).as_str(), "2 stopped");
    }

    #[test]
    fn tasks_tab_activity_surfaces_in_review_reviewer_needs_you_and_working() {
        let mut team = sample_snapshot();
        for member in &mut team.members {
            member.state = TeamMemberState::Waiting;
            member.tasks.clear();
        }
        let mut review_task = task(1, TeamTaskStatus::Review, Some("w-fe"));
        review_task.reviewer = Some(SessionId("w-gpu".into()));
        team.tasks = vec![review_task];
        let waiting_lead = lead_member_from_summary(&lead(SessionState::Done, "Waiting"), &team.title);

        // Waiting owner + waiting reviewer -> Quiet.
        assert_eq!(tasks_tab_activity(&team, Some(&waiting_lead)), TasksTabActivity::Quiet);

        // Waiting owner + working reviewer -> Running.
        team.members[1].state = TeamMemberState::Working;
        assert_eq!(tasks_tab_activity(&team, Some(&waiting_lead)), TasksTabActivity::Running);

        // Waiting owner + NeedsYou reviewer -> NeedsYou (lights up Tasks tab for approval!).
        team.members[1].state = TeamMemberState::NeedsYou;
        assert_eq!(tasks_tab_activity(&team, Some(&waiting_lead)), TasksTabActivity::NeedsYou);

        // Done task with NeedsYou former reviewer does NOT re-trigger Tasks tab attention.
        team.tasks[0].status = TeamTaskStatus::Done;
        assert_eq!(tasks_tab_activity(&team, Some(&waiting_lead)), TasksTabActivity::Quiet);
    }
}
