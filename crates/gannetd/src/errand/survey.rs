use std::{sync::Arc, time::Duration};

use gannet_client::{Client, Link, Update};
use gannet_proto::{Call, Computer, Described, Event, HostSettings, Project, SessionSummary};
use tokio::sync::mpsc;

use super::door_of;
use crate::host::Host;

const REACHING: Duration = Duration::from_secs(8);
const ANSWERING: Duration = Duration::from_secs(12);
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
    let unreached = "It did not answer now: it may be asleep, switched off, or on another network.";
    wait_for_description(
        computer.name.clone(),
        &mut updates,
        || reached.ask(Call::Settings {}),
        REACHING,
        ANSWERING,
    )
    .await
    .unwrap_or_else(|| Described { name: computer.name.clone(), unreached: Some(unreached.to_owned()), ..Described::default() })
}

async fn wait_for_description(
    name: String,
    updates: &mut mpsc::UnboundedReceiver<Update>,
    mut ask_settings: impl FnMut() -> bool,
    reaching: Duration,
    answering: Duration,
) -> Option<Described> {
    let deadline = tokio::time::sleep(reaching);
    tokio::pin!(deadline);
    let (mut sessions, mut projects, mut settings, mut runs_jobs, mut connected) = (None, None, None, false, false);
    loop {
        tokio::select! {
            () = &mut deadline => return None,
            update = updates.recv() => match update? {
                Update::Link(Link::Connected) => {
                    if settings.is_none() {
                        let _ = ask_settings();
                    }
                    if !connected {
                        connected = true;
                        deadline.as_mut().reset(tokio::time::Instant::now() + answering);
                    }
                }
                Update::Link(Link::Unpaired) => return None,
                Update::RunsJobs(runs) => runs_jobs = runs,
                Update::Sessions(now) => sessions = Some(now),
                Update::Projects(now) => projects = Some(now),
                Update::Settings(now) => settings = Some(*now),
                _ => {}
            }
        }
        if let (Some(sessions), Some(projects), Some(settings)) = (&sessions, &projects, &settings) {
            return Some(described(name, false, runs_jobs, settings, projects.clone(), sessions.clone()));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn minimal_settings() -> HostSettings {
        HostSettings { system: "Windows".into(), ..HostSettings::default() }
    }

    #[tokio::test]
    async fn connected_peer_gets_a_full_answering_window_after_slow_dial() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let reaching = Duration::from_millis(80);
        let answering = Duration::from_millis(200);
        let producer = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = tx.send(Update::RunsJobs(true));
            let _ = tx.send(Update::Link(Link::Connected));
            tokio::time::sleep(Duration::from_millis(70)).await;
            let _ = tx.send(Update::Projects(Vec::new()));
            let _ = tx.send(Update::Sessions(Vec::new()));
            let _ = tx.send(Update::Settings(Box::new(minimal_settings())));
        });
        let mut asked = 0usize;
        let got = wait_for_description(
            "ROCKYPC".into(),
            &mut rx,
            || {
                asked += 1;
                true
            },
            reaching,
            answering,
        )
        .await;
        producer.await.unwrap();
        let got = got.expect("peer connected and answered within answering window");
        assert_eq!(got.name, "ROCKYPC");
        assert_eq!(got.system, "Windows");
        assert!(got.runs_jobs);
        assert_eq!(asked, 1);
    }

    #[tokio::test]
    async fn offline_peer_times_out_after_reaching_window_only() {
        let (_tx, mut rx) = mpsc::unbounded_channel();
        let started = Instant::now();
        let got = wait_for_description(
            "ROCKYPC".into(),
            &mut rx,
            || true,
            Duration::from_millis(60),
            Duration::from_secs(5),
        )
        .await;
        assert!(got.is_none());
        assert!(started.elapsed() < Duration::from_secs(1), "should not wait for answering window");
    }

    #[tokio::test]
    async fn unpaired_peer_returns_immediately() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _ = tx.send(Update::Link(Link::Unpaired));
        let started = Instant::now();
        let got = wait_for_description(
            "ROCKYPC".into(),
            &mut rx,
            || true,
            Duration::from_secs(5),
            Duration::from_secs(5),
        )
        .await;
        assert!(got.is_none());
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[tokio::test]
    async fn reconnecting_peer_reasks_settings_without_extending_deadline() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let producer = tokio::spawn(async move {
            let _ = tx.send(Update::Link(Link::Connected));
            tokio::time::sleep(Duration::from_millis(20)).await;
            let _ = tx.send(Update::Link(Link::Connected));
            let _ = tx.send(Update::Projects(Vec::new()));
            let _ = tx.send(Update::Sessions(Vec::new()));
            let _ = tx.send(Update::Settings(Box::new(minimal_settings())));
        });
        let mut asked = 0usize;
        let got = wait_for_description(
            "ROCKYPC".into(),
            &mut rx,
            || {
                asked += 1;
                true
            },
            Duration::from_millis(200),
            Duration::from_millis(200),
        )
        .await;
        producer.await.unwrap();
        assert!(got.is_some());
        assert_eq!(asked, 2);
    }
}
