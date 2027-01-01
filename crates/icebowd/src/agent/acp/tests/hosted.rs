//! What the runner says of a command Icebow is to run for its agent.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use icebow_proto::OptionChoice;

use super::*;
use crate::agent::{
    AmbiguousClassifier, ClassifierFuture, Grant, GuardianVerdict, HostCommand, PluginClassifier, Reviewed,
    WorkspaceConflictCheck,
};

const WORKSPACE: &str = "/tmp/icebow-hosted";

/// All a runner has told of what it did.
pub(super) type Told = Arc<Mutex<Vec<Did>>>;

pub(super) fn runner(guardian: bool) -> (Runner<impl Fn(u64, Did)>, Told) {
    let emitted = Told::default();
    let record = {
        let emitted = emitted.clone();
        move |_turn: u64, did: Did| emitted.lock().unwrap().push(did)
    };
    let runner = Runner {
        step_times: Arc::default(),
        command: Vec::new(),
        start: Start {
            session: None,
            folders: vec![PathBuf::from(WORKSPACE)],
            agent_session: None,
            outbox: PathBuf::from("/tmp/icebow-hosted-handed"),
            inbox: PathBuf::from("/tmp/icebow-hosted-received"),
            attached: PathBuf::from("/tmp/icebow-hosted-attached"),
            tool: None,
            allowed: Vec::new(),
            browser: None,
            desktop: None,
            told: String::new(),
            projects: Default::default(),
            instructions: Default::default(),
            before: None,
            guardian,
            read_only: false,
            env: BTreeMap::new(),
            disabled_tools: Vec::new(),
            classifier: None,
            workspace_conflict: None,
            words: crate::agent::Words::default(),
        },
        did: record,
        session: None,
        options: Vec::new(),
        commands: Vec::new(),
        legacy_modes: false,
        legacy_models: false,
        chosen: VecDeque::new(),
        deferred_chosen: Vec::new(),
        choosing: None,
        tasks: Tasks::default(),
        running_subagents: shape::RunningSubagents::default(),
        subagents: Subagents::default(),
        agy_transcript: None,
        subagent_poll_at: None,
        ran: Ran::default(),
        tool_calls: ToolCalls::default(),
        waiting: VecDeque::new(),
        pending_compact: None,
        steering: HashMap::new(),
        follow: VecDeque::new(),
        doing: Doing::Idle,
        last: 1,
        answering: None,
        open: true,
        pending: Vec::new(),
        asked_for: 0,
        allowed: Allowed::new(Vec::new()),
        stopping: None,
        allowed_while_planning: false,
        read_only_denied: None,
        acts_unasked: None,
        read_only_continuations: 0,
        plan_answered: false,
        confirm_model: false,
        last_chosen: Vec::new(),
        desired_model: None,
        active_said: None,
        retried_model_turn: None,
        last_model_error: None,
        needs_folder_reconnect: false,
        untold: Untold::default(),
        sleep_guard: SleepGuard::default(),
    };
    (runner, emitted)
}

fn watch(line: &str) -> HostCommand {
    HostCommand { line: line.into(), folder: PathBuf::from(WORKSPACE), serves: false }
}

pub(super) fn mode(current: &str) -> Vec<AgentOption> {
    let choice = |value: &str| OptionChoice { value: value.into(), name: value.into(), about: String::new() };
    vec![AgentOption {
        id: "mode".into(),
        name: "Mode".into(),
        choices: vec![choice("default"), choice(current)],
        current: current.into(),
        ..AgentOption::default()
    }]
}

/// The "always" the person is offered for a command that is asked about.
fn offered(reviewed: Reviewed) -> Option<Grant> {
    match reviewed {
        Reviewed::Asks(grant) => grant,
        other => panic!("expected the person to be asked, got {other:?}"),
    }
}

#[tokio::test]
async fn what_the_person_allowed_for_the_session_holds_for_commands_icebow_runs() {
    let (mut runner, emitted) = runner(true);
    assert_eq!(runner.review_command(&watch("cargo test -p icebowd")).await, Reviewed::Runs);

    let grant = offered(runner.review_command(&watch("docker build .")).await).expect("an always is offered");
    assert!(grant.choice("Run").name.starts_with("Run, and let it run"));
    assert!(grant.choice("Run").name.contains("docker build"));
    runner.asked(Ask::Allow(grant)).await.unwrap();
    assert!(
        matches!(&emitted.lock().unwrap()[..], [Did::Allowed(all)] if all[..] == [["docker", "build"]]),
        "what is allowed is told, to be kept"
    );
    assert_eq!(runner.review_command(&watch("docker build --pull .")).await, Reviewed::Runs);
    offered(runner.review_command(&watch("docker run studio/app")).await).expect("another command is asked about");
    assert_eq!(runner.review_command(&watch("docker push studio/app")).await, Reviewed::Asks(None), "always asked");
}

#[tokio::test]
async fn an_allowed_program_does_not_let_a_risky_or_unreadable_line_through() {
    let (mut runner, _) = runner(true);
    runner.allowed = Allowed::new(vec![vec!["rm".into()], vec!["git".into(), "push".into()], vec!["docker".into()]]);
    for line in [
        "rm -rf build",
        "git push --force origin main",
        "docker build . && rm -rf /",
        "until docker ps; do sleep 5; done",
        "bash scripts/release.sh",
        "docker build $(cat args)",
        "docker build . > build.log",
        "cat ~/.ssh/id_rsa",
    ] {
        assert_eq!(runner.review_command(&watch(line)).await, Reviewed::Asks(None), "`{line}`");
    }
}

#[tokio::test]
async fn only_an_unrestricted_mode_runs_everything_and_planning_or_reading_runs_nothing() {
    let (mut runner, _) = runner(true);
    for unrestricted in ["bypassPermissions", "agent-full-access", "full-access"] {
        runner.options = mode(unrestricted);
        assert_eq!(runner.review_command(&watch("bash scripts/release.sh")).await, Reviewed::Runs, "{unrestricted}");
    }
    for asks in ["auto", "acceptEdits", "agent", "workspace-write", "build"] {
        runner.options = mode(asks);
        assert_eq!(runner.review_command(&watch("bash scripts/release.sh")).await, Reviewed::Asks(None), "{asks}");
    }
    runner.options = mode("plan");
    assert_eq!(runner.review_command(&watch("cargo test")).await, Reviewed::Asks(None));
    runner.options = mode("bypassPermissions");
    runner.start.read_only = true;
    assert_eq!(runner.review_command(&watch("cargo test")).await, Reviewed::Asks(None));
}

#[tokio::test]
async fn without_guardian_only_what_the_person_allowed_and_routine_git_runs() {
    let (mut runner, _) = runner(false);
    offered(runner.review_command(&watch("cargo test")).await).expect("an always is offered");
    assert_eq!(runner.review_command(&watch("git fetch origin")).await, Reviewed::Runs);
    runner.allowed = Allowed::new(vec![vec!["cargo".into(), "test".into()]]);
    assert_eq!(runner.review_command(&watch("cargo test -p icebowd")).await, Reviewed::Runs);
}

#[tokio::test]
async fn a_dev_server_runs_where_the_same_line_as_a_watch_is_asked_about() {
    let (runner, _) = runner(true);
    let served = HostCommand { serves: true, ..watch("npm run dev") };
    assert_eq!(runner.review_command(&served).await, Reviewed::Runs);
    let http = HostCommand { serves: true, ..watch("python3 -m http.server 8000") };
    assert_eq!(runner.review_command(&http).await, Reviewed::Runs);
    offered(runner.review_command(&watch("python3 -m http.server 8000")).await).expect("an always is offered");
}

struct Reviewer(GuardianVerdict);

impl AmbiguousClassifier for Reviewer {
    fn classify<'a>(&'a self, params: &'a Value, _: &'a [PathBuf]) -> ClassifierFuture<'a> {
        assert_eq!(params["toolCall"]["rawInput"]["command"], "docker build .", "only unclear commands are reviewed");
        Box::pin(async { Some(self.0.clone()) })
    }
}

#[tokio::test]
async fn the_persons_reviewer_has_a_say_in_unclear_commands_but_not_in_risky_ones() {
    let (mut runner, _) = runner(true);
    let reviewer = |verdict| Some(PluginClassifier(Arc::new(Reviewer(verdict))));
    runner.start.classifier = reviewer(GuardianVerdict::Allow("local build".into()));
    assert_eq!(runner.review_command(&watch("docker build .")).await, Reviewed::Runs);
    assert_eq!(runner.review_command(&watch("rm -rf build")).await, Reviewed::Asks(None));

    runner.start.classifier = reviewer(GuardianVerdict::Deny("no images here".into()));
    assert_eq!(runner.review_command(&watch("docker build .")).await, Reviewed::Refused("no images here".into()));
}

#[tokio::test]
async fn a_side_chat_asks_before_it_changes_a_folder_its_main_session_works_in() {
    let (mut runner, _) = runner(true);
    runner.allowed = Allowed::new(vec![vec!["docker".into(), "build".into()]]);
    runner.start.workspace_conflict =
        Some(WorkspaceConflictCheck(Arc::new(|folders: &[PathBuf]| folders == [Path::new(WORKSPACE)])));
    let serves = HostCommand { serves: true, ..watch("npm run dev") };
    for changes in [watch("docker build ."), watch("cargo test"), watch("git commit -m Done"), serves] {
        assert_eq!(runner.review_command(&changes).await, Reviewed::Asks(None), "`{}`", changes.line);
    }
    assert_eq!(runner.review_command(&watch("git status")).await, Reviewed::Runs, "it only reads");
}

#[tokio::test]
async fn paths_are_read_from_the_folder_the_command_runs_in() {
    let tmp = std::env::temp_dir().join(format!("icebow-hosted-cwd-{}", std::process::id()));
    let sub = tmp.join("web/app");
    std::fs::create_dir_all(&sub).unwrap();
    let (mut runner, _) = runner(true);
    runner.start.folders = vec![tmp.clone()];
    // Named with its drive, as it is on Windows: without one, it is on the drive of the folder it is read from.
    runner.start.inbox = std::env::temp_dir().join(format!("icebow-hosted-received-{}", std::process::id()));
    let sent = runner.start.inbox.join("notes.txt").to_string_lossy().replace('\\', "/");
    let inside = |line: &str| HostCommand { line: line.into(), folder: sub.clone(), serves: false };
    assert_eq!(runner.review_command(&inside("cat ../notes.txt")).await, Reviewed::Runs);
    assert_eq!(runner.review_command(&inside("cat ../../../notes.txt")).await, Reviewed::Asks(None));
    let received = runner.review_command(&inside(&format!("cat \"{sent}\""))).await;
    assert_eq!(received, Reviewed::Runs, "what was sent to the session is its own to read");
    let _ = std::fs::remove_dir_all(tmp);
}
