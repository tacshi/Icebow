use std::{rc::Rc, time::Duration};

use icebow_client::{By, Step, Update};
use icebow_proto::{BoardPost, Question, Request, SessionState, SessionSummary, SessionTeam, Task};
use nsh_core::platform::Os;
use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
use nsh_testing::Headless;

use super::{
    super::{inbox::gone, tests::mk_step},
    *,
};
use crate::{
    host::{take_asked, this_computer},
    screens::{panels::requests::asks, sessions::composer::team::add_team_model},
    ui::{LineField, TeamMemberPick},
};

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
        newest_post: 1,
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
                planned: false,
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
            planned: false,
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

/// The host logs how the one started session did on a board, which has no panel while it is no team.
#[test]
fn a_report_offers_the_board_only_once_there_is_a_team() {
    #[component]
    fn ReportHarness() -> impl IntoElement {
        let (desk, host) = leading("report", &["w-fe"]);
        let root = SessionId("w-root".into());
        let report = Step {
            from: Some("Team Board (@w-fe (Frontend panel))".into()),
            ..mk_step(
                By::Person,
                "[Team Board Update]\n\n#1 @w-fe (Frontend panel):\nFinished:\nThe panel is ready.",
                1,
            )
        };
        host.hear_for_test(Update::Steps { session: root.clone(), steps: vec![report] });
        let hear = move |team: TeamSnapshot| host.hear_for_test(Update::Team(Box::new(team)));
        hear(TeamSnapshot { posts: Vec::new(), ..sample_snapshot() });
        host.hear_for_test(Update::Link(icebow_client::Link::Connected));
        sync_team(desk);
        let seen = signal(Vec::<Option<u64>>::new());
        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let stage = desk.stage();
        stage.register(TeamSurface::new(desk, gh));
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let second = move || hear_started(host, &["w-fe", "w-gpu"]);
            let third = move || {
                let post = BoardPost { seq: 3, ..sample_snapshot().posts.remove(0) };
                host.hear_for_test(Update::BoardPost { root: SessionId("w-root".into()), post });
            };
            let see = move || {
                let reads = take_asked().into_iter().filter_map(|call| match call {
                    icebow_proto::Call::TeamRead { since_post, .. } => Some(since_post),
                    _ => None,
                });
                seen.set(reads.collect::<Vec<_>>());
            };
            let feed = opened_feed(desk, host, root.clone(), LineField::default(), gh, false);
            view()
                .flex_1()
                .flex_row()
                .child(
                    view()
                        .flex_1()
                        .child(nsh_base::button().test_id("second").on_press(second).child(text("second")))
                        .child(
                            nsh_base::button()
                                .test_id("read")
                                .on_press(move || hear(sample_snapshot()))
                                .child(text("read")),
                        )
                        .child(nsh_base::button().test_id("third").on_press(third).child(text("third")))
                        .child(nsh_base::button().test_id("see").on_press(see).child(text("see")))
                        .child(label(move || SharedString::from(format!("reads {:?}", seen.get())), Type::Body))
                        .child(feed),
                )
                .child(crate::screens::stage::docked(desk, || false, LineField::default()))
        })
    }

    let mut config = EngineConfig::new(Root::of::<ReportHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(1440.0), Points(900.0));
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:/The panel is ready/").unwrap();
    app.wait_for("text:Frontend panel").unwrap();
    assert_eq!(app.screen().count("id:board-update-open").unwrap(), 0, "it would open a panel that never loads");
    assert_eq!(app.screen().count("text:/Board/").unwrap(), 0);

    app.press("id:second").unwrap();
    app.wait_for("id:board-update-open").unwrap();
    app.wait_for("text:Board #1").unwrap();
    app.press("id:board-update-open").unwrap();
    app.wait_for("text:Loading team\u{2026}").unwrap();

    app.press("id:see").unwrap();
    app.wait_for("text:reads [None]").unwrap();

    // One line stands for what the Board shows beside it, once the Board is read.
    assert_eq!(app.screen().count("id:board-update-bridge").unwrap(), 0);
    app.press("id:read").unwrap();
    app.wait_for("id:team-board-post-1").unwrap();
    app.wait_for("id:board-update-bridge").unwrap();

    // The second post did not come, so it is read together with the third.
    app.press("id:third").unwrap();
    app.press("id:see").unwrap();
    app.wait_for("text:reads [Some(1)]").unwrap();
}

/// A read that keeps failing is no wait without end, and a host that comes back is asked what
/// changed, as it does not say.
#[test]
fn a_team_that_could_not_be_read_says_so_and_is_read_again() {
    #[component]
    fn UnreadHarness() -> impl IntoElement {
        let (desk, host) = leading("unread", &["w-fe", "w-gpu"]);
        let root = stored(SessionId("w-root".into()));
        host.hear_for_test(Update::Link(icebow_client::Link::Connected));
        sync_team(desk);
        let seen = signal(Vec::<Option<u64>>::new());
        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let stage = desk.stage();
        stage.register(TeamSurface::new(desk, gh));
        stage.open(SurfaceId::team());
        let see = move || {
            let reads = take_asked().into_iter().filter_map(|call| match call {
                icebow_proto::Call::TeamRead { since_post, .. } => Some(since_post),
                _ => None,
            });
            seen.set(reads.collect::<Vec<_>>());
        };
        let fail = move || {
            for _ in 0..4 {
                host.hear_for_test(Update::TeamReadFailed { root: root.get(), why: "The store is busy.".into() });
            }
        };
        let hear = move |posts: Vec<BoardPost>| {
            host.hear_for_test(Update::Team(Box::new(TeamSnapshot { posts, newest_post: 1, ..sample_snapshot() })));
        };
        let back = move || {
            batch(|| {
                host.hear_for_test(Update::Link(icebow_client::Link::Lost("sleep".into())));
                host.hear_for_test(Update::Link(icebow_client::Link::Connected));
            });
        };
        let press =
            |id: &'static str, on: Rc<dyn Fn()>| nsh_base::button().test_id(id).on_press(move || on()).child(text(id));
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .flex_row()
                .child(
                    view()
                        .flex_1()
                        .child(press("see", Rc::new(see)))
                        .child(press("fail", Rc::new(fail)))
                        .child(press("change", Rc::new(move || hear(Vec::new()))))
                        .child(press("read", Rc::new(move || hear(sample_snapshot().posts))))
                        .child(press("back", Rc::new(back)))
                        .child(label(move || SharedString::from(format!("reads {:?}", seen.get())), Type::Body)),
                )
                .child(crate::screens::stage::docked(desk, || false, LineField::default()))
        })
    }

    let mut config = EngineConfig::new(Root::of::<UnreadHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(1440.0), Points(900.0));
    let mut app = Headless::start(config).unwrap();
    let loading = "text:Loading team\u{2026}";
    let fails_and_is_tried_again = |app: &mut Headless| {
        app.wait_for(loading).unwrap();
        app.press("id:see").unwrap();
        app.wait_for("text:reads [None]").unwrap();
        app.press("id:fail").unwrap();
        app.wait_for("id:team-unread").unwrap();
        app.wait_for("text:Could not read the team board").unwrap();
        assert_eq!(app.screen().count(loading).unwrap(), 0);
        app.press("id:see").unwrap();
        app.wait_for("text:reads []").unwrap();
        app.press("id:team-read-again").unwrap();
        app.wait_for(loading).unwrap();
        assert_eq!(app.screen().count("id:team-unread").unwrap(), 0);
        app.press("id:see").unwrap();
        app.wait_for("text:reads [None]").unwrap();
    };
    fails_and_is_tried_again(&mut app);

    // The team is there, but not what is on its board.
    app.press("id:change").unwrap();
    app.wait_for("id:team-tab-board").unwrap();
    app.press("id:team-tab-board").unwrap();
    app.press("id:back").unwrap();
    fails_and_is_tried_again(&mut app);
    app.press("id:read").unwrap();
    app.wait_for("id:team-board-post-1").unwrap();
    app.press("id:see").unwrap();
    app.wait_for("text:reads []").unwrap();

    app.press("id:back").unwrap();
    app.press("id:see").unwrap();
    app.wait_for("text:reads [Some(1)]").unwrap();
    app.wait_for("id:team-board-post-1").unwrap();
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

/// A team led from the Mac, with the PC beside it, in the panel as `os` has it: w-fe is on the Mac, and
/// goes on at the PC once "moves" is pressed.
#[component]
fn MovingMemberHarness() -> impl IntoElement {
    static TURN: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let turn = TURN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let root = std::env::temp_dir().join(format!("icebow-team-moving-{}-{turn}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let homes = [root.join("mac"), root.join("pc")];
    for home in &homes {
        std::fs::create_dir_all(home).unwrap();
    }
    icebow_link::device_of(&homes[0]).unwrap();
    std::fs::copy(homes[0].join("device.key"), homes[0].join("host.key")).unwrap();
    let (mac_id, pc_id) = (icebow_link::own_host(&homes[0]).unwrap(), HostId("b".repeat(64)));
    let paired = serde_json::json!({ "host": pc_id.0, "reach": [] });
    std::fs::write(homes[1].join("host.json"), paired.to_string()).unwrap();
    let desk = Desk::test_with_homes(&homes);
    let (mac, pc) = (desk.hosts()[0], desk.hosts()[1]);
    for (host, name) in [(mac, "RockyMac"), (pc, "ROCKYPC")] {
        host.hear_for_test(Update::Link(icebow_client::Link::Connected));
        host.hear_for_test(Update::Host(name.into()));
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::MovesSessions(true));
    }
    hear_started(mac, &["w-fe", "w-docs"]);
    pc.hear_for_test(Update::Sessions(Vec::new()));
    for host in [mac, pc] {
        host.hear_for_test(Update::Steps { session: SessionId("w-fe".into()), steps: Vec::new() });
    }
    let team = |fe_on: Option<HostId>| {
        let mut snap = sample_snapshot();
        snap.members[0].host = fe_on;
        Update::Team(Box::new(snap))
    };
    mac.hear_for_test(team(None));
    mac.open(&SessionId("w-root".into()));
    let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
    let stage = desk.stage();
    let surface = TeamSurface::new(desk, gh);
    let focused = surface.focused_member;
    stage.register(surface);
    stage.open(SurfaceId::team());
    let moves = move || {
        let led_from = Some((mac_id.clone(), "RockyMac".to_owned()));
        let team_there = SessionTeam::member(SessionId("w-root".into()), led_from);
        let there = SessionSummary { turns: 1, team: Some(team_there), ..gone(&SessionId("w-fe".into())) };
        pc.hear_for_test(Update::Sessions(vec![there]));
        hear_started(mac, &["w-docs", "w-ci"]);
        mac.hear_for_test(team(Some(pc_id.clone())));
    };
    let says = move || {
        let on = focused.get().map(|fm| if fm.host.is_some() { "the PC" } else { "the Mac" });
        let moves = desk.moving_open().map(|(_, session)| session.id.0);
        SharedString::from(format!("shows {on:?}, moves {moves:?}, stage {}", stage.is_open()))
    };
    let body = move || {
        let acts = view()
            .flex_row()
            .child(nsh_base::button().test_id("moves").on_press(moves.clone()).child(text("Moves")))
            .child(text(says));
        let panel = if crate::ui::panes() {
            crate::screens::stage::docked(desk, || false, LineField::default()).into_element()
        } else {
            crate::screens::stage::sheet(desk, LineField::default()).into_element()
        };
        view().flex_1().child(acts).child(view().flex_1().flex_row().child(view().flex_1()).child(panel))
    };
    if is_desktop() {
        nsh_core::element::desktop::window().id("main").open(true).content(body).into_element()
    } else {
        body().into_element()
    }
}

fn moving_member(os: Os, width: f32, height: f32) -> Headless {
    let mut config = EngineConfig::new(Root::of::<MovingMemberHarness>());
    config.environment.os = os;
    config.environment.reduce_motion = true;
    config.viewport = ViewportSize::new(Points(width), Points(height));
    Headless::start(config).unwrap()
}

#[test]
fn a_member_is_moved_from_the_panel_and_its_lead_is_not() {
    for (os, width, height) in [(Os::MacOs, 1440.0, 900.0), (Os::Ios, 375.0, 812.0)] {
        let mut app = moving_member(os, width, height);
        app.wait_for("id:team-move-w-fe").unwrap();
        app.wait_for("label:Move Frontend panel to\u{2026}").unwrap();
        assert_eq!(app.screen().count("id:team-move-w-root").unwrap(), 0, "the lead stays where the board is");
        assert_eq!(app.screen().count("id:team-move-w-gpu").unwrap(), 0, "its computer has no such session yet");
        // The panel that moves it belongs to it in Main, which a sheet would cover.
        app.press("id:team-move-w-fe").unwrap();
        app.wait_for(&format!("text:shows None, moves Some(\"w-fe\"), stage {}", os == Os::MacOs)).unwrap();
    }
}

#[test]
fn a_member_open_in_the_panel_is_followed_to_the_computer_it_moves_to() {
    let mut app = moving_member(Os::MacOs, 1440.0, 900.0);
    app.wait_for("id:team-member-w-fe").unwrap();
    app.press("id:team-member-w-fe").unwrap();
    app.wait_for("text:shows Some(\"the Mac\"), moves None, stage true").unwrap();
    app.wait_for("id:team-member-move").unwrap();
    app.type_text("id:stage-reply", "Keep the tide table").unwrap();

    app.press("id:moves").unwrap();
    app.wait_for("text:shows Some(\"the PC\"), moves None, stage true").unwrap();
    app.wait_for("id:team-member-feed").unwrap();
    assert_eq!(app.screen().input_text("id:stage-reply").unwrap(), Some("Keep the tide table"));
    app.press("id:team-member-move").unwrap();
    app.wait_for("text:shows None, moves Some(\"w-fe\"), stage true").unwrap();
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
            view().flex_1().child(view().p_2().child(switcher_tab_bar(desk, tab, focused, false, stored(None)))).child(
                dynamic(move || {
                    let current = snap.get();
                    if let Some(fm) = focused.get()
                        && let Some(m) = current.members.iter().find(|m| m.session == fm.session)
                    {
                        return render_unpaired_remote_member(&current, m, tab, focused);
                    }
                    match tab.get() {
                        TeamTab::Members => {
                            render_team_roster(docked(desk, host, focused), gh, move || snap.get(), tab)
                        }
                        TeamTab::Board | TeamTab::Tasks => Board {
                            panel: docked(desk, host, focused),
                            stage: desk.stage(),
                            draft,
                            filter: board_filter,
                            expanded: expanded_posts,
                            long_posts,
                            reveal_post: signal(None),
                        }
                        .show(move || snap.get()),
                    }
                }),
            )
        })
    }

    let mut config = EngineConfig::new(Root::of::<DesktopTeamHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:Frontend panel needs your approval").unwrap();
    app.wait_for("text:Approve cargo test").unwrap();
    app.wait_for("text:Run headless UI tests").unwrap();
    assert!(
        app.screen().layout("text:Wire TeamSurface").unwrap().is_none(),
        "completed background tasks should not show on the live step rail"
    );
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
    assert_eq!(
        app.screen().count("text:Running GPU kernel").unwrap(),
        1,
        "remote card should show current activity once without repeating it as a step"
    );
    app.press("id:team-member-open-board").unwrap();
    app.wait_for("id:team-board").unwrap();
    // Inline `@mention` chips render inside the post body instead of duplicating as header pills
    // (1 inline chip in post #1 + 1 quick-mention pill in the composer strip = 2, not 3).
    app.wait_for("text:/Kick off UI and GPU benchmarks\\./").unwrap();
    assert_eq!(
        app.screen().count("text:@w-fe").unwrap(),
        2,
        "post body renders @w-fe inline plus quick strip without header duplicate"
    );
    assert_eq!(
        app.screen().count("text:@w-gpu").unwrap(),
        2,
        "post body renders @w-gpu inline plus quick strip without header duplicate"
    );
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

        view().flex_1().child(view().p_2().child(switcher_tab_bar(desk, tab, focused, false, stored(None)))).child(
            dynamic(move || match tab.get() {
                TeamTab::Members => render_team_roster(docked(desk, host, focused), gh, move || snap.get(), tab),
                TeamTab::Board | TeamTab::Tasks => Board {
                    panel: docked(desk, host, focused),
                    stage: desk.stage(),
                    draft,
                    filter: board_filter,
                    expanded: expanded_posts,
                    long_posts,
                    reveal_post: signal(None),
                }
                .show(move || snap.get()),
            }),
        )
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
fn lead_row_and_open_tasks_footer_stay_live_while_children_wait() {
    use icebow_proto::{TeamTask, TeamTaskStatus};

    #[component]
    fn LeadTaskHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-lead-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let root = SessionId("w-root".into());
        let mut snap = sample_snapshot();
        for member in &mut snap.members {
            member.state = TeamMemberState::Waiting;
            member.activity = format!("Task complete on {}.", member.session.0);
            member.request_title = None;
            member.tasks.clear();
        }
        snap.tasks = vec![
            TeamTask {
                id: 1,
                title: "Platform support".into(),
                status: TeamTaskStatus::Done,
                owner: Some(SessionId("w-fe".into())),
                ..TeamTask::default()
            },
            TeamTask {
                id: 2,
                title: "Verify on simulator".into(),
                status: TeamTaskStatus::Doing,
                owner: Some(root.clone()),
                ..TeamTask::default()
            },
        ];
        let team_meta = |is_root| {
            Some(SessionTeam {
                root: root.clone(),
                root_host: None,
                root_computer: None,
                is_root,
                working: 0,
                waiting: if is_root { 2 } else { 0 },
                needs_you: 0,
                total_members: if is_root { 2 } else { 0 },
                has_tasks: true,
                planned: false,
            })
        };
        let lead_session = |state: SessionState, says: &str| SessionSummary {
            title: "Ship Team & Board".into(),
            state,
            settled: false,
            turns: 3,
            says: says.into(),
            agent: "Claude Code".into(),
            team: team_meta(true),
            ..gone(&root)
        };
        let child_session = SessionSummary {
            title: "Frontend panel".into(),
            state: SessionState::Done,
            settled: false,
            turns: 2,
            team: team_meta(false),
            ..gone(&SessionId("w-fe".into()))
        };
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::SupportsTeamTasks(true));
        host.hear_for_test(Update::Sessions(vec![
            lead_session(SessionState::Running, "Format, test, and clippy"),
            child_session.clone(),
        ]));
        host.hear_for_test(Update::Steps { session: root.clone(), steps: Vec::new() });
        host.hear_for_test(Update::Team(Box::new(snap.clone())));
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
        let finish = {
            let mut finished = snap.clone();
            finished.tasks[1].status = TeamTaskStatus::Done;
            let done_lead = lead_session(SessionState::Done, "Verified on simulator.");
            move || {
                host.hear_for_test(Update::Sessions(vec![done_lead.clone(), child_session.clone()]));
                host.hear_for_test(Update::Team(Box::new(finished.clone())));
            }
        };
        let open_child = move || host.open(&SessionId("w-fe".into()));
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(nsh_base::button().test_id("finish-all").on_press(finish.clone()).child(text("Finish")))
                .child(nsh_base::button().test_id("open-child").on_press(open_child).child(text("Child")))
                .child(view().h(px(40.0)).children(surface.header_leading(ctx)))
                .child(surface.body(ctx))
        })
    }

    let mut config = EngineConfig::new(Root::of::<LeadTaskHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:Lead working \u{00b7} 1 of 2 done").unwrap();
    app.wait_for("id:team-member-lead").unwrap();
    app.wait_for("text:Viewing").unwrap();
    app.wait_for("text:#2 Doing").unwrap();
    app.wait_for("text:#1 Done").unwrap();
    // Metadata stays on one unified line under the title (task chip + provider + @handle),
    // while a settled member's outcome takeaway sits cleanly below on the same text spine.
    let middle = |b: nsh_engine::Bounds<Points>| b.origin.y.0 + b.size.height.0 / 2.0;
    for (left_q, right_q) in
        [("text:#2 Doing", "text:Claude Code"), ("text:#1 Done", "text:Codex · o3"), ("text:Codex · o3", "text:@w-fe")]
    {
        let [left_b, right_b] = [left_q, right_q].map(|at| app.screen().layout(at).unwrap().unwrap().bounds);
        let apart = middle(left_b) - middle(right_b);
        assert!(apart.abs() < 2.0, "{left_q} and {right_q} must share one line (diff {apart})");
        assert!(left_b.origin.x.0 + left_b.size.width.0 < right_b.origin.x.0, "{left_q} precedes {right_q}");
    }
    let fe_title = app.screen().layout("text:Frontend panel").unwrap().unwrap().bounds;
    let done_chip = app.screen().layout("text:#1 Done").unwrap().unwrap().bounds;
    let outcome = app.screen().layout("text:Task complete on w-fe.").unwrap().unwrap().bounds;
    assert!(outcome.origin.y.0 > done_chip.origin.y.0, "outcome sits beneath the metadata line");
    assert!(
        (outcome.origin.x.0 - fe_title.origin.x.0).abs() < 0.5,
        "outcome ({}) aligns to the title spine ({})",
        outcome.origin.x.0,
        fe_title.origin.x.0
    );

    // The selected Lead member surface wraps both the Stop button and its live step rail inside
    // one concentric inset container rather than clipping before Stop or above the step rail.
    let lead_card = app.screen().layout("id:team-member-card-lead").unwrap().unwrap().bounds;
    let lead_stop = app.screen().layout("id:team-stop-lead").unwrap().unwrap().bounds;
    let lead_step = app.screen().layout("text:Format, test, and clippy").unwrap().unwrap().bounds;
    assert!(
        lead_stop.origin.x.0 >= lead_card.origin.x.0
            && lead_stop.origin.x.0 + lead_stop.size.width.0 <= lead_card.origin.x.0 + lead_card.size.width.0 + 0.5,
        "Stop button must sit inside the selected member card"
    );
    assert!(
        lead_step.origin.y.0 >= lead_card.origin.y.0
            && lead_step.origin.y.0 + lead_step.size.height.0 <= lead_card.origin.y.0 + lead_card.size.height.0 + 0.5,
        "Live step rail must sit inside the selected member card"
    );
    app.wait_for("id:team-tab-tasks-live").unwrap();
    app.wait_for("id:team-roster-open-tasks").unwrap();

    // Footer jumps straight to Tasks tab.
    app.press("id:team-roster-open-tasks").unwrap();
    app.wait_for("id:team-tasks").unwrap();

    // Back to Team tab, then switch main view to a child session so Lead becomes inspectable.
    app.press("id:team-tab-roster").unwrap();
    app.wait_for("id:team-member-lead").unwrap();
    app.press("id:open-child").unwrap();
    app.press("id:team-member-lead").unwrap();
    app.wait_for("id:team-member-feed").unwrap();
    app.press("id:team-member-back").unwrap();
    app.wait_for("id:team-roster").unwrap();

    // Once the Lead rests and all tasks are done, summary says All tasks done, footer clears,
    // and the outcome line appears immediately without a 300ms blank transition gap.
    app.press("id:finish-all").unwrap();
    app.wait_for("text:All tasks done").unwrap();
    assert!(
        app.screen().layout("text:Verified on simulator.").unwrap().is_some(),
        "outcome line should appear immediately when the member finishes without a blank hold gap"
    );
    assert!(app.screen().layout("text:Format, test, and clippy").unwrap().is_none());
    assert!(app.screen().layout("id:team-roster-open-tasks").unwrap().is_none());
    assert!(app.screen().layout("id:team-tab-tasks-live").unwrap().is_none());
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
        let root_team = |is_root| {
            Some(SessionTeam {
                root: SessionId("w-root".into()),
                root_host: None,
                root_computer: None,
                is_root,
                working: 0,
                waiting: 0,
                needs_you: 0,
                total_members: if is_root { 2 } else { 0 },
                has_tasks: true,
                planned: false,
            })
        };
        host.hear_for_test(Update::Sessions(vec![
            SessionSummary {
                title: "Ship Team & Board".into(),
                state: SessionState::Running,
                settled: false,
                turns: 3,
                says: "Reviewing PR #876".into(),
                tasks: vec![
                    Task {
                        id: "done-watch".into(),
                        name: "Checks of pull request 876".into(),
                        kind: "monitor".into(),
                        state: TaskState::Completed,
                        says: String::new(),
                        since_ms: 10,
                        ended_ms: 20,
                        can_stop: false,
                    },
                    Task {
                        id: "failed-lint".into(),
                        name: "Lint the changed crates".into(),
                        kind: "shell".into(),
                        state: TaskState::Failed,
                        says: String::new(),
                        since_ms: 15,
                        ended_ms: 25,
                        can_stop: false,
                    },
                    Task {
                        id: "live-watch".into(),
                        name: "Checks of pull request 877".into(),
                        kind: "monitor".into(),
                        state: TaskState::Running,
                        says: String::new(),
                        since_ms: 30,
                        ended_ms: 0,
                        can_stop: true,
                    },
                ],
                team: root_team(true),
                ..gone(&SessionId("w-root".into()))
            },
            SessionSummary { turns: 1, team: root_team(false), ..gone(&SessionId("w-fe".into())) },
            SessionSummary { turns: 1, team: root_team(false), ..gone(&SessionId("w-gpu".into())) },
        ]));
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
        let finish_root = move || {
            host.hear_for_test(Update::Sessions(vec![
                SessionSummary {
                    title: "Ship Team & Board".into(),
                    state: SessionState::Done,
                    settled: false,
                    turns: 3,
                    says: "Merged PR #876.".into(),
                    team: root_team(true),
                    ..gone(&SessionId("w-root".into()))
                },
                SessionSummary { turns: 1, team: root_team(false), ..gone(&SessionId("w-fe".into())) },
                SessionSummary { turns: 1, team: root_team(false), ..gone(&SessionId("w-gpu".into())) },
            ]));
        };
        let toggle_full = move || stage.toggle_full();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .child(nsh_base::button().test_id("main-fe").on_press(open_fe).child(text("Main fe")))
                        .child(nsh_base::button().test_id("main-root").on_press(open_root).child(text("Main root")))
                        .child(
                            nsh_base::button().test_id("finish-root").on_press(finish_root).child(text("Finish root")),
                        )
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

    // While Main shows the lead, its step rail is hidden (already live beside the panel),
    // finished tasks stay hidden, and w-fe's live task shows on its card.
    app.wait_for("id:team-attention-w-fe").unwrap();
    app.wait_for("text:Run headless UI tests").unwrap();
    assert!(app.screen().layout("text:Reviewing PR #876").unwrap().is_none(), "lead open beside hides its step rail");
    assert!(app.screen().layout("text:Checks of pull request 876").unwrap().is_none());
    assert!(app.screen().layout("text:Lint the changed crates").unwrap().is_none());
    assert!(app.screen().layout("text:Wire TeamSurface").unwrap().is_none());
    app.press("id:team-member-w-fe").unwrap();
    app.wait_for("id:team-member-feed").unwrap();
    app.wait_for("id:team-member-back").unwrap();

    // Opening w-fe in Main clears the duplicate Team member feed, hides w-fe's step rail while
    // it is beside, and surfaces the lead's live activity (without its stale finished tasks).
    app.press("id:main-fe").unwrap();
    app.wait_for("id:team-roster").unwrap();
    assert!(app.screen().layout("id:team-member-feed").unwrap().is_none(), "must not duplicate Main in Team");
    assert!(app.screen().layout("id:team-member-back").unwrap().is_none());
    assert!(app.screen().layout("id:team-attention-w-fe").unwrap().is_none(), "no redundant attention strip");
    app.wait_for("text:Viewing").unwrap();
    app.wait_for("text:Reviewing PR #876").unwrap();
    assert!(app.screen().layout("text:Run headless UI tests").unwrap().is_none(), "member beside hides its step rail");
    assert!(app.screen().layout("text:Checks of pull request 876").unwrap().is_none());
    assert!(
        app.screen().layout("text:Checks of pull request 877").unwrap().is_none(),
        "running monitor watch should not replace live activity"
    );
    assert!(app.screen().layout("text:Lint the changed crates").unwrap().is_none());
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

    // Switching Main back to the lead hides the lead's step rail again and lets w-fe be inspected.
    app.press("id:main-root").unwrap();
    app.wait_for("id:team-attention-w-fe").unwrap();
    app.wait_for("text:Run headless UI tests").unwrap();
    assert!(app.screen().layout("text:Reviewing PR #876").unwrap().is_none());

    // Settling the lead while it is still open beside hides its outcome line too; switching Main
    // to w-fe brings the lead's outcome back into view.
    app.press("id:finish-root").unwrap();
    assert!(
        app.screen().layout("text:Merged PR #876.").unwrap().is_none(),
        "member open beside hides its outcome line"
    );
    app.press("id:main-fe").unwrap();
    app.wait_for("text:Merged PR #876.").unwrap();
    app.press("id:main-root").unwrap();
    app.wait_for("id:team-attention-w-fe").unwrap();
    assert!(app.screen().layout("text:Merged PR #876.").unwrap().is_none());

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

#[test]
fn solo_session_hides_toolbar_button_at_rest_and_auto_team_opens_on_tasks_then_advances() {
    #[component]
    fn SoloTeamSetupHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-setup-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let sid = SessionId("w-solo".into());
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::SupportsTeamTasks(true));
        host.hear_for_test(Update::Projects(vec![icebow_proto::Project {
            id: icebow_proto::ProjectId("p1".into()),
            name: "Icebow".into(),
            path: "/repo/Icebow".into(),
            repository: true,
            branch: Some("main".into()),
            added_ms: 1,
            managed: false,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            logo: None,
        }]));
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            state: SessionState::Done,
            turns: 1,
            projects: vec!["Icebow".into()],
            project_paths: vec!["/repo/Icebow".into()],
            ..gone(&sid)
        }]));
        host.open(&sid);
        assert!(
            untracked(|| host.open_session_can_branch()),
            "open git-backed solo session must report open_session_can_branch == true"
        );

        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        desk.stage().register(TeamSurface::new(desk, gh));
        sync_team(desk);

        let sid_open = sid.clone();
        let sid_auto = sid.clone();
        let sid_member = sid.clone();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    view()
                        .h(px(40.0))
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(toolbar_button(desk))
                        .child(
                            nsh_base::button()
                                .test_id("trigger-session-more-start-team")
                                .on_press({
                                    let sid = sid_open.clone();
                                    move || desk.open_team_setup_for(host, &sid)
                                })
                                .child(text("Start team")),
                        )
                        .child(
                            nsh_base::button()
                                .test_id("trigger-auto-team")
                                .on_press({
                                    let sid = sid_auto.clone();
                                    move || {
                                        host.hear_for_test(Update::Sessions(vec![SessionSummary {
                                            state: SessionState::Running,
                                            turns: 2,
                                            team: Some(SessionTeam {
                                                root: sid.clone(),
                                                root_host: None,
                                                root_computer: None,
                                                is_root: true,
                                                working: 0,
                                                waiting: 0,
                                                needs_you: 0,
                                                total_members: 0,
                                                has_tasks: false,
                                                planned: true,
                                            }),
                                            ..gone(&sid)
                                        }]));
                                        host.hear_for_test(Update::Team(Box::new(TeamSnapshot {
                                            root: sid.clone(),
                                            title: "Auto team".into(),
                                            members: Vec::new(),
                                            posts: Vec::new(),
                                            newest_post: 0,
                                            tasks: Vec::new(),
                                            wakes_paused: false,
                                            updated_ms: 100,
                                        })));
                                    }
                                })
                                .child(text("Auto active")),
                        )
                        .child(
                            nsh_base::button()
                                .test_id("trigger-member-arrives")
                                .on_press({
                                    let sid = sid_member.clone();
                                    move || {
                                        let mut snap = sample_snapshot();
                                        snap.root = sid.clone();
                                        host.hear_for_test(Update::Team(Box::new(snap)));
                                    }
                                })
                                .child(text("Member arrives")),
                        ),
                )
                .child(view().flex_1().flex_row().child(view().flex_1()).child(crate::screens::stage::docked(
                    desk,
                    || false,
                    LineField::default(),
                )))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SoloTeamSetupHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(1200.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    // Solo session at rest hides the toolbar Team button (promoted from Session ⋯ / Command Palette).
    app.wait_for("id:trigger-session-more-start-team").unwrap();
    assert!(app.screen().layout("id:team-button").unwrap().is_none());
    assert!(app.screen().layout("id:team-setup-panel").unwrap().is_none());

    // Opening via Session ⋯ / Command Palette shows Team setup panel + toolbar toggle while open.
    app.press("id:trigger-session-more-start-team").unwrap();
    app.wait_for("id:team-setup-panel").unwrap();
    app.wait_for("id:team-promote-start").unwrap();
    app.wait_for("id:team-task-input").unwrap();
    app.wait_for("id:team-button").unwrap();

    // Closing removes the setup panel and hides the solo toolbar button again.
    app.press("id:team-button").unwrap();
    assert!(app.screen().layout("id:team-setup-panel").unwrap().is_none());
    assert!(app.screen().layout("id:team-button").unwrap().is_none());

    // Once an Auto team activates (0 members, 0 tasks), Team panel opens on Tasks (not empty Members).
    app.press("id:trigger-auto-team").unwrap();
    app.wait_for("id:team-task-input").unwrap();
    assert!(app.screen().layout("id:team-roster").unwrap().is_none());

    // When the first teammate starts, the panel automatically switches from Tasks to Members.
    app.press("id:trigger-member-arrives").unwrap();
    app.wait_for("id:team-roster").unwrap();
}

#[test]
fn team_button_closes_and_reopens_panel_on_teammate_and_archived_lead_sessions() {
    #[component]
    fn TeammateToggleHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-reopen-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let root = SessionId("w-root".into());
        let child = SessionId("w-fe".into());
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::Sessions(vec![
            SessionSummary {
                state: SessionState::Done,
                archived: true,
                turns: 2,
                team: Some(SessionTeam {
                    root: root.clone(),
                    root_host: None,
                    root_computer: None,
                    is_root: true,
                    working: 0,
                    waiting: 2,
                    needs_you: 0,
                    total_members: 2,
                    has_tasks: false,
                    planned: false,
                }),
                ..gone(&root)
            },
            SessionSummary {
                state: SessionState::Running,
                turns: 1,
                team: Some(SessionTeam {
                    root: root.clone(),
                    root_host: None,
                    root_computer: None,
                    is_root: false,
                    working: 0,
                    waiting: 0,
                    needs_you: 0,
                    total_members: 0,
                    has_tasks: false,
                    planned: false,
                }),
                ..gone(&child)
            },
        ]));
        host.hear_for_test(Update::Team(Box::new(sample_snapshot())));
        host.open(&child);

        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        desk.stage().register(TeamSurface::new(desk, gh));
        sync_team(desk);

        let root_btn = root.clone();
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    view()
                        .h(px(40.0))
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(toolbar_button(desk))
                        .child(
                            nsh_base::button()
                                .test_id("open-archived-lead")
                                .on_press({
                                    let root = root_btn.clone();
                                    move || host.open(&root)
                                })
                                .child(text("Open archived lead")),
                        )
                        .child(
                            nsh_base::button()
                                .test_id("glance-over-team")
                                .on_press(move || desk.set_glancing(true))
                                .child(text("Glance")),
                        ),
                )
                .child(view().flex_1().flex_row().child(view().flex_1()).child(crate::screens::stage::docked(
                    desk,
                    || false,
                    LineField::default(),
                )))
        })
    }

    let mut config = EngineConfig::new(Root::of::<TeammateToggleHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(1200.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    // Teammate session auto-opens the Team panel, closes it, AND reopens it via team-button.
    app.wait_for("id:team-roster").unwrap();
    app.press("id:team-button").unwrap();
    assert!(app.screen().layout("id:team-roster").unwrap().is_none());
    app.press("id:team-button").unwrap();
    app.wait_for("id:team-roster").unwrap();

    // Out of sight under Glance, the open panel shows again rather than closing unseen.
    app.press("id:glance-over-team").unwrap();
    assert!(app.screen().layout("id:team-roster").unwrap().is_none());
    app.press("id:team-button").unwrap();
    app.wait_for("id:team-roster").unwrap();

    // Archived lead session can also close AND reopen the Team panel via team-button.
    app.press("id:open-archived-lead").unwrap();
    app.press("id:team-button").unwrap();
    assert!(app.screen().layout("id:team-roster").unwrap().is_none());
    app.press("id:team-button").unwrap();
    app.wait_for("id:team-roster").unwrap();
}

/// A Claude Code model on the other computer, as picked for a team.
fn model_pick(model: &str, name: &str) -> TeamMemberPick {
    TeamMemberPick {
        agent_id: "claude-agent-acp".into(),
        agent_name: "Claude Code".into(),
        model: Some(model.to_owned().into()),
        model_name: Some(name.to_owned().into()),
        effort: Some("high".into()),
        effort_name: Some("High".into()),
        computer: Some("ROCKYPC".into()),
    }
}

#[test]
fn failed_send_preserves_team_draft_and_focus_bounds_through_desk() {
    #[component]
    fn PutBackHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-putback-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::SupportsTeamStart(true));
        desk.set_team_mode(true);
        let draft = desk.team_draft();
        let opus = || model_pick("opus", "Opus");
        add_team_model(desk, draft, opus());
        add_team_model(desk, draft, opus());
        assert_eq!(untracked(|| draft.with(|d| d.members.len())), 1, "one row lets the lead start several");
        let overlong = "x".repeat(icebow_proto::MAX_TASK_TITLE_CHARS + 50);
        draft.update(|d| d.set_focus(1, &overlong));
        let clamped = untracked(|| draft.with(|d| d.members[0].spec.focus.chars().count()));
        assert_eq!(clamped, icebow_proto::MAX_TASK_TITLE_CHARS);

        // Bind the Line draft to this host, send into outgoing, then fail via Update::Unsent.
        desk.drafts().speak_to(host.line_of());
        desk.send("Ship search".into());
        assert!(host.fail_latest_send_for_test("Connection lost"), "expected pending outgoing send");
        let restored = draft.get_untracked();
        assert!(restored.enabled, "failed send must restore team mode");
        assert_eq!(restored.members.len(), 1);
        assert_eq!(restored.members[0].spec.agent, "claude-agent-acp");
        assert_eq!(restored.members[0].spec.model.as_deref(), Some("opus"));
        assert_eq!(restored.members[0].spec.effort.as_deref(), Some("high"));
        assert_eq!(restored.members[0].spec.computer.as_deref(), Some("ROCKYPC"));
        assert_eq!(untracked(|| desk.drafts().draft().get()), "Ship search");
        let _ = std::fs::remove_dir_all(&home);
        view().child(text("put-back-ok"))
    }

    let mut app = Headless::start(EngineConfig::new(Root::of::<PutBackHarness>())).unwrap();
    app.wait_for("text:put-back-ok").unwrap();
}

/// Picks `model` in the open picker, and waits until the picker has faded out, so that the next one to
/// open is the only one there.
fn pick_model(app: &mut Headless, model: &str) {
    app.press(&format!("id:team-picker-model-{model}")).unwrap();
    app.wait_until("the picker closing", Duration::from_secs(5), |screen| {
        screen.matches("id:team-agent-picker") == Ok(false)
    })
    .unwrap();
}

#[test]
fn real_desk_inline_team_composer_supports_model_effort_computer_and_reactive_picker() {
    use icebow_client::Link;
    use icebow_proto::{AgentOffer, AgentOption, HostSettings, OptionChoice, Project, ProjectId};

    #[component]
    fn RealDeskInlineTeamHarness() -> impl IntoElement {
        let stamp = nsh_core::time::unix_ms();
        let home_mac = std::env::temp_dir().join(format!("icebow-team-desk-mac-{stamp}"));
        let home_pc = std::env::temp_dir().join(format!("icebow-team-desk-pc-{stamp}"));
        let _ = std::fs::remove_dir_all(&home_mac);
        let _ = std::fs::remove_dir_all(&home_pc);
        let desk = Desk::test_with_homes(&[home_mac.clone(), home_pc.clone()]);
        let hosts = desk.hosts();
        let mac = hosts[0];
        let pc = hosts[1];

        let claude_offer = || AgentOffer {
            id: "claude-agent-acp".into(),
            name: "Claude Code".into(),
            found: true,
            options: vec![
                AgentOption {
                    id: "model".into(),
                    name: "Model".into(),
                    about: String::new(),
                    category: "model".into(),
                    choices: vec![
                        OptionChoice { value: "sonnet".into(), name: "Sonnet".into(), about: String::new() },
                        OptionChoice { value: "opus".into(), name: "Opus".into(), about: String::new() },
                    ],
                    current: "sonnet".into(),
                    chosen: String::new(),
                },
                AgentOption {
                    id: "effort".into(),
                    name: "Effort".into(),
                    about: String::new(),
                    category: "thought_level".into(),
                    choices: vec![
                        OptionChoice { value: "medium".into(), name: "Medium".into(), about: String::new() },
                        OptionChoice { value: "high".into(), name: "High".into(), about: String::new() },
                    ],
                    current: "high".into(),
                    chosen: String::new(),
                },
            ],
            ..AgentOffer::default()
        };
        let codex_offer = AgentOffer {
            id: "codex-acp".into(),
            name: "Codex".into(),
            found: true,
            options: vec![AgentOption {
                id: "model".into(),
                name: "Model".into(),
                about: String::new(),
                category: "model".into(),
                choices: vec![OptionChoice { value: "o3".into(), name: "o3".into(), about: String::new() }],
                current: "o3".into(),
                chosen: String::new(),
            }],
            ..AgentOffer::default()
        };

        mac.hear_for_test(Update::Link(Link::Connected));
        mac.hear_for_test(Update::SupportsBoard(true));
        mac.hear_for_test(Update::Projects(vec![Project {
            id: ProjectId("p1".into()),
            name: "Icebow".into(),
            path: "/repo/Icebow".into(),
            repository: true,
            branch: Some("main".into()),
            added_ms: 1,
            managed: false,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            logo: None,
        }]));
        mac.work_in(&ProjectId("p1".into()));
        mac.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "RockyMac".into(),
            taking: Some("Codex".into()),
            agents: vec![claude_offer(), codex_offer],
            ..HostSettings::default()
        })));

        pc.hear_for_test(Update::Link(Link::Connected));
        pc.hear_for_test(Update::Host("ROCKYPC".into()));
        pc.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "ROCKYPC".into(),
            agents: vec![claude_offer()],
            ..HostSettings::default()
        })));

        let draft_summary = move || {
            let d = desk.team_draft().get();
            let parts: Vec<String> = d
                .members
                .iter()
                .map(|m| {
                    format!(
                        "{}|{}|{}|{}|{}",
                        m.spec.agent,
                        m.spec.model.as_deref().unwrap_or(""),
                        m.spec.effort.as_deref().unwrap_or(""),
                        m.spec.computer.as_deref().unwrap_or("local"),
                        m.spec.focus
                    )
                })
                .collect();
            format!("on={}:{}", d.enabled, parts.join(";"))
        };

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .p_4()
                .gap_2()
                .child(text(draft_summary))
                .child(super::super::composer::team::team_draft_strip(desk))
                .child(super::super::composer::team::team_toggle(desk))
        })
    }

    let mut config = EngineConfig::new(Root::of::<RealDeskInlineTeamHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(760.0), Points(580.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:composer-team-toggle").unwrap();
    app.wait_for("text:on=false:").unwrap();

    // Turn on Team mode via real Desk toggle.
    app.press("id:composer-team-toggle").unwrap();
    app.wait_for("id:team-draft-strip").unwrap();
    app.wait_for("id:team-add-member").unwrap();

    // Open picker: Claude Code runs on BOTH computers, with models & effort slider.
    app.press("id:team-add-member").unwrap();
    app.wait_for("id:team-agent-picker").unwrap();
    app.wait_for("id:team-picker-computer-ROCKYPC").unwrap();
    app.press("id:team-picker-computer-ROCKYPC").unwrap();
    pick_model(&mut app, "opus");
    app.wait_for("text:on=true:claude-agent-acp|opus|high|ROCKYPC|").unwrap();

    // Change that row to Codex / o3, then reopen picker and verify Codex/o3 is selected (Bug 6).
    app.press("id:team-member-agent-1").unwrap();
    app.wait_for("id:team-agent-picker").unwrap();
    app.press("id:team-picker-provider-codex-acp").unwrap();
    pick_model(&mut app, "o3");
    app.wait_for("text:on=true:codex-acp|o3||local|").unwrap();

    app.press("id:team-member-agent-1").unwrap();
    app.wait_for("id:team-picker-model-o3").unwrap();
    // Close popover by re-clicking model o3.
    pick_model(&mut app, "o3");

    // A row keeps its model on another computer. A computer that would make it the same as another row
    // waits for the model picked next.
    let codex = "text:on=true:codex-acp|o3||local|";
    let here = this_computer();
    let mut add = |computer: &str| {
        app.press("id:team-add-member").unwrap();
        app.wait_for("id:team-agent-picker").unwrap();
        app.press(&format!("id:team-picker-computer-{computer}")).unwrap();
        pick_model(&mut app, "opus");
    };
    add("ROCKYPC");
    add(&here);
    let opus_twice = format!("{codex};claude-agent-acp|opus|high|ROCKYPC|;claude-agent-acp|opus|high|local|");
    app.wait_for(&opus_twice).unwrap();
    app.press("id:team-member-agent-3").unwrap();
    app.wait_for("id:team-agent-picker").unwrap();
    app.press("id:team-picker-computer-ROCKYPC").unwrap();
    app.wait_for(&opus_twice).unwrap();
    assert!(!app.screen().selected("id:team-picker-model-opus").unwrap(), "the row does not have what is shown");
    pick_model(&mut app, "sonnet");
    app.wait_for(&format!("{codex};claude-agent-acp|opus|high|ROCKYPC|;claude-agent-acp|sonnet|high|ROCKYPC|"))
        .unwrap();
    app.press("id:team-member-agent-2").unwrap();
    app.wait_for("id:team-agent-picker").unwrap();
    app.press(&format!("id:team-picker-computer-{here}")).unwrap();
    app.wait_for(&format!("{codex};claude-agent-acp|opus|high|local|;claude-agent-acp|sonnet|high|ROCKYPC|")).unwrap();
    pick_model(&mut app, "opus");
    app.press("id:team-member-remove-3").unwrap();
    app.press("id:team-member-remove-2").unwrap();
    app.wait_for(codex).unwrap();

    // Say what to use it for directly through real Desk state.
    app.type_text("id:team-member-focus-1", "Write integration tests").unwrap();
    app.wait_for("text:on=true:codex-acp|o3||local|Write integration tests").unwrap();

    // Remove returns to Auto mode and close turns Team off.
    app.press("id:team-member-remove-1").unwrap();
    app.wait_for("text:Auto — lead plans tasks and picks models").unwrap();
    app.press("id:team-strip-close").unwrap();
    app.wait_for("text:on=false:").unwrap();
}

#[test]
fn phone_floating_team_strip_fits_narrow_viewport_with_focus_and_touch_controls() {
    use icebow_client::Link;
    use icebow_proto::{AgentOffer, HostSettings, Project, ProjectId};

    #[component]
    fn PhoneTeamStripHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-phone-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::Projects(vec![Project {
            id: ProjectId("p1".into()),
            name: "Icebow".into(),
            path: "/repo/Icebow".into(),
            repository: true,
            branch: Some("main".into()),
            added_ms: 1,
            managed: false,
            github: false,
            github_repo: None,
            forge: None,
            forge_host: None,
            forge_repo: None,
            logo: None,
        }]));
        host.work_in(&ProjectId("p1".into()));
        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            name: "RockyMac".into(),
            taking: Some("Codex".into()),
            agents: vec![AgentOffer {
                id: "claude-agent-acp".into(),
                name: "Claude Code".into(),
                found: true,
                ..AgentOffer::default()
            }],
            ..HostSettings::default()
        })));
        desk.set_team_mode(true);
        add_team_model(desk, desk.team_draft(), model_pick("sonnet", "Sonnet"));

        view().flex_1().p_3().justify_end().child(super::super::composer::team::team_draft_strip(desk))
    }

    let mut config = EngineConfig::new(Root::of::<PhoneTeamStripHarness>());
    config.environment.os = Os::Ios;
    config.viewport = ViewportSize::new(Points(375.0), Points(812.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:team-draft-strip").unwrap();
    // Phone chip displays agent + model + effort + computer (not just agent name).
    app.wait_for("text:Claude Code · Sonnet · High · ROCKYPC").unwrap();
    app.wait_for("id:team-member-focus-toggle-1").unwrap();
    app.wait_for("id:team-member-remove-1").unwrap();

    let strip = app.screen().layout("id:team-draft-strip").unwrap().unwrap().bounds;
    assert!(
        strip.origin.x.0 >= 0.0 && strip.origin.x.0 + strip.size.width.0 <= 375.5,
        "phone strip fits width: {strip:?}"
    );

    // Toggle focus input open on phone and edit focus.
    app.press("id:team-member-focus-toggle-1").unwrap();
    app.wait_for("id:team-member-focus-1").unwrap();
    app.type_text("id:team-member-focus-1", "Check API types").unwrap();
    assert_eq!(app.screen().input_text("id:team-member-focus-1").unwrap(), Some("Check API types"));

    app.press("id:team-member-remove-1").unwrap();
    app.wait_for("text:Auto — lead plans tasks and picks models").unwrap();
    app.press("id:team-strip-close").unwrap();
    assert!(app.screen().layout("id:team-draft-strip").unwrap().is_none());
}

#[test]
fn long_member_title_keeps_agent_and_handle_on_one_metadata_line() {
    use icebow_proto::{TeamTask, TeamTaskStatus};

    #[component]
    fn LongTitleHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-long-title-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let mut snap = sample_snapshot();
        snap.members = vec![TeamMember {
            session: SessionId("w-jg2pta".into()),
            parent: Some(SessionId("w-root".into())),
            title: "Investigate Icebow named servers open questions".into(),
            host: None,
            computer: String::new(),
            agent_id: "agy".into(),
            agent_name: "agy".into(),
            model: None,
            effort: None,
            branch: Some("w-jg2pta".into()),
            state: TeamMemberState::Working,
            activity: "Inspect plugins directory and Node version".into(),
            request_title: None,
            tasks: Vec::new(),
            created_ms: 100,
            updated_ms: 900,
        }];
        snap.tasks = vec![TeamTask {
            id: 2,
            title: "Named servers".into(),
            status: TeamTaskStatus::Doing,
            owner: Some(SessionId("w-jg2pta".into())),
            ..TeamTask::default()
        }];
        let snap = stored(snap);
        let tab = signal(TeamTab::Members);
        let focused = signal(None);
        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().child(render_team_roster(docked(desk, host, focused), gh, move || snap.get(), tab))
        })
    }

    let mut config = EngineConfig::new(Root::of::<LongTitleHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:#2 Doing").unwrap();
    app.wait_for("text:agy").unwrap();
    app.wait_for("text:@w-jg2pta").unwrap();

    let middle = |b: nsh_engine::Bounds<Points>| b.origin.y.0 + b.size.height.0 / 2.0;
    let [chip, agent, handle] =
        ["text:#2 Doing", "text:agy", "text:@w-jg2pta"].map(|q| app.screen().layout(q).unwrap().expect(q).bounds);
    assert!(
        (middle(chip) - middle(agent)).abs() < 2.0 && (middle(agent) - middle(handle)).abs() < 2.0,
        "task chip, agent, and @handle must share one single metadata line: chip={chip:?} agent={agent:?} handle={handle:?}"
    );
    assert!(chip.origin.x.0 + chip.size.width.0 < agent.origin.x.0);
    assert!(agent.origin.x.0 + agent.size.width.0 < handle.origin.x.0);

    let card = app.screen().layout("id:team-member-card-w-jg2pta").unwrap().unwrap().bounds;
    let stop = app.screen().layout("id:team-stop-w-jg2pta").unwrap().unwrap().bounds;
    assert!(
        stop.origin.x.0 >= card.origin.x.0
            && stop.origin.x.0 + stop.size.width.0 <= card.origin.x.0 + card.size.width.0 + 0.5,
        "stop button must stay enclosed within the member card"
    );
}

#[test]
fn member_tree_steps_filters_finished_tasks_and_falls_back_to_activity() {
    let task = |id: &str, name: &str, kind: &str, state: TaskState| Task {
        id: id.into(),
        name: name.into(),
        kind: kind.into(),
        state,
        says: String::new(),
        since_ms: 0,
        ended_ms: 0,
        can_stop: false,
    };

    let mut member = sample_snapshot().members.remove(0);
    member.state = TeamMemberState::Working;
    member.request_title = None;
    member.activity = "Run cargo clippy".into();

    // Finished tasks and long-lived watches/daemons do not hide current live activity.
    member.tasks = vec![
        task("t1", "Run the proxy tests", "shell", TaskState::Completed),
        task("t2", "Lint the changed crates", "shell", TaskState::Failed),
        task("t3", "Stopped build", "shell", TaskState::Stopped),
        task("t4", "Checks of pull request 877", "monitor", TaskState::Running),
        task("t5", "Local dev server", "daemon", TaskState::Running),
    ];
    assert!(live_background_steps(&member).is_empty());
    let steps = member_tree_steps(&member);
    assert_eq!(steps.len(), 1);
    assert_eq!(steps[0].text.as_ref(), "Run cargo clippy");
    assert_eq!(steps[0].status, TreeStepStatus::Running);

    // Finite live tasks (Running / Paused) take precedence while finished/watch siblings are ignored.
    member.tasks.push(task("t6", "cargo test -p icebow", "shell", TaskState::Running));
    member.tasks.push(task("t7", "Paused indexer", "shell", TaskState::Paused));
    let steps = member_tree_steps(&member);
    let summary: Vec<(&str, TreeStepStatus)> = steps.iter().map(|s| (s.text.as_ref(), s.status)).collect();
    assert_eq!(
        summary,
        vec![("cargo test -p icebow", TreeStepStatus::Running), ("Paused indexer", TreeStepStatus::Done)]
    );

    // Resting member with only finished tasks or watches produces no steps.
    member.state = TeamMemberState::Waiting;
    member.tasks.retain(|t| !icebow_proto::notice::has_background_tasks(std::slice::from_ref(t)));
    assert!(member_tree_steps(&member).is_empty());
}

mod composer_and_board;
