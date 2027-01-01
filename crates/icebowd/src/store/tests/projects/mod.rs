//! The projects of the person, and the folders of them each session works in.

mod told;
mod worktrees;

use super::*;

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
fn a_project_is_not_known_by_the_id_of_one_that_was_removed() {
    let (folder, mut store) = fresh("project-ids");
    let mut add = |name: &str| {
        let path = folder.join(name);
        let of = Folder { path, repository: false, branch: None, slug: None, forge: None, forge_host: None };
        store.add_project(name, &of).unwrap();
        let added = store.projects().unwrap().remove(0);
        store.remove_project(&added.id).unwrap().expect("it was there");
        added.id
    };
    assert_ne!(add("tides"), add("storms"), "a schedule of the first would run in the second");
    drop(store);
    std::fs::remove_dir_all(folder).unwrap();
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
fn managed_projects_and_pending_prepare_are_kept_across_a_restart() {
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
    let (name, event) = store.add_session_project(&s1, &p_extra.id).unwrap().expect("added");
    assert_eq!(name, "extra");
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
