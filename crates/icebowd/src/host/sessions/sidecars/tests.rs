use std::{
    collections::HashMap,
    path::PathBuf,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

use icebow_proto::{
    AGENT_AUTO, Call, ConsultSidecar, HostId, Item, Saying, SessionId, SessionState, SidecarAccess, SidecarContextMode,
    SidecarMirror,
};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::bindings::{Awaited, RemoteReturnWatch};
use crate::{
    agent::{Ask, KnownAgent},
    errand::{Asked, Errands},
    host::{
        Host,
        sessions::{Busy, Live, Sessions, compact::CompactionGuard, recover::QuietControl},
        shared::Screen,
    },
    machine::terminals::Terminals,
};

/// A host with a session at work and a provider `second`, which takes what it is told and says nothing.
fn beside(name: &str) -> (PathBuf, Arc<Host>, SessionId, UnboundedReceiver<Ask>) {
    crate::host::plugins::allow_unsandboxed_plugins_on_unsupported_os();
    let home = std::env::temp_dir().join(format!("icebow-beside-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).unwrap();
    let silent: &[&str] = if cfg!(windows) { &["cmd", "/C", "more >NUL"] } else { &["sh", "-c", "cat >/dev/null"] };
    let second = KnownAgent {
        id: "second".into(),
        name: "Second".into(),
        command: silent.iter().map(|word| (*word).to_owned()).collect(),
        found: true,
        listed: None,
    };
    let host =
        Host::open(&home, Duration::from_secs(60), None, vec![second], vec![], None, Arc::new(Terminals::default()))
            .unwrap();
    let main = host.sessions.begin("Ship the search", "", &[], AGENT_AUTO, 0, &Saying::default()).unwrap();
    let told = at_work(&host.sessions, &main, 1);
    (home, host, main, told)
}

fn at_work(sessions: &Sessions, session: &SessionId, turn: u64) -> UnboundedReceiver<Ask> {
    let (asks, told) = unbounded_channel();
    let live = Live {
        id: 7,
        name: "Second".into(),
        asks,
        turn,
        steers: true,
        outputs: HashMap::new(),
        agent_tasks: Vec::new(),
        user_stops: Default::default(),
        busy: Busy::default(),
        words: Default::default(),
        compaction: None,
        compaction_guard: CompactionGuard::default(),
        last_progress: Instant::now(),
        quiet: QuietControl::default(),
    };
    sessions.live().insert(session.clone(), live);
    told
}

fn asks_second(main: &SessionId, text: &str, access: SidecarAccess) -> ConsultSidecar {
    ConsultSidecar {
        session: Some(main.clone()),
        agent: "second".into(),
        context_mode: SidecarContextMode::RepoOnly,
        text: text.into(),
        access,
        wait_seconds: Some(0),
        from_agent: true,
        report: true,
        ..ConsultSidecar::default()
    }
}

fn says(session: &SessionId, text: &str) -> Saying {
    Saying { session: Some(session.clone()), text: text.into(), ..Saying::default() }
}

/// The words of each turn and steer the agent was told so far.
fn words(told: &mut UnboundedReceiver<Ask>) -> String {
    let mut words = String::new();
    while let Ok(ask) = told.try_recv() {
        if let Ask::Turn { text, .. } | Ask::Steer { text, .. } = ask {
            words.push_str(&text);
            words.push('\n');
        }
    }
    words
}

#[tokio::test]
async fn a_sidecar_that_moves_to_another_computer_still_brings_its_reply() {
    let (home, host, main, _told) = beside("moves");
    let sessions = &host.sessions;
    let here = HostId("b".repeat(64));
    icebow_link::pair_with(&icebow_link::other(&home, &here), &here, &["127.0.0.1:4443".into()], "STUDIO").unwrap();
    let gone = HostId("a".repeat(64));
    let asked_on = |computer: &HostId, child: &str| {
        let child = SessionId(child.into());
        let mode = SidecarContextMode::RepoOnly;
        Sessions::bind_remote_sidecar_child(&sessions.shared, &main, "second", computer, &child, "STUDIO", mode, 0, "")
            .unwrap();
        sessions.arm_remote_sidecar_return(RemoteReturnWatch {
            awaited: Awaited { parent: main.clone(), role: "second".into(), child, report_turn: 1 },
            handle: "second".into(),
            peer_id: computer.clone(),
            peer_computer: "STUDIO".into(),
        });
    };
    asked_on(&gone, "w-first");
    sessions.cancel_remote_sidecar_watch(&main, "second");
    asked_on(&here, "w-moved");
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
    let moved =
        Awaited { parent: main.clone(), role: "second".into(), child: SessionId("w-moved".into()), report_turn: 1 };
    assert!(
        Sessions::claim_report(&sessions.shared, &moved).unwrap(),
        "the reply of the sidecar that moved is waited for no more"
    );
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn a_busy_sidecar_is_left_as_it_is_by_a_question_it_cannot_take() {
    let (home, host, main, _told) = beside("busy");
    let first = asks_second(&main, "Inspect slowly", SidecarAccess::ReadOnly);
    let asked = host.consult_on(first, None, Screen::Own, true).await.unwrap();
    let child = SessionId(asked["child"].as_str().unwrap().to_owned());

    let then = asks_second(&main, "Now fix it", SidecarAccess::Workspace);
    let why = host.consult_on(then, None, Screen::Own, true).await.unwrap_err();
    assert!(why.to_string().contains("still going"), "{why:#}");
    let role = host.sessions.store().summary(&child).unwrap().unwrap().role.unwrap();
    assert_eq!(role.access, SidecarAccess::ReadOnly);
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn a_review_kept_for_a_stopped_session_outlasts_what_the_person_says_to_the_sidecar() {
    let (home, host, main, mut told) = beside("kept");
    let sessions = &host.sessions;
    let asked = host
        .consult_on(asks_second(&main, "Review it", SidecarAccess::ReadOnly), None, Screen::Own, true)
        .await
        .unwrap();
    let child = SessionId(asked["child"].as_str().unwrap().to_owned());
    let _beside = at_work(sessions, &child, 1);
    words(&mut told);

    sessions.asking.end(&main, SessionState::Stopped, "The agent could not go on: it crashed.").unwrap();
    sessions.store().append_any(&child, &Item::Message { text: "Found 1 bug.".into(), turn: 1 }).unwrap();
    sessions.asking.end(&child, SessionState::Done, "Found 1 bug.").unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!words(&mut told).contains("Found 1 bug."), "a stopped session is not told yet");

    sessions.send(&says(&child, "What else did you see?"), Screen::Own).unwrap();
    sessions.store().append_any(&child, &Item::Message { text: "Nothing more.".into(), turn: 2 }).unwrap();
    sessions.send(&says(&main, "Go on"), Screen::Own).unwrap();

    let mut heard = String::new();
    for _ in 0..60 {
        heard.push_str(&words(&mut told));
        if heard.contains("Found 1 bug.") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(heard.contains("Found 1 bug."), "the review was lost: {heard}");
    assert!(!heard.contains("Nothing more."), "what the person asked beside stays there: {heard}");
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

/// What the sidecar owed when its turn failed is not paid with what is asked of it beside.
#[tokio::test]
async fn what_is_asked_beside_after_a_turn_that_failed_stays_there() {
    let (home, host, main, mut told) = beside("private");
    let sessions = &host.sessions;
    let asks = |text: &str, report: bool| {
        let asked = ConsultSidecar { report, ..asks_second(&main, text, SidecarAccess::ReadOnly) };
        host.consult_on(asked, None, Screen::Own, true)
    };
    let asked = asks("Review it", true).await.unwrap();
    let child = SessionId(asked["child"].as_str().unwrap().to_owned());
    let _beside = at_work(sessions, &child, 1);
    words(&mut told);
    for session in [&main, &child] {
        sessions.asking.end(session, SessionState::Stopped, "The agent could not go on: it crashed.").unwrap();
    }

    asks("Just between us: does it work?", false).await.unwrap();
    sessions.store().append_any(&child, &Item::Message { text: "It does.".into(), turn: 2 }).unwrap();
    sessions.asking.end(&child, SessionState::Done, "It does.").unwrap();
    sessions.send(&says(&main, "Go on"), Screen::Own).unwrap();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let heard = words(&mut told);
    assert!(heard.contains("Go on") && !heard.contains("It does."), "{heard}");
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn sessions_started_at_once_keep_to_the_most_a_team_may_have() {
    let (home, host, main, _told) = beside("at-once");
    let far = HostId("c".repeat(64));
    icebow_link::pair_with(&icebow_link::other(&home, &far), &far, &["127.0.0.1:4444".into()], "STUDIO").unwrap();
    host.answer_on(Call::Set { key: "team_max_live".into(), value: "2".into() }, None, Screen::Own).await.unwrap();
    let errands = Errands::default();
    let start = || {
        let asked = Asked { computer: "STUDIO".into(), text: "Look into it".into(), ..Asked::default() };
        errands.ask(&host, &main, asked)
    };
    start().unwrap();
    start().unwrap();
    let why = start().unwrap_err();
    assert!(why.to_string().contains("Team live session limit reached (2/2)"), "{why:#}");
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

fn git(repo: &std::path::Path, args: &[&str]) -> String {
    let who = ["-c", "user.name=t", "-c", "user.email=t@t"];
    let done = Command::new("git").args(who).args(args).current_dir(repo).output().unwrap();
    assert!(done.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&done.stderr));
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

#[tokio::test]
async fn the_status_of_the_main_workspace_is_read_as_git_writes_it() {
    let (home, host, main, _told) = beside("status");
    let repo = host.sessions.folders(&main).unwrap().remove(0);
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("lib.rs"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    std::fs::write(repo.join("lib.rs"), "two\n").unwrap();
    let read = host.sessions.read_main_diff_direct(&main, None, None, None).await.unwrap();
    assert_eq!(read["folders"][0]["status"], " M lib.rs", "{read}");
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}

#[tokio::test]
async fn a_mirror_with_an_odd_base_is_told_without_ending_the_call() {
    let (home, host, main, _told) = beside("odd-base");
    let repo = home.join("odd");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    std::fs::write(repo.join("lib.rs"), "one\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let most = crate::files::bundle::MAX_MIRROR_BUNDLE_BYTES;
    let packed = crate::files::bundle::pack_incremental(&repo, &home.join("stage"), &[], most).unwrap();
    let folder = crate::attached::folder(&home).join("0000000000000001");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::copy(packed.bundle.unwrap(), folder.join("repo.bundle")).unwrap();
    let mirror = SidecarMirror {
        name: "odd".into(),
        head: packed.head,
        base: Some("a\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}".into()),
        bundle_id: Some("0000000000000001".into()),
        bundle_name: Some("repo.bundle".into()),
        ..SidecarMirror::default()
    };
    let (places, notes, _) = host.sessions.apply_remote_mirrors(&main, None, &[mirror]);
    assert_eq!(places.len(), 1);
    assert!(notes[0].contains("base a\u{e9}"), "{notes:?}");
    drop(host);
    let _ = std::fs::remove_dir_all(home);
}
