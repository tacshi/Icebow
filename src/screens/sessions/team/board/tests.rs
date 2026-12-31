use std::time::Duration;

use icebow_client::{Link, Update};
use icebow_proto::{BoardPost, SessionId, SessionState, SessionSummary, SessionTeam, TeamMemberState};
use nsh_base::input;
use nsh_core::platform::{Idiom, Os};
use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
use nsh_testing::Headless;

use super::{
    super::{TeamSurface, tests::sample_snapshot},
    composer::{MentionQuery, at_query_at, filter_mentions, insert_mention_at},
    *,
};
use crate::{
    desk::Desk,
    screens::{github, sessions::inbox::gone},
    stage::{Presentation, Surface, SurfaceContext, SurfaceId},
    ui::LineField,
};

#[test]
fn at_query_at_matches_mid_draft_and_ignores_emails() {
    assert_eq!(at_query_at("@ro", 3), Some(MentionQuery { from: 0, to: 3, query: "ro".into() }));
    assert_eq!(at_query_at("Ask @ro about tests", 7), Some(MentionQuery { from: 4, to: 7, query: "ro".into() }));
    assert_eq!(at_query_at("(@all", 5), Some(MentionQuery { from: 1, to: 5, query: "all".into() }));
    assert_eq!(at_query_at("user@example.com", 16), None);
    assert_eq!(at_query_at("@root done", 10), None);
}

#[test]
fn insert_mention_replaces_mid_draft_without_doubling_spaces() {
    assert_eq!(insert_mention_at("@ro", "root", Some((0, 3))), ("@root ".into(), 6));
    assert_eq!(insert_mention_at("Ask @ro about tests", "root", Some((4, 7))), ("Ask @root about tests".into(), 10));
    assert_eq!(insert_mention_at("Hello", "all", None), ("Hello @all ".into(), 11));
    assert_eq!(insert_mention_at("", "root", None), ("@root ".into(), 6));
}

#[test]
fn filter_mentions_ranks_active_metadata_match_above_stopped_handle_match() {
    let mut snap = sample_snapshot();
    // Stopped member whose handle contains "fe", vs active member whose title mentions "fe"
    snap.members[0].state = TeamMemberState::Stopped;
    snap.members[1].title = "FE benchmark runner".into();

    let ro = filter_mentions(&snap, "ro");
    assert_eq!(ro.first().map(|c| c.handle.as_str()), Some("root"));

    let fe = filter_mentions(&snap, "fe");
    assert_eq!(fe[0].handle, "w-gpu", "active member matching title ranks ahead of stopped handle substring");
    assert_eq!(fe[1].handle, "w-fe", "stopped member stays searchable below active matches");

    // Exact handle match on a stopped member still ranks first.
    let exact = filter_mentions(&snap, "w-fe");
    assert_eq!(exact[0].handle, "w-fe");

    // `@all` reports total team count (root + members) rather than only active members.
    let all = filter_mentions(&snap, "");
    assert_eq!(all[0].handle, "all");
    assert_eq!(all[0].state_label.as_ref(), "3 members");
}

#[test]
fn long_post_detection_and_line_counting_separate_briefs_from_pings() {
    let short = "@w-fe Looks good, go ahead.";
    assert!(!is_long_post(short));
    assert_eq!(post_line_count(short), 1);

    // 160 Chinese characters (~480 UTF-8 bytes) is a short paragraph, not a long brief.
    let cjk_short: String = "测试".repeat(80);
    assert!(cjk_short.len() >= 480);
    assert!(!is_long_post(&cjk_short), "char count should not treat 160 CJK chars as long");

    let long = (1..=14).map(|i| format!("- Line {i} of technical brief")).collect::<Vec<_>>().join("\n");
    assert!(is_long_post(&long));
    assert_eq!(post_line_count(&long), 14);
}

#[test]
fn parent_mention_resolves_to_the_authors_actual_parent_member_or_lead() {
    let mut snap = sample_snapshot();
    // Make w-gpu a child of w-fe rather than w-root.
    snap.members[1].parent = Some(SessionId("w-fe".into()));
    let members: Vec<BoardMember> = snap.members.iter().map(BoardMember::of).collect();
    let (label_child_of_fe, target_fe, _) =
        resolve_mention("parent", members[1].resolve_parent(&snap.root, &members), &snap.root, &members);
    assert_eq!(label_child_of_fe.as_str(), "Frontend panel");
    assert_eq!(target_fe.map(|m| m.session.0.as_str()), Some("w-fe"));

    let (label_child_of_root, target_root, _) =
        resolve_mention("parent", members[0].resolve_parent(&snap.root, &members), &snap.root, &members);
    assert_eq!(label_child_of_root.as_str(), "Lead");
    assert!(target_root.is_none());
}

#[test]
fn board_filters_mentions_expands_long_posts_and_inserts_reply_handles() {
    #[component]
    fn BoardHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-board-{}", nsh_core::time::unix_ms()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(Link::Connected));
        let mut snap = sample_snapshot();
        let long_body = (1..=14)
            .map(|i| format!("- Spec item {i}: detailed architecture contract for iPhone Duo"))
            .collect::<Vec<_>>()
            .join("\n");
        snap.posts = vec![
            BoardPost {
                seq: 1,
                author: "w-root".into(),
                author_title: "Ship Team & Board".into(),
                mentions: Vec::new(),
                body: format!("# Technical Brief\n\n{long_body}"),
                at_ms: 1_000,
            },
            BoardPost {
                seq: 2,
                author: "w-fe".into(),
                author_title: "Frontend panel".into(),
                mentions: vec!["root".into()],
                body: "@root Audit finished.".into(),
                at_ms: 2_000,
            },
        ];
        let snap = signal(snap);
        let update_state = move || {
            snap.update(|team| {
                team.members[0].state = TeamMemberState::Working;
            });
        };
        let board = Board {
            panel: Panel {
                desk,
                root_host: host,
                focused: signal(None),
                presentation: computed(|| Presentation::Docked),
            },
            stage: desk.stage(),
            draft: signal(String::new()),
            filter: signal(BoardFilter::All),
            expanded: signal(BTreeSet::new()),
            long_posts: signal(BTreeSet::new()),
            reveal_post: signal(None),
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(nsh_base::button().test_id("update-member-state").on_press(update_state).child(text("Work")))
                .child(board.show(move || snap.get()))
        })
    }

    let mut config = EngineConfig::new(Root::of::<BoardHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(720.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:team-board-post-1").unwrap();
    app.wait_for("id:team-board-post-2").unwrap();
    app.wait_for("id:team-board-toggle-1").unwrap();
    // Quick-mention chips announce member status alongside the status dot.
    app.wait_for("label:/Frontend panel @w-fe, Needs you/").unwrap();

    // Expanding a collapsed brief flips aria-expanded and grows the post height.
    let collapsed_h = app.screen().layout("id:team-board-post-1").unwrap().unwrap().bounds.size.height.0;
    let heading_h = app.screen().layout("text:Technical Brief").unwrap().unwrap().bounds.size.height.0;
    assert!(heading_h <= 26.0, "card H1 must stay card-proportioned, got height {heading_h}");
    assert_eq!(app.screen().accessibility_state("id:team-board-toggle-1").unwrap().expanded, Some(false));
    app.press("id:team-board-toggle-1").unwrap();
    app.wait_for("text:Collapse post").unwrap();
    assert_eq!(app.screen().accessibility_state("id:team-board-toggle-1").unwrap().expanded, Some(true));
    let expanded_h = app.screen().layout("id:team-board-post-1").unwrap().unwrap().bounds.size.height.0;
    assert!(
        expanded_h > collapsed_h + 40.0,
        "expanding long post should reveal full content: collapsed={collapsed_h}, expanded={expanded_h}"
    );

    // Filtering to Mentions hides post #1 (no mentions) while keeping post #2.
    app.press("id:team-board-filter-mentions").unwrap();
    app.wait_for("id:team-board-post-2").unwrap();
    assert!(app.screen().layout("id:team-board-post-1").unwrap().is_none());

    // Posting without a mention while Mentions filter is on resets filter to All so it stays visible.
    app.type_text("id:team-board-input", "General status update").unwrap();
    app.press("id:team-board-send").unwrap();
    app.wait_for("id:team-board-post-1").unwrap();

    // Member state updates refresh mention-chip spoken status without rebuilding board cards
    // or collapsing an expanded brief.
    let mut s = sample_snapshot();
    let before_member = BoardMember::of(&s.members[0]);
    s.members[0].state = TeamMemberState::Working;
    assert_eq!(before_member, BoardMember::of(&s.members[0]));
    app.press("id:update-member-state").unwrap();
    app.wait_for("label:/Frontend panel @w-fe, Working/").unwrap();
    assert_eq!(app.screen().accessibility_state("id:team-board-toggle-1").unwrap().expanded, Some(true));

    // Pressing Reply inserts the author's @handle once without duplicating it.
    app.press("id:team-board-reply-2").unwrap();
    assert_eq!(app.screen().input_text("id:team-board-input").unwrap(), Some("@w-fe "));
    app.press("id:team-board-reply-2").unwrap();
    assert_eq!(app.screen().input_text("id:team-board-input").unwrap(), Some("@w-fe "));
}

#[test]
fn board_composer_handles_suggestions_esc_persistence_click_away_and_tab() {
    #[component]
    fn BoardSuggestHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-board-suggest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let draft = signal(String::new());
        let reveal_post = signal(None);
        let snap = stored(sample_snapshot());
        let draft_echo = move || SharedString::from(format!("draft:[{}]", draft.get()));
        let board = Board {
            panel: Panel {
                desk,
                root_host: host,
                focused: signal(None),
                presentation: computed(|| Presentation::Docked),
            },
            stage: desk.stage(),
            draft,
            filter: signal(BoardFilter::All),
            expanded: signal(BTreeSet::new()),
            long_posts: signal(BTreeSet::new()),
            reveal_post,
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(label(draft_echo, Type::Micro).test_id("draft-echo"))
                        .child(input().test_id("outside-input").w(px(120.0)).h(px(24.0)))
                        .child(nsh_base::button().test_id("outside-button").child(text("outside"))),
                )
                .child(board.show(move || snap.get()))
        })
    }

    let mut config = EngineConfig::new(Root::of::<BoardSuggestHarness>());
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    config.viewport = ViewportSize::new(Points(480.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();

    // Quick strip visible at rest; popover closed.
    app.wait_for("id:team-board-quick-strip").unwrap();
    assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);

    // Typing `@ro` opens suggestions, auto-hides quick strip, and highlights `@root`.
    app.type_text("id:team-board-input", "@ro").unwrap();
    app.wait_for("id:team-board-mentions-popover").unwrap();
    app.wait_for("id:team-mention-offer-root").unwrap();
    assert_eq!(app.screen().count("id:team-board-quick-strip").unwrap(), 0);

    // Focusing another input blurs the composer, closing the popover and restoring the quick strip.
    app.type_text("id:outside-input", "").unwrap();
    app.wait_for("id:team-board-quick-strip").unwrap();
    assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);

    // Re-focusing reopens suggestions, and clicking an outside button blurs & restores the quick strip.
    app.type_text("id:team-board-input", "").unwrap();
    app.wait_for("id:team-mention-offer-root").unwrap();
    app.press("id:outside-button").unwrap();
    app.wait_for("id:team-board-quick-strip").unwrap();
    assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);

    // Clicking `@` trigger opens suggestions, clicking it again toggles closed cleanly, and
    // clicking `@root` replaces `@ro` with `@root ` without blurring before press completes.
    app.press("id:team-board-at-trigger").unwrap();
    app.wait_for("id:team-mention-offer-root").unwrap();
    app.press("id:team-board-at-trigger").unwrap();
    app.wait_for("id:team-board-quick-strip").unwrap();
    assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);
    app.press("id:team-board-at-trigger").unwrap();
    app.wait_for("id:team-mention-offer-root").unwrap();
    app.press("id:team-mention-offer-root").unwrap();
    app.wait_for("text:draft:[@root ]").unwrap();
    app.wait_for("id:team-board-quick-strip").unwrap();

    // Pressing Esc dismisses the popover and stays dismissed while editing the SAME `@token`.
    app.type_text("id:team-board-input", "@w-f").unwrap();
    app.wait_for("id:team-mention-offer-w-fe").unwrap();
    app.press_key("escape").unwrap();
    assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);
    app.type_text("id:team-board-input", "e").unwrap();
    app.wait_for("text:draft:[@root @w-fe]").unwrap();
    assert_eq!(
        app.screen().count("id:team-board-mentions-popover").unwrap(),
        0,
        "Esc must stay dismissed while continuing the same @token"
    );

    // Starting a NEW `@` token after a space reopens suggestions and Tab completes it.
    app.type_text("id:team-board-input", " @w-g").unwrap();
    app.wait_for("id:team-mention-offer-w-gpu").unwrap();
    app.press_key("tab").unwrap();
    app.wait_for("text:draft:[@root @w-fe @w-gpu ]").unwrap();
    assert_eq!(app.screen().count("id:team-board-mentions-popover").unwrap(), 0);
}

#[test]
fn jump_reveals_post_repeatedly_and_never_replays_after_remount() {
    #[component]
    fn StageBridgeHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-board-bridge-{}", std::process::id()));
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
        let mut snap = sample_snapshot();
        snap.posts = (1..=25)
            .map(|seq| BoardPost {
                seq,
                author: "w-fe".into(),
                author_title: "Frontend panel".into(),
                mentions: Vec::new(),
                body: format!("Board post #{seq} with enough detail to fill vertical space cleanly.\nLine two."),
                at_ms: seq * 100,
            })
            .collect();
        host.hear_for_test(Update::SupportsBoard(true));
        host.hear_for_test(Update::Sessions(vec![summary("w-root", true), summary("w-fe", false)]));
        host.hear_for_test(Update::Team(Box::new(snap)));
        host.open(&SessionId("w-root".into()));

        let gh = github::Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let stage = desk.stage();
        stage.register(TeamSurface::new(desk, gh));
        stage.open(SurfaceId::team());

        let remount_gen = signal(0_u32);
        let ctx = SurfaceContext {
            stage,
            presentation: computed(|| Presentation::Docked),
            active: computed(|| true),
            in_switcher: computed(|| false),
            field: LineField::default(),
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let root_status = SessionId("w-root".into());
            let beside_label = move || {
                SharedString::from(format!(
                    "beside:{} flashed:{:?}",
                    stage.is_team_post_beside(&root_status, 22),
                    stage.flashed_team_post(&root_status)
                ))
            };
            let root_jump = SessionId("w-root".into());
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(label(beside_label, Type::Micro).test_id("bridge-status"))
                        .child(
                            nsh_base::button()
                                .test_id("jump-post-22")
                                .on_press(move || stage.open_team_board_post(root_jump.clone(), 22))
                                .child(text("jump22")),
                        )
                        .child(
                            nsh_base::button()
                                .test_id("remount-surface")
                                .on_press(move || remount_gen.update(|g| *g += 1))
                                .child(text("remount")),
                        ),
                )
                .child(dynamic(move || {
                    let _ = remount_gen.get();
                    untracked(|| TeamSurface::new(desk, gh).body(ctx))
                }))
        })
    }

    let mut config = EngineConfig::new(Root::of::<StageBridgeHarness>());
    config.environment.os = Os::MacOs;
    config.environment.idiom = Idiom::Desktop;
    config.viewport = ViewportSize::new(Points(1200.0), Points(520.0));
    let mut app = Headless::start(config).unwrap();

    // Starts on Roster tab -> beside is false.
    app.wait_for("id:team-roster").unwrap();
    app.wait_for("text:beside:false flashed:None").unwrap();

    // First jump switches to Board tab, flashes #22, and reveals #22 inside the visible board.
    app.press("id:jump-post-22").unwrap();
    app.wait_for("id:team-board").unwrap();
    app.wait_for("text:beside:true flashed:Some(22)").unwrap();
    let post_in_board = |screen: &nsh_testing::Screen| {
        let Some(board) = screen.layout("id:team-board").ok().flatten() else { return false };
        let Some(post) = screen.layout("id:team-board-post-22").ok().flatten() else { return false };
        post.bounds.origin.y.0 >= board.bounds.origin.y.0 - 1.0
            && post.bounds.origin.y.0 + post.bounds.size.height.0
                <= board.bounds.origin.y.0 + board.bounds.size.height.0 + 1.0
    };
    app.wait_until("post #22 revealed inside team board", Duration::from_secs(2), post_in_board).unwrap();

    // Pressing Jump a second time on #22 keeps #22 in view instead of scrolling back to top.
    app.press("id:jump-post-22").unwrap();
    app.wait(Duration::from_millis(60)).unwrap();
    let board_bounds = app.screen().layout("id:team-board").unwrap().unwrap().bounds;
    let post_after_second = app.screen().layout("id:team-board-post-22").unwrap().unwrap().bounds;
    assert!(
        post_in_board(app.screen()),
        "second jump must keep post #22 in view: post={post_after_second:?} board={board_bounds:?}"
    );

    // A post the Board filters out is not beside its card in the chat, which says it all then.
    app.press("id:team-board-filter-mentions").unwrap();
    app.wait_for("text:beside:false flashed:Some(22)").unwrap();
    app.press("id:team-board-filter-all").unwrap();
    app.wait_for("text:beside:true flashed:Some(22)").unwrap();

    // Remounting TeamSurface (as when closing & reopening Stage) must NOT replay the old jump.
    app.press("id:remount-surface").unwrap();
    app.wait_for("id:team-roster").unwrap();
    app.wait_for("text:beside:false flashed:Some(22)").unwrap();
}

#[test]
fn lead_post_uses_provider_icon_and_updates_when_lead_session_loads() {
    use std::sync::{Arc, Mutex};

    #[component]
    fn LeadIconHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-team-board-lead-icon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(Link::Connected));
        let mut snap = sample_snapshot();
        snap.posts = vec![BoardPost {
            seq: 1,
            author: "w-root".into(),
            author_title: "Plugin system audio support".into(),
            mentions: Vec::new(),
            body: "Speech recognition is committed.".into(),
            at_ms: 1_000,
        }];
        let snap = stored(snap);
        let load_lead = move || {
            let mut lead = gone(&SessionId("w-root".into()));
            lead.agent = "Antigravity".into();
            host.hear_for_test(Update::Sessions(vec![lead]));
        };
        let switch_lead = move || {
            let mut lead = gone(&SessionId("w-root".into()));
            lead.agent = "Claude Code".into();
            host.hear_for_test(Update::Sessions(vec![lead]));
        };
        let board = Board {
            panel: Panel {
                desk,
                root_host: host,
                focused: signal(None),
                presentation: computed(|| Presentation::Docked),
            },
            stage: desk.stage(),
            draft: signal(String::new()),
            filter: signal(BoardFilter::All),
            expanded: signal(BTreeSet::new()),
            long_posts: signal(BTreeSet::new()),
            reveal_post: signal(None),
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(nsh_base::button().test_id("load-lead").on_press(load_lead).child(text("LoadLead")))
                        .child(
                            nsh_base::button().test_id("switch-lead").on_press(switch_lead).child(text("SwitchLead")),
                        ),
                )
                .child(board.show(move || snap.get()))
        })
    }

    let mut config = EngineConfig::new(Root::of::<LeadIconHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(460.0), Points(640.0));
    let mut app = Headless::start(config).unwrap();

    let seen_drawings: Arc<Mutex<Vec<Arc<nsh_core::canvas::Drawing>>>> = Arc::default();
    let recorded = Arc::clone(&seen_drawings);
    app.observe(move |_, batch| {
        let mut out = recorded.lock().unwrap();
        for item in &batch.items {
            if let nsh_core::MountItem::Canvas { drawing, .. } = item {
                out.push(Arc::clone(drawing));
            }
        }
    });

    app.wait_for("id:team-board-post-1").unwrap();
    app.wait(Duration::from_millis(30)).unwrap();
    let has_radial_gradient = |drawings: &[Arc<nsh_core::canvas::Drawing>]| {
        drawings.iter().any(|d| {
            d.ops.iter().any(|op| {
                matches!(
                    op,
                    nsh_core::canvas::CanvasOp::FillStyle(nsh_core::canvas::Paint::Gradient(g))
                        if matches!(g.shape, nsh_core::canvas::GradientShape::Radial { .. })
                )
            })
        })
    };
    let claude_fill = nsh_core::Color::from(rgb(0xD97757));
    let has_claude_fill = |drawings: &[Arc<nsh_core::canvas::Drawing>]| {
        drawings.iter().any(|d| {
            d.ops.iter().any(|op| {
                matches!(op, nsh_core::canvas::CanvasOp::FillStyle(nsh_core::canvas::Paint::Color(c)) if *c == claude_fill)
            })
        })
    };
    {
        let drawings = seen_drawings.lock().unwrap();
        assert!(!drawings.is_empty(), "board should mount vector icon drawings");
        assert!(!has_radial_gradient(&drawings), "Antigravity icon should not render before lead session loads");
        assert!(!has_claude_fill(&drawings), "Claude icon should not render before lead session switches");
    }

    // Loading the lead session updates the Lead post emblem reactively to Antigravity.
    app.press("id:load-lead").unwrap();
    app.wait_until("lead post renders Antigravity icon", Duration::from_secs(2), |_| {
        has_radial_gradient(&seen_drawings.lock().unwrap())
    })
    .unwrap();

    // Switching the lead session's provider updates the emblem to Claude.
    app.press("id:switch-lead").unwrap();
    app.wait_until("lead post renders Claude icon", Duration::from_secs(2), |_| {
        has_claude_fill(&seen_drawings.lock().unwrap())
    })
    .unwrap();
}
