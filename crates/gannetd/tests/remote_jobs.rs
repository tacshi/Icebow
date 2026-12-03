mod common;

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::Receiver,
    time::Duration,
};

use common::{Person, connected, device, home, invited, sessions_when, until};
use gannet_client::{Client, Update};
use gannet_proto::{
    Call, Described, ErrandState, JobShell, ProjectId, RemoteJob, Request, SessionId, SessionState, SessionSummary,
};
use gannetd::{Config, Running};

fn start_requester(home: &Path) -> Running {
    gannetd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: Some(common::scripted_agent()),
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(gannet_link::Relays::Off),
    })
    .unwrap()
}

/// Target build host with NO AI agents installed at all.
fn start_agentless_target(home: &Path) -> Running {
    gannetd::start(Config {
        home: home.to_path_buf(),
        pace: Duration::ZERO,
        agent: None,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: true,
        relays: Some(gannet_link::Relays::Off),
    })
    .unwrap()
}

struct Pair {
    req_home: PathBuf,
    target_home: PathBuf,
    req: Client,
    req_updates: Receiver<Update>,
    _target: Client,
    _hosts: (Running, Running),
}

fn pair_hosts(name: &str) -> Pair {
    let (req_home, target_home) = (home(&format!("{name}-req")), home(&format!("{name}-target")));
    let hosts = (start_requester(&req_home), start_agentless_target(&target_home));
    let (req, req_updates) = device(&req_home);
    let (target, target_updates) = device(&target_home);
    connected(&req_updates);
    connected(&target_updates);

    assert!(req.does(Call::Set { key: "name".into(), value: "The PC".into() }));
    until(&req_updates, |u| matches!(u, Update::Settings(_)).then_some(()));
    assert!(target.does(Call::Set { key: "name".into(), value: "The Mac".into() }));
    until(&target_updates, |u| matches!(u, Update::Settings(_)).then_some(()));

    assert!(target.does(Call::Invite {}));
    let code = invited(&target_updates);
    let joined = gannet_client::join(&req_home, &code, "The PC", true).unwrap();
    assert_eq!(joined.name.as_deref(), Some("The Mac"));

    Pair { req_home, target_home, req, req_updates, _target: target, _hosts: hosts }
}

fn git_in(dir: &Path, args: &[&str]) {
    let status = Command::new("git").arg("-C").arg(dir).args(args).status().unwrap();
    assert!(status.success(), "git {args:?} failed");
}

fn init_sample_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git_in(dir, &["init"]);
    git_in(dir, &["config", "user.name", "Test"]);
    git_in(dir, &["config", "user.email", "test@example.com"]);
    std::fs::write(dir.join("version.txt"), "1.0.0\n").unwrap();
    git_in(dir, &["add", "."]);
    git_in(dir, &["commit", "-m", "init"]);
}

fn start_live_session(pair: &Pair, project_dir: Option<&Path>) -> SessionId {
    let projects = match project_dir {
        Some(dir) => {
            assert!(pair.req.does(Call::AddProject { path: dir.to_string_lossy().into_owned() }));
            let list = until(&pair.req_updates, |u| match u {
                Update::Projects(all) if !all.is_empty() => Some(all.clone()),
                _ => None,
            });
            vec![list[0].id.clone()]
        }
        None => Vec::<ProjectId>::new(),
    };
    assert!(pair.req.send("build this and hold on", &projects, None, None));
    let running =
        sessions_when(&pair.req_updates, |sessions| sessions.first().is_some_and(|s| s.state == SessionState::Running));
    running[0].id.clone()
}

fn wait_for_request(updates: &Receiver<Update>) -> (SessionId, Request) {
    let waiting = sessions_when(updates, |sessions: &[SessionSummary]| {
        sessions.first().is_some_and(|s| s.state == SessionState::Waiting && s.request.is_some())
    });
    (waiting[0].id.clone(), waiting[0].request.clone().unwrap())
}

#[test]
fn runs_agentless_command_with_git_bundle_sync_and_returns_artifacts() {
    let both = pair_hosts("job-sync");

    // Survey should report runs_jobs = true on the paired agentless host.
    let survey = gannet_client::ask_once(&both.req_home, Call::Survey {}).unwrap();
    let computers: Vec<Described> = serde_json::from_value(survey["computers"].clone()).unwrap();
    let mac = computers.iter().find(|c| c.name == "The Mac").expect("paired Mac in survey");
    assert!(mac.runs_jobs, "paired host should advertise runs_jobs=true");

    let repo = both.req_home.join("sample-repo");
    init_sample_repo(&repo);
    // Uncommitted tracked edit + new untracked file.
    std::fs::write(repo.join("version.txt"), "2.0.0-dirty\n").unwrap();
    std::fs::write(repo.join("extra.txt"), "untracked-ok\n").unwrap();

    let session = start_live_session(&both, Some(&repo));

    let cmd = if cfg!(windows) {
        "New-Item -ItemType Directory -Force build | Out-Null; $v = (Get-Content version.txt) + '+' + (Get-Content extra.txt); Set-Content build\\release.txt $v; Write-Output $v"
    } else {
        "mkdir -p build && printf '%s+%s' \"$(cat version.txt)\" \"$(cat extra.txt)\" > build/release.txt && cat build/release.txt"
    };

    let req_home = both.req_home.clone();
    let session_for_call = session.clone();
    let handle = std::thread::spawn(move || {
        let answer = gannet_client::ask_once(
            &req_home,
            Call::RunOnComputer {
                session: session_for_call,
                computer: "The Mac".into(),
                command: cmd.into(),
                folder: None,
                shell: JobShell::Default,
                sync: true,
                artifacts: vec!["build/*.txt".into()],
                timeout_secs: 60,
                wait: 30,
            },
        )
        .unwrap();
        serde_json::from_value::<RemoteJob>(answer["remote_job"].clone()).unwrap()
    });

    let (waiting_session, request) = wait_for_request(&both.req_updates);
    assert_eq!(waiting_session, session);
    assert_eq!(request.title, "Run a command on The Mac?");
    assert!(request.what.as_deref().unwrap_or_default().contains("Sync: git bundle + uncommitted changes"));
    assert!(both.req.choose(&session, &request.id, "ask"));
    let after = sessions_when(&both.req_updates, |sessions| {
        sessions.first().is_some_and(|s| s.id == session && s.state != SessionState::Waiting)
    });
    assert_eq!(after[0].id, session);

    let job = handle.join().unwrap();
    assert_eq!(job.state, ErrandState::Done, "job: {job:?}");
    assert_eq!(job.exit_code, Some(0));
    assert!(job.tail.contains("2.0.0-dirty"), "tail: {:?}", job.tail);
    assert!(job.tail.contains("untracked-ok"), "tail: {:?}", job.tail);

    let received = both.req_home.join("received").join(&session.0).join("release.txt");
    let contents = std::fs::read_to_string(&received).expect("artifact downloaded to received/<session>/");
    assert!(contents.contains("2.0.0-dirty"));
    assert!(contents.contains("untracked-ok"));
}

#[test]
fn refusing_approval_blocks_remote_command() {
    let both = pair_hosts("job-refuse");
    let session = start_live_session(&both, None);
    let marker = both.target_home.join("should-not-exist.txt");
    let cmd = format!("echo ran > {}", marker.display());

    let req_home = both.req_home.clone();
    let session_for_call = session.clone();
    let handle = std::thread::spawn(move || {
        let answer = gannet_client::ask_once(
            &req_home,
            Call::RunOnComputer {
                session: session_for_call,
                computer: "The Mac".into(),
                command: cmd,
                folder: None,
                shell: JobShell::Default,
                sync: false,
                artifacts: Vec::new(),
                timeout_secs: 30,
                wait: 15,
            },
        )
        .unwrap();
        serde_json::from_value::<RemoteJob>(answer["remote_job"].clone()).unwrap()
    });

    let (_, request) = wait_for_request(&both.req_updates);
    assert!(both.req.choose(&session, &request.id, "no"));

    let job = handle.join().unwrap();
    assert_eq!(job.state, ErrandState::Refused, "job: {job:?}");
    assert!(!marker.exists(), "refused command must not run");
}

#[test]
fn stopping_remote_job_kills_long_running_command() {
    let both = pair_hosts("job-stop");
    let session = start_live_session(&both, None);
    let cmd = if cfg!(windows) { "Start-Sleep -Seconds 30" } else { "sleep 30" };

    let req_home = both.req_home.clone();
    let session_for_call = session.clone();
    let handle = std::thread::spawn(move || {
        let answer = gannet_client::ask_once(
            &req_home,
            Call::RunOnComputer {
                session: session_for_call,
                computer: "The Mac".into(),
                command: cmd.into(),
                folder: None,
                shell: JobShell::Default,
                sync: false,
                artifacts: Vec::new(),
                timeout_secs: 60,
                wait: 2,
            },
        )
        .unwrap();
        serde_json::from_value::<RemoteJob>(answer["remote_job"].clone()).unwrap()
    });

    let (_, request) = wait_for_request(&both.req_updates);
    assert!(both.req.choose(&session, &request.id, "ask"));

    let running = handle.join().unwrap();
    assert!(
        matches!(running.state, ErrandState::Working | ErrandState::Reaching),
        "expected still running after short wait, got: {running:?}"
    );

    let stopped_answer = gannet_client::ask_once(&both.req_home, Call::StopRemoteJob { job: running.id }).unwrap();
    let stopped: RemoteJob = serde_json::from_value(stopped_answer["remote_job"].clone()).unwrap();
    assert_eq!(stopped.state, ErrandState::Failed, "stopped: {stopped:?}");
    assert!(stopped.says.contains("stopped"), "says: {:?}", stopped.says);
}
