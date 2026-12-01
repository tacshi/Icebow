mod common;

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::Receiver,
    time::Duration,
};

use common::*;
use gannet_client::{Client, Update};
use gannet_proto::{Call, CiState, Project, Saying, SessionId, SessionState, SessionSummary};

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
    let tests = std::env::current_exe().unwrap();
    let program = format!("fake_gh{}", std::env::consts::EXE_SUFFIX);
    let found = tests.ancestors().map(|above| above.join("examples").join(&program)).find(|gh| gh.is_file());
    found.expect("the fake gh is built with the tests").to_string_lossy().into_owned()
}

fn of(sessions: &[SessionSummary], session: &SessionId) -> Option<SessionSummary> {
    sessions.iter().find(|known| known.id == *session).cloned()
}

fn when(updates: &Receiver<Update>, session: &SessionId, done: impl Fn(&SessionSummary) -> bool) -> SessionSummary {
    until_within(updates, Duration::from_secs(20), |update| match update {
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
    assert!(device.send("Look around", std::slice::from_ref(&project.id), None, None));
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

#[test]
fn a_push_offers_to_watch_its_ci_and_once_agreed_a_failure_offers_to_fix_it_and_tells_the_agent_once() {
    unsafe {
        std::env::set_var("GANNET_GH", fake_gh());
        std::env::set_var("GANNET_FAKE_CI", "failure");
    }
    let (home, folder) = pushed_repository("ci");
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
    let told = |text: &str| text.contains("(Gannet: CI failed for ") && text.contains("gh run view 77 --log-failed");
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
    unsafe {
        std::env::set_var("GANNET_GH", fake_gh());
    }
    let (home, folder) = pushed_repository("ci-pr");
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder.to_str().unwrap()));
    let project: Project = until(&updates, |update| match update {
        Update::Projects(projects) => projects.first().cloned(),
        _ => None,
    });
    let apart =
        Saying { text: "Note it and push".into(), projects: vec![project.id], worktree: true, ..Saying::default() };
    assert!(device.does(Call::Send(apart)));
    let session = until(&updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    let branch = format!("gannet/{}", session.0);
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
    let _ = std::fs::remove_dir_all(&home);
}
