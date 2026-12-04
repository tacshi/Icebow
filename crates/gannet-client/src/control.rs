//! High-level synchronous session control over [`Client`], for CLIs, scripts and automation.

use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use gannet_proto::{Branching, Call, Saying, SessionId, SessionState, SessionSummary};
use serde::Serialize;

use crate::{By, Client, Host, Link, Step, Update};

const CONNECT_WAIT: Duration = Duration::from_secs(10);
const POLL_SLICE: Duration = Duration::from_secs(1);

/// Options for starting a new session via [`start`].
#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub prompt: String,
    pub folders: Vec<String>,
    pub agent: Option<String>,
    pub branching: Option<Branching>,
    pub wait: bool,
    pub timeout: Option<Duration>,
}

/// Result of [`start`], [`send`], or [`wait`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunResult {
    pub session: SessionId,
    pub state: SessionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply: Option<String>,
}

/// One readable entry from a session's recorded timeline ([`logs`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LogEntry {
    pub role: &'static str,
    pub text: String,
    pub at: u64,
}

fn no_host_message(host: &Host) -> String {
    match host {
        Host::Here(_) => "No Gannet host is running here. Start one with: gannetd start".to_owned(),
        Host::Linked { name, .. } => format!("{name} did not answer."),
    }
}

fn link_error(host: &Host, link: Link) -> Option<String> {
    match link {
        Link::NoHost => Some(no_host_message(host)),
        Link::Unpaired => Some("This device is not paired with that computer.".to_owned()),
        Link::Unreachable => Some(no_host_message(host)),
        Link::Lost(why) => Some(why),
        Link::Connecting | Link::Connected => None,
    }
}

fn recv_until(updates: &Receiver<Update>, deadline: Option<Instant>) -> Result<Update, String> {
    loop {
        let slice = match deadline {
            Some(end) => {
                let Some(left) = end.checked_duration_since(Instant::now()) else {
                    return Err("Timed out waiting for the host.".to_owned());
                };
                left.min(POLL_SLICE)
            }
            None => POLL_SLICE,
        };
        match updates.recv_timeout(slice) {
            Ok(update) => return Ok(update),
            Err(RecvTimeoutError::Timeout) => {
                if deadline.is_some_and(|end| Instant::now() >= end) {
                    return Err("Timed out waiting for the host.".to_owned());
                }
            }
            Err(RecvTimeoutError::Disconnected) => return Err("The connection to the host closed.".to_owned()),
        }
    }
}

/// Lists sessions on `host`. Archived sessions are hidden unless `include_archived` is true.
pub fn list_sessions(host: &Host, include_archived: bool) -> Result<Vec<SessionSummary>, String> {
    let (heard, updates) = mpsc::channel();
    let _client = Client::connect(host.clone(), move |update| {
        let _ = heard.send(update);
    });
    let deadline = Some(Instant::now() + CONNECT_WAIT);
    loop {
        match recv_until(&updates, deadline)? {
            Update::Link(link) => {
                if let Some(why) = link_error(host, link) {
                    return Err(why);
                }
            }
            Update::Refused(why) => return Err(why),
            Update::Sessions(mut sessions) => {
                if !include_archived {
                    sessions.retain(|session| !session.archived);
                }
                return Ok(sessions);
            }
            _ => {}
        }
    }
}

/// Starts a new session on `host` and optionally waits until its first turn settles.
pub fn start_session(host: &Host, options: RunOptions) -> Result<RunResult, String> {
    if options.prompt.trim().is_empty() {
        return Err("A prompt cannot be empty.".to_owned());
    }
    let (heard, updates) = mpsc::channel();
    let client = Client::connect(host.clone(), move |update| {
        let _ = heard.send(update);
    });
    let connect_deadline = Some(Instant::now() + CONNECT_WAIT);
    let mut sent = false;
    let (session, sent_turn) = loop {
        match recv_until(&updates, connect_deadline)? {
            Update::Link(Link::Connected) if !sent => {
                let worktree = !matches!(options.branching, None | Some(Branching::Here));
                let saying = Saying {
                    text: options.prompt.clone(),
                    projects: Vec::new(),
                    session: None,
                    about: Vec::new(),
                    files: Vec::new(),
                    mentions: Vec::new(),
                    roles: Vec::new(),
                    brought: Vec::new(),
                    chosen: Vec::new(),
                    agent: options.agent.clone(),
                    folders: options.folders.clone(),
                    from: None,
                    ran: None,
                    worktree,
                    branching: options.branching.clone(),
                    links: Vec::new(),
                };
                if !client.ask(Call::Send(saying)) {
                    return Err("The host did not take the request.".to_owned());
                }
                sent = true;
            }
            Update::Link(link) => {
                if let Some(why) = link_error(host, link) {
                    return Err(why);
                }
            }
            Update::Refused(why) => return Err(why),
            Update::Started(id) if sent => break (id, Some(1)),
            _ => {}
        }
    };
    if !options.wait {
        return Ok(RunResult { session, state: SessionState::Running, reply: None });
    }
    wait_on_client(host, &client, &updates, session, sent_turn, false, options.timeout)
}

/// Sends a follow-up prompt to `session` on `host`, optionally waiting for the turn to complete.
pub fn send_to_session(
    host: &Host,
    session: &SessionId,
    prompt: &str,
    wait: bool,
    timeout: Option<Duration>,
) -> Result<RunResult, String> {
    if prompt.trim().is_empty() {
        return Err("A prompt cannot be empty.".to_owned());
    }
    let (heard, updates) = mpsc::channel();
    let client = Client::connect(host.clone(), move |update| {
        let _ = heard.send(update);
    });
    let connect_deadline = Some(Instant::now() + CONNECT_WAIT);
    let mut asked = false;
    let (sent_turn, queued) = loop {
        match recv_until(&updates, connect_deadline)? {
            Update::Link(Link::Connected) if !asked => {
                let saying = Saying {
                    text: prompt.to_owned(),
                    projects: Vec::new(),
                    session: Some(session.clone()),
                    about: Vec::new(),
                    files: Vec::new(),
                    mentions: Vec::new(),
                    roles: Vec::new(),
                    brought: Vec::new(),
                    chosen: Vec::new(),
                    agent: None,
                    folders: Vec::new(),
                    from: None,
                    ran: None,
                    worktree: false,
                    branching: None,
                    links: Vec::new(),
                };
                if !client.ask(Call::Send(saying)) {
                    return Err("The host did not take the message.".to_owned());
                }
                asked = true;
            }
            Update::Link(link) => {
                if let Some(why) = link_error(host, link) {
                    return Err(why);
                }
            }
            Update::Refused(why) => return Err(why),
            Update::Sent { session: of, turn, held, .. } if asked && of == *session => {
                break (turn, held.is_some());
            }
            _ => {}
        }
    };
    if !wait {
        return Ok(RunResult { session: session.clone(), state: SessionState::Running, reply: None });
    }
    wait_on_client(host, &client, &updates, session.clone(), sent_turn, queued, timeout)
}

/// Waits until `session` is no longer running and returns its state and latest reply.
pub fn wait_for_session(host: &Host, session: &SessionId, timeout: Option<Duration>) -> Result<RunResult, String> {
    let (heard, updates) = mpsc::channel();
    let client = Client::connect(host.clone(), move |update| {
        let _ = heard.send(update);
    });
    wait_on_client(host, &client, &updates, session.clone(), None, false, timeout)
}

fn wait_on_client(
    host: &Host,
    client: &Client,
    updates: &Receiver<Update>,
    session: SessionId,
    min_turn: Option<u64>,
    wait_until_drained: bool,
    timeout: Option<Duration>,
) -> Result<RunResult, String> {
    client.ask(Call::Watch { session: session.clone(), cursor: None });
    let deadline = timeout.map(|limit| Instant::now() + limit);
    let mut saw_steps = false;
    let mut latest_summary: Option<SessionSummary> = None;
    let mut latest_reply: Option<String> = None;
    let mut latest_turn: u64 = 0;

    let ready = |summary: &SessionSummary, saw_steps: bool, latest_turn: u64| -> bool {
        if summary.state == SessionState::Running {
            return false;
        }
        if wait_until_drained && !summary.held.is_empty() {
            return false;
        }
        if let Some(turn) = min_turn
            && summary.turns < turn
        {
            return false;
        }
        if summary.state == SessionState::Done && !saw_steps {
            return false;
        }
        if let Some(turn) = min_turn
            && summary.state == SessionState::Done
            && latest_turn < turn
        {
            return false;
        }
        true
    };

    loop {
        match recv_until(updates, deadline)? {
            Update::Link(link) => {
                if let Some(why) = link_error(host, link) {
                    return Err(why);
                }
            }
            Update::Refused(why) => return Err(why),
            Update::Message { session: of, text, turn } if of == session => {
                if turn >= latest_turn {
                    latest_turn = turn;
                    latest_reply = Some(text);
                }
            }
            Update::Steps { session: of, steps } if of == session => {
                saw_steps = true;
                if let Some(answer) = last_answer(&steps) {
                    latest_reply = Some(answer);
                }
            }
            Update::Sessions(sessions) => {
                let Some(found) = sessions.into_iter().find(|item| item.id == session) else {
                    if latest_summary.is_some() || min_turn.is_none() {
                        return Err(format!("Session {} was not found.", session.0));
                    }
                    continue;
                };
                latest_summary = Some(found);
            }
            _ => {}
        }
        if let Some(summary) = &latest_summary
            && ready(summary, saw_steps, latest_turn)
        {
            let reply = latest_reply.or_else(|| {
                let summary_text = summary.says.trim();
                (!summary_text.is_empty()).then(|| summary_text.to_owned())
            });
            return Ok(RunResult { session, state: summary.state, reply });
        }
    }
}

/// Returns the recorded conversation log entries for `session`.
pub fn session_logs(host: &Host, session: &SessionId) -> Result<Vec<LogEntry>, String> {
    let (heard, updates) = mpsc::channel();
    let client = Client::connect(host.clone(), move |update| {
        let _ = heard.send(update);
    });
    let deadline = Some(Instant::now() + CONNECT_WAIT);
    let mut opening: Option<(String, u64)> = None;
    let mut verified = false;
    loop {
        match recv_until(&updates, deadline)? {
            Update::Link(link) => {
                if let Some(why) = link_error(host, link) {
                    return Err(why);
                }
            }
            Update::Refused(why) => return Err(why),
            Update::Sessions(sessions) if !verified => {
                let Some(found) = sessions.into_iter().find(|item| item.id == *session) else {
                    return Err(format!("Session {} was not found.", session.0));
                };
                let first = found.asked.unwrap_or(found.title);
                if !first.trim().is_empty() {
                    opening = Some((first, found.created_ms));
                }
                verified = true;
                client.ask(Call::Watch { session: session.clone(), cursor: None });
            }
            Update::Steps { session: of, steps } if verified && of == *session => {
                let mut entries: Vec<LogEntry> = steps.into_iter().filter_map(step_to_entry).collect();
                if let Some((first, at)) = opening
                    && entries.first().is_none_or(|e| e.role != "user" || e.text != first)
                {
                    entries.insert(0, LogEntry { role: "user", text: first, at });
                }
                return Ok(entries);
            }
            _ => {}
        }
    }
}

fn last_answer(steps: &[Step]) -> Option<String> {
    steps
        .iter()
        .rev()
        .find(|step| matches!(step.by, By::Answer | By::Proposal) && !step.text.trim().is_empty())
        .map(|step| step.text.clone())
}

fn step_to_entry(step: Step) -> Option<LogEntry> {
    let role = match step.by {
        By::Person => "user",
        By::Answer => "assistant",
        By::Proposal => "plan",
        By::AgentSaid => "note",
        By::Agent => "step",
        By::Moment => "moment",
        By::Visual => "visual",
        By::Canvas => "canvas",
        By::Role => "role",
        By::RoleOffer => "role offer",
        By::Picture => "picture",
        By::Mentions | By::Todos => return None,
    };
    if step.text.trim().is_empty() {
        return None;
    }
    Some(LogEntry { role, text: step.text, at: step.at })
}
