//! High-level synchronous session control over [`Client`], for CLIs, scripts and automation.

use std::{
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    time::{Duration, Instant},
};

use alton_proto::{
    Branching, Call, Chosen, HostSettings, OptionKind, Saying, SessionId, SessionState, SessionSummary,
    match_option_choice,
};
use serde::Serialize;

use crate::{By, Client, Host, Link, Step, Update};

const CONNECT_WAIT: Duration = Duration::from_secs(10);
const POLL_SLICE: Duration = Duration::from_secs(1);

/// Options for starting a new session via [`start_session`].
#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub prompt: String,
    pub folders: Vec<String>,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub chosen: Vec<Chosen>,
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
        Host::Here(_) => "No Alton host is running here. Start one with: altond start".to_owned(),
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

/// Fetches current [`HostSettings`] (including enabled agents, cached models, and options) from `host`.
pub fn host_settings(host: &Host) -> Result<HostSettings, String> {
    let (heard, updates) = mpsc::channel();
    let client = Client::connect(host.clone(), move |update| {
        let _ = heard.send(update);
    });
    let deadline = Some(Instant::now() + CONNECT_WAIT);
    let mut asked = false;
    loop {
        match recv_until(&updates, deadline)? {
            Update::Link(Link::Connected) if !asked => {
                if !client.ask(Call::Settings {}) {
                    return Err("The host did not take the request.".to_owned());
                }
                asked = true;
            }
            Update::Link(link) => {
                if let Some(why) = link_error(host, link) {
                    return Err(why);
                }
            }
            Update::Refused(why) => return Err(why),
            Update::Settings(settings) => return Ok(*settings),
            _ => {}
        }
    }
}

fn resolve_run_chosen(
    settings: &HostSettings,
    agent_arg: Option<&str>,
    model_arg: Option<&str>,
    effort_arg: Option<&str>,
    extra: &[Chosen],
) -> Result<Vec<Chosen>, String> {
    let mut resolved = extra.to_vec();
    if model_arg.is_none() && effort_arg.is_none() {
        return Ok(resolved);
    }
    let enabled: Vec<_> = settings.agents.iter().filter(|a| a.found && !a.disabled).collect();
    let offer = match agent_arg.map(str::trim).filter(|s| !s.is_empty()) {
        Some(wanted) => {
            enabled.iter().copied().find(|a| a.id == wanted || a.name.eq_ignore_ascii_case(wanted)).ok_or_else(
                || {
                    let names: Vec<_> = enabled.iter().map(|a| format!("{} ({})", a.name, a.id)).collect();
                    format!("No enabled agent called `{wanted}`. Available: {}", names.join(", "))
                },
            )?
        }
        None => settings
            .taking
            .as_deref()
            .and_then(|taking| enabled.iter().copied().find(|a| a.name == taking || a.id == taking))
            .or_else(|| enabled.first().copied())
            .ok_or_else(|| "No enabled agent is installed on this host.".to_owned())?,
    };
    if let Some(wanted) = model_arg.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(opt) = offer.options.iter().find(|o| o.kind() == Some(OptionKind::Model)) else {
            return Err(format!("{} has no cached model list yet; omit --model to use its default.", offer.name));
        };
        let choice = match_option_choice(opt, wanted).ok_or_else(|| {
            let valid: Vec<_> = opt.choices.iter().map(|c| format!("{} ({})", c.name, c.value)).collect();
            format!("Unknown model `{wanted}` for {}. Available: {}", offer.name, valid.join(", "))
        })?;
        resolved.retain(|c| c.id != opt.id);
        resolved.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
    }
    if let Some(wanted) = effort_arg.map(str::trim).filter(|s| !s.is_empty()) {
        let Some(opt) = offer.options.iter().find(|o| o.kind() == Some(OptionKind::Effort)) else {
            return Err(format!("{} does not advertise a reasoning/effort option.", offer.name));
        };
        let choice = match_option_choice(opt, wanted).ok_or_else(|| {
            let valid: Vec<_> = opt.choices.iter().map(|c| c.value.as_str()).collect();
            format!("Unknown effort `{wanted}` for {}. Available: {}", offer.name, valid.join(", "))
        })?;
        resolved.retain(|c| c.id != opt.id);
        resolved.push(Chosen { id: opt.id.clone(), value: choice.value.clone() });
    }
    Ok(resolved)
}

/// Starts a new session on `host` and optionally waits until its first turn settles.
pub fn start_session(host: &Host, options: RunOptions) -> Result<RunResult, String> {
    if options.prompt.trim().is_empty() {
        return Err("A prompt cannot be empty.".to_owned());
    }
    let chosen = if options.model.is_some() || options.effort.is_some() {
        let settings = host_settings(host)?;
        resolve_run_chosen(
            &settings,
            options.agent.as_deref(),
            options.model.as_deref(),
            options.effort.as_deref(),
            &options.chosen,
        )?
    } else {
        options.chosen.clone()
    };
    let (heard, updates) = mpsc::channel();
    let client = Client::connect(host.clone(), move |update| {
        let _ = heard.send(update);
    });
    let connect_deadline = Some(Instant::now() + CONNECT_WAIT);
    let mut sent = false;
    let (session, sent_turn) = loop {
        match recv_until(&updates, connect_deadline)? {
            Update::Link(Link::Connected) if !sent => {
                let saying = Saying {
                    text: options.prompt.clone(),
                    projects: Vec::new(),
                    session: None,
                    about: Vec::new(),
                    files: Vec::new(),
                    mentions: Vec::new(),
                    roles: Vec::new(),
                    brought: Vec::new(),
                    chosen: chosen.clone(),
                    agent: options.agent.clone(),
                    folders: options.folders.clone(),
                    from: None,
                    ran: None,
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
    let mut saw_terminal_compaction = false;
    let mut done_without_message_since: Option<Instant> = None;
    let mut latest_summary: Option<SessionSummary> = None;
    let mut latest_reply: Option<String> = None;
    let mut latest_turn: u64 = 0;

    let ready = |summary: &SessionSummary,
                 saw_steps: bool,
                 latest_turn: u64,
                 saw_terminal_compaction: bool,
                 done_since: Option<Instant>|
     -> bool {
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
            && !saw_terminal_compaction
            && !done_since.is_some_and(|since| since.elapsed() >= Duration::from_millis(250))
        {
            return false;
        }
        true
    };

    loop {
        let poll_deadline = match (deadline, done_without_message_since) {
            (Some(d), Some(since)) => Some(d.min(since + Duration::from_millis(260))),
            (Some(d), None) => Some(d),
            (None, Some(since)) => Some(since + Duration::from_millis(260)),
            (None, None) => None,
        };
        match recv_until(updates, poll_deadline) {
            Err(why) if done_without_message_since.is_some() && deadline.is_none_or(|d| Instant::now() < d) => {
                let _ = why;
            }
            Err(why) => return Err(why),
            Ok(update) => match update {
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
                    } else if let Some(last) = steps.last()
                        && last.by == By::Compacted
                        && last
                            .compacted
                            .as_ref()
                            .is_some_and(|c| !matches!(c.status, alton_proto::CompactionStatus::InProgress))
                    {
                        saw_terminal_compaction = true;
                        latest_reply = Some(last.text.clone());
                    }
                }
                Update::Busy { session: of, .. } if of == session => {
                    saw_steps = true;
                }
                Update::Sessions(sessions) => {
                    let Some(found) = sessions.into_iter().find(|item| item.id == session) else {
                        if latest_summary.is_some() || min_turn.is_none() {
                            return Err(format!("Session {} was not found.", session.0));
                        }
                        continue;
                    };
                    if found.state == SessionState::Running {
                        done_without_message_since = None;
                    } else if min_turn.is_some_and(|t| found.turns >= t && latest_turn < t)
                        && found.state == SessionState::Done
                        && done_without_message_since.is_none()
                    {
                        done_without_message_since = Some(Instant::now());
                    }
                    latest_summary = Some(found);
                }
                _ => {}
            },
        }
        if let Some(summary) = &latest_summary
            && summary.state == SessionState::Done
            && saw_steps
            && min_turn.is_some_and(|t| summary.turns >= t && latest_turn < t)
            && done_without_message_since.is_none()
        {
            done_without_message_since = Some(Instant::now());
        }
        if let Some(summary) = &latest_summary
            && ready(summary, saw_steps, latest_turn, saw_terminal_compaction, done_without_message_since)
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
            Update::Busy { session: of, .. } if verified && of == *session => {
                let mut entries = Vec::new();
                if let Some((first, at)) = opening {
                    entries.push(LogEntry { role: "user", text: first, at });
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
        By::Compacted => "compacted",
        By::Visual => "visual",
        By::Canvas => "canvas",
        By::PluginCard => "plugin card",
        By::Role => "role",
        By::Spawned => "spawned",
        By::RoleOffer => "role offer",
        By::Picture => "picture",
        By::Mentions | By::Todos => return None,
    };
    if step.text.trim().is_empty() {
        return None;
    }
    Some(LogEntry { role, text: step.text, at: step.at })
}
