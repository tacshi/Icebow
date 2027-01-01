//! The pull requests and issues a session is linked to, and the checks of what it pushed.

use super::*;

#[test]
fn checks_of_a_merged_pull_request_change_nothing_whatever_they_say_later() {
    let (folder, mut store) = fresh("merged-checks");
    let session = begun(&mut store, "Fix the tides").id;
    let pr = icebow_proto::PullRequest { number: 7, url: "https://github.com/ada/storefront/pull/7".into() };
    let running = Ci {
        state: CiState::Running,
        branch: "tide-fix".into(),
        commit: "c1".into(),
        failed: Vec::new(),
        url: String::new(),
        since_ms: 1,
        pr: Some(pr),
    };
    store.keep_ci(&session, &running, Path::new("/code/web")).unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    assert!(store.ci_landed(&session).unwrap().is_some(), "landing lets the checks go");
    store.settled(&session).unwrap();
    assert_eq!(store.ci(&session).unwrap().map(|ci| ci.state), Some(CiState::Merged));
    assert!(store.watching_ci().unwrap().is_empty(), "a host started again follows them no more");
    let failed = Ci { state: CiState::Failed, failed: vec!["app".into()], ..running.clone() };
    let said = Failed { says: "CI failed: app", next: "Fix CI" };
    assert!(store.ci_heard(&session, "c1", Some(&failed), Some(said)).unwrap().is_none());
    assert_eq!(store.ci(&session).unwrap().map(|ci| ci.state), Some(CiState::Merged));
    assert!(store.unsettled().unwrap().is_empty(), "the merged session stays settled");
    let trunk = Ci { pr: None, ..running.clone() };
    store.keep_ci(&session, &trunk, Path::new("/code/web")).unwrap();
    assert!(store.ci_landed(&session).unwrap().is_none(), "checks of a push to the trunk go on");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn clear_stale_ci_and_ci_appeared_manage_quiet_pr_checks_safely() {
    let (folder, mut store) = fresh("quiet-pr-ci");
    let session = begun(&mut store, "Resolve conflicts").id;
    let pr = icebow_proto::PullRequest { number: 183, url: "https://github.com/ada/storefront/pull/183".into() };
    let old = Ci {
        state: CiState::Failed,
        branch: "icebow/w1155".into(),
        commit: "old-sha".into(),
        failed: vec!["test".into()],
        url: "https://github.com/ada/storefront/actions/runs/1".into(),
        since_ms: 1,
        pr: Some(pr.clone()),
    };
    store.keep_ci(&session, &old, Path::new("/code/web")).unwrap();
    // New commit clears the old commit's CI instead of leaving stale Failed/Running behind.
    assert!(store.clear_stale_ci(&session, "new-sha").unwrap().is_some());
    assert_eq!(store.ci(&session).unwrap(), None);

    // When a real run appears (even if it already failed), ci_appeared stores it and marks the session unsettled.
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    let failed = Ci {
        state: CiState::Failed,
        branch: "icebow/w1155".into(),
        commit: "new-sha".into(),
        failed: vec!["lint".into()],
        url: "https://github.com/ada/storefront/actions/runs/2".into(),
        since_ms: 2,
        pr: Some(pr),
    };
    let said = Failed { says: "CI failed: lint", next: "Fix CI" };
    assert!(store.ci_appeared(&session, &failed, Path::new("/code/web"), Some(said)).unwrap().is_some());
    let summary = store.summary(&session).unwrap().unwrap();
    assert_eq!(summary.ci.as_ref().map(|c| c.state), Some(CiState::Failed));
    assert_eq!(summary.says, "CI failed: lint");
    assert_eq!(summary.next.as_deref(), Some("Fix CI"));

    // Once merged, ci_appeared never overwrites Merged.
    assert!(store.ci_landed(&session).unwrap().is_some());
    assert!(store.ci_appeared(&session, &failed, Path::new("/code/web"), Some(said)).unwrap().is_none());
    assert_eq!(store.ci(&session).unwrap().map(|c| c.state), Some(CiState::Merged));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn unlinking_an_item_keeps_those_of_the_same_number_in_other_repositories() {
    let (folder, mut store) = fresh("unlink-scoped");
    let session = begun(&mut store, "Mirror the repository").id;

    // Same PR #42 on Codeberg and in another GitHub repo must coexist without PK collisions.
    let codeberg_link = icebow_proto::GitHubLink {
        forge: icebow_proto::ForgeKind::Codeberg,
        forge_host: "codeberg.org".into(),
        kind: icebow_proto::GitHubKind::PullRequest,
        repo: "ada/icebow".into(),
        number: 42,
        title: "Mirror PR".into(),
        url: "https://codeberg.org/ada/icebow/pulls/42".into(),
        state: "open".into(),
        head_sha: Some("sha2".into()),
        draft: false,
    };
    let on_github = |repo: &str| icebow_proto::GitHubLink {
        forge: icebow_proto::ForgeKind::GitHub,
        forge_host: String::new(),
        repo: repo.into(),
        url: format!("https://github.com/{repo}/pull/42"),
        ..codeberg_link.clone()
    };
    for link in [&codeberg_link, &on_github("ada/icebow"), &on_github("ada/other")] {
        store.link_github_item(&session, link).unwrap();
    }
    assert_eq!(store.summary(&session).unwrap().unwrap().links.len(), 3);

    // Scoped unlink removes ONLY the matching repo/forge link and keeps the other two #42 links.
    store
        .unlink_github_item(
            &session,
            icebow_proto::GitHubKind::PullRequest,
            42,
            Some("ada/icebow"),
            Some(icebow_proto::ForgeKind::Codeberg),
            Some("codeberg.org"),
        )
        .unwrap();
    let remaining = store.summary(&session).unwrap().unwrap().links;
    assert_eq!(remaining.len(), 2);
    assert!(remaining.iter().all(|l| l.forge == icebow_proto::ForgeKind::GitHub));

    store
        .unlink_github_item(&session, icebow_proto::GitHubKind::PullRequest, 42, Some("ada/other"), None, None)
        .unwrap();
    let remaining = store.summary(&session).unwrap().unwrap().links;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].repo, "ada/icebow");

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}
