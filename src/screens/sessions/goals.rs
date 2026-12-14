//! Goals workspace (main-pane Board & Detail), unified inbox classification, session context bar,
//! toolbar trigger, and composer goal pills.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use alton_proto::{Call, CiState, Goal, GoalEdit, Project, ProjectId, SessionId, SessionState, SessionSummary};
use nsh_base::theme;
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    keybindings::{NavMode, NavZone},
    timeline::{brief, shown_state},
    ui::{
        BarTitle, GoalBoardCardItem, GoalCiTone, GoalLeadState, GoalSessionItem, GoalSessionTone, GoalTone, Icon, Ink,
        NavFocusable, Size, Type, Variant, button, goal_board_card, goal_board_empty, goal_board_header,
        goal_board_section, goal_board_shell, goal_card, goal_complete_confirm_dialog, goal_completed_action,
        goal_composer_draft_pill, goal_composer_linked_pill, goal_detail_header, goal_divider, goal_identity,
        goal_lead_action, goal_linked_session_row, goal_project_option_row, goal_project_search,
        goal_session_context_bar, goal_sessions_header, ink, label, quiet_kept_field, sidebar_icon_button,
    },
};

#[derive(Clone, Copy)]
pub(super) struct Composer {
    pub field: crate::ui::LineField,
    pub composing: Signal<bool>,
    pub rex: super::rex::Open,
    pub goals: Open,
}

/// Which main-pane Goals view is currently open, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ActiveGoalView {
    Board { creating: bool },
    Detail { host_key: SharedString, goal_id: i64 },
}

/// Reactive handle controlling the main-pane Goals workspace and completion confirmation dialog.
#[derive(Clone, Copy)]
pub(crate) struct Open {
    active: Signal<Option<ActiveGoalView>>,
    confirming_complete: Signal<Option<(SharedString, ProjectId, i64)>>,
}

impl Open {
    pub(crate) fn new() -> Self {
        Self { active: signal(None), confirming_complete: signal(None) }
    }

    pub(crate) fn active(self) -> Option<ActiveGoalView> {
        self.active.get()
    }

    pub(crate) fn is_active(self) -> bool {
        self.active.with(Option::is_some)
    }

    pub(crate) fn is_confirming(self) -> bool {
        self.confirming_complete.with(Option::is_some)
    }

    pub(crate) fn request_complete(self, host_key: SharedString, project_id: ProjectId, goal_id: i64) {
        self.confirming_complete.set(Some((host_key, project_id, goal_id)));
    }

    pub(crate) fn clear_confirm(self) {
        if self.confirming_complete.with_untracked(Option::is_some) {
            self.confirming_complete.set(None);
        }
    }

    pub(crate) fn is_detail(self, host_key: &str, goal_id: i64) -> bool {
        self.active.with(|v| matches!(v, Some(ActiveGoalView::Detail { host_key: k, goal_id: id }) if k.as_ref() == host_key && *id == goal_id))
    }

    pub(crate) fn open_board(self, desk: Desk, rex: super::rex::Open) {
        batch(|| {
            desk.set_glancing(false);
            rex.close();
            self.active.set(Some(ActiveGoalView::Board { creating: false }));
        });
    }

    pub(crate) fn toggle_board(self, desk: Desk, rex: super::rex::Open) {
        if untracked(|| self.is_active()) {
            self.close();
        } else {
            self.open_board(desk, rex);
        }
    }

    pub(crate) fn open_goal(self, desk: Desk, rex: super::rex::Open, host_key: SharedString, goal_id: i64) {
        batch(|| {
            desk.set_glancing(false);
            rex.close();
            self.active.set(Some(ActiveGoalView::Detail { host_key, goal_id }));
        });
    }

    pub(crate) fn show_board_direct(self, creating: bool) {
        self.active.set(Some(ActiveGoalView::Board { creating }));
    }

    pub(crate) fn show_detail_direct(self, host_key: SharedString, goal_id: i64) {
        self.active.set(Some(ActiveGoalView::Detail { host_key, goal_id }));
    }

    pub(crate) fn back_or_close(self) {
        let next = match untracked(|| self.active.get()) {
            Some(ActiveGoalView::Detail { .. }) => Some(ActiveGoalView::Board { creating: false }),
            _ => None,
        };
        self.active.set(next);
    }

    pub(crate) fn close(self) {
        if self.active.with_untracked(Option::is_some) {
            self.active.set(None);
        }
    }

    pub(crate) fn desktop_bar_title(self, desk: Desk) -> Option<BarTitle> {
        match self.active()? {
            ActiveGoalView::Board { .. } => Some(BarTitle::plain("Goals")),
            ActiveGoalView::Detail { host_key, goal_id } => {
                for (host, p) in desk.projects() {
                    if host.key() == host_key
                        && let Some(g) = p.goals.iter().find(|g| g.id == goal_id)
                    {
                        return Some(BarTitle::in_project(p.name, g.title.clone()));
                    }
                }
                Some(BarTitle::plain("Goals"))
            }
        }
    }

    pub(crate) fn page_title(self, desk: Desk) -> SharedString {
        match self.active() {
            Some(ActiveGoalView::Detail { host_key, goal_id }) => {
                for (host, p) in desk.projects() {
                    if host.key() == host_key
                        && let Some(g) = p.goals.iter().find(|g| g.id == goal_id)
                    {
                        return SharedString::from(g.title.clone());
                    }
                }
                "Goals".into()
            }
            _ => "Goals".into(),
        }
    }

    pub(crate) fn page_key(self) -> Option<String> {
        match self.active()? {
            ActiveGoalView::Board { .. } => Some("goals-board".to_owned()),
            ActiveGoalView::Detail { host_key, goal_id } => Some(format!("goal-detail-{host_key}-{goal_id}")),
        }
    }
}

/// Which sidebar lifecycle bucket a Goal belongs to in the unified inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GoalBucket {
    NeedsYou,
    Working,
    Done,
    Idle,
    Settled,
}

/// One member session claimed by a Goal for nested display in the sidebar.
#[derive(Clone, PartialEq)]
pub(super) struct GoalMember {
    pub session: SessionSummary,
    pub coordinator: bool,
}

/// A Goal resolved with its host, project, bucket, and claimed member sessions for the inbox.
#[derive(Clone, PartialEq)]
pub(super) struct ListedGoal {
    pub host: Host,
    pub project_id: ProjectId,
    pub project_name: SharedString,
    pub project_display: SharedString,
    pub goal: Goal,
    pub bucket: GoalBucket,
    pub members: Vec<GoalMember>,
}

impl ListedGoal {
    pub(super) fn key(&self) -> (PathBuf, i64) {
        (self.host.place().home().clone(), self.goal.id)
    }

    pub(super) fn row_key(&self) -> SharedString {
        if !self.host.elsewhere() {
            SharedString::from(format!("goal-{}", self.goal.id))
        } else {
            SharedString::from(format!("goal-{}-{}", self.host.key(), self.goal.id))
        }
    }

    /// Sort key for ordering within a bucket (newest activity first).
    pub(super) fn sort_ms(&self) -> u64 {
        self.members
            .iter()
            .map(|m| m.session.updated_ms.max(m.session.since_ms).max(m.session.created_ms))
            .max()
            .unwrap_or(0)
    }
}

/// Pure bucket classification for a Goal given its non-archived claimed member sessions.
pub(super) fn classify_goal_bucket(goal: &Goal, members: &[&SessionSummary]) -> GoalBucket {
    if goal.completed {
        return GoalBucket::Settled;
    }
    if members.iter().any(|s| shown_state(s) == SessionState::Waiting) {
        return GoalBucket::NeedsYou;
    }
    if members.iter().any(|s| shown_state(s) == SessionState::Running) {
        return GoalBucket::Working;
    }
    if members.iter().any(|s| !s.settled) {
        return GoalBucket::Done;
    }
    GoalBucket::Idle
}

/// Pure ownership resolver: decides which sessions are claimed (nested) by which goal on a host.
///
/// Open goals claim all their non-archived sessions (using `pick_session_goal` semantics so every
/// session is claimed by at most one goal). Completed goals only claim sessions that are already
/// settled, so a still-active session linked to a completed goal is never hidden under Settled.
pub(super) fn claim_sessions_for_host(
    projects: &[Project],
    sessions: &[SessionSummary],
) -> (HashSet<SessionId>, HashMap<i64, Vec<GoalMember>>) {
    let mut claimed: HashSet<SessionId> = HashSet::new();
    let mut by_goal: HashMap<i64, Vec<GoalMember>> = HashMap::new();

    for session in sessions {
        if session.archived || session.role.is_some() {
            continue;
        }
        // Pick best matching goal: open > completed, coordinator > linked.
        let mut best: Option<((bool, bool), &Goal)> = None;
        for project in projects {
            for goal in &project.goals {
                let lead = goal.coordinator.as_ref() == Some(&session.id);
                if !lead && !goal.sessions.contains(&session.id) {
                    continue;
                }
                let rank = (!goal.completed, lead);
                if best.is_none_or(|(best_rank, _)| rank > best_rank) {
                    best = Some((rank, goal));
                }
            }
        }
        let Some(((_, lead), goal)) = best else {
            continue;
        };
        if goal.completed && !session.settled {
            continue;
        }
        claimed.insert(session.id.clone());
        by_goal.entry(goal.id).or_default().push(GoalMember { session: session.clone(), coordinator: lead });
    }

    for members in by_goal.values_mut() {
        members.sort_by(|a, b| {
            let state_rank = |s: &SessionSummary| match shown_state(s) {
                SessionState::Waiting => 0u8,
                SessionState::Running => 1,
                SessionState::Done | SessionState::Stopped if !s.settled => 2,
                _ => 3,
            };
            b.coordinator
                .cmp(&a.coordinator)
                .then_with(|| state_rank(&a.session).cmp(&state_rank(&b.session)))
                .then_with(|| b.session.updated_ms.cmp(&a.session.updated_ms))
        });
    }

    (claimed, by_goal)
}

/// Collects all Goals across connected hosts, along with the full set of `(home, SessionId)` keys
/// claimed by those Goals so the inbox can omit them from top-level session lists (zero duplication).
pub(super) fn collect_inbox_goals(desk: Desk) -> (Vec<ListedGoal>, HashSet<(PathBuf, SessionId)>) {
    let mut goals_out = Vec::new();
    let mut claimed_out = HashSet::new();
    let multi_host = desk.hosts().len() > 1;

    for host in desk.hosts() {
        let projects = host.projects_added();
        if projects.iter().all(|p| p.goals.is_empty()) {
            continue;
        }
        let sessions = host.sessions();
        let (claimed, mut by_goal) = claim_sessions_for_host(&projects, &sessions);
        let home = host.place().home().clone();
        for sid in claimed {
            claimed_out.insert((home.clone(), sid));
        }
        for p in projects {
            if p.goals.is_empty() {
                continue;
            }
            let project_display = if multi_host {
                SharedString::from(format!("{} \u{00b7} {}", p.name, host.computer_name()))
            } else {
                SharedString::from(p.name.clone())
            };
            let project_name = SharedString::from(p.name.clone());
            for g in p.goals {
                let members = by_goal.remove(&g.id).unwrap_or_default();
                let refs: Vec<&SessionSummary> = members.iter().map(|m| &m.session).collect();
                let bucket = classify_goal_bucket(&g, &refs);
                goals_out.push(ListedGoal {
                    host,
                    project_id: p.id.clone(),
                    project_name: project_name.clone(),
                    project_display: project_display.clone(),
                    goal: g,
                    bucket,
                    members,
                });
            }
        }
    }

    goals_out.sort_by(|a, b| b.sort_ms().cmp(&a.sort_ms()).then_with(|| b.goal.id.cmp(&a.goal.id)));
    (goals_out, claimed_out)
}

/// Status string & tone for a unified Goal inbox row (matches `when_line` rhythm).
pub(super) fn goal_inbox_status(listed: &ListedGoal) -> (SharedString, GoalTone) {
    match listed.bucket {
        GoalBucket::Settled => ("Complete".into(), GoalTone::Success),
        GoalBucket::NeedsYou => {
            let waiting = listed.members.iter().filter(|m| shown_state(&m.session) == SessionState::Waiting).count();
            let text = if waiting <= 1 { "Needs you".into() } else { format!("{waiting} waiting").into() };
            (text, GoalTone::Attention)
        }
        GoalBucket::Working => {
            let now_ms = listed.host.now_ms();
            let since = listed
                .members
                .iter()
                .filter(|m| shown_state(&m.session) == SessionState::Running)
                .map(|m| m.session.since_ms)
                .filter(|&ms| ms > 0)
                .min();
            let text = match since {
                Some(ms) => brief(now_ms, ms).into(),
                None => "Working".into(),
            };
            (text, GoalTone::Live)
        }
        GoalBucket::Done => {
            let now_ms = listed.host.now_ms();
            let updated = listed.members.iter().map(|m| m.session.updated_ms).max().unwrap_or(0);
            let text = if updated > 0 { brief(now_ms, updated).into() } else { "Done".into() };
            (text, GoalTone::Neutral)
        }
        GoalBucket::Idle => ("Open".into(), GoalTone::Neutral),
    }
}

pub(super) fn matches_goal_query(listed: &ListedGoal, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let title = listed.goal.title.to_lowercase();
    let objective = listed.goal.objective.to_lowercase();
    let project = listed.project_display.to_lowercase();
    trimmed.split_whitespace().all(|term| {
        let t = term.to_lowercase();
        title.contains(&t) || objective.contains(&t) || project.contains(&t)
    })
}

fn goal_summary(host: Host, goal: &Goal) -> (SharedString, GoalTone) {
    if goal.completed {
        return ("Complete".into(), GoalTone::Success);
    }
    let mut waiting = 0;
    let mut working = 0;
    for session in goal.sessions.iter().filter_map(|id| host.session(id)).filter(|s| !s.archived) {
        match shown_state(&session) {
            SessionState::Waiting => waiting += 1,
            SessionState::Running => working += 1,
            _ => {}
        }
    }
    match (waiting, working) {
        (0, 0) => ("Open".into(), GoalTone::Neutral),
        (0, n) => (format!("{n} working").into(), GoalTone::Live),
        (n, 0) => (format!("{n} waiting").into(), GoalTone::Attention),
        (n, m) => (format!("{n} waiting \u{00b7} {m} working").into(), GoalTone::Attention),
    }
}

fn active_session_count(host: Host, goal: &Goal) -> usize {
    goal.sessions
        .iter()
        .filter_map(|id| host.session(id))
        .filter(|s| !s.archived)
        .filter(|s| matches!(shown_state(s), SessionState::Running | SessionState::Waiting) || s.retrying())
        .count()
}

pub(super) fn has_active_goal(desk: Desk) -> bool {
    desk.projects()
        .into_iter()
        .any(|(host, p)| p.goals.iter().any(|g| !g.completed && active_session_count(host, g) > 0))
}

pub(super) fn open_goal_count(desk: Desk) -> usize {
    desk.projects().iter().flat_map(|(_, p)| &p.goals).filter(|g| !g.completed).count()
}

/// Top-bar / sidebar-chrome Goals icon button (sits right beside Glance, New session, and New Rex),
/// toggling the main-pane Goals Board. Shows a quiet live dot when any goal is actively working.
pub(super) fn toolbar_button(
    desk: Desk,
    goals_open: Open,
    rex_open: super::rex::Open,
    on_sidebar: impl Fn() -> bool + Copy + 'static,
) -> impl IntoElement {
    when(
        move || !desk.projects().is_empty(),
        move || {
            let active = move || goals_open.is_active();
            let live = move || !active() && has_active_goal(desk);
            let label_fn = move || {
                let open = open_goal_count(desk);
                if open > 0 { SharedString::from(format!("Goals ({open} open)")) } else { "Goals".into() }
            };
            let toggle = move || goals_open.toggle_board(desk, rex_open);
            let btn = sidebar_icon_button(Icon::Crosshair, label_fn, on_sidebar)
                .accessibility_label(move || Some(label_fn()))
                .test_id("goals")
                .style_when(active, move |s| {
                    s.bg(move || if on_sidebar() { ink(Ink::SidebarAccent) } else { theme().muted })
                        .text_color(|| theme().foreground)
                })
                .on_press(toggle)
                .nav_focus_scoped(NavZone::Sidebar, 0, 45, false, move || {
                    toggle();
                    if let Some(kb) = crate::keybindings::current_keybindings() {
                        kb.nav().set_mode(NavMode::Session);
                    }
                    true
                });
            view().relative().child(btn).child(when(live, move || {
                view()
                    .absolute()
                    .top(px(4.0))
                    .right(px(4.0))
                    .size(px(5.5))
                    .rounded_full()
                    .bg(|| ink(Ink::Live))
                    .pointer_events(PointerEvents::None)
            }))
        },
    )
}

/// Confirmation modal rendered in the app's overlay layer before marking an open goal complete.
pub(super) fn complete_dialog(desk: Desk, goals_open: Open) -> impl IntoElement {
    effect(move || {
        let Some((host_key, project_id, goal_id)) = goals_open.confirming_complete.get() else {
            return;
        };
        let still_open = desk.projects().into_iter().any(|(host, p)| {
            host.key() == host_key && p.id == project_id && p.goals.iter().any(|g| g.id == goal_id && !g.completed)
        });
        if !still_open {
            goals_open.clear_confirm();
        }
    });
    when(
        move || goals_open.is_confirming(),
        move || {
            let goal_info = move || {
                let (host_key, project_id, goal_id) = goals_open.confirming_complete.get()?;
                desk.projects().into_iter().find_map(|(host, p)| {
                    if host.key() != host_key || p.id != project_id {
                        return None;
                    }
                    let goal = p.goals.into_iter().find(|g| g.id == goal_id)?;
                    let active = active_session_count(host, &goal);
                    Some((host, project_id.clone(), goal_id, SharedString::from(goal.title), active))
                })
            };
            goal_complete_confirm_dialog(
                move || goal_info().map(|(_, _, _, title, _)| title).unwrap_or_default(),
                move || goal_info().map(|(_, _, _, _, active)| active).unwrap_or(0),
                move || goals_open.clear_confirm(),
                move || {
                    let target = untracked(goal_info);
                    goals_open.clear_confirm();
                    if let Some((host, project_id, goal_id, _, _)) = target {
                        if host.selected_goal().is_some_and(|(gid, _)| gid == goal_id) {
                            host.select_goal(None);
                        }
                        host.command(Call::EditGoal {
                            project: project_id,
                            id: goal_id,
                            edit: GoalEdit::Completed(true),
                        });
                    }
                },
            )
        },
    )
}

/// Slim 1-line context bar pinned above an open session that belongs to a Goal.
pub(super) fn session_context_bar(
    desk: Desk,
    host: Host,
    id: impl Fn() -> SessionId + Copy + 'static,
    goals_open: Open,
    rex_open: super::rex::Open,
) -> impl IntoElement {
    let sg = computed(move || host.session_goal(&id()));
    dynamic(move || {
        let Some(goal) = sg.get() else {
            return view().into_element();
        };
        let goal_id = goal.id;
        let project_id = stored(goal.project_id);
        let on_open_detail = move || {
            goals_open.open_goal(desk, rex_open, host.key(), goal_id);
        };
        let on_complete = move || {
            goals_open.request_complete(host.key(), project_id.get(), goal_id);
        };
        goal_session_context_bar(goal.title, goal.lead, goal.completed, on_open_detail, on_complete).into_element()
    })
}

fn project_display_name(desk: Desk, host: Host, p: &Project) -> SharedString {
    if desk.hosts().len() > 1 {
        SharedString::from(format!("{} \u{00b7} {}", p.name, host.computer_name()))
    } else {
        SharedString::from(p.name.clone())
    }
}

#[derive(Clone, PartialEq)]
struct ProjectChoice {
    key: String,
    host: Host,
    id: ProjectId,
    name: String,
    display_name: SharedString,
}

fn matches_project_query(name: &str, path: &str, computer: &str, multi_host: bool, query: &str) -> bool {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return true;
    }
    let name_lower = name.to_lowercase();
    let path_lower = path.to_lowercase();
    let computer_lower = if multi_host { computer.to_lowercase() } else { String::new() };
    trimmed.split_whitespace().all(|term| {
        let term = term.to_lowercase();
        name_lower.contains(&term) || path_lower.contains(&term) || (multi_host && computer_lower.contains(&term))
    })
}

fn recent_matching_projects(desk: Desk, query: &str) -> Vec<ProjectChoice> {
    let multi_host = desk.hosts().len() > 1;
    desk.recent_projects()
        .into_iter()
        .filter(|(host, p, _)| matches_project_query(&p.name, &p.path, &host.computer_name(), multi_host, query))
        .map(|(host, p, _)| {
            let display_name = project_display_name(desk, host, &p);
            ProjectChoice { key: format!("{}:{}", host.key(), p.id.0), host, id: p.id, name: p.name, display_name }
        })
        .collect()
}

#[derive(Clone, PartialEq)]
struct PendingCreatedGoal {
    host_key: SharedString,
    project_id: ProjectId,
    title: String,
    existing_ids: Vec<i64>,
}

#[derive(Clone, PartialEq)]
struct SelectedGoal {
    host: Host,
    project_id: ProjectId,
    project_name: String,
    project_label: SharedString,
    goal: Goal,
}

/// Main-pane Goals workspace: renders either the full Goals Board (Active & Completed goals +
/// inline creation card) or a single Goal Detail view.
pub(super) fn main_view(desk: Desk, goals_open: Open) -> impl IntoElement {
    let target = signal(None::<(SharedString, ProjectId)>);
    let pending_created = signal(None::<PendingCreatedGoal>);
    let editing = signal(false);

    // When a newly created goal arrives from the host, jump straight into its Detail view.
    effect(move || {
        let Some(pending) = pending_created.get() else {
            return;
        };
        let found = desk.projects().into_iter().find_map(|(host, p)| {
            if host.key() != pending.host_key || p.id != pending.project_id {
                return None;
            }
            p.goals
                .iter()
                .find(|g| !pending.existing_ids.contains(&g.id) && g.title == pending.title)
                .or_else(|| p.goals.iter().find(|g| !pending.existing_ids.contains(&g.id)))
                .map(|g| g.id)
        });
        if let Some(id) = found {
            batch(|| {
                pending_created.set(None);
                target.set(None);
                goals_open.clear_confirm();
                editing.set(false);
                goals_open.show_detail_direct(pending.host_key, id);
            });
        }
    });

    // If the currently inspected goal disappears (e.g. deleted from another device), return to Board.
    effect(move || {
        let Some(ActiveGoalView::Detail { host_key, goal_id }) = goals_open.active() else {
            return;
        };
        let exists =
            desk.projects().iter().any(|(host, p)| host.key() == host_key && p.goals.iter().any(|g| g.id == goal_id));
        if !exists {
            untracked(|| {
                goals_open.clear_confirm();
                editing.set(false);
                goals_open.show_board_direct(false);
            });
        }
    });

    let selected = computed(move || {
        let Some(ActiveGoalView::Detail { host_key, goal_id }) = goals_open.active() else {
            return None;
        };
        for (host, p) in desk.projects() {
            if host.key() == host_key
                && let Some(goal) = p.goals.iter().find(|g| g.id == goal_id).cloned()
            {
                let project_label = project_display_name(desk, host, &p);
                return Some(SelectedGoal { host, project_id: p.id, project_name: p.name, project_label, goal });
            }
        }
        None
    });
    let showing_detail = computed(move || selected.with(Option::is_some));

    let body = view()
        .child(when(
            move || showing_detail.get(),
            move || detail(desk, selected, goals_open, editing).test_id("goal-detail"),
        ))
        .child(when(
            move || !showing_detail.get(),
            move || board(desk, goals_open, target, pending_created, editing).test_id("goals-board"),
        ));

    goal_board_shell(body)
}

fn board(
    desk: Desk,
    goals_open: Open,
    target: Signal<Option<(SharedString, ProjectId)>>,
    pending_created: Signal<Option<PendingCreatedGoal>>,
    editing: Signal<bool>,
) -> View {
    let creating = move || matches!(goals_open.active(), Some(ActiveGoalView::Board { creating: true }));
    let counts = computed(move || {
        let mut active = 0usize;
        let mut completed = 0usize;
        for (_, p) in desk.projects() {
            for g in &p.goals {
                if g.completed {
                    completed += 1;
                } else {
                    active += 1;
                }
            }
        }
        (active, completed)
    });

    let subtitle = move || match counts.get() {
        (0, 0) => SharedString::from("Coordinate multi-session work across your projects"),
        (a, 0) => SharedString::from(format!("{a} active")),
        (0, c) => SharedString::from(format!("{c} completed")),
        (a, c) => SharedString::from(format!("{a} active \u{00b7} {c} completed")),
    };

    let toggle_create = move || {
        pending_created.set(None);
        target.set(None);
        let next = !creating();
        goals_open.show_board_direct(next);
    };

    let header = goal_board_header(subtitle, creating, toggle_create);
    let create_panel = when(creating, move || create_card(desk, goals_open, target, pending_created));

    let make_card = move |host: Host, p: Project, g: Goal| {
        let project_label = project_display_name(desk, host, &p);
        let (status, tone) = goal_summary(host, &g);
        let lead_session = g.coordinator.as_ref().and_then(|sid| host.session(sid)).filter(|s| !s.archived);
        let lead_title = lead_session.as_ref().map(|s| SharedString::from(s.title.clone()));
        let lead_state = lead_session.as_ref().map(session_state_meta);
        let goal_id = g.id;
        let host_key = host.key();
        goal_board_card(
            GoalBoardCardItem {
                project: project_label,
                project_hue_key: p.name,
                title: SharedString::from(g.title),
                objective: SharedString::from(g.objective),
                status,
                tone,
                session_count: g.sessions.len(),
                lead_title,
                lead_state,
                completed: g.completed,
            },
            move || {
                pending_created.set(None);
                target.set(None);
                goals_open.clear_confirm();
                editing.set(false);
                goals_open.show_detail_direct(host_key.clone(), goal_id);
            },
        )
    };

    let sections = dynamic(move || {
        let projects = desk.projects();
        let mut active_cards: Vec<(u8, Host, Project, Goal)> = Vec::new();
        let mut completed_cards: Vec<(Host, Project, Goal)> = Vec::new();
        for (host, p) in projects {
            for g in p.goals.clone() {
                if g.completed {
                    completed_cards.push((host, p.clone(), g));
                } else {
                    let (_, tone) = goal_summary(host, &g);
                    let rank = match tone {
                        GoalTone::Attention => 0,
                        GoalTone::Live => 1,
                        GoalTone::Neutral => 2,
                        GoalTone::Success => 3,
                    };
                    active_cards.push((rank, host, p.clone(), g));
                }
            }
        }
        active_cards.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.3.id.cmp(&a.3.id)));
        completed_cards.sort_by_key(|a| std::cmp::Reverse(a.2.id));

        let active_count = active_cards.len();
        let completed_count = completed_cards.len();
        if active_count == 0 && completed_count == 0 {
            return when(
                move || !creating(),
                move || {
                    goal_board_empty(move || {
                        pending_created.set(None);
                        target.set(None);
                        goals_open.show_board_direct(true);
                    })
                },
            )
            .into_element();
        }
        let mut blocks = view().gap_4();
        if active_count > 0 {
            let mut list = view().gap_2p5();
            for (_, host, p, g) in active_cards {
                list = list.child(make_card(host, p, g));
            }
            blocks = blocks.child(goal_board_section("Active", active_count, true, list));
        }
        if completed_count > 0 {
            let mut list = view().gap_2();
            for (host, p, g) in completed_cards {
                list = list.child(make_card(host, p, g));
            }
            blocks = blocks.child(goal_board_section("Completed", completed_count, false, list));
        }
        blocks.into_element()
    });

    view().gap_4().child(header).child(create_panel).child(sections)
}

fn create_card(
    desk: Desk,
    goals_open: Open,
    target: Signal<Option<(SharedString, ProjectId)>>,
    pending_created: Signal<Option<PendingCreatedGoal>>,
) -> View {
    let query = signal(String::new());
    let multiple = computed(move || desk.projects().len() > 1);
    let picking_project = move || multiple.get() && target.get().is_none();

    let body = view()
        .p_3p5()
        .gap_2p5()
        .child(when(picking_project, move || project_picker(desk, query, goals_open, target)))
        .child(when(
            move || !picking_project(),
            move || create_goal_form(desk, multiple, goals_open, target, pending_created),
        ));
    goal_card(body)
}

fn project_picker(
    desk: Desk,
    query: Signal<String>,
    goals_open: Open,
    target: Signal<Option<(SharedString, ProjectId)>>,
) -> View {
    let highlighted = signal(0_usize);
    let navigated = signal(false);
    let ranked = computed(move || {
        let q = query.get();
        recent_matching_projects(desk, &q)
    });
    let show_highlight = move || !query.with(String::is_empty) || navigated.get();
    let clear_search = move || {
        query.set(String::new());
        highlighted.set(0);
        navigated.set(false);
    };
    let pick = move |host: Host, id: ProjectId| {
        clear_search();
        target.set(Some((host.key(), id)));
    };
    let on_type = move |text: String| {
        query.set(text);
        highlighted.set(0);
    };
    let on_key = move |key: &str| match key {
        "ArrowDown" | "ArrowUp" => {
            let len = ranked.with_untracked(Vec::len);
            if len == 0 {
                return;
            }
            let at = highlighted.get_untracked().min(len - 1);
            let to = match (show_highlight(), key) {
                (false, _) => 0,
                (true, "ArrowDown") => (at + 1).min(len - 1),
                (true, _) => at.saturating_sub(1),
            };
            highlighted.set(to);
            navigated.set(true);
        }
        "Enter" => {
            let at = if show_highlight() { highlighted.get_untracked() } else { 0 };
            let chosen = ranked.with_untracked(|list| list.get(at).or_else(|| list.first()).cloned());
            if let Some(choice) = chosen {
                pick(choice.host, choice.id);
            }
        }
        "Escape" => {
            if !query.with_untracked(String::is_empty) {
                clear_search();
            } else {
                goals_open.show_board_direct(false);
            }
        }
        _ => {}
    };

    let search = goal_project_search(move || query.get(), on_type, clear_search, on_key);
    let list = view()
        .gap_0p5()
        .child(each(
            move || ranked.get(),
            |choice: &ProjectChoice| choice.key.clone(),
            move |choice: ReadSignal<ProjectChoice>, at: ReadSignal<usize>| {
                let hue_key = choice.with_untracked(|c| c.name.clone());
                goal_project_option_row(
                    move || choice.with(|c| c.display_name.clone()),
                    &hue_key,
                    move || show_highlight() && highlighted.get() == at.get(),
                    move || {
                        let (host, id) = choice.with_untracked(|c| (c.host, c.id.clone()));
                        pick(host, id);
                    },
                )
            },
        ))
        .child(when(
            move || ranked.with(Vec::is_empty),
            move || label("No matching projects", Type::Meta).px_2().py_1p5().text_color(|| theme().muted_foreground),
        ));

    view().gap_2().test_id("goal-project-picker").child(search).child(list)
}

fn create_goal_form(
    desk: Desk,
    multiple: Memo<bool>,
    goals_open: Open,
    target: Signal<Option<(SharedString, ProjectId)>>,
    pending_created: Signal<Option<PendingCreatedGoal>>,
) -> impl IntoElement {
    let picked = computed(move || {
        let projects = desk.projects();
        let entry = if multiple.get() {
            let wanted = target.get();
            projects.into_iter().find(|(host, p)| wanted.as_ref() == Some(&(host.key(), p.id.clone())))
        } else {
            projects.into_iter().next()
        };
        entry.map(|(host, p)| (host, p.id.clone(), project_display_name(desk, host, &p)))
    });

    dynamic(move || {
        let Some((host, project_id, project_label)) = picked.get() else {
            return view().into_element();
        };
        let project_id = stored(project_id);
        let head = view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(label(project_label, Type::Meta).text_color(|| theme().muted_foreground))
            .child(when(
                move || multiple.get(),
                move || button(Variant::Ghost, Size::Xs, "Change").on_press(move || target.set(None)),
            ));
        view()
            .gap_2()
            .child(head)
            .child(quiet_kept_field(
                "New goal",
                SharedString::default,
                "What do you want to achieve?",
                false,
                move |title| {
                    let pid = project_id.get();
                    let existing_ids = untracked(|| {
                        host.projects_added()
                            .into_iter()
                            .find(|p| p.id == pid)
                            .map(|p| p.goals.iter().map(|g| g.id).collect())
                            .unwrap_or_default()
                    });
                    if host.ask(Call::EditGoal { project: pid.clone(), id: 0, edit: GoalEdit::Create(title.clone()) }) {
                        pending_created.set(Some(PendingCreatedGoal {
                            host_key: host.key(),
                            project_id: pid,
                            title,
                            existing_ids,
                        }));
                    } else {
                        host.say("The host did not hear that.");
                    }
                    target.set(None);
                    goals_open.show_board_direct(false);
                },
            ))
            .into_element()
    })
}

pub(super) fn session_state_meta(s: &SessionSummary) -> (&'static str, GoalSessionTone) {
    match shown_state(s) {
        SessionState::Running if s.retrying() => ("Retrying", GoalSessionTone::Attention),
        SessionState::Waiting => ("Needs you", GoalSessionTone::Attention),
        SessionState::Running => ("Working", GoalSessionTone::Live),
        SessionState::Done => ("Done", GoalSessionTone::Neutral),
        SessionState::Stopped => ("Stopped", GoalSessionTone::Neutral),
    }
}

fn progress(g: &Goal) -> &'static str {
    if g.completed { "Complete" } else { "Open" }
}

fn detail(desk: Desk, selected: Memo<Option<SelectedGoal>>, goals_open: Open, editing: Signal<bool>) -> View {
    use GoalEdit::*;
    let edit = move |edit| {
        if let Some(sel) = selected.get_untracked() {
            sel.host.command(Call::EditGoal { project: sel.project_id, id: sel.goal.id, edit });
        }
    };
    let open = move || selected.with(|sel| sel.as_ref().is_some_and(|s| !s.goal.completed));
    let summary = computed(move || {
        selected.with(|sel| match sel {
            Some(sel) => goal_summary(sel.host, &sel.goal),
            None => (SharedString::default(), GoalTone::Neutral),
        })
    });

    let header = goal_detail_header(
        open,
        move || editing.get(),
        move || {
            goals_open.clear_confirm();
            editing.set(false);
            goals_open.show_board_direct(false);
        },
        move || {
            let Some(sel) = selected.get_untracked() else {
                return;
            };
            if !sel.goal.completed {
                goals_open.request_complete(sel.host.key(), sel.project_id, sel.goal.id);
            } else {
                edit(Completed(false));
            }
        },
        move || editing.set(!editing.get()),
    );

    let identity = goal_identity(
        move || selected.with(|sel| sel.as_ref().map(|s| s.project_label.clone()).unwrap_or_default()),
        move || {
            selected.with(|sel| sel.as_ref().map(|s| SharedString::from(s.project_name.clone())).unwrap_or_default())
        },
        move || selected.with(|sel| sel.as_ref().map(|s| SharedString::from(s.goal.title.clone())).unwrap_or_default()),
        move || {
            selected.with(|sel| sel.as_ref().map(|s| SharedString::from(s.goal.objective.clone())).unwrap_or_default())
        },
        move || summary.with(|(status, _)| status.clone()),
        move || summary.with(|(_, tone)| *tone),
    );

    let composer = use_context::<Composer>().expect("session composer");
    let rex = composer.rex;
    let prepare = move |coordinate| {
        let Some(sel) = selected.get_untracked() else {
            return;
        };
        batch(|| {
            goals_open.close();
            desk.show(&sel.host);
            super::new_session(desk, composer.field, composer.composing, composer.rex, composer.goals);
            desk.start_in(&sel.host, &sel.project_id);
            sel.host.select_goal(Some((sel.goal.id, coordinate)));
        })
    };

    let lead_state = computed(move || {
        let Some((host, coordinator)) = selected.with(|sel| sel.as_ref().map(|s| (s.host, s.goal.coordinator.clone())))
        else {
            return GoalLeadState::Idle;
        };
        let Some(s) = coordinator.and_then(|sid| host.session(&sid)) else {
            return GoalLeadState::Idle;
        };
        match shown_state(&s) {
            SessionState::Waiting => GoalLeadState::Waiting,
            SessionState::Running => GoalLeadState::Working,
            _ if s.retrying() => GoalLeadState::Working,
            _ => GoalLeadState::Idle,
        }
    });

    let primary_action = view()
        .child(when(open, move || {
            goal_lead_action(
                move || lead_state.get(),
                move || selected.with(|sel| sel.as_ref().is_some_and(|s| s.host.connected())),
                move || {
                    if lead_state.get_untracked() != GoalLeadState::Idle
                        && let Some((host, Some(session))) =
                            selected.with_untracked(|sel| sel.as_ref().map(|s| (s.host, s.goal.coordinator.clone())))
                    {
                        goals_open.close();
                        rex.close();
                        desk.open_on(&host, &session);
                        return;
                    }
                    prepare(true);
                },
            )
        }))
        .child(when(move || !open(), move || goal_completed_action(move || edit(Completed(false)))));

    // Sessions sub-section (hidden when a completed goal has no linked sessions)
    let linked_sessions = computed(move || {
        selected.with(|sel| {
            sel.as_ref()
                .map(|s| {
                    s.goal
                        .sessions
                        .iter()
                        .map(|sid| (s.host, sid.clone(), s.goal.coordinator.as_ref() == Some(sid)))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        })
    });
    let show_sessions = move || open() || !linked_sessions.with(Vec::is_empty);

    let sessions_section = when(show_sessions, move || {
        let list = when(
            move || !linked_sessions.with(Vec::is_empty),
            move || {
                view().gap_0p5().child(each(
                    move || linked_sessions.get(),
                    |(host, sid, _)| format!("{}:{}", host.key(), sid.0),
                    move |entry: ReadSignal<(Host, SessionId, bool)>, _| {
                        let row_item = computed(move || {
                            let (host, sid, coordinator) = entry.get();
                            let s = host.session(&sid)?;
                            let (state, state_tone) = session_state_meta(&s);
                            let ci = match s.ci.map(|ci| ci.state) {
                                Some(CiState::Passed) => Some(("CI passed", GoalCiTone::Success)),
                                Some(CiState::Failed) => Some(("CI failed", GoalCiTone::Danger)),
                                Some(CiState::Running) => Some(("CI running", GoalCiTone::Neutral)),
                                Some(CiState::Merged) => Some(("Merged", GoalCiTone::Success)),
                                _ => None,
                            };
                            let files = match s.changes.map(|c| c.files) {
                                Some(1) => Some(SharedString::from("1 file")),
                                Some(n) if n > 1 => Some(SharedString::from(format!("{n} files"))),
                                _ => None,
                            };
                            Some(GoalSessionItem {
                                title: SharedString::from(s.title),
                                coordinator,
                                state,
                                state_tone,
                                ci,
                                files,
                            })
                        });
                        dynamic(move || {
                            let Some(item) = row_item.get() else {
                                return label(
                                    SharedString::from(entry.with_untracked(|(_, sid, _)| sid.0.clone())),
                                    Type::Meta,
                                )
                                .text_color(|| theme().muted_foreground)
                                .into_element();
                            };
                            goal_linked_session_row(item, move || {
                                let (host, sid) = entry.with_untracked(|(host, sid, _)| (*host, sid.clone()));
                                goals_open.close();
                                rex.close();
                                desk.open_on(&host, &sid);
                            })
                            .into_element()
                        })
                    },
                ))
            },
        );

        let sessions_col = view()
            .gap_1p5()
            .child(goal_sessions_header(move || linked_sessions.with(Vec::len), open, move || prepare(false)))
            .child(list);

        view().gap_3p5().child(goal_divider()).child(sessions_col)
    });

    // Inline Edit section (toggled via header Edit icon)
    let edit_section = when(
        move || editing.get(),
        move || {
            let confirm = signal(false);
            view()
                .gap_2p5()
                .child(goal_divider())
                .child(view().gap_1().child(label("Title", Type::Micro).text_color(|| theme().muted_foreground)).child(
                    quiet_kept_field(
                        "Rename goal",
                        move || {
                            selected
                                .with(|sel| sel.as_ref().map(|s| SharedString::from(s.goal.title.clone())))
                                .unwrap_or_default()
                        },
                        "Goal title",
                        false,
                        move |v| edit(Rename(v)),
                    ),
                ))
                .child(
                    view()
                        .gap_1()
                        .child(label("Objective", Type::Micro).text_color(|| theme().muted_foreground))
                        .child(quiet_kept_field(
                            "Objective",
                            move || {
                                selected
                                    .with(|sel| sel.as_ref().map(|s| SharedString::from(s.goal.objective.clone())))
                                    .unwrap_or_default()
                            },
                            "Optional objective",
                            false,
                            move |v| edit(Objective(v)),
                        )),
                )
                .child(
                    button(Variant::Danger, Size::Sm, move || {
                        SharedString::from(if confirm.get() { "Confirm delete goal" } else { "Delete goal" })
                    })
                    .w_full()
                    .on_press(move || {
                        if confirm.get() {
                            if let Some(sel) = selected.get_untracked()
                                && sel.host.selected_goal().is_some_and(|(gid, _)| gid == sel.goal.id)
                            {
                                sel.host.select_goal(None);
                            }
                            edit(Delete);
                            goals_open.clear_confirm();
                            editing.set(false);
                            goals_open.show_board_direct(false);
                        } else {
                            confirm.set(true);
                        }
                    }),
                )
        },
    );

    let body = view()
        .px_4()
        .pb_4()
        .gap_3p5()
        .child(identity)
        .child(primary_action)
        .child(sessions_section)
        .child(edit_section);

    goal_card(view().child(header).child(body))
}

pub(super) fn composer(desk: Desk) -> impl IntoElement {
    dynamic(move || {
        let host = desk.current();
        let mut body = view().gap_1();
        let draft = host.selected_goal();
        let session = host.open_session();
        for p in host.projects_added() {
            for g in p.goals {
                if let Some((id, coordinate)) = draft
                    && id == g.id
                {
                    body = body.child(goal_composer_draft_pill(
                        coordinate,
                        SharedString::from(g.title),
                        SharedString::from(g.objective),
                        move || host.select_goal(None),
                    ));
                } else if session.as_ref().is_some_and(|s| g.sessions.contains(&s.id)) {
                    let state = progress(&g);
                    body = body.child(goal_composer_linked_pill(SharedString::from(g.title), state));
                }
            }
        }
        body
    })
}

#[cfg(test)]
mod tests {
    use alton_proto::{Goal, Project, ProjectId, SessionId, SessionState, SessionSummary};

    use super::{GoalBucket, claim_sessions_for_host, classify_goal_bucket, matches_project_query};
    use crate::screens::sessions::inbox::gone;

    fn sid(s: &str) -> SessionId {
        SessionId(s.into())
    }

    fn session(id: &str, state: SessionState, settled: bool, updated_ms: u64) -> SessionSummary {
        SessionSummary { state, settled, updated_ms, ..gone(&sid(id)) }
    }

    #[test]
    fn matches_project_query_filters_by_name_path_and_multi_host_computer() {
        assert!(matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", false, ""));
        assert!(matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", false, "   "));
        assert!(matches_project_query("reactive-resume", "/work/reactive-resume", "This Mac", false, "res react"));
        assert!(matches_project_query("Alton", "/Users/me/clients/Alton", "This Mac", false, "clients alt"));
        assert!(!matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", false, "this mac"));
        assert!(matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", true, "alton mac"));
        assert!(!matches_project_query("Alton", "/Users/me/code/Alton", "This Mac", true, "studio"));
    }

    #[test]
    fn goals_classify_into_inbox_lifecycle_buckets() {
        let open_goal = Goal {
            id: 1,
            title: "Decouple TV remote".into(),
            objective: String::new(),
            coordinator: Some(sid("w1")),
            sessions: vec![sid("w1"), sid("w2")],
            completed: false,
        };
        let waiting = session("w1", SessionState::Waiting, false, 10);
        let running = session("w2", SessionState::Running, false, 20);
        let done = session("w3", SessionState::Done, false, 30);
        let settled = session("w4", SessionState::Done, true, 5);

        assert_eq!(classify_goal_bucket(&open_goal, &[&waiting, &running]), GoalBucket::NeedsYou);
        assert_eq!(classify_goal_bucket(&open_goal, &[&running, &done]), GoalBucket::Working);
        assert_eq!(classify_goal_bucket(&open_goal, &[&done, &settled]), GoalBucket::Done);
        assert_eq!(classify_goal_bucket(&open_goal, &[&settled]), GoalBucket::Idle);
        assert_eq!(classify_goal_bucket(&open_goal, &[]), GoalBucket::Idle);

        let completed_goal = Goal { completed: true, ..open_goal };
        assert_eq!(classify_goal_bucket(&completed_goal, &[&running]), GoalBucket::Settled);
    }

    #[test]
    fn open_goals_claim_their_sessions_without_duplicating_and_completed_goals_leave_active_sessions_visible() {
        let project = Project {
            id: ProjectId("p1".into()),
            name: "Alton".into(),
            path: "/code/Alton".into(),
            repository: true,
            branch: None,
            github: false,
            github_repo: None,
            added_ms: 0,
            goals: vec![
                Goal {
                    id: 1,
                    title: "Active goal".into(),
                    objective: String::new(),
                    coordinator: Some(sid("w1368")),
                    sessions: vec![sid("w1368"), sid("w1370")],
                    completed: false,
                },
                Goal {
                    id: 2,
                    title: "Done goal".into(),
                    objective: String::new(),
                    coordinator: Some(sid("w100")),
                    sessions: vec![sid("w100"), sid("w101")],
                    completed: true,
                },
            ],
        };
        let sessions = vec![
            session("w214", SessionState::Running, false, 50),
            session("w1368", SessionState::Running, false, 40),
            session("w1370", SessionState::Done, false, 60),
            session("w100", SessionState::Done, true, 10),
            session("w101", SessionState::Running, false, 70),
        ];

        let (claimed, by_goal) = claim_sessions_for_host(&[project], &sessions);
        // Active goal claims its lead + worker; unlinked w214 stays unclaimed.
        assert!(claimed.contains(&sid("w1368")));
        assert!(claimed.contains(&sid("w1370")));
        assert!(!claimed.contains(&sid("w214")));
        // Completed goal claims settled w100, but leaves still-running w101 visible in Working.
        assert!(claimed.contains(&sid("w100")));
        assert!(!claimed.contains(&sid("w101")));

        // Lead comes first inside the active goal's nested member list.
        let active_members: Vec<&str> = by_goal[&1].iter().map(|m| m.session.id.0.as_str()).collect();
        assert_eq!(active_members, vec!["w1368", "w1370"]);
    }
}
