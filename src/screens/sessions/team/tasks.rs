//! The team's tasks in its panel: what is to do and in what order, who does what, and what is done.

use crate::i18n::{Tr, tr_args_string, tr_string};
use icebow_proto::{TeamMember, TeamMemberState, TeamSnapshot, TeamTask, TeamTaskEdit, TeamTaskStatus};
use nsh_base::theme;
use nsh_core::prelude::*;

use super::{
    BOARD_COLUMN, Entry, FocusedMember, InMain, Panel, dotted, member_display_name, member_is_active,
    status::{self, task_status_name as status_name},
};
use crate::{
    keybindings::NavZone,
    ui::{
        INSTANT, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, brief_text, button, crisp_ring,
        disclosure_chevron, fingers, icon, ink, label, line_arrives, pressable, quiet_tree_card, stage_scroll,
        touch_target, tree_row_divider,
    },
};

/// What a task goes through, in the order the panel shows it.
const COURSE: [TeamTaskStatus; 4] =
    [TeamTaskStatus::Todo, TeamTaskStatus::Doing, TeamTaskStatus::Review, TeamTaskStatus::Done];

/// The width from which there is room for all of [`COURSE`] side by side.
const SIDE_BY_SIDE: f32 = 760.0;

pub(super) const TASK_ENTRY: Entry = Entry {
    asks: "app.sessions_team.add_a_task",
    spoken: "app.sessions_team.add_a_task",
    send: "common.add",
    test_ids: ["team-task-input", "team-task-send"],
};

/// The tasks of a team as the panel shows them.
#[derive(Clone, Copy)]
pub(super) struct Tasks {
    pub panel: Panel,
    /// The new task being written, kept while the panel shows something else.
    pub draft: Signal<String>,
    /// The task whose details show.
    pub opened: Signal<Option<u32>>,
}

/// How a task stands, for its mark and the words under its title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    Waits,
    Ready,
    /// Its owner has a turn going, or rests between two.
    Doing {
        works: bool,
    },
    NeedsYou,
    /// Its owner stopped or failed before it was done.
    Left,
    Review,
    Done,
}

impl Standing {
    fn of(task: &TeamTask, team: &TeamSnapshot, lead: Option<&TeamMember>) -> Self {
        match task.status {
            TeamTaskStatus::Done | TeamTaskStatus::Removed => return Self::Done,
            TeamTaskStatus::Todo | TeamTaskStatus::Unknown => {
                return if task.waits_for(&team.tasks).is_empty() { Self::Ready } else { Self::Waits };
            }
            TeamTaskStatus::Doing | TeamTaskStatus::Review => {}
        }
        let review = task.status == TeamTaskStatus::Review;
        match status::owner_state(task, team, lead) {
            Some(TeamMemberState::NeedsYou) => Self::NeedsYou,
            Some(TeamMemberState::Stopped | TeamMemberState::Failed) if !review => Self::Left,
            _ if review => Self::Review,
            state => Self::Doing { works: state.is_some_and(member_is_active) },
        }
    }

    /// What it says beside who does the task, if its place in the list does not say it all.
    fn says(self, task: &TeamTask, team: &TeamSnapshot) -> String {
        match self {
            Self::Ready => tr_string("app.sessions_team.task_ready"),
            Self::Waits => {
                let first: Vec<String> = task.waits_for(&team.tasks).iter().map(|id| format!("#{id}")).collect();
                tr_args_string("app.sessions_team.task_after", &[("tasks", &first.join(", "))])
            }
            Self::NeedsYou => tr_string("app.sessions_team.needs_you"),
            Self::Left => tr_string("app.sessions_team.task_owner_stopped"),
            Self::Doing { .. } | Self::Review | Self::Done => String::new(),
        }
    }

    fn mark(self) -> AnyElement {
        let slot = view().w(px(16.0)).h(px(20.0)).items_center().justify_center().flex_shrink_0();
        let ring = |strong: bool| {
            let line = move || theme().muted_foreground.opacity(if strong { 0.9 } else { 0.4 });
            view().size(px(9.0)).rounded_full().border(px(1.5)).border_color(line)
        };
        let dot = |of: Ink| view().size(px(8.0)).rounded_full().bg(move || ink(of));
        match self {
            Self::Waits => slot.child(ring(false)),
            Self::Ready => slot.child(ring(true)),
            Self::Doing { works: true } => slot.child(crisp_ring(Ink::Live, 12.0)),
            Self::Doing { works: false } | Self::Review => slot.child(dot(Ink::Live)),
            Self::NeedsYou => slot.child(dot(Ink::Attention)),
            Self::Left => slot.text_color(crate::ui::paint::DESTRUCTIVE).child(icon(Icon::Close, 13.0)),
            Self::Done => slot.text_color(crate::ui::paint::SUCCESS).child(icon(Icon::Check, 13.0)),
        }
        .into_element()
    }
}

/// Which part of [`COURSE`] shows `task`: one a newer Icebow put elsewhere is still to do.
fn place(task: &TeamTask) -> TeamTaskStatus {
    if COURSE.contains(&task.status) { task.status } else { TeamTaskStatus::Todo }
}

fn owner_of<'a>(task: &TeamTask, team: &'a TeamSnapshot) -> Option<&'a TeamMember> {
    let owner = task.owner.as_ref()?;
    team.members.iter().find(|member| member.session == *owner)
}

/// Who does `task`: the session's title and its agent.
fn owner_name(task: &TeamTask, team: &TeamSnapshot) -> String {
    match (owner_of(task, team), &task.owner) {
        (Some(member), _) => dotted([&member_display_name(member), member.agent_name.as_str()]),
        (None, Some(owner)) if *owner == team.root => tr_string("app.sessions_team.lead"),
        (None, Some(owner)) => format!("@{}", owner.0),
        (None, None) => String::new(),
    }
}

/// The place of a control in the order the arrow keys go through the tasks: the row of task `id`
/// under `status`, or the `nth` control of its details.
fn nav_order(status: TeamTaskStatus, id: u32, nth: u16) -> u16 {
    let place = COURSE.iter().position(|place| *place == status).unwrap_or_default() as u16;
    let id = id.min(2047) as u16;
    (place << 14) + (id << 3) + nth.min(7)
}

impl Tasks {
    /// The team's tasks under what each goes through, over a field for a new one. Updates redraw
    /// the tasks they change and nothing else.
    pub fn show(self, snap: impl Fn() -> TeamSnapshot + Copy + 'static) -> AnyElement {
        let across = signal(0.0_f32);
        // Side by side every place shows, so that an empty one says so; stacked, those with tasks.
        let places = computed(move || {
            let side_by_side = across.get() >= SIDE_BY_SIDE;
            let tasks = snap().tasks;
            let shows = |status: &TeamTaskStatus| side_by_side || tasks.iter().any(|task| place(task) == *status);
            let places: Vec<_> = COURSE.into_iter().filter(|_| !tasks.is_empty()).filter(shows).collect();
            (side_by_side, places)
        });
        let lists = dynamic(move || {
            let (side_by_side, places) = places.get();
            if places.is_empty() {
                let none = label(Tr("app.sessions_team.no_tasks_yet"), Type::Meta).text_pretty();
                return view().p_4().items_center().child(none.text_color(crate::ui::paint::MUTED_FG)).into_element();
            }
            let lists = places.into_iter().map(|status| self.list(status, side_by_side, snap));
            let lists: Vec<View> = untracked(|| lists.collect());
            let all = view().gap_3().p_3().children(lists);
            if side_by_side { all.flex_row().items_start() } else { all }.into_element()
        });
        let add = move || {
            let title = self.draft.get_untracked().trim().to_owned();
            if title.is_empty() {
                return;
            }
            let edit = TeamTaskEdit { title: Some(title), ..TeamTaskEdit::default() };
            if self.panel.root_host.change_task(&untracked(snap).root, edit) {
                self.draft.set(String::new());
            }
        };
        view()
            .flex_1()
            .min_h(px(0.0))
            .test_id("team-tasks")
            .on_layout(move |bounds: &Bounds<Points>| {
                let now = bounds.size.width.0;
                if (across.get_untracked() - now).abs() > 0.5 {
                    across.set(now);
                }
            })
            .child(stage_scroll().child(lists))
            .child(
                view()
                    .border_t(px(0.5))
                    .border_color(crate::ui::paint::BORDER)
                    .bg(crate::ui::paint::BACKGROUND)
                    .items_center()
                    .child(view().w_full().max_w(px(BOARD_COLUMN)).p_2p5().child(TASK_ENTRY.field(self.draft, add))),
            )
            .into_element()
    }

    fn list(
        self,
        status: TeamTaskStatus,
        side_by_side: bool,
        snap: impl Fn() -> TeamSnapshot + Copy + 'static,
    ) -> View {
        let tasks = computed(move || snap().tasks.into_iter().filter(|task| place(task) == status).collect::<Vec<_>>());
        let count = move || tasks.with(Vec::len);
        let heading = view()
            .flex_row()
            .gap_1p5()
            .px_1()
            .pb_1()
            .child(
                label(move || status_name(status), Type::Micro)
                    .font_weight(STRONG)
                    .text_color(crate::ui::paint::MUTED_FG),
            )
            .child(
                label(move || SharedString::from(count().to_string()), Type::Micro)
                    .tabular_nums()
                    .text_color(crate::ui::paint::MUTED_FG),
            );
        let rows = move || {
            each(
                move || tasks.get(),
                |task: &TeamTask| task.id,
                move |task, at| {
                    let id = task.with_untracked(|task| task.id);
                    view()
                        .child(when(move || at.get() > 0, tree_row_divider))
                        .child(self.row(task, snap))
                        .child(when(move || self.opened.get() == Some(id), move || self.details(task, snap)))
                },
            )
        };
        let list = view()
            .test_id(&format!("team-tasks-{}", status.as_str()))
            .child(heading)
            .child(when(move || count() > 0, move || quiet_tree_card(|| false, rows())));
        if side_by_side { list.flex_1().min_w(px(0.0)) } else { list.w_full() }
    }

    fn row(self, task: ReadSignal<TeamTask>, snap: impl Fn() -> TeamSnapshot + Copy + 'static) -> impl IntoElement {
        let touch = fingers();
        let (id, order) = task.with_untracked(|task| (task.id, nav_order(place(task), task.id, 0)));
        let standing = computed(move || {
            task.with(|task| {
                let team = snap();
                let lead = status::lead_member(self.panel.root_host, &team);
                Standing::of(task, &team, lead.as_ref())
            })
        });
        let is_open = move || self.opened.get() == Some(id);
        let turn = move || self.opened.update(|opened| *opened = (*opened != Some(id)).then_some(id));
        let under = computed(move || {
            task.with(|task| {
                let team = snap();
                dotted([&standing.get().says(task, &team), &owner_name(task, &team)])
            })
        });
        let mark = dynamic(move || {
            let standing = standing.get();
            untracked(|| standing.mark())
        });
        pressable()
            .w_full()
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
            .test_id(&format!("team-task-{id}"))
            .accessibility_label(move || {
                let said = task.with(|task| format!("#{id} {}, {}", task.title, status_name(place(task))));
                Some(under.with(|under| if under.is_empty() { said.into() } else { format!("{said}, {under}").into() }))
            })
            .expanded(move || Some(is_open()))
            .on_press(turn)
            .nav_focus_scoped(NavZone::Stage, 3, order, false, move || {
                turn();
                true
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
                            .gap_1p5()
                            .child(
                                label(format!("#{id}"), Type::Step)
                                    .tabular_nums()
                                    .line_height(px(20.0))
                                    .flex_shrink_0()
                                    .text_color(crate::ui::paint::MUTED_FG),
                            )
                            .child(
                                label(move || SharedString::from(task.with(|task| task.title.clone())), Type::Step)
                                    .line_height(px(20.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .min_w(px(0.0))
                                    .flex_shrink(1.0),
                            ),
                    )
                    .child(when(
                        move || under.with(|under| !under.is_empty()),
                        move || {
                            label(move || SharedString::from(under.get()), Type::Micro).text_color(move || {
                                match standing.get() {
                                    Standing::NeedsYou => ink(Ink::AttentionText),
                                    Standing::Left => theme().destructive,
                                    _ => theme().muted_foreground,
                                }
                            })
                        },
                    )),
            )
            .child(view().min_h(px(20.0)).items_center().justify_center().child(disclosure_chevron(is_open)))
    }

    /// What the task says beside its title, where the person can move it, and the way to its owner.
    fn details(self, task: ReadSignal<TeamTask>, snap: impl Fn() -> TeamSnapshot + Copy + 'static) -> View {
        let words = move || SharedString::from(task.with(|task| task.details.clone()));
        let owner = computed(move || {
            task.with(|task| {
                let team = snap();
                if let Some(member) = owner_of(task, &team) {
                    return Some(member.clone());
                }
                if task.owner.as_ref() == Some(&team.root) {
                    return status::lead_member(self.panel.root_host, &team);
                }
                None
            })
        });
        let (id, at) = task.with_untracked(|task| (task.id, place(task)));
        let moves = dynamic(move || {
            let now = task.with(|task| task.status);
            let go = |status: TeamTaskStatus, variant: Variant, nth: u16| {
                let press = move || {
                    let edit = TeamTaskEdit { task: Some(id), status: Some(status), ..TeamTaskEdit::default() };
                    self.panel.root_host.change_task(&untracked(snap).root, edit);
                };
                button(variant, Size::Xs, move || status_name(status))
                    .test_id(&format!("team-task-to-{}", status.as_str()))
                    .on_press(press)
                    .nav_focus_scoped(NavZone::Stage, 3, nav_order(at, id, nth), false, move || {
                        press();
                        true
                    })
            };
            let to = COURSE.into_iter().filter(|status| *status != now).zip(2..);
            let to: Vec<_> = to.map(|(status, nth)| go(status, Variant::Default, nth)).collect();
            let move_to = view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_1p5()
                .child(label(Tr("app.sessions_team.move_to"), Type::Micro).text_color(crate::ui::paint::MUTED_FG))
                .children(to);
            let remove = go(TeamTaskStatus::Removed, Variant::Ghost, 7);
            view().flex_row().flex_wrap().justify_between().gap_1p5().child(move_to).child(remove).into_element()
        });
        let visit = when(
            move || {
                owner.with(|owner| {
                    owner.as_ref().is_some_and(|member| self.panel.member_in_main(member) != InMain::Beside)
                })
            },
            move || {
                let visit = move || {
                    if let Some(owner) = owner.with_untracked(|owner| owner.as_ref().map(FocusedMember::of)) {
                        self.panel.open(owner);
                    }
                };
                view().flex_row().child(
                    button(Variant::Default, Size::Xs, Tr("app.sessions_team.open_its_session"))
                        .test_id("team-task-owner")
                        .on_press(visit)
                        .nav_focus_scoped(NavZone::Stage, 3, nav_order(at, id, 1), false, move || {
                            visit();
                            true
                        }),
                )
            },
        );
        let arrives = motion().entering(line_arrives());
        view()
            .bind_motion(&arrives)
            .pl(px(36.0))
            .pr_3()
            .pb_3()
            .gap_2()
            .test_id("team-task-details")
            .child(when(move || !words().is_empty(), move || brief_text(words, Type::Meta)))
            .child(visit)
            .child(moves)
    }
}

#[cfg(test)]
mod tests {
    use icebow_client::Update;
    use icebow_proto::{SessionId, SessionState, SessionSummary, SessionTeam};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    use super::{
        super::{TeamSurface, TeamTab, tests::sample_snapshot},
        *,
    };
    use crate::{
        desk::Desk,
        screens::{github, sessions::inbox::gone},
        stage::{Presentation, Surface, SurfaceContext},
        ui::LineField,
    };

    fn task(id: u32, status: TeamTaskStatus, owner: Option<&str>, after: &[u32]) -> TeamTask {
        let owner = owner.map(|owner| SessionId(owner.into()));
        TeamTask { id, title: format!("Task {id}"), status, owner, after: after.to_vec(), ..TeamTask::default() }
    }

    #[test]
    fn a_task_stands_as_its_owner_does_and_says_what_its_place_does_not() {
        let mut team = sample_snapshot();
        team.members[1].state = TeamMemberState::Stopped;
        team.tasks = vec![
            task(1, TeamTaskStatus::Doing, Some("w-fe"), &[]),
            task(2, TeamTaskStatus::Doing, Some("w-gpu"), &[]),
            task(3, TeamTaskStatus::Review, Some("w-gpu"), &[]),
            task(4, TeamTaskStatus::Doing, Some("w-root"), &[]),
            task(5, TeamTaskStatus::Todo, None, &[1, 2]),
            task(6, TeamTaskStatus::Todo, None, &[]),
            task(7, TeamTaskStatus::Done, Some("w-gpu"), &[]),
        ];
        let stands: Vec<_> = team.tasks.iter().map(|task| Standing::of(task, &team, None)).collect();
        assert_eq!(
            stands,
            [
                Standing::NeedsYou,
                Standing::Left,
                Standing::Review,
                Standing::Doing { works: false },
                Standing::Waits,
                Standing::Ready,
                Standing::Done
            ]
        );
        let running_lead = status::lead_member_from_summary(
            &SessionSummary {
                state: SessionState::Running,
                settled: false,
                turns: 2,
                ..gone(&SessionId("w-root".into()))
            },
            &team.title,
        );
        assert_eq!(Standing::of(&team.tasks[3], &team, Some(&running_lead)), Standing::Doing { works: true });
        let blocked_lead = status::lead_member_from_summary(
            &SessionSummary {
                state: SessionState::Waiting,
                settled: false,
                turns: 2,
                ..gone(&SessionId("w-root".into()))
            },
            &team.title,
        );
        assert_eq!(Standing::of(&team.tasks[3], &team, Some(&blocked_lead)), Standing::NeedsYou);
        let says = |at: usize| stands[at].says(&team.tasks[at], &team);
        assert_eq!([says(1), says(2), says(4), says(5)], ["Owner stopped", "", "After #1, #2", "Ready"]);
        assert_eq!(owner_name(&team.tasks[0], &team), "Frontend panel \u{b7} Codex");
        assert_eq!(owner_name(&team.tasks[3], &team), "Lead");
        assert_eq!((status::left_to_do(&team), status::done_line(&team).to_string()), (6, "1 of 7 done".to_owned()));
    }

    #[test]
    fn a_team_that_is_only_planned_opens_on_its_tasks() {
        let mut team = sample_snapshot();
        team.tasks = vec![task(1, TeamTaskStatus::Todo, None, &[])];
        assert_eq!(TeamTab::Members.opening(&team, true), TeamTab::Members);
        team.members.clear();
        assert_eq!(TeamTab::Members.opening(&team, true), TeamTab::Tasks);
        // Auto teams with no members and no tasks yet also open on Tasks.
        team.tasks.clear();
        assert_eq!(TeamTab::Members.opening(&team, true), TeamTab::Tasks);
        assert_eq!(TeamTab::Board.opening(&team, true), TeamTab::Board);
        assert_eq!(TeamTab::Tasks.opening(&team, false), TeamTab::Members);
    }

    /// The panel of a team whose lead has only planned: two tasks, the second after the first. The
    /// button starts a session for the first.
    #[component]
    fn PlannedHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-tasks-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let root = SessionId("w-root".into());
        let lead = SessionSummary {
            state: SessionState::Running,
            team: Some(SessionTeam {
                root: root.clone(),
                root_host: None,
                root_computer: None,
                is_root: true,
                working: 0,
                waiting: 0,
                needs_you: 0,
                total_members: 0,
                has_tasks: true,
                planned: false,
            }),
            ..gone(&root)
        };
        let mut team = sample_snapshot();
        let mut members = std::mem::take(&mut team.members);
        members.truncate(1);
        members[0].state = TeamMemberState::Working;
        let first = task(1, TeamTaskStatus::Todo, None, &[]);
        team.tasks = vec![
            TeamTask { details: "They survive a restart.".into(), ..first },
            task(2, TeamTaskStatus::Todo, None, &[1]),
        ];
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::SupportsTeamTasks(true));
        host.hear_for_test(Update::Sessions(vec![lead, gone(&SessionId("w-fe".into()))]));
        host.hear_for_test(Update::Team(Box::new(team.clone())));
        host.open(&root);

        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let surface = TeamSurface::new(desk, gh);
        let ctx = SurfaceContext {
            stage: desk.stage(),
            presentation: computed(|| Presentation::Docked),
            active: computed(|| true),
            in_switcher: computed(|| false),
            field: LineField::default(),
        };
        let start = move || {
            let mut team = team.clone();
            team.members.clone_from(&members);
            (team.tasks[0].status, team.tasks[0].owner) = (TeamTaskStatus::Doing, Some(members[0].session.clone()));
            host.hear_for_test(Update::Team(Box::new(team)));
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(nsh_base::button().test_id("start").on_press(start.clone()).child(text("Start")))
                .child(view().h(px(40.0)).children(surface.header_leading(ctx)))
                .child(surface.body(ctx))
        })
    }

    fn planned(width: f32) -> Headless {
        let mut config = EngineConfig::new(Root::of::<PlannedHarness>());
        config.environment.os = Os::MacOs;
        config.viewport = ViewportSize::new(Points(width), Points(720.0));
        let mut app = Headless::start(config).unwrap();
        app.wait_for("id:team-task-1").unwrap();
        app
    }

    #[test]
    fn a_planned_team_shows_what_is_ready_and_a_started_task_leads_to_its_session() {
        let mut app = planned(420.0);
        app.wait_for("text:Ready").unwrap();
        app.wait_for("text:After #1").unwrap();
        let shows = |app: &Headless, what: &str| app.screen().layout(what).unwrap().is_some();
        assert!(shows(&app, "id:team-tab-tasks") && !shows(&app, "id:team-tasks-doing"));

        assert!(app.screen().selected("id:team-tab-tasks").unwrap());
        let unfolded = |app: &Headless| app.screen().accessibility_state("id:team-task-1").unwrap().expanded;
        assert_eq!(unfolded(&app), Some(false));
        app.press("id:team-task-1").unwrap();
        app.wait_for("text:They survive a restart.").unwrap();
        app.wait_for("id:team-task-to-doing").unwrap();
        assert_eq!(unfolded(&app), Some(true));

        // It moves once the team's computer says so, not at the press.
        app.press("id:team-task-to-doing").unwrap();
        assert!(!shows(&app, "id:team-tasks-doing"));
        assert!(!shows(&app, "id:team-task-owner") && !shows(&app, "id:team-task-to-todo"));

        // Its details stay open as it moves on, and now lead to the session that does it.
        app.press("id:start").unwrap();
        app.wait_for("id:team-tasks-doing").unwrap();
        app.wait_for("text:Frontend panel \u{b7} Codex").unwrap();
        app.press("id:team-task-owner").unwrap();
        app.wait_for("id:team-member-feed").unwrap();
    }

    #[test]
    fn a_new_task_is_kept_in_its_field_until_the_teams_computer_can_be_asked() {
        let mut app = planned(420.0);
        app.type_text("id:team-task-input", "Check drafts on Windows").unwrap();
        app.press("id:team-task-send").unwrap();
        assert_eq!(app.screen().input_text("id:team-task-input").unwrap(), Some("Check drafts on Windows"));
    }

    #[test]
    fn the_arrow_keys_go_down_the_tasks_and_through_the_details_of_each() {
        let at = |status, id, nth| nav_order(status, id, nth);
        let (todo, done) = (TeamTaskStatus::Todo, TeamTaskStatus::Done);
        let order =
            [at(todo, 1, 0), at(todo, 1, 1), at(todo, 1, 7), at(todo, 2, 0), at(todo, u32::MAX, 7), at(done, 1, 0)];
        assert!(order.is_sorted_by(|one, next| one < next), "{order:?}");
    }

    #[test]
    fn tasks_go_side_by_side_where_there_is_room() {
        let app = &mut planned(1000.0);
        app.wait_for("id:team-tasks-done").unwrap();
        let lefts = ["todo", "doing", "review", "done"].map(|place| {
            let bounds = app.screen().layout(&format!("id:team-tasks-{place}")).unwrap().unwrap().bounds;
            (bounds.origin.y.0, bounds.origin.x.0)
        });
        assert!(lefts.windows(2).all(|two| two[0].0 == two[1].0 && two[0].1 + 200.0 < two[1].1), "{lefts:?}");
    }
}
