//! Worktree creation, branch tracking, turn diffs/patches, and settling/archiving cleanup.

use super::*;

fn git(folder: &std::path::Path, args: &[&str]) -> String {
    let done = std::process::Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8_lossy(&done.stdout).trim().to_owned()
}

/// Waits until the worktree `tree` of `repo` is removed. Git deletes its folder first, and marks
/// `branch` as checked out in it until it has forgotten the worktree too.
fn removed(repo: &std::path::Path, tree: &std::path::Path, branch: &str) {
    let on_it = format!("branch refs/heads/{branch}");
    let known = || git(repo, &["worktree", "list", "--porcelain"]).lines().any(|line| line == on_it);
    common::eventually(|| (!tree.exists() && !known()).then_some(()));
}

#[test]
fn a_session_in_a_worktree_leaves_the_folder_alone_and_its_worktree_goes_once_settled() {
    let home = home("worktree");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    std::fs::write(
        repo.join("tides.csv"),
        "day,high
mon,04:12
tue,05:03
",
    )
    .unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    assert_eq!(project.branch.as_deref(), Some("main"));

    let apart = icebow_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::New { from: icebow_proto::Base::Current }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.projects, ["tide-tables"]);
    assert_eq!(done.worktree_branch, Some(session.0.clone()));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert!(tree.join("notes.txt").is_file(), "the agent worked in the worktree");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "", "the folder itself is as it was");
    let branch = session.0.clone();
    git(&tree, &["add", "--all"]);
    git(&tree, &["commit", "--quiet", "-m", "note it"]);
    let remote = home.join("upstream.git");
    git(&home, &["init", "--bare", remote.to_str().unwrap()]);
    git(&tree, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&tree, &["push", "--set-upstream", "origin", &branch]);

    assert!(device.settle(&session));
    removed(&repo, &tree, &branch);
    assert_eq!(git(&repo, &["branch", "--list", &branch]), branch, "work not yet in main keeps its branch");
    let patched = common::eventually(|| {
        assert!(device.does(Call::Patch {
            session: session.clone(),
            turn: None,
            all_turns: false,
            project: None,
            file: None,
        }));
        let patched = until(&updates, |update| match update {
            Update::Patched(patched) if patched.session == session => Some(patched.clone()),
            _ => None,
        });
        patched.projects.into_iter().next()
    });
    assert!(patched.text.contains("+++ b/notes.txt"), "the changes are still there to read: {}", patched.text);

    assert!(device.send("What is in here?", &[], Some(&session), None));
    ended(&updates, &session, SessionState::Running);
    ended(&updates, &session, SessionState::Done);
    assert!(tree.join("notes.txt").is_file(), "going on brings the worktree back on its branch");
}

#[test]
fn a_new_session_starts_before_its_worktree_is_made_and_its_agent_works_there_once_it_is() {
    let home = home("worktree-gated");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    // The worktree's setup hook waits for the gate, so the worktree is not made until the test says.
    let gate = home.join("gate").to_string_lossy().replace('\\', "/");
    #[cfg(unix)]
    let wait = format!("i=0; while [ ! -f '{gate}' ] && [ $i -lt 600 ]; do sleep 0.05; i=$((i+1)); done");
    #[cfg(windows)]
    let wait = format!(
        "powershell -NoProfile -Command for($i=0; $i -lt 600 -and -not(Test-Path '{gate}'); $i++){{Start-Sleep -Milliseconds 50}}"
    );
    let config = serde_json::json!({ "worktree": { "setup": [wait] } });
    std::fs::write(repo.join("icebow.json"), config.to_string()).unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    let apart = icebow_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::New { from: icebow_proto::Base::Current }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    let busy = until(&updates, |update| match update {
        Update::Busy { session: of, text: Some(text), .. } if *of == session => Some(text.clone()),
        _ => None,
    });
    assert_eq!(busy, "Preparing worktree\u{2026}");
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert!(!tree.join("notes.txt").exists(), "the agent waits for its worktree");

    std::fs::write(home.join("gate"), "").unwrap();
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.worktree_branch, Some(session.0.clone()));
    assert!(tree.join("notes.txt").is_file(), "the agent worked in the worktree");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "", "the folder itself is as it was");
}

#[test]
fn a_settled_session_whose_branch_is_all_in_the_trunk_goes_on_in_its_own_folder_made_again() {
    let home = home("in-place");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    let apart = icebow_proto::Saying {
        text: "Look around".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::New { from: icebow_proto::Base::Current }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    let branch = session.0.clone();
    assert_eq!(ended(&updates, &session, SessionState::Done).worktree_branch.as_deref(), Some(branch.as_str()));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert!(tree.is_dir());

    assert!(device.settle(&session));
    common::eventually(|| (!tree.exists()).then_some(()));
    common::eventually(|| git(&repo, &["branch", "--list", &branch]).is_empty().then_some(()));
    assert!(device.send("What is in here?", &[], Some(&session), None));
    ended(&updates, &session, SessionState::Running);
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.worktree_branch.as_deref(), Some(branch.as_str()), "it goes on on a branch of its own");
    assert!(tree.is_dir(), "going on makes its worktree again where its agent began");
    assert_eq!(git(&tree, &["branch", "--show-current"]), branch);
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), git(&repo, &["rev-parse", "main"]), "from the trunk");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main", "the folder itself stays on main");
}

#[test]
fn a_branch_renamed_in_a_sessions_worktree_is_the_sessions_and_goes_by_its_new_name_once_settled() {
    let home = home("renamed");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    let apart = icebow_proto::Saying {
        text: "Look around".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::New { from: icebow_proto::Base::Current }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    let made = session.0.clone();
    assert_eq!(ended(&updates, &session, SessionState::Done).worktree_branch.as_deref(), Some(made.as_str()));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");

    git(&tree, &["branch", "--move", "tide-fix"]);
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|known| known.id == session && known.worktree_branch.as_deref() == Some("tide-fix"))
    });

    assert!(device.settle(&session));
    common::eventually(|| (!tree.exists()).then_some(()));
    common::eventually(|| git(&repo, &["branch", "--list", "tide-fix"]).is_empty().then_some(()));
    assert_eq!(git(&repo, &["branch", "--list", &made]), "", "the name it was made with is not made again");
}

#[test]
fn a_session_carries_on_a_branch_there_already_in_a_folder_of_its_own_and_leaves_it_once_settled() {
    let home = home("carried");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    git(&repo, &["branch", "tide-fix"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    let carried = icebow_proto::Saying {
        text: "Look around".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::Existing { branch: "tide-fix".into() }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(carried)));
    let session = started(&updates);
    assert_eq!(ended(&updates, &session, SessionState::Done).worktree_branch.as_deref(), Some("tide-fix"));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert_eq!(git(&tree, &["branch", "--show-current"]), "tide-fix");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "main", "the folder itself stays on main");

    assert!(device.settle(&session));
    removed(&repo, &tree, "tide-fix");
    let kept = git(&repo, &["branch", "--list", "tide-fix"]);
    assert_eq!(kept, "tide-fix", "all of it is in main, and it stays: the person chose it");
}

#[test]
fn a_same_repo_pr_works_when_its_branch_is_checked_out_and_worktree_errors_keep_their_cause() {
    let home = home("pr-checked-out");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    git(&repo, &["switch", "--quiet", "-c", "tide-fix"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "pr commit"]);
    let pr_sha = git(&repo, &["rev-parse", "HEAD"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // Explicitly asking for an already-checked-out branch surfaces git's underlying cause over RPC.
    let conflict = icebow_proto::Saying {
        text: "Conflict".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::Existing { branch: "tide-fix".into() }),
        ..icebow_proto::Saying::default()
    };
    let said = device.say(Call::Send(conflict)).unwrap();
    let (heard, why) = fate(&updates);
    assert_eq!(heard, said);
    let why = why.expect("checked-out branch conflict should be refused");
    assert!(why.contains("could not make a worktree"), "{why}");
    // Git before 2.42 says it is checked out there.
    let cause = ["already used by worktree", "already checked out at"];
    assert!(cause.iter().any(|said| why.contains(said)), "RPC error should preserve git cause: {why}");

    // A same-repo PR on that same already-checked-out branch falls back to a detached worktree.
    let pr_review = icebow_proto::Saying {
        text: "Review PR #93".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::PullRequest { number: 93, branch: "tide-fix".into(), fork: false }),
        ..icebow_proto::Saying::default()
    };
    let pr_said = device.say(Call::Send(pr_review)).unwrap();
    assert_eq!(fate(&updates), (pr_said, None));
    let session = started(&updates);
    let done = ended(&updates, &session, SessionState::Done);
    assert_eq!(done.worktree_branch.as_deref(), Some("tide-fix"));
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    assert_eq!(git(&tree, &["rev-parse", "HEAD"]), pr_sha);
    assert_eq!(git(&tree, &["branch", "--show-current"]), "", "falls back to detached HEAD");
    assert_eq!(git(&repo, &["branch", "--show-current"]), "tide-fix", "main checkout is untouched");
}

#[test]
fn a_branch_switched_in_a_project_is_told_to_every_device() {
    let home = home("switched");
    let _host = host(&home, 5);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let on = |branch: &'static str| {
        move |projects: &[Project]| projects.first().is_some_and(|project| project.branch.as_deref() == Some(branch))
    };
    projects_when(&updates, on("main"));
    git(&repo, &["switch", "--quiet", "-c", "tide-fix"]);
    projects_when(&updates, on("tide-fix"));
}

#[test]
fn what_a_turn_changed_shows_while_it_still_works() {
    let home = home("changes-while-working");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    device.send("Please note it slowly", std::slice::from_ref(&project.id), None, None);
    let session = started(&updates);
    let changed =
        sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && known.changes.is_some()));
    let known = changed.into_iter().find(|known| known.id == session).unwrap();
    assert_eq!(known.state, SessionState::Running, "the changes show before the turn ends");
    let changes = known.changes.unwrap();
    assert_eq!((changes.turn, changes.files), (1, 1));
    device.stop(&session);
    ended(&updates, &session, SessionState::Stopped);
}

#[test]
fn what_a_turn_changed_is_the_sessions_changes_and_the_host_serves_them() {
    let home = home("changes");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:03\n").unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    std::fs::write(repo.join("mine.txt"), "the person's own, from before\n").unwrap();
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    assert!(device.does(Call::Send(icebow_proto::Saying {
        text: "What is in here?".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::Here),
        ..icebow_proto::Saying::default()
    })));
    let session = started(&updates);
    assert_eq!(ended(&updates, &session, SessionState::Done).changes, None);
    device.open_changes(&session);
    assert_eq!(refused(&updates), "That session has changed no files.");

    assert!(device.send("Please note it", &[], Some(&session), None));
    let changed =
        sessions_when(&updates, |sessions| sessions.iter().any(|known| known.id == session && known.changes.is_some()));
    let changes = changed.into_iter().find(|known| known.id == session).unwrap().changes.unwrap();
    assert_eq!((changes.turn, changes.files, changes.projects), (2, 2, vec!["tide-tables".to_owned()]));
    ended(&updates, &session, SessionState::Done);
    assert_eq!(git(&repo, &["log", "--oneline"]).lines().count(), 1);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "M tides.csv\n?? mine.txt\n?? notes.txt");
    assert_eq!(git(&repo, &["for-each-ref", "--format=%(refname)", "refs/icebow"]).lines().count(), 4);

    assert!(device.does(Call::Patch {
        session: session.clone(),
        turn: None,
        all_turns: false,
        project: None,
        file: None,
    }));
    let patched = until(&updates, |update| match update {
        Update::Patched(patched) if patched.session == session => Some(patched.clone()),
        _ => None,
    });
    assert_eq!((patched.turn, patched.turns.iter().map(|turn| turn.turn).collect::<Vec<_>>()), (2, vec![2]));
    let place = &patched.projects[0];
    assert_eq!((place.name.as_str(), place.cut), ("tide-tables", false));
    assert_eq!(place.files.len(), 2);
    assert!(place.text.contains("diff --git a/tides.csv b/tides.csv"), "{}", place.text);
    assert!(place.text.contains("+++ b/notes.txt"), "{}", place.text);
    assert!(!place.text.contains("mine.txt"), "what was there before the turn is not its change");

    assert!(device.does(Call::Patch {
        session: session.clone(),
        turn: Some(2),
        all_turns: false,
        project: Some(place.at),
        file: Some("tides.csv".into()),
    }));
    let single = until(&updates, |update| match update {
        Update::Patched(patched)
            if patched.session == session && patched.projects[0].file.as_deref() == Some("tides.csv") =>
        {
            Some(patched.clone())
        }
        _ => None,
    });
    assert!(single.projects[0].text.contains("diff --git a/tides.csv b/tides.csv"));
    assert!(!single.projects[0].text.contains("notes.txt"), "single-file diff includes only the selected file");
    assert_eq!(single.projects[0].files.len(), 2, "file list stays complete while viewing a single file");

    device.open_changes(&session);
    let (openers, opener) = until(&updates, |update| match update {
        Update::Opened { session: of, openers, opener } if *of == session => Some((openers.clone(), opener.clone())),
        _ => None,
    });
    let offered: Vec<_> = openers.iter().map(|opener| (opener.id.as_str(), opener.name.as_str())).collect();
    assert_eq!((offered, opener), (vec![("quill", "Quill")], None));

    let opened = || std::fs::read_to_string(home.join("opened.txt")).unwrap_or_default();
    assert!(device.does(icebow_proto::Call::OpenIn { session: session.clone(), opener: "quill".into() }));
    let asked = common::eventually(|| Some(opened()).filter(|asked| asked.lines().count() >= 4));
    let lines: Vec<&str> = asked.lines().collect();
    assert_eq!(lines[..2], [repo.to_str().unwrap(), "--goto"]);
    assert_eq!(lines[2], format!("{}:1", repo.join("notes.txt").display()));
    assert_eq!(lines[3], format!("{}:3", repo.join("tides.csv").display()));
    device.open_changes(&session);
    let chosen = until(&updates, |update| match update {
        Update::Opened { opener, .. } => Some(opener.clone()),
        _ => None,
    });
    assert_eq!(chosen.as_deref(), Some("quill"));
    device.does(icebow_proto::Call::OpenIn { session: session.clone(), opener: "typewriter".into() });
    assert_eq!(refused(&updates), "This host cannot open things there.");

    assert!(device.send("And note it again", &[], Some(&session), None));
    let later = sessions_when(&updates, |sessions| {
        sessions
            .iter()
            .any(|known| known.id == session && known.changes.as_ref().is_some_and(|changes| changes.turn == 3))
    });
    assert_eq!(later.into_iter().find(|known| known.id == session).unwrap().changes.unwrap().files, 2);
    ended(&updates, &session, SessionState::Done);
    assert!(device.does(Call::Patch {
        session: session.clone(),
        turn: None,
        all_turns: false,
        project: None,
        file: None,
    }));
    let latest = until(&updates, |update| match update {
        Update::Patched(patched) if patched.session == session && patched.turn == 3 => Some(patched.clone()),
        _ => None,
    });
    let said: Vec<_> = latest.turns.iter().map(|turn| turn.said.as_str()).collect();
    assert_eq!(said, ["And note it again", "Please note it"]);

    assert!(device.does(Call::Patch {
        session: session.clone(),
        turn: None,
        all_turns: true,
        project: None,
        file: None,
    }));
    let cumulative = until(&updates, |update| match update {
        Update::Patched(patched) if patched.session == session && patched.all_turns => Some(patched.clone()),
        _ => None,
    });
    assert!(cumulative.all_turns);
    assert_eq!(cumulative.projects[0].files.len(), 2);
}

#[test]
fn archiving_an_unsettled_session_removes_its_worktree_and_a_settled_branch_goes_once_merged_later() {
    let home = home("worktree-later");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let (remote, repo) = (home.join("upstream.git"), home.join("code/tide-tables"));
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
    git(&repo, &["init", "--quiet"]);
    std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\n").unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // 1. Archiving an unsettled worktree session removes its worktree directory.
    let first = icebow_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::New { from: icebow_proto::Base::Current }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(first)));
    let s1 = started(&updates);
    ended(&updates, &s1, SessionState::Done);
    let tree1 = home.join("worktrees").join(&s1.0).join("tide-tables");
    git(&tree1, &["add", "--all"]);
    git(&tree1, &["commit", "--quiet", "-m", "note 1"]);
    assert!(device.does(Call::Archive { session: s1.clone(), archived: true }));
    common::eventually(|| (!tree1.exists()).then_some(()));

    // 2. Settling a session before its branch merges removes the worktree now and deletes the
    //    branch later once it lands, fast-forwarding local `main` to `origin/main`.
    let second = icebow_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::New { from: icebow_proto::Base::Current }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(second)));
    let s2 = started(&updates);
    ended(&updates, &s2, SessionState::Done);
    let tree2 = home.join("worktrees").join(&s2.0).join("tide-tables");
    let branch2 = s2.0.clone();
    git(&tree2, &["add", "--all"]);
    git(&tree2, &["commit", "--quiet", "-m", "note 2"]);
    let head2 = git(&tree2, &["rev-parse", "HEAD"]);

    assert!(device.settle(&s2));
    removed(&repo, &tree2, &branch2);
    assert_eq!(git(&repo, &["branch", "--list", &branch2]), branch2, "unmerged branch stays at first");

    // Push `branch2`'s commit to `origin/main` (as when merged upstream while local `main` lags).
    git(&repo, &["push", "--quiet", "origin", &format!("{head2}:refs/heads/main")]);
    git(&repo, &["update-ref", "refs/remotes/origin/main", &head2]);
    assert!(device.settle(&s2));
    common::eventually(|| git(&repo, &["branch", "--list", &branch2]).is_empty().then_some(()));
    common::eventually(|| (git(&repo, &["rev-parse", "HEAD"]) == head2).then_some(()));
}

#[test]
fn switching_branches_in_a_worktree_to_create_new_prs_cleans_up_worktree_and_branches_on_settle() {
    let home = home("switched-multi-pr-tidy");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    std::fs::write(repo.join("tides.csv"), "mon,04:12\n").unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "first"]);
    let remote = home.join("origin.git");
    git(&home, &["init", "--bare", "--quiet", remote.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&repo, &["push", "--quiet", "-u", "origin", "main"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    let apart = icebow_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::New { from: icebow_proto::Base::Trunk }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);
    let original_branch = session.0.clone();
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");

    // First PR commit on the initial session branch.
    git(&tree, &["add", "--all"]);
    git(&tree, &["commit", "--quiet", "-m", "first PR"]);
    let head_first = git(&tree, &["rev-parse", "HEAD"]);
    assert!(device.does(Call::GitHubLink {
        session: session.clone(),
        link: icebow_proto::GitHubLink {
            kind: icebow_proto::GitHubKind::PullRequest,
            number: 388,
            title: "First PR".into(),
            url: "https://github.com/ada/tide-tables/pull/388".into(),
            state: "merged".into(),
            repo: String::new(),
            head_sha: Some(head_first.clone()),
            draft: false,
            ..icebow_proto::GitHubLink::default()
        },
    }));

    // Switch through detached/origin/main to a brand-new branch for a second PR, and settle right
    // away (even before the background branch poller ticks) with a disposable lockfile present.
    git(&tree, &["checkout", "--quiet", "--detach", "origin/main"]);
    git(&tree, &["switch", "--quiet", "-c", "layerfs-plugin"]);
    std::fs::write(tree.join("plugin.txt"), "layerfs\n").unwrap();
    git(&tree, &["add", "plugin.txt"]);
    git(&tree, &["commit", "--quiet", "-m", "second PR"]);
    let head_second = git(&tree, &["rev-parse", "HEAD"]);
    std::fs::write(tree.join("Cargo.lock"), "disposable\n").unwrap();
    assert!(device.does(Call::GitHubLink {
        session: session.clone(),
        link: icebow_proto::GitHubLink {
            kind: icebow_proto::GitHubKind::PullRequest,
            number: 391,
            title: "Second PR".into(),
            url: "https://github.com/ada/tide-tables/pull/391".into(),
            state: "merged".into(),
            repo: String::new(),
            head_sha: Some(head_second.clone()),
            draft: false,
            ..icebow_proto::GitHubLink::default()
        },
    }));
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == session && s.links.iter().any(|l| l.number == 391))
    });

    assert!(device.settle(&session));
    common::eventually(|| (!tree.exists()).then_some(()));
    common::eventually(|| git(&repo, &["branch", "--list", "layerfs-plugin"]).is_empty().then_some(()));
    common::eventually(|| git(&repo, &["branch", "--list", &original_branch]).is_empty().then_some(()));
    assert_eq!(git(&repo, &["branch", "--list", "main"]), "* main", "trunk is preserved");
    sessions_when(&updates, |sessions| {
        sessions.iter().any(|s| s.id == session && s.settled && s.worktree_branch.is_none())
    });
}

#[test]
fn what_a_person_changes_once_the_turn_is_over_is_not_the_sessions() {
    let home = home("after-the-turn");
    let repo = folder(&home, "tide-tables", false);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["config", "user.name", "Ada"]);
    git(&repo, &["config", "user.email", "ada@example.com"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    device.send("Please note it", std::slice::from_ref(&project.id), None, None);
    let session = started(&updates);
    // Its agent says what it could be asked next only after its turn.
    let known = sessions_when(&updates, |all| {
        all.iter().any(|s| s.id == session && s.state == SessionState::Done && s.next.is_some())
    });
    let own = home.join("worktrees").join(&known[0].id.0).join("tide-tables");
    let tree = if own.is_dir() { own } else { repo.clone() };
    std::fs::write(tree.join("mine.txt"), "the person's own\n").unwrap();
    // The files of an agent at work are looked at again within five seconds.
    std::thread::sleep(std::time::Duration::from_millis(5500));
    let call = Call::Patch { session, turn: None, all_turns: true, project: None, file: None };
    let answer = icebow_client::ask_once(&home, call).unwrap();
    let patched: icebow_proto::Patched = serde_json::from_value(answer["patched"].clone()).unwrap();
    let changed: Vec<_> = patched.projects[0].files.iter().map(|file| file.path.as_str()).collect();
    assert_eq!(changed, ["notes.txt"]);
}

#[test]
fn a_person_commits_pushes_and_discards_a_sessions_work_themselves() {
    let home = home("git-acts");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["config", "user.name", "Ada"]);
    git(&repo, &["config", "user.email", "ada@example.com"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    let there = home.join("there.git");
    git(&home, &["init", "--quiet", "--bare", there.to_str().unwrap()]);
    git(&repo, &["remote", "add", "origin", there.to_str().unwrap()]);
    git(&repo, &["push", "--quiet", "origin", "main"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    let apart = icebow_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::New { from: icebow_proto::Base::Current }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(apart)));
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);

    let asked = |call| -> Result<icebow_proto::Checkout, String> {
        let answer = icebow_client::ask_once(&home, call)?;
        let mut all: Vec<icebow_proto::Checkout> = serde_json::from_value(answer["checkouts"].clone()).unwrap();
        assert_eq!(all.len(), 1);
        Ok(all.remove(0))
    };
    let act = |act| asked(Call::GitAct { session: session.clone(), at: 0, act });
    let loose = |checkout: &icebow_proto::Checkout| checkout.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
    let now = asked(Call::GitStatus { session: session.clone() }).unwrap();
    assert_eq!((loose(&now), now.branch.as_deref()), (vec!["notes.txt".to_owned()], Some(session.0.as_str())));
    let changed = || -> Vec<String> {
        let call = Call::Patch { session: session.clone(), turn: None, all_turns: true, project: None, file: None };
        let answer = icebow_client::ask_once(&home, call).unwrap();
        let patched: icebow_proto::Patched = serde_json::from_value(answer["patched"].clone()).unwrap();
        patched.projects[0].files.iter().map(|file| file.path.clone()).collect()
    };
    let tree = home.join("worktrees").join(&session.0).join("tide-tables");
    std::fs::write(tree.join("mine.txt"), "the person's own").unwrap();
    assert_eq!(changed(), ["notes.txt"]);
    let put_aside = act(icebow_proto::GitAct::Stash).unwrap();
    assert_eq!((loose(&put_aside), put_aside.stashes), (vec![], 1));
    assert!(changed().is_empty(), "what is put aside is not shown as changed");
    let back = act(icebow_proto::GitAct::Unstash).unwrap();
    assert_eq!((loose(&back), back.stashes), (vec!["mine.txt".to_owned(), "notes.txt".to_owned()], 0));
    assert_eq!(changed(), ["notes.txt"], "nor is what the person changed ever counted in");
    assert!(act(icebow_proto::GitAct::Commit { message: " ".into(), push: false }).is_err());

    let pushed = act(icebow_proto::GitAct::Commit { message: "Note it".into(), push: true }).unwrap();
    assert!(pushed.files.is_empty() && !pushed.work.has_unshipped(), "{pushed:?}");
    assert_eq!(git(&there, &["log", "-1", "--format=%s", &session.0]), "Note it");
    let known = sessions_when(&updates, |all| all.iter().any(|one| one.id == session && one.git_work.is_none()));
    assert!(known.iter().any(|one| one.id == session));

    std::fs::write(tree.join("notes.txt"), "spoiled").unwrap();
    let clean = act(icebow_proto::GitAct::Discard { paths: vec!["notes.txt".into()] }).unwrap();
    assert!(clean.files.is_empty());
    assert!(act(icebow_proto::GitAct::Discard { paths: vec!["notes.txt".into()] }).is_err(), "nothing is left to");
    assert!(std::fs::read_to_string(tree.join("notes.txt")).unwrap().starts_with("Noted in turn 1."));
}

#[test]
fn a_person_edits_a_file_of_a_session_but_never_over_what_changed_meanwhile() {
    let home = home("edit-file");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let folder = home.join("code/tide-tables");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = real(&folder);
    let tides = folder.join("tides.csv");
    std::fs::write(&tides, "mon,04:12\r\ntue,05:03\r\n").unwrap();
    std::fs::write(home.join("elsewhere.txt"), "not of the session").unwrap();
    device.add_project(folder.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);
    device.send("Look around", &[project.id], None, None);
    let session = started(&updates);
    ended(&updates, &session, SessionState::Done);

    let ask = |call| icebow_client::ask_once(&home, call);
    let path = || "tides.csv".to_owned();
    let shown = ask(Call::ReadFile { session: session.clone(), path: path() }).unwrap();
    assert_eq!(shown["file"]["can_edit"], true);
    let edit = || -> icebow_proto::FileDraft {
        serde_json::from_value(ask(Call::EditFile { session: session.clone(), path: path() }).unwrap()).unwrap()
    };
    let write = |text: &str, version: &str| -> icebow_proto::FileWritten {
        let call =
            Call::WriteFile { session: session.clone(), path: path(), text: text.into(), version: version.into() };
        serde_json::from_value(ask(call).unwrap()).unwrap()
    };
    let read = edit();
    assert_eq!(read.text, "mon,04:12\ntue,05:03\n");
    let first = write("mon,04:15\ntue,05:03\n", &read.version);
    assert!(first.written);
    assert_eq!(std::fs::read(&tides).unwrap(), b"mon,04:15\r\ntue,05:03\r\n", "its lines end as they did");

    std::fs::write(&tides, "the agent's\n").unwrap();
    let refused = write("mine\n", &first.version);
    assert!(!refused.written);
    assert_eq!(std::fs::read(&tides).unwrap(), b"the agent's\n");
    assert!(write("mine\n", &refused.version).written, "once the person has seen it");
    let mine = edit();
    assert_eq!(mine.text, "mine\n");
    assert!(write("mine\r\nand more\r\n", &mine.version).written);
    assert_eq!(std::fs::read(&tides).unwrap(), b"mine\nand more\n", "its lines end as they did");
    std::fs::write(&tides, b"\xff\xfe not text").unwrap();
    let call =
        Call::WriteFile { session: session.clone(), path: path(), text: "mine\n".into(), version: String::new() };
    let now = ask(call).unwrap()["version"].as_str().unwrap().to_owned();
    let call = Call::WriteFile { session: session.clone(), path: path(), text: "mine\n".into(), version: now };
    assert!(ask(call).is_err(), "what is not text is not written over");
    assert_eq!(std::fs::read(&tides).unwrap(), b"\xff\xfe not text");

    let outside = home.join("elsewhere.txt").to_string_lossy().into_owned();
    assert!(ask(Call::EditFile { session: session.clone(), path: outside }).is_err());
}

#[test]
fn clearing_archived_sessions_keeps_dirty_worktrees_and_clears_finished_ones() {
    let home = home("clear-archived-dirty-wt");
    let _host = host_with(&home, scripted_agent());
    let (device, updates) = device(&home);
    connected(&updates);

    let repo = home.join("tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "--quiet", "-b", "main"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    std::fs::write(repo.join("tides.txt"), "initial\n").unwrap();
    git(&repo, &["add", "--all"]);
    git(&repo, &["commit", "--quiet", "-m", "initial"]);

    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0);

    // 1. Start a worktree session and leave uncommitted edits in its worktree, then archive it.
    let wt_say = icebow_proto::Saying {
        text: "Please note it".into(),
        projects: vec![project.id.clone()],
        branching: Some(icebow_proto::Branching::New { from: icebow_proto::Base::Current }),
        ..icebow_proto::Saying::default()
    };
    assert!(device.ask(Call::Send(wt_say)));
    let dirty_wt = started(&updates);
    ended(&updates, &dirty_wt, SessionState::Done);
    let tree = home.join("worktrees").join(&dirty_wt.0).join("tide-tables");
    std::fs::write(tree.join("uncommitted.txt"), "keep this work\n").unwrap();
    assert!(device.does(Call::Archive { session: dirty_wt.clone(), archived: true }));
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == dirty_wt && s.archived));

    // 2. Start a plain folderless session and archive it too.
    assert!(device.send("Quick question", &[], None, None));
    let plain =
        sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id != dirty_wt && s.state == SessionState::Done))
            .into_iter()
            .find(|s| s.id != dirty_wt)
            .unwrap()
            .id;
    assert!(device.does(Call::Archive { session: plain.clone(), archived: true }));
    sessions_when(&updates, |sessions| sessions.iter().any(|s| s.id == plain && s.archived));

    // Clearing archived sessions deletes `plain` and keeps `dirty_wt` and its worktree intact.
    let answer =
        icebow_client::ask_once(&home, Call::ClearArchived { sessions: vec![dirty_wt.clone(), plain.clone()] })
            .unwrap();
    assert_eq!(answer["cleared"], 1, "answer={answer}");
    assert_eq!(answer["kept"], 1, "answer={answer}");

    let remaining = sessions_when(&updates, |sessions| !sessions.iter().any(|s| s.id == plain));
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].id, dirty_wt);
    assert!(tree.join("uncommitted.txt").is_file(), "dirty worktree must remain on disk");
}

#[test]
fn agy_provider_instructions_and_git_piece_reach_worktree_sessions() {
    let home = home("worktree-provider-words");
    let known = |id: &str, name: &str, flags: &[&str]| icebowd::KnownAgent {
        id: id.into(),
        name: name.into(),
        command: scripted_agent().into_iter().chain(flags.iter().map(|flag| (*flag).to_owned())).collect(),
        found: true,
        listed: None,
    };
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: std::time::Duration::ZERO,
        agent: None,
        agents: vec![known("agy", "agy", &["--antigravity"]), known("quill-acp", "Quill", &[])],
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (device, updates) = device(&home);
    connected(&updates);
    let mut config = icebow_proto::SharedConfig::default();
    config.scoped_words.entry("agy".into()).or_default().all_models =
        icebow_proto::SyncedText { updated_ms: 123, text: "Run git push outside the sandbox.".into() };
    assert!(device.ask(Call::SyncConfig { config }));
    assert!(device.ask(Call::Settings {}));
    until(&updates, |update| match update {
        Update::Settings(s)
            if s.shared_config
                .as_ref()
                .and_then(|c| c.scoped_words.get("agy"))
                .is_some_and(|w| w.all_models.text == "Run git push outside the sandbox.") =>
        {
            Some(())
        }
        _ => None,
    });
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(&repo).unwrap();
    let repo = real(&repo);
    git(&repo, &["init", "--quiet"]);
    git(&repo, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    device.add_project(repo.to_str().unwrap());
    let project = projects_when(&updates, |projects| projects.len() == 1).remove(0).id;
    let apart = || Some(icebow_proto::Branching::New { from: icebow_proto::Base::Current });
    for (agent, projects, branching, has_git, has_agy_words) in [
        ("agy", vec![project.clone()], None, true, true),
        ("agy", vec![project.clone()], apart(), true, true),
        ("agy", Vec::new(), None, false, true),
        ("quill-acp", vec![project.clone()], None, true, false),
        ("quill-acp", vec![project], apart(), true, false),
    ] {
        let place = format!("{agent}, projects: {}, in a worktree: {}", projects.len(), branching.is_some());
        assert!(device.ask(Call::Send(icebow_proto::Saying {
            text: "Say what were you told".into(),
            agent: Some(agent.into()),
            projects,
            branching,
            ..icebow_proto::Saying::default()
        })));
        let session = started(&updates);
        let told = until(&updates, |update| match update {
            Update::Message { text, .. } if text.starts_with("Told: ") => Some(text.clone()),
            _ => None,
        });
        assert!(told.contains("Copy files to hand over"), "{place}: {told}");
        assert_eq!(told.contains("Icebow removes it after merge"), has_git, "{place}: {told}");
        assert_eq!(told.contains("Run git push outside the sandbox."), has_agy_words, "{place}: {told}");
        ended(&updates, &session, SessionState::Done);
    }
}
