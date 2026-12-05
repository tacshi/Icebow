use super::*;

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
