//! Automatic Team & Board Right Stage / Mobile Sheet surface.
//!
//! Appears automatically whenever a session has started other sessions (locally or on paired
//! computers). Shows the live team roster (with each member's provider, model, computer, branch,
//! status, approval requests, and to-do list), the shared `@mention` board, and one-tap live
//! drill-down into any member session.

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use icebow_proto::{BoardPost, HostId, SessionId, Task, TaskState, TeamMember, TeamMemberState, TeamSnapshot};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::super::github;
use super::{beside::compact_reply_bar, feed::opened_feed};
use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    stage::{Presentation, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        BarButton, Corner, INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, brief_text, button, corner,
        crisp_ring, fingers, icon, ink, label, pressable, small_icon_button, tool_button, touch_target,
    },
};

mod wide;

use wide::Wide;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TeamTab {
    Members,
    Board,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FocusedMember {
    session: SessionId,
    title: String,
    host: Option<HostId>,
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
    if !root_host.supports_board() {
        return None;
    }
    let has_data = !meta.is_root
        || meta.total_members > 0
        || root_host.team_for(&meta.root).is_some_and(|snap| !snap.members.is_empty() || !snap.posts.is_empty());
    has_data.then_some((root_host, meta.root))
}

/// Companion Team workspace registered as a built-in [`Surface`] inside the Right Stage.
pub(crate) struct TeamSurface {
    desk: Desk,
    gh: github::Open,
    tab: Signal<TeamTab>,
    focused_member: Signal<Option<FocusedMember>>,
    /// The post being written, kept while the panel shows something else.
    draft: Signal<String>,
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

/// Who a member is: its agent, model, branch and computer.
fn member_subtitle(member: &TeamMember) -> String {
    let said = [
        member.agent_name.as_str(),
        member.model.as_deref().unwrap_or_default(),
        member.branch.as_deref().unwrap_or_default(),
        member.computer.as_str(),
    ];
    said.into_iter().map(str::trim).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{00b7} ")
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

fn switcher_tab_bar(desk: Desk, tab: Signal<TeamTab>, focused: Signal<Option<FocusedMember>>) -> AnyElement {
    let post_count = computed(move || TeamSurface::active_team(desk).map_or(0, |(_, s)| s.posts.len()));
    let compact = !fingers();
    let seg = move |which: TeamTab, title: SharedString, glyph: Icon, idx: u16| {
        let active = move || tab.get() == which;
        pressable()
            .flex_row()
            .items_center()
            .gap_1()
            .h(px(if compact { 20.0 } else { 28.0 }))
            .px(px(if compact { 6.0 } else { 9.0 }))
            .rounded(px(5.0))
            .transition_colors()
            .duration(INSTANT)
            .ease_out()
            .hover(|h| h.text_color(|| theme().foreground))
            .style_with(move |s| {
                if active() {
                    s.bg(|| ink(Ink::SegmentActive)).text_color(|| theme().foreground)
                } else {
                    s.text_color(|| theme().muted_foreground)
                }
            })
            .test_id(if which == TeamTab::Members { "team-tab-roster" } else { "team-tab-board" })
            .on_press(move || {
                focused.set(None);
                tab.set(which);
            })
            .nav_focus_scoped(NavZone::Stage, 0, 160 + idx, false, move || {
                focused.set(None);
                tab.set(which);
                true
            })
            .child(icon(glyph, if compact { 11.5 } else { 13.0 }))
            .child(
                label(title, if compact { Type::Micro } else { Type::Meta })
                    .number_of_lines(1)
                    .style_when(active, |s| s.font_weight(STRONG)),
            )
            .child(when(
                move || which == TeamTab::Board && post_count.get() > 0,
                move || {
                    label(move || SharedString::from(post_count.get().to_string()), Type::Micro)
                        .tabular_nums()
                        .text_color(|| theme().muted_foreground)
                },
            ))
    };

    view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(|| corner(Corner::Small))
        .bg(|| ink(Ink::Selection))
        .child(seg(TeamTab::Members, tr("app.sessions_team.team"), Icon::People, 0))
        .child(seg(TeamTab::Board, tr("app.sessions_team.board"), Icon::Comment, 1))
        .into_element()
}

fn member_status_mark(state: TeamMemberState) -> AnyElement {
    let slot = view().w(px(16.0)).h(px(18.0)).items_center().justify_center().flex_shrink_0();
    match state {
        TeamMemberState::Starting | TeamMemberState::Working => slot.child(crisp_ring(Ink::Live, 12.0)).into_element(),
        TeamMemberState::NeedsYou => {
            slot.child(view().size(px(8.0)).rounded_full().bg(|| ink(Ink::Attention))).into_element()
        }
        TeamMemberState::Waiting => {
            slot.child(view().size(px(7.0)).rounded_full().bg(|| theme().muted_foreground.opacity(0.45))).into_element()
        }
        TeamMemberState::Stopped => slot.text_color(|| ink(Ink::Success)).child(icon(Icon::Check, 13.0)).into_element(),
        TeamMemberState::Failed | TeamMemberState::Unknown => {
            slot.text_color(|| theme().destructive).child(icon(Icon::Close, 13.0)).into_element()
        }
    }
}

fn chip(text_val: SharedString) -> View {
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.5))
        .rounded(|| corner(Corner::Small))
        .bg(|| theme().muted)
        .child(label(text_val, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground))
}

fn member_meta_chips(member: &TeamMember) -> Vec<AnyElement> {
    let mut chips = Vec::new();
    let provider_label = match (member.agent_name.trim(), member.model.as_deref().map(str::trim)) {
        ("", Some(model)) if !model.is_empty() => Some(model.to_owned()),
        (agent, Some(model)) if !agent.is_empty() && !model.is_empty() => Some(format!("{agent} \u{00b7} {model}")),
        (agent, _) if !agent.is_empty() => Some(agent.to_owned()),
        _ => None,
    };
    if let Some(p) = provider_label {
        chips.push(chip(SharedString::from(p)).into_element());
    }
    if let Some(branch) = member.branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        chips.push(chip(SharedString::from(branch.to_owned())).into_element());
    }
    if !member.computer.trim().is_empty() {
        chips.push(chip(SharedString::from(member.computer.clone())).into_element());
    }
    chips
}

fn render_member_tasks(tasks: &[Task]) -> Option<AnyElement> {
    if tasks.is_empty() {
        return None;
    }
    const MAX_SHOWN: usize = 4;
    let mut rows: Vec<AnyElement> = tasks
        .iter()
        .take(MAX_SHOWN)
        .map(|task| {
            let mark: AnyElement = match task.state {
                TaskState::Completed => {
                    view().text_color(|| ink(Ink::Success)).child(icon(Icon::Check, 10.5)).into_element()
                }
                TaskState::Running => crisp_ring(Ink::Live, 9.5).into_element(),
                TaskState::Failed => {
                    view().text_color(|| theme().destructive).child(icon(Icon::Close, 10.5)).into_element()
                }
                TaskState::Paused | TaskState::Stopped | TaskState::Unknown => {
                    view().size(px(5.0)).rounded_full().bg(|| theme().muted_foreground.opacity(0.5)).into_element()
                }
            };
            let title = if task.name.trim().is_empty() { task.says.clone() } else { task.name.clone() };
            let completed = task.state == TaskState::Completed;
            view()
                .flex_row()
                .items_center()
                .gap_1p5()
                .child(view().w(px(12.0)).items_center().justify_center().flex_shrink_0().child(mark))
                .child(label(title, Type::Micro).flex_1().min_w(px(0.0)).number_of_lines(1).style_with(move |s| {
                    if completed {
                        s.text_color(|| theme().muted_foreground.opacity(0.75))
                    } else {
                        s.text_color(|| theme().muted_foreground)
                    }
                }))
                .into_element()
        })
        .collect();
    if tasks.len() > MAX_SHOWN {
        let extra = tasks.len() - MAX_SHOWN;
        rows.push(
            label(format!("+{extra} more"), Type::Micro)
                .pl(px(18.0))
                .text_color(|| theme().muted_foreground.opacity(0.8))
                .into_element(),
        );
    }
    Some(view().pt_1().gap_0p5().children(rows).into_element())
}

/// The team's members. Each update redraws them inside the one scroll view, which stays where the
/// person left it.
fn render_team_roster(
    desk: Desk,
    gh: github::Open,
    root_host: Host,
    snap: impl Fn() -> TeamSnapshot + Copy + 'static,
    focused_member: Signal<Option<FocusedMember>>,
) -> AnyElement {
    scroll()
        .flex_1()
        .min_h(px(0.0))
        .test_id("team-roster")
        .child(dynamic(move || {
            let snap = snap();
            untracked(move || roster(desk, gh, root_host, snap, focused_member))
        }))
        .into_element()
}

fn roster(
    desk: Desk,
    gh: github::Open,
    root_host: Host,
    snap: TeamSnapshot,
    focused_member: Signal<Option<FocusedMember>>,
) -> AnyElement {
    let touch = fingers();
    let blocked: Vec<TeamMember> =
        snap.members.iter().filter(|m| m.state == TeamMemberState::NeedsYou).cloned().collect();

    let attention_strip = (!blocked.is_empty()).then(|| {
        let rows: Vec<AnyElement> = blocked
            .into_iter()
            .map(|m| {
                let m_sid = m.session.clone();
                let m_host = m.host.clone();
                let m_title = member_display_name(&m);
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
                    .rounded(|| corner(Corner::Small))
                    .bg(|| ink(Ink::AttentionWash))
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
                    .on_press(move || {
                        if let Some(mh) = untracked(|| resolve_member_host(desk, root_host, m_host.as_ref())) {
                            mh.follow(&m_sid);
                        }
                        focused_member.set(Some(FocusedMember {
                            session: m_sid.clone(),
                            title: m_title.clone(),
                            host: m_host.clone(),
                        }));
                    })
                    .child(view().size(px(8.0)).rounded_full().flex_shrink_0().bg(|| ink(Ink::Attention)))
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap_0p5()
                            .child(label(title, Type::Step).font_weight(STRONG).number_of_lines(1))
                            .child(
                                label(activity, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground),
                            ),
                    )
                    .child(
                        label(Tr("app.sessions_team.inspect"), Type::Micro)
                            .font_weight(STRONG)
                            .text_color(|| ink(Ink::AttentionText)),
                    )
                    .child(icon(Icon::ChevronRight, 13.0))
                    .into_element()
            })
            .collect();
        view().gap_1p5().children(rows)
    });

    let paused_banner = snap.wakes_paused.then(|| {
        view()
            .p_2p5()
            .rounded(|| corner(Corner::Small))
            .bg(|| ink(Ink::AttentionWash))
            .border_1()
            .border_color(|| ink(Ink::Attention).opacity(0.35))
            .child(
                label(Tr("app.sessions_team.automatic_board_wakes_paused_at_the_host_2"), Type::Micro)
                    .text_pretty()
                    .text_color(|| ink(Ink::AttentionText)),
            )
    });

    let header_card = {
        let heading: SharedString = if snap.title.trim().is_empty() {
            tr("app.sessions_team.team")
        } else {
            snap.title.trim().to_owned().into()
        };
        let summary_text = team_summary_line(&snap.members);
        view()
            .p_3()
            .rounded(|| corner(Corner::Medium))
            .bg(|| theme().card)
            .border_1()
            .border_color(|| theme().border)
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(label(heading, Type::Step).font_weight(STRONG).flex_1().min_w(px(0.0)).number_of_lines(2))
            .child(
                view().px_2().py(px(1.5)).rounded_full().bg(|| theme().muted).child(
                    label(summary_text, Type::Micro)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(|| theme().muted_foreground),
                ),
            )
    };

    let roster_card = {
        let member_rows: Vec<AnyElement> = snap
            .members
            .iter()
            .enumerate()
            .map(|(idx, m)| {
                let m_sid = m.session.clone();
                let m_host = m.host.clone();
                let m_title = member_display_name(m);
                let status = m.state;
                let chips = member_meta_chips(m);
                let subtitle: SharedString = m
                    .request_title
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| (!m.activity.trim().is_empty()).then_some(m.activity.as_str()))
                    .map_or_else(|| member_state_label(status), |line| SharedString::from(line.to_owned()));
                let task_list = render_member_tasks(&m.tasks);
                let can_stop = m.host.is_none() && member_is_active(status);
                let stop_sid = m.session.clone();
                let stop_label_text = tr_args_string("app.sessions_team.stop_m_title", &[("m_title", &m_title)]);
                let row_test_id = format!("team-member-{}", m.session.0);
                let stop_test_id = format!("team-stop-{}", m.session.0);
                let sid_tag = format!("@{}", m.session.0);

                let main_btn = pressable()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex_row()
                    .items_start()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .min_h(px(if touch { 48.0 } else { 38.0 }))
                    .transition_colors()
                    .duration(INSTANT)
                    .ease_out()
                    .hover(|s| s.bg(|| theme().muted.opacity(0.5)))
                    .active(|s| s.bg(|| theme().muted))
                    .test_id(&row_test_id)
                    .accessibility_label({
                        let spoken = tr_args_string(
                            "app.sessions_team.m_title_state_inspect_session",
                            &[("m_title", &m_title), ("state", &member_state_label(status))],
                        );
                        move || Some(SharedString::from(spoken.clone()))
                    })
                    .on_press(move || {
                        if let Some(mh) = untracked(|| resolve_member_host(desk, root_host, m_host.as_ref())) {
                            mh.follow(&m_sid);
                        }
                        focused_member.set(Some(FocusedMember {
                            session: m_sid.clone(),
                            title: m_title.clone(),
                            host: m_host.clone(),
                        }));
                    })
                    .child(member_status_mark(status))
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap_0p5()
                            .child(
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_1p5()
                                    .child(
                                        label(member_display_name(m), Type::Step)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(|| theme().foreground)
                                            .min_w(px(0.0))
                                            .flex_shrink(1.0),
                                    )
                                    .child(label(sid_tag, Type::Micro).text_color(|| theme().muted_foreground))
                                    .children(chips),
                            )
                            .child(
                                label(subtitle, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground),
                            )
                            .children(task_list),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .child(
                                label(member_state_label(status), Type::Micro)
                                    .font_weight(FontWeight::MEDIUM)
                                    .style_with(move |s| match status {
                                        TeamMemberState::Starting | TeamMemberState::Working => {
                                            s.text_color(|| theme().foreground)
                                        }
                                        TeamMemberState::NeedsYou => s.text_color(|| ink(Ink::AttentionText)),
                                        TeamMemberState::Stopped => s.text_color(|| ink(Ink::Success)),
                                        TeamMemberState::Failed => s.text_color(|| theme().destructive),
                                        TeamMemberState::Waiting | TeamMemberState::Unknown => {
                                            s.text_color(|| theme().muted_foreground)
                                        }
                                    }),
                            )
                            .child(
                                view().text_color(|| theme().muted_foreground).child(icon(Icon::ChevronRight, 12.5)),
                            ),
                    );

                let stop_btn = can_stop.then(|| {
                    let stop_label = stored(SharedString::from(stop_label_text));
                    small_icon_button(Icon::Stop, move || stop_label.get()).test_id(&stop_test_id).on_press(move || {
                        root_host.stop(&stop_sid);
                    })
                });

                let made = {
                    let member = m.clone();
                    let pulls = computed(move || github::team_pulls_of(desk, root_host, &member));
                    when(
                        move || pulls.with(|pulls| !pulls.is_empty()),
                        move || {
                            view()
                                .flex_row()
                                .flex_wrap()
                                .gap_1p5()
                                .pl(px(28.0))
                                .pr_3()
                                .pb_2()
                                .child(github::team_pull_chips(gh, pulls, NavZone::Stage, || true))
                        },
                    )
                };

                view()
                    .child(when(move || idx > 0, || view().ml(px(36.0)).h(px(0.5)).bg(|| theme().border.opacity(0.55))))
                    .child(view().flex_row().items_center().pr_1p5().child(main_btn).children(stop_btn))
                    .child(made)
                    .into_element()
            })
            .collect();

        let body = if member_rows.is_empty() {
            view()
                .p_3()
                .child(
                    label(Tr("app.sessions_team.no_child_sessions_started_yet"), Type::Meta)
                        .text_pretty()
                        .text_color(|| theme().muted_foreground),
                )
                .into_element()
        } else {
            view().children(member_rows).into_element()
        };

        view()
            .rounded(|| corner(Corner::Medium))
            .bg(|| theme().card)
            .border_1()
            .border_color(|| theme().border)
            .overflow_hidden()
            .child(
                view()
                    .px_3()
                    .py_2()
                    .border_b(px(0.5))
                    .border_color(|| theme().border.opacity(0.7))
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(label("MEMBERS", Type::Micro).font_weight(STRONG).text_color(|| theme().muted_foreground))
                    .child(
                        label(format!("{} total", snap.members.len()), Type::Micro)
                            .tabular_nums()
                            .text_color(|| theme().muted_foreground),
                    ),
            )
            .child(body)
    };

    view()
        .p_3()
        .gap_3()
        .children(attention_strip)
        .children(paused_banner)
        .child(header_card)
        .child(roster_card)
        .into_element()
}

/// The team's board. Updates redraw its posts and nothing else, so what the person is typing and
/// how far they have scrolled stay as they are.
fn render_board(
    root_host: Host,
    snap: impl Fn() -> TeamSnapshot + Copy + 'static,
    draft: Signal<String>,
) -> AnyElement {
    let touch = fingers();
    let paused = computed(move || snap().wakes_paused);
    let paused_banner = when(
        move || paused.get(),
        || {
            view()
                .mx_3()
                .mt_2()
                .p_2p5()
                .rounded(|| corner(Corner::Small))
                .bg(|| ink(Ink::AttentionWash))
                .border_1()
                .border_color(|| ink(Ink::Attention).opacity(0.35))
                .child(
                    label(Tr("app.sessions_team.automatic_wakes_paused_at_limit_posting"), Type::Micro)
                        .text_pretty()
                        .text_color(|| ink(Ink::AttentionText)),
                )
        },
    );

    let posts = computed(move || snap().posts);
    let feed = dynamic(move || {
        let posts = posts.get();
        untracked(move || board_posts(&posts))
    });

    let mention_targets = computed(move || {
        let mut targets = vec!["all".to_owned(), "root".to_owned()];
        let active = |state| !matches!(state, TeamMemberState::Stopped | TeamMemberState::Failed);
        targets.extend(snap().members.into_iter().filter(|m| active(m.state)).map(|m| m.session.0));
        targets
    });
    let quick_mentions = each(
        move || mention_targets.get(),
        |target: &String| target.clone(),
        move |target, _| {
            let target = target.get_untracked();
            let tag = format!("@{target}");
            let insert_tag = tag.clone();
            pressable()
                .px_2()
                .py(px(if touch { 5.0 } else { 2.0 }))
                .rounded(|| corner(Corner::Small))
                .bg(|| theme().muted)
                .transition_colors()
                .duration(INSTANT)
                .ease_out()
                .hover(|s| s.bg(|| ink(Ink::Selection)))
                .on_press(move || {
                    draft.update(|cur| {
                        if !cur.is_empty() && !cur.ends_with(' ') {
                            cur.push(' ');
                        }
                        cur.push_str(&insert_tag);
                        cur.push(' ');
                    });
                })
                .child(label(tag, Type::Micro).text_color(|| theme().foreground))
        },
    );

    let send_post = move || {
        let body = draft.get_untracked().trim().to_owned();
        if body.is_empty() {
            return;
        }
        draft.set(String::new());
        root_host.board_post(&untracked(snap).root, body);
    };

    let composer =
        view().border_t(px(0.5)).border_color(|| theme().border).bg(|| theme().background).items_center().child(
            view()
                .w_full()
                .max_w(px(BOARD_COLUMN))
                .p_2p5()
                .gap_1p5()
                .child(view().flex_row().flex_wrap().gap_1().child(quick_mentions))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            input()
                                .flex_1()
                                .min_w(px(0.0))
                                .h(px(if touch { 40.0 } else { 32.0 }))
                                .px_2p5()
                                .rounded(|| corner(Corner::Small))
                                .bg(|| theme().muted.opacity(0.65))
                                .border_1()
                                .border_color(|| theme().border)
                                .text_color(|| theme().foreground)
                                .placeholder(tr_string("app.sessions_team.post_to_board_session_or_all"))
                                .placeholder_color(|| color(theme().muted_foreground))
                                .caret_color(|| color(theme().ring))
                                .label(tr_string("app.sessions_team.post_to_team_board"))
                                .return_key_type(ReturnKeyType::Send)
                                .value(move || draft.get())
                                .on_change(move |v: &str| draft.set(v.to_owned()))
                                .on_submit(move |_: &str| send_post())
                                .test_id("team-board-input"),
                        )
                        .child(
                            button(
                                Variant::Primary,
                                if touch { Size::Md } else { Size::Sm },
                                tr("app.sessions_team.post"),
                            )
                            .disabled(move || draft.with(|d| d.trim().is_empty()))
                            .test_id("team-board-send")
                            .accessibility_label(|| Some("Post to team board".into()))
                            .on_press(send_post),
                        ),
                ),
        );

    view()
        .flex_1()
        .min_h(px(0.0))
        .test_id("team-board")
        .child(paused_banner)
        .child(scroll().flex_1().min_h(px(0.0)).child(feed))
        .child(composer)
        .into_element()
}

/// How wide the board's posts and its field get.
const BOARD_COLUMN: f32 = 660.0;

fn board_posts(posts: &[BoardPost]) -> AnyElement {
    let post_views: Vec<AnyElement> = posts
        .iter()
        .map(|post: &BoardPost| {
            let is_user = post.author == "user";
            let is_system = post.author == "system";
            let author_label: SharedString = if is_user {
                tr("app.sessions_team.you")
            } else if is_system {
                tr("app.sessions_team.host")
            } else if !post.author_title.trim().is_empty() {
                format!("{} (@{})", post.author_title.trim(), post.author).into()
            } else {
                format!("@{}", post.author).into()
            };
            let mention_chips: Vec<AnyElement> =
                post.mentions.iter().map(|m| chip(SharedString::from(format!("@{m}"))).into_element()).collect();

            view()
                .p_2p5()
                .rounded(|| corner(Corner::Medium))
                .bg(move || {
                    if is_system {
                        ink(Ink::AttentionWash)
                    } else if is_user {
                        ink(Ink::Selection)
                    } else {
                        theme().card
                    }
                })
                .border_1()
                .border_color(|| theme().border.opacity(0.8))
                .gap_1()
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_1p5()
                        .child(label(author_label, Type::Micro).font_weight(STRONG).text_color(|| theme().foreground))
                        .children(mention_chips)
                        .child(view().flex_1().min_w(px(0.0)))
                        .child(
                            label(format!("#{}", post.seq), Type::Micro)
                                .tabular_nums()
                                .text_color(|| theme().muted_foreground),
                        ),
                )
                .child(brief_text(
                    {
                        let body = SharedString::from(post.body.clone());
                        move || body.clone()
                    },
                    Type::Meta,
                ))
                .into_element()
        })
        .collect();

    if post_views.is_empty() {
        view()
            .p_4()
            .items_center()
            .child(
                label(Tr("app.sessions_team.team_board_is_empty_turn_reports_mention"), Type::Meta)
                    .text_pretty()
                    .text_color(|| theme().muted_foreground),
            )
            .into_element()
    } else {
        view()
            .items_center()
            .child(view().w_full().max_w(px(BOARD_COLUMN)).p_3().gap_2().children(post_views))
            .into_element()
    }
}

fn render_unpaired_remote_member(
    member: &TeamMember,
    tab: Signal<TeamTab>,
    focused: Signal<Option<FocusedMember>>,
) -> AnyElement {
    let chips = member_meta_chips(member);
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
                .rounded(|| corner(Corner::Medium))
                .bg(|| theme().card)
                .border_1()
                .border_color(|| theme().border)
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
                            label(format!("@{}", member.session.0), Type::Micro)
                                .text_color(|| theme().muted_foreground),
                        )
                        .children(chips),
                )
                .child(label(latest, Type::Meta).text_pretty().text_color(|| theme().foreground))
                .children(render_member_tasks(&member.tasks))
                .child(label(note, Type::Micro).text_pretty().text_color(|| theme().muted_foreground))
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
    let summary = move || team.with(|team| team.as_ref().map(|s| team_summary_line(&s.members)).unwrap_or_default());
    view()
        .flex_row()
        .flex_1()
        .min_w(px(0.0))
        .items_center()
        .gap_2()
        .pl_1p5()
        .child(label(title, Type::Meta).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
        .child(label(summary, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground))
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
        Some(untracked(move || switcher_tab_bar(desk, tab, focused)))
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
                            .map(|m| SharedString::from(member_subtitle(&m)))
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
                                .text_color(|| theme().muted_foreground),
                        )
                        .into_element();
                }
                untracked(move || switcher_tab_bar(desk, tab, focused))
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
        let team = computed(move || Self::active_team(desk));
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
                        label(Tr("app.sessions_team.loading_team"), Type::Meta).text_color(|| theme().muted_foreground),
                    )
                    .into_element(),
                Shown::Member(host, fm) => {
                    let title = stored(fm.title);
                    let feed = opened_feed(desk, host, fm.session.clone(), field, gh, true);
                    let reply = compact_reply_bar(desk, host, fm.session, move || {
                        tr_args_string("app.sessions_team.message_name", &[("name", &title.get())])
                    });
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
                Shown::Board(host, root) => render_board(host, latest(team, root), drafts),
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
                    |(_, snap)| tr_args("app.sessions_team.team_n", &[("n", &team_summary_line(&snap.members))]),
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
            |(_, snap)| tr_args("app.sessions_team.team_summary", &[("summary", &team_summary_line(&snap.members))]),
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
    use icebow_client::Update;
    use icebow_proto::{SessionState, SessionSummary, SessionTeam};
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
        app.wait_for("id:stage-session-stop").unwrap();
        app.type_text("id:stage-session-input", "Looks good").unwrap();
        app.wait_for("id:stage-session-send").unwrap();

        app.press("id:update").unwrap();
        app.wait_for("text:Now: Reading files").unwrap();
        assert!(app.screen().layout("id:team-member-feed").unwrap().is_some());
        assert!(app.screen().layout("id:stage-session-stop").unwrap().is_none(), "the update rebuilt the feed");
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
            let snap = stored(sample_snapshot());
            let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));

            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().child(view().p_2().child(switcher_tab_bar(desk, tab, focused))).child(dynamic(
                    move || {
                        let current = snap.get();
                        if let Some(fm) = focused.get()
                            && let Some(m) = current.members.iter().find(|m| m.session == fm.session)
                        {
                            return render_unpaired_remote_member(m, tab, focused);
                        }
                        match tab.get() {
                            TeamTab::Members => render_team_roster(desk, gh, host, move || snap.get(), focused),
                            TeamTab::Board => render_board(host, move || snap.get(), draft),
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
            let snap = stored(sample_snapshot());
            let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));

            view().flex_1().child(view().p_2().child(switcher_tab_bar(desk, tab, focused))).child(dynamic(move || {
                match tab.get() {
                    TeamTab::Members => render_team_roster(desk, gh, host, move || snap.get(), focused),
                    TeamTab::Board => render_board(host, move || snap.get(), draft),
                }
            }))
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
}
