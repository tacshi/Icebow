//! Automatic Team & Board Right Stage / Mobile Sheet surface.
//!
//! Appears automatically whenever a session has started other sessions (locally or on paired
//! computers). Shows the live team roster (with each member's provider, model, computer, branch,
//! status, approval requests, and to-do list), the shared `@mention` board, and one-tap live
//! drill-down into any member session.

use std::collections::BTreeSet;

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use icebow_proto::{HostId, SessionId, TaskState, TeamMember, TeamMemberState, TeamSnapshot};
use nsh_base::{input, tab, tabs, theme};
use nsh_core::{geometry::Axis, prelude::*};

use super::super::github;
use super::{composer::reply_bar, feed::opened_feed};
use crate::{
    desk::{Desk, order::leads_team},
    host::Host,
    keybindings::NavZone,
    stage::{Presentation, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        BarButton, INSTANT, Icon, Ink, NavFocusable, SINK, STRONG, Size, TreeStep, TreeStepStatus, TreeTone, Type,
        Variant, auto_collapse_hold, blur_tint, branch_status_mark, button, concise_outcome, crisp_ring,
        disclosure_chevron, fingers, focus_ring, format_elapsed_ms, icon, icon_text_button, ink,
        is_own_worktree_branch, label, live_clock_ms, pressable, quiet_tree_card, small_icon_button, stage_scroll,
        step_rail_list, tool_button, touch_hit_slop, touch_target, tree_divider, tree_header_glyph, tree_meta_text,
        tree_row_divider,
    },
};

mod board;
mod tasks;
mod wide;

use board::{Board, BoardFilter};
use tasks::Tasks;
use wide::Wide;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TeamTab {
    Members,
    Board,
    Tasks,
}

impl TeamTab {
    /// The tab a team first shows, coming from `self`: one that is only planned has nothing but its
    /// tasks, and one kept by an older Icebow has none.
    fn opening(self, team: &TeamSnapshot, has_tasks: bool) -> Self {
        match self {
            Self::Tasks if !has_tasks => Self::Members,
            Self::Members if has_tasks && team.members.is_empty() && !team.tasks.is_empty() => Self::Tasks,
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

    /// Shows it in the panel, following it if its computer is one the person has.
    fn show(self, desk: Desk, root_host: Host, focused: Signal<Option<Self>>) {
        if let Some(host) = untracked(|| resolve_member_host(desk, root_host, self.host.as_ref())) {
            host.follow(&self.session);
        }
        focused.set(Some(self));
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
    let host = desk.current();
    let open = host.open_session()?;
    let meta = open.team?;
    let root_host = match meta.root_host.as_ref() {
        Some(id) => desk.host_by_id(id)?,
        None => host,
    };
    (root_host.supports_board() && leads_team(root_host, &meta.root)).then_some((root_host, meta.root))
}

/// Companion Team workspace registered as a built-in [`Surface`] inside the Right Stage.
pub(crate) struct TeamSurface {
    desk: Desk,
    gh: github::Open,
    tab: Signal<TeamTab>,
    focused_member: Signal<Option<FocusedMember>>,
    /// The post being written, kept while the panel shows something else.
    draft: Signal<String>,
    board_filter: Signal<BoardFilter>,
    expanded_posts: Signal<BTreeSet<u64>>,
    long_posts: Signal<BTreeSet<u64>>,
    task_draft: Signal<String>,
    /// The task whose details show.
    opened_task: Signal<Option<u32>>,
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
            draft: signal(String::new()),
            board_filter: signal(BoardFilter::All),
            expanded_posts: signal(BTreeSet::new()),
            long_posts: signal(BTreeSet::new()),
            task_draft: signal(String::new()),
            opened_task: signal(None),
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

fn member_counts(members: &[TeamMember]) -> (usize, usize, usize, usize) {
    let mut working = 0;
    let mut needs_you = 0;
    let mut waiting = 0;
    let mut stopped = 0;
    for m in members {
        match m.state {
            TeamMemberState::Starting | TeamMemberState::Working => working += 1,
            TeamMemberState::NeedsYou => needs_you += 1,
            TeamMemberState::Waiting => waiting += 1,
            TeamMemberState::Stopped | TeamMemberState::Failed | TeamMemberState::Unknown => stopped += 1,
        }
    }
    (working, needs_you, waiting, stopped)
}

fn team_summary_line(members: &[TeamMember]) -> SharedString {
    if members.is_empty() {
        return tr("app.sessions_team.no_members_yet");
    }
    let (working, needs_you, waiting, stopped) = member_counts(members);
    let mut parts = Vec::new();
    if working > 0 {
        parts.push(tr_args_string("app.sessions_team.n_working", &[("n", &working)]));
    }
    if needs_you > 0 {
        parts.push(tr_args_string("app.sessions_team.n_needs_you", &[("n", &needs_you)]));
    }
    if waiting > 0 && parts.is_empty() {
        parts.push(tr_args_string("app.sessions_team.n_waiting", &[("n", &waiting)]));
    }
    if stopped > 0 && parts.is_empty() {
        parts.push(tr_args_string("app.sessions_team.n_stopped", &[("n", &stopped)]));
    }
    SharedString::from(parts.join(" \u{00b7} "))
}

/// How the team is doing in a few words: its members, or its tasks while nobody was started.
fn team_line(team: &TeamSnapshot) -> SharedString {
    if team.members.is_empty() && !team.tasks.is_empty() {
        return tasks::done_line(team);
    }
    team_summary_line(&team.members)
}

fn switcher_tab_bar(
    desk: Desk,
    tab_sig: Signal<TeamTab>,
    focused: Signal<Option<FocusedMember>>,
    in_switcher: bool,
) -> AnyElement {
    let counts = computed(move || {
        TeamSurface::active_team(desk).map_or((0, 0, 0), |(_, team)| {
            let needs_you = team.members.iter().filter(|m| m.state == TeamMemberState::NeedsYou).count();
            (team.posts.len(), tasks::left_to_do(&team), needs_you)
        })
    });
    let has_tasks =
        computed(move || TeamSurface::active_team(desk).is_some_and(|(host, _)| host.supports_team_tasks()));
    let compact = !fingers();
    let seg_h = match (compact, in_switcher) {
        (true, true) => 22.0,
        (true, false) => 24.0,
        (false, true) => 28.0,
        (false, false) => 30.0,
    };
    let seg_px = match (compact, in_switcher) {
        (true, true) => 7.0,
        (true, false) => 9.0,
        (false, _) => 10.0,
    };
    let seg_radius = if in_switcher { 5.0 } else { 6.0 };
    let icon_size = if compact { if in_switcher { 12.0 } else { 13.0 } } else { 14.0 };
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
            TeamTab::Board => counts.get().0,
            TeamTab::Tasks => counts.get().1,
        };
        let attention_dot = (which == TeamTab::Members).then(|| {
            when(
                move || counts.get().2 > 0,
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
                    let n = counts.get().2;
                    if n > 0 {
                        let attn = tr_args_string("app.sessions_team.n_needs_you", &[("n", &n)]);
                        Some(SharedString::from(format!("{base}, {attn}")))
                    } else {
                        Some(base)
                    }
                }
                TeamTab::Board | TeamTab::Tasks => {
                    let n = count();
                    if n > 0 { Some(SharedString::from(format!("{base}, {n}"))) } else { Some(base) }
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
                focused.set(None);
                tab_sig.set(which);
            })
            .nav_focus_scoped(NavZone::Stage, 0, 160 + idx, false, move || {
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
                move || count() > 0,
                move || {
                    label(move || SharedString::from(count().to_string()), Type::Micro)
                        .tabular_nums()
                        .text_color(crate::ui::paint::MUTED_FG)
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

fn member_status_mark(state: TeamMemberState) -> AnyElement {
    let slot = view().w(px(16.0)).h(px(18.0)).items_center().justify_center().flex_shrink_0();
    match state {
        TeamMemberState::Starting | TeamMemberState::Working => slot.child(crisp_ring(Ink::Live, 12.0)).into_element(),
        TeamMemberState::NeedsYou => {
            slot.child(view().size(px(8.0)).rounded_full().bg(crate::ui::paint::ATTENTION)).into_element()
        }
        TeamMemberState::Waiting => {
            slot.child(view().size(px(7.0)).rounded_full().bg(|| theme().muted_foreground.opacity(0.45))).into_element()
        }
        TeamMemberState::Stopped => {
            slot.text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 13.0)).into_element()
        }
        TeamMemberState::Failed | TeamMemberState::Unknown => {
            slot.text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::Close, 13.0)).into_element()
        }
    }
}

fn chip(text_val: SharedString) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.5))
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::MUTED)
        .child(label(text_val, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
}

fn member_tree_tone(state: TeamMemberState) -> TreeTone {
    match state {
        TeamMemberState::Starting | TeamMemberState::Working => TreeTone::Running,
        TeamMemberState::NeedsYou => TreeTone::Attention,
        TeamMemberState::Waiting => TreeTone::Idle,
        TeamMemberState::Stopped => TreeTone::Done,
        TeamMemberState::Failed | TeamMemberState::Unknown => TreeTone::Failed,
    }
}

fn team_header_tone(members: &[TeamMember]) -> TreeTone {
    let (working, needs_you, _waiting, _stopped) = member_counts(members);
    let failed =
        members.iter().filter(|m| matches!(m.state, TeamMemberState::Failed | TeamMemberState::Unknown)).count();
    if working > 0 {
        TreeTone::Running
    } else if needs_you > 0 {
        TreeTone::Attention
    } else if failed > 0 {
        TreeTone::Failed
    } else if !members.is_empty() {
        TreeTone::Done
    } else {
        TreeTone::Idle
    }
}

fn member_tree_steps(member: &TeamMember) -> Vec<TreeStep> {
    const MAX_SHOWN: usize = 6;
    if !member.tasks.is_empty() {
        return member
            .tasks
            .iter()
            .take(MAX_SHOWN)
            .map(|task| {
                let text = if task.name.trim().is_empty() { task.says.clone() } else { task.name.clone() };
                let status = match task.state {
                    TaskState::Running => TreeStepStatus::Running,
                    TaskState::Failed => TreeStepStatus::Failed,
                    TaskState::Completed | TaskState::Paused | TaskState::Stopped | TaskState::Unknown => {
                        TreeStepStatus::Done
                    }
                };
                TreeStep {
                    kind: icebow_proto::StepSubagent::infer_step_kind(&text),
                    text: SharedString::from(text),
                    status,
                }
            })
            .collect();
    }
    let line = member
        .request_title
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!member.activity.trim().is_empty()).then_some(member.activity.as_str()));
    if let Some(line) = line
        && member_is_active(member.state)
    {
        return vec![TreeStep {
            kind: icebow_proto::StepSubagent::infer_step_kind(line),
            text: SharedString::from(line.to_owned()),
            status: TreeStepStatus::Running,
        }];
    }
    Vec::new()
}

fn member_outcome_line(member: &TeamMember) -> Option<SharedString> {
    if member_is_active(member.state) {
        return None;
    }
    if !member.activity.trim().is_empty() {
        return concise_outcome(&member.activity);
    }
    None
}

fn member_elapsed_ms(member: &TeamMember, now_ms: u64) -> Option<u64> {
    if member.created_ms == 0 {
        return None;
    }
    if member_is_active(member.state) {
        Some(now_ms.saturating_sub(member.created_ms))
    } else if member.updated_ms >= member.created_ms {
        Some(member.updated_ms.saturating_sub(member.created_ms))
    } else {
        None
    }
}

fn team_elapsed_ms(members: &[TeamMember], now_ms: u64) -> Option<u64> {
    let earliest = members.iter().filter(|m| m.created_ms > 0).map(|m| m.created_ms).min()?;
    let any_active = members.iter().any(|m| member_is_active(m.state));
    let max_updated = members.iter().filter(|m| m.updated_ms >= earliest).map(|m| m.updated_ms).max();
    let end = if any_active { max_updated.map_or(now_ms, |u| now_ms.max(u)) } else { max_updated? };
    Some(end.saturating_sub(earliest))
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

fn team_member_branch(
    desk: Desk,
    gh: github::Open,
    root_host: Host,
    member: ReadSignal<TeamMember>,
    at: ReadSignal<usize>,
    clock: Signal<f64>,
    focused_member: Signal<Option<FocusedMember>>,
) -> View {
    let touch = fingers();
    let tone = move || member.with(|m| member_tree_tone(m.state));
    let is_active = move || member.with(|m| member_is_active(m.state));
    let (holding_collapse, settled_live) = auto_collapse_hold(is_active);
    let show_steps = move || is_active() || holding_collapse.get();

    let sid = member.with_untracked(|m| m.session.clone());
    let row_test_id = format!("team-member-{}", sid.0);
    let stop_test_id = format!("team-stop-{}", sid.0);
    let sid_tag = format!("@{}", sid.0);

    let mark = dynamic(move || {
        let t = tone();
        let animate = settled_live.get();
        untracked(move || branch_status_mark(t, animate))
    });

    let subtitle = dynamic(move || {
        let m = member.get();
        if let Some(outcome) = member_outcome_line(&m) {
            let is_failed = matches!(m.state, TeamMemberState::Failed | TeamMemberState::Unknown);
            return label(outcome, Type::Meta)
                .number_of_lines(1)
                .min_w(px(0.0))
                .style_with(move |s| {
                    if is_failed {
                        s.text_color(crate::ui::paint::DESTRUCTIVE)
                    } else {
                        s.text_color(crate::ui::paint::MUTED_FG)
                    }
                })
                .into_element();
        }
        let items = member_meta_items(&m);
        if items.is_empty() {
            return view().into_element();
        }
        view().flex_row().flex_wrap().items_center().gap_1().children(items).into_element()
    });

    let elapsed_text = move || {
        let now = if is_active() { clock.get() as u64 } else { 0 };
        member.with(|m| member_elapsed_ms(m, now).map(format_elapsed_ms))
    };

    let main_btn = pressable()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_start()
        .gap_2()
        .px_3()
        .py(px(if touch { 10.0 } else { 8.0 }))
        .min_h(px(if touch { touch_target() } else { 36.0 }))
        .transition_colors()
        .duration(INSTANT)
        .ease_out()
        .hover(|s| s.bg(|| theme().muted.opacity(0.45)))
        .active(|s| s.bg(|| theme().muted.opacity(0.75)))
        .test_id(&row_test_id)
        .accessibility_label(move || {
            let m = member.get();
            let title = member_display_name(&m);
            let state = member_state_label(m.state);
            Some(SharedString::from(tr_args_string(
                "app.sessions_team.m_title_state_inspect_session",
                &[("m_title", &title), ("state", &state)],
            )))
        })
        .on_press(move || {
            member.with_untracked(FocusedMember::of).show(desk, root_host, focused_member);
        })
        .child(mark)
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(
                            label(move || SharedString::from(member.with(member_display_name)), Type::Step)
                                .line_height(px(20.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(crate::ui::paint::FOREGROUND)
                                .min_w(px(0.0))
                                .flex_shrink(1.0),
                        )
                        .child(label(sid_tag, Type::Micro).text_color(crate::ui::paint::MUTED_FG)),
                )
                .child(subtitle),
        )
        .child(
            view()
                .min_h(px(20.0))
                .flex_row()
                .items_center()
                .gap_1p5()
                .flex_shrink_0()
                .child(when(
                    move || elapsed_text().is_some(),
                    move || {
                        label(move || elapsed_text().unwrap_or_default(), Type::Micro)
                            .tabular_nums()
                            .text_color(crate::ui::paint::MUTED_FG)
                    },
                ))
                .child(disclosure_chevron(|| false)),
        );

    let stop_btn = when(
        move || {
            member
                .with(|m| member_is_active(m.state) && resolve_member_host(desk, root_host, m.host.as_ref()).is_some())
        },
        move || {
            let (stop_sid, stop_host) = member.with_untracked(|m| (m.session.clone(), m.host.clone()));
            let stop_label = move || {
                let title = member.with(member_display_name);
                SharedString::from(tr_args_string("app.sessions_team.stop_m_title", &[("m_title", &title)]))
            };
            view().pr_2().child(small_icon_button(Icon::Stop, stop_label).test_id(&stop_test_id).on_press(move || {
                if let Some(mh) = untracked(|| resolve_member_host(desk, root_host, stop_host.as_ref())) {
                    mh.stop(&stop_sid);
                }
            }))
        },
    );

    let steps_list = when(
        move || show_steps() && !member.with(|m| member_tree_steps(m).is_empty()),
        move || {
            dynamic(move || {
                let m = member.get();
                let current_tone = member_tree_tone(m.state);
                let steps = member_tree_steps(&m);
                untracked(move || step_rail_list(steps, current_tone))
            })
        },
    );

    let made = {
        let pulls = computed(move || member.with(|m| github::team_pulls_of(desk, root_host, m)));
        when(
            move || pulls.with(|pulls| !pulls.is_empty()),
            move || {
                view().flex_row().flex_wrap().gap_1p5().pl(px(36.0)).pr_3().pb_2().child(github::team_pull_chips(
                    gh,
                    pulls,
                    NavZone::Stage,
                    || true,
                ))
            },
        )
    };

    view()
        .child(when(move || at.get() > 0, tree_row_divider))
        .child(view().flex_row().items_center().child(main_btn).child(stop_btn))
        .child(steps_list)
        .child(made)
}

/// The team's members. Keeps member nodes keyed by session ID so live state transitions,
/// curved semantic connectors, shimmer effects, and auto-collapse animations play smoothly
/// without resetting scroll position.
fn render_team_roster(
    desk: Desk,
    gh: github::Open,
    root_host: Host,
    snap: impl Fn() -> TeamSnapshot + Copy + 'static,
    focused_member: Signal<Option<FocusedMember>>,
) -> AnyElement {
    let touch = fingers();
    let members = computed(move || snap().members);
    let any_active = move || members.with(|list| list.iter().any(|m| member_is_active(m.state)));
    provide_context(root_host.clock());
    let clock = live_clock_ms(any_active);

    let attention_strip = dynamic(move || {
        let blocked: Vec<TeamMember> =
            members.with(|list| list.iter().filter(|m| m.state == TeamMemberState::NeedsYou).cloned().collect());
        if blocked.is_empty() {
            return view().into_element();
        }
        untracked(move || {
            let rows: Vec<AnyElement> = blocked
                .into_iter()
                .map(|m| {
                    let target = FocusedMember::of(&m);
                    let m_title = target.title.clone();
                    let test_id = format!("team-attention-{}", m.session.0);
                    let title: SharedString =
                        tr_args("app.sessions_team.m_title_needs_your_approval", &[("m_title", &m_title)]);
                    let activity: SharedString = m
                        .request_title
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .or_else(|| (!m.activity.trim().is_empty()).then_some(m.activity.as_str()))
                        .map_or_else(
                            || tr("app.sessions_team.waiting_for_permission"),
                            |line| SharedString::from(line.to_owned()),
                        );
                    pressable()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .min_h(px(if touch { touch_target() } else { 36.0 }))
                        .rounded(crate::ui::paint::CORNER_SM)
                        .bg(crate::ui::paint::ATTENTION_WASH)
                        .border_1()
                        .border_color(|| ink(Ink::Attention).opacity(0.35))
                        .transition_colors()
                        .duration(INSTANT)
                        .ease_out()
                        .hover(|s| s.bg(|| ink(Ink::Attention).opacity(0.18)))
                        .test_id(&test_id)
                        .accessibility_label({
                            let spoken = tr_args_string(
                                "app.sessions_team.inspect_blocked_session_m_title",
                                &[("m_title", &m_title)],
                            );
                            move || Some(SharedString::from(spoken.clone()))
                        })
                        .on_press(move || target.clone().show(desk, root_host, focused_member))
                        .child(view().size(px(8.0)).rounded_full().flex_shrink_0().bg(crate::ui::paint::ATTENTION))
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .gap_0p5()
                                .child(label(title, Type::Step).font_weight(STRONG).number_of_lines(1))
                                .child(
                                    label(activity, Type::Micro)
                                        .number_of_lines(1)
                                        .text_color(crate::ui::paint::MUTED_FG),
                                ),
                        )
                        .child(
                            label(Tr("app.sessions_team.inspect"), Type::Micro)
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::ATTENTION_TEXT),
                        )
                        .child(icon(Icon::ChevronRight, 13.0))
                        .into_element()
                })
                .collect();
            view().gap_1p5().children(rows).into_element()
        })
    });

    let paused_banner = when(
        move || snap().wakes_paused,
        || {
            view()
                .p_2p5()
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(crate::ui::paint::ATTENTION_WASH)
                .border_1()
                .border_color(|| ink(Ink::Attention).opacity(0.35))
                .child(
                    label(Tr("app.sessions_team.automatic_board_wakes_paused_at_the_host_2"), Type::Micro)
                        .text_pretty()
                        .text_color(crate::ui::paint::ATTENTION_TEXT),
                )
        },
    );

    let heading = move || -> SharedString {
        let s = snap();
        if s.title.trim().is_empty() { tr("app.sessions_team.team") } else { s.title.trim().to_owned().into() }
    };
    let count = move || members.with(Vec::len);
    let summary_text = move || members.with(|list| team_summary_line(list));
    let summary_tone = move || members.with(|list| team_header_tone(list));
    let cluster_elapsed = move || {
        let now = if any_active() { clock.get() as u64 } else { 0 };
        members.with(|list| team_elapsed_ms(list, now).map(format_elapsed_ms))
    };

    let header = view()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .min_h(px(if touch { touch_target() } else { 36.0 }))
        .child(tree_header_glyph(Icon::People, summary_tone))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(
                    label(heading, Type::Step)
                        .font_weight(STRONG)
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(crate::ui::paint::FOREGROUND),
                )
                .child(
                    label(summary_text, Type::Micro)
                        .number_of_lines(1)
                        .text_color(move || summary_tone().summary_color()),
                ),
        )
        .child(when(
            move || cluster_elapsed().is_some(),
            move || {
                label(move || cluster_elapsed().unwrap_or_default(), Type::Micro)
                    .tabular_nums()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        ));

    let body = view()
        .child(header)
        .child(tree_divider())
        .child(when(
            move || count() == 0,
            || {
                view().px_3().py_3().child(
                    label(Tr("app.sessions_team.no_child_sessions_started_yet"), Type::Meta)
                        .text_pretty()
                        .text_color(crate::ui::paint::MUTED_FG),
                )
            },
        ))
        .child(each(
            move || members.get(),
            |m: &TeamMember| m.session.clone(),
            move |m, at| team_member_branch(desk, gh, root_host, m, at, clock, focused_member),
        ));

    stage_scroll()
        .test_id("team-roster")
        .child(
            view().p_3().gap_3().child(attention_strip).child(paused_banner).child(quiet_tree_card(any_active, body)),
        )
        .into_element()
}

/// How wide the board's posts and its composer get.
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
        let touch = fingers();
        let spoken = self.spoken;
        let [input_id, send_id] = self.test_ids;
        let written = move || draft.with(|draft| !draft.trim().is_empty());
        let lead = self.lead_icon.map(|glyph| {
            view()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .text_color(crate::ui::paint::MUTED_FG)
                .accessibility_elements_hidden(true)
                .child(icon(glyph, 14.0))
        });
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
            .on_change(move |v: &str| draft.set(v.to_owned()))
            .on_submit(move |_: &str| send())
            .test_id(input_id);

        field = if self.multiline {
            field.multiline(true).min_h(px(base_h)).max_h(px(112.0)).py(px(if touch { 6.0 } else { 4.0 }))
        } else {
            field.h(px(base_h))
        };

        let box_row = view()
            .flex_row()
            .gap_2()
            .pl(px(if self.lead_icon.is_some() { 10.0 } else { 11.0 }))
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
                        .child(member_status_mark(member.state))
                        .child(label(name, Type::Step).font_weight(STRONG))
                        .child(
                            label(format!("@{}", member.session.0), Type::Micro).text_color(crate::ui::paint::MUTED_FG),
                        )
                        .children(chips),
                )
                .child(label(latest, Type::Meta).text_pretty().text_color(crate::ui::paint::FOREGROUND))
                .children({
                    let steps = member_tree_steps(member);
                    let tone = member_tree_tone(member.state);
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
    let team = computed(move || TeamSurface::active_team(desk).map(|(_, snap)| snap));
    let title = move || {
        let named = team.with(|team| team.as_ref().map(|snap| snap.title.trim().to_owned()));
        SharedString::from(
            named.filter(|title| !title.is_empty()).unwrap_or_else(|| tr_string("app.sessions_team.team")),
        )
    };
    let summary = move || team.with(|team| team.as_ref().map(team_line).unwrap_or_default());
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .pl_1p5()
        .child(label(title, Type::Meta).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(label(summary, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG))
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
            available: computed(move || active_team_target(desk).is_some()),
            badge: computed(move || {
                let (_, snap) = Self::active_team(desk)?;
                let (working, needs_you, _, _) = member_counts(&snap.members);
                if needs_you > 0 {
                    Some(SurfaceBadge::Attention)
                } else if working > 0 {
                    Some(SurfaceBadge::Live)
                } else if !snap.members.is_empty() {
                    Some(SurfaceBadge::Count(snap.members.len()))
                } else {
                    None
                }
            }),
        }
    }

    fn active_tab_content(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        if is_wide(ctx) || self.focused_member.get().is_some() {
            return None;
        }
        let desk = self.desk;
        let tab = self.tab;
        let focused = self.focused_member;
        Some(untracked(move || switcher_tab_bar(desk, tab, focused, true)))
    }

    /// The way back from an opened member, which has no place in the switcher's tab.
    fn needs_sub_header(&self, ctx: SurfaceContext) -> bool {
        !is_wide(ctx) && self.focused_member.get().is_some()
    }

    fn header_leading(&self, ctx: SurfaceContext) -> Option<AnyElement> {
        let focused = self.focused_member;
        let desk = self.desk;
        let tab = self.tab;
        Some(
            dynamic(move || {
                if is_wide(ctx) {
                    return untracked(|| team_title(desk));
                }
                if let Some(fm) = focused.get() {
                    let member_title = fm.title.clone();
                    let lookup_sid = fm.session;
                    let subtitle = computed(move || {
                        Self::active_team(desk)
                            .and_then(|(_, s)| s.members.into_iter().find(|m| m.session == lookup_sid))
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
                        .child(label(member_title, Type::Meta).font_weight(STRONG).number_of_lines(1))
                        .child(
                            label(move || subtitle.get(), Type::Micro)
                                .number_of_lines(1)
                                .flex_shrink(1.0)
                                .min_w(px(0.0))
                                .text_color(crate::ui::paint::MUTED_FG),
                        )
                        .into_element();
                }
                untracked(move || switcher_tab_bar(desk, tab, focused, false))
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
        let (task_draft, opened_task) = (self.task_draft, self.opened_task);
        let team = computed(move || Self::active_team(desk));
        let opened = stored(None::<SessionId>);
        effect(move || {
            let opening = team.with(|team| {
                let (host, snap) = team.as_ref()?;
                let first = opened.with(|opened| opened.as_ref() != Some(&snap.root));
                first.then(|| (snap.root.clone(), untracked(|| tab.get().opening(snap, host.supports_team_tasks()))))
            });
            if let Some((root, first)) = opening {
                opened.replace(Some(root));
                opened_task.set(None);
                board_filter.set(BoardFilter::All);
                expanded_posts.set(BTreeSet::new());
                long_posts.set(BTreeSet::new());
                tab.set(first);
            }
        });
        // Updates arrive for as long as a member works. Only a change of what is shown builds the
        // panel again: a member's feed keeps its scroll, and a post its words.
        let shown = computed(move || {
            team.with(|team| {
                let Some((root_host, snap)) = team else { return Shown::Loading };
                let member = focused.get().filter(|fm| snap.members.iter().any(|m| m.session == fm.session));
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
            let left = team.with(|team| {
                let (Some((_, snap)), Some(fm)) = (team, focused.get()) else { return false };
                !snap.members.iter().any(|m| m.session == fm.session)
            });
            if left {
                focused.set(None);
            }
        });
        let wide = computed(move || is_wide(ctx));
        let beside = Wide { desk, gh, team, tab, focused, board_seen: self.board_seen, width: self.side_width };
        beside.keep_chosen(wide);
        beside.keep_seen();
        let chosen = dynamic(move || {
            let shown = shown.get();
            untracked(move || match shown {
                Shown::Loading => view()
                    .flex_1()
                    .p_4()
                    .items_center()
                    .justify_center()
                    .child(
                        label(Tr("app.sessions_team.loading_team"), Type::Meta).text_color(crate::ui::paint::MUTED_FG),
                    )
                    .into_element(),
                Shown::Member(host, fm) => {
                    let feed = opened_feed(desk, host, fm.session.clone(), field, gh, true);
                    let reply = reply_bar(desk, host, fm.session);
                    view().flex_1().min_h(px(0.0)).test_id("team-member-feed").child(feed).child(reply).into_element()
                }
                Shown::Unpaired(session) => dynamic(move || {
                    let member = team.with(|team| {
                        let (_, snap) = team.as_ref()?;
                        snap.members.iter().find(|m| m.session == session).cloned()
                    });
                    match member {
                        Some(member) => untracked(move || render_unpaired_remote_member(&member, tab, focused)),
                        None => view().into_element(),
                    }
                })
                .into_element(),
                Shown::Roster(host, root) => render_team_roster(desk, gh, host, latest(team, root), focused),
                Shown::Board(root_host, root) => {
                    let board = Board {
                        desk,
                        root_host,
                        focused,
                        draft: drafts,
                        filter: board_filter,
                        expanded: expanded_posts,
                        long_posts,
                    };
                    board.show(latest(team, root))
                }
                Shown::Tasks(root_host, root) => {
                    let tasks = Tasks { desk, root_host, focused, draft: task_draft, opened: opened_task };
                    tasks.show(latest(team, root))
                }
            })
        });
        // Filling the window only adds the list and heading around what is shown, which stays as it is.
        view()
            .flex_1()
            .min_h(px(0.0))
            .flex_row()
            .child(when(move || wide.get(), move || beside.side(ctx.stage)))
            .child(
                view().flex_1().min_w(px(0.0)).child(when(move || wide.get(), move || beside.heading())).child(chosen),
            )
            .into_element()
    }
}

/// What the Team panel has built, changed only by going somewhere else in it.
#[derive(Clone, PartialEq)]
enum Shown {
    Loading,
    Member(Host, FocusedMember),
    Unpaired(SessionId),
    Roster(Host, SessionId),
    Board(Host, SessionId),
    Tasks(Host, SessionId),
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
    effect(move || {
        let target = active_team_target(desk);
        untracked(|| match target {
            Some((root_host, root_id)) => {
                if root_host.team_for(&root_id).is_none() {
                    root_host.team_read(&root_id);
                }
                let key = (root_host.place().home().clone(), root_id);
                let is_new = last_auto_team.with(|slot| slot.as_ref() != Some(&key));
                if is_new {
                    last_auto_team.replace(Some(key));
                    if crate::ui::panes() && !stage.is_surface_open(&SurfaceId::team()) {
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

/// Desktop top-bar button toggling the Team panel when the open session belongs to a team.
pub(super) fn toolbar_button(desk: Desk) -> impl IntoElement {
    let stage = desk.stage();
    when(
        move || active_team_target(desk).is_some(),
        move || {
            let tip = move || {
                TeamSurface::active_team(desk).map_or_else(
                    || tr("app.sessions_team.team"),
                    |(_, snap)| tr_args("app.sessions_team.team_n", &[("n", &team_line(&snap))]),
                )
            };
            tool_button(Icon::People, tip, move || stage.is_surface_visible(&SurfaceId::team()))
                .test_id("team-button")
                .on_press(move || {
                    stage.toggle(SurfaceId::team());
                })
                .nav_focus_scoped(NavZone::Session, 0, 275, false, move || {
                    stage.toggle(SurfaceId::team());
                    true
                })
        },
    )
}

/// Mobile / tablet system bar button toggling the Team panel when the open session belongs to a team.
pub(super) fn bar_button(desk: Desk) -> BarButton {
    let stage = desk.stage();
    let name = move || {
        TeamSurface::active_team(desk).map_or_else(
            || tr("app.sessions_team.team"),
            |(_, snap)| tr_args("app.sessions_team.team_summary", &[("summary", &team_line(&snap))]),
        )
    };
    let needs_you = move || {
        TeamSurface::active_team(desk)
            .is_some_and(|(_, snap)| snap.members.iter().any(|m| m.state == TeamMemberState::NeedsYou))
    };
    BarButton::new("team-button", Icon::People, "person.2", name, move || {
        stage.toggle(SurfaceId::team());
    })
    .shown_when(move || active_team_target(desk).is_some())
    .open_while(move || stage.is_surface_open(&SurfaceId::team()), "person.2.fill")
    .waiting(needs_you, "person.2.fill")
    .badge(move || needs_you().then_some(SharedString::default()))
}

#[cfg(test)]
pub(super) mod tests {
    use std::rc::Rc;

    use icebow_client::Update;
    use icebow_proto::{BoardPost, SessionState, SessionSummary, SessionTeam, Task};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    use super::{super::inbox::gone, *};
    use crate::ui::LineField;

    pub(super) fn sample_snapshot() -> TeamSnapshot {
        TeamSnapshot {
            root: SessionId("w-root".into()),
            title: "Ship Team & Board".into(),
            members: vec![
                TeamMember {
                    session: SessionId("w-fe".into()),
                    parent: Some(SessionId("w-root".into())),
                    title: "Frontend panel".into(),
                    host: None,
                    computer: "RockyMac".into(),
                    agent_id: "codex-acp".into(),
                    agent_name: "Codex".into(),
                    model: Some("o3".into()),
                    effort: Some("High".into()),
                    branch: Some("w-fe".into()),
                    state: TeamMemberState::NeedsYou,
                    activity: "Waiting on test run".into(),
                    request_title: Some("Approve cargo test".into()),
                    tasks: vec![
                        Task {
                            id: "t1".into(),
                            name: "Wire TeamSurface".into(),
                            kind: "todo".into(),
                            state: TaskState::Completed,
                            says: String::new(),
                            since_ms: 0,
                            ended_ms: 0,
                            can_stop: false,
                        },
                        Task {
                            id: "t2".into(),
                            name: "Run headless UI tests".into(),
                            kind: "todo".into(),
                            state: TaskState::Running,
                            says: String::new(),
                            since_ms: 0,
                            ended_ms: 0,
                            can_stop: false,
                        },
                    ],
                    created_ms: 100,
                    updated_ms: 900,
                },
                TeamMember {
                    session: SessionId("w-gpu".into()),
                    parent: Some(SessionId("w-root".into())),
                    title: "CUDA benchmarks".into(),
                    host: Some(HostId("b".repeat(64))),
                    computer: "ROCKYPC".into(),
                    agent_id: "claude-code".into(),
                    agent_name: "Claude Code".into(),
                    model: Some("sonnet".into()),
                    effort: None,
                    branch: None,
                    state: TeamMemberState::Working,
                    activity: "Running GPU kernel".into(),
                    request_title: None,
                    tasks: Vec::new(),
                    created_ms: 120,
                    updated_ms: 950,
                },
            ],
            posts: vec![BoardPost {
                seq: 1,
                author: "w-root".into(),
                author_title: "Ship Team & Board".into(),
                body: "@w-fe @w-gpu Kick off UI and GPU benchmarks.".into(),
                mentions: vec!["w-fe".into(), "w-gpu".into()],
                at_ms: 300,
            }],
            tasks: Vec::new(),
            wakes_paused: false,
            updated_ms: 1_000,
        }
    }

    #[test]
    fn a_team_update_leaves_the_open_member_feed_as_it_is() {
        #[component]
        fn MemberFeedHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-team-feed-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let summary = |id: &str, is_root| SessionSummary {
                state: SessionState::Running,
                turns: 2,
                team: Some(SessionTeam {
                    root: SessionId("w-root".into()),
                    root_host: None,
                    root_computer: None,
                    is_root,
                    working: 1,
                    waiting: 0,
                    needs_you: 1,
                    total_members: 2,
                    has_tasks: false,
                }),
                ..gone(&SessionId(id.into()))
            };
            host.hear_for_test(Update::SupportsBoard(true));
            host.hear_for_test(Update::Sessions(vec![summary("w-root", true), summary("w-fe", false)]));
            host.hear_for_test(Update::Steps { session: SessionId("w-fe".into()), steps: Vec::new() });
            host.hear_for_test(Update::Team(Box::new(sample_snapshot())));
            host.open(&SessionId("w-root".into()));

            let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
            let surface = TeamSurface::new(desk, gh);
            surface.focused_member.set(Some(FocusedMember {
                session: SessionId("w-fe".into()),
                title: "Frontend panel".into(),
                host: None,
            }));
            let ctx = SurfaceContext {
                stage: desk.stage(),
                presentation: computed(|| Presentation::Docked),
                active: computed(|| true),
                in_switcher: computed(|| false),
                field: LineField::default(),
            };
            let update = move || {
                let mut snap = sample_snapshot();
                snap.members[0].state = TeamMemberState::Working;
                snap.members[0].activity = "Reading files".into();
                snap.updated_ms += 1;
                host.hear_for_test(Update::Team(Box::new(snap)));
            };
            let activity = move || {
                host.team_for(&SessionId("w-root".into()))
                    .map(|snap| SharedString::from(format!("Now: {}", snap.members[0].activity)))
                    .unwrap_or_default()
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .flex_1()
                    .child(nsh_base::button().test_id("update").on_press(update).child(text(activity)))
                    .child(surface.body(ctx))
            })
        }

        let mut config = EngineConfig::new(Root::of::<MemberFeedHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
        let mut app = Headless::start(config).unwrap();

        // A running member offers Stop until there are words to send, which only this build of the
        // panel holds: were it built again, Stop would be back.
        app.wait_for("id:stage-reply-stop").unwrap();
        app.type_text("id:stage-reply", "Looks good").unwrap();
        app.wait_for("id:stage-reply-send").unwrap();

        app.press("id:update").unwrap();
        app.wait_for("text:Now: Reading files").unwrap();
        assert!(app.screen().layout("id:team-member-feed").unwrap().is_some());
        assert!(app.screen().layout("id:stage-reply-stop").unwrap().is_none(), "the update rebuilt the feed");
    }

    /// A desk whose open session `w-root` started `started`, as its host tells of them.
    fn leading(name: &str, started: &[&str]) -> (Desk, Host) {
        let home = std::env::temp_dir().join(format!("icebow-team-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::SupportsBoard(true));
        hear_started(host, started);
        host.open(&SessionId("w-root".into()));
        (desk, host)
    }

    fn hear_started(host: Host, started: &[&str]) {
        let of_team = |id: &str| {
            let is_root = id == "w-root";
            let team = SessionTeam {
                root: SessionId("w-root".into()),
                root_host: None,
                root_computer: None,
                is_root,
                working: 0,
                waiting: 0,
                needs_you: 0,
                total_members: if is_root { started.len() as u16 } else { 0 },
                has_tasks: false,
            };
            SessionSummary { turns: 1, team: Some(team), ..gone(&SessionId(id.into())) }
        };
        host.hear_for_test(Update::Sessions(std::iter::once(&"w-root").chain(started).map(|id| of_team(id)).collect()));
    }

    #[test]
    fn one_started_session_is_no_team_until_there_is_a_second() {
        #[component]
        fn OneHarness() -> impl IntoElement {
            let (desk, host) = leading("one", &["w-fe"]);
            sync_team(desk);
            let state = move || {
                let target = active_team_target(desk).is_some();
                let open = desk.stage().is_surface_open(&SurfaceId::team());
                SharedString::from(format!("team {target}, panel {open}"))
            };
            // The host logs each turn that ends on the board, so what is there makes no team.
            let post = move || {
                let mut snap = sample_snapshot();
                snap.members.truncate(1);
                host.hear_for_test(Update::Team(Box::new(snap)));
            };
            let member = move || host.open(&SessionId("w-fe".into()));
            let press = |id: &'static str, on: Rc<dyn Fn()>| {
                nsh_base::button().test_id(id).on_press(move || on()).child(text(id))
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view()
                    .child(label(state, Type::Body))
                    .child(press("open-member", Rc::new(member)))
                    .child(press("second", Rc::new(move || hear_started(host, &["w-fe", "w-gpu"]))))
                    .child(press("post", Rc::new(post)))
            })
        }

        let mut config = EngineConfig::new(Root::of::<OneHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(1200.0), Points(720.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("text:team false, panel false").unwrap();
        app.press("id:post").unwrap();
        app.wait_for("text:team false, panel false").unwrap();
        app.press("id:open-member").unwrap();
        app.wait_for("text:team false, panel false").unwrap();
        app.press("id:second").unwrap();
        app.wait_for("text:team true, panel true").unwrap();
    }

    #[test]
    fn an_opened_member_goes_back_to_the_list_while_another_tab_is_open() {
        #[component]
        fn TabbedHarness() -> impl IntoElement {
            let (desk, host) = leading("tabbed", &["w-fe", "w-gpu"]);
            host.hear_for_test(Update::Steps { session: SessionId("w-fe".into()), steps: Vec::new() });
            host.hear_for_test(Update::Team(Box::new(sample_snapshot())));
            let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
            let stage = desk.stage();
            stage.register(super::super::beside::SessionSurface::new(desk, gh));
            stage.register(TeamSurface::new(desk, gh));
            stage.open_beside(host, &host, &SessionId("w-gpu".into()));
            stage.open(SurfaceId::team());
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().flex_row().child(view().flex_1()).child(crate::screens::stage::docked(
                    desk,
                    || false,
                    LineField::default(),
                ))
            })
        }

        let mut config = EngineConfig::new(Root::of::<TabbedHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(1440.0), Points(900.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:stage-switcher").unwrap();
        app.wait_for("id:team-roster").unwrap();
        assert!(app.screen().layout("id:team-member-back").unwrap().is_none());

        app.press("id:team-member-w-fe").unwrap();
        app.wait_for("id:team-member-feed").unwrap();
        app.press("id:team-member-back").unwrap();
        app.wait_for("id:team-roster").unwrap();
        assert!(app.screen().layout("id:team-member-back").unwrap().is_none());
    }

    #[test]
    fn desktop_team_panel_shows_members_todos_board_and_remote_drill_down() {
        #[component]
        fn DesktopTeamHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-team-ui-desktop-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let tab = signal(TeamTab::Members);
            let focused = signal(None);
            let draft = signal(String::new());
            let board_filter = signal(BoardFilter::All);
            let expanded_posts = signal(BTreeSet::new());
            let long_posts = signal(BTreeSet::new());
            let snap = stored(sample_snapshot());
            let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));

            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().child(view().p_2().child(switcher_tab_bar(desk, tab, focused, false))).child(dynamic(
                    move || {
                        let current = snap.get();
                        if let Some(fm) = focused.get()
                            && let Some(m) = current.members.iter().find(|m| m.session == fm.session)
                        {
                            return render_unpaired_remote_member(m, tab, focused);
                        }
                        match tab.get() {
                            TeamTab::Members => render_team_roster(desk, gh, host, move || snap.get(), focused),
                            TeamTab::Board | TeamTab::Tasks => Board {
                                desk,
                                root_host: host,
                                focused,
                                draft,
                                filter: board_filter,
                                expanded: expanded_posts,
                                long_posts,
                            }
                            .show(move || snap.get()),
                        }
                    },
                ))
            })
        }

        let mut config = EngineConfig::new(Root::of::<DesktopTeamHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("text:Frontend panel needs your approval").unwrap();
        app.wait_for("text:Approve cargo test").unwrap();
        app.wait_for("text:Run headless UI tests").unwrap();
        app.wait_for("text:ROCKYPC").unwrap();
        app.wait_for("text:1 working · 1 needs you").unwrap();
        app.wait_for("text:@w-fe").unwrap();
        assert!(
            app.screen().layout("text:w-fe").unwrap().is_none(),
            "own worktree branch should not duplicate the @session handle"
        );

        // Drill into unpaired remote member -> graceful remote card -> jump to Board.
        app.press("id:team-member-w-gpu").unwrap();
        app.wait_for("id:team-member-remote-card").unwrap();
        app.press("id:team-member-open-board").unwrap();
        app.wait_for("id:team-board").unwrap();
        app.wait_for("text:@w-fe @w-gpu Kick off UI and GPU benchmarks.").unwrap();
    }

    #[test]
    fn mobile_team_sheet_renders_touch_targets_and_board_without_clipping() {
        #[component]
        fn MobileTeamHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-team-ui-mobile-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let tab = signal(TeamTab::Members);
            let focused = signal(None);
            let draft = signal(String::new());
            let board_filter = signal(BoardFilter::All);
            let expanded_posts = signal(BTreeSet::new());
            let long_posts = signal(BTreeSet::new());
            let snap = stored(sample_snapshot());
            let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));

            view().flex_1().child(view().p_2().child(switcher_tab_bar(desk, tab, focused, false))).child(dynamic(
                move || match tab.get() {
                    TeamTab::Members => render_team_roster(desk, gh, host, move || snap.get(), focused),
                    TeamTab::Board | TeamTab::Tasks => Board {
                        desk,
                        root_host: host,
                        focused,
                        draft,
                        filter: board_filter,
                        expanded: expanded_posts,
                        long_posts,
                    }
                    .show(move || snap.get()),
                },
            ))
        }

        let mut config = EngineConfig::new(Root::of::<MobileTeamHarness>());
        config.environment.os = Os::Ios;
        config.viewport = ViewportSize::new(Points(375.0), Points(812.0));
        let mut app = Headless::start(config).unwrap();

        app.wait_for("id:team-roster").unwrap();
        app.wait_for("text:ROCKYPC").unwrap();
        app.press("id:team-tab-board").unwrap();
        app.wait_for("id:team-board-input").unwrap();

        let bottom = |app: &Headless, id: &str| {
            let bounds = app.screen().layout(id).unwrap().unwrap().bounds;
            bounds.origin.y.0 + bounds.size.height.0
        };
        let room = bottom(&app, "id:team-board") - bottom(&app, "id:team-board-input");
        assert!(room >= 10.0 - 0.5, "the board's composer keeps its padding below the field: {room}");
    }

    #[test]
    fn member_branch_omits_own_worktree_duplicate_and_keeps_custom_branch() {
        let mut own = sample_snapshot().members.remove(0);
        assert_eq!(own.session.0, "w-fe");
        assert_eq!(own.branch.as_deref(), Some("w-fe"));
        assert_eq!(member_custom_branch(&own), None);
        assert_eq!(member_subtitle(&own), "Codex \u{00b7} o3 \u{00b7} RockyMac");

        own.branch = Some("fix/oauth".into());
        assert_eq!(member_custom_branch(&own), Some("fix/oauth"));
        assert_eq!(member_subtitle(&own), "Codex \u{00b7} o3 \u{00b7} fix/oauth \u{00b7} RockyMac");
    }
}
