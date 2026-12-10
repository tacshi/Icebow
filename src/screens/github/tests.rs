use alton_proto::{
    Call, CheckItem, GitHubKind, GitHubLink, IssueDetail, IssueSummary, PrOffer, Project, ProjectId, PullDetail,
    PullSummary, SessionId, SessionSummary,
};
use nsh_core::prelude::*;

use crate::{
    host::{GitHubAct, GitHubCache},
    ui::{GitHubTone, Size, Variant, button, offer_card},
};

use super::{
    detail::{check_sort_rank, checks_tab_badge},
    markdown::{
        display_body, is_safe_markdown_link_url, issue_brainstorm_prompt, issue_work_prompt, pr_conflict_prompt,
        pr_review_prompt, sanitize_github_markdown,
    },
    offer,
    state::{parse_github_repo_slug, resolve_link_project, resolve_project},
    surface::{stage_header_subtitle, stage_surface_title},
};

#[test]
fn action_intent_prompts_carry_context_and_expected_head_sha_guard() {
    let issue = IssueDetail {
        summary: IssueSummary {
            number: 18,
            title: "Support dark theme".into(),
            url: "https://github.com/ada/alton/issues/18".into(),
            ..IssueSummary::default()
        },
        body: "Add dark tokens.".into(),
        comments: Vec::new(),
    };
    let work = issue_work_prompt(&issue);
    assert!(work.contains("#18: Support dark theme") && work.contains("Add dark tokens."));
    let plan = issue_brainstorm_prompt(&issue);
    assert!(plan.contains("Do not edit files yet"));

    let pr = PullDetail {
        summary: PullSummary {
            number: 42,
            title: "Add GitHub browser".into(),
            url: "https://github.com/ada/alton/pull/42".into(),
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
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/pull/44").as_deref(), Some("ada/Alton"));
    assert_eq!(
        parse_github_repo_slug("https://www.GitHub.com/ada/Alton/pull/44/#issuecomment-99").as_deref(),
        Some("ada/Alton")
    );
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/issues/18?w=1").as_deref(), Some("ada/Alton"));
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/pull/44/files"), None);
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/pull/0"), None);
    assert_eq!(parse_github_repo_slug("https://github.com/ada/Alton/issues/new"), None);
    assert_eq!(parse_github_repo_slug("https://example.com/ada/Alton/pull/44"), None);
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
        added_ms: 0,
    };
    let projects = [project("p1", "ada/alton"), project("p2", "studio/alton")];
    assert_eq!(resolve_project(&projects, "Studio/Alton"), Some(ProjectId("p2".into())));
    assert_eq!(resolve_project(&projects, "other/alton"), None);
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
        added_ms: 0,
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
    };

    // Repo renamed on GitHub (URL has new slug, local remote & link.repo still have old slug).
    let renamed = [project("p1", "Alton", Some("tacshi/OldName"))];
    assert_eq!(
        resolve_link_project(
            &renamed,
            &link("https://github.com/tacshi/Alton/pull/205", "tacshi/OldName"),
            &["Alton".into()],
        ),
        Some(ProjectId("p1".into()))
    );

    // Pre-rename link opened after local remote was updated to the new slug: falls back to session project.
    let updated = [project("p1", "Alton", Some("tacshi/Alton")), project("p2", "nsh", Some("other/nsh"))];
    assert_eq!(
        resolve_link_project(
            &updated,
            &link("https://github.com/tacshi/OldName/pull/203", "tacshi/OldName"),
            &["Alton".into()],
        ),
        Some(ProjectId("p1".into()))
    );

    // Project has github=true but github_repo not yet populated (or older daemon), and link has empty repo.
    let uncached = [project("p1", "Alton", None)];
    assert_eq!(
        resolve_link_project(&uncached, &link("https://github.com/tacshi/Alton/pull/205", ""), &["Alton".into()]),
        Some(ProjectId("p1".into()))
    );

    // Two checkouts of the same repo: prefers the checkout belonging to the session.
    let duplicate = [project("p1", "Alton", Some("tacshi/Alton")), project("p2", "Alton-2", Some("tacshi/Alton"))];
    assert_eq!(
        resolve_link_project(
            &duplicate,
            &link("https://github.com/tacshi/Alton/pull/205", "tacshi/Alton"),
            &["Alton-2".into()],
        ),
        Some(ProjectId("p2".into()))
    );

    // Multi-project session tie-breaks by repo name or unique matching owner.
    let multi = [project("p1", "Alton", Some("tacshi/OldName")), project("p2", "nsh", Some("other/nsh"))];
    assert_eq!(
        resolve_link_project(
            &multi,
            &link("https://github.com/tacshi/Alton/pull/205", ""),
            &["Alton".into(), "nsh".into()],
        ),
        Some(ProjectId("p1".into()))
    );

    // Foreign repo with no session projects falls back to None (opens externally).
    assert_eq!(
        resolve_link_project(&updated, &link("https://github.com/other/foreign/pull/99", "other/foreign"), &[]),
        None
    );
}

#[test]
fn display_body_preserves_long_markdown_and_checks_badge_prioritizes_failures() {
    let long = "x".repeat(4000);
    assert_eq!(display_body(&long).len(), 4000);
    assert_eq!(display_body("   "), "(No description provided.)");

    let pass = CheckItem { name: "build".into(), conclusion: "success".into(), ..CheckItem::default() };
    let run = CheckItem { name: "lint".into(), status: "in_progress".into(), ..CheckItem::default() };
    let fail = CheckItem { name: "test".into(), conclusion: "failure".into(), ..CheckItem::default() };

    assert_eq!(checks_tab_badge(&[]), None);
    assert_eq!(checks_tab_badge(std::slice::from_ref(&pass)), Some(("1".into(), GitHubTone::Success)));
    assert_eq!(checks_tab_badge(&[pass.clone(), run.clone()]), Some(("1 running".into(), GitHubTone::Warning)));
    assert_eq!(
        checks_tab_badge(&[pass.clone(), run.clone(), fail.clone()]),
        Some(("1 failed".into(), GitHubTone::Danger))
    );
    assert!(check_sort_rank(&fail) < check_sort_rank(&run));
    assert!(check_sort_rank(&run) < check_sort_rank(&pass));
}

#[test]
fn stage_surface_labels_format_pr_issue_and_subtitle() {
    assert_eq!(stage_surface_title(GitHubKind::PullRequest, 153).as_ref(), "PR #153");
    assert_eq!(stage_surface_title(GitHubKind::Issue, 42).as_ref(), "Issue #42");
    assert_eq!(stage_header_subtitle("Alton", Some("Open"), false).as_ref(), "Alton \u{b7} Open");
    assert_eq!(stage_header_subtitle("Alton", None, true).as_ref(), "Alton \u{b7} Loading\u{2026}");
    assert_eq!(stage_header_subtitle("Alton", None, false).as_ref(), "Alton");
    assert_eq!(stage_header_subtitle("", Some("Merged"), false).as_ref(), "Merged");
    assert_eq!(stage_header_subtitle("", None, false).as_ref(), "");
}

#[test]
fn github_cache_clears_loading_on_disconnect_and_reissues_interrupted_requests_on_reconnect() {
    let list_call = Call::GitHubList {
        project: Some(ProjectId("p1".into())),
        kind: GitHubKind::PullRequest,
        state: "open".into(),
        query: String::new(),
    };
    let detail_call =
        Call::GitHubDetail { project: ProjectId("p1".into()), kind: GitHubKind::PullRequest, number: 144 };
    let mut cache = GitHubCache {
        list_loading: true,
        list_request: Some(list_call.clone()),
        detail_loading: true,
        detail_request: Some(detail_call.clone()),
        asked: Some(GitHubAct::Merge),
        ..GitHubCache::default()
    };

    cache.reset_on_disconnect();
    assert!(!cache.list_loading, "list_loading must not stay frozen across disconnect");
    assert!(!cache.detail_loading, "detail_loading must not stay frozen across disconnect");
    assert_eq!(cache.asked, None);
    assert!(cache.list_interrupted && cache.detail_interrupted);

    let (re_list, re_detail) = cache.take_reconnect_calls();
    assert_eq!(re_list, Some(list_call));
    assert_eq!(re_detail, Some(detail_call));
    assert!(cache.list_loading && cache.detail_loading);
    assert!(!cache.list_interrupted && !cache.detail_interrupted);
}

#[test]
fn windows_offer_card_buttons_fire_and_react_to_changing_pr_offers() {
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Points, Root, Size as ViewportSize};
    use nsh_testing::Headless;

    #[component]
    fn WindowsOfferHarness() -> impl IntoElement {
        let sig = signal(Some(PrOffer::FixCi {
            failed: vec!["Windows".into()],
            url: "https://github.com/tacshi/Leaflet/actions/runs/1".into(),
        }));
        let log = signal(String::new());
        nsh_core::element::desktop::window().id("main").open(true).content(move || {
            view()
                .flex_1()
                .p_4()
                .gap_3()
                .child(button(Variant::Default, Size::Sm, "Switch offer").test_id("switch-offer").on_press(move || {
                    sig.set(Some(PrOffer::AddressComments { count: 1, preview: "Check Windows path".into() }));
                }))
                .child(text(move || log.get()))
                .child(when(
                    move || sig.with(Option::is_some),
                    move || {
                        dynamic(move || {
                            let Some(offer) = sig.get() else { return view().into_element() };
                            let (title, detail, primary) = match &offer {
                                PrOffer::FixCi { failed, .. } => ("CI failed on PR #144", failed.join(", "), "Fix CI"),
                                PrOffer::AddressComments { preview, .. } => {
                                    ("New review comment on PR #144", preview.clone(), "Address comments")
                                }
                                _ => return view().into_element(),
                            };
                            let tag = primary.to_owned();
                            let act = button(Variant::Primary, Size::Sm, primary)
                                .test_id("offer-primary")
                                .on_press(move || log.update(|s| s.push_str(&format!("acted:{tag};"))));
                            offer_card(title, detail, "Prompt", act, move || {
                                log.update(|s| s.push_str("dismissed;"));
                                sig.set(None);
                            })
                            .test_id("pr-watch-offer")
                            .into_element()
                        })
                    },
                ))
        })
    }

    let mut config = EngineConfig::new(Root::of::<WindowsOfferHarness>());
    config.environment.os = Os::Windows;
    config.viewport = ViewportSize::new(Points(640.0), Points(400.0));
    let mut app = Headless::start(config).unwrap();

    app.wait_for("id:pr-watch-offer").unwrap();
    app.press("id:offer-primary").unwrap();
    app.wait_for("text:acted:Fix CI;").unwrap();

    // Changing from FixCi to AddressComments without going through None must update button & handler.
    app.press("id:switch-offer").unwrap();
    app.wait_for("text:New review comment on PR #144").unwrap();
    app.press("id:offer-primary").unwrap();
    app.wait_for("text:acted:Fix CI;acted:Address comments;").unwrap();

    // Clicking the Ignore (×) button dismisses the offer card immediately on Windows.
    app.press("label:Ignore").unwrap();
    app.wait_for("text:acted:Fix CI;acted:Address comments;dismissed;").unwrap();
    app.wait_for_gone("id:pr-watch-offer", std::time::Duration::from_secs(2)).unwrap();
}

#[test]
fn offered_ci_roles_filters_offer_mode_respects_mute_and_builds_prompts() {
    use alton_proto::{RoleAccess, RoleHook, RoleHookEvent, RoleHookMode, RoleOffer, SessionRole, SessionState};

    let base_session = || SessionSummary {
        id: SessionId("w1".into()),
        title: String::new(),
        asked: None,
        projects: Vec::new(),
        state: SessionState::Done,
        says: String::new(),
        updated_ms: 0,
        settled: false,
        next: None,
        request: None,
        changes: None,
        handed: None,
        attached: None,
        chosen: Vec::new(),
        held: Vec::new(),
        agent: String::new(),
        agents: Vec::new(),
        since_ms: 0,
        turns: 0,
        archived: false,
        created_ms: 0,
        tasks: Vec::new(),
        ci: None,
        forks: false,
        worktree_branch: None,
        claims: Vec::new(),
        links: Vec::new(),
        plugin_links: Vec::new(),
        pr_watch: None,
        paused: None,
        from: None,
        role: None,
        role_hooks_muted: false,
        pinned: false,
        context_usage: None,
    };

    let role = |handle: &str, mode: RoleHookMode| RoleOffer {
        handle: handle.into(),
        label: handle.into(),
        default_ask: format!("Check with {handle}."),
        hooks: vec![RoleHook { event: RoleHookEvent::OnCiFail, mode, min_changed_lines: 0 }],
        ..RoleOffer::default()
    };
    let all = vec![
        role("debugger", RoleHookMode::Offer),
        role("reviewer", RoleHookMode::Auto),
        role("brainstormer", RoleHookMode::Off),
        role("triage", RoleHookMode::Offer),
    ];

    let main = base_session();
    let offered = offer::offered_ci_roles(&main, &all);
    let handles: Vec<&str> = offered.iter().map(|r| r.handle.as_str()).collect();
    assert_eq!(handles, vec!["debugger", "triage"]);

    let muted = SessionSummary { role_hooks_muted: true, ..base_session() };
    assert!(offer::offered_ci_roles(&muted, &all).is_empty());

    let sidecar = SessionSummary {
        role: Some(SessionRole {
            handle: "debugger".into(),
            label: "Debugger".into(),
            parent: SessionId("w1".into()),
            access: RoleAccess::ReadOnly,
        }),
        ..base_session()
    };
    assert!(offer::offered_ci_roles(&sidecar, &all).is_empty());

    assert_eq!(offer::ci_role_button_label("debugger"), "Diagnose with @debugger");
    assert_eq!(offer::ci_role_button_label("triage"), "Run @triage");

    let prompt = offer::ci_role_prompt(
        &offered[0],
        146,
        &["Check".into(), "Lint".into()],
        "https://github.com/tacshi/Leaflet/pull/146",
    );
    assert!(prompt.contains("Check with debugger."));
    assert!(prompt.contains("PR #146 (https://github.com/tacshi/Leaflet/pull/146)"));
    assert!(prompt.contains("Failed checks: Check, Lint"));
    assert!(prompt.contains("read_ci_logs"));
}

#[test]
fn sanitizes_untrusted_github_markdown_images_and_validates_link_schemes() {
    assert!(crate::ui::is_safe_http_url("https://github.com/ada/alton/pull/1"));
    assert!(crate::ui::is_safe_http_url("http://example.com/a"));
    assert!(!crate::ui::is_safe_http_url("file:///etc/passwd"));
    assert!(!crate::ui::is_safe_http_url("javascript:alert(1)"));
    assert!(!crate::ui::is_safe_http_url("ssh://git@github.com"));
    assert!(!crate::ui::is_safe_http_url("https://"));

    assert!(is_safe_markdown_link_url("https://github.com/ada/alton"));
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
    let clean = sanitize_github_markdown(raw);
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
}
