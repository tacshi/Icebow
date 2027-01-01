use super::super::{list, pulls_tests};
use super::*;

/// Someone's pull request waits for a review: its steps answer to their numbers, and what a step
/// asks to its own keys only.
#[test]
fn number_keys_do_the_steps_of_a_pull_request_until_one_of_them_asks_something() {
    use crate::keybindings::{Keybindings, KeybindingsConfig};
    use icebow_proto::{ForgeCapabilities, ReviewDecision};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn StepsHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-steps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        provide_context(kb);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let pull = PullDetail {
            summary: PullSummary {
                number: 12,
                title: "Hold the tide".into(),
                state: "open".into(),
                author: "ada".into(),
                base_branch: "main".into(),
                head_sha: "b59ac7a1234567".into(),
                mergeable: Mergeability::Mergeable,
                review_decision: ReviewDecision::ReviewRequired,
                ..PullSummary::default()
            },
            allowed_merge_methods: vec![icebow_proto::MergeMethod::Squash, icebow_proto::MergeMethod::Rebase],
            capabilities: ForgeCapabilities::github(),
            ..PullDetail::default()
        };
        let detail = computed(move || Some(GitHubDetail::Pull(Box::new(pull.clone()))));
        let loading = computed(|| false);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(kb.keyboard_host())
                .child(text(move || format!("deciding:{}", open.is_deciding())))
                .child(item_detail_view(
                    host,
                    DetailMode::Browser(open),
                    ProjectId("p1".into()),
                    GitHubKind::PullRequest,
                    12,
                    detail,
                    loading,
                ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<StepsHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(760.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();
    let gone = std::time::Duration::from_secs(2);

    app.wait_for("text:Waiting for a review").unwrap();
    for step in ["Approve", "Request changes", "Agent review"] {
        app.wait_for(&format!("text:{step}")).unwrap();
    }

    // 2 asks what should change, and until it is told nothing is sent.
    app.press_key("2").unwrap();
    app.wait_for("text:deciding:true").unwrap();
    app.wait_for("text:Start a session to make these changes").unwrap();
    assert_eq!(app.screen().count("text:Approve").unwrap(), 0);
    app.press_key("escape").unwrap();
    app.wait_for_gone("text:Start a session to make these changes", gone).unwrap();
    app.wait_for("text:deciding:false").unwrap();
    app.wait_for("text:Approve").unwrap();

    // 3 asks who reads it.
    app.press_key("3").unwrap();
    app.wait_for("text:Review #12 with").unwrap();
    app.press("text:Cancel").unwrap();
    app.wait_for("text:Approve").unwrap();
}

/// Beside a session that asks something, the number keys answer the session. What a step asks was
/// opened by the person, so it goes first; and a session the Stage lies over has no say.
#[test]
fn a_docked_pull_request_leaves_the_number_keys_to_a_session_that_asks_something() {
    use std::rc::Rc;

    use crate::keybindings::{
        CardHandlers, CardPriority, Keybindings, KeybindingsConfig, KeysOf, NavZone, focus_scope,
    };
    use crate::stage::{Presentation, SurfaceContext};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn DockedStepsHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-docked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let kb = Keybindings::in_memory(KeybindingsConfig { arrival_guard_ms: 0, ..KeybindingsConfig::default() });
        provide_context(kb);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let ctx = SurfaceContext {
            stage: desk.stage(),
            presentation: computed(|| Presentation::Docked),
            active: computed(|| true),
            in_switcher: computed(|| false),
            field: crate::ui::LineField::named("stage-test", "Stage test"),
        };
        let pull = PullDetail {
            summary: PullSummary {
                number: 12,
                title: "Hold the tide".into(),
                state: "open".into(),
                head_sha: "b59ac7a1234567".into(),
                mergeable: Mergeability::Mergeable,
                review_decision: icebow_proto::ReviewDecision::ReviewRequired,
                ..PullSummary::default()
            },
            ..PullDetail::default()
        };
        let detail = computed(move || Some(GitHubDetail::Pull(Box::new(pull.clone()))));
        let loading = computed(|| false);
        let answered = signal(0);
        let over = signal(false);
        effect(move || kb.set_keys_of(if over.get() { KeysOf::Stage } else { KeysOf::Sessions }));
        let docked = move || {
            let at = ProjectId("p1".into());
            item_detail_view(host, DetailMode::Stage(desk, ctx), at, GitHubKind::PullRequest, 12, detail, loading)
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let answer: Rc<dyn Fn() -> bool> = Rc::new(move || {
                answered.update(|n| *n += 1);
                true
            });
            let choices = vec![answer.clone(), answer];
            kb.register_card(CardPriority::Request, CardHandlers { choices, ..CardHandlers::default() });
            view()
                .flex_1()
                .child(kb.keyboard_host())
                .child(text(move || format!("answered:{}", answered.get())))
                .child(button(Variant::Default, Size::Sm, "Lie over").on_press(move || over.set(true)))
                .child(focus_scope(NavZone::Stage, || true, false, None, docked))
        })
    }

    let mut config = EngineConfig::new(Root::of::<DockedStepsHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(760.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();
    let asks = "text:Start a session to make these changes";

    app.wait_for("text:Request changes").unwrap();
    app.press_key("2").unwrap();
    app.wait_for("text:answered:1").unwrap();
    assert_eq!(app.screen().count(asks).unwrap(), 0);

    app.press("text:Request changes").unwrap();
    app.wait_for(asks).unwrap();
    app.press("text:Cancel").unwrap();
    app.wait_for("text:Request changes").unwrap();

    app.press("text:Lie over").unwrap();
    app.press_key("2").unwrap();
    app.wait_for(asks).unwrap();
    app.wait_for("text:answered:1").unwrap();
}

/// The GitHub view and the Stage each show one of the same computer: with the view gone, what is told
/// of the docked one is told where it is shown.
#[test]
fn a_docked_pull_request_is_the_one_shown_again_once_the_github_view_closes() {
    use crate::stage::{Presentation, SurfaceContext};
    use icebow_client::ForgeItem;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::Headless;

    #[component]
    fn DockedAgainHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-docked-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        let project = ProjectId("p1".into());
        let pr = GitHubKind::PullRequest;
        let shows = {
            let project = project.clone();
            move |number| {
                let item = ForgeItem { project: project.clone(), kind: pr, number };
                host.github().with_untracked(|g| g.shows(&item))
            }
        };
        let session = Some((host, SessionId("w1".into())));
        desk.stage().open_github_item_in_stage(host, project.clone(), pr, 5, session);
        open.open_item(host, project.clone(), pr, 7);
        assert!(shows(7) && !shows(5));
        open.close();
        assert!(shows(5));

        // The one that reverts it is another matter than what its session was at.
        let ctx = SurfaceContext {
            stage: desk.stage(),
            presentation: computed(|| Presentation::Docked),
            active: computed(|| true),
            in_switcher: computed(|| false),
            field: crate::ui::LineField::named("stage-test", "Stage test"),
        };
        DetailMode::Stage(desk, ctx).go_to(host, project, 6);
        assert!(shows(6));
        let docked = untracked(|| desk.stage().opened_github_item()).expect("still docked");
        assert!(docked.number == 6 && docked.session.is_none());

        // Closing it leaves alone what the view shows of the same computer.
        open.open_item(host, docked.project, pr, 7);
        desk.stage().close_opened_github_item();
        assert!(shows(7));
        nsh_core::element::desktop::window().id("main").open(true).content(|| text("docked-ok"))
    }

    let mut config = EngineConfig::new(Root::of::<DockedAgainHarness>());
    config.environment.os = Os::MacOs;
    let mut app = Headless::start(config).unwrap();
    app.wait_for("text:docked-ok").unwrap();
}

pub(in super::super) fn test_project(id: &str, name: &str, slug: &str) -> Project {
    Project {
        id: ProjectId(id.into()),
        name: name.into(),
        path: format!("/tmp/{name}"),
        repository: true,
        branch: Some("main".into()),
        github: true,
        github_repo: Some(slug.into()),
        forge: Some(icebow_proto::ForgeKind::GitHub),
        forge_host: None,
        forge_repo: Some(slug.into()),
        added_ms: 0,
        logo: None,
        managed: false,
    }
}

fn test_pull(project: &str, repo: &str, number: u64, title: &str, state: &str, updated_ms: u64) -> PullSummary {
    PullSummary {
        number,
        title: title.into(),
        state: state.into(),
        repo: repo.into(),
        author: "tacshi".into(),
        updated_ms,
        project: Some(ProjectId(project.into())),
        ..PullSummary::default()
    }
}

#[test]
fn merged_and_closed_sticks_to_the_bottom_like_settled_until_rows_overflow() {
    use icebow_client::{Link, Update};
    use icebow_proto::GitHubList;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn BottomFoldHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-bottom-fold-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Projects(vec![test_project("p1", "Leaflet", "tacshi/Leaflet")]));
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        open.open_default();
        let make_pull = |number: u64, state: &str, updated_ms: u64| {
            test_pull("p1", "tacshi/Leaflet", number, &format!("PR #{number}"), state, updated_ms)
        };
        host.hear_list_for_test(GitHubList { pulls: vec![make_pull(10, "merged", 100)], ..GitHubList::default() });

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .min_h(px(0.0))
                .child(
                    view()
                        .flex_row()
                        .gap_1()
                        .child(button(Variant::Default, Size::Sm, "One open").test_id("one-open").on_press(move || {
                            host.hear_list_for_test(GitHubList {
                                pulls: vec![make_pull(20, "open", 200), make_pull(10, "merged", 100)],
                                ..GitHubList::default()
                            });
                        }))
                        .child(button(Variant::Default, Size::Sm, "Many open").test_id("many-open").on_press(
                            move || {
                                let pulls = (1..=14)
                                    .map(|n| make_pull(n, "open", n * 100))
                                    .chain(std::iter::once(make_pull(100, "merged", 50)))
                                    .collect();
                                host.hear_list_for_test(GitHubList { pulls, ..GitHubList::default() });
                            },
                        )),
                )
                .child(view().flex_1().min_h(px(0.0)).test_id("list-host").child(list::list_pane(open, false)))
        })
    }

    let mut config = EngineConfig::new(Root::of::<BottomFoldHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(340.0), Points(640.0));
    let mut app = Headless::start(config).unwrap();

    let bounds = |app: &Headless, sel: &str| {
        app.screen().layout(sel).unwrap().unwrap_or_else(|| panic!("{sel} is laid out nowhere")).bounds
    };

    app.wait_for("text:No matching pull requests.").unwrap();
    app.wait_for("label:Merged and closed").unwrap();
    let host_box = bounds(&app, "id:list-host");
    let host_bottom = host_box.origin.y.0 + host_box.size.height.0;
    let empty_box = bounds(&app, "text:No matching pull requests.");
    let toggle_box = bounds(&app, "label:Merged and closed");
    let toggle_bottom = toggle_box.origin.y.0 + toggle_box.size.height.0;
    assert!(
        (host_bottom - toggle_bottom).abs() <= 20.0,
        "collapsed 'Merged and closed' ({toggle_box:?}) should stick near bottom ({host_bottom})"
    );
    assert!(
        toggle_box.origin.y.0 - (empty_box.origin.y.0 + empty_box.size.height.0) > 200.0,
        "empty state ({empty_box:?}) should stay near the top while 'Merged and closed' ({toggle_box:?}) sits at the bottom"
    );

    // With 1 open PR and collapsed fold, the fold still stays anchored to the bottom.
    app.press("id:one-open").unwrap();
    app.wait_for("label:Pull request #20: PR #20").unwrap();
    let open_row = bounds(&app, "label:Pull request #20: PR #20");
    let toggle_with_one = bounds(&app, "label:Merged and closed");
    let toggle_with_one_bottom = toggle_with_one.origin.y.0 + toggle_with_one.size.height.0;
    assert!(
        (host_bottom - toggle_with_one_bottom).abs() <= 20.0,
        "with one open PR, 'Merged and closed' ({toggle_with_one:?}) should still stick to bottom ({host_bottom})"
    );
    assert!(
        toggle_with_one.origin.y.0 > open_row.origin.y.0 + open_row.size.height.0 + 150.0,
        "open PR ({open_row:?}) stays at the top while 'Merged and closed' ({toggle_with_one:?}) sticks to bottom"
    );

    // Expanding with 1 closed PR keeps the fold and its single row at the bottom.
    app.press("label:Merged and closed").unwrap();
    app.wait_for("label:Pull request #10: PR #10, Merged").unwrap();
    let closed_row = bounds(&app, "label:Pull request #10: PR #10, Merged");
    let closed_bottom = closed_row.origin.y.0 + closed_row.size.height.0;
    assert!(
        (host_bottom - closed_bottom).abs() <= 20.0,
        "expanded short closed section ({closed_row:?}) should sit at the bottom ({host_bottom})"
    );

    // With many open PRs overflowing the viewport, 'Merged and closed' flows after the last open PR without overlap.
    app.press("id:many-open").unwrap();
    app.wait_for("label:Pull request #1: PR #1").unwrap();
    let last_open = bounds(&app, "label:Pull request #1: PR #1");
    let toggle_overflow = bounds(&app, "label:Merged and closed");
    assert!(
        toggle_overflow.origin.y.0 >= last_open.origin.y.0 + last_open.size.height.0,
        "overflowing list should place 'Merged and closed' ({toggle_overflow:?}) below the last open PR ({last_open:?})"
    );
}

#[test]
fn github_list_order_stays_steady_after_freshening_and_refreshing() {
    use icebow_client::{ForgeItem, Link, Update};
    use icebow_proto::GitHubList;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn SteadyOrderHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-steady-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Projects(vec![
            test_project("p-ice", "Icebow", "tacshi/Icebow"),
            test_project("p-leaf", "Leaflet", "tacshi/Leaflet"),
        ]));
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        open.open_default();
        open.show_closed(true);

        // Two open PRs (#157 newer, #155 older) plus three merged PRs (#156, #796, #788).
        let initial = vec![
            test_pull("p-leaf", "tacshi/Leaflet", 157, "Open newer", "open", 3_000),
            test_pull("p-leaf", "tacshi/Leaflet", 156, "Bump untie", "merged", 2_000),
            test_pull("p-ice", "tacshi/Icebow", 796, "Polish UI", "merged", 1_000),
            test_pull("p-ice", "tacshi/Icebow", 788, "Shorten AGENTS", "merged", 500),
            test_pull("p-leaf", "tacshi/Leaflet", 155, "Bump golangci", "open", 100),
        ];
        host.hear_list_for_test(GitHubList { pulls: initial, ..GitHubList::default() });

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .min_h(px(0.0))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .gap_1()
                        .child(button(Variant::Default, Size::Sm, "View 155").test_id("view-155").on_press(move || {
                            // Opening #155 sees a newer updated_ms while still open -> must hold its place below #157.
                            let freshened = test_pull("p-leaf", "tacshi/Leaflet", 155, "Bump golangci", "open", 4_000);
                            host.hear_for_test(Update::GitHubDetail(Box::new(GitHubDetail::Pull(Box::new(
                                PullDetail { summary: freshened, ..PullDetail::default() },
                            )))));
                        }))
                        .child(button(Variant::Default, Size::Sm, "Merge 155").test_id("merge-155").on_press(
                            move || {
                                let merged =
                                    test_pull("p-leaf", "tacshi/Leaflet", 155, "Bump golangci", "merged", 5_000);
                                host.hear_for_test(Update::GitHubActed {
                                    on: ForgeItem {
                                        project: ProjectId("p-leaf".into()),
                                        kind: GitHubKind::PullRequest,
                                        number: 155,
                                    },
                                    done: Ok(Some(Box::new(GitHubDetail::Pull(Box::new(PullDetail {
                                        summary: merged,
                                        ..PullDetail::default()
                                    }))))),
                                });
                            },
                        ))
                        .child(button(Variant::Default, Size::Sm, "Lagging list").test_id("lagging-list").on_press(
                            move || {
                                let stale = vec![
                                    test_pull("p-leaf", "tacshi/Leaflet", 157, "Open newer", "open", 3_000),
                                    test_pull("p-leaf", "tacshi/Leaflet", 156, "Bump untie", "merged", 2_000),
                                    test_pull("p-ice", "tacshi/Icebow", 796, "Polish UI", "merged", 1_000),
                                    test_pull("p-ice", "tacshi/Icebow", 788, "Shorten AGENTS", "merged", 500),
                                    test_pull("p-leaf", "tacshi/Leaflet", 155, "Bump golangci", "open", 100),
                                ];
                                host.hear_list_for_test(GitHubList { pulls: stale, ..GitHubList::default() });
                            },
                        ))
                        .child(button(Variant::Default, Size::Sm, "Delete branch 156").test_id("delete-156").on_press(
                            move || {
                                // Deleting #156's branch bumps updated_ms on GitHub, but #156 stays Closed -> holds place.
                                let updated = test_pull("p-leaf", "tacshi/Leaflet", 156, "Bump untie", "merged", 6_000);
                                host.hear_for_test(Update::GitHubActed {
                                    on: ForgeItem {
                                        project: ProjectId("p-leaf".into()),
                                        kind: GitHubKind::PullRequest,
                                        number: 156,
                                    },
                                    done: Ok(Some(Box::new(GitHubDetail::Pull(Box::new(PullDetail {
                                        summary: updated,
                                        ..PullDetail::default()
                                    }))))),
                                });
                            },
                        ))
                        .child(button(Variant::Default, Size::Sm, "Fresh list").test_id("fresh-list").on_press(
                            move || {
                                let fresh = vec![
                                    test_pull("p-leaf", "tacshi/Leaflet", 156, "Bump untie", "merged", 6_000),
                                    test_pull("p-leaf", "tacshi/Leaflet", 155, "Bump golangci", "merged", 5_000),
                                    test_pull("p-leaf", "tacshi/Leaflet", 157, "Open newer", "open", 3_000),
                                    test_pull("p-ice", "tacshi/Icebow", 796, "Polish UI", "merged", 1_000),
                                    test_pull("p-ice", "tacshi/Icebow", 788, "Shorten AGENTS", "merged", 500),
                                ];
                                host.hear_list_for_test(GitHubList { pulls: fresh, ..GitHubList::default() });
                            },
                        )),
                )
                .child(list::list_pane(open, false))
        })
    }

    let mut config = EngineConfig::new(Root::of::<SteadyOrderHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(360.0), Points(640.0));
    let mut app = Headless::start(config).unwrap();

    let y_of = |app: &Headless, sel: &str| {
        app.screen().layout(sel).unwrap().unwrap_or_else(|| panic!("{sel} is laid out nowhere")).bounds.origin.y.0
    };
    let assert_closed_order = |app: &Headless, stage: &str| {
        let y155 = y_of(app, "label:Pull request #155: Bump golangci, Merged");
        let y156 = y_of(app, "label:Pull request #156: Bump untie, Merged");
        let y796 = y_of(app, "label:Pull request #796: Polish UI, Merged");
        let y788 = y_of(app, "label:Pull request #788: Shorten AGENTS, Merged");
        assert!(
            y155 < y156 && y156 < y796 && y796 < y788,
            "{stage}: expected steady order #155 < #156 < #796 < #788, got y=({y155}, {y156}, {y796}, {y788})"
        );
    };

    // Opening #155 with a newer updated_ms while still in Ready does NOT jump it above #157.
    app.wait_for("label:Pull request #155: Bump golangci").unwrap();
    let y157_before = y_of(&app, "label:Pull request #157: Open newer");
    let y155_before = y_of(&app, "label:Pull request #155: Bump golangci");
    assert!(y157_before < y155_before);
    app.press("id:view-155").unwrap();
    assert!(
        y_of(&app, "label:Pull request #157: Open newer") < y_of(&app, "label:Pull request #155: Bump golangci"),
        "detail refresh within Ready must hold #155 below #157"
    );

    // Merging #155 changes its group (Ready -> Closed), placing it at the top of Merged and closed.
    app.press("id:merge-155").unwrap();
    app.wait_for("label:Pull request #155: Bump golangci, Merged").unwrap();
    assert_closed_order(&app, "immediately after merge moves #155 to Closed");

    // A lagging list response cannot regress #155's merged state or order.
    app.press("id:lagging-list").unwrap();
    app.wait_for("label:Pull request #155: Bump golangci, Merged").unwrap();
    assert_closed_order(&app, "after lagging list response");

    // Deleting a branch on already-closed #156 bumps updated_ms without changing group -> holds its place below #155.
    app.press("id:delete-156").unwrap();
    assert_closed_order(&app, "after deleting branch on #156 within Closed");

    // Only once a fresh list arrives does #156 move to the top by its new list-time timestamp.
    app.press("id:fresh-list").unwrap();
    let y156 = y_of(&app, "label:Pull request #156: Bump untie, Merged");
    let y155 = y_of(&app, "label:Pull request #155: Bump golangci, Merged");
    assert!(y156 < y155, "fresh list should place #156 above #155, got y=({y156}, {y155})");
}

#[test]
fn merge_method_dropdown_keeps_actions_on_one_line_and_switches_method() {
    use crate::keybindings::{BadgeMode, Keybindings, KeybindingsConfig};
    use icebow_client::Update;
    use icebow_proto::{ForgeCapabilities, MergeMethod};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn MergeDropdownHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-merge-dropdown-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let kb = Keybindings::in_memory(KeybindingsConfig {
            arrival_guard_ms: 0,
            badge_mode: BadgeMode::Always,
            ..KeybindingsConfig::default()
        });
        provide_context(kb);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        host.hear_for_test(Update::SupportsAutoMerge(true));
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            id: SessionId("s1".into()),
            ..pulls_tests::session()
        }]));
        let pull = PullDetail {
            summary: PullSummary {
                number: 785,
                title: "Shorten auto-merge PR labels".into(),
                state: "open".into(),
                repo: "tacshi/Icebow".into(),
                head_branch: "short".into(),
                base_branch: "main".into(),
                head_sha: "d4eeb8c1234567".into(),
                mergeable: Mergeability::Mergeable,
                linked_sessions: vec![SessionId("s1".into())],
                ..PullSummary::default()
            },
            checks: vec![CheckItem { name: "CI".into(), status: "in_progress".into(), ..Default::default() }],
            allowed_merge_methods: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
            capabilities: ForgeCapabilities::github(),
            ..PullDetail::default()
        };
        let detail = computed(move || Some(GitHubDetail::Pull(Box::new(pull.clone()))));
        let loading = computed(|| false);
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().child(kb.keyboard_host()).child(item_detail_view(
                host,
                DetailMode::Browser(open),
                ProjectId("p1".into()),
                GitHubKind::PullRequest,
                785,
                detail,
                loading,
            ))
        })
    }

    let bounds = |app: &Headless, sel: &str| {
        app.screen().layout(sel).unwrap().unwrap_or_else(|| panic!("{sel} is laid out nowhere")).bounds
    };

    for (name, os, width) in [
        ("desktop", Os::MacOs, 720.0),
        ("stage", Os::MacOs, 460.0),
        ("tablet", Os::Ios, 500.0),
        ("phone", Os::Ios, 390.0),
        ("compact-phone", Os::Ios, 375.0),
    ] {
        let mut config = EngineConfig::new(Root::of::<MergeDropdownHarness>());
        config.environment.os = os;
        config.viewport = ViewportSize::new(Points(width), Points(680.0));
        let mut app = Headless::start(config).unwrap();

        let mid = |b: nsh_core::Bounds<Points>| b.origin.y.0 + b.size.height.0 / 2.0;
        let above_the_end = |app: &Headless, sel: &str| {
            let foot = bounds(app, "id:gh-detail-foot");
            foot.origin.y.0 + foot.size.height.0 - mid(bounds(app, sel))
        };

        app.wait_for("text:Auto-merge").unwrap();
        app.wait_for("id:gh-more").unwrap();
        let step = above_the_end(&app, "text:Auto-merge");
        // With their keys beside them, the steps take two lines where there is little room.
        let on_one_line = (step - above_the_end(&app, "id:gh-more")).abs() < 2.0;
        assert!(on_one_line || !matches!(name, "desktop" | "tablet"), "{name} ({width}pt): the steps wrapped");
        app.press("text:Auto-merge").unwrap();
        app.wait_for("id:gh-foot-panel >> text:Auto-merge").unwrap();
        app.wait_for("label:Merge method: Squash").unwrap();

        let submit = bounds(&app, "id:gh-foot-panel >> text:Auto-merge");
        let confirm = above_the_end(&app, "id:gh-foot-panel >> text:Auto-merge");
        assert!(
            !on_one_line || (step - confirm).abs() < 1.0,
            "{name} ({width}pt): the buttons move as the question opens over them: {step} then {confirm} above the end"
        );
        let cancel = bounds(&app, "text:Cancel");
        let method = bounds(&app, "label:Merge method: Squash");
        assert!(
            (mid(submit) - mid(cancel)).abs() < 2.0 && (mid(submit) - mid(method)).abs() < 2.0,
            "{name} ({width}pt): merge actions wrapped instead of sitting on one line: submit={submit:?}, cancel={cancel:?}, method={method:?}"
        );
        assert!(
            method.origin.x.0 > cancel.origin.x.0,
            "{name}: method dropdown should sit after Cancel: cancel={cancel:?}, method={method:?}"
        );

        if name == "desktop" {
            let before = bounds(&app, "id:gh-detail-foot").size.height.0;
            app.type_text("label:Commit title", " (custom)").unwrap();

            app.press("id:gh-detail-foot >> label:Merge method: Squash").unwrap();
            app.wait_for("label:Merge method: Merge").unwrap();
            app.press("label:Merge method: Merge").unwrap();
            app.wait_for("text:Merge into main").unwrap();
            app.wait_for_gone("label:Merge method: Rebase", std::time::Duration::from_secs(2)).unwrap();
            app.wait_for("id:gh-detail-foot >> label:Merge method: Merge").unwrap();
            assert_eq!(bounds(&app, "id:gh-detail-foot").size.height.0, before);

            // Rebase disables Commit title in place without changing footer height.
            app.press("id:gh-detail-foot >> label:Merge method: Merge").unwrap();
            app.wait_for("label:Merge method: Rebase").unwrap();
            app.press("label:Merge method: Rebase").unwrap();
            app.wait_for("text:Rebase onto main").unwrap();
            app.wait_for_gone("label:Merge method: Merge", std::time::Duration::from_secs(2)).unwrap();
            assert_eq!(
                bounds(&app, "id:gh-detail-foot").size.height.0,
                before,
                "switching to Rebase must not jump footer height"
            );
            assert!(
                app.screen().accessibility_state("label:Commit title").unwrap().disabled,
                "Commit title must be disabled while Rebase is chosen"
            );

            // Switching back to Squash re-enables Commit title and restores the edited title.
            app.press("id:gh-detail-foot >> label:Merge method: Rebase").unwrap();
            app.wait_for("label:Merge method: Squash").unwrap();
            app.press("label:Merge method: Squash").unwrap();
            app.wait_for("text:Squash into main").unwrap();
            app.wait_for("text:/\\(custom\\)/").unwrap();
            assert_eq!(bounds(&app, "id:gh-detail-foot").size.height.0, before);
            assert!(!app.screen().accessibility_state("label:Commit title").unwrap().disabled);
        }
    }
}

#[test]
fn open_dropdown_in_github_foot_panel_blocks_panel_shortcuts() {
    use crate::keybindings::{BadgeMode, Keybindings, KeybindingsConfig, NavZone, focus_scope};
    use icebow_client::Update;
    use icebow_proto::{AgentOffer, AgentOption, ForgeCapabilities, HostSettings, MergeMethod, OptionChoice};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn OpenDropdownKeysHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-dropdown-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let kb = Keybindings::in_memory(KeybindingsConfig {
            arrival_guard_ms: 0,
            badge_mode: BadgeMode::Always,
            ..KeybindingsConfig::default()
        });
        provide_context(kb);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        host.hear_for_test(Update::SupportsAutoMerge(true));
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            id: SessionId("s1".into()),
            ..pulls_tests::session()
        }]));
        let agent = |name: &str| AgentOffer {
            id: name.to_lowercase(),
            name: name.into(),
            found: true,
            options: vec![AgentOption {
                id: format!("{name}-model"),
                category: "model".into(),
                choices: vec![OptionChoice { value: "m1".into(), name: "Model 1".into(), ..Default::default() }],
                ..Default::default()
            }],
            ..Default::default()
        };
        host.hear_for_test(Update::Settings(Box::new(HostSettings {
            agents: vec![agent("First"), agent("Second")],
            ..Default::default()
        })));
        let pull = PullDetail {
            summary: PullSummary {
                number: 785,
                title: "Shorten auto-merge PR labels".into(),
                state: "open".into(),
                repo: "tacshi/Icebow".into(),
                head_branch: "short".into(),
                base_branch: "main".into(),
                head_sha: "d4eeb8c1234567".into(),
                mergeable: Mergeability::Mergeable,
                linked_sessions: vec![SessionId("s1".into())],
                ..PullSummary::default()
            },
            checks: vec![CheckItem { name: "CI".into(), status: "in_progress".into(), ..Default::default() }],
            allowed_merge_methods: vec![MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase],
            capabilities: ForgeCapabilities::github(),
            ..PullDetail::default()
        };
        let detail = computed(move || Some(GitHubDetail::Pull(Box::new(pull.clone()))));
        let loading = computed(|| false);
        // Wrap in an outer trapping scope just like the desktop GitHub browser overlay.
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view().flex_1().child(kb.keyboard_host()).child(focus_scope(
                NavZone::Session,
                || true,
                true,
                None,
                move || {
                    item_detail_view(
                        host,
                        DetailMode::Browser(open),
                        ProjectId("p1".into()),
                        GitHubKind::PullRequest,
                        785,
                        detail,
                        loading,
                    )
                },
            ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<OpenDropdownKeysHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(720.0), Points(680.0));
    let mut app = Headless::start(config).unwrap();
    let gone = std::time::Duration::from_secs(2);

    // Merge panel (not editing): opening the merge-method dropdown suppresses alt+enter, y,
    // alt+backspace, and n behind it and hides the panel's shortcut badges while open.
    app.wait_for("text:Auto-merge").unwrap();
    app.press("text:Auto-merge").unwrap();
    app.wait_for("id:gh-foot-panel >> text:Auto-merge").unwrap();
    app.wait_for("text:\u{2325}\u{21a9}").unwrap();

    app.press("id:gh-detail-foot >> label:Merge method: Squash").unwrap();
    app.wait_for("label:Merge method: Rebase").unwrap();
    app.wait_for_gone("text:\u{2325}\u{21a9}", gone).unwrap();

    app.press_key("alt+enter").unwrap();
    app.press_key("y").unwrap();
    app.press_key("alt+backspace").unwrap();
    app.press_key("n").unwrap();
    assert_eq!(app.screen().count("id:gh-foot-panel >> text:Auto-merge").unwrap(), 1);
    assert_eq!(app.screen().count("label:Merge method: Rebase").unwrap(), 1);

    // Escape closes only the dropdown and restores the panel's shortcuts.
    app.press_key("escape").unwrap();
    app.wait_for_gone("label:Merge method: Rebase", gone).unwrap();
    app.wait_for("id:gh-foot-panel >> text:Auto-merge").unwrap();
    app.wait_for("text:\u{2325}\u{21a9}").unwrap();
    app.press_key("n").unwrap();
    app.wait_for_gone("id:gh-foot-panel", gone).unwrap();
    app.wait_for("text:Auto-merge").unwrap();

    // Merge panel (edited commit title): alt+enter / alt+backspace stay blocked behind the open
    // dropdown and closing the dropdown keeps the edited commit title intact.
    app.press("text:Auto-merge").unwrap();
    app.wait_for("id:gh-foot-panel >> text:Auto-merge").unwrap();
    app.type_text("label:Commit title", " (edited)").unwrap();
    app.press("id:gh-detail-foot >> label:Merge method: Squash").unwrap();
    app.wait_for("label:Merge method: Rebase").unwrap();

    app.press_key("alt+enter").unwrap();
    app.press_key("alt+backspace").unwrap();
    assert_eq!(app.screen().count("id:gh-foot-panel >> text:Auto-merge").unwrap(), 1);
    assert_eq!(app.screen().count("label:Merge method: Rebase").unwrap(), 1);

    app.press_key("escape").unwrap();
    app.wait_for_gone("label:Merge method: Rebase", gone).unwrap();
    app.wait_for("text:/\\(edited\\)/").unwrap();
    app.press_key("alt+backspace").unwrap();
    app.wait_for_gone("id:gh-foot-panel", gone).unwrap();
    app.wait_for("text:Auto-merge").unwrap();

    // Agent review picker: opening Provider dropdown likewise suppresses panel shortcuts behind it.
    app.press("text:Agent review").unwrap();
    app.wait_for("text:Start review").unwrap();
    app.press("id:gh-detail-foot >> label:Provider: Provider").unwrap();
    app.wait_for("label:Provider: First").unwrap();

    app.press_key("n").unwrap();
    app.press_key("alt+backspace").unwrap();
    assert_eq!(app.screen().count("text:Start review").unwrap(), 1);
    assert_eq!(app.screen().count("label:Provider: First").unwrap(), 1);

    app.press_key("escape").unwrap();
    app.wait_for_gone("label:Provider: First", gone).unwrap();
    app.wait_for("text:Start review").unwrap();
    app.press_key("n").unwrap();
    app.wait_for_gone("id:gh-foot-panel", gone).unwrap();
    app.wait_for("text:Agent review").unwrap();
}

#[test]
fn one_authors_pull_requests_show_at_once_and_the_others_can_still_be_chosen() {
    use icebow_client::{Link, Update};
    use icebow_proto::{ForgeAuthor, ForgeCliStatus, GitHubList};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn AuthorHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-author-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        host.hear_for_test(Update::Link(Link::Connected));
        host.hear_for_test(Update::Projects(vec![test_project("p1", "nsh", "ada/nsh")]));
        host.set_forge_clis(vec![ForgeCliStatus {
            kind: icebow_proto::ForgeKind::GitHub,
            host: "github.com".into(),
            cli: "gh".into(),
            installed: true,
            authenticated: true,
            signed_out: false,
            account: "tacshi".into(),
        }]);
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        open.open_default();
        let list = move |author: Option<ForgeAuthor>, pulls: &[(u64, &str)]| {
            let pull = |(number, by): &(u64, &str)| PullSummary {
                author: (*by).into(),
                ..test_pull("p1", "ada/nsh", *number, "Fix", "open", *number)
            };
            let pulls = pulls.iter().map(pull).collect();
            host.hear_list_for_test(GitHubList { pulls, author, ..GitHubList::default() });
        };
        let all = [(4, "songkeys"), (3, "madcodelife"), (2, "Tacshi"), (1, "songkeys")];
        list(None, &all);

        let asked = signal(String::new());
        let answer = move || {
            let author = untracked(|| open.author());
            match &author {
                None => list(author, &all),
                Some(ForgeAuthor::Me) => list(author, &[(2, "Tacshi"), (90, "Tacshi")]),
                Some(ForgeAuthor::Login(_)) => {
                    list(author, &[(4, "songkeys"), (1, "songkeys"), (80, "songkeys"), (70, "app/")]);
                }
            }
        };
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            let answers = button(Variant::Default, Size::Sm, "Answer").test_id("answer").on_press(answer);
            let issues = button(Variant::Default, Size::Sm, "Issues").test_id("to-issues");
            let issues = issues.on_press(move || {
                crate::host::take_asked();
                open.set_kind(GitHubKind::Issue);
                let whose = crate::host::take_asked().into_iter().filter_map(|call| match call {
                    icebow_proto::Call::GitHubList { kind: GitHubKind::Issue, author, .. } => Some(author),
                    _ => None,
                });
                asked.set(format!("{:?}", whose.collect::<Vec<_>>()));
            });
            view()
                .flex_1()
                .min_h(px(0.0))
                .child(
                    view().flex_row().child(answers).child(issues).child(text(move || SharedString::from(asked.get()))),
                )
                .child(view().flex_1().min_h(px(0.0)).child(list::list_pane(open, false)))
        })
    }

    let mut config = EngineConfig::new(Root::of::<AuthorHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(340.0), Points(640.0));
    let mut app = Headless::start(config).unwrap();
    let row = |number: u64| format!("label:Pull request #{number}: Fix");
    let shown = |app: &Headless, numbers: &[u64]| {
        let there = |number: &u64| app.screen().count(&row(*number)).unwrap() == 1;
        [1, 2, 3, 4, 70, 80, 90].iter().filter(|number| there(number)).eq(numbers)
    };

    let gone = |app: &mut Headless, selector: &str| {
        app.wait_for_gone(selector, std::time::Duration::from_secs(5)).unwrap();
    };
    // The trigger is called what is chosen, so only @madcodelife, never chosen, tells of an open menu.
    let open_menu = |app: &mut Headless, chosen: &str| {
        app.press(&format!("label:Author: {chosen}")).unwrap();
        app.wait_for("label:Author: @madcodelife").unwrap();
    };
    let choose = |app: &mut Headless, next: &str| {
        app.press(&format!("label:Author: {next}")).unwrap();
        gone(app, "label:Author: @madcodelife");
    };

    app.wait_for(&row(4)).unwrap();
    assert!(shown(&app, &[1, 2, 3, 4]));
    open_menu(&mut app, "All authors");
    assert_eq!(app.screen().count("label:Author: Me").unwrap(), 1);
    assert_eq!(app.screen().count("label:Author: @songkeys").unwrap(), 1, "each is there once");
    assert_eq!(app.screen().count("label:Author: @Tacshi").unwrap(), 0, "one is not among the others oneself");

    // Of the list that is here, theirs show before the code host answers.
    choose(&mut app, "@songkeys");
    gone(&mut app, &row(3));
    assert!(shown(&app, &[1, 4]));
    app.press("id:answer").unwrap();
    app.wait_for(&row(80)).unwrap();
    assert!(shown(&app, &[1, 4, 70, 80]), "what the code host says is theirs is, whatever it calls them there");

    // Only theirs are listed now, and everyone else can still be chosen.
    open_menu(&mut app, "@songkeys");
    assert_eq!(app.screen().count("label:Author: @app/").unwrap(), 0, "no name to ask for");
    choose(&mut app, "Me");
    gone(&mut app, &row(80));
    app.press("id:answer").unwrap();
    app.wait_for(&row(90)).unwrap();
    assert!(shown(&app, &[2, 90]));

    open_menu(&mut app, "Me");
    choose(&mut app, "All authors");
    gone(&mut app, &row(90));
    app.press("id:answer").unwrap();
    app.wait_for(&row(3)).unwrap();
    assert!(shown(&app, &[1, 2, 3, 4]));

    // A host too old to know of authors goes on listing everyone's, of which one's own are told.
    open_menu(&mut app, "All authors");
    choose(&mut app, "Me");
    gone(&mut app, &row(3));
    assert!(shown(&app, &[2]));

    // Whom else to choose from among the issues is asked for beside one's own.
    app.press("id:to-issues").unwrap();
    app.wait_for("text:/^.None, Some.Me..$/").unwrap();
}
