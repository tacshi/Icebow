//! The Team panel filling the window: the board, the tasks and the members in a side list, and the
//! one chosen beside it.

use crate::i18n::{Tr, tr, tr_string};
use icebow_proto::{SessionId, TeamMember, TeamMemberState, TeamSnapshot};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    FocusedMember, Panel, TeamTab, chip, dotted, member_display_name, member_is_active, member_place,
    member_state_label, member_status_mark_for, member_subtitle, status, tinted_chip,
};
use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    screens::{github, stage::dragged},
    stage::{Presentation, Stage},
    ui::{
        FoldPosture, INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, button, fingers, fold_posture,
        icon, ink, label, pressable,
    },
};

pub(super) const SIDE: f32 = 300.0;
const SIDE_LEAST: f32 = 240.0;
const SIDE_MOST: f32 = 420.0;
const GRIP: f32 = 6.0;

/// The team as the panel shows it, and what is chosen in it.
#[derive(Clone, Copy)]
pub(super) struct Wide {
    pub desk: Desk,
    pub gh: github::Open,
    pub team: Memo<Option<(Host, TeamSnapshot)>>,
    pub tab: Signal<TeamTab>,
    pub focused: Signal<Option<FocusedMember>>,
    pub presentation: Memo<Presentation>,
    /// The team whose board was last looked at, and its newest post then.
    pub board_seen: Signal<Option<(SessionId, u64)>>,
    pub width: Signal<f32>,
}

/// What a member's state puts it under in the side list, in the order the list shows them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    NeedsYou,
    Working,
    Failed,
    Waiting,
    Done,
}

impl Standing {
    const ALL: [Self; 5] = [Self::NeedsYou, Self::Working, Self::Failed, Self::Waiting, Self::Done];

    fn of(state: TeamMemberState) -> Self {
        match state {
            TeamMemberState::NeedsYou => Self::NeedsYou,
            TeamMemberState::Starting | TeamMemberState::Working => Self::Working,
            TeamMemberState::Failed | TeamMemberState::Unknown => Self::Failed,
            TeamMemberState::Waiting => Self::Waiting,
            TeamMemberState::Stopped => Self::Done,
        }
    }

    fn name(self) -> SharedString {
        match self {
            Self::NeedsYou => tr("app.glance_tile.needs_you"),
            Self::Working => tr("app.glance_tile.working"),
            Self::Failed => tr("app.sessions_team.failed"),
            Self::Waiting => tr("app.sessions_team.waiting"),
            Self::Done => tr("common.done"),
        }
    }

    fn color(self) -> AdaptiveColor {
        match self {
            Self::NeedsYou => ink(Ink::AttentionText),
            Self::Working => ink(Ink::Live),
            Self::Failed => theme().destructive,
            Self::Waiting | Self::Done => theme().muted_foreground,
        }
    }
}

/// The members under the standings that have any, each in the team's own order.
fn standings(members: &[(TeamMember, bool)]) -> Vec<(Standing, Vec<(&TeamMember, bool)>)> {
    Standing::ALL
        .into_iter()
        .map(|standing| {
            let matching = members
                .iter()
                .filter(|(m, _)| Standing::of(status::effective_state(m)) == standing)
                .map(|(m, is_lead)| (m, *is_lead))
                .collect::<Vec<_>>();
            (standing, matching)
        })
        .filter(|(_, members)| !members.is_empty())
        .collect()
}

fn roster_members(host: Host, snap: &TeamSnapshot) -> Vec<(TeamMember, bool)> {
    let mut out = Vec::with_capacity(snap.members.len() + 1);
    if let Some(lead) = status::lead_member(host, snap) {
        out.push((lead, true));
    }
    out.extend(snap.members.iter().cloned().map(|m| (m, false)));
    out
}

impl Wide {
    fn choose(self, member: FocusedMember) {
        let root_host = self.team.with_untracked(|team| team.as_ref().map(|(host, _)| *host));
        if let Some(root_host) = root_host {
            let Self { desk, focused, presentation, .. } = self;
            Panel { desk, root_host, focused, presentation }.open(member);
        }
    }

    fn choose_tab(self, tab: TeamTab) {
        batch(|| {
            self.focused.set(None);
            self.tab.set(tab);
        });
    }

    fn is_on(self, tab: TeamTab) -> bool {
        self.focused.with(Option::is_none) && self.tab.get() == tab
    }

    /// Always has something beside the list while `wide`: the member that most wants looking at, or
    /// for a team with none its tasks, or its board.
    pub fn keep_chosen(self, wide: Memo<bool>) {
        effect(move || {
            if !wide.get() || self.focused.with(Option::is_some) || self.tab.get() != TeamTab::Members {
                return;
            }
            let first = self.team.with(|team| {
                let (host, snap) = team.as_ref()?;
                let all = roster_members(*host, snap);
                let skip_lead = self.desk.is_open(host, &snap.root);
                let member = standings(&all)
                    .into_iter()
                    .flat_map(|(_, members)| members)
                    .find(|(_, is_lead)| !(*is_lead && skip_lead))
                    .map(|(m, _)| FocusedMember::of(m));
                Some(member.ok_or_else(|| match TeamTab::Members.opening(snap, host.supports_team_tasks()) {
                    TeamTab::Members => TeamTab::Board,
                    tab => tab,
                }))
            });
            untracked(|| match first {
                Some(Ok(member)) => self.choose(member),
                Some(Err(tab)) => self.choose_tab(tab),
                None => {}
            });
        });
    }

    /// Counts the board as read while it is shown, and from the first time its team is seen.
    pub fn keep_seen(self) {
        effect(move || {
            let newest = self.team.with(|team| {
                let (_, snap) = team.as_ref()?;
                Some((snap.root.clone(), snap.newest_post))
            });
            let reading = self.is_on(TeamTab::Board);
            let Some(newest) = newest else { return };
            let known = self.board_seen.with_untracked(|seen| seen.as_ref().is_some_and(|(root, _)| *root == newest.0));
            if reading || !known {
                self.board_seen.set(Some(newest));
            }
        });
    }

    fn unread(self) -> usize {
        let seen = self.board_seen.get();
        self.team.with(|team| {
            let (Some((_, snap)), Some((root, seen))) = (team, seen) else { return 0 };
            if snap.root != root {
                return 0;
            }
            snap.posts.iter().filter(|post| post.seq > seen && post.author != "user").count()
        })
    }

    pub fn side(self, stage: Stage) -> View {
        let roster = computed(move || {
            self.team.with(|team| {
                let (host, snap) = team.as_ref()?;
                Some((snap.clone(), roster_members(*host, snap)))
            })
        });
        let list = dynamic(move || {
            let Some((snap, members)) = roster.get() else { return view().into_element() };
            untracked(move || self.groups(&snap, &members).into_element())
        });
        let has_tasks =
            computed(move || self.team.with(|team| team.as_ref().is_some_and(|(host, _)| host.supports_team_tasks())));
        let tasks = when(move || has_tasks.get(), move || self.tasks_row());
        let began = signal(SIDE);
        let is_book = move || matches!(fold_posture(), FoldPosture::Book { .. });
        let side_w = move || match fold_posture() {
            FoldPosture::Book { left_width, .. } => left_width,
            _ => self.width.get(),
        };
        let grip = when(
            move || !is_book(),
            move || {
                dragged(
                    view()
                        .absolute()
                        .right_0()
                        .top_0()
                        .bottom_0()
                        .w(px(GRIP))
                        .cursor(Cursor::ColResize)
                        .test_id("team-side-resize"),
                    stage,
                    move || began.set(self.width.get_untracked()),
                    move |moved| self.width.set((began.get_untracked() + moved.x.0).clamp(SIDE_LEAST, SIDE_MOST)),
                    || {},
                    move || self.width.set(SIDE),
                )
            },
        );
        view()
            .relative()
            .flex_shrink_0()
            .style_with(move |s| s.w(px(side_w())))
            .style_when(move || !is_book(), |s| s.border_r(px(0.5)).border_color(crate::ui::paint::BORDER))
            .test_id("team-side")
            .child(
                scroll()
                    .flex_1()
                    .min_h(px(0.0))
                    .fading_edge_length(|| nsh_core::FadingEdge::both(px(12.0)))
                    .label(Tr("app.sessions_team.team"))
                    .child(view().p_2().gap_0p5().child(self.board_row()).child(tasks).child(list)),
            )
            .child(grip)
    }

    fn board_row(self) -> View {
        let newest = move || {
            self.team.with(|team| {
                let Some((host, snap)) = team else { return tr("app.team_wide.no_posts_yet") };
                match snap.posts.last() {
                    Some(post) => {
                        let line = post.body.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
                        SharedString::from(line.trim().to_owned())
                    }
                    None if host.gave_up_on_team(&snap.root) => tr("host.could_not_read_the_team_board"),
                    None if snap.newest_post > 0 => tr("app.sessions_team.loading_team"),
                    None => tr("app.team_wide.no_posts_yet"),
                }
            })
        };
        let unread = computed(move || self.unread());
        let total = computed(move || self.team.with(|team| team.as_ref().map_or(0, |(_, s)| s.posts.len())));
        let count = dynamic(move || {
            let n_unread = unread.get();
            if n_unread > 0 {
                return view()
                    .flex_shrink_0()
                    .px_1p5()
                    .rounded_full()
                    .bg(crate::ui::paint::LIVE_WASH)
                    .child(
                        label(SharedString::from(format!("{n_unread} new")), Type::Micro)
                            .font_weight(STRONG)
                            .text_color(crate::ui::paint::LIVE),
                    )
                    .into_element();
            }
            let n_total = total.get();
            if n_total > 0 {
                return label(SharedString::from(n_total.to_string()), Type::Micro)
                    .tabular_nums()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
                    .into_element();
            }
            view().into_element()
        });
        self.tab_row(TeamTab::Board, "app.sessions_team.board", Icon::Comment, newest, count)
    }

    fn tasks_row(self) -> View {
        let line = move || {
            self.team.with(|team| match team {
                Some((_, snap)) if !snap.tasks.is_empty() => status::done_line(snap),
                _ => tr("app.sessions_team.no_tasks_yet"),
            })
        };
        let ratio = computed(move || {
            self.team.with(|team| {
                let (_, snap) = team.as_ref()?;
                if snap.tasks.is_empty() {
                    return None;
                }
                let done = snap.tasks.iter().filter(|t| t.status == icebow_proto::TeamTaskStatus::Done).count();
                Some(SharedString::from(format!("{done}/{}", snap.tasks.len())))
            })
        });
        let activity = computed(move || {
            self.team.with(|team| {
                let Some((host, snap)) = team.as_ref() else { return status::TasksTabActivity::Quiet };
                let lead = status::lead_member(*host, snap);
                status::tasks_tab_activity(snap, lead.as_ref())
            })
        });
        let dot = when(
            move || activity.get() != status::TasksTabActivity::Quiet,
            move || {
                view().size(px(7.0)).rounded_full().flex_shrink_0().accessibility_elements_hidden(true).bg(move || {
                    if activity.get() == status::TasksTabActivity::NeedsYou {
                        ink(Ink::Attention)
                    } else {
                        ink(Ink::Live)
                    }
                })
            },
        );
        let count = when(
            move || ratio.with(Option::is_some),
            move || {
                label(move || ratio.get().unwrap_or_default(), Type::Micro)
                    .tabular_nums()
                    .flex_shrink_0()
                    .text_color(crate::ui::paint::MUTED_FG)
            },
        );
        let trailing = view().flex_row().flex_shrink_0().items_center().gap_1p5().child(dot).child(count);
        self.tab_row(TeamTab::Tasks, "app.sessions_team.tasks", Icon::Plan, line, trailing)
    }

    /// A row for what the whole team shares, over the rows of its members.
    fn tab_row(
        self,
        tab: TeamTab,
        name: &'static str,
        glyph: Icon,
        line: impl Fn() -> SharedString + 'static,
        count: impl IntoElement,
    ) -> View {
        let mark = view()
            .w(px(16.0))
            .h(px(18.0))
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_color(crate::ui::paint::MUTED_FG)
            .child(icon(glyph, 13.0));
        let words = view()
            .flex_1()
            .min_w(px(0.0))
            .gap_0p5()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_1p5()
                    .child(label(Tr(name), Type::Step).font_weight(FontWeight::MEDIUM))
                    .child(count),
            )
            .child(label(line, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG));
        let (test_id, order) = if tab == TeamTab::Tasks { ("team-side-tasks", 1) } else { ("team-side-board", 0) };
        let row = self
            .row(test_id.into(), move || tr(name), order, move || self.is_on(tab), move || self.choose_tab(tab))
            .child(mark)
            .child(words);
        view().child(row)
    }

    fn groups(self, snap: &TeamSnapshot, members: &[(TeamMember, bool)]) -> View {
        let mut order = 2;
        let groups = standings(members).into_iter().map(|(standing, members)| {
            let heading = view()
                .px_2()
                .pt_3()
                .pb_1()
                .flex_row()
                .gap_1p5()
                .child(label(standing.name(), Type::Micro).font_weight(STRONG).text_color(move || standing.color()))
                .child(
                    label(members.len().to_string(), Type::Micro).tabular_nums().text_color(crate::ui::paint::MUTED_FG),
                );
            let rows: Vec<View> = members
                .into_iter()
                .map(|(member, is_lead)| {
                    order += 1;
                    self.member_row(snap, member, is_lead, order)
                })
                .collect();
            view().gap_0p5().child(heading).children(rows)
        });
        let groups: Vec<View> = groups.collect();
        view().children(groups)
    }

    fn member_row(self, snap: &TeamSnapshot, member: &TeamMember, is_lead: bool, order: u16) -> View {
        let effective = status::effective_state(member);
        let asked = member.request_title.as_deref().filter(|title| !title.trim().is_empty());
        let doing = asked.or(Some(member.activity.as_str()).filter(|line| !line.trim().is_empty()));
        let doing = doing.map_or_else(|| member_state_label(effective).to_string(), str::to_owned);
        let quiet = |line: String| label(line, Type::Micro).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG);
        let title = member_display_name(member);
        let spoken_text = status::spoken_member_label(member, &snap.tasks, is_lead, false, false);
        let spoken = move || spoken_text.clone();
        let session = member.session.clone();
        let target = FocusedMember::of(member);
        let lead_badge = is_lead.then(|| tinted_chip(tr("app.sessions_team.lead"), member_is_active(effective)));
        let task_badge = status::primary_task_tag(&member.session, &snap.tasks, member_is_active(effective))
            .map(|(tag, live)| tinted_chip(SharedString::from(tag), live));
        let row = self
            .row(
                format!("team-side-{}", member.session.0),
                spoken,
                order,
                move || self.focused.with(|focused| focused.as_ref().is_some_and(|fm| fm.session == session)),
                move || self.choose(target.clone()),
            )
            .child(member_status_mark_for(member, snap, is_lead))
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
                                label(title, Type::Step)
                                    .font_weight(FontWeight::MEDIUM)
                                    .number_of_lines(1)
                                    .min_w(px(0.0))
                                    .flex_shrink(1.0),
                            )
                            .children(lead_badge)
                            .children(task_badge),
                    )
                    .child(quiet(doing))
                    .child(quiet(member_subtitle(member))),
            );
        view().child(row)
    }

    fn row(
        self,
        test_id: String,
        spoken: impl Fn() -> SharedString + 'static,
        order: u16,
        chosen: impl Fn() -> bool + Clone + 'static,
        choose: impl Fn() + Clone + 'static,
    ) -> nsh_base::ButtonElement {
        let press = choose.clone();
        let shown = chosen.clone();
        pressable()
            .w_full()
            .flex_row()
            .items_start()
            .gap_2()
            .px_2()
            .py_1p5()
            .min_h(px(if fingers() { 48.0 } else { 38.0 }))
            .rounded(crate::ui::paint::CORNER_MD)
            .transition_colors()
            .duration(INSTANT)
            .ease_out()
            .hover(|s| s.bg(crate::ui::paint::MUTED))
            .style_when(shown, |s| s.bg(crate::ui::paint::SELECTION))
            .selected(chosen)
            .test_id(&test_id)
            .accessibility_label(move || Some(spoken()))
            .on_press(press)
            .nav_focus_scoped(NavZone::Stage, 2, order, false, move || {
                choose();
                true
            })
    }

    /// Names what is beside the list, and stops it while it works here.
    pub fn heading(self) -> View {
        let member = computed(move || {
            let chosen = self.focused.get()?;
            self.team.with(|team| {
                let (host, snap) = team.as_ref()?;
                if let Some(m) = snap.members.iter().find(|m| m.session == chosen.session) {
                    return Some((*host, m.clone()));
                }
                if chosen.session == snap.root {
                    return status::lead_member(*host, snap).map(|lead| (*host, lead));
                }
                None
            })
        });
        let pulls = computed(move || {
            member.with(|member| {
                member.as_ref().map(|(host, m)| github::team_pulls_of(self.desk, *host, m)).unwrap_or_default()
            })
        });
        let title = move || {
            let name = member.with(|member| member.as_ref().map(|(_, m)| member_display_name(m)));
            let on_tasks = self.tab.get() == TeamTab::Tasks;
            let shared = if on_tasks { "app.sessions_team.tasks" } else { "app.sessions_team.board" };
            SharedString::from(name.unwrap_or_else(|| tr_string(shared)))
        };
        let under = move || -> SharedString {
            member.with(|member| match member {
                Some((_, m)) => dotted([&format!("@{}", m.session.0), &member_place(m)]).into(),
                None if self.tab.get() == TeamTab::Tasks => {
                    self.team.with(|team| team.as_ref().map(|(_, snap)| status::done_line(snap)).unwrap_or_default())
                }
                None => tr("app.team_wide.everyone_on_the_team_sees_these_posts"),
            })
        };
        let state = dynamic(move || {
            let Some((host, m)) = member.get() else { return view().into_element() };
            let session = m.session.clone();
            let effective = status::effective_state(&m);
            let stop = (m.host.is_none() && member_is_active(effective)).then(|| {
                button(Variant::Default, Size::Sm, Tr("app.ui_line.stop"))
                    .test_id("team-side-stop")
                    .on_press(move || host.stop(&session))
            });
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child(chip(member_state_label(effective)))
                .children(stop)
                .into_element()
        });
        view()
            .flex_shrink_0()
            .flex_row()
            .items_center()
            .gap_2()
            .h(px(if fingers() { 52.0 } else { 42.0 }))
            .px_4()
            .border_b(px(0.5))
            .border_color(crate::ui::paint::BORDER)
            .test_id("team-side-heading")
            .child(label(title, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
            .child(
                label(under, Type::Micro)
                    .number_of_lines(1)
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .child(github::team_pull_chips(self.gh, pulls, NavZone::Stage, || true))
            .child(state)
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    use super::{super::tests::sample_snapshot, *};

    #[test]
    fn members_are_listed_under_what_they_need_and_empty_standings_are_left_out() {
        let mut members: Vec<_> = sample_snapshot().members.into_iter().rev().map(|m| (m, false)).collect();
        let mut waiting = members[0].0.clone();
        waiting.state = TeamMemberState::Waiting;
        let mut done = members[0].0.clone();
        done.state = TeamMemberState::Stopped;
        members.insert(0, (waiting, false));
        members.insert(0, (done, false));
        let listed: Vec<_> = standings(&members).iter().map(|(under, of)| (under.name(), of.len())).collect();
        assert_eq!(listed, [("Needs you".into(), 1), ("Working".into(), 1), ("Waiting".into(), 1), ("Done".into(), 1)]);
    }

    #[test]
    fn the_full_panel_lists_the_team_beside_what_is_chosen() {
        #[component]
        fn WideHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-team-wide-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let team = signal(sample_snapshot());
            let wide = Wide {
                desk,
                gh: github::Open::new(desk, crate::screens::settings::Opener::new(signal(None))),
                team: computed(move || Some((host, team.get()))),
                tab: signal(TeamTab::Members),
                focused: signal(None),
                presentation: computed(|| Presentation::Full),
                board_seen: signal(None),
                width: signal(SIDE),
            };
            wide.keep_chosen(computed(|| true));
            wide.keep_seen();
            let post = move || {
                team.update(|team| {
                    let mut post = team.posts[0].clone();
                    (post.seq, post.body) = (2, "Benchmarks are in".into());
                    team.posts.push(post);
                    team.newest_post = 2;
                });
            };
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().child(nsh_base::button().test_id("post").on_press(post).child(text("Post"))).child(
                    view()
                        .flex_1()
                        .flex_row()
                        .child(wide.side(desk.stage()))
                        .child(view().flex_1().child(wide.heading())),
                )
            })
        }

        let mut config = EngineConfig::new(Root::of::<WideHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(1200.0), Points(720.0));
        let mut app = Headless::start(config).unwrap();

        // The member that needs the person is beside the list from the start.
        app.wait_for("text:Needs you").unwrap();
        app.wait_for("text:@w-fe \u{00b7} RockyMac").unwrap();
        assert_eq!(app.screen().layout("id:team-side").unwrap().unwrap().bounds.size.width, Points(SIDE));

        app.press("id:team-side-w-gpu").unwrap();
        app.wait_for("text:/^@w-gpu /").unwrap();

        // A post made while the board is not read is counted until it is.
        app.press("id:post").unwrap();
        app.wait_for("text:1 new").unwrap();
        app.press("id:team-side-board").unwrap();
        app.wait_for("text:Everyone on the team sees these posts").unwrap();
        assert!(app.screen().layout("text:1 new").unwrap().is_none());
    }

    #[test]
    fn wide_default_choice_skips_the_lead_when_it_is_already_open() {
        use icebow_client::Update;
        use icebow_proto::{SessionState, SessionSummary, SessionTeam};

        use crate::screens::sessions::inbox::gone;

        #[component]
        fn OpenLeadWideHarness() -> impl IntoElement {
            let home = std::env::temp_dir().join(format!("icebow-team-wide-lead-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&home);
            let desk = Desk::test_with_homes(std::slice::from_ref(&home));
            let host = desk.hosts().into_iter().next().expect("test host");
            let root = SessionId("w-root".into());
            let mut snap = sample_snapshot();
            snap.members[0].state = TeamMemberState::Working;
            let lead = SessionSummary {
                title: "Ship Team & Board".into(),
                state: SessionState::Running,
                settled: false,
                turns: 3,
                team: Some(SessionTeam {
                    root: root.clone(),
                    root_host: None,
                    root_computer: None,
                    is_root: true,
                    working: 2,
                    waiting: 0,
                    needs_you: 0,
                    total_members: 2,
                    has_tasks: false,
                    planned: false,
                }),
                ..gone(&root)
            };
            host.hear_for_test(Update::Sessions(vec![lead]));
            host.open(&root);
            let team = signal(snap);
            let wide = Wide {
                desk,
                gh: github::Open::new(desk, crate::screens::settings::Opener::new(signal(None))),
                team: computed(move || Some((host, team.get()))),
                tab: signal(TeamTab::Members),
                focused: signal(None),
                presentation: computed(|| Presentation::Full),
                board_seen: signal(None),
                width: signal(SIDE),
            };
            wide.keep_chosen(computed(|| true));
            nsh_core::element::desktop::window().id("main").open(true).content(move || {
                view().flex_1().flex_row().child(wide.side(desk.stage())).child(view().flex_1().child(wide.heading()))
            })
        }

        let mut config = EngineConfig::new(Root::of::<OpenLeadWideHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(1200.0), Points(720.0));
        let mut app = Headless::start(config).unwrap();

        // Lead is working and listed in Working, but since Lead is already open in Main, the
        // default chosen member beside the list is the working child `@w-fe`, not `@w-root`.
        app.wait_for("text:@w-fe \u{00b7} RockyMac").unwrap();
        assert!(app.screen().layout("text:/^@w-root/").unwrap().is_none());
    }
}
