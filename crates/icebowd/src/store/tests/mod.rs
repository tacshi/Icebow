use icebow_proto::{CiState, HostId, Task};

use super::*;

mod clear_archived;
mod naming;
mod schedules;
mod words;

fn said(text: &str) -> (u64, Item) {
    (1, Item::Said { delivery: None, text: text.into(), about: Vec::new(), from: None, files: Vec::new() })
}

fn github_repo(repo: &str) -> icebow_proto::ForgeRemote {
    icebow_proto::ForgeRemote { repo: repo.into(), ..Default::default() }
}

fn reply(text: &str) -> (u64, Item) {
    (2, Item::Message { text: text.into(), turn: 1 })
}

#[test]
fn a_session_brought_in_gets_what_its_app_says_later_until_icebow_takes_it_up() {
    let folder = std::env::temp_dir().join(format!("icebow-store-brought-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let mut store = Store::open(&folder.join("state.sqlite")).unwrap();
    let first = [said("Why does it flake?"), reply("A race.")];
    let Event::Session { session: brought_session, .. } = store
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
        .unwrap()
    else {
        panic!("expected session event");
    };
    let session = brought_session.id;
    assert!(session.is_generated());
    let summary = store.summary(&session).unwrap().unwrap();
    assert!(summary.settled && summary.state == SessionState::Done);
    assert_eq!(summary.says, "A race.");
    let grown = store.agent_sessions().unwrap()["abc"].clone().expect("its app may go on with it");
    assert_eq!((grown.said, grown.touched_ms), (2, 20));
    assert_eq!((store.begun_at(10).unwrap(), store.begun_at(11).unwrap()), (vec![session.clone()], Vec::new()));
    let more = [said("Fix it"), reply("Fixed.")];
    let (put, _) = store.bring_more(&session, &more, (1, "Fixed."), 30).unwrap().expect("Icebow has not taken it up");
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
    assert_eq!(store.agent_sessions().unwrap()["abc"], None, "once Icebow takes it up, it is Icebow's");
}

fn fresh(name: &str) -> (PathBuf, Store) {
    let folder = std::env::temp_dir().join(format!("icebow-store-{name}-{}", std::process::id()));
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
    let Claimed::Taken(Event::Session { session, .. }) =
        store.claim(&first.id, "iOS  Simulator", None, "UI tests").unwrap()
    else {
        panic!("what nobody holds is taken")
    };
    assert_eq!(session.claims[0].what, "iOS Simulator");
    assert_eq!(session.claims[0].label, None);
    assert!(matches!(store.claim(&first.id, "ios simulator", None, "again").unwrap(), Claimed::Kept(_)));
    let Claimed::By(held) = store.claim(&second.id, " IOS simulator ", None, "screenshots").unwrap() else {
        panic!("what another session holds is not taken")
    };
    assert_eq!(
        (held.session, held.title.as_str(), held.claim.why.as_str()),
        (first.id.clone(), "Run the UI tests", "UI tests")
    );
    store.settle(&first.id, SessionState::Done, "Done").unwrap();
    assert!(store.claims().unwrap().is_empty(), "a claim ends with its turn");
    assert!(matches!(store.claim(&second.id, "iOS simulator", None, "screenshots").unwrap(), Claimed::Taken(_)));
    store.settle(&second.id, SessionState::Done, "Done").unwrap();
    assert!(store.claim(&second.id, "iOS simulator", None, "later").is_err(), "a session holds nothing between turns");
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn a_claim_keeps_its_resolved_display_label_alongside_its_raw_key() {
    let (folder, mut store) = fresh("claims-label");
    let working = begun(&mut store, "Review iOS patches");
    let raw = "simulator 73933C58-B955-4A60-8B13-33B846943398";
    let Claimed::Taken(Event::Session { session, .. }) =
        store.claim(&working.id, raw, Some("iPad Pro 11-inch (M5)"), "UI check").unwrap()
    else {
        panic!("claim should succeed")
    };
    assert_eq!(session.claims[0].what, raw);
    assert_eq!(session.claims[0].label.as_deref(), Some("iPad Pro 11-inch (M5)"));
    assert_eq!(session.claims[0].display(), "iPad Pro 11-inch (M5)");

    let held = store.claims().unwrap();
    assert_eq!(held[0].claim.label.as_deref(), Some("iPad Pro 11-inch (M5)"));

    assert!(store.update_claim_label(&working.id, raw, "iPad Pro 11-inch (M5)").unwrap().is_none());
    let Some(Event::Session { session: updated, .. }) =
        store.update_claim_label(&working.id, raw, "iPad Pro 11-inch (M5) (iOS 26.5)").unwrap()
    else {
        panic!("changing label should emit a session update")
    };
    assert_eq!(updated.claims[0].display(), "iPad Pro 11-inch (M5) (iOS 26.5)");

    let (gone, _) = store.release(&working.id, Some(raw)).unwrap();
    assert_eq!(gone.len(), 1);
    assert_eq!(gone[0].what, raw);
    assert_eq!(gone[0].display(), "iPad Pro 11-inch (M5) (iOS 26.5)");
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn schema_v9_migration_adds_claim_label_column_to_existing_v8_databases() {
    let (folder, store) = fresh("claims-migrate-v9");
    let db_path = folder.join("state.sqlite");
    drop(store);

    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "DROP TABLE claims;
             CREATE TABLE claims (
                 name TEXT PRIMARY KEY,
                 session_id INTEGER NOT NULL,
                 what TEXT NOT NULL,
                 why TEXT NOT NULL,
                 since_ms INTEGER NOT NULL
             );
             UPDATE meta SET value = 8 WHERE key = 'schema_version';",
        )
        .unwrap();
    }

    let mut migrated = Store::open(&db_path).unwrap();
    let working = begun(&mut migrated, "After migration");
    let Claimed::Taken(Event::Session { session, .. }) =
        migrated.claim(&working.id, "simulator emulator-5554", Some("Pixel 8 API 35"), "check").unwrap()
    else {
        panic!("claim should succeed after v9 migration")
    };
    assert_eq!(session.claims[0].label.as_deref(), Some("Pixel 8 API 35"));
    let _ = std::fs::remove_dir_all(folder);
}

#[test]
fn what_was_claimed_is_let_go_when_the_host_starts_again() {
    let (folder, mut store) = fresh("claims-restart");
    let working = begun(&mut store, "Push main");
    assert!(matches!(store.claim(&working.id, "pushing main", None, "release").unwrap(), Claimed::Taken(_)));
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
fn a_session_says_when_it_began_and_what_runs_in_its_background_until_the_host_restarts() {
    let (folder, mut store) = fresh("tasks");
    let session = begun(&mut store, "Build it");
    assert!(session.created_ms > 0);
    let task = Task {
        id: "bg-1".to_owned(),
        name: "Build the app".to_owned(),
        kind: "shell".to_owned(),
        state: icebow_proto::TaskState::Running,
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
    let tide = Folder {
        path: "/code/tide-tables".into(),
        repository: true,
        branch: Some("main".into()),
        slug: None,
        forge: None,
        forge_host: None,
    };
    let Some(Event::Projects { projects, .. }) = store.add_project("tide-tables", &tide).unwrap() else {
        panic!("a project added is told")
    };
    assert_eq!((projects[0].branch.as_deref(), projects[0].added_ms > 0), (Some("main"), true));
    let seen = |branch: Option<&str>| {
        HashMap::from([(
            "/code/tide-tables".to_owned(),
            Repository { branch: branch.map(str::to_owned), slug: None, forge: None, forge_host: None },
        )])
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
fn a_non_repository_project_promotes_and_persists_when_git_and_remote_appear() {
    let (folder, mut store) = fresh("promote-repo");
    let plain = Folder {
        path: "/code/gptvoice".into(),
        repository: false,
        branch: None,
        slug: None,
        forge: None,
        forge_host: None,
    };
    let Some(Event::Projects { projects, .. }) = store.add_project("GPTVoice", &plain).unwrap() else {
        panic!("a project added is told")
    };
    assert!(!projects[0].repository);
    assert!(!projects[0].github);
    assert_eq!(projects[0].github_repo, None);

    // First, `git init` without a remote promotes `repository` to true.
    let init_seen = HashMap::from([(
        "/code/gptvoice".to_owned(),
        Repository { branch: Some("main".into()), slug: None, forge: None, forge_host: None },
    )]);
    let Some(Event::Projects { projects, .. }) = store.branches_seen(init_seen.clone()).unwrap() else {
        panic!("initializing git in a non-repo project must emit updated projects")
    };
    assert!(projects[0].repository);
    assert_eq!(projects[0].branch.as_deref(), Some("main"));
    assert!(!projects[0].github);
    assert_eq!(projects[0].github_repo, None);
    assert!(store.branches_seen(init_seen).unwrap().is_none(), "unchanged git state tells nothing");

    // Next, adding a GitHub remote promotes github/forge metadata and persists it in SQLite.
    let remote_seen = HashMap::from([(
        "/code/gptvoice".to_owned(),
        Repository {
            branch: Some("main".into()),
            slug: Some("tacshi/GPTVoice".into()),
            forge: Some(icebow_proto::ForgeKind::GitHub),
            forge_host: Some("github.com".into()),
        },
    )]);
    let Some(Event::Projects { projects, .. }) = store.branches_seen(remote_seen.clone()).unwrap() else {
        panic!("adding a remote must emit updated projects")
    };
    assert!(projects[0].repository);
    assert!(projects[0].github);
    assert_eq!(projects[0].github_repo.as_deref(), Some("tacshi/GPTVoice"));
    assert_eq!(projects[0].forge, Some(icebow_proto::ForgeKind::GitHub));
    assert_eq!(projects[0].forge_host.as_deref(), Some("github.com"));
    assert_eq!(projects[0].forge_repo.as_deref(), Some("tacshi/GPTVoice"));
    assert!(store.branches_seen(remote_seen).unwrap().is_none(), "unchanged remote tells nothing");

    // Persists across Store::open even before a git branch scan populates `self.branches`.
    let db_path = folder.join("state.sqlite");
    drop(store);
    let reopened = Store::open(&db_path).unwrap();
    let loaded = &reopened.projects().unwrap()[0];
    assert!(loaded.repository);
    assert!(loaded.github);
    assert_eq!(loaded.github_repo.as_deref(), Some("tacshi/GPTVoice"));
    assert_eq!(loaded.forge, Some(icebow_proto::ForgeKind::GitHub));
    assert_eq!(loaded.forge_host.as_deref(), Some("github.com"));
    assert_eq!(loaded.forge_repo.as_deref(), Some("tacshi/GPTVoice"));

    drop(reopened);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_project_carries_the_logo_its_folder_gives_it_and_a_change_is_told_once() {
    let (folder, mut store) = fresh("logos");
    let tide = Folder {
        path: "/code/tide-tables".into(),
        repository: false,
        branch: None,
        slug: None,
        forge: None,
        forge_host: None,
    };
    store.add_project("tide-tables", &tide).unwrap();
    assert_eq!(store.projects().unwrap()[0].logo, None);
    let seen = |logo: &str| HashMap::from([("/code/tide-tables".to_owned(), logo.to_owned())]);
    let Some(Event::Projects { projects, .. }) = store.logos_seen(seen("data:image/png;base64,AA")).unwrap() else {
        panic!("a logo found is told")
    };
    assert_eq!(projects[0].logo.as_deref(), Some("data:image/png;base64,AA"));
    assert!(store.logos_seen(seen("data:image/png;base64,AA")).unwrap().is_none(), "the same logo tells nothing");
    assert!(store.logos_seen(HashMap::new()).unwrap().is_some(), "a logo gone is told");
    assert_eq!(store.projects().unwrap()[0].logo, None);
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
    let asker = Asker {
        session: SessionId("w65".into()),
        title: "Pasted image issue".into(),
        on: "ROCKYPC".into(),
        hops: 1,
        team_root: None,
        team_host: None,
        team_computer: None,
        report: true,
    };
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
    let here = HostId(icebow_proto::THIS_COMPUTER.to_owned());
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
    let asker = Asker {
        session: SessionId("w1".into()),
        title: "Parent".into(),
        on: "Mac".into(),
        hops: 1,
        team_root: None,
        team_host: None,
        team_computer: None,
        report: true,
    };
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
        github_repo: None,
        forge: None,
        forge_host: None,
        forge_repo: None,
        added_ms: 0,
        logo: None,
        managed: false,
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
        .clone()
        .resolve(
            |_| true,
            |_| {
                slug_calls += 1;
                Some("Acme/Demo".into())
            },
        )
        .unwrap();
    assert_eq!(slug_calls, 1);
    assert_eq!(resolved.merged_prs, vec![(10, "aaa".into()), (14, "ddd".into())]);
    assert_eq!(resolved.open_prs, vec![(12, "ccc".into())]);

    // When the local remote has no GitHub slug (e.g. local bare remote or custom SSH host alias),
    // repo-qualified links are kept so downstream commit-SHA matching can still detect landed work.
    let resolved_no_slug = with_links.resolve(|_| true, |_| None).unwrap();
    assert_eq!(resolved_no_slug.merged_prs, vec![(10, "aaa".into()), (11, "bbb".into()), (14, "ddd".into())]);
    assert_eq!(resolved_no_slug.open_prs, vec![(12, "ccc".into())]);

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
fn session_draft_persists_skips_noop_preserves_updated_ms_and_bounds_size() {
    let folder = std::env::temp_dir().join(format!("icebow-store-draft-{}", std::process::id()));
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
    let huge = "x".repeat(icebow_proto::MAX_DRAFT_BYTES + 1);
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
fn continuing_a_legacy_settled_session_without_settled_turns_keeps_it_done() {
    let (folder, mut store) = fresh("legacy-settled-null-turns");
    let session = begun(&mut store, "Old settled work").id;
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
    let project = icebow_proto::Project {
        id: icebow_proto::ProjectId("p1".into()),
        name: "repo".into(),
        path: repo.to_string_lossy().into_owned(),
        repository: true,
        branch: Some("main".into()),
        github: false,
        github_repo: None,
        forge: None,
        forge_host: None,
        forge_repo: None,
        added_ms: 0,
        logo: None,
        managed: false,
    };
    let Event::Session { session, .. } =
        store.start("Multi-PR work", "Running", &[project], Taken { agent: "a", choice: "", hops: 0 }, None).unwrap()
    else {
        panic!("expected session");
    };
    let wt = Worktree::of(&folder, &session.id.0, "repo", repo.clone());
    store.work_apart(&session.id, 0, &wt).unwrap();
    let wt_str = wt.at.to_string_lossy().into_owned();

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

    // Once settled and tidied (`branch_gone = true`), `worktree_branch` clears to `None` and
    // `worktrees_left` becomes empty, while resuming (`again`) restores the session's own branch.
    store.settle(&session.id, SessionState::Done, "Done.").unwrap();
    store.settled(&session.id).unwrap();
    let cleared_wt = recovered.into_iter().next().unwrap();
    let told = store.cleared(&cleared_wt, true).unwrap();
    assert_eq!(told.len(), 1);
    assert_eq!(store.summary(&session.id).unwrap().unwrap().worktree_branch, None);
    assert!(store.worktrees_left(&session.id).unwrap().is_empty());
    let resume_wts = store.worktrees(&session.id).unwrap();
    assert_eq!(resume_wts.len(), 1);
    assert_eq!(resume_wts[0].branch, session.id.0);
    assert!(resume_wts[0].made);
    let asked =
        Item::Said { delivery: None, text: "Continue".into(), about: Vec::new(), from: None, files: Vec::new() };
    store.again(&session.id, asked, "Starting", Taken { agent: "a", choice: "", hops: 0 }, None).unwrap();
    assert_eq!(
        store.summary(&session.id).unwrap().unwrap().worktree_branch.as_deref(),
        Some(session.id.0.as_str()),
        "continuing a cleared worktree session restores its own worktree branch"
    );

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
    drop(store);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn shared_worktree_links_worker_without_taking_ownership() {
    let (folder, mut store) = fresh("shared-worker-checkout");

    let repo_dir = folder.join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&repo_dir)
            .status()
            .unwrap()
            .success()
    );
    let wt_dir = folder.join("worktree");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let repo =
        Folder { path: repo_dir.clone(), repository: true, branch: None, slug: None, forge: None, forge_host: None };
    store.add_project("app", &repo).unwrap();
    let projects = store.projects().unwrap();
    let taken = || Taken { agent: "a", choice: "auto", hops: 0 };
    let Event::Session { session: parent_session, .. } = store.start("Check", "", &projects, taken(), None).unwrap()
    else {
        panic!("expected session");
    };
    let parent = parent_session.id;
    let tree = Worktree { origin: repo.path.clone(), at: wt_dir.clone(), branch: parent.0.clone(), made: true };
    store.work_apart(&parent, 0, &tree).unwrap();

    let resolved = store.worktree_for_checkout(&wt_dir).unwrap().expect("worktree resolved");
    assert_eq!(resolved.origin, repo.path);
    assert_eq!(resolved.branch, parent.0);
    assert_eq!(store.origin_repositories(&parent).unwrap(), vec![repo.path]);

    let Event::Session { session: worker_session, .. } =
        store.start_with_shared("Review", "", &projects, taken(), None, &[(0, tree.clone())]).unwrap()
    else {
        panic!("expected worker session");
    };
    let worker = worker_session.id;
    assert_eq!(store.folders(&worker).unwrap(), std::slice::from_ref(&tree.at));
    assert!(!store.worktrees(&worker).unwrap()[0].made);
    assert!(store.worktrees(&parent).unwrap()[0].made);
    drop(store);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn session_projects_add_and_remove_allows_any_project_including_initial_and_worktree() {
    let folder = std::env::temp_dir().join(format!("icebow-store-mid-turn-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let primary_dir = folder.join("primary");
    let extra_dir = folder.join("extra");
    let other_dir = folder.join("other");
    let wt_dir = folder.join("wt-extra");
    std::fs::create_dir_all(&primary_dir).unwrap();
    std::fs::create_dir_all(&extra_dir).unwrap();
    std::fs::create_dir_all(&other_dir).unwrap();
    std::fs::create_dir_all(&wt_dir).unwrap();

    let mut store = Store::open(&folder.join("state.sqlite")).unwrap();
    store
        .add_project(
            "primary",
            &Folder {
                path: primary_dir.clone(),
                repository: true,
                branch: None,
                slug: None,
                forge: None,
                forge_host: None,
            },
        )
        .unwrap();
    store
        .add_project(
            "extra",
            &Folder {
                path: extra_dir.clone(),
                repository: true,
                branch: None,
                slug: None,
                forge: None,
                forge_host: None,
            },
        )
        .unwrap();
    store
        .add_project(
            "other",
            &Folder {
                path: other_dir.clone(),
                repository: false,
                branch: None,
                slug: None,
                forge: None,
                forge_host: None,
            },
        )
        .unwrap();
    let all = store.projects().unwrap();
    let p_primary = all[0].clone();
    let p_extra = all[1].clone();
    let p_other = all[2].clone();
    let taken = || Taken { agent: "a", choice: "auto", hops: 0 };

    // 1. Session with an initial repo: can add another repo, remove the initial repo, and remove all repos.
    let Event::Session { session: s1_summary, .. } =
        store.start("Work", "", std::slice::from_ref(&p_primary), taken(), None).unwrap()
    else {
        panic!("expected s1");
    };
    let s1 = s1_summary.id;
    let summary = store.summary(&s1).unwrap().unwrap();
    assert_eq!(summary.projects, vec!["primary"]);

    // Add extra repo in-place; idempotent on second add.
    let (name, path, event) = store.add_session_project(&s1, &p_extra.id).unwrap().expect("added");
    assert_eq!(name, "extra");
    assert_eq!(path, extra_dir);
    assert!(matches!(event, Event::Session { ref session, .. } if session.projects == vec!["primary", "extra"]));
    assert!(store.add_session_project(&s1, &p_extra.id).unwrap().is_none());

    let summary = store.summary(&s1).unwrap().unwrap();
    assert_eq!(summary.projects, vec!["primary", "extra"]);
    assert_eq!(summary.project_paths, vec![p_primary.path.clone(), p_extra.path.clone()]);

    // Remove the initial primary repo cleanly.
    let removed = store.remove_session_project(&s1, &p_primary.id).unwrap().expect("removed primary");
    assert_eq!(removed.name, "primary");
    assert!(removed.worktree.is_none());
    assert!(matches!(removed.event, Event::Session { ref session, .. } if session.projects == vec!["extra"]));
    assert!(store.remove_session_project(&s1, &p_primary.id).unwrap().is_none());

    // Remove the remaining repo so the session has no attached projects.
    let removed = store.remove_session_project(&s1, &p_extra.id).unwrap().expect("removed extra");
    assert_eq!(removed.name, "extra");
    assert!(matches!(removed.event, Event::Session { ref session, .. } if session.projects.is_empty()));
    assert!(store.folders(&s1).unwrap().is_empty());

    // 2. Worktree-backed repo can also be removed and reports its detached Worktree for cleanup.
    let Event::Session { session: s2_summary, .. } =
        store.start("Multi", "", &[p_primary.clone(), p_extra.clone()], taken(), None).unwrap()
    else {
        panic!("expected s2");
    };
    let s2 = s2_summary.id;
    let wt = Worktree { origin: extra_dir.clone(), at: wt_dir.clone(), branch: s2.0.clone(), made: true };
    store.work_apart(&s2, 1, &wt).unwrap();
    let removed = store.remove_session_project(&s2, &p_extra.id).unwrap().expect("removed worktree repo");
    assert_eq!(removed.name, "extra");
    assert_eq!(removed.path, wt_dir);
    assert_eq!(removed.worktree, Some(wt));
    let summary = store.summary(&s2).unwrap().unwrap();
    assert_eq!(summary.projects, vec!["primary"]);

    // 3. Folderless session ("No project") can add and remove projects freely.
    let Event::Session { session: s3_summary, .. } = store.start("Chat", "", &[], taken(), None).unwrap() else {
        panic!("expected s3");
    };
    let s3 = s3_summary.id;
    store.add_session_project(&s3, &p_other.id).unwrap().expect("added to folderless");
    let summary = store.summary(&s3).unwrap().unwrap();
    assert_eq!(summary.projects, vec!["other"]);
    store.remove_session_project(&s3, &p_other.id).unwrap().expect("removed from folderless");
    assert!(store.summary(&s3).unwrap().unwrap().projects.is_empty());

    drop(store);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn migrates_legacy_sessions_table_and_allocates_generated_public_ids() {
    let folder = std::env::temp_dir().join(format!("icebow-store-public-id-mig-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let db_path = folder.join("state.sqlite");

    // Simulate a pre-migration database whose `sessions` table lacks `public_id`.
    {
        let conn = Connection::open(&db_path).unwrap();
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
                pinned INTEGER NOT NULL DEFAULT 0,
                context_usage TEXT,
                draft TEXT,
                recovery TEXT,
                stall_warning TEXT
            );
            INSERT INTO sessions (id, title, state, says, updated_ms)
            VALUES (1, 'Legacy one', 'done', 'Done.', 100),
                   (24, 'Legacy twenty four', 'done', 'Done.', 200);",
        )
        .unwrap();
    }

    let mut store = Store::open(&db_path).unwrap();
    let legacy_1 = store.summary(&SessionId("w1".into())).unwrap().expect("legacy w1 kept");
    assert_eq!(legacy_1.id.0, "w1");
    assert_eq!(legacy_1.title, "Legacy one");
    let legacy_24 = store.summary(&SessionId("w24".into())).unwrap().expect("legacy w24 kept");
    assert_eq!(legacy_24.id.0, "w24");

    // New sessions receive generated `w-<6ch>` IDs while legacy rows remain reachable.
    let created = begun(&mut store, "Fresh session");
    assert!(created.id.is_generated(), "got {}", created.id.0);
    assert_eq!(store.summary(&created.id).unwrap().unwrap().title, "Fresh session");
    assert_eq!(store.summary(&SessionId("w-000000".into())).unwrap(), None);

    drop(store);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn a_lead_says_its_team_has_tasks_that_were_planned_before_leads_said_so() {
    let (folder, mut store) = fresh("planned-before");
    let [planned, cleared] = ["Offline mail", "Tides"].map(|title| begun(&mut store, title).id);
    for root in [&planned, &cleared] {
        let edit = icebow_proto::TeamTaskEdit { title: Some("Store drafts".into()), ..Default::default() };
        store.team_mutate(TeamOp::EditTask { root, by: None, edit: &edit }).unwrap();
    }
    let removed = icebow_proto::TeamTaskEdit {
        task: Some(1),
        status: Some(icebow_proto::TeamTaskStatus::Removed),
        ..Default::default()
    };
    store.team_mutate(TeamOp::EditTask { root: &cleared, by: None, edit: &removed }).unwrap();
    let has_tasks = |store: &Store, session: &SessionId| {
        store.summary(session).unwrap().unwrap().team.is_some_and(|team| team.has_tasks)
    };

    // As the version before kept them.
    store
        .db
        .execute_batch(
            "UPDATE sessions SET team_meta = json_remove(team_meta, '$.has_tasks');
             UPDATE meta SET value = 4 WHERE key = 'schema_version';",
        )
        .unwrap();
    assert!(!has_tasks(&store, &planned));
    drop(store);

    let store = Store::open(&folder.join("state.sqlite")).unwrap();
    assert!(has_tasks(&store, &planned));
    assert!(!has_tasks(&store, &cleared));

    drop(store);
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn schema_v1_migration_upgrades_legacy_links_and_reviews_and_scopes_unlink() {
    let folder = std::env::temp_dir().join(format!("icebow-store-migrate-v1-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    let db_path = folder.join("state.sqlite");

    // Seed a legacy pre-v1 database without `forge` / `forge_host` columns or `schema_version`.
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
             CREATE TABLE sessions (
                 id INTEGER PRIMARY KEY, title TEXT NOT NULL, state TEXT NOT NULL, says TEXT NOT NULL,
                 updated_ms INTEGER NOT NULL, items INTEGER NOT NULL DEFAULT 0, agent_session TEXT,
                 settled INTEGER NOT NULL DEFAULT 0, next TEXT, request TEXT, turns INTEGER NOT NULL DEFAULT 0,
                 changes TEXT, handed TEXT, attached TEXT, chosen TEXT, held TEXT, agent TEXT,
                 since_ms INTEGER NOT NULL DEFAULT 0, archived INTEGER NOT NULL DEFAULT 0, agent_choice TEXT,
                 hops INTEGER NOT NULL DEFAULT 0, created_ms INTEGER NOT NULL DEFAULT 0, tasks TEXT,
                 ci TEXT, ci_folder TEXT, ci_told INTEGER NOT NULL DEFAULT 0, asked TEXT,
                 forks INTEGER NOT NULL DEFAULT 0, pr_watch TEXT, allowed TEXT, paused TEXT, agents TEXT,
                 asked_by TEXT, settled_turns INTEGER, role_meta TEXT, role_hooks_muted INTEGER,
                 pinned INTEGER NOT NULL DEFAULT 0, context_usage TEXT, draft TEXT, recovery TEXT, stall_warning TEXT
             );
             CREATE TABLE session_github_links (
                 session_id INTEGER NOT NULL, kind TEXT NOT NULL, repo TEXT NOT NULL, number INTEGER NOT NULL,
                 title TEXT NOT NULL, url TEXT NOT NULL, state TEXT NOT NULL, head_sha TEXT,
                 draft INTEGER NOT NULL DEFAULT 0, linked_ms INTEGER NOT NULL, linked_turn INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (session_id, kind, repo, number)
             );
             CREATE INDEX session_github_links_by_item ON session_github_links (repo, kind, number);
             CREATE TABLE pr_reviews (
                 repo TEXT NOT NULL, number INTEGER NOT NULL, head_sha TEXT NOT NULL,
                 session_id INTEGER NOT NULL, reviewed_ms INTEGER NOT NULL,
                 PRIMARY KEY (repo, number)
             );
             INSERT INTO sessions (id, title, state, says, updated_ms) VALUES (1, 'Legacy', 'done', 'Done', 1000);
             INSERT INTO session_github_links
                 (session_id, kind, repo, number, title, url, state, head_sha, draft, linked_ms, linked_turn)
             VALUES (1, 'pull_request', 'ada/icebow', 42, 'Old PR', 'https://github.com/ada/icebow/pull/42', 'open', 'sha1', 0, 1000, 1);
             INSERT INTO pr_reviews (repo, number, head_sha, session_id, reviewed_ms)
             VALUES ('ada/icebow', 42, 'sha1', 1, 1000);",
        )
        .unwrap();
    }

    // Opening with Store::open must migrate atomically and preserve legacy rows as GitHub.
    let mut store = Store::open(&db_path).unwrap();
    let version: i64 = store
        .read(|db| Ok(db.query_row("SELECT value FROM meta WHERE key = 'schema_version'", [], |r| r.get(0))?))
        .unwrap();
    assert_eq!(version, CURRENT_SCHEMA_VERSION);

    let session = SessionId("w1".into());
    let summary = store.summary(&session).unwrap().unwrap();
    assert_eq!(summary.links.len(), 1);
    assert_eq!(summary.links[0].forge, icebow_proto::ForgeKind::GitHub);
    assert_eq!(summary.links[0].forge_host, "");
    assert_eq!(summary.links[0].number, 42);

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
    let other_gh = icebow_proto::GitHubLink {
        repo: "ada/other".into(),
        url: "https://github.com/ada/other/pull/42".into(),
        ..codeberg_link.clone()
    };
    let other_gh =
        icebow_proto::GitHubLink { forge: icebow_proto::ForgeKind::GitHub, forge_host: String::new(), ..other_gh };
    store.link_github_item(&session, &codeberg_link).unwrap();
    store.link_github_item(&session, &other_gh).unwrap();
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

    // Migrated pr_reviews row is preserved with forge='github', forge_host=''.
    let review_row: (String, String, String) = store
        .read(|db| {
            Ok(db.query_row(
                "SELECT forge, forge_host, head_sha FROM pr_reviews WHERE repo = 'ada/icebow' AND number = 42",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?)
        })
        .unwrap();
    assert_eq!(review_row, ("github".into(), String::new(), "sha1".into()));

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn rewind_prunes_attachments_added_on_later_turns() {
    let (folder, mut store) = fresh("rewind-attached");
    let session = begun(&mut store, "Initial turn with diagram").id;
    let first_file = HandedFile { name: "turn1.png".into(), bytes: 120, at: "a1".into(), place: String::new() };
    let second_file = HandedFile { name: "turn2.png".into(), bytes: 240, at: "a2".into(), place: String::new() };
    store.attach(&session, std::slice::from_ref(&first_file)).unwrap();
    store.settle(&session, SessionState::Done, "Done turn 1").unwrap();

    let turn2_said = Item::Said {
        delivery: None,
        text: "Second turn with another file".into(),
        about: Vec::new(),
        from: None,
        files: vec![second_file.clone()],
    };
    let (turn2_timed, _) = store
        .again(&session, turn2_said, "Running", Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
        .unwrap()
        .expect("turn 2 started");
    store.attach(&session, std::slice::from_ref(&second_file)).unwrap();
    store.settle(&session, SessionState::Done, "Done turn 2").unwrap();
    assert_eq!(store.attached(&session).unwrap(), vec![first_file.clone(), second_file]);

    store.rewind(&session, turn2_timed.seq.0).unwrap();
    assert_eq!(store.attached(&session).unwrap(), vec![first_file]);

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn managed_projects_and_pending_prepare_persist_and_migrate_from_v1() {
    let (folder, mut store) = fresh("managed-v2");
    let remote = icebow_proto::ForgeRemote {
        kind: icebow_proto::ForgeKind::GitLab,
        host: "gitlab.com".into(),
        repo: "acme/platform/api".into(),
    };
    let repo_path = folder.join("repos/gitlab.com/api-12345678");
    let (project, event) = store.add_managed_project("api", &repo_path, &remote, Some("develop".into())).unwrap();
    assert!(event.is_some());
    assert!(project.managed);
    assert_eq!(project.forge, Some(icebow_proto::ForgeKind::GitLab));
    assert_eq!(project.forge_host.as_deref(), Some("gitlab.com"));
    assert_eq!(project.forge_repo.as_deref(), Some("acme/platform/api"));
    assert_eq!(project.canonical_repo(), Some(("gitlab.com".into(), "acme/platform/api".into())));

    // Persists across Store::open even before a git branch scan populates `self.branches`.
    let db_path = folder.join("state.sqlite");
    drop(store);
    let mut store = Store::open(&db_path).unwrap();
    let loaded = store.projects().unwrap().into_iter().find(|p| p.id == project.id).unwrap();
    assert!(loaded.managed);
    assert_eq!(loaded.canonical_repo(), Some(("gitlab.com".into(), "acme/platform/api".into())));

    // Pending prepare metadata and prepare_failure survive reopen.
    let session = begun(&mut store, "Investigate CI").id;
    let pending = PendingPrepare {
        repos: vec![remote.clone()],
        branching: icebow_proto::Branching::Existing { branch: "release".into() },
        preferred_base: Some("develop".into()),
        prompt: "Investigate CI".into(),
        files: vec!["/tmp/a.png".into()],
        turn: Some(1),
    };
    store.set_pending_prepare(&session, &pending).unwrap();
    let failure = icebow_proto::PrepareFailure {
        message: "Auth expired".into(),
        kind: icebow_proto::PrepareFailureKind::Auth,
        forge: Some(icebow_proto::ForgeKind::GitLab),
        forge_host: Some("gitlab.com".into()),
        retryable: true,
    };
    store.set_prepare_failure(&session, Some(&failure)).unwrap();
    drop(store);

    let mut store = Store::open(&db_path).unwrap();
    assert_eq!(store.pending_prepare(&session).unwrap(), Some(pending));
    assert_eq!(store.summary(&session).unwrap().unwrap().prepare_failure, Some(failure));

    store.attach_materialized_project(&session, &loaded).unwrap();
    assert_eq!(store.session_counts_for_path(&repo_path).unwrap(), (1, 0));
    store.settle(&session, SessionState::Done, "Done").unwrap();
    store.archive(&session, true).unwrap();
    assert_eq!(store.session_counts_for_path(&repo_path).unwrap(), (0, 1));

    store.clear_pending_prepare(&session).unwrap();
    store.set_prepare_failure(&session, None).unwrap();
    assert_eq!(store.pending_prepare(&session).unwrap(), None);
    assert_eq!(store.summary(&session).unwrap().unwrap().prepare_failure, None);

    let git_work =
        icebow_proto::GitWork { dirty: true, unpushed: false, on_trunk: false, has_remote: true, has_forge: true };
    assert!(store.set_git_work(&session, &[git_work]).unwrap().is_some());
    assert!(store.set_git_work(&session, &[git_work]).unwrap().is_none(), "unchanged git_work skips event");
    assert_eq!(store.summary(&session).unwrap().unwrap().git_work, Some(git_work));
    assert!(store.set_git_work(&session, &[]).unwrap().is_some());
    assert_eq!(store.summary(&session).unwrap().unwrap().git_work, None);

    // Untouched shared checkout is not eligible for git_work until this session edits files in it,
    // and settling resets eligibility for subsequent read-only turns.
    let shared_repo = folder.join("shared-repo");
    std::fs::create_dir_all(&shared_repo).unwrap();
    let shared_session = begun(&mut store, "Explain code").id;
    assert!(store.git_work_eligible_paths(&shared_session).unwrap().is_empty());
    let turn1 = store.turn(&shared_session).unwrap();
    store
        .keep_before(
            &shared_session,
            turn1,
            None,
            &Kept {
                position: 0,
                name: "Shared".into(),
                path: shared_repo.clone(),
                before: "b1".into(),
                after: None,
                shown: None,
                files: 0,
            },
        )
        .unwrap();
    store
        .keep_after(&shared_session, turn1, 0, &Left { after: "a1".into(), files: 0, branch: None, head: None })
        .unwrap();
    assert!(store.git_work_eligible_paths(&shared_session).unwrap().is_empty());

    // Once the session edits a file, the shared checkout becomes eligible.
    store
        .keep_after(&shared_session, turn1, 0, &Left { after: "a2".into(), files: 2, branch: None, head: None })
        .unwrap();
    assert!(store.git_work_eligible_paths(&shared_session).unwrap().contains(&shared_repo));

    // After settling, previous turns no longer make the shared checkout eligible.
    store.settle(&shared_session, SessionState::Done, "Done").unwrap();
    store.settled(&shared_session).unwrap();
    assert!(store.git_work_eligible_paths(&shared_session).unwrap().is_empty());

    // Merged PR head_shas are returned for squash-merge detection while open PRs are ignored.
    store
        .link_github_item(
            &shared_session,
            &icebow_proto::GitHubLink {
                kind: icebow_proto::GitHubKind::PullRequest,
                number: 10,
                repo: "ada/shared".into(),
                state: "merged".into(),
                head_sha: Some("deadbeef1234".into()),
                url: "https://github.com/ada/shared/pull/10".into(),
                ..icebow_proto::GitHubLink::default()
            },
        )
        .unwrap();
    store
        .link_github_item(
            &shared_session,
            &icebow_proto::GitHubLink {
                kind: icebow_proto::GitHubKind::PullRequest,
                number: 11,
                repo: "ada/shared".into(),
                state: "open".into(),
                head_sha: Some("cafebabe5678".into()),
                url: "https://github.com/ada/shared/pull/11".into(),
                ..icebow_proto::GitHubLink::default()
            },
        )
        .unwrap();
    assert_eq!(store.merged_pr_heads(&shared_session).unwrap(), vec!["deadbeef1234"]);

    drop(store);
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn a_card_action_is_checked_against_the_card_as_it_stands() {
    let (folder, mut store) = fresh("card-action");
    let session = begun(&mut store, "Release").id;
    let card = |required| Item::PluginCard {
        plugin: "ops".into(),
        card_id: "release".into(),
        title: "Release".into(),
        subtitle: String::new(),
        body: String::new(),
        blocks: vec![icebow_proto::PluginCardBlock::TextField {
            id: "note".into(),
            label: "Note".into(),
            value: String::new(),
            placeholder: String::new(),
            multiline: false,
            required,
        }],
        tone: icebow_proto::PluginCardTone::Neutral,
        actions: vec![icebow_proto::PluginCardAction {
            id: "send".into(),
            label: "Send".into(),
            primary: true,
            open_canvas: String::new(),
        }],
    };
    let blank = serde_json::json!({ "fields": { "note": "" } });

    store.append_plugin_card(&session, &card(false)).unwrap();
    assert!(store.check_card_action(&session, "ops", "release", "send", &blank).is_ok());

    // The card posted again is the one that counts.
    store.append_plugin_card(&session, &card(true)).unwrap();
    let refused = store.check_card_action(&session, "ops", "release", "send", &blank).unwrap_err();
    assert_eq!(refused.to_string(), "Fill in the required fields first.");
    let old_app = store.check_card_action(&session, "ops", "release", "send", &serde_json::Value::Null);
    assert!(old_app.unwrap_err().to_string().starts_with("Update Icebow"));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn files_taken_back_to_a_message_leave_only_what_earlier_turns_changed() {
    let (folder, mut store) = fresh("took-back");
    let session = begun(&mut store, "Fix the tides").id;
    let kept = |before: &str| Kept {
        position: 0,
        name: "web".into(),
        path: "/code/web".into(),
        before: before.into(),
        after: None,
        shown: None,
        files: 0,
    };
    let left = |files| Left { after: "after".into(), files, branch: None, head: None };
    for (turn, said, files) in [(1, Some(1), 2), (2, Some(5), 3), (3, None, 1)] {
        store.keep_before(&session, turn, said, &kept(&format!("b{turn}"))).unwrap();
        store.keep_after(&session, turn, 0, &left(files)).unwrap();
        store.changes(&session, &icebow_proto::Changes { turn, files, projects: vec!["web".into()] }).unwrap();
    }
    let before = |said| store.kept_from(&session, said).unwrap().into_iter().map(|k| k.before).collect::<Vec<_>>();
    assert_eq!(before(5), ["b2", "b3"], "the turn that went on by itself is one of them");
    assert!(before(7).is_empty(), "no turn began with that message");

    store.took_back(&session, 5).unwrap();
    let changes = store.summary(&session).unwrap().unwrap().changes.unwrap();
    assert_eq!((changes.turn, changes.files), (1, 2));
    assert_eq!(store.kept(&session, None).unwrap().len(), 1);
    store.took_back(&session, 1).unwrap();
    assert!(store.summary(&session).unwrap().unwrap().changes.is_none());
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn what_a_person_takes_away_is_told_without_changing_what_the_turns_did() {
    let (folder, mut store) = fresh("left-over");
    let session = begun(&mut store, "Fix the tides").id;
    let kept = |before: &str| Kept { name: "web".into(), before: before.into(), ..Kept::default() };
    for (turn, files) in [(1, 2), (2, 1)] {
        store.keep_before(&session, turn, Some(turn), &kept(&format!("b{turn}"))).unwrap();
        let left = Left { after: format!("a{turn}"), files, branch: None, head: None };
        store.keep_after(&session, turn, 0, &left).unwrap();
    }
    let counted = |store: &Store| store.summary(&session).unwrap().unwrap().changes.map(|c| (c.turn, c.files));
    let left = |shown: Option<&str>, of_turn, in_all| LeftOver { shown: shown.map(str::to_owned), of_turn, in_all };

    store.keep_left(&session, 2, 0, &left(Some("s"), 0, 2)).unwrap();
    assert_eq!(counted(&store), Some((1, 2)), "only what the turn before changed is left");
    let after = |store: &Store| store.kept_from(&session, 2).unwrap().remove(0).after;
    assert_eq!(after(&store).as_deref(), Some("a2"), "going back still knows what the turn did");
    assert_eq!(store.kept(&session, None).unwrap()[0].1.shown.as_deref(), Some("s"));

    store.keep_left(&session, 2, 0, &left(Some("s"), 0, 0)).unwrap();
    assert_eq!(counted(&store), Some((2, 0)));
    store.keep_left(&session, 2, 0, &left(None, 1, 3)).unwrap();
    assert_eq!(counted(&store), Some((2, 1)), "brought back");

    store.moved_on(&session, 2, 0, Some(("tide-fix".into(), "c1".into()))).unwrap();
    assert_eq!(store.landings(&session).unwrap()[0].head, "c1");
    assert_eq!(after(&store).as_deref(), Some("a2"));
    let _ = std::fs::remove_dir_all(&folder);
}

#[test]
fn what_an_agent_is_left_to_be_told_is_kept_until_it_is_told_and_goes_along_with_a_fork() {
    let (_, mut store) = fresh("untold");
    let session = begun(&mut store, "Chart the tides").id;
    assert_eq!((store.untold(&session).unwrap(), store.before_waits(&session).unwrap()), (String::new(), false));
    store.set_untold(&session, "Main moved on").unwrap();
    store.keep_before_waits(&session, true).unwrap();
    let Event::Session { session: fork, .. } = store.fork(&session, None, "abc", "Forked").unwrap() else {
        panic!("a fork is a session");
    };

    store.set_untold(&session, "").unwrap();
    assert!(store.before_waits(&session).unwrap(), "one is told without the other");
    store.keep_before_waits(&session, false).unwrap();
    assert_eq!((store.untold(&session).unwrap(), store.before_waits(&session).unwrap()), (String::new(), false));
    let of_fork = (store.untold(&fork.id).unwrap(), store.before_waits(&fork.id).unwrap());
    assert_eq!(of_fork, ("Main moved on".to_owned(), true));

    // A session made once the fork is deleted gets its row, and nothing of what it was to be told.
    let row = store.row(&fork.id).unwrap();
    store.db.execute("DELETE FROM session_projects WHERE session_id = ?1", [row]).unwrap();
    store.db.execute("DELETE FROM items WHERE session_id = ?1", [row]).unwrap();
    store.db.execute("DELETE FROM sessions WHERE id = ?1", [row]).unwrap();
    let next = begun(&mut store, "Name the storms").id;
    assert_eq!(store.row(&next).unwrap(), row);
    assert_eq!((store.untold(&next).unwrap(), store.before_waits(&next).unwrap()), (String::new(), false));
}
