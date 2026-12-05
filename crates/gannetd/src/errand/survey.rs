use std::{sync::Arc, time::Duration};

use anyhow::{Result, bail};
use gannet_client::{Client, Link, Update};
use gannet_proto::{
    AgentOffer, Call, Computer, Described, DescribedAgent, Event, HostSettings, Project, SessionSummary,
    active_option_name, default_model_name, is_effort_option, is_model_option,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{Place, door_of, place};
use crate::host::Host;

const REACHING: Duration = Duration::from_secs(8);
const ANSWERING: Duration = Duration::from_secs(12);
const REFRESH_WAIT: Duration = Duration::from_secs(15);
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

fn enabled_agents(settings: &HostSettings) -> impl Iterator<Item = &AgentOffer> {
    settings.agents.iter().filter(|agent| agent.found && !agent.disabled)
}

fn described_agent(agent: &AgentOffer, usual: Option<&str>) -> DescribedAgent {
    DescribedAgent {
        id: agent.id.clone(),
        name: agent.name.clone(),
        usual: usual.is_some_and(|u| u == agent.name || u == agent.id),
        signed_in: agent.signed_in,
        default_model: default_model_name(&agent.options),
        quota: agent.quota.clone(),
        options: agent.options.clone(),
    }
}

fn described(
    name: String,
    here: bool,
    runs_jobs: bool,
    settings: &HostSettings,
    projects: Vec<Project>,
    sessions: Vec<SessionSummary>,
) -> Described {
    let agent_details: Vec<DescribedAgent> =
        enabled_agents(settings).map(|agent| described_agent(agent, settings.taking.as_deref())).collect();
    let agents: Vec<String> = agent_details.iter().map(|agent| agent.name.clone()).collect();
    Described {
        name,
        here,
        unreached: None,
        system: settings.system.clone(),
        agents,
        agent_details,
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

async fn remote_settings(host: &Arc<Host>, computer: &Computer, refresh: bool) -> Result<HostSettings> {
    let (heard, mut updates) = mpsc::unbounded_channel();
    let reached = Client::connect(door_of(host, computer), move |update| drop(heard.send(update)));
    let timeout = if refresh { REFRESH_WAIT } else { ANSWERING };
    let fetched = async {
        let mut probed = !refresh;
        let mut asked = false;
        loop {
            match updates.recv().await {
                None => bail!("The connection to {} closed.", computer.name),
                Some(Update::Link(Link::Unpaired)) => {
                    bail!("{} no longer shares its sessions with this computer.", computer.name)
                }
                Some(Update::Link(Link::Connected)) if !probed => {
                    probed = true;
                    let _ = reached.ask(Call::ProbeAgents {});
                    // Request settings after starting the probe; if the remote host emits updated
                    // Settings once probing finishes we capture it below.
                    asked = reached.ask(Call::Settings {});
                }
                Some(Update::Link(Link::Connected)) if !asked => {
                    asked = reached.ask(Call::Settings {});
                }
                Some(Update::Settings(now)) => {
                    if refresh {
                        let all_cached =
                            now.agents.iter().filter(|a| a.found && !a.disabled).all(|a| !a.options.is_empty());
                        if !all_cached {
                            // Wait briefly for an updated Settings frame after ProbeAgents finishes.
                            if let Ok(Some(Update::Settings(fresh))) =
                                tokio::time::timeout(Duration::from_secs(6), async {
                                    loop {
                                        match updates.recv().await {
                                            Some(Update::Settings(s)) => return Some(Update::Settings(s)),
                                            None => return None,
                                            _ => {}
                                        }
                                    }
                                })
                                .await
                            {
                                return Ok(*fresh);
                            }
                        }
                    }
                    return Ok(*now);
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(timeout, fetched)
        .await
        .map_err(|_| anyhow::anyhow!("{} did not answer in time.", computer.name))?
}

fn agent_catalog_json(agent: &AgentOffer, usual: Option<&str>) -> Value {
    let model_opt = agent.options.iter().find(|o| is_model_option(o));
    let default_model_val = model_opt
        .map(|o| if !o.chosen.is_empty() { o.chosen.as_str() } else { o.current.as_str() })
        .unwrap_or_default();
    let models: Vec<Value> = model_opt
        .map(|o| {
            o.choices
                .iter()
                .map(|choice| {
                    let mut obj = json!({
                        "value": choice.value,
                        "name": choice.name,
                        "default": !default_model_val.is_empty() && choice.value == default_model_val,
                    });
                    if !choice.about.is_empty() {
                        obj["about"] = Value::String(choice.about.clone());
                    }
                    obj
                })
                .collect()
        })
        .unwrap_or_default();
    let options: Vec<Value> = agent
        .options
        .iter()
        .filter(|o| !is_model_option(o))
        .map(|o| {
            let default_val = if !o.chosen.is_empty() { &o.chosen } else { &o.current };
            let kind = if is_effort_option(o) { "effort" } else { "option" };
            let choices: Vec<Value> = o
                .choices
                .iter()
                .map(|c| {
                    let mut obj = json!({
                        "value": c.value,
                        "name": c.name,
                        "default": !default_val.is_empty() && c.value == *default_val,
                    });
                    if !c.about.is_empty() {
                        obj["about"] = Value::String(c.about.clone());
                    }
                    obj
                })
                .collect();
            json!({
                "id": o.id,
                "name": o.name,
                "kind": kind,
                "category": o.category,
                "current": active_option_name(o, &[]),
                "choices": choices,
            })
        })
        .collect();
    let models_cached = !models.is_empty();
    let mut entry = json!({
        "id": agent.id,
        "name": agent.name,
        "default": usual.is_some_and(|u| u == agent.name || u == agent.id),
        "signed_in": agent.signed_in,
        "default_model": default_model_name(&agent.options),
        "models_cached": models_cached,
        "models": models,
        "options": options,
    });
    if !models_cached {
        entry["note"] = Value::String(
            "Models not yet cached for this provider — pass refresh: true or omit model to use its default.".to_owned(),
        );
    }
    if let Some(quota) = &agent.quota {
        let windows: Vec<Value> = quota
            .windows
            .iter()
            .map(|w| {
                let mut win = json!({
                    "label": w.label,
                    "remaining_pct": w.remaining_pct,
                });
                if !w.pool.is_empty() {
                    win["pool"] = Value::String(w.pool.clone());
                }
                if !w.models.is_empty() {
                    win["models"] = json!(w.models);
                }
                win
            })
            .collect();
        entry["quota"] = json!({
            "spent": quota.is_spent(),
            "windows": windows,
        });
    }
    entry
}

/// Lists enabled providers, cached models, effort/mode options, and quota pools on the target
/// computer (backing the `list_agents` MCP tool).
pub(crate) async fn list_agents(
    host: &Arc<Host>,
    computer_wanted: &str,
    agent_filter: Option<&str>,
    refresh: bool,
) -> Result<Value> {
    let own = host.name();
    let target = place(own.as_deref(), host.computers(), computer_wanted)?;
    let (computer_name, is_here, settings) = match target {
        Place::Here => {
            if refresh {
                let _ = tokio::time::timeout(REFRESH_WAIT, host.probe_agents_now(agent_filter)).await;
            }
            let settings = host.settings();
            let name = if settings.name.is_empty() { "This computer".to_owned() } else { settings.name.clone() };
            (name, true, settings)
        }
        Place::There(computer) => {
            let settings = remote_settings(host, &computer, refresh).await?;
            (computer.name, false, settings)
        }
    };
    let enabled: Vec<&AgentOffer> = enabled_agents(&settings).collect();
    let wanted = agent_filter.map(str::trim).filter(|s| !s.is_empty());
    let filtered: Vec<&AgentOffer> = match wanted {
        Some(filter) => {
            let matched: Vec<&AgentOffer> = enabled
                .iter()
                .copied()
                .filter(|a| a.id == filter || a.name.eq_ignore_ascii_case(filter))
                .collect();
            if matched.is_empty() {
                let names: Vec<String> = enabled.iter().map(|a| format!("{} ({})", a.name, a.id)).collect();
                let available = if names.is_empty() {
                    "No enabled agents on that computer.".to_owned()
                } else {
                    format!("Enabled agents: {}.", names.join(", "))
                };
                bail!("No enabled agent called `{filter}` on {computer_name}. {available}");
            }
            matched
        }
        None => enabled,
    };
    let agents: Vec<Value> =
        filtered.into_iter().map(|agent| agent_catalog_json(agent, settings.taking.as_deref())).collect();
    Ok(json!({
        "computer": computer_name,
        "here": is_here,
        "default_agent": settings.taking,
        "errand_defaults_only": settings.errand_defaults_only,
        "agents": agents,
    }))
}
