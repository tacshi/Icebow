//! The worktrees sessions work in, and the branches made there.

use super::*;
use crate::store::places::RawMadePlace;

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
fn shared_worktree_links_worker_without_taking_ownership() {
    let (folder, mut store) = fresh("shared-worker-checkout");

    let repo_dir = folder.join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    assert!(
        std::process::Command::new("git")
            .args(["init", "--quiet", "-b", "main"])
            .current_dir(&repo_dir)
            .output()
            .unwrap()
            .status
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
    assert_eq!(store.origin_folders(&parent).unwrap(), std::slice::from_ref(&repo.path));
    assert!(crate::files::is_repository(&repo.path));
    std::fs::rename(&repo_dir, folder.join("away")).unwrap();
    let told = store.origin_folders(&parent).unwrap();
    assert_eq!(told, std::slice::from_ref(&repo.path), "told without looking at the disk");
    assert!(!crate::files::is_repository(&told[0]));
    std::fs::rename(folder.join("away"), &repo_dir).unwrap();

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
