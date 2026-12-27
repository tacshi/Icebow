use icebow_proto::CheckItem;

use super::*;

fn snap(head: &str) -> PrSnapshot {
    PrSnapshot {
        number: 42,
        state: "OPEN".into(),
        url: "https://github.com/ada/icebow/pull/42".into(),
        head_sha: head.into(),
        base_branch: "main".into(),
        mergeable: Mergeability::Mergeable,
        review_decision: ReviewDecision::None,
        viewer: "ada".into(),
        checks: Vec::new(),
        checks_unread: false,
        remarks: Vec::new(),
    }
}

#[test]
fn pr_watch_seeds_existing_comments_and_detects_new_conflicts_and_failures() {
    let mut s = snap("sha1");
    s.remarks.push(PrRemark {
        id: "old1".into(),
        author: "bob".into(),
        body: "Old comment".into(),
        ..Default::default()
    });
    let (rec, events) = evaluate_pr_watch(&PrWatchRecord::default(), &s);
    assert!(events.is_empty(), "first poll seeds baseline comments without spamming");
    assert_eq!(rec.seen_comment_ids, ["old1"]);

    // Second poll adds a conflict, a failing check, a new comment, and ignores viewer + CodeRabbit ack.
    s.mergeable = Mergeability::Conflicting;
    s.checks.push(CheckItem {
        name: "clippy".into(),
        status: "completed".into(),
        conclusion: "failure".into(),
        url: "https://gh/r/1".into(),
        ..Default::default()
    });
    s.remarks.push(PrRemark {
        id: "c2".into(),
        author: "ada".into(),
        body: "my own reply".into(),
        ..Default::default()
    });
    s.remarks.push(PrRemark {
        id: "c3".into(),
        author: "coderabbitai[bot]".into(),
        body: "<!-- This is an auto-generated reply by CodeRabbit --> Full review triggered.".into(),
        ..Default::default()
    });
    s.remarks.push(PrRemark {
        id: "c4".into(),
        author: "bob".into(),
        body: "Please add a test".into(),
        path: Some("src/lib.rs".into()),
        line: Some(10),
        updated_ms: 1,
        ..Default::default()
    });

    let (rec2, events2) = evaluate_pr_watch(&rec, &s);
    assert!(rec2.state.conflicts);
    assert!(events2.iter().any(|e| matches!(e, PrWatchEvent::ChecksFailed { failed, .. } if failed == &["clippy"])));
    assert!(events2.iter().any(|e| matches!(e, PrWatchEvent::Conflicting { base } if base == "main")));
    assert!(
        events2.iter().any(|e| matches!(e, PrWatchEvent::NewComments(list) if list.len() == 1 && list[0].id == "c4"))
    );

    // Pushing a new commit resets failure/conflict tracking and announces ready-to-merge when approved & green.
    let mut s3 = snap("sha2");
    s3.review_decision = ReviewDecision::Approved;
    s3.checks.push(CheckItem {
        name: "clippy".into(),
        status: "completed".into(),
        conclusion: "success".into(),
        ..Default::default()
    });
    let (rec3, events3) = evaluate_pr_watch(&rec2, &s3);
    assert!(!rec3.state.conflicts);
    assert_eq!(rec3.state.mergeable, Mergeability::Mergeable);
    assert!(rec3.state.ready_to_merge);
    assert_eq!(events3, vec![PrWatchEvent::ReadyToMerge { pr: 42, head_sha: "sha2".into() }]);
}

#[test]
fn an_offer_handed_to_the_agent_is_not_offered_again_until_the_pull_request_changes() {
    let (seeded, _) = evaluate_pr_watch(&PrWatchRecord::default(), &snap("sha1"));
    let mut s = snap("sha1");
    s.checks.push(CheckItem {
        name: "clippy".into(),
        status: "completed".into(),
        conclusion: "failure".into(),
        url: "https://gh/r/1".into(),
        ..Default::default()
    });
    let (mut offered, events) = evaluate_pr_watch(&seeded, &s);
    let (offer, _, _) = offer_from_events(42, &events).expect("a failing check is offered");
    assert!(matches!(offer, PrOffer::FixCi { .. }));
    offered.state.pending_offer = Some(offer);

    // The person hands it to the agent, which dismisses the card; the agent is still at it
    // as the next polls find the pull request as it was.
    let mut dismissed = offered;
    dismissed.state.pending_offer = None;
    let (again, events) = evaluate_pr_watch(&dismissed, &s);
    assert!(events.is_empty(), "nothing new to offer: {events:?}");
    assert_eq!(again.state.pending_offer, None);

    // The agent's push still fails CI: that is news, and offered again.
    let mut pushed = snap("sha2");
    pushed.checks.push(CheckItem {
        name: "clippy".into(),
        status: "completed".into(),
        conclusion: "failure".into(),
        url: "https://gh/r/2".into(),
        ..Default::default()
    });
    let (_, events) = evaluate_pr_watch(&again, &pushed);
    assert!(matches!(offer_from_events(42, &events), Some((PrOffer::FixCi { .. }, _, _))));
}

#[test]
fn merge_conflicts_never_produce_an_offer_card_and_stay_pending_until_woken() {
    let (seeded, _) = evaluate_pr_watch(&PrWatchRecord::default(), &snap("sha1"));
    let mut s = snap("sha1");
    s.mergeable = Mergeability::Conflicting;

    let (mut rec, events) = evaluate_pr_watch(&seeded, &s);
    assert!(events.iter().any(|e| matches!(e, PrWatchEvent::Conflicting { base } if base == "main")));
    assert_eq!(offer_from_events(42, &events), None, "conflicts must never surface an offer card");
    let (prompt, comment_only) = auto_wake_prompt(42, &events).expect("conflicts produce a wake prompt");
    assert!(!comment_only);
    assert!(prompt.contains("without asking questions"), "{prompt}");

    // While the session was busy, conflict_woken stayed false so the next poll still emits it.
    let (_, deferred) = evaluate_pr_watch(&rec, &s);
    assert!(deferred.iter().any(|e| matches!(e, PrWatchEvent::Conflicting { .. })));

    // Once the wake fires, the same head SHA is not woken again.
    rec.conflict_woken = true;
    let (after_wake, quiet) = evaluate_pr_watch(&rec, &s);
    assert!(quiet.is_empty(), "same head should not re-wake: {quiet:?}");

    // Pushing a new commit that still conflicts wakes again.
    let mut pushed = snap("sha2");
    pushed.mergeable = Mergeability::Conflicting;
    let (rec2, events2) = evaluate_pr_watch(&after_wake, &pushed);
    assert!(!rec2.conflict_woken);
    assert!(events2.iter().any(|e| matches!(e, PrWatchEvent::Conflicting { .. })));
}

#[test]
fn reconcile_running_ci_settles_orphaned_running_badge_on_failure_or_pass() {
    let running = Ci {
        state: CiState::Running,
        branch: "icebow/w159".into(),
        commit: "sha1".into(),
        failed: Vec::new(),
        url: String::new(),
        since_ms: 1,
        pr: Some(icebow_proto::PullRequest { number: 144, url: "https://gh/pr/144".into() }),
    };
    let mut s = snap("sha1");
    s.number = 144;
    s.checks.push(CheckItem { name: "Windows".into(), status: "in_progress".into(), ..Default::default() });
    assert_eq!(reconcile_running_ci(&running, &s), None, "still running -> keep Running");

    s.checks[0].status = "completed".into();
    s.checks[0].conclusion = "failure".into();
    s.checks[0].url = "https://gh/runs/99".into();
    let settled = reconcile_running_ci(&running, &s).expect("settled").expect("Ci present");
    assert_eq!(settled.state, CiState::Failed);
    assert_eq!(settled.failed, vec!["Windows"]);
    assert_eq!(settled.url, "https://gh/runs/99");
}

/// Runs one PR Watch poll for a session whose CI badge is `Running` on PR #42 at `c1`, and
/// says whether the poll finished. PR Watch must never ask for the host's store while it holds
/// it: the store's lock is not re-entrant, so that hangs the whole host for good.
fn pr_watch_poll_finishes(name: &str, now: PrSnapshot) -> bool {
    let home = std::env::temp_dir().join(format!("icebow-pr-watch-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let session = {
        let mut store = shared.store();
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let Ok(icebow_proto::Event::Session { session, .. }) =
            store.start("Fix the tides", "Starting", &[], taken, None)
        else {
            panic!("a session that starts says so")
        };
        let running = Ci {
            state: CiState::Running,
            branch: "icebow/w159".into(),
            commit: "c1".into(),
            failed: Vec::new(),
            url: String::new(),
            since_ms: 1,
            pr: Some(icebow_proto::PullRequest { number: 42, url: "https://github.com/ada/icebow/pull/42".into() }),
        };
        store.keep_ci(&session.id, &running, &home).unwrap();
        session.id
    };
    let watch = CiWatch::new(shared, ForgeRegistry::open(&home));
    let (seeded, _) = evaluate_pr_watch(&PrWatchRecord::default(), &snap("c1"));
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        watch.apply_pr_snapshot(&session, &seeded, &now, &|_, _| {}, &|_| {}, &|_| {});
        let _ = done.send(());
    });
    let finished = finished.recv_timeout(Duration::from_secs(10)).is_ok();
    if finished {
        let _ = std::fs::remove_dir_all(&home);
    }
    finished
}

#[test]
fn pr_watch_clears_a_running_badge_when_the_head_moves_without_hanging_the_host() {
    assert!(pr_watch_poll_finishes("moved", snap("c2")), "PR Watch hung on the host's own store lock");
}

#[test]
fn pr_watch_settles_a_running_badge_once_checks_finish_without_hanging_the_host() {
    let mut finished = snap("c1");
    finished.checks.push(CheckItem {
        name: "Windows".into(),
        status: "completed".into(),
        conclusion: "success".into(),
        ..Default::default()
    });
    assert!(pr_watch_poll_finishes("checked", finished), "PR Watch hung on the host's own store lock");
}

#[test]
fn pr_watch_lets_a_closed_pull_request_go_without_hanging_the_host() {
    let mut closed = snap("c1");
    closed.state = "CLOSED".into();
    assert!(pr_watch_poll_finishes("closed", closed), "PR Watch hung on the host's own store lock");
}

#[test]
fn pr_watch_emits_ci_failed_passed_and_pr_merged_hooks() {
    let home = std::env::temp_dir().join(format!("icebow-pr-watch-hooks-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let session = {
        let mut store = shared.store();
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let Ok(icebow_proto::Event::Session { session, .. }) =
            store.start("Watch PR hooks", "Starting", &[], taken, None)
        else {
            panic!("expected session")
        };
        session.id
    };
    let watch = CiWatch::new(shared, ForgeRegistry::open(&home));
    let hooks: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let record_hook = |h: CiHook| {
        let tag = match h {
            CiHook::Failed { pr, failed, .. } => format!("failed:{pr:?}:{}", failed.join(",")),
            CiHook::Passed { pr, .. } => format!("passed:{pr:?}"),
            CiHook::PrMerged { pr, .. } => format!("merged:{pr}"),
            CiHook::PrClosed { pr, .. } => format!("closed:{pr}"),
        };
        hooks.lock().unwrap().push(tag);
    };

    let (seeded, _) = evaluate_pr_watch(&PrWatchRecord::default(), &snap("sha1"));
    let mut failing = snap("sha1");
    failing.checks.push(CheckItem {
        name: "clippy".into(),
        status: "completed".into(),
        conclusion: "failure".into(),
        url: "https://gh/r/1".into(),
        ..Default::default()
    });
    let (after_fail, _) = evaluate_pr_watch(&seeded, &failing);
    watch.apply_pr_snapshot(&session, &seeded, &failing, &|_, _| {}, &|_| {}, &record_hook);

    // 1. In-place GitHub re-run on the SAME `sha1` turns green: fires `Passed` once, and does NOT spam on repeat polls!
    let mut rerun_green = snap("sha1");
    rerun_green.checks.push(CheckItem {
        name: "clippy".into(),
        status: "completed".into(),
        conclusion: "success".into(),
        ..Default::default()
    });
    let (after_rerun, _) = evaluate_pr_watch(&after_fail, &rerun_green);
    watch.apply_pr_snapshot(&session, &after_fail, &rerun_green, &|_, _| {}, &|_| {}, &record_hook);
    // Repeat poll on identical green `sha1` must emit nothing.
    watch.apply_pr_snapshot(&session, &after_rerun, &rerun_green, &|_, _| {}, &|_| {}, &record_hook);

    // 2. Push `sha2` that starts `in_progress` on poll 1, then finishes `success` on poll 2: fires `Passed` on poll 2!
    let mut sha2_pending = snap("sha2");
    sha2_pending.checks.push(CheckItem {
        name: "clippy".into(),
        status: "in_progress".into(),
        conclusion: String::new(),
        ..Default::default()
    });
    let (after_pending, _) = evaluate_pr_watch(&after_rerun, &sha2_pending);
    watch.apply_pr_snapshot(&session, &after_rerun, &sha2_pending, &|_, _| {}, &|_| {}, &record_hook);

    let mut sha2_green = snap("sha2");
    sha2_green.checks.push(CheckItem {
        name: "clippy".into(),
        status: "completed".into(),
        conclusion: "success".into(),
        ..Default::default()
    });
    let (after_pass, _) = evaluate_pr_watch(&after_pending, &sha2_green);
    watch.apply_pr_snapshot(&session, &after_pending, &sha2_green, &|_, _| {}, &|_| {}, &record_hook);
    // Repeat poll on green `sha2` emits nothing.
    watch.apply_pr_snapshot(&session, &after_pass, &sha2_green, &|_, _| {}, &|_| {}, &record_hook);

    let mut merged = snap("sha2");
    merged.state = "MERGED".into();
    watch.apply_pr_snapshot(&session, &after_pass, &merged, &|_, _| {}, &|_| {}, &record_hook);

    let seen = hooks.lock().unwrap().clone();
    assert_eq!(seen, vec!["failed:Some(42):clippy", "passed:Some(42)", "passed:Some(42)", "merged:42"]);

    // 3. Non-PR trunk CI watch (`appeared` / `heard`) emits both Failed and Passed hooks symmetrically
    //    and releases `shared.store()` first so hooks that query/write the store never self-deadlock.
    let trunk_hooks: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let th = trunk_hooks.clone();
    let hook_shared = watch.shared.clone();
    let _ = watch.on_hook.set(Arc::new(move |h| {
        let sid = match &h {
            CiHook::Failed { session, .. }
            | CiHook::Passed { session, .. }
            | CiHook::PrMerged { session, .. }
            | CiHook::PrClosed { session, .. } => session.clone(),
        };
        assert!(hook_shared.store().summary(&sid).unwrap().is_some());
        let tag = match h {
            CiHook::Failed { pr, failed, .. } => format!("failed:{pr:?}:{}", failed.join(",")),
            CiHook::Passed { pr, .. } => format!("passed:{pr:?}"),
            CiHook::PrMerged { pr, .. } => format!("merged:{pr}"),
            CiHook::PrClosed { pr, .. } => format!("closed:{pr}"),
        };
        th.lock().unwrap().push(tag);
    }));
    let trunk_running = Ci {
        state: CiState::Running,
        branch: "main".into(),
        commit: "t1".into(),
        failed: Vec::new(),
        url: "https://gh/runs/10".into(),
        since_ms: 1,
        pr: None,
    };
    watch.shared.store().keep_ci(&session, &trunk_running, &home).unwrap();
    let trunk_failed = Ci { state: CiState::Failed, failed: vec!["test".into()], ..trunk_running.clone() };
    watch.heard(&session, "t1", Some(&trunk_failed));

    let trunk_running2 = Ci { commit: "t2".into(), ..trunk_running.clone() };
    watch.shared.store().keep_ci(&session, &trunk_running2, &home).unwrap();
    let trunk_passed = Ci { state: CiState::Passed, ..trunk_running2 };
    watch.heard(&session, "t2", Some(&trunk_passed));

    let appeared_passed = Ci { state: CiState::Passed, commit: "t3".into(), ..trunk_running };
    watch.appeared(&session, &appeared_passed, &home);
    assert_eq!(*trunk_hooks.lock().unwrap(), vec!["failed:None:test", "passed:None", "passed:None"]);

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn multi_repo_pr_watch_keeps_same_number_prs_distinct_and_hands_off_on_merge() {
    let home = std::env::temp_dir().join(format!("icebow-pr-watch-multi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let ws = home.join("115");
    let repo_a = ws.join("115Lab");
    let repo_b = home.join("Portkey");
    for (repo, slug) in [(&repo_a, "tacshi/115Lab"), (&repo_b, "tacshi/Portkey")] {
        std::fs::create_dir_all(repo).unwrap();
        let init = std::process::Command::new("git").arg("-C").arg(repo).args(["init", "--quiet"]).output().unwrap();
        assert!(init.status.success());
        let remote = std::process::Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["remote", "add", "origin", &format!("https://github.com/{slug}.git")])
            .output()
            .unwrap();
        assert!(remote.status.success());
    }
    let shared = Shared::open(&home).unwrap();
    let session = {
        let mut store = shared.store();
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let p_ws = icebow_proto::Project {
            id: icebow_proto::ProjectId("p1".into()),
            name: "115".into(),
            path: ws.to_string_lossy().into(),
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
        let p_b = icebow_proto::Project {
            id: icebow_proto::ProjectId("p2".into()),
            name: "Portkey".into(),
            path: repo_b.to_string_lossy().into(),
            repository: true,
            github: true,
            github_repo: Some("tacshi/Portkey".into()),
            forge: Some(icebow_proto::ForgeKind::GitHub),
            forge_host: None,
            forge_repo: Some("tacshi/Portkey".into()),
            branch: None,
            added_ms: 0,
            logo: None,
            managed: false,
        };
        let Ok(icebow_proto::Event::Session { session, .. }) =
            store.start("Multi repo PRs", "Starting", &[p_ws, p_b], taken, None)
        else {
            panic!("expected session")
        };
        session.id
    };
    let watch = CiWatch::new(shared.clone(), ForgeRegistry::open(&home));

    // Attach PR #3 in 115Lab (nested under non-git folder `115`), then PR #3 in Portkey.
    watch.attach_pr_for_session(&session, 3, "https://github.com/tacshi/115Lab/pull/3", "shaA", &repo_a, None);
    watch.attach_pr_for_session(&session, 3, "https://github.com/tacshi/Portkey/pull/3", "shaB", &repo_b, None);

    let summary = shared.store().summary(&session).unwrap().unwrap();
    assert_eq!(summary.links.len(), 2, "both repos' PR #3 must remain linked");
    let rec = shared.store().pr_watch(&session).unwrap().expect("active pr_watch");
    assert_eq!(rec.repo, "tacshi/Portkey");

    // Merging Portkey #3 must NOT settle the session while 115Lab #3 is open, and must hand
    // off pr_watch to 115Lab #3.
    let settled = Mutex::new(Vec::new());
    let merged = PrSnapshot {
        number: 3,
        state: "MERGED".into(),
        url: "https://github.com/tacshi/Portkey/pull/3".into(),
        head_sha: "shaB".into(),
        base_branch: "main".into(),
        mergeable: Mergeability::Mergeable,
        review_decision: ReviewDecision::None,
        viewer: "tacshi".into(),
        checks: Vec::new(),
        checks_unread: false,
        remarks: Vec::new(),
    };
    watch.apply_pr_snapshot(&session, &rec, &merged, &|_, _| {}, &|s| settled.lock().unwrap().push(s), &|_| {});

    assert!(settled.lock().unwrap().is_empty(), "session must not settle while 115Lab #3 stays open");
    let handed = shared.store().pr_watch(&session).unwrap().expect("pr_watch should hand off to 115Lab #3");
    assert_eq!(handed.repo, "tacshi/115Lab");
    assert_eq!(handed.state.number, 3);
    let after = shared.store().summary(&session).unwrap().unwrap();
    let states: Vec<(&str, &str)> = after.links.iter().map(|l| (l.repo.as_str(), l.state.as_str())).collect();
    assert_eq!(states, vec![("tacshi/115Lab", "open"), ("tacshi/Portkey", "merged")]);

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn cross_repo_pr_outside_session_folders_links_and_receives_watch_handoff() {
    let home = std::env::temp_dir().join(format!("icebow-pr-watch-cross-repo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    let ws = home.join("115");
    let repo_a = ws.join("115Lab");
    std::fs::create_dir_all(&repo_a).unwrap();
    let init = std::process::Command::new("git").arg("-C").arg(&repo_a).args(["init", "--quiet"]).output().unwrap();
    assert!(init.status.success());
    let remote = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo_a)
        .args(["remote", "add", "origin", "https://github.com/tacshi/115Lab.git"])
        .output()
        .unwrap();
    assert!(remote.status.success());

    let shared = Shared::open(&home).unwrap();
    // Session ONLY has project `115` — `tacshi/Portkey` is NOT in session folders or host projects.
    let session = {
        let mut store = shared.store();
        let taken = crate::store::Taken { agent: "Antigravity", choice: "agy", hops: 0 };
        let p_ws = icebow_proto::Project {
            id: icebow_proto::ProjectId("p1".into()),
            name: "115".into(),
            path: ws.to_string_lossy().into(),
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
        let Ok(icebow_proto::Event::Session { session, .. }) =
            store.start("Cross repo PRs", "Starting", &[p_ws], taken, None)
        else {
            panic!("expected session")
        };
        session.id
    };
    let watch = CiWatch::new(shared.clone(), ForgeRegistry::open(&home));

    watch.attach_pr_for_session(&session, 151, "https://github.com/tacshi/115Lab/pull/151", "72ec6f9", &repo_a, None);
    watch.link_pr_for_session(
        &session,
        &GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 4,
            title: "JDesire v2 signing".into(),
            url: "https://github.com/tacshi/Portkey/pull/4".into(),
            state: "open".into(),
            repo: "tacshi/Portkey".into(),
            head_sha: Some("e8daac9".into()),
            draft: false,
            ..GitHubLink::default()
        },
        None,
        None,
    );

    let summary = shared.store().summary(&session).unwrap().unwrap();
    assert_eq!(summary.links.len(), 2);
    assert!(summary.links.iter().any(|l| l.repo == "tacshi/115Lab" && l.number == 151));
    assert!(summary.links.iter().any(|l| l.repo == "tacshi/Portkey" && l.number == 4));

    // Watch `115Lab#151`, then merge it: PR Watch must hand off to `tacshi/Portkey#4` even
    // though `Portkey` has no local folder in `session.folders`.
    watch.attach_pr_for_session(&session, 151, "https://github.com/tacshi/115Lab/pull/151", "72ec6f9", &repo_a, None);
    let rec = shared.store().pr_watch(&session).unwrap().expect("active pr_watch");
    assert_eq!(rec.repo, "tacshi/115Lab");

    let settled = Mutex::new(Vec::new());
    let merged = PrSnapshot {
        number: 151,
        state: "MERGED".into(),
        url: "https://github.com/tacshi/115Lab/pull/151".into(),
        head_sha: "72ec6f9".into(),
        base_branch: "main".into(),
        mergeable: Mergeability::Mergeable,
        review_decision: ReviewDecision::None,
        viewer: "tacshi".into(),
        checks: Vec::new(),
        checks_unread: false,
        remarks: Vec::new(),
    };
    watch.apply_pr_snapshot(&session, &rec, &merged, &|_, _| {}, &|s| settled.lock().unwrap().push(s), &|_| {});

    assert!(settled.lock().unwrap().is_empty(), "session must stay unsettled while Portkey #4 is open");
    let handed = shared.store().pr_watch(&session).unwrap().expect("pr_watch should hand off to Portkey #4");
    assert_eq!(handed.repo, "tacshi/Portkey");
    assert_eq!(handed.state.number, 4);

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn fix_ci_is_not_reoffered_for_same_head_when_more_checks_fail_after_dismiss() {
    let home = std::env::temp_dir().join(format!("icebow-pr-watch-fix-ci-once-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let session = {
        let mut store = shared.store();
        let taken = crate::store::Taken { agent: "Antigravity", choice: "agy", hops: 0 };
        let Ok(icebow_proto::Event::Session { session, .. }) = store.start("Fix PR CI", "Starting", &[], taken, None)
        else {
            panic!("expected session")
        };
        session.id
    };
    let watch = CiWatch::new(shared.clone(), ForgeRegistry::open(&home));

    // Seed PR #5 at sha1 and save to store.
    let (seeded, _) = evaluate_pr_watch(&PrWatchRecord::default(), &snap("sha1"));
    shared.store().save_pr_watch(&session, Some(&seeded), None).unwrap();

    // Poll 1: browser + Security audit fail while audit is still running -> Fix CI card offered.
    let mut poll1 = snap("sha1");
    poll1.checks = vec![
        CheckItem {
            name: "browser".into(),
            status: "completed".into(),
            conclusion: "failure".into(),
            url: "https://gh/r/1".into(),
            ..Default::default()
        },
        CheckItem {
            name: "Security audit".into(),
            status: "completed".into(),
            conclusion: "failure".into(),
            url: "https://gh/r/2".into(),
            ..Default::default()
        },
        CheckItem { name: "audit".into(), status: "in_progress".into(), ..Default::default() },
    ];
    watch.apply_pr_snapshot(&session, &seeded, &poll1, &|_, _| {}, &|_| {}, &|_| {});
    let after_poll1 = shared.store().pr_watch(&session).unwrap().unwrap();
    assert_eq!(
        after_poll1.state.pending_offer,
        Some(PrOffer::FixCi { failed: vec!["browser".into(), "Security audit".into()], url: "https://gh/r/1".into() })
    );

    // User clicks "Fix CI" once (dismisses the offer and starts fixing).
    watch.dismiss_pr_offer(&session).unwrap();
    let after_click = shared.store().pr_watch(&session).unwrap().unwrap();
    assert_eq!(after_click.state.pending_offer, None);
    assert!(after_click.fix_ci_dismissed);

    // Poll 2: `audit` finishes failing on the SAME sha1 while agent is already fixing CI.
    let mut poll2 = poll1.clone();
    poll2.checks[2].status = "completed".into();
    poll2.checks[2].conclusion = "failure".into();
    poll2.checks[2].url = "https://gh/r/3".into();
    watch.apply_pr_snapshot(&session, &after_click, &poll2, &|_, _| {}, &|_| {}, &|_| {});
    let after_poll2 = shared.store().pr_watch(&session).unwrap().unwrap();
    assert_eq!(
        after_poll2.state.pending_offer, None,
        "Fix CI must not re-prompt on the same head SHA after the user already clicked it once"
    );
    assert!(after_poll2.seen_failed_checks.contains(&"audit".to_owned()));

    // Poll 3: agent pushes a new commit sha2 which fails a check -> Fix CI IS offered again.
    let mut poll3 = snap("sha2");
    poll3.checks.push(CheckItem {
        name: "audit".into(),
        status: "completed".into(),
        conclusion: "failure".into(),
        url: "https://gh/r/4".into(),
        ..Default::default()
    });
    watch.apply_pr_snapshot(&session, &after_poll2, &poll3, &|_, _| {}, &|_| {}, &|_| {});
    let after_poll3 = shared.store().pr_watch(&session).unwrap().unwrap();
    assert!(!after_poll3.fix_ci_dismissed);
    assert_eq!(
        after_poll3.state.pending_offer,
        Some(PrOffer::FixCi { failed: vec!["audit".into()], url: "https://gh/r/4".into() })
    );

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn fix_ci_merges_failed_checks_while_pending_and_clears_when_rerun_passes() {
    let home = std::env::temp_dir().join(format!("icebow-pr-watch-fix-ci-merge-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let shared = Shared::open(&home).unwrap();
    let session = {
        let mut store = shared.store();
        let taken = crate::store::Taken { agent: "Antigravity", choice: "agy", hops: 0 };
        let Ok(icebow_proto::Event::Session { session, .. }) =
            store.start("Merge failed checks", "Starting", &[], taken, None)
        else {
            panic!("expected session")
        };
        session.id
    };
    let watch = CiWatch::new(shared.clone(), ForgeRegistry::open(&home));

    let (seeded, _) = evaluate_pr_watch(&PrWatchRecord::default(), &snap("sha1"));
    shared.store().save_pr_watch(&session, Some(&seeded), None).unwrap();

    let mut poll1 = snap("sha1");
    poll1.checks = vec![
        CheckItem {
            name: "browser".into(),
            status: "completed".into(),
            conclusion: "failure".into(),
            url: "https://gh/r/1".into(),
            ..Default::default()
        },
        CheckItem { name: "audit".into(), status: "in_progress".into(), ..Default::default() },
    ];
    watch.apply_pr_snapshot(&session, &seeded, &poll1, &|_, _| {}, &|_| {}, &|_| {});
    let after_poll1 = shared.store().pr_watch(&session).unwrap().unwrap();

    // While the Fix CI offer is still pending (not clicked yet), a second check fails -> merged.
    let mut poll2 = poll1.clone();
    poll2.checks[1].status = "completed".into();
    poll2.checks[1].conclusion = "failure".into();
    poll2.checks[1].url = "https://gh/r/2".into();
    watch.apply_pr_snapshot(&session, &after_poll1, &poll2, &|_, _| {}, &|_| {}, &|_| {});
    let after_poll2 = shared.store().pr_watch(&session).unwrap().unwrap();
    assert_eq!(
        after_poll2.state.pending_offer,
        Some(PrOffer::FixCi { failed: vec!["browser".into(), "audit".into()], url: "https://gh/r/1".into() })
    );

    // In-place re-run makes all checks green -> stale Fix CI offer clears automatically.
    let mut poll3 = snap("sha1");
    poll3.checks = vec![
        CheckItem {
            name: "browser".into(),
            status: "completed".into(),
            conclusion: "success".into(),
            ..Default::default()
        },
        CheckItem {
            name: "audit".into(),
            status: "completed".into(),
            conclusion: "success".into(),
            ..Default::default()
        },
    ];
    watch.apply_pr_snapshot(&session, &after_poll2, &poll3, &|_, _| {}, &|_| {}, &|_| {});
    let after_poll3 = shared.store().pr_watch(&session).unwrap().unwrap();
    assert_eq!(after_poll3.state.pending_offer, None);

    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn reconcile_running_ci_reflects_in_place_github_reruns_on_same_head() {
    let failed = Ci {
        state: CiState::Failed,
        branch: "feat".into(),
        commit: "sha1".into(),
        failed: vec!["audit".into()],
        url: "https://gh/runs/1".into(),
        since_ms: 1,
        pr: Some(icebow_proto::PullRequest { number: 5, url: "https://gh/pr/5".into() }),
    };
    let mut rerunning = snap("sha1");
    rerunning.number = 5;
    rerunning.checks.push(CheckItem {
        name: "audit".into(),
        status: "in_progress".into(),
        url: "https://gh/runs/2".into(),
        ..Default::default()
    });
    let settled_run = reconcile_running_ci(&failed, &rerunning).expect("changed").expect("Ci present");
    assert_eq!(settled_run.state, CiState::Running);
    assert!(settled_run.failed.is_empty());

    let mut passed = snap("sha1");
    passed.number = 5;
    passed.checks.push(CheckItem {
        name: "audit".into(),
        status: "completed".into(),
        conclusion: "success".into(),
        url: "https://gh/runs/2".into(),
        ..Default::default()
    });
    let settled_pass = reconcile_running_ci(&failed, &passed).expect("changed").expect("Ci present");
    assert_eq!(settled_pass.state, CiState::Passed);
    assert!(settled_pass.failed.is_empty());
}

fn check(name: &str, conclusion: &str) -> CheckItem {
    let status = if conclusion.is_empty() { "in_progress" } else { "completed" };
    CheckItem { name: name.into(), status: status.into(), conclusion: conclusion.into(), ..Default::default() }
}

fn checked(head: &str, checks: &[(&str, &str)]) -> PrSnapshot {
    PrSnapshot { checks: checks.iter().map(|(name, went)| check(name, went)).collect(), ..snap(head) }
}

/// A host whose one session follows open PR #42 of `ada/icebow`, which waits to merge at `sha1`.
struct Merging {
    home: PathBuf,
    shared: Arc<Shared>,
    watch: Arc<CiWatch>,
    session: SessionId,
}

impl Merging {
    fn new(name: &str) -> Self {
        let home = std::env::temp_dir().join(format!("icebow-auto-merge-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        for args in [&["init", "--quiet"][..], &["remote", "add", "origin", "https://github.com/ada/icebow.git"]] {
            assert!(std::process::Command::new("git").arg("-C").arg(&home).args(args).status().unwrap().success());
        }
        let shared = Shared::open(&home).unwrap();
        let taken = crate::store::Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let started = shared.store().start("Fix the tides", "Starting", &[], taken, None);
        let Ok(icebow_proto::Event::Session { session, .. }) = started else { panic!("expected session") };
        let watch = CiWatch::new(shared.clone(), ForgeRegistry::open(&home));
        let it = Self { home, shared, watch, session: session.id };
        it.link(42);
        it.agree("sha1").unwrap();
        it
    }

    fn link(&self, number: u64) {
        let url = format!("https://github.com/ada/icebow/pull/{number}");
        self.watch.attach_pr_for_session(&self.session, number, &url, "sha1", &self.home, None);
    }

    fn agree(&self, head: &str) -> Result<()> {
        let agreed = icebow_proto::AutoMerge { head_sha: head.into(), method: icebow_proto::MergeMethod::Rebase };
        self.watch.set_auto_merge(&self.session, &self.home, 42, agreed)
    }

    fn state(&self) -> PrWatchState {
        self.shared.store().pr_watch(&self.session).unwrap().expect("a watch").state
    }

    /// One poll that finds `now`, `after` seconds from `start`.
    fn poll(&self, now: &PrSnapshot, start: Instant, after: u64) -> Option<Merge> {
        let previous = self.shared.store().pr_watch(&self.session).unwrap().unwrap();
        self.watch.apply_pr_snapshot(&self.session, &previous, now, &|_, _| {}, &|_| {}, &|_| {});
        self.watch.auto_merge_step(&self.session, now, start + Duration::from_secs(after))
    }
}

impl Drop for Merging {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

#[test]
fn an_agreed_pull_request_merges_once_when_every_check_has_passed_and_stayed_so() {
    let (it, start) = (Merging::new("passes"), Instant::now());
    assert!(it.poll(&snap("sha1"), start, 0).is_none(), "no checks yet are not checks that passed");
    assert!(it.poll(&checked("sha1", &[("Mac", "success"), ("Windows", "")]), start, 20).is_none());

    let build = checked("sha1", &[("Mac", "success"), ("Windows", "skipped")]);
    assert!(it.poll(&build, start, 40).is_none());
    let deploy = checked("sha1", &[("Mac", "success"), ("Windows", "skipped"), ("Deploy", "")]);
    assert!(it.poll(&deploy, start, 60).is_none(), "a job that waited for the others only shows up now");

    let passed = checked("sha1", &[("Mac", "success"), ("Windows", "skipped"), ("Deploy", "success")]);
    assert!(it.poll(&passed, start, 80).is_none());
    assert!(it.poll(&passed, start, 81).is_none(), "a poll right after proves nothing");
    let merge = it.poll(&passed, start, 95).expect("it merges");
    assert_eq!((merge.number, merge.head_sha.as_str()), (42, "sha1"));
    assert_eq!((merge.method, &merge.folder), (icebow_proto::MergeMethod::Rebase, &it.home));

    assert!(it.poll(&passed, start, 200).is_none(), "it is merged once");
    assert!(it.watch.cancel_auto_merge(&it.session, 42).is_err(), "too late to say it was cancelled");

    it.watch.auto_merge_ended(&it.session, 42, Err(anyhow::anyhow!("2 approvals are required")));
    let state = it.state();
    assert_eq!(state.auto_merge, None);
    let why = icebow_proto::AutoMergeStop::Refused { why: "2 approvals are required".into() };
    assert_eq!(state.auto_merge_stopped, Some(why));
    assert!(it.poll(&passed, start, 300).is_none(), "a refused merge is not tried again");
}

#[test]
fn an_agreed_merge_is_given_up_at_what_the_person_did_not_agree_to() {
    use icebow_proto::AutoMergeStop as Stop;
    let green = [("Mac", "success")];
    let cases = [
        (
            "failed",
            checked("sha1", &[("Mac", ""), ("Windows", "failure")]),
            Stop::ChecksFailed { checks: vec!["Windows".into()] },
        ),
        ("cancelled", checked("sha1", &[("Mac", "cancelled")]), Stop::ChecksFailed { checks: vec!["Mac".into()] }),
        ("pushed", checked("sha2", &green), Stop::NewCommit { head_sha: "sha2".into() }),
        (
            "conflicts",
            PrSnapshot { mergeable: Mergeability::Conflicting, ..checked("sha1", &green) },
            Stop::Conflicts { base: "main".into() },
        ),
        (
            "changes",
            PrSnapshot { review_decision: ReviewDecision::ChangesRequested, ..checked("sha1", &green) },
            Stop::ChangesRequested,
        ),
    ];
    for (name, now, why) in cases {
        let (it, start) = (Merging::new(name), Instant::now());
        assert!(it.poll(&checked("sha1", &[("Mac", "")]), start, 0).is_none());
        assert!(it.poll(&now, start, 20).is_none(), "{name}");
        let state = it.state();
        assert_eq!((state.auto_merge, state.auto_merge_stopped), (None, Some(why)), "{name}");
        let passed = checked(&now.head_sha, &green);
        assert!(it.poll(&passed, start, 40).is_none() && it.poll(&passed, start, 60).is_none(), "{name}: for good");
    }

    // What only takes longer is waited for.
    let (it, start) = (Merging::new("waits"), Instant::now());
    for now in [
        PrSnapshot { mergeable: Mergeability::Unknown, ..checked("sha1", &green) },
        PrSnapshot { review_decision: ReviewDecision::ReviewRequired, ..checked("sha1", &green) },
    ] {
        assert!(it.poll(&now, start, 0).is_none() && it.poll(&now, start, 60).is_none());
        assert!(it.state().auto_merge.is_some());
    }
}

#[test]
fn cancelling_an_agreed_merge_holds_and_its_watch_stays_on_it_until_then() {
    let (it, start) = (Merging::new("cancel"), Instant::now());
    let passed = checked("sha1", &[("Mac", "success")]);

    // Another pull request the agent opens meanwhile does not take the watch away.
    it.link(43);
    assert_eq!(it.state().number, 42);
    assert!(it.watch.configure_pr_watch(&it.session, Some(43), None, true).is_err());
    assert!(it.watch.configure_pr_watch(&it.session, None, None, false).is_err());
    it.watch.landed(&it.session);
    assert!(it.state().auto_merge.is_some());

    // Cancelled while a poll was under way, which then keeps what it read before.
    assert!(it.poll(&passed, start, 0).is_none());
    let before = it.shared.store().pr_watch(&it.session).unwrap().unwrap();
    it.watch.cancel_auto_merge(&it.session, 42).unwrap();
    let mut found = passed.clone();
    found.remarks.push(PrRemark { id: "c1".into(), author: "bob".into(), body: "Nice".into(), ..Default::default() });
    it.watch.apply_pr_snapshot(&it.session, &before, &found, &|_, _| {}, &|_| {}, &|_| {});
    assert_eq!(it.state().auto_merge, None);
    assert!(it.watch.auto_merge_step(&it.session, &found, start + Duration::from_secs(60)).is_none());

    it.watch.configure_pr_watch(&it.session, Some(43), None, true).unwrap();
    assert_eq!(it.state().number, 43);
    assert!(it.agree("").is_err(), "a merge names its commit");
    it.agree("sha1").unwrap();
    assert_eq!(it.state().number, 42);
}
