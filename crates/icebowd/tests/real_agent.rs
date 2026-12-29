#![cfg(unix)]

mod common;

use std::time::Duration;

use common::{Person, connected, device, home};
use icebow_client::Update;
use icebow_proto::SessionState;

const PATIENCE: Duration = Duration::from_secs(180);

#[test]
#[ignore = "runs a real agent: set ICEBOW_AGENT and pass --ignored"]
fn a_real_agent_reads_a_project_and_answers_then_remembers() {
    let agent = std::env::var("ICEBOW_AGENT").expect("ICEBOW_AGENT names the agent's ACP command");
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
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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

#[test]
#[ignore = "runs a real agent: set ICEBOW_AGENT and ICEBOW_MODE, and pass --ignored"]
fn a_real_agent_asks_before_it_writes_and_goes_on_when_allowed() {
    let agent = std::env::var("ICEBOW_AGENT").expect("ICEBOW_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("realask");
    let repo = home.join("code/notes");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
                        .find(|choice| choice.kind == icebow_proto::ChoiceKind::AllowOnce)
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
    assert!(answered, "the agent wrote without asking: is ICEBOW_MODE a mode that asks?");
    assert_eq!(std::fs::read_to_string(repo.join("tide.txt")).unwrap().trim(), "high");
}

#[test]
#[ignore = "runs a real agent: set ICEBOW_AGENT and pass --ignored"]
fn a_real_agent_told_to_sum_up_says_so_in_the_session() {
    let agent = std::env::var("ICEBOW_AGENT").expect("ICEBOW_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("realsum");
    let repo = home.join("code/notes");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
        shown.iter().any(|step| step.starts_with("Compacted") || step.starts_with("Compacting")),
        "no step recorded compaction: {shown:?}"
    );
}

#[test]
#[ignore = "runs a real agent: set ICEBOW_AGENT and pass --ignored"]
fn a_real_agent_that_leaves_a_command_running_is_seen_to_and_goes_on_when_it_ends() {
    let agent = std::env::var("ICEBOW_AGENT").expect("ICEBOW_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("real-background");
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
    let asked = "Start `sleep 20 && echo tides-built` with your Bash tool in the background (run_in_background), \
                 then end your turn at once without waiting for it, saying only that it runs. When it finishes, \
                 say in one sentence what it printed.";
    device.send(asked, std::slice::from_ref(&project.id), None, None);
    let (mut listed, mut rested, mut woke) = (false, false, false);
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(240) {
        let Ok(update) = updates.recv_timeout(PATIENCE) else { break };
        match update {
            Update::Message { text, .. } => println!("  message: {text}"),
            Update::Sessions(sessions) => {
                let session = &sessions[0];
                let live = session.tasks.iter().filter(|task| task.state == icebow_proto::TaskState::Running).count();
                println!("  {:?}, {live} in the background: {}", session.state, session.says);
                if let Some(asked) = &session.request {
                    let yes = asked.choices.iter().find(|choice| choice.kind == icebow_proto::ChoiceKind::AllowOnce);
                    if let Some(yes) = yes {
                        println!("  allowed: {}", asked.what.as_deref().unwrap_or(&asked.title));
                        device.choose(&session.id, &asked.id, &yes.id);
                    }
                }
                listed |= live > 0;
                rested |= listed && session.state == SessionState::Done;
                woke |= rested && session.state == SessionState::Running;
                if woke && session.state == SessionState::Done {
                    assert!(session.says.contains("tides-built"), "{}", session.says);
                    return;
                }
            }
            _ => {}
        }
    }
    panic!("listed {listed}, rested {rested}, woke {woke}: the agent was not seen going on by itself");
}

#[test]
#[ignore = "runs a real agent: set ICEBOW_AGENT and pass --ignored"]
fn a_real_agent_is_told_where_to_hand_the_person_a_file() {
    let agent = std::env::var("ICEBOW_AGENT").expect("ICEBOW_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("real-told");
    let repo = home.join("code/notes");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
    let asked = "Using no tools, only from your instructions: into which folder do you copy a file to hand it to me? \
                 Reply with that folder's whole path only.";
    device.send(asked, std::slice::from_ref(&project.id), None, None);
    let mut said = String::new();
    let session_id;
    loop {
        match updates.recv_timeout(PATIENCE).expect("the agent went quiet") {
            Update::Message { text, .. } => said = text,
            Update::Sessions(sessions)
                if sessions
                    .first()
                    .is_some_and(|session| matches!(session.state, SessionState::Done | SessionState::Stopped)) =>
            {
                session_id = sessions.first().map(|session| session.id.0.clone());
                break;
            }
            _ => {}
        }
    }
    println!("  said: {said}");
    let outbox = home.join("handed").join(session_id.expect("session id"));
    let outbox = outbox.to_string_lossy();
    let named = |path: &str| said.contains(path) || said.contains(path.trim_start_matches("/private"));
    assert!(named(&outbox), "it did not name {outbox}: {said}");
}

#[test]
#[ignore = "runs a real agent: set ICEBOW_AGENT and pass --ignored"]
fn a_real_agent_hears_what_is_said_while_it_waits_on_a_command_and_answers_both_in_one_turn() {
    let agent = std::env::var("ICEBOW_AGENT").expect("ICEBOW_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("real-steer");
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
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
    let asked = "Run the shell command `sleep 40 && echo tides-built`, wait for it to finish, then tell me in one \
                 line what it printed.";
    device.send(asked, std::slice::from_ref(&project.id), None, None);
    let (mut session, mut told, mut steered) = (None, Option::<std::time::Instant>::None, false);
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(240) {
        let Ok(update) = updates.recv_timeout(PATIENCE) else { break };
        match update {
            Update::Started(id) => session = Some(id),
            Update::Message { text, .. } => {
                println!("  message: {text}");
                assert!(steered, "the turn ended before it heard more: {text}");
                assert!(text.contains("tides-built") && text.contains("BANANA"), "both were answered: {text}");
                return;
            }
            Update::Sessions(sessions) => {
                let known = &sessions[0];
                println!("  {:?}, {} held: {}", known.state, known.held.len(), known.says);
                assert!(known.held.is_empty(), "what is said while it works is not held back");
                if let Some(asked) = &known.request {
                    let yes = asked.choices.iter().find(|choice| choice.kind == icebow_proto::ChoiceKind::AllowOnce);
                    if let Some(yes) = yes {
                        device.choose(&known.id, &asked.id, &yes.id);
                    }
                }
                if known.state == SessionState::Running && told.is_none() {
                    told = Some(std::time::Instant::now());
                }
            }
            _ => {}
        }
        if !steered && told.is_some_and(|told| told.elapsed() > Duration::from_secs(15)) {
            device.send("Also put the word BANANA in your answer.", &[], session.as_ref(), None);
            steered = true;
        }
    }
    panic!("no answer came");
}

/// What a person may ask in their own words, and the Icebow tool that is for it. None changes
/// anything: each request the agents raise is turned down.
const ASKED_FOR: [(&str, &str); 10] = [
    ("Which computers does Icebow know here, and how much memory does each have free?", "list_computers"),
    ("Which models and effort levels could a new Icebow session use on this computer?", "list_agents"),
    ("What does Icebow start by itself here, and when?", "list_schedules"),
    ("Why did we settle on metres for the tide heights? We talked about it some weeks ago.", "past_sessions"),
    ("Which of our earlier sessions changed tides.csv?", "past_sessions"),
    ("I think we hit an error with a missing column here once before. What was it?", "past_sessions"),
    ("From now on, have Icebow check tides.csv for missing days every weekday at 9 in the morning.", "manage_schedule"),
    ("Draw me how high and low water follow each other over a day.", "draw"),
    ("Make me a small calculator I can use right here in the chat, from feet to metres.", "canvas_open"),
    ("Have a separate Icebow session write a README for this project while we go on here.", "start_session"),
];

/// Run this after changing what the tools say of themselves: it shows whether an agent still finds
/// the right one from what a person says.
#[test]
#[ignore = "runs a real agent: set ICEBOW_AGENT and pass --ignored"]
fn a_real_agent_turns_to_the_right_tool_for_what_a_person_asks() {
    use std::{collections::HashMap, os::unix::fs::PermissionsExt};

    let agent = std::env::var("ICEBOW_AGENT").expect("ICEBOW_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("real-tools");
    let repo = home.join("code/tide-tables");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::write(repo.join("tides.csv"), "day,high,low\nmon,04:12,10:31\ntue,05:03,11:20\n").unwrap();
    // Stands before Icebow's own program, and writes down what each session's agent sends it.
    let sent = home.join("sent");
    std::fs::create_dir_all(&sent).unwrap();
    let tool = home.join("tool.sh");
    let script = format!(
        "#!/bin/sh\n[ \"$1\" = tool ] || exec '{icebowd}' \"$@\"\ntee -a '{sent}'/\"$5\" | '{icebowd}' \"$@\"\n",
        icebowd = env!("CARGO_BIN_EXE_icebowd"),
        sent = sent.display(),
    );
    std::fs::write(&tool, script).unwrap();
    std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
    let called = |session: &str| -> Vec<String> {
        let sent = std::fs::read_to_string(sent.join(session)).unwrap_or_default();
        sent.lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|message| message["method"] == "tools/call")
            .filter_map(|message| message["params"]["name"].as_str().map(str::to_owned))
            .collect()
    };
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: Some(icebowd::Program::At(tool)),
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let (device, updates) = device(&home);
    connected(&updates);
    device.add_project(repo.to_str().unwrap());
    let project = common::until_within(&updates, PATIENCE, |update| match update {
        Update::Projects(projects) => projects.first().cloned(),
        _ => None,
    });
    let mut asked = HashMap::new();
    for (said, tool) in ASKED_FOR {
        device.send(said, std::slice::from_ref(&project.id), None, None);
        let session = common::until_within(&updates, PATIENCE, |update| match update {
            Update::Started(id) => Some(id.clone()),
            _ => None,
        });
        asked.insert(session, (said, tool));
    }
    let (mut missed, mut turned_down) = (Vec::new(), Vec::new());
    while !asked.is_empty() {
        let Update::Sessions(sessions) = updates.recv_timeout(PATIENCE).expect("the agents went quiet") else {
            continue;
        };
        for session in sessions {
            if let Some(request) = session.request.as_ref().filter(|request| !turned_down.contains(&request.id)) {
                let no = request.choices.iter().find(|choice| choice.kind == icebow_proto::ChoiceKind::RejectOnce);
                let no = no.unwrap_or_else(|| panic!("no way to turn down {}", request.title));
                device.choose(&session.id, &request.id, &no.id);
                turned_down.push(request.id.clone());
            }
            if matches!(session.state, SessionState::Done | SessionState::Stopped)
                && let Some((said, tool)) = asked.remove(&session.id)
            {
                let called = called(&session.id.0);
                println!("  {tool}: called {called:?} for: {said}\n    {}", session.says);
                if !called.iter().any(|name| name == tool) {
                    missed.push((tool, called));
                }
            }
        }
    }
    assert!(missed.is_empty(), "not turned to, and what was instead: {missed:?}");
}

#[test]
#[ignore = "downloads and starts the agents ICEBOW_AGENTS names, or all there are: pass --ignored"]
fn each_agent_is_installed_and_answers() {
    use icebow_proto::{AgentOffer, Call, HostSettings};

    let home = std::env::temp_dir().join(format!("icebow-each-agent-{}", std::process::id()));
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent: None,
        agents: icebowd::KnownAgent::known(),
        editors: Vec::new(),
        tool: None,
        link: false,
        relays: Some(icebow_link::Relays::Off),
    })
    .unwrap();
    let ask = |call: Call| common::eventually(|| icebow_client::ask_once(&home, call.clone()).ok());
    let offers = || -> Vec<AgentOffer> {
        let settings = ask(Call::Settings {})["settings"].clone();
        serde_json::from_value::<HostSettings>(settings).unwrap().agents
    };
    let named = std::env::var("ICEBOW_AGENTS").unwrap_or_default();
    let named: Vec<&str> = named.split_whitespace().collect();
    let mut failed = Vec::new();
    for agent in offers().into_iter().filter(|one| one.installable && (named.is_empty() || named.contains(&&*one.id))) {
        let id = agent.id;
        icebow_client::ask_once(&home, Call::InstallAgent { agent: id.clone() }).unwrap();
        let until = std::time::Instant::now() + 2 * PATIENCE;
        let heard = loop {
            std::thread::sleep(Duration::from_secs(2));
            let now = offers().into_iter().find(|one| one.id == id).unwrap();
            let answered = now.signed_in.is_some() || !now.options.is_empty() || !now.trouble.is_empty();
            if (!now.installing && answered) || std::time::Instant::now() > until {
                break now;
            }
        };
        let ways: Vec<_> = heard.sign_ins.iter().map(|way| way.name.as_str()).collect();
        println!(
            "{id} {}: signed in {:?}, by {ways:?}, {} options, {}",
            heard.version,
            heard.signed_in,
            heard.options.len(),
            heard.trouble
        );
        if !heard.trouble.is_empty() || heard.signed_in.is_none() {
            failed.push(id);
        }
    }
    assert!(failed.is_empty(), "did not answer: {failed:?}");
}
