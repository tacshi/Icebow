//! What a host's agents are told of the computers they can have work done on
//! (`errands.computers`): this one, from what it knows of itself, and each one it is paired
//! with, as that one says of itself now, over the link.

use std::{sync::Arc, time::Duration};

use tern_client::{Client, Link, Update};
use tern_proto::{Call, Computer, Described, Event, HostSettings, Project, SessionSummary};
use tokio::sync::mpsc;

use super::door_of;
use crate::host::Host;

/// How long another computer is given to say what it has.
const SAYING: Duration = Duration::from_secs(8);
/// The most sessions told of each computer: the ones that moved last.
const MOST_SESSIONS: usize = 12;

/// This computer and each one this host is paired with, in the order they were paired.
pub(crate) async fn survey(host: &Arc<Host>) -> Vec<Described> {
    let asked: Vec<_> =
        host.computers().into_iter().map(|computer| tokio::spawn(there(host.clone(), computer))).collect();
    let mut all = vec![here(host)];
    for asked in asked {
        if let Ok(described) = asked.await {
            all.push(described);
        }
    }
    all
}

/// A computer as its agents are told of it, from what it says of itself.
fn described(
    name: String,
    here: bool,
    settings: &HostSettings,
    projects: Vec<Project>,
    sessions: Vec<SessionSummary>,
) -> Described {
    Described {
        name,
        here,
        unreached: None,
        system: settings.system.clone(),
        agents: settings.agents.iter().filter(|agent| agent.found).map(|agent| agent.name.clone()).collect(),
        usual: settings.taking.clone(),
        projects,
        sessions: sessions.into_iter().filter(|session| !session.archived).take(MOST_SESSIONS).collect(),
    }
}

/// This computer, as its host knows itself.
fn here(host: &Host) -> Described {
    let settings = host.settings();
    let (sessions, projects) = match host.snapshot() {
        Ok(Event::Snapshot { sessions, projects, .. }) => (sessions, projects),
        _ => (Vec::new(), Vec::new()),
    };
    let name = if settings.name.is_empty() { "This computer".to_owned() } else { settings.name.clone() };
    described(name, true, &settings, projects, sessions)
}

/// What `computer` says of itself now, or why it could not.
async fn there(host: Arc<Host>, computer: Computer) -> Described {
    let (heard, mut updates) = mpsc::unbounded_channel();
    let reached = Client::connect(door_of(&host, &computer), move |update| drop(heard.send(update)));
    let said = async {
        let (mut sessions, mut projects, mut settings, mut asked) = (None, None, None, false);
        loop {
            match updates.recv().await? {
                Update::Link(Link::Connected) if !asked => asked = reached.ask(Call::Settings {}),
                Update::Link(Link::Unpaired) => return None,
                Update::Sessions(now) => sessions = Some(now),
                Update::Projects(now) => projects = Some(now),
                Update::Settings(now) => settings = Some(*now),
                _ => {}
            }
            if let (Some(sessions), Some(projects), Some(settings)) = (&sessions, &projects, &settings) {
                return Some(described(computer.name.clone(), false, settings, projects.clone(), sessions.clone()));
            }
        }
    };
    let unreached = "It did not answer now: it may be asleep, switched off, or on another network.";
    tokio::time::timeout(SAYING, said).await.ok().flatten().unwrap_or_else(|| Described {
        name: computer.name.clone(),
        unreached: Some(unreached.to_owned()),
        ..Described::default()
    })
}
