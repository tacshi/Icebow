mod acp;
mod install;
mod known;
mod ran;
mod shape;
mod stand_in;
mod tasks;
mod tool;

use std::{path::PathBuf, time::Duration};

use gannet_proto::{AgentCommand, AgentOption, Point, Request};
use tokio::sync::mpsc::UnboundedReceiver;

pub(crate) use known::Agents;
pub(crate) use known::command_line;
pub use known::{KnownAgent, Listing};
pub(crate) use shape::opening;
pub(crate) use tasks::{Listed, live, printed};
pub use tool::serve_tools;

pub(crate) async fn run(
    command: Option<Vec<String>>,
    pace: Duration,
    start: Start,
    asks: UnboundedReceiver<Ask>,
    did: impl Fn(u64, Did),
) {
    match command {
        Some(command) => acp::run(command, start, asks, did).await,
        None => stand_in::run(pace, asks, did).await,
    }
}

pub(crate) async fn fork(
    command: &[String],
    folder: &std::path::Path,
    session: &str,
    cursor: Option<&str>,
) -> anyhow::Result<String> {
    acp::fork(command, folder, session, cursor).await
}

pub(crate) async fn probe(
    command: &[String],
    folder: &std::path::Path,
) -> anyhow::Result<(Vec<AgentOption>, Vec<AgentCommand>)> {
    acp::probe(command, folder).await
}

#[derive(Debug, Clone)]
pub(crate) struct Start {
    pub folders: Vec<PathBuf>,
    pub agent_session: Option<String>,
    pub outbox: PathBuf,
    pub inbox: PathBuf,
    pub attached: PathBuf,
    pub tool: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ask {
    Turn { turn: u64, of: Option<u64>, text: String, files: Vec<PathBuf>, chosen: Vec<(String, String)> },
    Choose(Vec<(String, String)>),
    Steer { turn: u64, text: String, files: Vec<PathBuf> },
    Stop,
    Answer { request: String, choice: String },
    StopTask(String),
    Rewind { turn: u64, operation: u64, cursor: String },
    Ours { call: String, busy: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Picture {
    pub kind: String,
    pub bytes: Vec<u8>,
    pub read: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Did {
    Step(String),
    Moment(String),
    Said(String),
    Picture(Picture),
    Plan(Vec<gannet_proto::PlanItem>),
    AgentSession(String),
    Named(String),
    Finished(String),
    Offers(Vec<AgentOption>),
    Commands(Vec<AgentCommand>),
    Asked(Request),
    Next(Option<String>),
    Saying(String),
    Busy(Option<String>),
    Steers(bool),
    Tasks(Vec<Listed>),
    Woke(String),
    Ran(String),
    Point { of: u64, point: Point },
    Replayed(Vec<(String, Point)>),
    Forks(bool),
    Rewound { operation: u64, outcome: Result<(), String> },
    Stopped,
    Failed(String),
}
