//! Automatic Team & Board Right Stage / Mobile Sheet surface.
//!
//! Appears automatically whenever a session has started other sessions (locally or on paired
//! computers). Shows the live team roster (with each member's provider, model, computer, branch,
//! status, approval requests, and to-do list), the shared `@mention` board, and one-tap live
//! drill-down into any member session.

use std::rc::Rc;

use crate::i18n::{Tr, tr, tr_args, tr_args_string, tr_string};
use icebow_proto::{BoardPost, HostId, SessionId, TaskState, TeamMember, TeamMemberState, TeamSnapshot};
use nsh_base::{input, theme};
use nsh_core::prelude::*;

use super::super::github;
use super::{composer::reply_bar, feed::opened_feed};
use crate::{
    desk::{Desk, TeamDraftMember},
    host::Host,
    keybindings::NavZone,
    stage::{Presentation, Surface, SurfaceBadge, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        BarAction, BarButton, INSTANT, Icon, Ink, NavFocusable, STRONG, Size, TreeStep, TreeStepStatus, TreeTone, Type,
        Variant, brief_text, button, crisp_ring, fingers, icon, ink, is_own_worktree_branch, label, panes, pressable,
        small_icon_button, stage_scroll, step_rail_list, tool_button, tree_meta_text,
    },
};

mod roster;
mod setup;
mod status;
mod tasks;
mod wide;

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
    task_draft: Signal<String>,
    /// The task whose details show.
    opened_task: Signal<Option<u32>>,
    /// Teammates configured in the mid-session empty Team setup panel.
    promote_members: Signal<Vec<TeamDraftMember>>,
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
            task_draft: signal(String::new()),
            opened_task: signal(None),
            promote_members: signal(Vec::new()),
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
    tab: Signal<TeamTab>,
    focused: Signal<Option<FocusedMember>>,
    auto_opened_tasks: Stored<Option<SessionId>>,
) -> AnyElement {
    let tab_state = computed(move || {
        TeamSurface::active_team(desk).map_or((0, 0, TasksTabActivity::Quiet), |(host, team)| {
            let lead = status::lead_member(host, &team);
            (team.posts.len(), status::left_to_do(&team), status::tasks_tab_activity(&team, lead.as_ref()))
        })
    });
    let has_tasks =
        computed(move || TeamSurface::active_team(desk).is_some_and(|(host, _)| host.supports_team_tasks()));
    let compact = !fingers();
    let seg = move |which: TeamTab, title: Tr, glyph: Icon, idx: u16| {
        let active = move || tab.get() == which;
        let count = move || match which {
            TeamTab::Members => 0,
            TeamTab::Board => tab_state.get().0,
            TeamTab::Tasks => tab_state.get().1,
        };
        let task_activity = move || if which == TeamTab::Tasks { tab_state.get().2 } else { TasksTabActivity::Quiet };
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
            .hover(|h| h.text_color(crate::ui::paint::FOREGROUND))
            .style_with(move |s| {
                if active() {
                    s.bg(|| ink(Ink::SegmentActive)).text_color(crate::ui::paint::FOREGROUND)
                } else {
                    s.text_color(crate::ui::paint::MUTED_FG)
                }
            })
            .test_id(match which {
                TeamTab::Members => "team-tab-roster",
                TeamTab::Board => "team-tab-board",
                TeamTab::Tasks => "team-tab-tasks",
            })
            .role(AccessibilityRole::Tab)
            .selected(active)
            .on_press(move || {
                auto_opened_tasks.replace(None);
                focused.set(None);
                tab.set(which);
            })
            .nav_focus_scoped(NavZone::Stage, 0, 160 + idx, false, move || {
                auto_opened_tasks.replace(None);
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
                move || task_activity() != TasksTabActivity::Quiet,
                move || {
                    view()
                        .size(px(6.0))
                        .rounded_full()
                        .flex_shrink_0()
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

    view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(crate::ui::paint::SELECTION)
        .role(AccessibilityRole::Tablist)
        .child(seg(TeamTab::Members, Tr("app.sessions_team.team"), Icon::People, 0))
        .child(seg(TeamTab::Board, Tr("app.sessions_team.board"), Icon::Comment, 1))
        .child(when(move || has_tasks.get(), move || seg(TeamTab::Tasks, Tr("app.sessions_team.tasks"), Icon::Plan, 2)))
        .into_element()
}

fn member_status_mark_for(member: &TeamMember, team: &TeamSnapshot, is_lead: bool) -> AnyElement {
    let slot = view().w(px(16.0)).h(px(18.0)).items_center().justify_center().flex_shrink_0();
    match status::member_row_tone(member, team, is_lead) {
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

fn chip(text_val: SharedString) -> View {
    tinted_chip(text_val, false)
}

fn tinted_chip(text_val: SharedString, live: bool) -> View {
    let text = label(text_val, Type::Micro).number_of_lines(1);
    let text = if live {
        text.font_weight(STRONG).text_color(crate::ui::paint::LIVE)
    } else {
        text.text_color(crate::ui::paint::MUTED_FG)
    };
    view()
        .flex_shrink_0()
        .px_1p5()
        .py(px(1.5))
        .rounded(crate::ui::paint::CORNER_SM)
        .bg(move || if live { ink(Ink::LiveWash) } else { theme().muted })
        .child(text)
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
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(crate::ui::paint::ATTENTION_WASH)
                .border_1()
                .border_color(|| ink(Ink::Attention).opacity(0.35))
                .child(
                    label(Tr("app.sessions_team.automatic_wakes_paused_at_limit_posting"), Type::Micro)
                        .text_pretty()
                        .text_color(crate::ui::paint::ATTENTION_TEXT),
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
                .rounded(crate::ui::paint::CORNER_SM)
                .bg(crate::ui::paint::MUTED)
                .transition_colors()
                .duration(INSTANT)
                .ease_out()
                .hover(|s| s.bg(crate::ui::paint::SELECTION))
                .on_press(move || {
                    draft.update(|cur| {
                        if !cur.is_empty() && !cur.ends_with(' ') {
                            cur.push(' ');
                        }
                        cur.push_str(&insert_tag);
                        cur.push(' ');
                    });
                })
                .child(label(tag, Type::Micro).text_color(crate::ui::paint::FOREGROUND))
        },
    );

    let send_post = move || {
        let body = draft.get_untracked().trim().to_owned();
        if body.is_empty() {
            return;
        }
        if !untracked(|| root_host.connected()) {
            root_host.say(tr_string("i18n_fixes.offline_keep_draft"));
            return;
        }
        draft.set(String::new());
        root_host.board_post(&untracked(snap).root, body);
    };

    let composer = view()
        .border_t(px(0.5))
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::BACKGROUND)
        .items_center()
        .child(
            view()
                .w_full()
                .max_w(px(BOARD_COLUMN))
                .p_2p5()
                .gap_1p5()
                .child(view().flex_row().flex_wrap().gap_1().child(quick_mentions))
                .child(BOARD_ENTRY.field(draft, send_post)),
        );

    view()
        .flex_1()
        .min_h(px(0.0))
        .test_id("team-board")
        .child(paused_banner)
        .child(stage_scroll().child(feed))
        .child(composer)
        .into_element()
}

/// How wide the board's posts and its field get.
const BOARD_COLUMN: f32 = 660.0;

const BOARD_ENTRY: Entry = Entry {
    asks: "app.sessions_team.post_to_board_session_or_all",
    spoken: "app.sessions_team.post_to_team_board",
    send: "app.sessions_team.post",
    test_ids: ["team-board-input", "team-board-send"],
};

/// The words of a line the person writes to the whole team, and the names tests find it by.
struct Entry {
    asks: &'static str,
    spoken: &'static str,
    send: &'static str,
    test_ids: [&'static str; 2],
}

impl Entry {
    fn field(self, draft: Signal<String>, send: impl Fn() + Copy + 'static) -> View {
        let touch = fingers();
        let spoken = self.spoken;
        let [input_id, send_id] = self.test_ids;
        let written = move || draft.with(|draft| !draft.trim().is_empty());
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
                    .rounded(crate::ui::paint::CORNER_SM)
                    .bg(|| theme().muted.opacity(0.65))
                    .border_1()
                    .border_color(crate::ui::paint::BORDER)
                    .text_color(crate::ui::paint::FOREGROUND)
                    .placeholder(Tr(self.asks))
                    .placeholder_color(|| color(theme().muted_foreground))
                    .caret_color(|| color(theme().ring))
                    .label(Tr(spoken))
                    .return_key_type(ReturnKeyType::Send)
                    .value(move || draft.get())
                    .on_change(move |v: &str| draft.set(v.to_owned()))
                    .on_submit(move |_: &str| send())
                    .test_id(input_id),
            )
            .child(
                button(Variant::Primary, if touch { Size::Md } else { Size::Sm }, Tr(self.send))
                    .disabled(move || !written())
                    .test_id(send_id)
                    .accessibility_label(move || Some(tr(spoken)))
                    .on_press(send)
                    .nav_focus_scoped_when(NavZone::Stage, 4, 0, false, written, move || {
                        send();
                        true
                    }),
            )
    }
}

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
                .rounded(crate::ui::paint::CORNER_MD)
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
                        .child(
                            label(author_label, Type::Micro)
                                .font_weight(STRONG)
                                .text_color(crate::ui::paint::FOREGROUND),
                        )
                        .children(mention_chips)
                        .child(view().flex_1().min_w(px(0.0)))
                        .child(
                            label(format!("#{}", post.seq), Type::Micro)
                                .tabular_nums()
                                .text_color(crate::ui::paint::MUTED_FG),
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
                    .text_color(crate::ui::paint::MUTED_FG),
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
                        .child(label(name, Type::Step).font_weight(STRONG))
                        .child(
                            label(format!("@{}", member.session.0), Type::Micro).text_color(crate::ui::paint::MUTED_FG),
                        )
                        .children(chips),
                )
                .child(label(latest, Type::Meta).text_pretty().text_color(crate::ui::paint::FOREGROUND))
                .children({
                    let steps = member_tree_steps(member);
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
        Some(untracked(move || switcher_tab_bar(desk, tab, focused, auto_opened_tasks)))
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
                untracked(move || switcher_tab_bar(desk, tab, focused, auto_opened_tasks))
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
        let (task_draft, opened_task, promote_members, auto_opened_tasks) =
            (self.task_draft, self.opened_task, self.promote_members, self.auto_opened_tasks);
        let team = computed(move || Self::active_team(desk));
        let setup_target = computed(move || desk.team_setup_target());
        let opened = stored(None::<SessionId>);
        effect(move || {
            if active_team_target(desk).is_some() {
                untracked(|| {
                    desk.clear_team_setup();
                    promote_members.set(Vec::new());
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
                if let Some(root) = new_root {
                    opened.replace(Some(root));
                    opened_task.set(None);
                }
                if let Some(auto_state) = next_auto {
                    auto_opened_tasks.replace(auto_state);
                }
                tab.set(next_tab);
            }
        });
        let panel = move |root_host| Panel { desk, root_host, focused, presentation: ctx.presentation };
        // Updates arrive for as long as a member works. Only a change of what is shown builds the
        // panel again: a member's feed keeps its scroll, and a post its words.
        let shown = computed(move || {
            team.with(|team| {
                let Some((root_host, snap)) = team else {
                    return match setup_target.get() {
                        Some((host, sid)) => Shown::Setup(host, sid),
                        None => Shown::Loading,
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
                Shown::Setup(host, root) => setup::render_team_setup(desk, host, root, task_draft, promote_members),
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
                Shown::Board(host, root) => render_board(host, latest(team, root), drafts),
                Shown::Tasks(host, root) => {
                    let tasks = Tasks { panel: panel(host), draft: task_draft, opened: opened_task };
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
    Setup(Host, SessionId),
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
        if !stage.is_surface_open(&SurfaceId::team()) {
            untracked(|| desk.clear_team_setup());
        }
    });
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
