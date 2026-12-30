use crate::common;

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::Receiver,
    time::Duration,
};

use common::*;
use icebow_client::{Client, ForgeItem, Update};
use icebow_proto::{
    AutoMergeStop, Base, Branching, Call, CiState, GitHubApproval, GitHubDetail, GitHubKind, GitHubLink, MergeMethod,
    Project, Saying, SessionId, SessionState, SessionSummary,
};

fn git(folder: &Path, args: &[&str]) {
    let done = Command::new("git")
        .arg("-C")
        .arg(folder)
        .args(["-c", "user.name=Ada", "-c", "user.email=ada@example.com", "-c", "init.defaultBranch=main"])
        .args(args)
        .output()
        .unwrap();
    assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
}

fn fake_gh() -> String {
    built_example("fake_gh").to_string_lossy().into_owned()
}

fn of(sessions: &[SessionSummary], session: &SessionId) -> Option<SessionSummary> {
    sessions.iter().find(|known| known.id == *session).cloned()
}

fn when(updates: &Receiver<Update>, session: &SessionId, done: impl Fn(&SessionSummary) -> bool) -> SessionSummary {
    until(updates, |update| match update {
        Update::Sessions(sessions) => of(sessions, session).filter(&done),
        _ => None,
    })
}

/// A repository pushed once to a remote beside it, so what a turn pushes has somewhere to go.
fn pushed_repository(name: &str) -> (PathBuf, PathBuf) {
    let home = home(name);
    let (remote, folder) = (home.join("remote.git"), home.join("storefront"));
    std::fs::create_dir_all(&folder).unwrap();
    git(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
    git(&folder, &["init", "--quiet"]);
    std::fs::write(folder.join("tides.csv"), "mon,04:12\n").unwrap();
    git(&folder, &["add", "--all"]);
    git(&folder, &["commit", "--quiet", "-m", "first"]);
    git(&folder, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&folder, &["push", "--quiet", "-u", "origin", "main"]);
    (home, folder)
}

/// A session begun in `folder`, its first turn over without a push.
fn begun(device: &Client, updates: &Receiver<Update>, folder: &Path) -> SessionId {
    assert!(device.add_project(folder.to_str().unwrap()));
    let project: Project = until(updates, |update| match update {
        Update::Projects(projects) => projects.first().cloned(),
        _ => None,
    });
    assert!(device.does(Call::Send(Saying {
        text: "Look around".into(),
        projects: vec![project.id.clone()],
        branching: Some(Branching::Here),
        ..Saying::default()
    })));
    let session = until(updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    let quiet = when(updates, &session, |known| known.state == SessionState::Done);
    assert_eq!(quiet.ci, None, "a turn that pushed nothing has no CI to watch");
    session
}

fn offers(session: &SessionSummary) -> bool {
    session.ci.as_ref().is_some_and(|ci| ci.state == CiState::Offered)
}

fn configure_ci_host(home: &Path, fake_ci: Option<&str>) {
    let mut overrides = icebowd::HostOverrides::new();
    overrides.isolate_process_proxy = true;
    overrides.no_node_download = true;
    overrides.gh = Some(fake_gh().into());
    overrides.fake_ci = fake_ci.map(str::to_owned);
    icebowd::set_host_overrides(home, overrides);
}

#[test]
fn a_push_offers_to_watch_its_ci_and_once_agreed_a_failure_offers_to_fix_it_and_tells_the_agent_once() {
    let (home, folder) = pushed_repository("ci");
    configure_ci_host(&home, Some("failure"));
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let session = begun(&device, &updates, &folder);
    let offered = |updates: &Receiver<Update>| when(updates, &session, offers);
    assert!(device.send("Note it and push", &[], Some(&session), None));
    let ci = offered(&updates).ci.unwrap();
    assert_eq!(ci.branch, "main");
    assert!(device.does(Call::WatchCi { session: session.clone(), watch: false }));
    let declined = when(&updates, &session, |known| known.ci.is_none());
    assert_eq!(declined.state, SessionState::Done);
    assert!(device.send("Note it again and push", &[], Some(&session), None));
    offered(&updates);
    std::thread::sleep(Duration::from_secs(4));
    let unasked = updates.try_iter().any(|update| match update {
        Update::Sessions(sessions) => {
            of(&sessions, &session).and_then(|known| known.ci).is_some_and(|ci| ci.state != CiState::Offered)
        }
        _ => false,
    });
    assert!(!unasked, "nothing is watched until the person agrees");
    assert!(device.does(Call::WatchCi { session: session.clone(), watch: true }));
    when(&updates, &session, |known| known.ci.as_ref().is_some_and(|ci| ci.state == CiState::Running));
    let failed = when(&updates, &session, |known| known.ci.as_ref().is_some_and(|ci| ci.state == CiState::Failed));
    assert_eq!(failed.says, "CI failed: daemon (windows-latest)");
    assert_eq!(failed.next.as_deref(), Some("Fix CI"));
    assert!(!failed.settled);
    let ci = failed.ci.unwrap();
    assert_eq!(ci.failed, ["daemon (windows-latest)"]);
    assert_eq!(ci.url, "https://github.com/ada/storefront/actions/runs/77");
    let told = |text: &str| text.contains("(Icebow: CI failed for ") && text.contains("gh run view 77 --log-failed");
    assert!(device.send("Fix CI", &[], Some(&session), None));
    let fixing = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 4") => Some(text.clone()),
        _ => None,
    });
    assert!(told(&fixing), "the agent is told what failed: {fixing}");
    assert!(device.send("And again", &[], Some(&session), None));
    let again = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 5") => Some(text.clone()),
        _ => None,
    });
    assert!(!told(&again), "the agent is told once: {again}");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn saying_something_new_to_the_session_takes_back_the_offer_to_watch_its_ci() {
    let (home, folder) = pushed_repository("ci-passed-over");
    configure_ci_host(&home, None);
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    let session = begun(&device, &updates, &folder);
    assert!(device.send("Now push it", &[], Some(&session), None));
    when(&updates, &session, |known| offers(known) && known.state == SessionState::Done);
    assert!(device.send("Look around again", &[], Some(&session), None));
    when(&updates, &session, |known| known.ci.is_none());
    let done = when(&updates, &session, |known| known.state == SessionState::Done);
    assert_eq!(done.ci, None, "the offer stays taken back once the turn that passed it over ends");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_branch_pushed_with_no_pull_request_offers_one_and_once_opened_its_checks_are_followed_until_its_merge_settles_it()
{
    let (home, folder) = pushed_repository("ci-pr");
    configure_ci_host(&home, None);
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder.to_str().unwrap()));
    let project: Project = until(&updates, |update| match update {
        Update::Projects(projects) => projects.first().cloned(),
        _ => None,
    });
    let apart = Saying {
        text: "Note it and push".into(),
        projects: vec![project.id],
        branching: Some(Branching::New { from: Base::Current }),
        ..Saying::default()
    };
    assert!(device.does(Call::Send(apart)));
    let session = until(&updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    let branch = session.0.clone();
    let offered = when(&updates, &session, |known| known.ci.as_ref().is_some_and(|ci| ci.state == CiState::PrOffered));
    assert_eq!(offered.ci.unwrap().branch, branch, "a branch of its own pushed offers a pull request, not its CI");

    assert!(device.does(Call::OpenPr { session: session.clone(), open: true }));
    let asked = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 2") => Some(text.clone()),
        _ => None,
    });
    assert!(asked.contains(&format!("Open a pull request for {branch}.")), "the agent is asked to open it: {asked}");
    let following = when(&updates, &session, |known| {
        known.ci.as_ref().is_some_and(|ci| ci.pr.is_some() && ci.state != CiState::PrOpening)
    });
    let ci = following.ci.unwrap();
    assert_eq!(ci.pr.map(|pr| pr.number), Some(7), "its checks are followed without asking again");
    assert!(matches!(ci.state, CiState::Running | CiState::Passed | CiState::Failed));
    assert!(!following.settled);

    std::fs::write(folder.join(".git").join("fake-pr"), "MERGED").unwrap();
    std::thread::sleep(Duration::from_millis(10_500));
    assert!(device.does(Call::InFront {}));
    let merged = when(&updates, &session, |known| known.settled);
    assert_eq!(merged.state, SessionState::Done, "merged on GitHub, it settles as soon as the person looks");
    let ci = merged.ci.expect("the pull request stays on the session");
    assert_eq!((ci.state, ci.pr.map(|pr| pr.number)), (CiState::Merged, Some(7)), "its checks are followed no more");
    // Its branch goes too, though none of its commits is in main here, as after a squash merge.
    eventually(|| {
        let left = Command::new("git").arg("-C").arg(&folder).args(["branch", "--list", &branch]).output().unwrap();
        left.stdout.trim_ascii().is_empty().then_some(())
    });
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn revision_bound_files_thread_pages_and_job_logs_reach_the_client() {
    let (home, folder) = pushed_repository("gh-pages");
    configure_ci_host(&home, None);
    git(&folder, &["remote", "set-url", "origin", "https://github.com/ada/storefront.git"]);
    let head = Command::new("git").arg("-C").arg(&folder).args(["rev-parse", "HEAD"]).output().unwrap();
    let head = String::from_utf8(head.stdout).unwrap().trim().to_owned();
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder.to_str().unwrap()));
    let project = until(&updates, |update| match update {
        Update::Projects(projects) => projects.first().map(|p| p.id.clone()),
        _ => None,
    });
    let files = |head| Call::GitHubPullFiles { project: project.clone(), number: 12, head };
    assert!(device.does(files(head.clone())));
    let (revision, files_seen) = until(&updates, |update| match update {
        Update::GitHubPullFiles { head, files, .. } => Some((head.clone(), files.len())),
        _ => None,
    });
    assert_eq!((revision, files_seen), (head.clone(), 101));
    assert!(device.does(files("obsolete".into())));
    assert!(
        until(&updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        })
        .contains("pull request changed")
    );
    let url = "https://github.com/ada/storefront/actions/runs/77/job/88";
    assert!(device.does(Call::GitHubCheckLog {
        project: project.clone(),
        commit: head,
        check: "test".into(),
        url: url.into(),
        tail_lines: None
    }));
    let log = until(&updates, |update| match update {
        Update::GitHubCheckLog { log, .. } => Some(log.clone()),
        _ => None,
    });
    assert_eq!(log, "only job 88");
    let latest: Vec<_> =
        (2..=21).map(|i| serde_json::json!({"id":i.to_string(),"body":format!("reply {i}")})).collect();
    let pr = serde_json::json!({"number":12,"title":"Review","reviewThreads":{"nodes":[{"id":"thread","comments":{"nodes":latest,"pageInfo":{"hasPreviousPage":true,"startCursor":"previous"}}}]}});
    std::fs::write(
        folder.join(".git/fake-graphql.json"),
        serde_json::json!({"data":{"repository":{"pullRequest":pr}}}).to_string(),
    )
    .unwrap();
    assert!(device.does(Call::GitHubDetail { project, kind: GitHubKind::PullRequest, number: 12 }));
    let detail = until(&updates, |update| match update {
        Update::GitHubDetail(d) => Some(d.clone()),
        _ => None,
    });
    let GitHubDetail::Pull(pr) = *detail else { panic!("expected a pull request") };
    assert_eq!(pr.threads[0].body, "reply 21");
    assert_eq!(pr.threads[0].comments.len(), 21);
    assert_eq!(pr.threads[0].comments[0].body, "First reply");
}

#[test]
fn browsing_linking_expected_head_sha_merge_and_approval_gate_work_end_to_end() {
    let home = home("gh-e2e");
    configure_ci_host(&home, None);
    let folder = home.join("storefront");
    std::fs::create_dir_all(&folder).unwrap();
    git(&folder, &["init", "--quiet"]);
    std::fs::write(folder.join("tides.csv"), "mon,04:12\n").unwrap();
    git(&folder, &["add", "--all"]);
    git(&folder, &["commit", "--quiet", "-m", "first"]);
    git(&folder, &["remote", "add", "origin", "https://github.com/ada/storefront.git"]);
    let head_out = Command::new("git").arg("-C").arg(&folder).args(["rev-parse", "HEAD"]).output().unwrap();
    let head = String::from_utf8_lossy(&head_out.stdout).trim().to_owned();
    std::fs::write(folder.join(".git/fake-open-pr"), "main").unwrap();

    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);

    assert!(device.add_project(folder.to_str().unwrap()));
    let project: Project = until(&updates, |update| match update {
        Update::Projects(projects) => projects.first().cloned(),
        _ => None,
    });
    assert!(project.github, "a project with a GitHub origin remote is marked github=true");

    assert!(device.does(Call::GitHubList {
        exclude_github: false,
        project: Some(project.id.clone()),
        kind: GitHubKind::PullRequest,
        state: "open".into(),
        query: String::new(),
        author: None,
    }));
    let list = until(&updates, |update| match update {
        Update::GitHubList { list: Ok(list), .. } => Some(list.clone()),
        _ => None,
    });
    assert_eq!(list.pulls.len(), 1);
    assert_eq!(list.pulls[0].number, 12);
    assert_eq!(list.pulls[0].project.as_ref(), Some(&project.id), "each one says which project it is in");
    assert!(list.pulls[0].linked_sessions.is_empty());

    assert!(device.does(Call::GitHubDetail { project: project.id.clone(), kind: GitHubKind::Issue, number: 18 }));
    let detail = until(&updates, |update| match update {
        Update::GitHubDetail(detail) => Some(detail.clone()),
        _ => None,
    });
    let GitHubDetail::Issue(issue) = *detail else { panic!("expected issue detail") };
    assert_eq!(issue.summary.number, 18);
    let served = &issue.pictures["https://github.com/ada/storefront/blob/main/docs/mock.png?raw=true"];
    let picture = icebow_client::fetch_bytes(served, 1024).expect("the host fetches a private picture with gh");
    assert_eq!(picture, b"\x89PNG\r\n\x1a\nmock");

    let pr_link = GitHubLink {
        kind: GitHubKind::PullRequest,
        number: 12,
        title: "Fix the Tuesday times".into(),
        url: "https://github.com/ada/storefront/pull/12".into(),
        state: "open".into(),
        repo: "ada/storefront".into(),
        head_sha: Some(head.clone()),
        draft: false,
        ..GitHubLink::default()
    };
    assert!(device.does(Call::Send(Saying {
        text: "Review PR #12".into(),
        projects: vec![project.id.clone()],
        links: vec![pr_link],
        ..Saying::default()
    })));
    let session = until(&updates, |update| match update {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    let done = when(&updates, &session, |s| s.state == SessionState::Done);
    assert_eq!(done.links.len(), 1);
    assert_eq!(done.links[0].number, 12);
    assert!(done.pr_watch.as_ref().is_some_and(|w| w.number == 12 && !w.auto_wake));

    assert!(device.does(Call::GitHubList {
        exclude_github: false,
        project: None,
        kind: GitHubKind::PullRequest,
        state: "open".into(),
        query: String::new(),
        author: None,
    }));
    let list_after = until(&updates, |update| match update {
        Update::GitHubList { list: Ok(list), .. } => Some(list.clone()),
        _ => None,
    });
    assert_eq!(list_after.pulls[0].linked_sessions, std::slice::from_ref(&session));
    assert_eq!(list_after.pulls[0].project.as_ref(), Some(&project.id), "listed across all projects");

    assert!(device.does(Call::GitHubWatchPr {
        session: session.clone(),
        number: None,
        auto_wake: Some(true),
        watch: true,
    }));
    when(&updates, &session, |s| s.pr_watch.as_ref().is_some_and(|w| w.auto_wake));

    assert!(device.does(Call::GitHubMerge {
        project: project.id.clone(),
        number: 12,
        expected_head_sha: "0000000000".into(),
        method: MergeMethod::Squash,
        title: String::new(),
        session: Some(session.clone()),
    }));
    let refused = until(&updates, |update| match update {
        Update::Refused(why) => Some(why.clone()),
        _ => None,
    });
    assert!(refused.contains("moved to"), "expected SHA mismatch refusal: {refused}");

    let expired = icebow_client::ask_once(
        &home,
        Call::GitHubRequestApproval {
            session: session.clone(),
            approval: GitHubApproval::Merge {
                number: 12,
                expected_head_sha: head.clone(),
                method: MergeMethod::Squash,
                summary: String::new(),
            },
            wait: 1,
        },
    )
    .unwrap();
    assert!(expired["told"].as_str().unwrap().contains("expired"));
    let stale = when(&updates, &session, |s| s.request.is_some()).request.unwrap();
    when(&updates, &session, |s| s.state == SessionState::Done && s.request.is_none());
    assert!(
        icebow_client::ask_once(
            &home,
            Call::Choose {
                session: session.clone(),
                request: stale.id,
                choice: "allow".into(),
                override_agent: None,
                override_chosen: Vec::new(),
            }
        )
        .is_err()
    );

    let (home_bg, session_bg, head_bg) = (home.clone(), session.clone(), head.clone());
    let approval_thread = std::thread::spawn(move || {
        icebow_client::ask_once(
            &home_bg,
            Call::GitHubRequestApproval {
                session: session_bg,
                approval: GitHubApproval::Merge {
                    number: 12,
                    expected_head_sha: head_bg,
                    method: MergeMethod::Squash,
                    summary: "All tests green".into(),
                },
                wait: 20,
            },
        )
    });
    let waiting = when(&updates, &session, |s| s.state == SessionState::Waiting && s.request.is_some());
    let req = waiting.request.unwrap();
    assert!(req.title.contains("Merge PR #12"));
    assert!(device.does(Call::Choose {
        session: session.clone(),
        request: req.id,
        choice: "allow".into(),
        override_agent: None,
        override_chosen: Vec::new(),
    }));
    let told = approval_thread.join().unwrap().unwrap();
    assert!(told["told"].as_str().unwrap().contains("Merged PR #12"), "{told}");

    let settled = when(&updates, &session, |s| s.settled && s.links.iter().any(|l| l.state == "merged"));
    assert!(settled.settled);
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn an_in_place_session_whose_pull_request_merges_returns_the_repo_to_main_and_deletes_its_branch() {
    let home = home("gh-inplace-tidy");
    configure_ci_host(&home, None);
    let folder = home.join("storefront");
    std::fs::create_dir_all(&folder).unwrap();
    git(&folder, &["init", "--quiet"]);
    std::fs::write(folder.join("tides.csv"), "mon,04:12\n").unwrap();
    git(&folder, &["add", "--all"]);
    git(&folder, &["commit", "--quiet", "-m", "first"]);
    git(&folder, &["remote", "add", "origin", "https://github.com/ada/storefront.git"]);

    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder.to_str().unwrap()));
    let project: Project = until(&updates, |update| match update {
        Update::Projects(projects) => projects.first().cloned(),
        _ => None,
    });
    assert!(device.does(Call::Send(Saying {
        text: "Look around".into(),
        projects: vec![project.id.clone()],
        branching: Some(Branching::Here),
        ..Saying::default()
    })));
    let session = until(&updates, |update| match update {
        Update::Started(id) => Some(id.clone()),
        _ => None,
    });
    when(&updates, &session, |s| s.state == SessionState::Done);

    // Simulate the agent switching `folder` onto `tide-fix`, committing, and linking PR #12.
    git(&folder, &["switch", "--quiet", "-c", "tide-fix"]);
    std::fs::write(folder.join("tides.csv"), "mon,04:12\ntue,05:10\n").unwrap();
    git(&folder, &["commit", "--quiet", "-am", "fix tuesday"]);
    let head_out = Command::new("git").arg("-C").arg(&folder).args(["rev-parse", "HEAD"]).output().unwrap();
    let head = String::from_utf8_lossy(&head_out.stdout).trim().to_owned();
    std::fs::write(folder.join(".git/fake-open-pr"), "tide-fix").unwrap();

    assert!(device.does(Call::GitHubLink {
        session: session.clone(),
        link: GitHubLink {
            kind: GitHubKind::PullRequest,
            number: 12,
            title: String::new(),
            url: String::new(),
            state: String::new(),
            repo: String::new(),
            head_sha: Some(head.clone()),
            draft: false,
            ..GitHubLink::default()
        },
    }));
    when(&updates, &session, |s| s.links.iter().any(|l| l.number == 12));

    let pull = ForgeItem { project: project.id.clone(), kind: GitHubKind::PullRequest, number: 12 };
    let approve = Call::GitHubReview {
        project: project.id.clone(),
        number: 12,
        verdict: icebow_proto::ReviewVerdict::Approve,
        body: String::new(),
        expected_head_sha: Some(head.clone()),
        session: None,
    };
    assert!(device.act_on(pull.clone(), approve));
    let reviewed = until(&updates, |update| match update {
        Update::GitHubActed { on, done } if *on == pull => Some(done.clone()),
        _ => None,
    });
    let Ok(Some(reviewed)) = reviewed else { panic!("the review does not say how it is now: {reviewed:?}") };
    let GitHubDetail::Pull(reviewed) = *reviewed else { panic!("expected pull detail") };
    assert_eq!(reviewed.summary.reviewed_head_sha.as_ref(), Some(&head));
    let sent = std::fs::read_to_string(folder.join(".git/fake-reviewed")).unwrap();
    assert!(sent.contains("APPROVE") && sent.contains(&head), "{sent}");

    let merge = Call::GitHubMerge {
        project: project.id.clone(),
        number: 12,
        expected_head_sha: head,
        method: MergeMethod::Squash,
        title: "Fix Tuesday (#12)".into(),
        session: None,
    };
    assert!(device.act_on(pull, merge));
    let mut acted = None;
    let mut settled = false;
    until(&updates, |update| {
        match update {
            Update::GitHubActed { done, .. } => acted = done.clone().unwrap(),
            Update::Sessions(sessions) if of(sessions, &session).is_some_and(|s| s.settled) => settled = true,
            _ => {}
        }
        (acted.is_some() && settled).then_some(())
    });
    let GitHubDetail::Pull(pull) = *acted.unwrap() else { panic!("expected pull detail") };
    assert_eq!(pull.branch, icebow_proto::BranchLeft::Deleted, "session-made branch is deleted on merge");
    assert!(folder.join(".git/fake-branch-deleted").exists(), "deleted on GitHub too");
    let asked = std::fs::read_to_string(folder.join(".git/fake-merged")).unwrap();
    assert!(asked.ends_with("--subject Fix Tuesday (#12)"), "{asked}");
    assert!(settled);
    let current = Command::new("git").arg("-C").arg(&folder).args(["branch", "--show-current"]).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&current.stdout).trim(), "main", "repository returns to main");
    let left = Command::new("git").arg("-C").arg(&folder).args(["branch", "--list", "tide-fix"]).output().unwrap();
    assert!(left.stdout.trim_ascii().is_empty(), "local feature branch is deleted");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_linked_pull_request_left_to_merge_merges_at_the_commit_agreed_to_and_settles_its_session() {
    let home = home("gh-auto-merge");
    configure_ci_host(&home, None);
    let folder = home.join("storefront");
    std::fs::create_dir_all(&folder).unwrap();
    git(&folder, &["init", "--quiet"]);
    git(&folder, &["commit", "--quiet", "--allow-empty", "-m", "first"]);
    git(&folder, &["remote", "add", "origin", "https://github.com/ada/storefront.git"]);
    let head = Command::new("git").arg("-C").arg(&folder).args(["rev-parse", "HEAD"]).output().unwrap();
    let head = String::from_utf8_lossy(&head.stdout).trim().to_owned();

    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder.to_str().unwrap()));
    let project = until(&updates, |update| match update {
        Update::Projects(projects) => projects.first().map(|project| project.id.clone()),
        _ => None,
    });
    assert!(device.does(Call::Send(Saying {
        text: "Look around".into(),
        projects: vec![project.clone()],
        branching: Some(Branching::Here),
        ..Saying::default()
    })));
    let session = until(&updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    when(&updates, &session, |known| known.state == SessionState::Done);

    let agree = |expected_head_sha: &str| Call::GitHubAutoMerge {
        project: project.clone(),
        session: session.clone(),
        number: 12,
        expected_head_sha: expected_head_sha.into(),
        method: MergeMethod::Rebase,
        title: String::new(),
    };
    let refusal = || {
        until(&updates, |update| match update {
            Update::Refused(why) => Some(why.clone()),
            _ => None,
        })
    };
    assert!(device.does(agree(&head)));
    assert!(refusal().contains("not linked"), "only a session's own pull request");

    let link = GitHubLink {
        kind: GitHubKind::PullRequest,
        number: 12,
        url: "https://github.com/ada/storefront/pull/12".into(),
        state: "open".into(),
        repo: "ada/storefront".into(),
        ..GitHubLink::default()
    };
    assert!(device.does(Call::GitHubLink { session: session.clone(), link }));
    when(&updates, &session, |s| s.links.len() == 1);

    let stopped = |s: &SessionSummary| s.pr_watch.as_ref().and_then(|watch| watch.auto_merge_stopped.clone());
    assert!(device.does(agree("0000000000000000000000000000000000000000")));
    let moved = when(&updates, &session, |s| stopped(s).is_some());
    assert_eq!(stopped(&moved), Some(AutoMergeStop::NewCommit { head_sha: head.clone() }));
    assert!(moved.says.contains("Auto-merge of PR #12 cancelled"), "{}", moved.says);
    assert!(!folder.join(".git/fake-merged").exists(), "a commit nobody agreed to is not merged");

    assert!(device.does(agree(&head)));
    when(&updates, &session, |s| s.pr_watch.as_ref().is_some_and(|w| w.auto_merge.is_some()) && stopped(s).is_none());
    when(&updates, &session, |s| s.settled && s.links.iter().any(|l| l.state == "merged"));
    let merged = std::fs::read_to_string(folder.join(".git/fake-merged")).unwrap();
    assert!(merged.contains("--rebase") && merged.contains(&format!("--match-head-commit {head}")), "{merged}");
    let _ = std::fs::remove_dir_all(&home);
}
