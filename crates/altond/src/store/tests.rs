use alton_proto::{CiState, HostId, Task};

use super::*;

fn said(text: &str) -> (u64, Item) {
    (1, Item::Said { delivery: None, text: text.into(), about: Vec::new(), from: None, files: Vec::new() })
}

fn reply(text: &str) -> (u64, Item) {
    (2, Item::Message { text: text.into(), turn: 1 })
}

#[test]
fn a_session_brought_in_gets_what_its_app_says_later_until_alton_takes_it_up() {
    let folder = std::env::temp_dir().join(format!("alton-store-brought-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let mut store = Store::open(&folder.join("state.sqlite")).unwrap();
    let first = [said("Why does it flake?"), reply("A race.")];
    store
        .bring_in(&Brought {
            title: "Flaky test",
            agent: "Claude Code",
            choice: "claude-agent-acp",
            agent_session: "abc",
            project: ("api", "/code/api"),
            said: &first,
            turns: 1,
            says: "A race.",
            begun_ms: 10,
            touched_ms: 20,
            settled: true,
        })
        .unwrap();
    let session = SessionId("w1".into());
    let summary = store.summary(&session).unwrap().unwrap();
    assert!(summary.settled && summary.state == SessionState::Done);
    assert_eq!(summary.says, "A race.");
    let grown = store.agent_sessions().unwrap()["abc"].clone().expect("its app may go on with it");
    assert_eq!((grown.said, grown.touched_ms), (2, 20));
    let more = [said("Fix it"), reply("Fixed.")];
    let (put, _) = store.bring_more(&session, &more, (1, "Fixed."), 30).unwrap().expect("Alton has not taken it up");
    assert_eq!(put.iter().map(|timed| timed.seq.0).collect::<Vec<_>>(), [3, 4]);
    let summary = store.summary(&session).unwrap().unwrap();
    assert!(!summary.settled && summary.state == SessionState::Done, "news rests done");
    assert_eq!(store.items_after(&session, None).unwrap().len(), 4);
    assert!(store.unsettled().unwrap().is_empty(), "it waits for the person, not for work to land");
    let taken = store.again(
        &session,
        said("Go on").1,
        "",
        Taken { agent: "Claude Code", choice: "claude-agent-acp", hops: 0 },
        None,
    );
    assert!(taken.unwrap().is_some());
    assert_eq!(store.agent_sessions().unwrap()["abc"], None, "once Alton takes it up, it is Alton's");
}

fn fresh(name: &str) -> (PathBuf, Store) {
    let folder = std::env::temp_dir().join(format!("alton-store-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let store = Store::open(&folder.join("state.sqlite")).unwrap();
    (folder, store)
}

fn begun(store: &mut Store, title: &str) -> SessionSummary {
    let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
    let Event::Session { session, .. } = store.start(title, "Starting", &[], taken, None).unwrap() else {
        panic!("a session that starts says so")
    };
    *session
}

#[test]
fn a_claim_belongs_to_one_session_whatever_its_case_and_spacing_until_its_turn_ends() {
    let (folder, mut store) = fresh("claims");
    let (first, second) = (begun(&mut store, "Run the UI tests"), begun(&mut store, "Take screenshots"));
    let Claimed::Taken(Event::Session { session, .. }) = store.claim(&first.id, "iOS  Simulator", "UI tests").unwrap()
    else {
        panic!("what nobody holds is taken")
    };
    assert_eq!(session.claims[0].what, "iOS Simulator");
    assert!(matches!(store.claim(&first.id, "ios simulator", "again").unwrap(), Claimed::Kept));
    let Claimed::By(held) = store.claim(&second.id, " IOS simulator ", "screenshots").unwrap() else {
        panic!("what another session holds is not taken")
    };
    assert_eq!(
        (held.session, held.title.as_str(), held.claim.why.as_str()),
        (first.id.clone(), "Run the UI tests", "UI tests")
    );
    store.settle(&first.id, SessionState::Done, "Done").unwrap();
    assert!(store.claims().unwrap().is_empty(), "a claim ends with its turn");
    assert!(matches!(store.claim(&second.id, "iOS simulator", "screenshots").unwrap(), Claimed::Taken(_)));
    store.settle(&second.id, SessionState::Done, "Done").unwrap();
    assert!(store.claim(&second.id, "iOS simulator", "later").is_err(), "a session holds nothing between turns");
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn what_was_claimed_is_let_go_when_the_host_starts_again() {
    let (folder, mut store) = fresh("claims-restart");
    let working = begun(&mut store, "Push main");
    assert!(matches!(store.claim(&working.id, "pushing main", "release").unwrap(), Claimed::Taken(_)));
    store.interrupt("Interrupted").unwrap();
    assert!(store.claims().unwrap().is_empty());
    assert!(store.summary(&working.id).unwrap().unwrap().claims.is_empty());
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn a_session_named_later_still_says_what_the_person_first_asked() {
    let (folder, mut store) = fresh("asked");
    let session = begun(&mut store, "Make the floating terminal feel like part of the page");
    assert_eq!(session.asked, None, "the title is still what they asked");
    let Some(Event::Session { session, .. }) = store.name(&session.id, "Floating terminal UX").unwrap() else {
        panic!("a session named anew says so")
    };
    assert_eq!(session.title, "Floating terminal UX");
    assert_eq!(session.asked.as_deref(), Some("Make the floating terminal feel like part of the page"));
    let first_file =
        HandedFile { name: "first.png".into(), bytes: 10, at: "0123456789abcdef".into(), place: String::new() };
    let later_file =
        HandedFile { name: "later.png".into(), bytes: 20, at: "fedcba9876543210".into(), place: String::new() };
    store.attach(&session.id, std::slice::from_ref(&first_file)).unwrap();
    store.settle(&session.id, SessionState::Done, "Done").unwrap();
    let follow = Item::Said {
        delivery: None,
        text: "continue".into(),
        about: Vec::new(),
        from: None,
        files: vec![later_file.clone()],
    };
    store.again(&session.id, follow, "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
    store.attach(&session.id, &[later_file]).unwrap();
    let (asked, files) = store.opening(&session.id).unwrap();
    assert_eq!(asked, "Make the floating terminal feel like part of the page");
    assert_eq!(files, vec![first_file]);
    let _ = std::fs::remove_dir_all(&folder);
}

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
        files: 0,
    };
    let left = |files: u32, branch: Option<&str>, head: &str| Left {
        after: "a".to_owned(),
        files,
        branch: branch.map(str::to_owned),
        head: branch.map(|_| head.to_owned()),
    };
    store.keep_before(&session, 1, &kept(0, "/code/web")).unwrap();
    store.keep_before(&session, 1, &kept(1, "/code/docs")).unwrap();
    store.keep_after(&session, 1, 0, &left(2, Some("tide-fix"), "c1")).unwrap();
    store.keep_after(&session, 1, 1, &left(0, Some("notes"), "d1")).unwrap();
    assert!(store.unsettled().unwrap().is_empty(), "a running session is not waiting to settle");
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    assert_eq!(store.unsettled().unwrap(), std::slice::from_ref(&session));
    let landings = store.landings(&session).unwrap();
    assert_eq!(landings, [Landing { path: "/code/web".into(), branch: "tide-fix".into(), head: "c1".into() }]);
    store.keep_before(&session, 2, &kept(0, "/code/web")).unwrap();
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
    let kept =
        Kept { position: 0, name: "web".into(), path: "/code/web".into(), before: "b".into(), after: None, files: 0 };
    let left = |files: u32, head: &str| Left {
        after: "a".into(),
        files,
        branch: Some("tide-fix".into()),
        head: Some(head.into()),
    };
    store.keep_before(&session, 1, &kept).unwrap();
    store.keep_after(&session, 1, 0, &left(2, "c1")).unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    store.settled(&session).unwrap();
    let asked =
        |text: &str| Item::Said { delivery: None, text: text.into(), about: Vec::new(), from: None, files: Vec::new() };
    let taken = || Taken { agent: "", choice: "", hops: 0 };
    store.again(&session, asked("What did you change?"), "Starting", taken(), None).unwrap();
    let turn = store.turn(&session).unwrap();
    store.keep_before(&session, turn, &kept).unwrap();
    store.keep_after(&session, turn, 0, &left(0, "c1")).unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    assert!(store.unsettled().unwrap().is_empty(), "what it left had landed: it stays done");
    store.again(&session, asked("Fix Monday too"), "Starting", taken(), None).unwrap();
    let turn = store.turn(&session).unwrap();
    store.keep_before(&session, turn, &kept).unwrap();
    store.keep_after(&session, turn, 0, &left(1, "c2")).unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    assert_eq!(store.unsettled().unwrap(), [session], "new work waits to land, and settles once it does");
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn checks_of_a_merged_pull_request_change_nothing_whatever_they_say_later() {
    let (folder, mut store) = fresh("merged-checks");
    let session = begun(&mut store, "Fix the tides").id;
    let pr = alton_proto::PullRequest { number: 7, url: "https://github.com/ada/storefront/pull/7".into() };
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
    let pr = alton_proto::PullRequest { number: 183, url: "https://github.com/ada/storefront/pull/183".into() };
    let old = Ci {
        state: CiState::Failed,
        branch: "alton/w1155".into(),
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
        branch: "alton/w1155".into(),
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
fn a_session_says_when_it_began_and_what_runs_in_its_background_until_the_host_restarts() {
    let (folder, mut store) = fresh("tasks");
    let session = begun(&mut store, "Build it");
    assert!(session.created_ms > 0);
    let task = Task {
        id: "bg-1".to_owned(),
        name: "Build the app".to_owned(),
        kind: "shell".to_owned(),
        state: alton_proto::TaskState::Running,
        says: String::new(),
        since_ms: 1,
        ended_ms: 0,
        can_stop: true,
    };
    let Some(Event::Session { session: kept, .. }) =
        store.keep_tasks(&session.id, std::slice::from_ref(&task)).unwrap()
    else {
        panic!("tasks kept change the session")
    };
    assert_eq!((kept.tasks.len(), kept.created_ms), (1, session.created_ms));
    assert!(store.keep_tasks(&session.id, &[task]).unwrap().is_none(), "the same tasks change nothing");
    store.settle(&session.id, SessionState::Done, "Started.").unwrap();
    assert!(store.woke(&session.id, "The build finished").unwrap().is_some());
    assert_eq!(store.summary(&session.id).unwrap().unwrap().state, SessionState::Running);
    store.interrupt("Interrupted").unwrap();
    assert!(store.summary(&session.id).unwrap().unwrap().tasks.is_empty());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_project_carries_when_it_was_added_and_the_branch_last_seen_and_a_switch_is_told_once() {
    let (folder, mut store) = fresh("branches");
    let tide = Folder { path: "/code/tide-tables".into(), repository: true, branch: Some("main".into()), slug: None };
    let Some(Event::Projects { projects, .. }) = store.add_project("tide-tables", &tide).unwrap() else {
        panic!("a project added is told")
    };
    assert_eq!((projects[0].branch.as_deref(), projects[0].added_ms > 0), (Some("main"), true));
    let seen = |branch: Option<&str>| {
        HashMap::from([("/code/tide-tables".to_owned(), Repository { branch: branch.map(str::to_owned), slug: None })])
    };
    assert!(store.branches_seen(seen(Some("main"))).unwrap().is_none(), "the same branch tells nothing");
    let Some(Event::Projects { projects, .. }) = store.branches_seen(seen(Some("tide-fix"))).unwrap() else {
        panic!("a branch switched is told")
    };
    assert_eq!(projects[0].branch.as_deref(), Some("tide-fix"));
    assert_eq!(store.projects().unwrap()[0].branch.as_deref(), Some("tide-fix"));
    assert!(store.branches_seen(seen(Some("tide-fix"))).unwrap().is_none());
    assert!(store.branches_seen(seen(None)).unwrap().is_some(), "a HEAD that cannot be read is told too");
    assert_eq!(store.projects().unwrap()[0].branch, None);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_session_tracks_agents_that_ran_turns_in_order_and_deduplicates() {
    let (folder, mut store) = fresh("agents-history");
    let Event::Session { session, .. } = store
        .start("Switch providers", "Starting", &[], Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap()
    else {
        panic!("expected session");
    };
    assert_eq!(session.agents, vec!["Claude Code"]);

    store.settle(&session.id, SessionState::Done, "Done.").unwrap();
    let said =
        Item::Said { delivery: None, text: "Take over".into(), about: Vec::new(), from: None, files: Vec::new() };
    store
        .again(&session.id, said.clone(), "Starting", Taken { agent: "Antigravity", choice: "agy-acp", hops: 0 }, None)
        .unwrap();
    assert_eq!(store.summary(&session.id).unwrap().unwrap().agents, vec!["Claude Code", "Antigravity"]);

    store.settle(&session.id, SessionState::Done, "Done.").unwrap();
    store
        .again(&session.id, said, "Starting", Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap();
    assert_eq!(
        store.summary(&session.id).unwrap().unwrap().agents,
        vec!["Antigravity", "Claude Code"],
        "returning to an earlier agent moves it to the end without duplicating"
    );
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_session_started_by_another_session_keeps_its_asker_in_summary_and_snapshot() {
    let (folder, mut store) = fresh("asked-by");
    let asker =
        Asker { session: SessionId("w65".into()), title: "Pasted image issue".into(), on: "ROCKYPC".into(), hops: 1 };
    let Event::Session { session, .. } = store
        .start(
            "Verify caret on macOS",
            "Starting",
            &[],
            Taken { agent: "Claude Code", choice: "claude-acp", hops: 1 },
            Some(&asker),
        )
        .unwrap()
    else {
        panic!("expected session");
    };
    assert_eq!(session.from.as_ref(), Some(&asker));
    assert_eq!(store.summary(&session.id).unwrap().unwrap().from.as_ref(), Some(&asker));
    let Event::Snapshot { sessions, .. } = store.snapshot().unwrap() else { panic!("expected snapshot") };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].from.as_ref(), Some(&asker));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn session_children_tracks_local_and_remote_children_without_duplicates() {
    let (folder, mut store) = fresh("session-children");
    let Event::Session { session: parent, .. } = store
        .start("Parent", "Starting", &[], Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap()
    else {
        panic!("expected session");
    };
    let here = HostId(alton_proto::THIS_COMPUTER.to_owned());
    let remote = HostId("peer-1".to_owned());
    let c1 = SessionId("w2".into());
    let c2 = SessionId("w9".into());
    store.add_child(&parent.id, &here, &c1).unwrap();
    store.add_child(&parent.id, &here, &c1).unwrap();
    store.add_child(&parent.id, &remote, &c2).unwrap();
    assert_eq!(store.children(&parent.id).unwrap(), vec![(here, c1), (remote, c2)]);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn has_human_said_distinguishes_agent_only_helpers_from_human_turns() {
    let (folder, mut store) = fresh("human-said");
    let asker = Asker { session: SessionId("w1".into()), title: "Parent".into(), on: "Mac".into(), hops: 1 };
    let Event::Session { session, .. } = store
        .start("Helper", "Starting", &[], Taken { agent: "Claude Code", choice: "claude-acp", hops: 1 }, Some(&asker))
        .unwrap()
    else {
        panic!("expected session");
    };
    let from_agent = Item::Said {
        delivery: None,
        text: "Do the check".into(),
        about: Vec::new(),
        from: Some("Parent on Mac".into()),
        files: Vec::new(),
    };
    store.steer(&session.id, None, &from_agent, 1).unwrap();
    assert!(!store.has_human_said(&session.id).unwrap());

    store.settle(&session.id, SessionState::Done, "Done.").unwrap();
    let from_human =
        Item::Said { delivery: None, text: "Follow up".into(), about: Vec::new(), from: None, files: Vec::new() };
    store
        .again(&session.id, from_human, "Starting", Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap();
    assert!(store.has_human_said(&session.id).unwrap());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn steering_records_the_agents_words_before_what_the_person_said() {
    let (folder, mut store) = fresh("steer-before");
    let Event::Session { session, .. } = store
        .start("Check status", "Starting", &[], Taken { agent: "Antigravity", choice: "antigravity", hops: 0 }, None)
        .unwrap()
    else {
        panic!("expected session");
    };
    let note = Item::Note { text: "Want me to fix it?".into() };
    let reply = Item::Said { delivery: None, text: "Yes".into(), about: Vec::new(), from: None, files: Vec::new() };
    let (recorded, _) = store.steer(&session.id, Some(&note), &reply, 0).unwrap().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0].item, note);
    assert_eq!(recorded[1].item, reply);
    assert!(recorded[0].seq < recorded[1].seq);
    let items = store.items_after(&session.id, None).unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].item, note);
    assert_eq!(items[1].item, reply);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn made_places_does_not_touch_disk_and_resolve_skips_git_slug_when_unneeded() {
    let (folder, mut store) = fresh("made-places-pure");
    let missing = folder.join("nonexistent-repo");
    let project = Project {
        id: ProjectId("p1".into()),
        name: "demo".into(),
        path: missing.to_string_lossy().into_owned(),
        repository: false,
        branch: None,
        github: false,
        goals: Vec::new(),
        github_repo: None,
        added_ms: 0,
    };
    let Event::Session { session, .. } =
        store.start("Ship it", "Starting", &[project], Taken { agent: "a", choice: "auto", hops: 0 }, None).unwrap()
    else {
        panic!("expected session");
    };
    store.settle(&session.id, SessionState::Done, "Done.").unwrap();
    assert!(store.settled(&session.id).unwrap().is_some());

    // `made_places` returns the raw DB row even when the path does not exist on disk.
    let raw = store.made_places(&session.id).unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0].folder, missing);
    assert_eq!(raw[0].branches, vec![session.id.0.clone()]);
    assert!(raw[0].links.is_empty());

    // Resolving filters non-repositories without calling slug_of.
    let mut slug_calls = 0;
    let filtered = raw[0].clone().resolve(
        |_| false,
        |_| {
            slug_calls += 1;
            Some("acme/demo".into())
        },
    );
    assert!(filtered.is_none());
    assert_eq!(slug_calls, 0);

    // Resolving a repository with no repo-qualified links skips slug_of completely.
    let resolved_no_links = raw[0].clone().resolve(
        |_| true,
        |_| {
            slug_calls += 1;
            Some("acme/demo".into())
        },
    );
    assert!(resolved_no_links.is_some());
    assert_eq!(slug_calls, 0);

    // Resolving repo-qualified links invokes slug_of once and matches only the folder's repo.
    let with_links = RawMadePlace {
        links: vec![
            ("acme/demo".into(), 10, "merged".into(), "aaa".into()),
            ("acme/other".into(), 11, "merged".into(), "bbb".into()),
            ("acme/demo".into(), 12, "open".into(), "ccc".into()),
            ("acme/demo".into(), 13, "open".into(), String::new()),
            (String::new(), 14, "merged".into(), "ddd".into()),
        ],
        ..raw[0].clone()
    };
    let resolved = with_links
        .resolve(
            |_| true,
            |_| {
                slug_calls += 1;
                Some("acme/demo".into())
            },
        )
        .unwrap();
    assert_eq!(slug_calls, 1);
    assert_eq!(resolved.merged_prs, vec![(10, "aaa".into()), (14, "ddd".into())]);
    assert_eq!(resolved.open_prs, vec![(12, "ccc".into())]);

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
    let id = row(&session.id).unwrap();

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
fn opening_an_existing_database_migrates_missing_columns_idempotently() {
    let folder = std::env::temp_dir().join(format!("mf-store-migrate-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let db_path = folder.join("state.sqlite");

    // Seed a pre-migration database whose `sessions` lacks `context_usage` and
    // whose `plugin_cursors` lacks `failed_seq` / `failed_attempts`.
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (
                id INTEGER PRIMARY KEY,
                title TEXT NOT NULL,
                state TEXT NOT NULL,
                says TEXT NOT NULL,
                updated_ms INTEGER NOT NULL,
                items INTEGER NOT NULL DEFAULT 0,
                agent_session TEXT,
                settled INTEGER NOT NULL DEFAULT 0,
                next TEXT,
                request TEXT,
                turns INTEGER NOT NULL DEFAULT 0,
                changes TEXT,
                handed TEXT,
                attached TEXT,
                chosen TEXT,
                held TEXT,
                agent TEXT,
                since_ms INTEGER NOT NULL DEFAULT 0,
                archived INTEGER NOT NULL DEFAULT 0,
                agent_choice TEXT,
                hops INTEGER NOT NULL DEFAULT 0,
                created_ms INTEGER NOT NULL DEFAULT 0,
                tasks TEXT,
                ci TEXT,
                ci_folder TEXT,
                ci_told INTEGER NOT NULL DEFAULT 0,
                asked TEXT,
                forks INTEGER NOT NULL DEFAULT 0,
                pr_watch TEXT,
                allowed TEXT,
                paused TEXT,
                agents TEXT,
                asked_by TEXT,
                settled_turns INTEGER,
                role_meta TEXT,
                role_hooks_muted INTEGER,
                pinned INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE plugin_cursors (
                plugin TEXT PRIMARY KEY,
                last_seq INTEGER NOT NULL DEFAULT 0,
                updated_ms INTEGER NOT NULL
            );
            CREATE TABLE session_github_links (
                session_id INTEGER NOT NULL, kind TEXT NOT NULL, repo TEXT NOT NULL, number INTEGER NOT NULL,
                title TEXT NOT NULL, url TEXT NOT NULL, state TEXT NOT NULL, head_sha TEXT,
                draft INTEGER NOT NULL DEFAULT 0, linked_ms INTEGER NOT NULL,
                PRIMARY KEY (session_id, kind, repo, number)
            );
            INSERT INTO sessions (id, title, state, says, updated_ms)
            VALUES (1, 'Existing work', 'done', 'All good', 1000);
            INSERT INTO plugin_cursors (plugin, last_seq, updated_ms)
            VALUES ('ops-pulse', 4, 1000);
            INSERT INTO session_github_links (session_id, kind, repo, number, title, url, state, linked_ms)
            VALUES (1, 'pull_request', 'ada/storefront', 7, 'Old PR', 'https://gh/7', 'merged', 1000);",
        )
        .unwrap();
    }

    // First open migrates missing columns and allows snapshot() to succeed.
    let store = Store::open(&db_path).unwrap();
    let Event::Snapshot { sessions, .. } = store.snapshot().unwrap() else {
        panic!("expected snapshot event");
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].title, "Existing work");
    assert!(sessions[0].context_usage.is_none());
    assert!(sessions[0].draft.is_none());

    let (failed_seq, failed_attempts): (i64, i64) = store
        .db
        .query_row("SELECT failed_seq, failed_attempts FROM plugin_cursors WHERE plugin = 'ops-pulse'", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .unwrap();
    assert_eq!((failed_seq, failed_attempts), (0, 0));
    let linked_turn: i64 = store
        .db
        .query_row("SELECT linked_turn FROM session_github_links WHERE session_id = 1 AND number = 7", [], |r| r.get(0))
        .unwrap();
    assert_eq!(linked_turn, 0);
    drop(store);

    // Reopening the already-migrated database succeeds cleanly (idempotent).
    let reopened = Store::open(&db_path).unwrap();
    let Event::Snapshot { sessions, .. } = reopened.snapshot().unwrap() else {
        panic!("expected snapshot event");
    };
    assert_eq!(sessions.len(), 1);

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn session_draft_persists_skips_noop_preserves_updated_ms_and_bounds_size() {
    let folder = std::env::temp_dir().join(format!("alton-store-draft-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let mut store = Store::open(&folder.join("state.sqlite")).unwrap();
    let Event::Session { session: initial, .. } =
        store.start("Draft work", "Running", &[], Taken { agent: "a", choice: "auto", hops: 0 }, None).unwrap()
    else {
        panic!("expected session event");
    };
    let session = initial.id.clone();
    assert!(initial.draft.is_none());
    let initial_updated = initial.updated_ms;

    // Clearing an already-empty draft is a no-op.
    assert!(store.set_draft(&session, "", "mac-1").unwrap().is_none());

    // First write bumps rev to 1 without bumping session updated_ms.
    let ev = store.set_draft(&session, "commit", "mac-1").unwrap().expect("expected session event");
    let Event::Session { session: updated, .. } = ev else { panic!("expected session event") };
    let draft = updated.draft.as_ref().expect("draft should be present");
    assert_eq!(draft.text, "commit");
    assert_eq!(draft.rev, 1);
    assert_eq!(draft.origin, "mac-1");
    assert_eq!(updated.updated_ms, initial_updated, "draft edits must not reorder session recency");

    // Re-sending identical text is a no-op.
    assert!(store.set_draft(&session, "commit", "mac-1").unwrap().is_none());

    // Updating from another device bumps rev to 2.
    let ev2 = store.set_draft(&session, "commit --amend", "ios-2").unwrap().expect("expected event");
    let Event::Session { session: updated2, .. } = ev2 else { panic!("expected session event") };
    let draft2 = updated2.draft.as_ref().unwrap();
    assert_eq!(draft2.text, "commit --amend");
    assert_eq!(draft2.rev, 2);
    assert_eq!(draft2.origin, "ios-2");

    // Clearing bumps rev to 3 with empty text and origin.
    let ev3 = store.set_draft(&session, "", "").unwrap().expect("expected clear event");
    let Event::Session { session: cleared, .. } = ev3 else { panic!("expected session event") };
    let draft3 = cleared.draft.as_ref().unwrap();
    assert_eq!(draft3.text, "");
    assert_eq!(draft3.rev, 3);
    assert_eq!(draft3.origin, "");

    // Oversized draft is rejected without mutating stored state.
    let huge = "x".repeat(alton_proto::MAX_DRAFT_BYTES + 1);
    assert!(store.set_draft(&session, &huge, "mac-1").is_err());
    assert_eq!(store.summary(&session).unwrap().unwrap().draft.unwrap().rev, 3);

    // Long UTF-8 origin is truncated safely.
    let long_origin = "é".repeat(100);
    let ev4 = store.set_draft(&session, "short", &long_origin).unwrap().expect("expected event");
    let Event::Session { session: trunc, .. } = ev4 else { panic!("expected session event") };
    let origin = &trunc.draft.as_ref().unwrap().origin;
    assert!(origin.len() <= 128);
    assert!(!origin.is_empty());

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn light_and_recent_snapshots_bound_session_payloads() {
    let (folder, mut store) = fresh("light-recent-snapshots");
    let taken = Taken { agent: "agy", choice: "auto", hops: 0 };
    let mut ids = Vec::new();
    for i in 0..5 {
        let Event::Session { session, .. } = store.start(&format!("Task {i}"), "Running", &[], taken, None).unwrap()
        else {
            panic!("expected session");
        };
        if i < 4 {
            store.settle(&session.id, SessionState::Done, "Done").unwrap();
        }
        ids.push(session.id);
    }

    // `light_snapshot(None)` sends zero sessions and zero projects.
    let Event::Snapshot { sessions, projects, .. } = store.light_snapshot(None).unwrap() else {
        panic!("expected snapshot");
    };
    assert!(sessions.is_empty());
    assert!(projects.is_empty());

    // `light_snapshot(Some(id))` sends only that single targeted session.
    let Event::Snapshot { sessions, projects, .. } = store.light_snapshot(Some(&ids[1])).unwrap() else {
        panic!("expected snapshot");
    };
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, ids[1]);
    assert!(projects.is_empty());

    // `recent_snapshot` keeps active sessions plus top `limit` recent non-archived sessions.
    let Event::Snapshot { sessions, .. } = store.recent_snapshot(None, 2, false).unwrap() else {
        panic!("expected snapshot");
    };
    assert!(sessions.iter().any(|s| s.id == ids[4]), "running session must be included");
    assert!(sessions.len() <= 3, "expected at most active + limit sessions, got {}", sessions.len());

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn continuing_a_settled_session_ignores_pre_settle_branches_and_pull_requests() {
    let (folder, mut store) = fresh("continued-settled-stays-done");
    let session = begun(&mut store, "Fix the tides").id;
    let kept =
        Kept { position: 0, name: "web".into(), path: "/code/web".into(), before: "b".into(), after: None, files: 0 };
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
    store.keep_before(&session, 1, &kept).unwrap();
    store.keep_after(&session, 1, 0, &left(2, Some("tide-fix"), Some("c1"))).unwrap();
    store
        .link_github_item(
            &session,
            &alton_proto::GitHubLink {
                kind: alton_proto::GitHubKind::PullRequest,
                repo: "ada/storefront".into(),
                number: 42,
                title: "Fix the tides".into(),
                url: "https://github.com/ada/storefront/pull/42".into(),
                state: "merged".into(),
                head_sha: Some("c1".into()),
                draft: false,
            },
        )
        .unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    store.settled(&session).unwrap();

    // Turn 2: continue settled session and edit files on trunk (branch = None, e.g. after worktree tidy).
    // Must stay Done: must NOT fall back to turn 1's merged branch or old merged PR #42.
    store.again(&session, asked("Also update docs on main"), "Starting", taken(), None).unwrap();
    let turn = store.turn(&session).unwrap();
    store.keep_before(&session, turn, &kept).unwrap();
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
    store.keep_before(&session, turn, &kept).unwrap();
    store.keep_after(&session, turn, 0, &left(1, Some("tide-fix"), Some("c1"))).unwrap();
    store.settle(&session, SessionState::Done, "Formatted.").unwrap();
    assert!(store.landings(&session).unwrap().is_empty(), "pre-settle commit c1 must not trigger landing");

    // Turn 4: new commit c2 on a branch DOES register as a fresh landing waiting to merge.
    store.again(&session, asked("Commit the fix"), "Starting", taken(), None).unwrap();
    let turn = store.turn(&session).unwrap();
    store.keep_before(&session, turn, &kept).unwrap();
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
    let pr = |number: u64, state: &str, sha: &str| alton_proto::GitHubLink {
        kind: alton_proto::GitHubKind::PullRequest,
        repo: "ada/storefront".into(),
        number,
        title: format!("PR {number}"),
        url: format!("https://github.com/ada/storefront/pull/{number}"),
        state: state.into(),
        head_sha: Some(sha.into()),
        draft: false,
    };

    // Turn 1: open PR #10 linked, then manually settled before PR #10 merged.
    let kept =
        Kept { position: 0, name: "web".into(), path: "/code/web".into(), before: "b".into(), after: None, files: 0 };
    store.keep_before(&session, 1, &kept).unwrap();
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
        .update_github_link_state("ada/storefront", alton_proto::GitHubKind::PullRequest, 10, "merged", Some("sha10"))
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
    assert_eq!(store.open_pull_links(&session), vec![("ada/storefront".to_owned(), 11)]);
    assert!(!store.unsettled_pull_links_merged(&session));

    let (settleable, _) = store
        .update_github_link_state("ada/storefront", alton_proto::GitHubKind::PullRequest, 11, "merged", Some("sha11"))
        .unwrap();
    assert_eq!(settleable, std::slice::from_ref(&session), "post-settle PR merge settles the session");
    assert!(store.unsettled_pull_links_merged(&session));

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn continuing_a_legacy_settled_session_without_settled_turns_keeps_it_done() {
    let (folder, mut store) = fresh("legacy-settled-null-turns");
    let session = begun(&mut store, "Old settled work").id;
    let kept =
        Kept { position: 0, name: "web".into(), path: "/code/web".into(), before: "b".into(), after: None, files: 0 };
    store.keep_before(&session, 1, &kept).unwrap();
    store
        .keep_after(
            &session,
            1,
            0,
            &Left { after: "a".into(), files: 2, branch: Some("old-branch".into()), head: Some("c1".into()) },
        )
        .unwrap();
    store.settle(&session, SessionState::Done, "Done.").unwrap();
    store.settled(&session).unwrap();
    // Simulate a legacy row where settled = 1 but settled_turns was NULL.
    store.db.execute("UPDATE sessions SET settled_turns = NULL WHERE id = 1", []).unwrap();

    let asked =
        Item::Said { delivery: None, text: "Quick question".into(), about: Vec::new(), from: None, files: Vec::new() };
    store.again(&session, asked, "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
    store.settle(&session, SessionState::Done, "Answer.").unwrap();
    assert!(store.unsettled().unwrap().is_empty(), "legacy settled session must stay Done on follow-up");
    assert!(store.landings(&session).unwrap().is_empty());

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn worktree_branches_switched_preserves_made_through_trunk_and_recovers_on_new_branch() {
    let (folder, mut store) = fresh("wt-branch-switch-made");
    let repo = folder.join("repo");
    let wt_path = folder.join("worktrees/w1/repo");
    let project = alton_proto::Project {
        id: alton_proto::ProjectId("p1".into()),
        name: "repo".into(),
        path: repo.to_string_lossy().into_owned(),
        repository: true,
        branch: Some("main".into()),
        github: false,
        goals: Vec::new(),
        github_repo: None,
        added_ms: 0,
    };
    let Event::Session { session, .. } =
        store.start("Multi-PR work", "Running", &[project], Taken { agent: "a", choice: "", hops: 0 }, None).unwrap()
    else {
        panic!("expected session");
    };
    let wt = Worktree::of(&folder, &session.id.0, "repo", repo.clone());
    store.work_apart(&session.id, 0, &wt).unwrap();
    let wt_str = wt_path.to_string_lossy().into_owned();

    // Switching temporarily onto trunk (`keep_made = None`) preserves `made = true`.
    store.worktree_branches_switched(&[(session.id.clone(), wt_str.clone(), "main".into(), None)]).unwrap();
    let current = store.worktrees(&session.id).unwrap();
    assert_eq!(current.len(), 1);
    assert_eq!(current[0].branch, "main");
    assert!(current[0].made, "switching through trunk must not clear `made`");

    // Switching onto a pre-existing user branch (`Some(false)`) clears `made` while on it.
    store
        .worktree_branches_switched(&[(session.id.clone(), wt_str.clone(), "user-branch".into(), Some(false))])
        .unwrap();
    assert!(!store.worktrees(&session.id).unwrap()[0].made);

    // Creating/switching onto a fresh session branch (`Some(true)`) restores `made = true`.
    store.worktree_branches_switched(&[(session.id.clone(), wt_str, "layerfs-plugin".into(), Some(true))]).unwrap();
    let recovered = store.worktrees(&session.id).unwrap();
    assert_eq!(recovered[0].branch, "layerfs-plugin");
    assert!(recovered[0].made, "switching onto a newly created branch must restore `made`");

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn multi_pr_session_waits_for_all_open_prs_before_auto_settling() {
    let (folder, mut store) = fresh("multi-pr-settle");
    let session = begun(&mut store, "Two PRs in one session").id;
    let pr = |number: u64, sha: &str| alton_proto::GitHubLink {
        kind: alton_proto::GitHubKind::PullRequest,
        repo: "ada/alton".into(),
        number,
        title: format!("PR #{number}"),
        url: format!("https://github.com/ada/alton/pull/{number}"),
        state: "open".into(),
        head_sha: Some(sha.into()),
        draft: false,
    };
    store.link_github_item(&session, &pr(388, "sha388")).unwrap();
    store.link_github_item(&session, &pr(391, "sha391")).unwrap();
    store.settle(&session, SessionState::Done, "Opened both PRs.").unwrap();

    // Merging PR #388 updates its state, but does not auto-settle while PR #391 is still open.
    let (settleable, events) = store
        .update_github_link_state("ada/alton", alton_proto::GitHubKind::PullRequest, 388, "merged", Some("sha388"))
        .unwrap();
    assert!(settleable.is_empty(), "session must not settle while PR #391 is still open");
    assert_eq!(events.len(), 1);
    assert_eq!(store.open_pull_links(&session), vec![("ada/alton".to_owned(), 391)]);

    // Once PR #391 also merges, the session becomes settleable.
    let (settleable, events) = store
        .update_github_link_state("ada/alton", alton_proto::GitHubKind::PullRequest, 391, "merged", Some("sha391"))
        .unwrap();
    assert_eq!(settleable, std::slice::from_ref(&session));
    assert_eq!(events.len(), 1);
    assert!(store.open_pull_links(&session).is_empty());

    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn goals_survive_restart_and_guard_completion_and_membership() {
    use alton_proto::GoalEdit::*;
    let (folder, mut store) = fresh("goals");
    let repo = Folder { path: "/code/api".into(), repository: false, branch: None, slug: None };
    store.add_project("api", &repo).unwrap();
    let p = ProjectId("p1".into());
    store.edit_goal(&p, 0, Create("Release".into())).unwrap();
    store.edit_goal(&p, 1, Objective("Ship checkout".into())).unwrap();
    let taken = || Taken { agent: "a", choice: "auto", hops: 0 };
    let projects = store.projects().unwrap();
    assert!(store.start_for_goal("wrong", "", &[], taken(), None, Some(GoalStart::Member(1))).is_err());
    store.start_for_goal("test", "", &projects, taken(), None, Some(GoalStart::Member(1))).unwrap();
    store.start("review", "", &projects, taken(), None).unwrap();
    store.edit_goal(&p, 1, Session(SessionId("w2".into()), true)).unwrap();
    drop(store);
    let mut store = Store::open(&folder.join("state.sqlite")).unwrap();
    let Event::Snapshot { projects, .. } = store.snapshot().unwrap() else { panic!() };
    let g = &projects[0].goals[0];
    assert_eq!(g.sessions, [SessionId("w1".into()), SessionId("w2".into())]);
    assert!(!g.completed);
    assert_eq!(store.goal_context(&g.sessions[0]).unwrap(), "- Release — Ship checkout");
    store.edit_goal(&p, 1, Completed(true)).unwrap();
    assert!(store.goal_context(&g.sessions[0]).unwrap().is_empty());
    assert!(store.start_for_goal("late", "", &projects, taken(), None, Some(GoalStart::Member(1))).is_err());
    store.edit_goal(&p, 1, Completed(false)).unwrap();
    store.edit_goal(&p, 1, Session(SessionId("w1".into()), false)).unwrap();
    assert_eq!(store.projects().unwrap()[0].goals[0].sessions.len(), 1);
    store.edit_goal(&p, 1, Delete).unwrap();
    assert!(store.projects().unwrap()[0].goals.is_empty());
    assert!(store.summary(&SessionId("w1".into())).unwrap().is_some());
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn completion_review_file_totals_keep_the_original_turn_until_changed() {
    let (folder, mut store) = fresh("completion-files");
    let id = begun(&mut store, "Export").id;
    let mut file = HandedFile { name: "export".into(), bytes: 2, at: String::new(), place: String::new() };
    store.handed(&id, std::slice::from_ref(&file)).unwrap();
    store.settle(&id, SessionState::Done, "Done").unwrap();
    store.again(&id, said("Explain").1, "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
    assert!(store.handed(&id, std::slice::from_ref(&file)).unwrap().is_none());
    assert_eq!(store.summary(&id).unwrap().unwrap().handed.unwrap().changed_turn, Some(1));
    file.bytes = 3;
    store.handed(&id, &[file]).unwrap();
    assert_eq!(store.summary(&id).unwrap().unwrap().handed.unwrap().changed_turn, Some(2));
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn orchestration_rejects_duplicate_active_runs_and_allows_a_later_run() {
    let (folder, mut store) = fresh("goal-runs");
    let repo = Folder { path: "/code/api".into(), repository: false, branch: None, slug: None };
    store.add_project("api", &repo).unwrap();
    store.edit_goal(&ProjectId("p1".into()), 0, alton_proto::GoalEdit::Create("Release".into())).unwrap();
    let projects = store.projects().unwrap();
    let run = |store: &mut Store| {
        store.start_for_goal(
            "Run",
            "Starting",
            &projects,
            Taken { agent: "a", choice: "auto", hops: 0 },
            None,
            Some(GoalStart::Coordinator(1)),
        )
    };
    run(&mut store).unwrap();
    assert!(run(&mut store).is_err());
    let first = SessionId("w1".into());
    assert!(store.goal_context(&first).unwrap().contains("Baseline checkout: /code/api"));
    store.settle(&first, SessionState::Done, "Finished").unwrap();
    run(&mut store).unwrap();
    let goal = store.projects().unwrap().remove(0).goals.remove(0);
    assert_eq!(goal.coordinator, Some(SessionId("w2".into())));
    assert_eq!(goal.sessions.len(), 2);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn lead_agent_can_clarify_and_complete_goal_until_reopened() {
    let (folder, mut store) = fresh("lead-goal-update");
    let repo = Folder { path: "/code/api".into(), repository: false, branch: None, slug: None };
    store.add_project("api", &repo).unwrap();
    let project = ProjectId("p1".into());
    store.edit_goal(&project, 0, alton_proto::GoalEdit::Create("Align terminal".into())).unwrap();
    let projects = store.projects().unwrap();
    let taken = || Taken { agent: "a", choice: "auto", hops: 0 };
    store.start_for_goal("Lead", "Starting", &projects, taken(), None, Some(GoalStart::Coordinator(1))).unwrap();
    let lead = SessionId("w1".into());
    store.start_for_goal("Helper", "Starting", &projects, taken(), None, Some(GoalStart::Member(1))).unwrap();
    let member = SessionId("w2".into());

    assert!(store.update_lead_goal(&member, Some("Nope".into()), false).is_err());

    let (updated, _) = store.update_lead_goal(&lead, Some("Match Rex panes and bar density".into()), false).unwrap();
    assert_eq!(updated.objective, "Match Rex panes and bar density");
    assert!(!updated.completed);

    let (done, _) = store.update_lead_goal(&lead, None, true).unwrap();
    assert!(done.completed);

    assert!(store.update_lead_goal(&lead, Some("Later".into()), false).is_err());
    assert!(store.start_for_goal("Extra", "Starting", &projects, taken(), None, Some(GoalStart::Member(1))).is_err());

    store.edit_goal(&project, 1, alton_proto::GoalEdit::Completed(false)).unwrap();
    let (reopened, _) = store.update_lead_goal(&lead, Some("Follow-up scope".into()), false).unwrap();
    assert!(!reopened.completed);
    assert_eq!(reopened.objective, "Follow-up scope");
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn orchestration_links_a_regular_members_worktree_without_taking_ownership() {
    let (folder, mut store) = fresh("goal-worker-checkout");
    let repo = Folder { path: folder.join("repo"), repository: false, branch: None, slug: None };
    store.add_project("app", &repo).unwrap();
    let project = ProjectId("p1".into());
    let create = |store: &mut Store, title: &str| {
        store.edit_goal(&project, 0, alton_proto::GoalEdit::Create(title.into())).unwrap()
    };
    create(&mut store, "Launch");
    let projects = store.projects().unwrap();
    let taken = || Taken { agent: "a", choice: "auto", hops: 0 };
    store.start_for_goal("Check", "", &projects, taken(), None, Some(GoalStart::Member(1))).unwrap();
    let parent = SessionId("w1".into());
    let tree = Worktree { origin: repo.path, at: folder.join("worktree"), branch: "w1".into(), made: true };
    store.work_apart(&parent, 0, &tree).unwrap();
    for path in [&tree.at, &tree.origin] {
        assert_eq!(store.delegated_goal(&parent, std::slice::from_ref(path)).unwrap(), Some(1));
    }
    assert_eq!(store.delegated_goal(&parent, &[folder.join("other")]).unwrap(), None);
    store
        .start_for_goal("Review", "", &projects, taken(), None, Some(GoalStart::Worker(1, vec![(0, tree.clone())])))
        .unwrap();
    let worker = SessionId("w2".into());
    assert_eq!(store.folders(&worker).unwrap(), std::slice::from_ref(&tree.at));
    assert!(!store.worktrees(&worker).unwrap()[0].made);
    assert!(store.worktrees(&parent).unwrap()[0].made);
    assert_eq!(store.goal_context(&worker).unwrap(), "- Launch");
    create(&mut store, "Another");
    store.edit_goal(&project, 2, alton_proto::GoalEdit::Session(parent.clone(), true)).unwrap();
    assert_eq!(store.delegated_goal(&parent, &[tree.at]).unwrap(), None);
    std::fs::remove_dir_all(folder).unwrap();
}
