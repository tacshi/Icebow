use crate::common;

use std::time::Duration;

use common::{Person, connected, device, home};
use icebow_client::{By, Step, Update};
use icebow_proto::SessionState;

const PATIENCE: Duration = Duration::from_secs(240);

const ASKED: &str = "Draw a small circle with Icebow's draw tool, titled \"A circle\". Use no other tool. When it is \
shown, say only: Drawn.";

fn names_icebows_tool(step: &Step) -> bool {
    step.by == By::Agent && ["mcp", "icebow__", "icebow.", "icebow/"].iter().any(|form| step.text.contains(form))
}

#[test]
#[ignore = "runs a real agent and its adapter as installed: set ICEBOW_AGENT and pass --ignored"]
fn a_real_agent_draws_with_icebows_tool_and_icebow_knows_the_call_as_its_own() {
    let agent = std::env::var("ICEBOW_AGENT").expect("ICEBOW_AGENT names the agent's ACP command");
    let agent = Some(agent.split_whitespace().map(str::to_owned).collect());
    let home = home("real-draw");
    let repo = home.join("code/sketch");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let _host = icebowd::start(icebowd::Config {
        home: home.clone(),
        pace: Duration::ZERO,
        agent,
        agents: Vec::new(),
        editors: Vec::new(),
        tool: Some(icebowd::Program::At(env!("CARGO_BIN_EXE_icebowd").into())),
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
    device.send(ASKED, std::slice::from_ref(&project.id), None, None);
    let (mut busy, mut steps) = (Vec::new(), Vec::new());
    let done = loop {
        match updates.recv_timeout(PATIENCE).expect("the agent went quiet") {
            Update::Busy { text: Some(text), .. } => busy.push(text),
            Update::Steps { steps: now, .. } => steps = now,
            Update::Sessions(sessions) => match sessions.first() {
                Some(session) if session.state == SessionState::Waiting => {
                    panic!("Icebow's own tool was put to the person: {:?}", session.request)
                }
                Some(session) if session.state != SessionState::Running => break session.clone(),
                _ => {}
            },
            _ => {}
        }
    };
    let told: Vec<&str> = steps.iter().map(|step| step.text.as_str()).collect();
    println!("  {:?}: {}\n  busy: {busy:?}\n  steps: {told:?}", done.state, done.says);
    assert_eq!(done.state, SessionState::Done);
    assert!(steps.iter().any(|step| step.by == By::Visual), "nothing was drawn: {told:?}");
    assert!(busy.iter().any(|text| text == "Drawing\u{2026}"), "{busy:?}");
    assert!(!steps.iter().any(names_icebows_tool), "a call of Icebow's tool showed as a step: {told:?}");
}
