mod common;

use std::{path::Path, process::Command, time::Duration};

use common::*;
use tern_client::Update;
use tern_proto::{CiState, Project, SessionId, SessionState, SessionSummary};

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

fn when(
    updates: &std::sync::mpsc::Receiver<Update>,
    session: &SessionId,
    done: impl Fn(&SessionSummary) -> bool,
) -> SessionSummary {
    until_within(updates, Duration::from_secs(20), |update| match update {
        Update::Sessions(sessions) => of(sessions, session).filter(&done),
        _ => None,
    })
}

#[test]
fn a_push_whose_ci_fails_says_so_offers_to_fix_it_and_tells_the_agent_once() {
    unsafe {
        std::env::set_var("TERN_GH", fake_gh());
        std::env::set_var("TERN_FAKE_CI", "failure");
    }
    let home = home("ci");
    let (remote, folder) = (home.join("remote.git"), home.join("storefront"));
    std::fs::create_dir_all(&folder).unwrap();
    git(&home, &["init", "--quiet", "--bare", remote.to_str().unwrap()]);
    git(&folder, &["init", "--quiet"]);
    std::fs::write(folder.join("tides.csv"), "mon,04:12\n").unwrap();
    git(&folder, &["add", "--all"]);
    git(&folder, &["commit", "--quiet", "-m", "first"]);
    git(&folder, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(&folder, &["push", "--quiet", "-u", "origin", "main"]);
    let _host = host_with_agent(&home);
    let (device, updates) = device(&home);
    connected(&updates);
    assert!(device.add_project(folder.to_str().unwrap()));
    let project: Project = until(&updates, |update| match update {
        Update::Projects(projects) => projects.first().cloned(),
        _ => None,
    });
    assert!(device.send("Look around", std::slice::from_ref(&project.id), None, None));
    let session = until(&updates, |update| match update {
        Update::Started(session) => Some(session.clone()),
        _ => None,
    });
    let quiet = when(&updates, &session, |known| known.state == SessionState::Done);
    assert_eq!(quiet.ci, None, "a turn that pushed nothing has no CI to watch");
    assert!(device.send("Note it and push", &[], Some(&session), None));
    let watched = when(&updates, &session, |known| known.ci.is_some());
    let ci = watched.ci.unwrap();
    assert_eq!((ci.state, ci.branch.as_str()), (CiState::Running, "main"));
    let failed = when(&updates, &session, |known| known.ci.as_ref().is_some_and(|ci| ci.state == CiState::Failed));
    assert_eq!(failed.says, "CI failed: daemon (windows-latest)");
    assert_eq!(failed.next.as_deref(), Some("Fix CI"));
    assert!(!failed.settled);
    let ci = failed.ci.unwrap();
    assert_eq!(ci.failed, ["daemon (windows-latest)"]);
    assert_eq!(ci.url, "https://github.com/ada/storefront/actions/runs/77");
    let told = |text: &str| text.contains("(Tern: CI failed for ") && text.contains("gh run view 77 --log-failed");
    assert!(device.send("Fix CI", &[], Some(&session), None));
    let fixing = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 3") => Some(text.clone()),
        _ => None,
    });
    assert!(told(&fixing), "the agent is told what failed: {fixing}");
    assert!(device.send("And again", &[], Some(&session), None));
    let again = until(&updates, |update| match update {
        Update::Message { text, .. } if text.contains("turn 4") => Some(text.clone()),
        _ => None,
    });
    assert!(!told(&again), "the agent is told once: {again}");
    let _ = std::fs::remove_dir_all(&home);
}
