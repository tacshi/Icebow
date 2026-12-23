//! The Team panel filling the window: the board and the members in a side list, and the one chosen
//! beside it.

use crate::i18n::{Tr, tr, tr_string};
use icebow_proto::{SessionId, TeamMember, TeamMemberState, TeamSnapshot};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    FocusedMember, TeamTab, chip, member_display_name, member_is_active, member_state_label, member_status_mark,
    member_subtitle, resolve_member_host,
};
use crate::{
    desk::Desk,
    host::Host,
    keybindings::NavZone,
    screens::{github, stage::dragged},
    stage::Stage,
    ui::{
        Corner, INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, button, corner, fingers, icon, ink,
        label, pressable,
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
    Done,
}

impl Standing {
    const ALL: [Self; 4] = [Self::NeedsYou, Self::Working, Self::Failed, Self::Done];

    fn of(state: TeamMemberState) -> Self {
        match state {
            TeamMemberState::NeedsYou => Self::NeedsYou,
            TeamMemberState::Starting | TeamMemberState::Working => Self::Working,
            TeamMemberState::Failed | TeamMemberState::Unknown => Self::Failed,
            TeamMemberState::Waiting | TeamMemberState::Stopped => Self::Done,
        }
    }

    fn name(self) -> SharedString {
        match self {
            Self::NeedsYou => tr("app.glance_tile.needs_you"),
            Self::Working => tr("app.glance_tile.working"),
            Self::Failed => tr("app.sessions_team.failed"),
            Self::Done => tr("common.done"),
        }
    }

    fn color(self) -> AdaptiveColor {
        match self {
            Self::NeedsYou => ink(Ink::AttentionText),
            Self::Working => ink(Ink::Live),
            Self::Failed => theme().destructive,
            Self::Done => theme().muted_foreground,
        }
    }
}

/// The members under the standings that have any, each in the team's own order.
fn standings(members: &[TeamMember]) -> Vec<(Standing, Vec<&TeamMember>)> {
    Standing::ALL
        .into_iter()
        .map(|standing| (standing, members.iter().filter(|m| Standing::of(m.state) == standing).collect::<Vec<_>>()))
        .filter(|(_, members)| !members.is_empty())
        .collect()
}

fn focus_on(member: &TeamMember) -> FocusedMember {
    FocusedMember { session: member.session.clone(), title: member_display_name(member), host: member.host.clone() }
}

impl Wide {
    fn choose(self, member: FocusedMember) {
        let root_host = self.team.with_untracked(|team| team.as_ref().map(|(host, _)| *host));
        if let Some(root_host) = root_host
            && let Some(host) = untracked(|| resolve_member_host(self.desk, root_host, member.host.as_ref()))
        {
            host.follow(&member.session);
        }
        self.focused.set(Some(member));
    }

    fn choose_board(self) {
        batch(|| {
            self.focused.set(None);
            self.tab.set(TeamTab::Board);
        });
    }

    fn on_board(self) -> bool {
        self.focused.with(Option::is_none) && self.tab.get() == TeamTab::Board
    }

    /// Always has something beside the list while `wide`: the member that most wants looking at,
    /// or the board of a team with none.
    pub fn keep_chosen(self, wide: Memo<bool>) {
        effect(move || {
            if !wide.get() || self.focused.with(Option::is_some) || self.tab.get() == TeamTab::Board {
                return;
            }
            let first = self.team.with(|team| {
                let (_, snap) = team.as_ref()?;
                Some(standings(&snap.members).first().map(|(_, members)| focus_on(members[0])))
            });
            untracked(|| match first {
                Some(Some(member)) => self.choose(member),
                Some(None) => self.choose_board(),
                None => {}
            });
        });
    }

    /// Counts the board as read while it is shown, and from the first time its team is seen.
    pub fn keep_seen(self) {
        effect(move || {
            let newest = self.team.with(|team| {
                let (_, snap) = team.as_ref()?;
                Some((snap.root.clone(), snap.posts.iter().map(|post| post.seq).max().unwrap_or(0)))
            });
            let reading = self.on_board();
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
        let members =
            computed(move || self.team.with(|team| team.as_ref().map(|(_, s)| s.members.clone()).unwrap_or_default()));
        let list = dynamic(move || {
            let members = members.get();
            untracked(move || self.groups(&members))
        });
        let began = signal(SIDE);
        let grip = dragged(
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
        );
        view()
            .relative()
            .flex_shrink_0()
            .style_with(move |s| s.w(px(self.width.get())))
            .border_r(px(1.0))
            .border_color(|| theme().border)
            .test_id("team-side")
            .child(
                scroll()
                    .flex_1()
                    .min_h(px(0.0))
                    .label(Tr("app.sessions_team.team"))
                    .child(view().p_2().gap_0p5().child(self.board_row()).child(list)),
            )
            .child(grip)
    }

    fn board_row(self) -> View {
        let newest = move || {
            self.team.with(|team| {
                let post = team.as_ref().and_then(|(_, snap)| snap.posts.last());
                post.map_or(tr("app.team_wide.no_posts_yet"), |post| {
                    let line = post.body.lines().find(|line| !line.trim().is_empty()).unwrap_or_default();
                    SharedString::from(line.trim().to_owned())
                })
            })
        };
        let unread = computed(move || self.unread());
        let count = when(
            move || unread.get() > 0,
            move || {
                view().flex_shrink_0().px_1p5().rounded_full().bg(|| ink(Ink::LiveWash)).child(
                    label(move || SharedString::from(format!("{} new", unread.get())), Type::Micro)
                        .font_weight(STRONG)
                        .text_color(|| ink(Ink::Live)),
                )
            },
        );
        let mark = view()
            .w(px(16.0))
            .h(px(18.0))
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_color(|| theme().muted_foreground)
            .child(icon(Icon::Comment, 13.0));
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
                    .child(label(Tr("app.sessions_team.board"), Type::Step).font_weight(FontWeight::MEDIUM))
                    .child(count),
            )
            .child(label(newest, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground));
        let row = self
            .row(
                "team-side-board".into(),
                tr("app.sessions_team.board"),
                0,
                move || self.on_board(),
                move || self.choose_board(),
            )
            .child(mark)
            .child(words);
        view().child(row)
    }

    fn groups(self, members: &[TeamMember]) -> View {
        let mut order = 1;
        let groups = standings(members).into_iter().map(|(standing, members)| {
            let heading = view()
                .px_2()
                .pt_3()
                .pb_1()
                .flex_row()
                .gap_1p5()
                .child(label(standing.name(), Type::Micro).font_weight(STRONG).text_color(move || standing.color()))
                .child(
                    label(members.len().to_string(), Type::Micro)
                        .tabular_nums()
                        .text_color(|| theme().muted_foreground),
                );
            let rows: Vec<View> = members
                .into_iter()
                .map(|member| {
                    order += 1;
                    self.member_row(member, order)
                })
                .collect();
            view().gap_0p5().child(heading).children(rows)
        });
        let groups: Vec<View> = groups.collect();
        view().children(groups)
    }

    fn member_row(self, member: &TeamMember, order: u16) -> View {
        let asked = member.request_title.as_deref().filter(|title| !title.trim().is_empty());
        let doing = asked.or(Some(member.activity.as_str()).filter(|line| !line.trim().is_empty()));
        let doing = doing.map_or_else(|| member_state_label(member.state).to_string(), str::to_owned);
        let quiet = |line: String| label(line, Type::Micro).number_of_lines(1).text_color(|| theme().muted_foreground);
        let title = member_display_name(member);
        let spoken = SharedString::from(format!("{title}, {}", member_state_label(member.state)));
        let session = member.session.clone();
        let target = focus_on(member);
        let row = self
            .row(
                format!("team-side-{}", member.session.0),
                spoken,
                order,
                move || self.focused.with(|focused| focused.as_ref().is_some_and(|fm| fm.session == session)),
                move || self.choose(target.clone()),
            )
            .child(member_status_mark(member.state))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap_0p5()
                    .child(label(title, Type::Step).font_weight(FontWeight::MEDIUM).number_of_lines(1))
                    .child(quiet(doing))
                    .child(quiet(member_subtitle(member))),
            );
        view().child(row)
    }

    fn row(
        self,
        test_id: String,
        spoken: SharedString,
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
            .rounded(|| corner(Corner::Medium))
            .transition_colors()
            .duration(INSTANT)
            .ease_out()
            .hover(|s| s.bg(|| theme().muted))
            .style_when(shown, |s| s.bg(|| ink(Ink::Selection)))
            .selected(chosen)
            .test_id(&test_id)
            .accessibility_label(move || Some(spoken.clone()))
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
                Some((*host, snap.members.iter().find(|m| m.session == chosen.session)?.clone()))
            })
        });
        let pulls = computed(move || {
            member.with(|member| {
                member.as_ref().map(|(host, m)| github::team_pulls_of(self.desk, *host, m)).unwrap_or_default()
            })
        });
        let title = move || {
            let name = member.with(|member| member.as_ref().map(|(_, m)| member_display_name(m)));
            SharedString::from(name.unwrap_or_else(|| tr_string("app.sessions_team.board")))
        };
        let under = move || -> SharedString {
            member.with(|member| match member {
                Some((_, m)) => {
                    let sub = member_subtitle(m);
                    if sub.is_empty() {
                        format!("@{}", m.session.0).into()
                    } else {
                        format!("@{} \u{00b7} {sub}", m.session.0).into()
                    }
                }
                None => tr("app.team_wide.everyone_on_the_team_sees_these_posts"),
            })
        };
        let state = dynamic(move || {
            let Some((host, m)) = member.get() else { return view().into_element() };
            let session = m.session.clone();
            let stop = (m.host.is_none() && member_is_active(m.state)).then(|| {
                button(Variant::Default, Size::Sm, Tr("app.ui_line.stop"))
                    .test_id("team-side-stop")
                    .on_press(move || host.stop(&session))
            });
            view()
                .flex_row()
                .flex_shrink_0()
                .items_center()
                .gap_2()
                .child(chip(member_state_label(m.state)))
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
            .border_color(|| theme().border)
            .test_id("team-side-heading")
            .child(label(title, Type::Step).font_weight(STRONG).number_of_lines(1).flex_shrink(1.0).min_w(px(0.0)))
            .child(
                label(under, Type::Micro)
                    .number_of_lines(1)
                    .flex_1()
                    .min_w(px(0.0))
                    .text_color(|| theme().muted_foreground),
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
        let mut members = sample_snapshot().members;
        members.reverse();
        let mut done = members[0].clone();
        done.state = TeamMemberState::Waiting;
        members.insert(0, done);
        let listed: Vec<_> = standings(&members).iter().map(|(under, of)| (under.name(), of.len())).collect();
        assert_eq!(listed, [("Needs you".into(), 1), ("Working".into(), 1), ("Done".into(), 1)]);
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
        app.wait_for("text:@w-fe \u{00b7} Codex \u{00b7} o3 \u{00b7} RockyMac").unwrap();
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
}
