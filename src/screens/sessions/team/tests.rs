use std::rc::Rc;

use icebow_client::Update;
use icebow_proto::Task;
use icebow_proto::{Question, Request, SessionState, SessionSummary, SessionTeam};
use nsh_core::platform::Os;
use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
use nsh_testing::Headless;

use super::{super::inbox::gone, *};
use crate::{screens::panels::requests::asks, ui::LineField};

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

fn docked(desk: Desk, root_host: Host, focused: Signal<Option<FocusedMember>>) -> Panel {
    Panel { desk, root_host, focused, presentation: computed(|| Presentation::Docked) }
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
        let press =
            |id: &'static str, on: Rc<dyn Fn()>| nsh_base::button().test_id(id).on_press(move || on()).child(text(id));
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
        let snap = stored(sample_snapshot());
        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().child(view().p_2().child(switcher_tab_bar(desk, tab, focused))).child(dynamic(move || {
                let current = snap.get();
                if let Some(fm) = focused.get()
                    && let Some(m) = current.members.iter().find(|m| m.session == fm.session)
                {
                    return render_unpaired_remote_member(m, tab, focused);
                }
                match tab.get() {
                    TeamTab::Members => render_team_roster(docked(desk, host, focused), gh, move || snap.get()),
                    TeamTab::Board | TeamTab::Tasks => render_board(host, move || snap.get(), draft),
                }
            }))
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
        let snap = stored(sample_snapshot());
        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));

        view().flex_1().child(view().p_2().child(switcher_tab_bar(desk, tab, focused))).child(dynamic(
            move || match tab.get() {
                TeamTab::Members => render_team_roster(docked(desk, host, focused), gh, move || snap.get()),
                TeamTab::Board | TeamTab::Tasks => render_board(host, move || snap.get(), draft),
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

#[test]
fn docked_team_panel_does_not_duplicate_the_member_open_in_main() {
    #[component]
    fn NoDupHarness() -> impl IntoElement {
        let (desk, host) = leading("no-dup", &["w-fe", "w-gpu"]);
        host.hear_for_test(Update::SupportsTeamTasks(true));
        host.hear_for_test(Update::Steps { session: SessionId("w-fe".into()), steps: Vec::new() });
        let mut snap = sample_snapshot();
        snap.tasks.push(icebow_proto::TeamTask {
            id: 1,
            title: "Build iPhone Duo".into(),
            status: icebow_proto::TeamTaskStatus::Doing,
            owner: Some(SessionId("w-fe".into())),
            ..icebow_proto::TeamTask::default()
        });
        host.hear_for_test(Update::Team(Box::new(snap)));
        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let stage = desk.stage();
        stage.register(TeamSurface::new(desk, gh));
        stage.open(SurfaceId::team());
        let open_fe = move || desk.open_on(&host, &SessionId("w-fe".into()));
        let open_root = move || desk.open_on(&host, &SessionId("w-root".into()));
        let toggle_full = move || stage.toggle_full();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .child(nsh_base::button().test_id("main-fe").on_press(open_fe).child(text("Main fe")))
                        .child(nsh_base::button().test_id("main-root").on_press(open_root).child(text("Main root")))
                        .child(nsh_base::button().test_id("toggle-full").on_press(toggle_full).child(text("Full"))),
                )
                .child(view().flex_1().flex_row().child(view().flex_1()).child(crate::screens::stage::docked(
                    desk,
                    || false,
                    LineField::default(),
                )))
        })
    }

    let mut config = EngineConfig::new(Root::of::<NoDupHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(1440.0), Points(900.0));
    config.environment.reduce_motion = true;
    let mut app = Headless::start(config).unwrap();

    // While Main shows the lead, w-fe can be inspected in the docked Team panel.
    app.wait_for("id:team-attention-w-fe").unwrap();
    app.press("id:team-member-w-fe").unwrap();
    app.wait_for("id:team-member-feed").unwrap();
    app.wait_for("id:team-member-back").unwrap();

    // Opening w-fe in Main clears the duplicate Team member feed and returns to the roster.
    app.press("id:main-fe").unwrap();
    app.wait_for("id:team-roster").unwrap();
    assert!(app.screen().layout("id:team-member-feed").unwrap().is_none(), "must not duplicate Main in Team");
    assert!(app.screen().layout("id:team-member-back").unwrap().is_none());
    assert!(app.screen().layout("id:team-attention-w-fe").unwrap().is_none(), "no redundant attention strip");
    app.wait_for("text:Viewing").unwrap();
    assert!(app.screen().selected("id:team-member-w-fe").unwrap());

    // Pressing w-fe in the docked roster while w-fe is open in Main does not reopen a duplicate feed.
    app.press("id:team-member-w-fe").unwrap();
    assert!(app.screen().layout("id:team-member-feed").unwrap().is_none());

    // A task owned by w-fe hides "Open its session" while w-fe is already open beside it.
    app.press("id:team-tab-tasks").unwrap();
    app.wait_for("id:team-task-1").unwrap();
    app.press("id:team-task-1").unwrap();
    app.wait_for("id:team-task-details").unwrap();
    assert!(app.screen().layout("id:team-task-owner").unwrap().is_none());

    // Returning to Members, expanding to Full shows w-fe in the wide panel, and exiting Full
    // clears it again so it does not duplicate Main on return to Docked.
    app.press("id:team-tab-roster").unwrap();
    app.wait_for("id:team-roster").unwrap();
    app.press("id:toggle-full").unwrap();
    app.wait_for("id:team-side").unwrap();
    app.wait_for("id:team-member-feed").unwrap();
    app.press("id:toggle-full").unwrap();
    app.wait_for("id:team-roster").unwrap();
    assert!(app.screen().layout("id:team-member-feed").unwrap().is_none(), "exiting Full must not duplicate Main");

    // Switching Main back to the lead lets w-fe be inspected in Team again.
    app.press("id:main-root").unwrap();
    app.wait_for("id:team-attention-w-fe").unwrap();
    app.press("id:team-member-w-fe").unwrap();
    app.wait_for("id:team-member-feed").unwrap();
}

#[test]
fn mobile_team_sheet_closes_when_tapping_the_member_already_open_in_main() {
    #[component]
    fn MobileSheetHarness() -> impl IntoElement {
        let (desk, host) = leading("mobile-no-dup", &["w-fe", "w-gpu"]);
        host.hear_for_test(Update::Team(Box::new(sample_snapshot())));
        desk.open_on(&host, &SessionId("w-fe".into()));
        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let stage = desk.stage();
        stage.register(TeamSurface::new(desk, gh));
        stage.open(SurfaceId::team());
        let open_text = move || SharedString::from(format!("stage:{}", stage.is_open()));
        view().flex_1().child(text(open_text)).child(crate::screens::stage::sheet(desk, LineField::default()))
    }

    let mut config = EngineConfig::new(Root::of::<MobileSheetHarness>());
    config.environment.os = Os::Ios;
    config.viewport = ViewportSize::new(Points(375.0), Points(812.0));
    config.environment.reduce_motion = true;
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:stage:true").unwrap();
    app.wait_for("id:team-roster").unwrap();
    app.wait_for("label:Frontend panel, Needs you, Viewing").unwrap();
    app.press("id:team-member-w-fe").unwrap();
    app.wait_for("text:stage:false").unwrap();
    assert!(app.screen().layout("id:team-member-feed").unwrap().is_none());
}

#[test]
fn what_is_written_to_a_member_goes_along_when_main_opens_it() {
    #[component]
    fn WrittenHarness() -> impl IntoElement {
        let (desk, host) = leading("written", &["w-fe", "w-gpu"]);
        let fe = SessionId("w-fe".into());
        let request = Request {
            id: "ask-1".into(),
            title: "Which database?".into(),
            what: None,
            choices: Vec::new(),
            plan: None,
            questions: vec![Question {
                id: "db".into(),
                text: "Which database?".into(),
                own: true,
                ..Question::default()
            }],
            details: Vec::new(),
            errand: None,
            url: None,
        };
        let asking = host.session(&fe).map(|fe| SessionSummary {
            state: SessionState::Waiting,
            request: Some(request.clone()),
            ..fe
        });
        let others = ["w-root", "w-gpu"].iter().filter_map(|id| host.session(&SessionId((*id).into())));
        host.hear_for_test(Update::Sessions(others.chain(asking).collect()));
        host.hear_for_test(Update::Steps { session: fe.clone(), steps: Vec::new() });
        host.hear_for_test(Update::Team(Box::new(sample_snapshot())));
        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let stage = desk.stage();
        stage.register(TeamSurface::new(desk, gh));
        stage.open(SurfaceId::team());
        let open_fe = {
            let fe = fe.clone();
            move || desk.open_on(&host, &fe)
        };
        let line = move || SharedString::from(format!("Line: {}", desk.drafts().draft().get()));
        // The card as Main shows it, once it has the session open.
        let card = move || {
            let (open, fe, request) = (fe.clone(), fe.clone(), request.clone());
            when(
                move || desk.is_open(&host, &open),
                move || view().child(asks(desk, host, fe.clone(), request.clone(), SharedString::default())),
            )
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(nsh_base::button().test_id("main-fe").on_press(open_fe.clone()).child(text("Main fe")))
                .child(text(line))
                .child(
                    view()
                        .flex_1()
                        .flex_row()
                        .child(view().flex_1().child(card()))
                        .child(crate::screens::stage::docked(desk, || false, LineField::default())),
                )
        })
    }

    let mut config = EngineConfig::new(Root::of::<WrittenHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(1440.0), Points(900.0));
    config.environment.reduce_motion = true;
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:team-member-w-fe").unwrap();
    app.press("id:team-member-w-fe").unwrap();
    app.wait_for("id:team-member-feed").unwrap();
    let own_answer = "label:Your own answer to Which database?";
    app.type_text(own_answer, "Postgres").unwrap();
    app.type_text("id:stage-reply", "Keep the old one too").unwrap();
    app.wait_for("text:Line: ").unwrap();

    app.press("id:main-fe").unwrap();
    app.wait_for("id:team-roster").unwrap();
    app.wait_for("text:Line: Keep the old one too").unwrap();
    assert_eq!(app.screen().input_text(own_answer).unwrap(), Some("Postgres"));
}
