use std::collections::BTreeSet;
use std::time::Duration;

use icebow_client::Update;
use icebow_proto::{
    AgentOffer, AgentTeamAccess, BoardPost, HostSettings, SessionId, TeamMember, TeamMemberState, TeamTask,
    TeamTaskStatus,
};
use nsh_core::{platform::Os, prelude::*};
use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
use nsh_testing::Headless;

use super::{
    super::{Board, BoardFilter, Desk, tasks},
    docked, sample_snapshot,
};
use crate::{
    host::take_asked,
    screens::sessions::composer::team::{add_team_model, team_draft_strip},
    ui::TeamMemberPick,
};

#[test]
fn board_quick_mention_strip_stays_on_one_horizontal_row_with_many_members() {
    #[component]
    fn ManyMembersBoardHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-quick-row-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let focused = signal(None::<super::super::FocusedMember>);
        let mut snap = sample_snapshot();
        snap.members = (0..10)
            .map(|i| TeamMember {
                session: SessionId(format!("w-m{i:05}")),
                parent: Some(SessionId("w-root".into())),
                title: format!("Worker {i} long title"),
                host: None,
                computer: "RockyMac".into(),
                agent_id: "codex-acp".into(),
                agent_name: "Codex".into(),
                model: None,
                effort: None,
                branch: None,
                state: TeamMemberState::Working,
                activity: String::new(),
                request_title: None,
                tasks: Vec::new(),
                created_ms: 100 + i as u64,
                updated_ms: 200 + i as u64,
            })
            .collect();
        let snap = stored(snap);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().child(
                Board {
                    panel: docked(desk, host, focused),
                    stage: desk.stage(),
                    draft: signal(String::new()),
                    filter: signal(BoardFilter::All),
                    expanded: signal(BTreeSet::new()),
                    long_posts: signal(BTreeSet::new()),
                    reveal_post: signal(None),
                }
                .show(move || snap.get()),
            )
        })
    }

    let mut config = EngineConfig::new(Root::of::<ManyMembersBoardHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:team-board-quick-strip").unwrap();
    app.wait_for("id:team-quick-mention-all").unwrap();
    app.wait_for("id:team-quick-mention-w-m00009").unwrap();

    let strip = app.screen().layout("id:team-board-quick-strip").unwrap().expect("strip bounds").bounds;
    let first = app.screen().layout("id:team-quick-mention-all").unwrap().expect("all chip").bounds;
    for target in ["all", "root", "w-m00000", "w-m00004", "w-m00009"] {
        let query = format!("id:team-quick-mention-{target}");
        let chip = app.screen().layout(&query).unwrap().expect(&query).bounds;
        assert!(
            (chip.origin.y.0 - first.origin.y.0).abs() < 1.5,
            "chip {target} wrapped onto another row: first={first:?} chip={chip:?} strip={strip:?}"
        );
    }
    assert!(
        strip.size.height.0 <= first.size.height.0 + 4.0,
        "quick strip must stay one single row tall: strip={strip:?} chip={first:?}"
    );
}

#[test]
fn task_composer_plus_button_focuses_empty_input_and_adds_non_empty_draft() {
    #[component]
    fn TaskPlusHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-task-plus-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(icebow_client::Link::Connected));
        host.hear_for_test(Update::SupportsTeamTasks(true));
        let focused = signal(None);
        let snap = stored(sample_snapshot());
        let draft = signal(String::new());
        let submitted = signal(String::new());
        let read_asked = move || {
            let titles: Vec<String> = take_asked()
                .into_iter()
                .filter_map(|call| match call {
                    icebow_proto::Call::BoardTask { edit, .. } => edit.title,
                    _ => None,
                })
                .collect();
            submitted.set(format!("asked:{titles:?}"));
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    nsh_base::button().test_id("read-asked").on_press(read_asked).child(text(move || submitted.get())),
                )
                .child(
                    tasks::Tasks { panel: docked(desk, host, focused), draft, opened: signal(None) }
                        .show(move || snap.get()),
                )
        })
    }

    let mut config = EngineConfig::new(Root::of::<TaskPlusHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:team-task-input-lead").unwrap();
    app.wait_for("id:team-task-input").unwrap();

    // Pressing '+' while empty focuses the Add a task input instead of doing nothing.
    app.press("id:team-task-input-lead").unwrap();
    app.press_key("a").unwrap();
    app.wait_for("a").unwrap();
    app.press_key("backspace").unwrap();

    // Typing a full title and pressing '+' while non-empty submits the task.
    app.type_text("id:team-task-input", "Verify clickable plus").unwrap();
    app.press("id:team-task-input-lead").unwrap();
    app.press("id:read-asked").unwrap();
    app.wait_for("text:asked:[\"Verify clickable plus\"]").unwrap();
}

#[test]
fn board_scroll_to_latest_button_appears_when_scrolled_up_and_returns_to_bottom() {
    #[component]
    fn LongBoardHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-board-latest-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let focused = signal(None::<super::super::FocusedMember>);
        let mut snap = sample_snapshot();
        snap.posts = (1..=25)
            .map(|seq| BoardPost {
                seq,
                author: "w-fe".into(),
                author_title: "Frontend panel".into(),
                body: format!("Board status update #{seq}: verifying layout, scrolling, and latest button behavior."),
                at_ms: 1_000 + seq * 1_000,
                mentions: Vec::new(),
            })
            .collect();
        snap.newest_post = 25;
        let snap = stored(snap);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().child(
                Board {
                    panel: docked(desk, host, focused),
                    stage: desk.stage(),
                    draft: signal(String::new()),
                    filter: signal(BoardFilter::All),
                    expanded: signal(BTreeSet::new()),
                    long_posts: signal(BTreeSet::new()),
                    reveal_post: signal(None),
                }
                .show(move || snap.get()),
            )
        })
    }

    let mut config = EngineConfig::new(Root::of::<LongBoardHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(520.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:team-board-scroll").unwrap();
    app.wait_for("id:team-board-post-25").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();

    // Hidden at the bottom of the Board.
    assert!(
        app.screen().layout("id:team-board-scroll-latest").unwrap().is_none(),
        "Scroll-to-latest button must stay hidden while already at the bottom of the Board"
    );

    // Scrolling up reveals the floating circular button centered above the composer dock.
    app.scroll("id:team-board-scroll", Points(-600.0)).unwrap();
    app.wait_for("id:team-board-scroll-latest").unwrap();
    let btn = app.screen().layout("id:team-board-scroll-latest").unwrap().expect("latest button bounds").bounds;
    let strip = app.screen().layout("id:team-board-quick-strip").unwrap().expect("composer bounds").bounds;
    assert!(
        btn.origin.y.0 + btn.size.height.0 <= strip.origin.y.0 + 4.0,
        "Scroll-to-latest button must float above the composer dock: btn={btn:?} composer={strip:?}"
    );

    // Opening the @mention popover hides the floating button so they never overlap.
    app.press("id:team-board-at-trigger").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    assert!(
        app.screen().layout("id:team-board-scroll-latest").unwrap().is_none(),
        "Scroll-to-latest button must hide while the @mention popover is open"
    );
    app.press("id:team-board-at-trigger").unwrap();
    app.wait_for("id:team-board-scroll-latest").unwrap();

    // Pressing the floating button scrolls back to the bottom and hides itself.
    app.press("id:team-board-scroll-latest").unwrap();
    app.wait(Duration::from_millis(120)).unwrap();
    assert!(
        app.screen().layout("id:team-board-scroll-latest").unwrap().is_none(),
        "Pressing Scroll-to-latest must scroll to the bottom and hide the button"
    );
}

#[test]
fn board_scroll_to_latest_button_stays_hidden_after_noop_jump_on_short_board() {
    #[component]
    fn ShortBoardJumpHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-board-noop-jump-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let focused = signal(None::<super::super::FocusedMember>);
        let mut snap = sample_snapshot();
        snap.posts = vec![
            BoardPost {
                seq: 1,
                author: "w-fe".into(),
                author_title: "Frontend panel".into(),
                body: "First short post.".into(),
                at_ms: 1_000,
                mentions: Vec::new(),
            },
            BoardPost {
                seq: 2,
                author: "w-fe".into(),
                author_title: "Frontend panel".into(),
                body: "Second short post already visible at bottom.".into(),
                at_ms: 2_000,
                mentions: Vec::new(),
            },
        ];
        snap.newest_post = 2;
        let snap = stored(snap);
        let reveal_post = signal(None::<(u64, u64)>);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    nsh_base::button()
                        .test_id("jump-to-visible-post")
                        .on_press(move || reveal_post.set(Some((2, 1))))
                        .child(text("Jump")),
                )
                .child(
                    Board {
                        panel: docked(desk, host, focused),
                        stage: desk.stage(),
                        draft: signal(String::new()),
                        filter: signal(BoardFilter::All),
                        expanded: signal(BTreeSet::new()),
                        long_posts: signal(BTreeSet::new()),
                        reveal_post,
                    }
                    .show(move || snap.get()),
                )
        })
    }

    let mut config = EngineConfig::new(Root::of::<ShortBoardJumpHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(520.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:team-board-post-2").unwrap();
    app.wait(Duration::from_millis(80)).unwrap();
    app.press("id:jump-to-visible-post").unwrap();
    app.wait(Duration::from_millis(160)).unwrap();
    assert!(
        app.screen().layout("id:team-board-scroll-latest").unwrap().is_none(),
        "No-op jump to an already-visible post at the bottom must not leave Scroll-to-latest visible"
    );
}

#[test]
fn team_composer_shows_allowed_for_this_team_badge_for_manual_only_provider() {
    #[component]
    fn ManualOnlyComposerHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-manual-badge-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(icebow_client::Link::Connected));
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            agents: vec![
                AgentOffer {
                    id: "claude-agent-acp".into(),
                    name: "Claude Code".into(),
                    found: true,
                    team_access: AgentTeamAccess::Allowed,
                    ..AgentOffer::default()
                },
                AgentOffer {
                    id: "grok".into(),
                    name: "Grok Build".into(),
                    found: true,
                    team_access: AgentTeamAccess::ManualOnly,
                    ..AgentOffer::default()
                },
            ],
            ..HostSettings::default()
        })));
        desk.set_team_mode(true);
        let draft = desk.team_draft();
        add_team_model(
            desk,
            draft,
            TeamMemberPick {
                agent_id: "claude-agent-acp".into(),
                agent_name: "Claude Code".into(),
                ..TeamMemberPick::default()
            },
        );
        add_team_model(
            desk,
            draft,
            TeamMemberPick { agent_id: "grok".into(), agent_name: "Grok Build".into(), ..TeamMemberPick::default() },
        );
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(move || view().flex_1().child(team_draft_strip(desk)))
    }

    let mut config = EngineConfig::new(Root::of::<ManualOnlyComposerHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(640.0), Points(480.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:team-draft-strip").unwrap();
    app.wait_for("text:Claude Code").unwrap();
    app.wait_for("text:Grok Build").unwrap();
    app.wait_for("text:Allowed for this team").unwrap();

    // First row (uid 1, Claude Code, Allowed) has NO manual-only badge; second row (uid 2, Grok Build, ManualOnly) DOES.
    assert!(
        app.screen().layout("id:team-member-allowed-for-team-1").unwrap().is_none(),
        "globally Allowed provider must not show 'Allowed for this team' badge"
    );
    assert!(
        app.screen().layout("id:team-member-allowed-for-team-2").unwrap().is_some(),
        "globally ManualOnly provider must show 'Allowed for this team' badge"
    );
}

#[test]
fn in_review_task_renders_owner_and_reviewer_chip_and_inspects_reviewer() {
    #[component]
    fn ReviewerTaskHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-reviewer-task-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let focused = signal(None::<super::super::FocusedMember>);
        let mut snap = sample_snapshot();
        snap.members.push(TeamMember {
            session: SessionId("w-rev".into()),
            parent: Some(SessionId("w-root".into())),
            title: "Code review".into(),
            host: None,
            computer: "RockyMac".into(),
            agent_id: "claude-agent-acp".into(),
            agent_name: "Claude Code".into(),
            model: None,
            effort: None,
            branch: None,
            state: TeamMemberState::Working,
            activity: "Reviewing diff".into(),
            request_title: None,
            tasks: Vec::new(),
            created_ms: 150,
            updated_ms: 960,
        });
        snap.tasks = vec![TeamTask {
            id: 1,
            title: "Improve team workflow".into(),
            details: "Keep owner intact during review.".into(),
            status: TeamTaskStatus::Review,
            owner: Some(SessionId("w-fe".into())),
            reviewer: Some(SessionId("w-rev".into())),
            after: Vec::new(),
            added_by: Some(SessionId("w-root".into())),
            updated_ms: 990,
        }];
        let snap = stored(snap);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(text(move || format!("focused:{}", focused.get().map(|f| f.session.0).unwrap_or_default())))
                .child(
                    tasks::Tasks {
                        panel: docked(desk, host, focused),
                        draft: signal(String::new()),
                        opened: signal(None),
                    }
                    .show(move || snap.get()),
                )
        })
    }

    let mut config = EngineConfig::new(Root::of::<ReviewerTaskHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(560.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:team-task-1").unwrap();
    app.wait_for("text:Frontend panel \u{b7} Codex").unwrap();
    app.wait_for("id:team-task-1-reviewer").unwrap();
    app.wait_for("text:Reviewer: Code review \u{b7} Claude Code").unwrap();

    // Expanding shows both the owner and reviewer inspect cards; pressing each focuses its session.
    app.press("id:team-task-1").unwrap();
    app.wait_for("id:team-task-owner").unwrap();
    app.wait_for("id:team-task-reviewer").unwrap();
    app.press("id:team-task-reviewer").unwrap();
    app.wait_for("text:focused:w-rev").unwrap();
    app.press("id:team-task-owner").unwrap();
    app.wait_for("text:focused:w-fe").unwrap();
}
