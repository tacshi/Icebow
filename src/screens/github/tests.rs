use std::collections::BTreeMap;

use icebow_proto::{
    CheckItem, Ci, CiState, GitHubDetail, GitHubKind, GitHubLink, IssueDetail, IssueSummary, Mergeability, PrOffer,
    PrWatchState, Project, ProjectId, PullDetail, PullRequest, PullSummary, SessionId, SessionState, SessionSummary,
};
use nsh_core::prelude::*;

use crate::ui::{GitHubTone, Icon, Size, Variant, button};

use super::{
    detail::{check_presentation, item_detail_view},
    markdown::{
        display_body, is_safe_markdown_link_url, issue_brainstorm_prompt, issue_work_prompt, pr_conflict_prompt,
        pr_review_prompt, sanitize_github_markdown,
    },
    state::{
        DetailMode, Open, check_sort_rank, link_remotes, parse_github_repo_slug, pr_live_signal, pull_needs_auto_poll,
        resolve_link_project, resolve_project,
    },
};

#[test]
fn action_intent_prompts_carry_context_and_expected_head_sha_guard() {
    let issue = IssueDetail {
        summary: IssueSummary {
            number: 18,
            title: "Support dark theme".into(),
            url: "https://github.com/ada/icebow/issues/18".into(),
            ..IssueSummary::default()
        },
        body: "Add dark tokens.".into(),
        ..IssueDetail::default()
    };
    let work = issue_work_prompt(&issue);
    assert!(work.contains("#18: Support dark theme") && work.contains("Add dark tokens."));
    let plan = issue_brainstorm_prompt(&issue);
    assert!(plan.contains("Do not edit files yet"));

    let pr = PullDetail {
        summary: PullSummary {
            number: 42,
            title: "Add GitHub browser".into(),
            url: "https://github.com/ada/icebow/pull/42".into(),
            head_branch: "gh-ui".into(),
            base_branch: "main".into(),
            head_sha: "abc123456789".into(),
            ..PullSummary::default()
        },
        body: "Implements PR browsing.".into(),
        ..PullDetail::default()
    };
    let review = pr_review_prompt(&pr);
    assert!(review.contains("request_github_approval") && review.contains("abc123456789"));
    let conflict = pr_conflict_prompt(&pr);
    assert!(conflict.contains("origin/main") && conflict.contains("do not rebase"));
}

#[test]
fn parses_github_pr_and_issue_urls() {
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Icebow/pull/44").as_deref(), Some("ada/Icebow"));
    assert_eq!(
        parse_github_repo_slug("https://www.GitHub.com/ada/Icebow/pull/44/#issuecomment-99").as_deref(),
        Some("ada/Icebow")
    );
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Icebow/issues/18?w=1").as_deref(), Some("ada/Icebow"));
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Icebow/pull/44/files"), None);
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Icebow/pull/0"), None);
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Icebow/issues/new"), None);
    assert_eq!(parse_github_repo_slug("https://example.com/ada/Icebow/pull/44"), None);
}

#[test]
fn resolves_project_for_github_url_and_ignores_foreign_repos() {
    let project = |id: &str, slug: &str| Project {
        id: ProjectId(id.into()),
        name: "checkout".into(),
        path: format!("/tmp/{id}"),
        repository: true,
        branch: None,
        github: true,
        github_repo: Some(slug.into()),
        forge: Some(icebow_proto::ForgeKind::GitHub),
        forge_host: None,
        forge_repo: Some(slug.into()),
        added_ms: 0,
        logo: None,
        managed: false,
    };
    let projects = [project("p1", "ada/icebow"), project("p2", "studio/icebow")];
    assert_eq!(resolve_project(&projects, "Studio/Icebow"), Some(ProjectId("p2".into())));
    assert_eq!(resolve_project(&projects, "other/icebow"), None);
}

#[test]
fn resolves_link_project_across_renamed_repos_missing_slugs_and_session_fallback() {
    let project = |id: &str, name: &str, slug: Option<&str>| Project {
        id: ProjectId(id.into()),
        name: name.into(),
        path: format!("/tmp/{id}"),
        repository: true,
        branch: None,
        github: true,
        github_repo: slug.map(str::to_owned),
        forge: Some(icebow_proto::ForgeKind::GitHub),
        forge_host: None,
        forge_repo: slug.map(str::to_owned),
        added_ms: 0,
        logo: None,
        managed: false,
    };
    let link = |url: &str, repo: &str| GitHubLink {
        kind: GitHubKind::PullRequest,
        number: 205,
        title: String::new(),
        url: url.into(),
        state: "open".into(),
        repo: repo.into(),
        head_sha: None,
        draft: false,
        ..GitHubLink::default()
    };

    // Repo renamed on GitHub (URL has new slug, local remote & link.repo still have old slug).
    let renamed = [project("p1", "Icebow", Some("tacshi/OldName"))];
    assert_eq!(
        resolve_link_project(
            &renamed,
            &link("https://github.com/tacshi/Icebow/pull/205", "tacshi/OldName"),
            &["Icebow".into()],
        ),
        Some(ProjectId("p1".into()))
    );

    // Pre-rename link opened after local remote was updated to the new slug: falls back to session project.
    let updated = [project("p1", "Icebow", Some("tacshi/Icebow")), project("p2", "nsh", Some("other/nsh"))];
    assert_eq!(
        resolve_link_project(
            &updated,
            &link("https://github.com/tacshi/OldName/pull/203", "tacshi/OldName"),
            &["Icebow".into()],
        ),
        Some(ProjectId("p1".into()))
    );

    // Project has github=true but github_repo not yet populated (or older daemon), and link has empty repo.
    let uncached = [project("p1", "Icebow", None)];
    assert_eq!(
        resolve_link_project(&uncached, &link("https://github.com/tacshi/Icebow/pull/205", ""), &["Icebow".into()]),
        Some(ProjectId("p1".into()))
    );

    // Two checkouts of the same repo: prefers the checkout belonging to the session.
    let duplicate = [project("p1", "Icebow", Some("tacshi/Icebow")), project("p2", "Icebow-2", Some("tacshi/Icebow"))];
    assert_eq!(
        resolve_link_project(
            &duplicate,
            &link("https://github.com/tacshi/Icebow/pull/205", "tacshi/Icebow"),
            &["Icebow-2".into()],
        ),
        Some(ProjectId("p2".into()))
    );

    // Multi-project session tie-breaks by repo name or unique matching owner.
    let multi = [project("p1", "Icebow", Some("tacshi/OldName")), project("p2", "nsh", Some("other/nsh"))];
    assert_eq!(
        resolve_link_project(
            &multi,
            &link("https://github.com/tacshi/Icebow/pull/205", ""),
            &["Icebow".into(), "nsh".into()],
        ),
        Some(ProjectId("p1".into()))
    );

    // Foreign repo with no session projects falls back to None (opens externally).
    assert_eq!(
        resolve_link_project(&updated, &link("https://github.com/other/foreign/pull/99", "other/foreign"), &[]),
        None
    );

    // Multi-folder session where one folder is non-git (e.g. `115` containing nested `115Lab`) and
    // another is a git repo (`Portkey`): a PR for `115Lab` must NOT falsely resolve to `Portkey`.
    let non_git = Project {
        id: ProjectId("p_ws".into()),
        name: "115".into(),
        path: "/work/115".into(),
        repository: false,
        github: false,
        github_repo: None,
        forge: None,
        forge_host: None,
        forge_repo: None,
        branch: None,
        added_ms: 0,
        logo: None,
        managed: false,
    };
    let portkey = project("p_pk", "Portkey", Some("tacshi/Portkey"));
    assert_eq!(
        resolve_link_project(
            &[non_git.clone(), portkey.clone()],
            &link("https://github.com/tacshi/115Lab/pull/150", "tacshi/115Lab"),
            &["115".into(), "Portkey".into()],
        ),
        None
    );
    // If `115Lab` is registered elsewhere on the host, it still resolves directly by slug.
    let lab = project("p_lab", "115Lab", Some("tacshi/115Lab"));
    assert_eq!(
        resolve_link_project(
            &[non_git, portkey, lab],
            &link("https://github.com/tacshi/115Lab/pull/150", "tacshi/115Lab"),
            &["115".into(), "Portkey".into()],
        ),
        Some(ProjectId("p_lab".into()))
    );
}

#[test]
fn a_link_names_its_repository_the_same_way_on_every_computer() {
    let link = |forge, url: &str, repo: &str| GitHubLink {
        forge,
        url: url.into(),
        repo: repo.into(),
        ..GitHubLink::default()
    };
    let github = icebow_proto::ForgeKind::GitHub;
    assert_eq!(
        link_remotes(&link(github, "https://github.com/tacshi/Icebow/pull/205", "tacshi/OldName")),
        ["github.com/tacshi/icebow", "github.com/tacshi/oldname"]
    );
    assert_eq!(
        link_remotes(&link(icebow_proto::ForgeKind::Gitea, "https://git.a.internal/infra/ops/pulls/3", "infra/ops")),
        ["git.a.internal/infra/ops"]
    );
    assert!(link_remotes(&link(github, "", "")).is_empty());
}

#[test]
fn display_body_preserves_long_markdown_and_failing_checks_come_first() {
    let long = "x".repeat(4000);
    assert_eq!(display_body(&long).len(), 4000);
    assert_eq!(display_body("   "), "(No description provided.)");

    let pass = CheckItem { name: "build".into(), conclusion: "success".into(), ..CheckItem::default() };
    let run = CheckItem { name: "lint".into(), status: "in_progress".into(), ..CheckItem::default() };
    let fail = CheckItem { name: "test".into(), conclusion: "failure".into(), ..CheckItem::default() };

    assert!(check_sort_rank(&fail) < check_sort_rank(&run));
    assert!(check_sort_rank(&run) < check_sort_rank(&pass));
}

#[test]
fn offer_banner_updates_in_place_without_remounting_on_changing_pr_offers() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn OfferBannerStabilityHarness() -> impl IntoElement {
        let sig = signal(Some((
            144_u64,
            PrOffer::FixCi {
                failed: vec!["Windows".into()],
                url: "https://github.com/tacshi/Icebow/actions/runs/1".into(),
            },
        )));
        let log = signal(String::new());
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .p_4()
                .gap_3()
                .child(button(Variant::Default, Size::Sm, "Add failure").test_id("add-failure").on_press(move || {
                    sig.set(Some((
                        144_u64,
                        PrOffer::FixCi {
                            failed: vec!["Windows".into(), "Linux".into()],
                            url: "https://github.com/tacshi/Icebow/actions/runs/1".into(),
                        },
                    )));
                }))
                .child(button(Variant::Default, Size::Sm, "Switch offer").test_id("switch-offer").on_press(move || {
                    sig.set(Some((
                        144_u64,
                        PrOffer::AddressComments { count: 2, preview: "Check Windows path".into() },
                    )));
                }))
                .child(text(move || log.get()))
                .child(super::offer::offer_banner_for(
                    move || sig.get(),
                    move |offer| {
                        let tag = match offer {
                            PrOffer::FixCi { failed, .. } => format!("fix-ci:{};", failed.len()),
                            PrOffer::AddressComments { count, .. } => format!("comments:{count};"),
                            _ => "other;".to_owned(),
                        };
                        log.update(|s| s.push_str(&tag));
                    },
                    move || {
                        log.update(|s| s.push_str("dismissed;"));
                        sig.set(None);
                    },
                ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<OfferBannerStabilityHarness>());
    config.environment.os = Os::Windows;
    config.viewport = ViewportSize::new(Points(640.0), Points(400.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:pr-watch-offer").unwrap();
    let card_id = app.screen().id("id:pr-watch-offer").unwrap();

    // Updating failed checks keeps the exact same offer_card node (no remount/flash) and updates the handler.
    app.press("id:add-failure").unwrap();
    app.wait_for("text:Windows, Linux").unwrap();
    assert_eq!(
        app.screen().id("id:pr-watch-offer").unwrap(),
        card_id,
        "offer card must not remount when failed checks update"
    );
    app.press("text:Fix CI").unwrap();
    app.wait_for("text:fix-ci:2;").unwrap();

    // Switching to another offer variant also updates title, button label, and action in place.
    app.press("id:switch-offer").unwrap();
    app.wait_for("text:2 new review comments on PR #144").unwrap();
    assert_eq!(
        app.screen().id("id:pr-watch-offer").unwrap(),
        card_id,
        "offer card must not remount when switching offers in place"
    );
    app.press("text:Address comments").unwrap();
    app.wait_for("text:fix-ci:2;comments:2;").unwrap();

    // Dismissing hides the offer card cleanly.
    app.press("label:Ignore").unwrap();
    app.wait_for("text:fix-ci:2;comments:2;dismissed;").unwrap();
    app.wait_for_gone("id:pr-watch-offer", std::time::Duration::from_secs(2)).unwrap();
}

#[test]
fn sanitizes_untrusted_github_markdown_images_and_validates_link_schemes() {
    assert!(crate::ui::is_safe_http_url("https://github.com/ada/icebow/pull/1"));
    assert!(crate::ui::is_safe_http_url("http://example.com/a"));
    assert!(!crate::ui::is_safe_http_url("file:///etc/passwd"));
    assert!(!crate::ui::is_safe_http_url("javascript:alert(1)"));
    assert!(!crate::ui::is_safe_http_url("ssh://git@github.com"));
    assert!(!crate::ui::is_safe_http_url("https://"));

    assert!(is_safe_markdown_link_url("https://github.com/ada/icebow"));
    assert!(is_safe_markdown_link_url("mailto:sec@example.com"));
    assert!(!is_safe_markdown_link_url("file:///System/Applications/Calculator.app"));
    assert!(!is_safe_markdown_link_url("ms-msdt:/id PCWDiagnostic"));

    let raw = "Remote ok: ![Shot](https://user-images.githubusercontent.com/1/ok.png)\n\
               Local abs: ![Leak](/Users/victim/Desktop/secret.png)\n\
               Local file: ![File](file:///Users/victim/.ssh/id_ed25519)\n\
               Raw img: <img src=\"/tmp/private.png\" alt=\"x\"> and <img src=\"https://img.shields.io/badge/ok-green\">\n\
               Code span: `![Keep](/Users/victim/example.png)`\n\
               ```\n![InFence](/Users/victim/fenced.png)\n```\n\
               [badref]: /Users/victim/ref.png";
    let clean = sanitize_github_markdown(raw, &BTreeMap::new());
    assert!(clean.contains("![Shot](https://user-images.githubusercontent.com/1/ok.png)"));
    assert!(clean.contains("<img src=\"https://img.shields.io/badge/ok-green\">"));
    assert!(clean.contains("[Image: Leak]"));
    assert!(clean.contains("[Image: File]"));
    assert!(!clean.contains("(/Users/victim/Desktop/secret.png)"));
    assert!(!clean.contains("file:///Users/victim"));
    assert!(!clean.contains("<img src=\"/tmp/private.png\""));
    assert!(clean.contains("`![Keep](/Users/victim/example.png)`"));
    assert!(clean.contains("![InFence](/Users/victim/fenced.png)"));
    assert!(clean.contains("\\[badref]: /Users/victim/ref.png"));

    // `<img ...>` without `src` must terminate cleanly rather than looping on `>`.
    assert_eq!(sanitize_github_markdown("<img alt=\"preview\"> <img alt>", &BTreeMap::new()), "[Image] [Image]");
}

#[test]
fn pictures_the_host_serves_load_from_it_and_nothing_else_in_the_words_changes() {
    let plate = "https://github.com/ada/icebow/blob/main/plate.png?raw=true";
    let served = "http://127.0.0.1:4123/get/key/plate";
    let pictures = BTreeMap::from([(plate.to_owned(), served.to_owned())]);
    let shown = |text: &str| sanitize_github_markdown(text, &pictures);
    for form in [
        "Before ![The \u{e9}t\u{e9} plate](@ \"Plate\") after",
        "![](<@>)",
        "[![Plate](@)](https://github.com/ada/icebow)",
        "<img width=\"40\" alt=\"Plate\" src=\"@\" />",
        "<IMG src='@'> and <img src=@>",
    ] {
        assert_eq!(shown(&form.replace('@', plate)), form.replace('@', served));
    }
    for kept in [format!("See {plate}"), format!("[Plate]({plate})"), format!("`![Plate]({plate})`")] {
        assert_eq!(shown(&kept), kept);
    }
    let other = "![Other](https://github.com/ada/icebow/blob/main/other.png)";
    assert_eq!(shown(other), other);
}

#[test]
fn check_presentation_assigns_spinner_only_to_running_checks() {
    let check = |status: &str, conclusion: &str, awaiting_approval: bool| CheckItem {
        name: "Test".into(),
        status: status.into(),
        conclusion: conclusion.into(),
        url: String::new(),
        required: false,
        awaiting_approval,
    };

    assert_eq!(
        check_presentation(&check("in_progress", "", false)),
        (Icon::Arc, GitHubTone::Warning, "Running".into())
    );
    assert_eq!(check_presentation(&check("queued", "", false)), (Icon::Arc, GitHubTone::Warning, "Running".into()));
    assert_eq!(
        check_presentation(&check("waiting", "", true)),
        (Icon::Eye, GitHubTone::Warning, "Awaiting approval".into())
    );
    assert_eq!(
        check_presentation(&check("completed", "success", false)),
        (Icon::Check, GitHubTone::Success, "Passed".into())
    );
    assert_eq!(
        check_presentation(&check("completed", "failure", false)),
        (Icon::Conflict, GitHubTone::Danger, "Failed".into())
    );
    assert_eq!(
        check_presentation(&check("completed", "skipped", false)),
        (Icon::Minus, GitHubTone::Neutral, "skipped".into())
    );
    assert_eq!(
        check_presentation(&check("completed", "cancelled", false)),
        (Icon::Minus, GitHubTone::Neutral, "cancelled".into())
    );
}

#[test]
fn pr_live_signal_and_auto_poll_track_running_checks_and_session_updates() {
    let base_session = |id: &str| SessionSummary {
        id: SessionId(id.into()),
        title: "Work".into(),
        asked: None,
        projects: vec!["hostknot".into()],
        project_paths: Vec::new(),
        state: SessionState::Done,
        says: String::new(),
        updated_ms: 1,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: "Antigravity".into(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 1,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        moving: None,
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        team: None,
        pinned: false,
        context_usage: None,
        draft: None,
        recovery: None,
        stall_warning: None,
        prepare_failure: None,
        git_work: None,
        schedule: None,
    };

    let open_pr = PullDetail {
        summary: PullSummary {
            number: 5,
            state: "open".into(),
            repo: "tacshi/hostknot".into(),
            head_sha: "sha1".into(),
            mergeable: Mergeability::Mergeable,
            ..PullSummary::default()
        },
        checks: vec![
            CheckItem {
                name: "browser".into(),
                status: "completed".into(),
                conclusion: "failure".into(),
                ..Default::default()
            },
            CheckItem { name: "rust".into(), status: "in_progress".into(), ..Default::default() },
        ],
        ..PullDetail::default()
    };

    let now = 1_798_000_000_000;
    let empty_live = pr_live_signal(&[], "tacshi/hostknot", 5);
    assert!(pull_needs_auto_poll(&open_pr, &empty_live, now), "open PR with running checks must auto-poll");

    let mut settled_pr = open_pr.clone();
    settled_pr.checks[1].status = "completed".into();
    settled_pr.checks[1].conclusion = "success".into();
    assert!(!pull_needs_auto_poll(&settled_pr, &empty_live, now), "settled PR with known mergeable stops polling");

    let mut unknown_mergeable = settled_pr.clone();
    unknown_mergeable.summary.mergeable = Mergeability::Unknown;
    assert!(pull_needs_auto_poll(&unknown_mergeable, &empty_live, now), "unknown mergeable keeps polling");

    let mut no_checks = settled_pr.clone();
    no_checks.checks.clear();
    assert!(!pull_needs_auto_poll(&no_checks, &empty_live, now), "a repository without checks is not polled for them");
    no_checks.checks_to_come = true;
    assert!(pull_needs_auto_poll(&no_checks, &empty_live, now), "checks about to start are looked for");
    no_checks.checks_to_come = false;
    no_checks.summary.updated_ms = now - 20_000;
    assert!(pull_needs_auto_poll(&no_checks, &empty_live, now), "also where the code host does not tell of them");
    no_checks.summary.updated_ms = now - 10 * 60 * 1000;
    assert!(!pull_needs_auto_poll(&no_checks, &empty_live, now), "but not without end");

    let mut merged_pr = open_pr.clone();
    merged_pr.summary.state = "merged".into();
    assert!(!pull_needs_auto_poll(&merged_pr, &empty_live, now), "merged PR never auto-polls");

    // Linked session CI transitioning Running -> Passed changes `pr_live_signal` (triggering immediate refresh)
    // and moving head SHA also requests polling until detail catches up.
    let mut s_running = base_session("w1");
    s_running.ci = Some(Ci {
        state: CiState::Running,
        branch: "feat".into(),
        commit: "sha1".into(),
        failed: Vec::new(),
        url: "https://gh/runs/1".into(),
        since_ms: 1,
        pr: Some(PullRequest { number: 5, url: "https://github.com/tacshi/hostknot/pull/5".into() }),
    });
    let live_running = pr_live_signal(std::slice::from_ref(&s_running), "tacshi/hostknot", 5);
    assert!(pull_needs_auto_poll(&settled_pr, &live_running, now), "running session CI keeps polling");

    let mut s_passed = s_running.clone();
    s_passed.ci.as_mut().unwrap().state = CiState::Passed;
    let live_passed = pr_live_signal(std::slice::from_ref(&s_passed), "tacshi/hostknot", 5);
    assert_ne!(live_running, live_passed, "CI Running -> Passed must change live signal to trigger refresh");

    let mut s_new_head = base_session("w1");
    s_new_head.pr_watch = Some(PrWatchState {
        number: 5,
        url: "https://github.com/tacshi/hostknot/pull/5".into(),
        head_sha: "sha2".into(),
        ..PrWatchState::default()
    });
    let live_new_head = pr_live_signal(std::slice::from_ref(&s_new_head), "tacshi/hostknot", 5);
    assert!(pull_needs_auto_poll(&settled_pr, &live_new_head, now), "newer PR Watch head_sha triggers poll");

    // Different repo with the same PR number must be ignored.
    let other_repo = pr_live_signal(std::slice::from_ref(&s_running), "tacshi/other-repo", 5);
    assert_eq!(other_repo, empty_live);
}

#[test]
fn pull_detail_updates_checks_in_place_without_leaving_checks_tab() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn PullDetailRefreshHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-detail-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));

        let initial = PullDetail {
            summary: PullSummary {
                number: 5,
                title: "Fix hostknot CI".into(),
                state: "open".into(),
                repo: "tacshi/hostknot".into(),
                head_branch: "fix-ci".into(),
                base_branch: "main".into(),
                head_sha: "sha1".into(),
                mergeable: Mergeability::Mergeable,
                ..PullSummary::default()
            },
            checks: vec![
                CheckItem {
                    name: "browser".into(),
                    status: "completed".into(),
                    conclusion: "failure".into(),
                    ..Default::default()
                },
                CheckItem {
                    name: "Security audit".into(),
                    status: "completed".into(),
                    conclusion: "failure".into(),
                    ..Default::default()
                },
                CheckItem { name: "rust".into(), status: "in_progress".into(), ..Default::default() },
            ],
            ..PullDetail::default()
        };
        let detail_sig = signal(Some(GitHubDetail::Pull(Box::new(initial))));
        let detail_memo = computed(move || detail_sig.get());
        let loading = computed(|| false);

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(button(Variant::Default, Size::Sm, "Simulate CI pass").test_id("sim-ci-pass").on_press(
                    move || {
                        detail_sig.set(Some(GitHubDetail::Pull(Box::new(PullDetail {
                            summary: PullSummary {
                                number: 5,
                                title: "Fix hostknot CI".into(),
                                state: "open".into(),
                                repo: "tacshi/hostknot".into(),
                                head_branch: "fix-ci".into(),
                                base_branch: "main".into(),
                                head_sha: "sha2".into(),
                                mergeable: Mergeability::Mergeable,
                                ..PullSummary::default()
                            },
                            checks: vec![
                                CheckItem {
                                    name: "browser".into(),
                                    status: "completed".into(),
                                    conclusion: "success".into(),
                                    ..Default::default()
                                },
                                CheckItem {
                                    name: "Security audit".into(),
                                    status: "completed".into(),
                                    conclusion: "success".into(),
                                    ..Default::default()
                                },
                                CheckItem {
                                    name: "rust".into(),
                                    status: "completed".into(),
                                    conclusion: "success".into(),
                                    ..Default::default()
                                },
                            ],
                            ..PullDetail::default()
                        }))));
                    },
                ))
                .child(item_detail_view(
                    host,
                    DetailMode::Browser(open),
                    ProjectId("p1".into()),
                    GitHubKind::PullRequest,
                    5,
                    detail_memo,
                    loading,
                ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<PullDetailRefreshHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(720.0), Points(640.0));
    let mut app = Headless::start(config).unwrap();

    // Switch to the Checks tab and verify initial failing/running state.
    app.wait_for("text:Checks").unwrap();
    app.press("text:Checks").unwrap();
    app.wait_for("text:2 of 3 checks failed \u{b7} 1 still running").unwrap();
    app.wait_for("text:Security audit").unwrap();

    // Simulate refreshed PR detail arriving with all checks passed.
    app.press("id:sim-ci-pass").unwrap();
    app.wait_for("text:All 3 checks passed").unwrap();
    assert_eq!(app.screen().count("text:Security audit").unwrap(), 1, "the Checks tab stays open");
}

#[test]
fn a_draft_offers_no_merge_until_it_is_ready_and_puts_the_question_away_as_one_again() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn DraftMergeHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-draft-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));

        let make_pr = |draft: bool| {
            GitHubDetail::Pull(Box::new(PullDetail {
                summary: PullSummary {
                    number: 9,
                    title: "Work in progress".into(),
                    state: "open".into(),
                    draft,
                    repo: "tacshi/Icebow".into(),
                    head_branch: "wip-branch".into(),
                    base_branch: "main".into(),
                    head_sha: "b59ac7a1234567".into(),
                    mergeable: Mergeability::Mergeable,
                    ..PullSummary::default()
                },
                ..PullDetail::default()
            }))
        };
        let detail_sig = signal(Some(make_pr(true)));
        let detail_memo = computed(move || detail_sig.get());
        let loading = computed(|| false);

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(button(Variant::Default, Size::Sm, "Mark ready").test_id("mark-ready").on_press(
                            move || {
                                detail_sig.set(Some(make_pr(false)));
                            },
                        ))
                        .child(button(Variant::Default, Size::Sm, "Convert to draft").test_id("mark-draft").on_press(
                            move || {
                                detail_sig.set(Some(make_pr(true)));
                            },
                        )),
                )
                .child(item_detail_view(
                    host,
                    DetailMode::Browser(open),
                    ProjectId("p1".into()),
                    GitHubKind::PullRequest,
                    9,
                    detail_memo,
                    loading,
                ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<DraftMergeHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(720.0), Points(640.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:Draft").unwrap();
    app.wait_for("text:No conflicts with main").unwrap();
    app.wait_for("text:Work on PR").unwrap();
    assert_eq!(app.screen().count("text:Merge PR").unwrap(), 0);

    app.press("id:mark-ready").unwrap();
    app.wait_for("text:Merge PR").unwrap();
    app.press("text:Merge PR").unwrap();
    app.wait_for("text:Squash into main").unwrap();
    app.wait_for("text:Confirm merge").unwrap();

    app.press("id:mark-draft").unwrap();
    app.wait_for_gone("text:Confirm merge", std::time::Duration::from_secs(2)).unwrap();
    app.wait_for("text:Work on PR").unwrap();
    assert_eq!(app.screen().count("text:Merge PR").unwrap(), 0);
}

#[test]
fn a_merge_being_confirmed_offers_to_wait_for_checks_that_only_now_show_up() {
    use icebow_client::Update;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn LateChecksHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-late-checks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        host.hear_for_test(Update::SupportsAutoMerge(true));
        host.hear_for_test(Update::Sessions(vec![SessionSummary {
            id: SessionId("s1".into()),
            ..super::pulls_tests::session()
        }]));

        let make_pr = |mergeable, linked: &[&str], checks_to_come, checks: &[&str]| {
            let running =
                |name: &&str| CheckItem { name: (*name).into(), status: "in_progress".into(), ..Default::default() };
            GitHubDetail::Pull(Box::new(PullDetail {
                summary: PullSummary {
                    number: 760,
                    title: "Late checks".into(),
                    state: "open".into(),
                    repo: "tacshi/Icebow".into(),
                    head_branch: "late".into(),
                    base_branch: "main".into(),
                    head_sha: "d4eeb8c1234567".into(),
                    mergeable,
                    linked_sessions: linked.iter().map(|id| SessionId((*id).into())).collect(),
                    ..PullSummary::default()
                },
                checks: checks.iter().map(running).collect(),
                checks_to_come,
                ..PullDetail::default()
            }))
        };
        let detail_sig = signal(Some(make_pr(Mergeability::Unknown, &[], false, &[])));
        let detail_memo = computed(move || detail_sig.get());
        let loading = computed(|| false);
        let turns = move |says: &'static str, id: &'static str, to: GitHubDetail| {
            button(Variant::Default, Size::Sm, says).test_id(id).on_press(move || detail_sig.set(Some(to.clone())))
        };

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .child(
                    view()
                        .flex_row()
                        .gap_2()
                        .child(turns("None", "none", make_pr(Mergeability::Mergeable, &["s1"], false, &[])))
                        .child(turns("To come", "to-come", make_pr(Mergeability::Mergeable, &["s1"], true, &[])))
                        .child(turns(
                            "Running",
                            "running",
                            make_pr(Mergeability::Mergeable, &["s1"], false, &["Windows"]),
                        )),
                )
                .child(item_detail_view(
                    host,
                    DetailMode::Browser(open),
                    ProjectId("p1".into()),
                    GitHubKind::PullRequest,
                    760,
                    detail_memo,
                    loading,
                ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<LateChecksHarness>());
    config.environment.os = Os::MacOs;
    config.viewport = ViewportSize::new(Points(720.0), Points(640.0));
    config.clock = nsh_core::time::Clock::manual(std::time::SystemTime::UNIX_EPOCH);
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:Checks").unwrap();
    app.press("text:Checks").unwrap();
    app.wait_for("text:No checks reported for this pull request.").unwrap();
    app.press("text:Merge PR").unwrap();
    app.wait_for("text:Confirm merge").unwrap();

    // Learning that nothing conflicts, and which session it is linked to, leaves the question open.
    app.press("id:none").unwrap();
    app.wait_for("text:Confirm merge").unwrap();
    assert_eq!(app.screen().count("text:Merge PR").unwrap(), 0);

    // The checks show up under the open question, which now offers to wait for them.
    app.pause_clock().unwrap();
    app.press("id:running").unwrap();
    app.wait_for("id:gh-foot-panel >> text:Auto-merge").unwrap();
    app.wait_for("text:Merge now").unwrap();
    assert_eq!(app.screen().count("text:Confirm merge").unwrap(), 0);
    assert!(app.press("text:Merge now").is_err(), "it came to be where another button was pressed");
    app.run_for(std::time::Duration::from_secs(1)).unwrap();
    app.press("text:Merge now").unwrap();
    app.resume_clock().unwrap();

    // Checks that are only about to start can be waited for from the first.
    app.press("text:Cancel").unwrap();
    app.press("id:to-come").unwrap();
    app.wait_for("text:Waiting for checks to start\u{2026}").unwrap();
    app.press("text:Auto-merge").unwrap();
    app.wait_for("id:gh-foot-panel >> text:Auto-merge").unwrap();
    assert_eq!(app.screen().count("text:Merge now").unwrap(), 0, "it is asked for by itself, under More");
}

#[test]
fn refresh_button_spins_through_loading_and_honors_reduce_motion() {
    use crate::ui::{refresh_spin, sized_refresh_button};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn RefreshSpinHarness() -> impl IntoElement {
        let loading = signal(false);
        let clicks = signal(0_u32);
        let spin_starts = signal(0_u32);
        let spin = refresh_spin(move || loading.get());
        let was_spinning = stored(false);
        effect(move || {
            let now = spin.is_spinning();
            let started = was_spinning.try_with(|prev| {
                let started = !*prev && now;
                *prev = now;
                started
            });
            if started == Some(true) {
                spin_starts.update(|n| *n += 1);
            }
        });
        let trigger = move || {
            clicks.update(|n| *n += 1);
            spin.trigger();
        };

        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .gap_2()
                .child(text(move || {
                    format!("spinning:{}:starts:{}:clicks:{}", spin.is_spinning(), spin_starts.get(), clicks.get())
                }))
                .child(
                    sized_refresh_button(18.0, 32.0, 6.0, || "Refresh".into(), spin)
                        .test_id("refresh-btn")
                        .on_press(trigger),
                )
                .child(
                    button(Variant::Default, Size::Sm, "Start loading")
                        .test_id("start-loading")
                        .on_press(move || loading.set(true)),
                )
                .child(
                    button(Variant::Default, Size::Sm, "Stop loading")
                        .test_id("stop-loading")
                        .on_press(move || loading.set(false)),
                )
        })
    }

    // Standard motion: a fast click starts and completes one smooth revolution, and an in-flight
    // load transitions into the continuous UI-thread loop until loading clears.
    let mut config = EngineConfig::new(Root::of::<RefreshSpinHarness>());
    config.environment.os = Os::Ios;
    config.viewport = ViewportSize::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("text:spinning:false:starts:0:clicks:0").unwrap();
    app.press("id:refresh-btn").unwrap();
    app.wait_for("text:spinning:false:starts:1:clicks:1").unwrap();

    // While loading stays true, the refresh button enters the infinite spin loop (so press returns
    // immediately without hanging) and stays spinning until loading finishes.
    app.press("id:start-loading").unwrap();
    app.press("id:refresh-btn").unwrap();
    app.wait_for("text:spinning:true:starts:2:clicks:2").unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(
        app.screen().count("text:spinning:true:starts:2:clicks:2").unwrap(),
        1,
        "refresh icon must keep spinning while loading stays true"
    );
    app.press("id:stop-loading").unwrap();
    app.wait_for("text:spinning:false:starts:2:clicks:2").unwrap();

    // Reduce Motion: clicking still triggers refresh without spinning.
    let mut reduced_cfg = EngineConfig::new(Root::of::<RefreshSpinHarness>());
    reduced_cfg.environment.os = Os::Ios;
    reduced_cfg.environment.reduce_motion = true;
    reduced_cfg.viewport = ViewportSize::new(Points(390.0), Points(844.0));
    let mut reduced_app = Headless::start(reduced_cfg).unwrap();

    reduced_app.wait_for("text:spinning:false:starts:0:clicks:0").unwrap();
    reduced_app.press("id:refresh-btn").unwrap();
    reduced_app.wait_for("text:spinning:false:starts:0:clicks:1").unwrap();
}

#[test]
fn github_surface_stage_header_renders_animated_refresh_button() {
    use super::GitHubSurface;
    use crate::stage::{Presentation, Surface, SurfaceContext};
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn StageRefreshHarness() -> impl IntoElement {
        let home = std::env::temp_dir().join(format!("icebow-gh-stage-refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let desk = crate::desk::Desk::test_with_homes(std::slice::from_ref(&home));
        let host = desk.hosts().into_iter().next().expect("test host");
        let open = Open::new(desk, crate::screens::settings::Opener::new(signal(None)));
        desk.stage().open_github_item_in_stage(host, ProjectId("p1".into()), GitHubKind::PullRequest, 749, None);
        let surface = std::rc::Rc::new(GitHubSurface::new(desk, open));
        let ctx = SurfaceContext {
            stage: desk.stage(),
            presentation: computed(|| Presentation::Sheet),
            active: computed(|| true),
            in_switcher: computed(|| false),
            field: crate::ui::LineField::named("stage-test", "Stage test"),
        };
        nsh_core::element::desktop::window()
            .id("main")
            .open(true)
            .content(move || view().flex_1().flex_row().items_center().child(surface.header_tools(ctx)))
    }

    let mut config = EngineConfig::new(Root::of::<StageRefreshHarness>());
    config.environment.os = Os::Ios;
    config.viewport = ViewportSize::new(Points(390.0), Points(844.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:gh-stage-refresh").unwrap();
    app.press("id:gh-stage-refresh").unwrap();
    app.wait_for("id:gh-stage-refresh").unwrap();
}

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

pub(super) fn test_project(id: &str, name: &str, slug: &str) -> Project {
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
                .child(view().flex_1().min_h(px(0.0)).test_id("list-host").child(super::list::list_pane(open, false)))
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
                .child(super::list::list_pane(open, false))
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
            ..super::pulls_tests::session()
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
            ..super::pulls_tests::session()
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
                .child(view().flex_1().min_h(px(0.0)).child(super::list::list_pane(open, false)))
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
