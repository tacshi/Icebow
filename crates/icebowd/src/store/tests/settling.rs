//! When a session is done with, and what takes it up again.

use super::*;

#[test]
fn a_session_waits_to_settle_on_the_branch_it_last_left_in_each_repository_it_changed() {
    let (folder, mut store) = fresh("landing");
    let session = begun(&mut store, "Fix the tides").id;
    let kept = |position: u32, path: &str| Kept {
        position,
        name: path.to_owned(),
        path: PathBuf::from(path),
        before: "b".to_owned(),
        after: None,
        shown: None,
        files: 0,
    };
    let left = |files: u32, branch: Option<&str>, head: &str| Left {
        after: "a".to_owned(),
        files,
        branch: branch.map(str::to_owned),
        head: branch.map(|_| head.to_owned()),
    };
    store.keep_before(&session, 1, None, &kept(0, "/code/web")).unwrap();
    store.keep_before(&session, 1, None, &kept(1, "/code/docs")).unwrap();
    store.keep_after(&session, 1, 0, &left(2, Some("tide-fix"), "c1")).unwrap();
    store.keep_after(&session, 1, 1, &left(0, Some("notes"), "d1")).unwrap();
    assert!(store.unsettled().unwrap().is_empty(), "a running session is not waiting to settle");
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    assert_eq!(store.unsettled().unwrap(), std::slice::from_ref(&session));
    let landings = store.landings(&session).unwrap();
    assert_eq!(landings, [Landing { path: "/code/web".into(), branch: "tide-fix".into(), head: "c1".into() }]);
    store.keep_before(&session, 2, None, &kept(0, "/code/web")).unwrap();
    store.keep_after(&session, 2, 0, &left(0, Some("tide-fix"), "c2")).unwrap();
    assert_eq!(store.landings(&session).unwrap()[0].head, "c2");
    store.settled(&session).unwrap();
    assert!(store.unsettled().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_settled_session_taken_up_again_stays_done_until_a_later_turn_leaves_work() {
    let (folder, mut store) = fresh("settled-again");
    let session = begun(&mut store, "Fix the tides").id;
    let kept = Kept {
        position: 0,
        name: "web".into(),
        path: "/code/web".into(),
        before: "b".into(),
        after: None,
        shown: None,
        files: 0,
    };
    let left = |files: u32, head: &str| Left {
        after: "a".into(),
        files,
        branch: Some("tide-fix".into()),
        head: Some(head.into()),
    };
    store.keep_before(&session, 1, None, &kept).unwrap();
    store.keep_after(&session, 1, 0, &left(2, "c1")).unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    store.settled(&session).unwrap();
    let asked =
        |text: &str| Item::Said { delivery: None, text: text.into(), about: Vec::new(), from: None, files: Vec::new() };
    let taken = || Taken { agent: "", choice: "", hops: 0 };
    store.again(&session, asked("What did you change?"), "Starting", taken(), None).unwrap();
    let turn = store.turn(&session).unwrap();
    store.keep_before(&session, turn, None, &kept).unwrap();
    store.keep_after(&session, turn, 0, &left(0, "c1")).unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    assert!(store.unsettled().unwrap().is_empty(), "what it left had landed: it stays done");
    store.again(&session, asked("Fix Monday too"), "Starting", taken(), None).unwrap();
    let turn = store.turn(&session).unwrap();
    store.keep_before(&session, turn, None, &kept).unwrap();
    store.keep_after(&session, turn, 0, &left(1, "c2")).unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    assert_eq!(store.unsettled().unwrap(), [session], "new work waits to land, and settles once it does");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn manual_settle_handles_nonstandard_stopped_state_and_reemits_when_already_settled() {
    let (folder, mut store) = fresh("settle-stopped-desync");
    let Event::Session { session, .. } =
        store.start("Fix W1174", "Running", &[], Taken { agent: "agy", choice: "auto", hops: 0 }, None).unwrap()
    else {
        panic!("expected session");
    };
    let id = store.row(&session.id).unwrap();

    // 1. A non-'running'/'waiting' DB state string renders as SessionState::Stopped in summary(),
    // so manual settling must still commit settled = 1 and normalize state to 'stopped'.
    store.db.execute("UPDATE sessions SET state = 'interrupted' WHERE id = ?1", [id]).unwrap();
    let before = store.summary(&session.id).unwrap().unwrap();
    assert_eq!(before.state, SessionState::Stopped);
    assert!(!before.settled);

    let settled_ev = store.settled(&session.id).unwrap().expect("must settle any SessionState::Stopped row");
    let Event::Session { session: after, .. } = settled_ev else { panic!("expected session event") };
    assert!(after.settled);
    assert_eq!(after.state, SessionState::Stopped);

    // 2. Explicit manual settle (`settle_explicit`) on a session already marked settled = 1 in SQLite
    // must still emit an Event::Session so a desynced UI reconciles immediately instead of staying stuck in Done.
    let resync_ev = store
        .settle_explicit(&session.id)
        .unwrap()
        .expect("explicit settle on already-settled session must emit reconciling Event::Session");
    let Event::Session { session: resynced, .. } = resync_ev else { panic!("expected session event") };
    assert!(resynced.settled);

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn continuing_a_settled_session_ignores_pre_settle_branches_and_pull_requests() {
    let (folder, mut store) = fresh("continued-settled-stays-done");
    let session = begun(&mut store, "Fix the tides").id;
    let kept = Kept {
        position: 0,
        name: "web".into(),
        path: "/code/web".into(),
        before: "b".into(),
        after: None,
        shown: None,
        files: 0,
    };
    let left = |files: u32, branch: Option<&str>, head: Option<&str>| Left {
        after: "a".into(),
        files,
        branch: branch.map(str::to_owned),
        head: head.map(str::to_owned),
    };
    let asked =
        |text: &str| Item::Said { delivery: None, text: text.into(), about: Vec::new(), from: None, files: Vec::new() };
    let taken = || Taken { agent: "", choice: "", hops: 0 };

    // Turn 1: branch commit c1 + linked PR #42, then merged & settled.
    store.keep_before(&session, 1, None, &kept).unwrap();
    store.keep_after(&session, 1, 0, &left(2, Some("tide-fix"), Some("c1"))).unwrap();
    store
        .link_github_item(
            &session,
            &icebow_proto::GitHubLink {
                kind: icebow_proto::GitHubKind::PullRequest,
                repo: "ada/storefront".into(),
                number: 42,
                title: "Fix the tides".into(),
                url: "https://github.com/ada/storefront/pull/42".into(),
                state: "merged".into(),
                head_sha: Some("c1".into()),
                draft: false,
                ..icebow_proto::GitHubLink::default()
            },
        )
        .unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    store.settled(&session).unwrap();

    // Turn 2: continue settled session and edit files on trunk (branch = None, e.g. after worktree tidy).
    // Must stay Done: must NOT fall back to turn 1's merged branch or old merged PR #42.
    store.again(&session, asked("Also update docs on main"), "Starting", taken(), None).unwrap();
    let turn = store.turn(&session).unwrap();
    store.keep_before(&session, turn, None, &kept).unwrap();
    store.keep_after(&session, turn, 0, &left(1, None, None)).unwrap();
    store.settle(&session, SessionState::Done, "Updated docs.").unwrap();
    let summary = store.summary(&session).unwrap().unwrap();
    assert!(!summary.settled && summary.state == SessionState::Done);
    assert!(store.landings(&session).unwrap().is_empty(), "old merged branch must not be re-checked");
    assert!(!store.unsettled_pull_links_merged(&session), "old merged PR must not auto-settle reopened session");
    assert!(store.all_pull_links_merged(&session), "tidy still sees all historical PR links merged");
    assert!(store.open_pull_links(&session).is_empty());

    // Turn 3: uncommitted edit while HEAD is still on the pre-settle commit c1.
    // Must NOT treat old commit c1 as a new landing.
    store.again(&session, asked("Tweak formatting"), "Starting", taken(), None).unwrap();
    let turn = store.turn(&session).unwrap();
    store.keep_before(&session, turn, None, &kept).unwrap();
    store.keep_after(&session, turn, 0, &left(1, Some("tide-fix"), Some("c1"))).unwrap();
    store.settle(&session, SessionState::Done, "Formatted.").unwrap();
    assert!(store.landings(&session).unwrap().is_empty(), "pre-settle commit c1 must not trigger landing");

    // Turn 4: new commit c2 on a branch DOES register as a fresh landing waiting to merge.
    store.again(&session, asked("Commit the fix"), "Starting", taken(), None).unwrap();
    let turn = store.turn(&session).unwrap();
    store.keep_before(&session, turn, None, &kept).unwrap();
    store.keep_after(&session, turn, 0, &left(1, Some("tide-fix-2"), Some("c2"))).unwrap();
    store.settle(&session, SessionState::Done, "Committed.").unwrap();
    assert_eq!(
        store.landings(&session).unwrap(),
        [Landing { path: "/code/web".into(), branch: "tide-fix-2".into(), head: "c2".into() }]
    );

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn reopened_settled_session_only_settles_on_post_settle_pull_request_merges() {
    let (folder, mut store) = fresh("reopened-pr-links");
    let session = begun(&mut store, "Review PR 10").id;
    let asked =
        |text: &str| Item::Said { delivery: None, text: text.into(), about: Vec::new(), from: None, files: Vec::new() };
    let taken = || Taken { agent: "", choice: "", hops: 0 };
    let pr = |number: u64, state: &str, sha: &str| icebow_proto::GitHubLink {
        kind: icebow_proto::GitHubKind::PullRequest,
        repo: "ada/storefront".into(),
        number,
        title: format!("PR {number}"),
        url: format!("https://github.com/ada/storefront/pull/{number}"),
        state: state.into(),
        head_sha: Some(sha.into()),
        draft: false,
        ..icebow_proto::GitHubLink::default()
    };

    // Turn 1: open PR #10 linked, then manually settled before PR #10 merged.
    let kept = Kept {
        position: 0,
        name: "web".into(),
        path: "/code/web".into(),
        before: "b".into(),
        after: None,
        shown: None,
        files: 0,
    };
    store.keep_before(&session, 1, None, &kept).unwrap();
    store
        .keep_after(
            &session,
            1,
            0,
            &Left { after: "a".into(), files: 1, branch: Some("pr-10".into()), head: Some("sha10".into()) },
        )
        .unwrap();
    store.link_github_item(&session, &pr(10, "open", "sha10")).unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    store.settled(&session).unwrap();

    // Continue session (Turn 2, pure question -> rests in Done).
    store.again(&session, asked("Follow-up question"), "Starting", taken(), None).unwrap();
    store.settle(&session, SessionState::Done, "Answered.").unwrap();
    assert!(store.unsettled().unwrap().is_empty());
    assert!(store.open_pull_links(&session).is_empty(), "pre-settle open PR must not be watched after reopen");

    // When old PR #10 later merges, the badge updates (event emitted), but this reopened session
    // is NOT returned for auto-settling by link or by head commit.
    let (settleable, events) = store
        .update_github_link_state(
            &github_repo("ada/storefront"),
            icebow_proto::GitHubKind::PullRequest,
            10,
            "merged",
            Some("sha10"),
        )
        .unwrap();
    assert!(settleable.is_empty(), "pre-settle PR merge must not auto-settle reopened session");
    assert_eq!(events.len(), 1, "reopened session still receives updated PR state event");
    assert!(
        store.sessions_for_head("sha10").unwrap().is_empty(),
        "pre-settle head commit must not auto-settle reopened session"
    );

    // Linking a brand-new PR #11 on Turn 2 DOES opt the reopened session into watching PR #11.
    store.link_github_item(&session, &pr(11, "open", "sha11")).unwrap();
    assert_eq!(store.unsettled().unwrap(), std::slice::from_ref(&session));
    assert_eq!(store.open_pull_links(&session), vec![(github_repo("ada/storefront"), 11)]);
    assert!(!store.unsettled_pull_links_merged(&session));

    let (settleable, _) = store
        .update_github_link_state(
            &github_repo("ada/storefront"),
            icebow_proto::GitHubKind::PullRequest,
            11,
            "merged",
            Some("sha11"),
        )
        .unwrap();
    assert_eq!(settleable, std::slice::from_ref(&session), "post-settle PR merge settles the session");
    assert!(store.unsettled_pull_links_merged(&session));

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn multi_pr_session_waits_for_all_open_prs_before_auto_settling() {
    let (folder, mut store) = fresh("multi-pr-settle");
    let session = begun(&mut store, "Two PRs in one session").id;
    let pr = |number: u64, sha: &str| icebow_proto::GitHubLink {
        kind: icebow_proto::GitHubKind::PullRequest,
        repo: "ada/icebow".into(),
        number,
        title: format!("PR #{number}"),
        url: format!("https://github.com/ada/icebow/pull/{number}"),
        state: "open".into(),
        head_sha: Some(sha.into()),
        draft: false,
        ..icebow_proto::GitHubLink::default()
    };
    store.link_github_item(&session, &pr(388, "sha388")).unwrap();
    store.link_github_item(&session, &pr(391, "sha391")).unwrap();
    store.settle(&session, SessionState::Done, "Opened both PRs.").unwrap();

    // Merging PR #388 updates its state, but does not auto-settle while PR #391 is still open.
    let (settleable, events) = store
        .update_github_link_state(
            &github_repo("ada/icebow"),
            icebow_proto::GitHubKind::PullRequest,
            388,
            "merged",
            Some("sha388"),
        )
        .unwrap();
    assert!(settleable.is_empty(), "session must not settle while PR #391 is still open");
    assert_eq!(events.len(), 1);
    assert_eq!(store.open_pull_links(&session), vec![(github_repo("ada/icebow"), 391)]);

    // Once PR #391 also merges, the session becomes settleable.
    let (settleable, events) = store
        .update_github_link_state(
            &github_repo("ada/icebow"),
            icebow_proto::GitHubKind::PullRequest,
            391,
            "merged",
            Some("sha391"),
        )
        .unwrap();
    assert_eq!(settleable, std::slice::from_ref(&session));
    assert_eq!(events.len(), 1);
    assert!(store.open_pull_links(&session).is_empty());

    let _ = std::fs::remove_dir_all(&folder);
}
