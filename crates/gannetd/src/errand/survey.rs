use std::{sync::Arc, time::Duration};

use gannet_client::{Client, Link, Update};
use gannet_proto::{Call, Computer, Described, Event, HostSettings, Project, SessionSummary};
use tokio::sync::mpsc;

use super::door_of;
use crate::host::Host;

const SAYING: Duration = Duration::from_secs(8);
const MOST_SESSIONS: usize = 12;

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

fn described(
    name: String,
    here: bool,
    runs_jobs: bool,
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
        runs_jobs,
        usual: settings.taking.clone(),
        projects,
        sessions: sessions
            .into_iter()
            .filter(|session| !session.archived)
            .enumerate()
            .filter(|(at, session)| *at < MOST_SESSIONS || !session.claims.is_empty())
            .map(|(_, session)| session)
            .collect(),
    }
}

fn here(host: &Host) -> Described {
    let settings = host.settings();
    let (sessions, projects) = match host.snapshot() {
        Ok(Event::Snapshot { sessions, projects, .. }) => (sessions, projects),
        _ => (Vec::new(), Vec::new()),
    };
    let name = if settings.name.is_empty() { "This computer".to_owned() } else { settings.name.clone() };
    described(name, true, true, &settings, projects, sessions)
}

async fn there(host: Arc<Host>, computer: Computer) -> Described {
    let (heard, mut updates) = mpsc::unbounded_channel();
    let reached = Client::connect(door_of(&host, &computer), move |update| drop(heard.send(update)));
    let said = async {
        let (mut sessions, mut projects, mut settings, mut runs_jobs, mut asked) = (None, None, None, false, false);
        loop {
            match updates.recv().await? {
                Update::Link(Link::Connected) if !asked => asked = reached.ask(Call::Settings {}),
                Update::Link(Link::Unpaired) => return None,
                Update::RunsJobs(runs) => runs_jobs = runs,
                Update::Sessions(now) => sessions = Some(now),
                Update::Projects(now) => projects = Some(now),
                Update::Settings(now) => settings = Some(*now),
                _ => {}
            }
            if let (Some(sessions), Some(projects), Some(settings)) = (&sessions, &projects, &settings) {
                return Some(described(
                    computer.name.clone(),
                    false,
                    runs_jobs,
                    settings,
                    projects.clone(),
                    sessions.clone(),
                ));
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
