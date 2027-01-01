//! Automatic Team & Board Right Stage / Mobile Sheet surface.
//!
//! Appears automatically whenever a session has started other sessions (locally or on paired
//! computers). Shows the live team roster (with each member's provider, model, computer, branch,
//! status, approval requests, and to-do list), the shared `@mention` board, and one-tap live
//! drill-down into any member session.

use std::{collections::BTreeSet, rc::Rc};

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use icebow_proto::{HostId, SessionId, TaskState, TeamMember, TeamMemberState, TeamSnapshot};
use nsh_base::{input, tab, tabs, theme};
use nsh_core::{geometry::Axis, prelude::*};

use super::super::github;
use super::{composer::reply_bar, feed::opened_feed};
use crate::{
    desk::{Desk, TeamDraft},
    host::Host,
    keybindings::NavZone,
    stage::{Presentation, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        BarAction, BarButton, GIVES_WAY, INSTANT, Icon, Ink, NavFocusable, SINK, STRONG, Size, TreeStep,
        TreeStepStatus, TreeTone, Type, Variant, blur_tint, button, crisp_ring, fingers, focus_ring, icon,
        icon_text_button, ink, is_own_worktree_branch, label, panes, press_scale, small_icon_button, step_rail_list,
        tool_button, touch_hit_slop, touch_target, tree_meta_text,
    },
};

mod board;
mod roster;
mod setup;
mod status;
mod tasks;
mod wide;

use board::{Board, BoardFilter};
use roster::render_team_roster;
use status::TasksTabActivity;
use tasks::Tasks;
use wide::Wide;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TeamTab {
    Members,
    Board,
    Tasks,
}

impl TeamTab {
    /// The tab a team first shows, coming from `self`: a planned/Auto team with no members yet
    /// opens on its tasks (whether tasks are already seeded or the lead is about to plan them),
    /// while a team kept by an older Icebow without task support stays on Members.
    fn opening(self, team: &TeamSnapshot, has_tasks: bool) -> Self {
        match self {
            Self::Tasks if !has_tasks => Self::Members,
            Self::Members if has_tasks && team.members.is_empty() => Self::Tasks,
            tab => tab,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FocusedMember {
    session: SessionId,
    title: String,
    host: Option<HostId>,
}

impl FocusedMember {
    fn of(member: &TeamMember) -> Self {
        Self { session: member.session.clone(), title: member_display_name(member), host: member.host.clone() }
    }
}

/// Where Main shows a member, for the panel not to show the same session again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InMain {
    /// Nowhere the person can get to: it is not open there, or the panel fills the window.
    No,
    /// Beside the panel.
    Beside,
    /// Under the panel, which is a sheet over it.
    Under,
}

/// The panel as what it shows opens members in it.
#[derive(Clone, Copy)]
struct Panel {
    desk: Desk,
    root_host: Host,
    focused: Signal<Option<FocusedMember>>,
    presentation: Memo<Presentation>,
}

impl Panel {
    fn in_main(self, session: &SessionId, host: Option<&HostId>) -> InMain {
        let open = || {
            resolve_member_host(self.desk, self.root_host, host).is_some_and(|host| self.desk.is_open(&host, session))
        };
        if self.presentation.get() == Presentation::Full || !open() {
            InMain::No
        } else if crate::ui::panes() {
            InMain::Beside
        } else {
            InMain::Under
        }
    }

    fn member_in_main(self, member: &TeamMember) -> InMain {
        self.in_main(&member.session, member.host.as_ref())
    }

    /// The member opened in the panel, unless Main shows it.
    fn opened(self) -> Option<FocusedMember> {
        self.focused.get().filter(|fm| self.in_main(&fm.session, fm.host.as_ref()) == InMain::No)
    }

    /// Goes to `member`: in Main where that shows it, else in the panel, following it if its
    /// computer is one the person has.
    fn open(self, member: FocusedMember) {
        match untracked(|| self.in_main(&member.session, member.host.as_ref())) {
            InMain::Beside => {}
            InMain::Under => self.desk.stage().close(),
            InMain::No => {
                let host = untracked(|| resolve_member_host(self.desk, self.root_host, member.host.as_ref()));
                if let Some(host) = host {
                    host.follow(&member.session);
                }
                self.focused.set(Some(member));
            }
        }
    }
}

fn member_state_label(state: TeamMemberState) -> SharedString {
    match state {
        TeamMemberState::Starting => tr("app.sessions_team.starting"),
        TeamMemberState::Working => tr("app.sessions_team.working"),
        TeamMemberState::NeedsYou => tr("app.sessions_team.needs_you"),
        TeamMemberState::Waiting => tr("app.sessions_team.waiting"),
        TeamMemberState::Stopped => tr("common.stopped"),
        TeamMemberState::Failed => tr("app.sessions_team.failed"),
        TeamMemberState::Unknown => tr("app.sessions_team.unknown"),
    }
}

fn member_is_active(state: TeamMemberState) -> bool {
    matches!(state, TeamMemberState::Starting | TeamMemberState::Working | TeamMemberState::NeedsYou)
}

fn member_display_name(member: &TeamMember) -> String {
    let title = member.title.trim();
    if title.is_empty() { member.session.0.clone() } else { title.to_owned() }
}

/// Resolves the root `(Host, SessionId)` of the team for the currently open session, if any.
pub(crate) fn active_team_target(desk: Desk) -> Option<(Host, SessionId)> {
    desk.open_session_team_root()
}

/// Companion Team workspace registered as a built-in [`Surface`] inside the Right Stage.
pub(crate) struct TeamSurface {
    desk: Desk,
    gh: github::Open,
    tab: Signal<TeamTab>,
    focused_member: Signal<Option<FocusedMember>>,
    /// Set when an empty/Auto team automatically opened on Tasks so the panel can advance to
    /// Members once the first teammate starts (cleared if the user manually picks a tab).
    auto_opened_tasks: Stored<Option<SessionId>>,
    /// The post being written, kept while the panel shows something else.
    draft: Signal<String>,
    board_filter: Signal<BoardFilter>,
    expanded_posts: Signal<BTreeSet<u64>>,
    long_posts: Signal<BTreeSet<u64>>,
    task_draft: Signal<String>,
    /// The task whose details show.
    opened_task: Signal<Option<u32>>,
    /// The models chosen in the mid-session empty Team setup panel.
    promote_draft: Signal<TeamDraft>,
    board_seen: Signal<Option<(SessionId, u64)>>,
    side_width: Signal<f32>,
}

impl TeamSurface {
    pub(crate) fn new(desk: Desk, gh: github::Open) -> Self {
        Self {
            desk,
            gh,
            tab: signal(TeamTab::Members),
            focused_member: signal(None),
            auto_opened_tasks: stored(None),
            draft: signal(String::new()),
            board_filter: signal(BoardFilter::All),
            expanded_posts: signal(BTreeSet::new()),
            long_posts: signal(BTreeSet::new()),
            task_draft: signal(String::new()),
            opened_task: signal(None),
            promote_draft: signal(TeamDraft::default()),
            board_seen: signal(None),
            side_width: signal(wide::SIDE),
        }
    }

    fn active_team(desk: Desk) -> Option<(Host, TeamSnapshot)> {
        let (root_host, root_id) = active_team_target(desk)?;
        let snap = root_host.team_for(&root_id)?;
        Some((root_host, snap))
    }
}

/// Whether the panel fills the window, with room for the members beside the one chosen.
fn is_wide(ctx: SurfaceContext) -> bool {
    ctx.presentation.get() == Presentation::Full
}

/// A member's branch when it differs from its own auto-created worktree branch (`<id>`).
fn member_custom_branch(member: &TeamMember) -> Option<&str> {
    let branch = member.branch.as_deref().map(str::trim).filter(|b| !b.is_empty())?;
    (!is_own_worktree_branch(member.session.0.trim(), branch)).then_some(branch)
}

/// Who a member is: its agent, model, custom branch and computer.
fn member_subtitle(member: &TeamMember) -> String {
    dotted([member.agent_name.as_str(), member.model.as_deref().unwrap_or_default(), &member_place(member)])
}

/// Where `member` works. Over its feed that is enough: the bar below says its model and effort.
fn member_place(member: &TeamMember) -> String {
    dotted([member_custom_branch(member).unwrap_or_default(), member.computer.as_str()])
}

fn dotted<const N: usize>(parts: [&str; N]) -> String {
    parts.into_iter().map(str::trim).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{00b7} ")
}

fn resolve_member_host(desk: Desk, root_host: Host, member_host_id: Option<&HostId>) -> Option<Host> {
    match member_host_id {
        Some(id) => desk.host_by_id(id),
        None => Some(root_host),
    }
}

/// The computer that `session`, known to its team on `on`, can be moved from now.
fn moves_from(desk: Desk, root_host: Host, on: Option<&HostId>, session: &SessionId) -> Option<Host> {
    let host = resolve_member_host(desk, root_host, on)?;
    host.session(session).filter(|session| desk.can_move(host, session)).map(|_| host)
}

/// Opens `session` in Main with the panel that moves it, which belongs to it there.
fn open_move(desk: Desk, host: Host, session: &SessionId) {
    desk.open_move(host, session);
    desk.stage().reveal_main_composer();
}

/// The member the docked panel shows in place of its tabs.
fn opened_member(desk: Desk, focused: Signal<Option<FocusedMember>>, ctx: SurfaceContext) -> Option<FocusedMember> {
    let (root_host, _) = active_team_target(desk)?;
    Panel { desk, root_host, focused, presentation: ctx.presentation }.opened()
}

/// How the team is doing in a few words: its Lead, its members, and its tasks.
fn team_line(root_host: Host, team: &TeamSnapshot) -> SharedString {
    let lead = status::lead_member(root_host, team);
    status::team_summary_line(team, lead.as_ref())
}

fn switcher_tab_bar(
    desk: Desk,
    tab_sig: Signal<TeamTab>,
    focused: Signal<Option<FocusedMember>>,
    in_switcher: bool,
    auto_opened_tasks: Stored<Option<SessionId>>,
) -> AnyElement {
    let tab_state = computed(move || {
        TeamSurface::active_team(desk).map_or((0, 0, 0, TasksTabActivity::Quiet), |(host, team)| {
            let lead = status::lead_member(host, &team);
            let needs_you = team.members.iter().filter(|m| m.state == TeamMemberState::NeedsYou).count()
                + usize::from(lead.as_ref().is_some_and(|l| l.state == TeamMemberState::NeedsYou));
            (team.posts.len(), status::left_to_do(&team), needs_you, status::tasks_tab_activity(&team, lead.as_ref()))
        })
    });
    let has_tasks =
        computed(move || TeamSurface::active_team(desk).is_some_and(|(host, _)| host.supports_team_tasks()));
    let compact = !fingers();
    let seg_h = match (compact, in_switcher) {
        (true, true) => 24.0,
        (true, false) => 26.0,
        (false, true) => 30.0,
        (false, false) => 30.0,
    };
    let seg_px = match (compact, in_switcher) {
        (true, true) => 8.0,
        (true, false) => 9.0,
        (false, _) => 10.0,
    };
    let seg_radius = 6.0;
    let icon_size = if compact { if in_switcher { 12.5 } else { 13.0 } } else { 14.0 };
    let text_step = if compact && in_switcher { Type::Micro } else { Type::Meta };
    let slop = touch_hit_slop(seg_h);

    // One sliding `SegmentActive` pill underneath the tabs, measured from each tab's laid-out bounds.
    let track_left = signal(0.0_f32);
    let frames = signal([(0.0_f32, 0.0_f32); 3]);
    let slide_x = animated_value(0.0_f32);
    let last_tab = std::cell::Cell::new(None::<TeamTab>);
    let tab_index = |which: TeamTab| match which {
        TeamTab::Members => 0usize,
        TeamTab::Board => 1usize,
        TeamTab::Tasks => 2usize,
    };

    effect(move || {
        let current = tab_sig.get();
        let idx = tab_index(current);
        let (x, w) = frames.get()[idx];
        let origin = track_left.get();
        if w <= 0.0 {
            return;
        }
        let target = (x - origin - 2.0).max(0.0);
        let switched = last_tab.replace(Some(current)).is_some_and(|prev| prev != current);
        if !switched || reduce_motion() {
            slide_x.set(target);
        } else {
            drop(spawn(async move {
                let _ = slide_x.timing(target, SINK, Easing::EaseInOut).await;
            }));
        }
    });

    let active_pill_w = computed(move || frames.get()[tab_index(tab_sig.get())].1);
    let indicator = view()
        .absolute()
        .top(px(2.0))
        .bottom(px(2.0))
        .left(px(2.0))
        .pointer_events(PointerEvents::None)
        .rounded(px(seg_radius))
        .bg(crate::ui::paint::SEGMENT_ACTIVE)
        .shadow_sm()
        .style_with(move |s| {
            let w = active_pill_w.get();
            if w > 0.0 { s.w(px(w)).opacity(1.0) } else { s.w(px(0.0)).opacity(0.0) }
        })
        .bind_translate_x(&slide_x);

    let seg = move |which: TeamTab, title: Tr, glyph: Icon, idx: u16| {
        let active = move || tab_sig.get() == which;
        let slot = tab_index(which);
        let count = move || match which {
            TeamTab::Members => 0,
            TeamTab::Board => tab_state.get().0,
            TeamTab::Tasks => tab_state.get().1,
        };
        let task_activity = move || if which == TeamTab::Tasks { tab_state.get().3 } else { TasksTabActivity::Quiet };
        let attention_dot = (which == TeamTab::Members).then(|| {
            when(
                move || tab_state.get().2 > 0,
                || {
                    view()
                        .size(px(6.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .accessibility_elements_hidden(true)
                        .bg(crate::ui::paint::ATTENTION)
                },
            )
        });
        let spoken = move || {
            let base = tr(title.0);
            match which {
                TeamTab::Members => {
                    let n = tab_state.get().2;
                    if n > 0 {
                        let attn = tr_args_string("app.sessions_team.n_needs_you", &[("n", &n)]);
                        Some(SharedString::from(format!("{base}, {attn}")))
                    } else {
                        Some(base)
                    }
                }
                TeamTab::Board => {
                    let n = count();
                    if n > 0 { Some(SharedString::from(format!("{base}, {n}"))) } else { Some(base) }
                }
                TeamTab::Tasks => {
                    let n = count();
                    let state = match task_activity() {
                        TasksTabActivity::NeedsYou => Some(tr("app.sessions_team.needs_you")),
                        TasksTabActivity::Running => Some(tr("app.sessions_team.working")),
                        TasksTabActivity::Quiet => None,
                    };
                    match (n > 0, state) {
                        (true, Some(s)) => Some(SharedString::from(format!("{base}, {n}, {s}"))),
                        (true, None) => Some(SharedString::from(format!("{base}, {n}"))),
                        (false, Some(s)) => Some(SharedString::from(format!("{base}, {s}"))),
                        (false, None) => Some(base),
                    }
                }
            }
        };
        tab()
            .z_index(1)
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .h(px(seg_h))
            .px(px(seg_px))
            .rounded(px(seg_radius))
            .when(!is_desktop(), |t| t.min_w(px(touch_target())).hit_slop(slop))
            .transition_colors()
            .duration(INSTANT)
            .ease_out()
            .focus_visible(focus_ring)
            .hover(|h| h.text_color(crate::ui::paint::FOREGROUND))
            .style_with(move |s| {
                if active() {
                    let fallback_bg = active_pill_w.get() <= 0.0;
                    let s = s.text_color(crate::ui::paint::FOREGROUND);
                    if fallback_bg { s.bg(crate::ui::paint::SEGMENT_ACTIVE).shadow_sm() } else { s }
                } else {
                    s.text_color(crate::ui::paint::MUTED_FG)
                }
            })
            .on_layout(move |bounds: &Bounds<Points>| {
                let next = (bounds.origin.x.0, bounds.size.width.0);
                let prev = frames.get_untracked()[slot];
                if (prev.0 - next.0).abs() > 0.5 || (prev.1 - next.1).abs() > 0.5 {
                    frames.update(|all| all[slot] = next);
                }
            })
            .test_id(match which {
                TeamTab::Members => "team-tab-roster",
                TeamTab::Board => "team-tab-board",
                TeamTab::Tasks => "team-tab-tasks",
            })
            .selected(active)
            .accessibility_label(spoken)
            .on_press(move || {
                auto_opened_tasks.replace(None);
                focused.set(None);
                tab_sig.set(which);
            })
            .nav_focus_scoped(NavZone::Stage, 0, 160 + idx, false, move || {
                auto_opened_tasks.replace(None);
                focused.set(None);
                tab_sig.set(which);
                true
            })
            .child(icon(glyph, icon_size))
            .child(
                label(title, text_step)
                    .number_of_lines(1)
                    .font_weight(FontWeight::MEDIUM)
                    .style_when(active, |s| s.font_weight(STRONG)),
            )
            .child(attention_dot)
            .child(when(
                move || task_activity() != TasksTabActivity::Quiet,
                move || {
                    view()
                        .size(px(6.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .accessibility_elements_hidden(true)
                        .bg(move || match task_activity() {
                            TasksTabActivity::NeedsYou => ink(Ink::Attention),
                            TasksTabActivity::Running => ink(Ink::Live),
                            TasksTabActivity::Quiet => theme().muted_foreground,
                        })
                        .test_id("team-tab-tasks-live")
                },
            ))
            .child(when(
                move || count() > 0,
                move || {
                    label(move || SharedString::from(count().to_string()), Type::Micro)
                        .tabular_nums()
                        .style_when(move || task_activity() != TasksTabActivity::Quiet, |s| s.font_weight(STRONG))
                        .text_color(move || match task_activity() {
                            TasksTabActivity::Running => ink(Ink::Live),
                            TasksTabActivity::NeedsYou => ink(Ink::AttentionText),
                            TasksTabActivity::Quiet => theme().muted_foreground,
                        })
                },
            ))
    };

    tabs()
        .orientation(Some(Axis::Horizontal))
        .accessibility_label(|| Some(tr("app.sessions_team.team")))
        .relative()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(if in_switcher { 7.0 } else { 8.0 }))
        .when(!in_switcher, |track| {
            track.bg(crate::ui::paint::SEGMENT).border(px(0.5)).border_color(|| theme().border.opacity(0.65))
        })
        .on_layout(move |bounds: &Bounds<Points>| {
            let x = bounds.origin.x.0;
            if (track_left.get_untracked() - x).abs() > 0.5 {
                track_left.set(x);
            }
        })
        .child(indicator)
        .child(seg(TeamTab::Members, Tr("app.sessions_team.team"), Icon::People, 0))
        .child(seg(TeamTab::Board, Tr("app.sessions_team.board"), Icon::Comment, 1))
        .child(when(move || has_tasks.get(), move || seg(TeamTab::Tasks, Tr("app.sessions_team.tasks"), Icon::Plan, 2)))
        .into_element()
}

fn member_status_mark_of(tone: TreeTone) -> AnyElement {
    let slot = view().w(px(16.0)).h(px(18.0)).items_center().justify_center().flex_shrink_0();
    match tone {
        TreeTone::Running => slot.child(crisp_ring(Ink::Live, 12.0)).into_element(),
        TreeTone::Attention => {
            slot.child(view().size(px(8.0)).rounded_full().bg(crate::ui::paint::ATTENTION)).into_element()
        }
        TreeTone::Idle => {
            slot.child(view().size(px(7.0)).rounded_full().bg(|| theme().muted_foreground.opacity(0.5))).into_element()
        }
        TreeTone::QuietDone => {
            slot.text_color(|| theme().muted_foreground.opacity(0.8)).child(icon(Icon::Check, 13.0)).into_element()
        }
        TreeTone::Done => slot.text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 13.0)).into_element(),
        TreeTone::Failed => {
            slot.text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::Close, 13.0)).into_element()
        }
    }
}

fn member_status_mark_for(member: &TeamMember, team: &TeamSnapshot, is_lead: bool) -> AnyElement {
    member_status_mark_of(status::member_row_tone(member, team, is_lead))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PillTone {
    Neutral,
    Live,
    Review,
    Done,
    Danger,
}

pub(super) fn pill_chip(text_val: SharedString, tone: PillTone) -> View {
    let (bg, fg, strong) = match tone {
        PillTone::Live => (crate::ui::paint::LIVE_WASH, crate::ui::paint::LIVE, true),
        PillTone::Review => (crate::ui::paint::ATTENTION_WASH, crate::ui::paint::ATTENTION_TEXT, true),
        PillTone::Done => (crate::ui::paint::SUCCESS_WASH, crate::ui::paint::SUCCESS, true),
        PillTone::Danger => (crate::ui::paint::DANGER_WASH, crate::ui::paint::DESTRUCTIVE, true),
        PillTone::Neutral => (crate::ui::paint::MUTED, crate::ui::paint::MUTED_FG, false),
    };
    let text = label(text_val, Type::Micro).number_of_lines(1).text_color(fg);
    let text = if strong { text.font_weight(STRONG) } else { text.font_weight(FontWeight::MEDIUM) };
    view().flex_shrink_0().max_w(relative(1.0)).px_1p5().py(px(1.5)).rounded(px(5.0)).bg(bg).child(text)
}

/// Shared 4pt segmented task progress bar used in both the Team and Tasks summary headers.
pub(super) fn task_progress_bar(done: usize, review: usize, doing: usize, todo: usize) -> View {
    let seg = |count: usize, color: fn() -> AdaptiveColor| {
        (count > 0).then(|| view().flex_grow(count as f32).h_full().rounded_full().bg(color))
    };
    let rest = (todo > 0).then(|| view().flex_grow(todo as f32).h_full());
    view()
        .w_full()
        .h(px(4.0))
        .rounded_full()
        .bg(crate::ui::paint::BORDER)
        .flex_row()
        .gap(px(1.5))
        .overflow_hidden()
        .accessibility_elements_hidden(true)
        .child(seg(done, crate::ui::paint::SUCCESS))
        .child(seg(review, crate::ui::paint::ATTENTION))
        .child(seg(doing, crate::ui::paint::LIVE))
        .child(rest)
}

/// Live finite background jobs for `member` (excluding long-lived `monitor` watches and `daemon`
/// tasks, matching `icebow_proto::notice::has_background_tasks`).
fn live_background_steps(member: &TeamMember) -> Vec<TreeStep> {
    const MAX_SHOWN: usize = 6;
    member
        .tasks
        .iter()
        .filter(|task| icebow_proto::notice::has_background_tasks(std::slice::from_ref(task)))
        .filter_map(|task| {
            let text = if task.name.trim().is_empty() { task.says.trim() } else { task.name.trim() };
            (!text.is_empty()).then(|| TreeStep {
                kind: icebow_proto::StepSubagent::infer_step_kind(text),
                text: SharedString::from(text.to_owned()),
                status: if task.state == TaskState::Running { TreeStepStatus::Running } else { TreeStepStatus::Done },
            })
        })
        .take(MAX_SHOWN)
        .collect()
}

fn member_tree_steps(member: &TeamMember) -> Vec<TreeStep> {
    let live_tasks = live_background_steps(member);
    if !live_tasks.is_empty() {
        return live_tasks;
    }
    let line = member
        .request_title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!member.activity.trim().is_empty()).then_some(member.activity.as_str()));
    if let Some(line) = line
        && status::member_is_display_active(member)
    {
        return vec![TreeStep {
            kind: icebow_proto::StepSubagent::infer_step_kind(line),
            text: SharedString::from(line.to_owned()),
            status: TreeStepStatus::Running,
        }];
    }
    Vec::new()
}

fn member_meta_items(member: &TeamMember) -> Vec<AnyElement> {
    let mut parts: Vec<SharedString> = Vec::new();
    let provider_label = match (member.agent_name.trim(), member.model.as_deref().map(str::trim)) {
        ("", Some(model)) if !model.is_empty() => Some(model.to_owned()),
        (agent, Some(model)) if !agent.is_empty() && !model.is_empty() => Some(format!("{agent} \u{00b7} {model}")),
        (agent, _) if !agent.is_empty() => Some(agent.to_owned()),
        _ => None,
    };
    if let Some(p) = provider_label {
        parts.push(SharedString::from(p));
    }
    if let Some(branch) = member_custom_branch(member) {
        parts.push(SharedString::from(branch.to_owned()));
    }
    if !member.computer.trim().is_empty() {
        parts.push(SharedString::from(member.computer.clone()));
    }
    let mut els: Vec<AnyElement> = Vec::with_capacity(parts.len() * 2);
    for (i, part) in parts.into_iter().enumerate() {
        if i > 0 {
            els.push(tree_meta_text(SharedString::from("\u{00b7}")).into_element());
        }
        els.push(tree_meta_text(part).into_element());
    }
    els
}

/// How wide the board's posts and its field get.
const BOARD_COLUMN: f32 = 660.0;

/// Shared frosted translucent footer dock hosting the Board and Tasks composers so both blend
/// smoothly over plain or photo-backed Stage surfaces.
pub(super) fn frosted_composer_dock(content: impl IntoElement) -> View {
    view()
        .flex_shrink_0()
        .border_t(px(0.5))
        .border_color(crate::ui::paint::BORDER)
        .bg(|| blur_tint(0.84))
        .backdrop_blur(px(20.0))
        .items_center()
        .child(view().w_full().max_w(px(BOARD_COLUMN)).px_3p5().pt_2().pb_3().child(content))
}

/// The words and icons of a line the person writes to the whole team, and the names tests find it
/// by.
pub(super) struct Entry {
    pub asks: &'static str,
    pub spoken: &'static str,
    pub send: &'static str,
    pub lead_icon: Option<Icon>,
    pub send_icon: Option<Icon>,
    pub multiline: bool,
    pub test_ids: [&'static str; 2],
}

impl Entry {
    pub(super) fn field(self, draft: Signal<String>, send: impl Fn() + Copy + 'static) -> View {
        let input_ref = element_ref();
        let leading = self.lead_icon.map(|glyph| {
            let touch = fingers();
            let size = if touch { 30.0 } else { 24.0 };
            let slop = touch_hit_slop(size);
            let scale = press_scale(true);
            let spoken = self.spoken;
            let written = move || draft.with(|text| !text.trim().is_empty());
            let trigger = move || {
                if draft.with_untracked(|text| text.trim().is_empty()) {
                    input_ref.focus();
                } else {
                    send();
                }
            };
            nsh_base::button()
                .test_id(&format!("{}-lead", self.test_ids[0]))
                .focusable(false)
                .size(px(size))
                .when(!is_desktop(), |b| b.hit_slop(slop))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .transition_all()
                .duration(INSTANT)
                .ease_out()
                .active(move |s| s.scale(scale))
                .style_when(written, |s| s.bg(crate::ui::paint::LIVE_WASH).text_color(crate::ui::paint::LIVE))
                .style_when(move || !written(), |s| s.text_color(crate::ui::paint::MUTED_FG))
                .hover(|s| s.bg(crate::ui::paint::MUTED).text_color(crate::ui::paint::FOREGROUND))
                .focus_visible(focus_ring)
                .accessibility_label(move || Some(tr(spoken)))
                .on_press(trigger)
                .child(icon(glyph, 14.0))
        });
        self.field_with(draft, send, leading, move |el| {
            el.element_ref(&input_ref)
                .on_change(move |v: &str| draft.set(v.to_owned()))
                .on_submit(move |_: &str| send())
        })
    }

    pub(super) fn field_with(
        self,
        draft: Signal<String>,
        send: impl Fn() + Copy + 'static,
        leading: Option<impl IntoElement>,
        configure: impl FnOnce(nsh_core::element::Input) -> nsh_core::element::Input,
    ) -> View {
        let touch = fingers();
        let spoken = self.spoken;
        let [input_id, send_id] = self.test_ids;
        let written = move || draft.with(|draft| !draft.trim().is_empty());
        let has_custom_lead = leading.is_some();
        let lead = match leading {
            Some(custom) => Some(view().flex_shrink_0().when(self.multiline, |v| v.mb(px(2.0))).child(custom)),
            None => self.lead_icon.map(|glyph| {
                view()
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .accessibility_elements_hidden(true)
                    .child(icon(glyph, 14.0))
            }),
        };
        let commit_size = if touch { Size::Md } else { Size::Sm };
        let commit = match self.send_icon {
            Some(glyph) => icon_text_button(Variant::Primary, commit_size, glyph, Tr(self.send)),
            None => button(Variant::Primary, commit_size, Tr(self.send)),
        }
        .disabled(move || !written())
        .test_id(send_id)
        .accessibility_label(move || Some(tr(spoken)))
        .on_press(send)
        .nav_focus_scoped_when(NavZone::Stage, 4, 0, false, written, move || {
            send();
            true
        });

        let base_h = if touch { 36.0 } else { 28.0 };
        let mut field = input()
            .flex_1()
            .min_w(px(0.0))
            .bg(|| theme().card.opacity(0.0))
            .border(px(0.0))
            .text_size(px(if touch { 16.0 } else { Type::Step.size() }))
            .text_color(crate::ui::paint::FOREGROUND)
            .placeholder(Tr(self.asks))
            .placeholder_color(|| color(theme().muted_foreground))
            .caret_color(|| color(theme().ring))
            .label(Tr(spoken))
            .return_key_type(ReturnKeyType::Send)
            .submit_behavior(SubmitBehavior::Submit)
            .value(move || draft.get())
            .test_id(input_id);

        field = if self.multiline {
            field.multiline(true).min_h(px(base_h)).max_h(px(112.0)).py(px(if touch { 6.0 } else { 4.0 }))
        } else {
            field.h(px(base_h))
        };
        let field = configure(field);

        let pl = if has_custom_lead {
            6.0
        } else if self.lead_icon.is_some() {
            10.0
        } else {
            11.0
        };
        let box_row = view()
            .flex_row()
            .gap_1p5()
            .pl(px(pl))
            .pr(px(5.0))
            .py(px(if touch { 5.0 } else { 4.0 }))
            .rounded(crate::ui::paint::CORNER_MD)
            .bg(crate::ui::paint::CARD)
            .border_1()
            .border_color(crate::ui::paint::BORDER)
            .focus_within(|s| s.border_color(crate::ui::paint::RING));
        let box_row = if self.multiline { box_row.items_end() } else { box_row.items_center() };
        box_row.child(lead).child(field).child(commit)
    }
}

fn render_unpaired_remote_member(
    team: &TeamSnapshot,
    member: &TeamMember,
    tab: Signal<TeamTab>,
    focused: Signal<Option<FocusedMember>>,
) -> AnyElement {
    let chips = member_meta_items(member);
    let name = member_display_name(member);
    let computer_name = if member.computer.trim().is_empty() {
        tr_string("app.sessions_team.another_computer")
    } else {
        member.computer.trim().to_owned()
    };
    let note = tr_args_string(
        "app.sessions_team.name_id_runs_on_computer_name_which_is_p_2",
        &[
            ("name", &name),
            ("id", &member.session.0),
            ("computer_name", &computer_name),
            ("computer_name", &computer_name),
        ],
    );
    let latest = member
        .request_title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!member.activity.trim().is_empty()).then_some(member.activity.as_str()))
        .map_or_else(|| member_state_label(member.state).to_string(), str::to_owned)
        .to_owned();
    view()
        .flex_1()
        .p_4()
        .gap_3()
        .test_id("team-member-remote-card")
        .child(
            view()
                .p_3()
                .rounded(crate::ui::paint::CORNER_MD)
                .bg(crate::ui::paint::CARD)
                .border_1()
                .border_color(crate::ui::paint::BORDER)
                .gap_2()
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(member_status_mark_for(member, team, false))
                        .child(label(name, Type::Step).font_weight(STRONG).flex_shrink(1.0).min_w(px(0.0)))
                        .child(
                            label(format!("@{}", member.session.0), Type::Micro)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .children(chips),
                )
                .child(label(latest, Type::Meta).text_pretty().text_color(crate::ui::paint::FOREGROUND))
                .children({
                    let steps = live_background_steps(member);
                    let tone = status::member_row_tone(member, team, false);
                    (!steps.is_empty()).then(|| step_rail_list(steps, tone))
                })
                .child(label(note, Type::Micro).text_pretty().text_color(crate::ui::paint::MUTED_FG))
                .child(
                    view().flex_row().pt_1().child(
                        button(Variant::Default, Size::Sm, Tr("app.sessions_team.open_board_to_mention"))
                            .test_id("team-member-open-board")
                            .on_press(move || {
                                focused.set(None);
                                tab.set(TeamTab::Board);
                            }),
                    ),
                ),
        )
        .into_element()
}

/// The team's name and how it is doing, over the panel when it fills the window.
fn team_title(desk: Desk) -> AnyElement {
    let team = computed(move || TeamSurface::active_team(desk));
    let title = move || {
        let named = team.with(|team| team.as_ref().map(|(_, snap)| snap.title.trim().to_owned()));
        SharedString::from(
            named.filter(|title| !title.is_empty()).unwrap_or_else(|| tr_string("app.sessions_team.team")),
        )
    };
    let summary =
        move || team.with(|team| team.as_ref().map(|(host, snap)| team_line(*host, snap)).unwrap_or_default());
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .pl_1p5()
        .child(label(title, Type::Meta).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(
            label(summary, Type::Micro)
                .number_of_lines(1)
                .flex_shrink(GIVES_WAY)
                .min_w(px(0.0))
                .text_color(crate::ui::paint::MUTED_FG),
        )
        .into_element()
}

impl Surface for TeamSurface {
    fn spec(&self) -> SurfaceSpec {
        let desk = self.desk;
        SurfaceSpec {
            id: SurfaceId::team(),
            scope: SurfaceScope::Host,
            title: computed(move || tr("app.sessions_team.team")),
            close_label: computed(|| tr("app.sessions_team.close_team_panel")),
            icon: Icon::People,
            symbol: "person.2",
            min_width: 360.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || active_team_target(desk).is_some() || desk.team_setup_target().is_some()),
            badge: computed(move || {
                let (host, snap) = Self::active_team(desk)?;
                let lead = status::lead_member(host, &snap);
                if status::team_any_needs_you(&snap, lead.as_ref()) {
                    Some(SurfaceBadge::Attention)
                } else if status::team_any_working(&snap, lead.as_ref()) {
                    Some(SurfaceBadge::Live)
                } else if !snap.members.is_empty() {
                    Some(SurfaceBadge::Count(snap.members.len()))
                } else {
                    let left = status::left_to_do(&snap);
                    (left > 0).then_some(SurfaceBadge::Count(left))
                }
            }),
        }
    }

    fn active_tab_content(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        if is_wide(ctx)
            || opened_member(self.desk, self.focused_member, ctx).is_some()
            || active_team_target(self.desk).is_none()
        {
            return None;
        }
        let desk = self.desk;
        let tab = self.tab;
        let focused = self.focused_member;
        let auto_opened_tasks = self.auto_opened_tasks;
        Some(untracked(move || switcher_tab_bar(desk, tab, focused, true, auto_opened_tasks)))
    }

    /// The way back from an opened member, which has no place in the switcher's tab.
    fn needs_sub_header(&self, ctx: SurfaceContext) -> bool {
        !is_wide(ctx) && opened_member(self.desk, self.focused_member, ctx).is_some()
    }

    fn header_leading(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        let focused = self.focused_member;
        let desk = self.desk;
        let tab = self.tab;
        let auto_opened_tasks = self.auto_opened_tasks;
        Some(
            dynamic(move || {
                if active_team_target(desk).is_none() && desk.team_setup_target().is_some() {
                    return view()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .gap_1p5()
                        .pl_1p5()
                        .child(view().text_color(crate::ui::paint::LIVE).child(icon(Icon::People, 13.5)))
                        .child(label(Tr("app.sessions_team.start_a_team"), Type::Meta).font_weight(STRONG))
                        .into_element();
                }
                if is_wide(ctx) {
                    return untracked(|| team_title(desk));
                }
                if let Some(fm) = opened_member(desk, focused, ctx) {
                    let member_title = fm.title.clone();
                    let (lookup_sid, on) = (fm.session.clone(), fm.host.clone());
                    let from =
                        computed(move || moves_from(desk, active_team_target(desk)?.0, on.as_ref(), &lookup_sid));
                    let moved_sid = stored(fm.session.clone());
                    let lookup_sid = fm.session;
                    let subtitle =
                        computed(move || {
                            Self::active_team(desk)
                                .and_then(|(host, s)| {
                                    s.members.iter().find(|m| m.session == lookup_sid).cloned().or_else(|| {
                                        (s.root == lookup_sid).then(|| status::lead_member(host, &s)).flatten()
                                    })
                                })
                                .map(|m| SharedString::from(member_place(&m)))
                                .unwrap_or_default()
                        });
                    return view()
                        .flex_row()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .gap_1p5()
                        .child(
                            small_icon_button(Icon::ChevronLeft, || tr("app.sessions_team.back_to_team"))
                                .test_id("team-member-back")
                                .on_press(move || focused.set(None)),
                        )
                        .child(
                            label(member_title, Type::Meta)
                                .font_weight(STRONG)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0)),
                        )
                        .child(
                            label(move || subtitle.get(), Type::Micro)
                                .number_of_lines(1)
                                .flex_shrink(GIVES_WAY)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .child(view().flex_1())
                        .child(when(
                            move || from.get().is_some(),
                            move || {
                                small_icon_button(Icon::MoveTo, || tr("app.moving.move_to_ellipsis"))
                                    .test_id("team-member-move")
                                    .on_press(move || {
                                        if let Some(host) = from.get_untracked() {
                                            open_move(desk, host, &moved_sid.get());
                                        }
                                    })
                            },
                        ))
                        .into_element();
                }
                untracked(move || switcher_tab_bar(desk, tab, focused, false, auto_opened_tasks))
            })
            .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let gh = self.gh;
        let tab = self.tab;
        let focused = self.focused_member;
        let field = ctx.field;
        let drafts = self.draft;
        let (board_filter, expanded_posts, long_posts) = (self.board_filter, self.expanded_posts, self.long_posts);
        let (task_draft, opened_task, promote_draft, auto_opened_tasks) =
            (self.task_draft, self.opened_task, self.promote_draft, self.auto_opened_tasks);
        let team = computed(move || Self::active_team(desk));
        let setup_target = computed(move || desk.team_setup_target());
        let opened = stored(None::<SessionId>);
        let reveal_post: Signal<Option<(u64, u64)>> = signal(None);
        effect(move || {
            if active_team_target(desk).is_some() {
                untracked(|| {
                    desk.clear_team_setup();
                    promote_draft.set(TeamDraft::default());
                });
            }
        });
        effect(move || {
            let outcome = team.with(|team| {
                let (host, snap) = team.as_ref()?;
                let has_tasks = host.supports_team_tasks();
                let first_open = opened.with(|opened| opened.as_ref() != Some(&snap.root));
                if first_open {
                    let next = untracked(|| tab.get().opening(snap, has_tasks));
                    let auto_tasks = (next == TeamTab::Tasks && snap.members.is_empty() && snap.tasks.is_empty())
                        .then(|| snap.root.clone());
                    return Some((Some(snap.root.clone()), next, Some(auto_tasks)));
                }
                let should_advance = auto_opened_tasks.with(|slot| slot.as_ref() == Some(&snap.root))
                    && !snap.members.is_empty()
                    && untracked(|| {
                        tab.get() == TeamTab::Tasks
                            && opened_task.with(Option::is_none)
                            && task_draft.with(|d| d.trim().is_empty())
                    });
                if should_advance {
                    return Some((None, TeamTab::Members, Some(None)));
                }
                None
            });
            if let Some((new_root, next_tab, next_auto)) = outcome {
                let preserve_jump = new_root.as_ref().is_some_and(|root| ctx.stage.has_pending_team_board_open(root));
                if let Some(root) = new_root {
                    opened.replace(Some(root));
                    opened_task.set(None);
                    board_filter.set(BoardFilter::All);
                    expanded_posts.set(BTreeSet::new());
                    long_posts.set(BTreeSet::new());
                }
                if !preserve_jump {
                    if let Some(auto_state) = next_auto {
                        auto_opened_tasks.replace(auto_state);
                    }
                    tab.set(next_tab);
                }
            }
        });
        effect(move || {
            let Some(root) = team.with(|team| team.as_ref().map(|(_, snap)| snap.root.clone())) else {
                return;
            };
            if let Some(req) = ctx.stage.take_team_board_open_request(&root) {
                auto_opened_tasks.replace(None);
                untracked(|| {
                    batch(|| {
                        focused.set(None);
                        board_filter.set(BoardFilter::All);
                        tab.set(TeamTab::Board);
                        reveal_post.set(Some(req));
                    });
                });
            }
        });
        let panel = move |root_host| Panel { desk, root_host, focused, presentation: ctx.presentation };
        let board_showing = computed(move || {
            if is_wide(ctx) || !ctx.active.get() || tab.get() != TeamTab::Board {
                return None;
            }
            let filter = board_filter.get();
            team.with(|team| {
                let (root_host, snap) = team.as_ref()?;
                if panel(*root_host).opened().is_some() {
                    return None;
                }
                let posts = snap.posts.iter().filter(|post| filter.shows(post)).map(|post| post.seq);
                Some((snap.root.clone(), posts.collect::<BTreeSet<_>>()))
            })
        });
        effect(move || {
            ctx.stage.set_team_board_showing(board_showing.get());
        });
        cleanup(move || {
            ctx.stage.set_team_board_showing(None);
        });
        // Updates arrive for as long as a member works. Only a change of what is shown builds the
        // panel again: a member's feed keeps its scroll, and a post its words.
        let shown = computed(move || {
            team.with(|team| {
                let Some((root_host, snap)) = team else {
                    return match setup_target.get() {
                        Some((host, sid)) => Shown::Setup(host, sid),
                        None => Shown::Loading(active_team_target(desk)),
                    };
                };
                let member = panel(*root_host)
                    .opened()
                    .filter(|fm| fm.session == snap.root || snap.members.iter().any(|m| m.session == fm.session));
                match (member, tab.get()) {
                    (Some(fm), _) => match resolve_member_host(desk, *root_host, fm.host.as_ref()) {
                        Some(host) => Shown::Member(host, fm),
                        None => Shown::Unpaired(fm.session),
                    },
                    (None, TeamTab::Members) => Shown::Roster(*root_host, snap.root.clone()),
                    (None, TeamTab::Board) => Shown::Board(*root_host, snap.root.clone()),
                    (None, TeamTab::Tasks) => Shown::Tasks(*root_host, snap.root.clone()),
                }
            })
        });
        effect(move || {
            let hide = team.with(|team| {
                let (Some((root_host, snap)), Some(fm)) = (team, focused.get()) else { return false };
                let missing = fm.session != snap.root && !snap.members.iter().any(|m| m.session == fm.session);
                missing || panel(*root_host).in_main(&fm.session, fm.host.as_ref()) != InMain::No
            });
            if hide {
                focused.set(None);
            }
        });
        // One that moves while it is open here is followed to the computer it goes on at.
        effect(move || {
            let went = team.with(|team| {
                let ((root_host, snap), fm) = (team.as_ref()?, focused.get()?);
                let host = snap.members.iter().find(|m| m.session == fm.session)?.host.clone();
                (host != fm.host).then_some((*root_host, FocusedMember { host, ..fm.clone() }, fm.host))
            });
            let Some((root_host, fm, was)) = went else { return };
            let at = |host: Option<&HostId>| untracked(|| resolve_member_host(desk, root_host, host));
            if let Some((from, to)) = at(was.as_ref()).zip(at(fm.host.as_ref())) {
                desk.reply_goes_to(&fm.session, from, to);
            }
            focused.set(Some(fm));
        });
        // What was written here to a member goes along to Main once that shows it instead.
        let shown_in_main = computed(move || {
            team.with(|team| {
                let (root_host, snap) = team.as_ref()?;
                if panel(*root_host).in_main(&snap.root, None) != InMain::No {
                    return Some((*root_host, snap.root.clone()));
                }
                let member = snap.members.iter().find(|m| panel(*root_host).member_in_main(m) != InMain::No)?;
                Some((resolve_member_host(desk, *root_host, member.host.as_ref())?, member.session.clone()))
            })
        });
        effect(move || {
            if let Some((host, session)) = shown_in_main.get() {
                desk.move_reply_to_line(host, &session);
            }
        });
        let wide = computed(move || is_wide(ctx) && team.with(Option::is_some));
        let presentation = ctx.presentation;
        let beside =
            Wide { desk, gh, team, tab, focused, presentation, board_seen: self.board_seen, width: self.side_width };
        beside.keep_chosen(wide);
        beside.keep_seen();
        let chosen = dynamic(move || {
            let shown = shown.get();
            untracked(move || match shown {
                Shown::Setup(host, root) => setup::render_team_setup(desk, host, root, task_draft, promote_draft),
                Shown::Loading(target) => loading_team(target).into_element(),
                Shown::Member(host, fm) => {
                    let feed = opened_feed(desk, host, fm.session.clone(), field, gh, true);
                    let reply = reply_bar(desk, host, fm.session);
                    view().flex_1().min_h(px(0.0)).test_id("team-member-feed").child(feed).child(reply).into_element()
                }
                Shown::Unpaired(session) => dynamic(move || {
                    let found = team.with(|team| {
                        let (_, snap) = team.as_ref()?;
                        let member = snap.members.iter().find(|m| m.session == session)?.clone();
                        Some((snap.clone(), member))
                    });
                    match found {
                        Some((snap, member)) => {
                            untracked(move || render_unpaired_remote_member(&snap, &member, tab, focused))
                        }
                        None => view().into_element(),
                    }
                })
                .into_element(),
                Shown::Roster(host, root) => render_team_roster(panel(host), gh, latest(team, root), tab),
                Shown::Board(root_host, root) => {
                    let board = Board {
                        panel: panel(root_host),
                        stage: ctx.stage,
                        draft: drafts,
                        filter: board_filter,
                        expanded: expanded_posts,
                        long_posts,
                        reveal_post,
                    };
                    board.show(latest(team, root))
                }
                Shown::Tasks(host, root) => {
                    let tasks = Tasks { panel: panel(host), draft: task_draft, opened: opened_task };
                    tasks.show(latest(team, root))
                }
            })
        });
        // Filling the window only adds the list and heading around what is shown, which stays as it is.
        let book_hinge = when(
            move || wide.get(),
            || crate::ui::fold_gutter("team-book-hinge", || crate::ui::fold_posture().hinge_width()),
        );
        view()
            .flex_1()
            .min_h(px(0.0))
            .flex_row()
            .child(when(move || wide.get(), move || beside.side(ctx.stage)))
            .child(book_hinge)
            .child(
                view().flex_1().min_w(px(0.0)).child(when(move || wide.get(), move || beside.heading())).child(chosen),
            )
            .into_element()
    }
}

/// What the Team panel has built, changed only by going somewhere else in it.
#[derive(Clone, PartialEq)]
enum Shown {
    Setup(Host, SessionId),
    Loading(Option<(Host, SessionId)>),
    Member(Host, FocusedMember),
    Unpaired(SessionId),
    Roster(Host, SessionId),
    Board(Host, SessionId),
    Tasks(Host, SessionId),
}

/// A team that is on its way, or that could not be read.
fn loading_team(target: Option<(Host, SessionId)>) -> View {
    let gave_up = {
        let target = target.clone();
        computed(move || target.as_ref().is_some_and(|(host, root)| host.gave_up_on_team(root)))
    };
    let loading = when(
        move || !gave_up.get(),
        || label(Tr("app.sessions_team.loading_team"), Type::Meta).text_color(crate::ui::paint::MUTED_FG),
    );
    view()
        .flex_1()
        .p_4()
        .items_center()
        .justify_center()
        .child(loading)
        .children(target.map(|(host, root)| unread_team(host, root)))
}

/// Says that the team led by `root` could not be read once the app gave up on it, with a button to
/// try again.
fn unread_team(host: Host, root: SessionId) -> impl IntoElement {
    let root = stored(root);
    when(
        move || root.with(|root| host.gave_up_on_team(root)),
        move || {
            let again = move || root.with(|root| host.read_team_anew(root));
            view()
                .p_4()
                .gap_3()
                .items_center()
                .test_id("team-unread")
                .child(
                    label(Tr("host.could_not_read_the_team_board"), Type::Meta)
                        .text_center()
                        .text_pretty()
                        .text_color(crate::ui::paint::MUTED_FG),
                )
                .child(
                    button(Variant::Default, Size::Sm, Tr("common.try_again"))
                        .test_id("team-read-again")
                        .on_press(again)
                        .nav_focus_scoped(NavZone::Stage, 3, 0, false, move || {
                            again();
                            true
                        }),
                )
        },
    )
}

/// The newest snapshot of the team led by `root`, holding the last one while the panel moves on to
/// another team.
fn latest(team: Memo<Option<(Host, TeamSnapshot)>>, root: SessionId) -> impl Fn() -> TeamSnapshot + Copy + 'static {
    let first = team.with_untracked(|team| team.as_ref().map(|(_, snap)| snap.clone()));
    let kept = stored(first.unwrap_or_else(|| TeamSnapshot {
        root,
        title: String::new(),
        members: Vec::new(),
        posts: Vec::new(),
        newest_post: 0,
        tasks: Vec::new(),
        wakes_paused: false,
        updated_ms: 0,
    }));
    move || {
        team.with(|team| {
            if let Some((_, snap)) = team
                && kept.with(|kept| kept.root == snap.root)
            {
                kept.replace(snap.clone());
            }
        });
        kept.get()
    }
}

/// Loads team snapshots and automatically opens the Team panel on wide windows whenever the
/// currently open session belongs to a team (without reopening if the user manually closes it).
pub(super) fn sync_team(desk: Desk) {
    let stage = desk.stage();
    let last_auto_team = stored(None::<(std::path::PathBuf, SessionId)>);
    let was_wide = std::cell::Cell::new(false);
    effect(move || {
        if !stage.is_surface_open(&SurfaceId::team()) {
            untracked(|| desk.clear_team_setup());
        }
    });
    let missing = computed(move || {
        let (root_host, root_id) = active_team_target(desk)?;
        Some((root_host, root_host.missing_of_team(&root_id)?))
    });
    effect(move || {
        if let Some((root_host, (call, _))) = missing.get() {
            untracked(|| root_host.ask(call));
        }
    });
    effect(move || {
        let target = active_team_target(desk);
        let wide = crate::ui::panes();
        let just_unfolded = wide && !was_wide.replace(wide);
        untracked(|| match target {
            Some((root_host, root_id)) => {
                if !wide {
                    return;
                }
                let key = (root_host.place().home().clone(), root_id);
                let is_new = last_auto_team.with(|slot| slot.as_ref() != Some(&key));
                if is_new {
                    last_auto_team.replace(Some(key));
                    // On unfold, do not replace a surface the user already opened (such as Terminal
                    // or Files); only auto-open Team when the Stage is closed.
                    let blocked_by_existing = just_unfolded && stage.is_open();
                    if !blocked_by_existing && !stage.is_surface_open(&SurfaceId::team()) {
                        stage.open(SurfaceId::team());
                    }
                }
            }
            None => {
                last_auto_team.replace(None);
            }
        });
    });
}

/// Desktop top-bar button toggling the Team panel once a team exists (or while mid-session Team
/// setup is open from Session `⋯` or the Command Palette). Solo sessions show no Team button at
/// rest.
pub(super) fn toolbar_button(desk: Desk) -> impl IntoElement {
    let stage = desk.stage();
    when(
        move || active_team_target(desk).is_some() || desk.team_setup_target().is_some(),
        move || {
            let tip = move || {
                TeamSurface::active_team(desk).map_or_else(
                    || tr("app.sessions_team.start_a_team_ellipsis"),
                    |(host, snap)| tr_args("app.sessions_team.team_n", &[("n", &team_line(host, &snap))]),
                )
            };
            tool_button(Icon::People, tip, move || stage.is_surface_visible(&SurfaceId::team()))
                .test_id("team-button")
                .on_press(move || {
                    desk.toggle_team_panel();
                })
                .nav_focus_scoped(NavZone::Session, 0, 275, false, move || {
                    desk.toggle_team_panel();
                    true
                })
        },
    )
}

/// Mobile / tablet system bar button toggling the Team panel once a team exists (or while
/// mid-session Team setup is open on tablets). Solo sessions promote via Session `⋯` or the
/// Command Palette.
pub(super) fn bar_button(desk: Desk) -> BarButton {
    let stage = desk.stage();
    let name = move || {
        TeamSurface::active_team(desk).map_or_else(
            || tr("app.sessions_team.start_a_team_ellipsis"),
            |(host, snap)| tr_args("app.sessions_team.team_summary", &[("summary", &team_line(host, &snap))]),
        )
    };
    let needs_you = move || {
        TeamSurface::active_team(desk).is_some_and(|(host, snap)| {
            let lead = status::lead_member(host, &snap);
            status::team_any_needs_you(&snap, lead.as_ref())
        })
    };
    BarButton::new("team-button", Icon::People, "person.2", name, move || {
        desk.toggle_team_panel();
    })
    .shown_when(move || active_team_target(desk).is_some() || (panes() && desk.team_setup_target().is_some()))
    .open_while(move || stage.is_surface_open(&SurfaceId::team()), "person.2.fill")
    .waiting(needs_you, "person.2.fill")
    .badge(move || needs_you().then_some(SharedString::default()))
}

/// Phone `session_more` menu row for promoting an open solo session into a team.
pub(super) fn bar_action(desk: Desk) -> Option<BarAction> {
    if active_team_target(desk).is_some() {
        return None;
    }
    desk.can_start_team_in_open_session()?;
    Some(BarAction {
        key: "start-team".into(),
        icon: Icon::People,
        symbol: "person.2",
        logo: None,
        name: tr("app.sessions_team.start_a_team_ellipsis"),
        checked: desk.stage().is_surface_open(&SurfaceId::team()),
        press: Rc::new(move || {
            desk.open_team_panel();
        }),
    })
}

#[cfg(test)]
pub(super) mod tests;
