//! The same host against a real agent, by its ACP adapter. Not part of `make test`: it needs the
//! agent installed and signed in, and it uses a little of the person's usage.
//!
//!     TERN_AGENT="node /path/to/claude-agent-acp/dist/index.js" \
//!         cargo test -p ternd --test real_agent -- --ignored --nocapture
#![cfg(unix)]

mod common;

use std::time::Duration;

use common::{Person, connected, device, home};
use tern_client::Update;
use tern_proto::SessionState;

/// A real agent thinks before it answers.
const PATIENCE: Duration = Duration::from_secs(180);

#[test]
#[ignore = "runs a real agent: set TERN_AGENT and pass --ignored"]
fn a_real_agent_reads_a_project_and_answers_then_remembers() {
    let agent = std::env::var("TERN_AGENT").expect("TERN_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("real");
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(
        repo.join("README.md"),
        "# tide-tables\n\nPrints high and low water for Whitby, from a table in `tides.csv`.\n",
    )
    .unwrap();
    std::fs::write(repo.join("tides.csv"), "day,high,low\nmon,04:12,10:31\ntue,05:03,11:20\n").unwrap();
    let _host = ternd::start(ternd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (device, updates) = device(&home);
    connected(&updates);
    device.add_project(repo.to_str().unwrap());
    let project = loop {
        if let Update::Projects(projects) = updates.recv_timeout(PATIENCE).unwrap()
            && let Some(project) = projects.into_iter().next()
        {
            break project;
        }
    };
    let mut session = None;
    let mut turn = |said: &str| {
        device.send(said, std::slice::from_ref(&project.id), session.as_ref(), None);
        loop {
            match updates.recv_timeout(PATIENCE).expect("the agent went quiet") {
                Update::Started(id) => session = Some(id),
                Update::Steps { steps, .. } => {
                    println!("  step: {}", steps.last().map_or("", |step| step.text.as_str()))
                }
                Update::Message { text, .. } => println!("  message: {text}"),
                Update::Sessions(sessions)
                    if sessions.first().is_some_and(|session| session.state != SessionState::Running) =>
                {
                    println!("  {:?}: {}", sessions[0].state, sessions[0].says);
                    // What it predicts comes next arrives a little after the turn, if it does.
                    let done = sessions[0].clone();
                    let mut next = None;
                    while let Ok(update) = updates.recv_timeout(Duration::from_secs(25)) {
                        if let Update::Sessions(sessions) = update
                            && let Some(guess) = sessions
                                .iter()
                                .find(|session| session.id == done.id)
                                .and_then(|session| session.next.clone())
                        {
                            next = Some(guess);
                            break;
                        }
                    }
                    println!("  next: {next:?}");
                    return done;
                }
                _ => {}
            }
        }
    };
    println!("turn 1");
    let first = turn(
        "Read the README and tides.csv. Which town is this for, and what is Tuesday's high water? Change nothing.",
    );
    assert_eq!(first.state, SessionState::Done, "{}", first.says);
    assert_eq!(first.projects, ["tide-tables"]);
    println!("turn 2");
    let second = turn("Without reading anything again: what was the town?");
    assert_eq!(second.state, SessionState::Done, "{}", second.says);
    assert!(second.says.contains("Whitby"), "{}", second.says);
}

/// Needs the agent in a mode that asks before it writes: `TERN_MODE=default` for Claude Code.
#[test]
#[ignore = "runs a real agent: set TERN_AGENT and TERN_MODE, and pass --ignored"]
fn a_real_agent_asks_before_it_writes_and_goes_on_when_allowed() {
    let agent = std::env::var("TERN_AGENT").expect("TERN_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("realask");
    let repo = home.join("code/notes");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let _host = ternd::start(ternd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (device, updates) = device(&home);
    connected(&updates);
    device.add_project(repo.to_str().unwrap());
    let project = loop {
        if let Update::Projects(projects) = updates.recv_timeout(PATIENCE).unwrap()
            && let Some(project) = projects.into_iter().next()
        {
            break project;
        }
    };
    device.send(
        "Create a file called tide.txt containing the single word: high. Nothing else.",
        std::slice::from_ref(&project.id),
        None,
        None,
    );
    let mut answered = false;
    loop {
        match updates.recv_timeout(PATIENCE).expect("the agent went quiet") {
            Update::Sessions(sessions) => {
                let session = &sessions[0];
                if let Some(request) = session.request.as_ref().filter(|_| !answered) {
                    println!("  asks: {} | {:?}", request.title, request.what);
                    for choice in &request.choices {
                        println!("    {:?}: {}", choice.kind, choice.name);
                    }
                    let yes = request
                        .choices
                        .iter()
                        .find(|choice| choice.kind == tern_proto::ChoiceKind::AllowOnce)
                        .expect("a way to allow once");
                    assert!(device.choose(&session.id, &request.id, &yes.id));
                    answered = true;
                }
                if matches!(session.state, SessionState::Done | SessionState::Stopped) {
                    println!("  {:?}: {}", session.state, session.says);
                    assert_eq!(session.state, SessionState::Done, "{}", session.says);
                    break;
                }
            }
            Update::Steps { steps, .. } => println!("  step: {}", steps.last().map_or("", |step| step.text.as_str())),
            _ => {}
        }
    }
    assert!(answered, "the agent wrote without asking: is TERN_MODE a mode that asks?");
    assert_eq!(std::fs::read_to_string(repo.join("tide.txt")).unwrap().trim(), "high");
}

/// A person can tell Claude Code to sum up its own session (`/compact`), which it otherwise does
/// by itself once that has grown long: the session in Tern says so in plain words, however it
/// ends.
#[test]
#[ignore = "runs a real agent: set TERN_AGENT and pass --ignored"]
fn a_real_agent_told_to_sum_up_says_so_in_the_session() {
    let agent = std::env::var("TERN_AGENT").expect("TERN_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("realsum");
    let repo = home.join("code/notes");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let _host = ternd::start(ternd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(tern_link::Relays::Off),
    })
    .unwrap();
    let (device, updates) = device(&home);
    connected(&updates);
    device.add_project(repo.to_str().unwrap());
    let project = loop {
        if let Update::Projects(projects) = updates.recv_timeout(PATIENCE).unwrap()
            && let Some(project) = projects.into_iter().next()
        {
            break project;
        }
    };
    let mut session = None;
    // Runs one turn to its end and returns every step it showed.
    let mut turn = |said: &str| {
        println!("said: {said}");
        device.send(said, std::slice::from_ref(&project.id), session.as_ref(), None);
        let (mut ran, mut shown) = (false, Vec::new());
        loop {
            match updates.recv_timeout(PATIENCE).expect("the agent went quiet") {
                Update::Started(id) => session = Some(id),
                Update::Steps { steps, .. } => {
                    for step in steps {
                        if !shown.contains(&step.text) {
                            println!("  step: {}", step.text);
                            shown.push(step.text);
                        }
                    }
                }
                Update::Message { text, .. } => println!("  message: {text}"),
                Update::Sessions(sessions) => {
                    let Some(now) = sessions.first() else { continue };
                    ran |= now.state == SessionState::Running;
                    if ran && now.state != SessionState::Running {
                        println!("  {:?}: {}", now.state, now.says);
                        return shown;
                    }
                }
                _ => {}
            }
        }
    };
    turn("Reply with the single word: tide. Use no tools.");
    let shown = turn("/compact");
    assert!(
        shown.iter().any(|step| step.starts_with("The agent") && step.contains("the work so far")),
        "no step said it summed up: {shown:?}"
    );
}
