use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, bail};
use icebow_client::{Client, Link, SubscribeMode, Update};
use icebow_proto::{
    AGENT_AUTO, AgentModelChoice, AgentOffer, Call, Computer, Described, DescribedAgent, DescribedConfig, Event,
    HostSettings, JobSummary, MachineResources, OptionKind, Project, SessionState, SessionSummary, active_option_name,
    find_provider,
};
use serde_json::{Value, json};
use tokio::sync::mpsc;

use super::{Place, door_of, is_copy, place};
use crate::{agent::routing, host::Host};

const REACHING: Duration = Duration::from_secs(20);
const FLEET_REACHING: Duration = Duration::from_secs(10);
const ANSWERING: Duration = Duration::from_secs(12);
const JOBS_WAIT: Duration = Duration::from_secs(3);
const REFRESH_WAIT: Duration = Duration::from_secs(15);
const MOST_SESSIONS: usize = 12;

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub(crate) async fn survey(host: &Arc<Host>, computer_wanted: Option<&str>) -> Result<Vec<Described>> {
    if let Some(wanted) = computer_wanted.map(str::trim).filter(|s| !s.is_empty()) {
        let own = host.name();
        return match place(own.as_deref(), host.computers(), wanted)? {
            Place::Here => Ok(vec![here(host)]),
            Place::There(computer) => Ok(vec![there(host.clone(), computer, REACHING).await]),
        };
    }
    let asked: Vec<_> = host
        .computers()
        .into_iter()
        .map(|computer| tokio::spawn(there(host.clone(), computer, FLEET_REACHING)))
        .collect();
    let mut all = vec![here(host)];
    for asked in asked {
        if let Ok(described) = asked.await {
            all.push(described);
        }
    }
    Ok(all)
}

fn enabled_agents(settings: &HostSettings) -> impl Iterator<Item = &AgentOffer> {
    settings.agents.iter().filter(|agent| agent.found && !agent.disabled)
}

/// Those of `enabled` that `wanted` calls: each of that id or name, else the one of that handle,
/// which is all that `@` can mean.
fn called<'a>(enabled: &[&'a AgentOffer], wanted: &str) -> Vec<&'a AgentOffer> {
    let named = |agent: &&AgentOffer| agent.id == wanted || agent.name.eq_ignore_ascii_case(wanted);
    let exact: Vec<&AgentOffer> = match wanted.starts_with('@') {
        true => Vec::new(),
        false => enabled.iter().copied().filter(named).collect(),
    };
    if exact.is_empty() {
        return find_provider(enabled.iter().copied(), wanted, |a| (&a.id, &a.name)).into_iter().collect();
    }
    exact
}

fn described_agent(agent: &AgentOffer, usual: Option<&str>) -> DescribedAgent {
    DescribedAgent {
        id: agent.id.clone(),
        name: agent.name.clone(),
        usual: usual.is_some_and(|u| u == agent.name || u == agent.id),
        signed_in: agent.signed_in,
        default_model: OptionKind::Model.chosen_name(&agent.options),
        quota: agent.quota.clone(),
        options: agent.options.clone(),
        team_access: agent.team_access,
    }
}

fn is_active_session(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Running | SessionState::Waiting)
}

fn described_config(settings: &HostSettings, auto_allow: bool) -> DescribedConfig {
    DescribedConfig {
        auto_allow,
        errand_defaults_only: settings.errand_defaults_only,
        errand_pick: settings.errand_pick,
        keep_awake: settings.keep_awake,
        allow_tunnels: settings.allow_tunnels,
        guardian: settings.guardian,
        auto_failover: settings.auto_failover,
        auto_agent: settings.agent.is_empty() || settings.agent == AGENT_AUTO,
        plugins: settings
            .plugins
            .iter()
            .filter(|p| p.enabled)
            .map(|p| if p.name.is_empty() { p.id.clone() } else { p.name.clone() })
            .collect(),
    }
}

/// Says of another computer how sessions are started there from here: by the leave it has from this
/// one, and within the guardrails of both.
fn asked_from(host: &Host, computer: &Computer, config: &mut DescribedConfig) {
    config.auto_allow = computer.unasked;
    let there = AgentModelChoice::of_flags(config.errand_defaults_only, config.errand_pick);
    (config.errand_defaults_only, config.errand_pick) = host.agent_model_choice().max(there).flags();
}

fn apply_caller_team_access(host: &Host, agents: &mut [DescribedAgent]) {
    let caller = host.team_access_map();
    if caller.is_empty() {
        return;
    }
    for agent in agents {
        if let Some(&access) = caller.get(&agent.id) {
            agent.team_access = agent.team_access.max(access);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn described(
    name: String,
    here: bool,
    runs_jobs: bool,
    auto_allow: bool,
    settings: &HostSettings,
    resources: Option<MachineResources>,
    projects: Vec<Project>,
    sessions: Vec<SessionSummary>,
    jobs: Vec<JobSummary>,
) -> Described {
    let agent_details: Vec<DescribedAgent> =
        enabled_agents(settings).map(|agent| described_agent(agent, settings.taking.as_deref())).collect();
    let agents: Vec<String> = agent_details.iter().map(|agent| agent.name.clone()).collect();
    Described {
        name,
        here,
        unreached: None,
        last_seen_ms: 0,
        system: settings.system.clone(),
        machine: settings.machine.clone(),
        resources,
        config: Some(described_config(settings, auto_allow)),
        agents,
        agent_details,
        runs_jobs,
        supports_board: here,
        usual: settings.taking.clone(),
        projects,
        sessions: sessions
            .into_iter()
            .filter(|session| !session.archived && !is_copy(session))
            .enumerate()
            .filter(|(at, session)| *at < MOST_SESSIONS || is_active_session(session) || !session.claims.is_empty())
            .map(|(_, session)| session)
            .collect(),
        jobs,
        rex_hosts: settings.rex_hosts.iter().filter(|h| h.enabled).cloned().collect(),
    }
}

pub(crate) fn here(host: &Host) -> Described {
    let settings = host.brief_settings_for(crate::host::Screen::Elsewhere);
    let (sessions, projects) = match host.recent_snapshot(None, MOST_SESSIONS, true) {
        Ok(Event::Snapshot { sessions, projects, .. }) => (sessions, projects),
        _ => (Vec::new(), Vec::new()),
    };
    let name = if settings.name.is_empty() { "This computer".to_owned() } else { settings.name.clone() };
    let jobs = host.running_jobs();
    let resources = host.resources();
    described(name, true, true, settings.unasked, &settings, resources, projects, sessions, jobs)
}

async fn fetch_remote_jobs(reached: &Client) -> Vec<JobSummary> {
    let asker = reached.asker();
    let Ok(Ok(answer)) = tokio::task::spawn_blocking(move || asker.ask(Call::ListJobs {}, JOBS_WAIT)).await else {
        return Vec::new();
    };
    serde_json::from_value(answer["jobs"].clone()).unwrap_or_default()
}

struct ReachedPeer {
    runs_jobs: bool,
    settings: HostSettings,
    projects: Vec<Project>,
    sessions: Vec<SessionSummary>,
}

fn offline_described(host: &Host, computer: Computer, unreached: &str) -> Described {
    let cached = host.cached_peer_info(&computer.id);
    Described {
        name: computer.name,
        unreached: Some(unreached.to_owned()),
        last_seen_ms: cached.as_ref().map_or(0, |c| c.last_seen_ms),
        system: cached.as_ref().map(|c| c.system.clone()).unwrap_or_default(),
        machine: cached.map(|c| c.machine).unwrap_or_default(),
        ..Described::default()
    }
}

async fn there(host: Arc<Host>, computer: Computer, reaching: Duration) -> Described {
    let unreached = "Did not answer.";
    let door = door_of(&host, &computer);
    let fast_door = door.clone();
    let fast = tokio::time::timeout(
        reaching,
        tokio::task::spawn_blocking(move || icebow_client::peer_overview(&fast_door, reaching)),
    )
    .await;
    match fast {
        Ok(Ok(Ok(Some(mut peer)))) => {
            host.remember_peer_info(&computer.id, &peer.system, &peer.machine, now_ms());
            peer.name.clone_from(&computer.name);
            peer.here = false;
            if let Some(cfg) = &mut peer.config {
                asked_from(&host, &computer, cfg);
            }
            apply_caller_team_access(&host, &mut peer.agent_details);
            return peer;
        }
        // Peer does not advertise `light_errand` yet (older host): fall through to full subscribe.
        Ok(Ok(Ok(None))) => {}
        // Timed out or could not reach the peer at all.
        Ok(Ok(Err(_))) | Ok(Err(_)) | Err(_) => return offline_described(&host, computer, unreached),
    }

    let (heard, mut updates) = mpsc::unbounded_channel();
    let reached = Client::connect(door, move |update| drop(heard.send(update)));
    let got = wait_for_peer(&mut updates, || reached.ask(Call::Settings {}), reaching, ANSWERING).await;
    match got {
        Some(peer) => {
            host.remember_peer_info(&computer.id, &peer.settings.system, &peer.settings.machine, now_ms());
            let jobs = if peer.runs_jobs { fetch_remote_jobs(&reached).await } else { Vec::new() };
            let mut there = described(
                computer.name.clone(),
                false,
                peer.runs_jobs,
                computer.unasked,
                &peer.settings,
                None,
                peer.projects,
                peer.sessions,
                jobs,
            );
            if let Some(config) = &mut there.config {
                asked_from(&host, &computer, config);
            }
            apply_caller_team_access(&host, &mut there.agent_details);
            there
        }
        None => offline_described(&host, computer, unreached),
    }
}

async fn wait_for_peer(
    updates: &mut mpsc::UnboundedReceiver<Update>,
    mut ask_settings: impl FnMut() -> bool,
    reaching: Duration,
    answering: Duration,
) -> Option<ReachedPeer> {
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
            return Some(ReachedPeer {
                runs_jobs,
                settings: settings.clone(),
                projects: projects.clone(),
                sessions: sessions.clone(),
            });
        }
    }
}

#[cfg(test)]
async fn wait_for_description(
    name: String,
    updates: &mut mpsc::UnboundedReceiver<Update>,
    ask_settings: impl FnMut() -> bool,
    reaching: Duration,
    answering: Duration,
) -> Option<Described> {
    let peer = wait_for_peer(updates, ask_settings, reaching, answering).await?;
    Some(described(name, false, peer.runs_jobs, false, &peer.settings, None, peer.projects, peer.sessions, Vec::new()))
}

async fn remote_settings_and_load(
    host: &Arc<Host>,
    computer: &Computer,
    refresh: bool,
) -> Result<(HostSettings, HashMap<String, usize>)> {
    let door = door_of(host, computer);
    if !refresh {
        let fast_door = door.clone();
        let fast = tokio::time::timeout(
            ANSWERING,
            tokio::task::spawn_blocking(move || icebow_client::brief_settings_and_overview(&fast_door, ANSWERING)),
        )
        .await;
        match fast {
            Ok(Ok(Ok(Some((settings, overview))))) => {
                let load = overview.map_or_else(HashMap::new, |d| routing::active_load_from_sessions(&d.sessions));
                return Ok((settings, load));
            }
            Ok(Ok(Ok(None))) => {}
            Ok(Ok(Err(why))) => bail!("{}: {why}", computer.name),
            Ok(Err(_)) | Err(_) => bail!("{} did not answer in time.", computer.name),
        }
    }
    let (heard, mut updates) = mpsc::unbounded_channel();
    let reached = Client::connect_with(door, SubscribeMode::None, move |update| drop(heard.send(update)));
    let timeout = if refresh { REFRESH_WAIT } else { ANSWERING };
    let settings_call = |client: &Client| {
        if client.supports_light_errand() { Call::BriefSettings {} } else { Call::Settings {} }
    };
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
                    asked = reached.ask(settings_call(&reached));
                }
                Some(Update::Link(Link::Connected)) if !asked => {
                    asked = reached.ask(settings_call(&reached));
                }
                Some(Update::Settings(now)) => {
                    let mut final_settings = *now;
                    if refresh {
                        let all_cached = final_settings
                            .agents
                            .iter()
                            .filter(|a| a.found && !a.disabled)
                            .all(|a| !a.options.is_empty());
                        if !all_cached
                            && let Ok(Some(Update::Settings(fresh))) =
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
                            final_settings = *fresh;
                        }
                    }
                    let load = if reached.supports_light_errand() {
                        let asker = reached.asker();
                        tokio::task::spawn_blocking(move || asker.ask(Call::PeerOverview {}, JOBS_WAIT))
                            .await
                            .ok()
                            .and_then(|res| res.ok())
                            .and_then(|val| serde_json::from_value::<Described>(val["described"].clone()).ok())
                            .map_or_else(HashMap::new, |d| routing::active_load_from_sessions(&d.sessions))
                    } else {
                        HashMap::new()
                    };
                    return Ok((final_settings, load));
                }
                _ => {}
            }
        }
    };
    tokio::time::timeout(timeout, fetched)
        .await
        .map_err(|_| anyhow::anyhow!("{} did not answer in time.", computer.name))?
}

fn agent_catalog_json(agent: &AgentOffer, usual: Option<&str>, active_sessions: usize) -> Value {
    let model_opt = agent.options.iter().find(|o| o.kind() == Some(OptionKind::Model));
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
        .filter(|o| o.kind() != Some(OptionKind::Model))
        .map(|o| {
            let default_val = if !o.chosen.is_empty() { &o.chosen } else { &o.current };
            let kind = if o.kind() == Some(OptionKind::Effort) { "effort" } else { "option" };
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
        "team_access": agent.team_access.as_str(),
        "active_sessions": active_sessions,
        "default_model": OptionKind::Model.chosen_name(&agent.options),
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
    let (computer_name, is_here, mut settings, active_load) = match target {
        Place::Here => {
            if refresh {
                let _ = tokio::time::timeout(REFRESH_WAIT, host.probe_agents_now(agent_filter)).await;
            }
            let settings = host.settings();
            let name = if settings.name.is_empty() { "This computer".to_owned() } else { settings.name.clone() };
            let load = host.active_agent_load();
            (name, true, settings, load)
        }
        Place::There(computer) => {
            let (settings, load) = remote_settings_and_load(host, &computer, refresh).await?;
            (computer.name, false, settings, load)
        }
    };
    let caller_access = host.team_access_map();
    for agent in &mut settings.agents {
        if let Some(&access) = caller_access.get(&agent.id) {
            agent.team_access = agent.team_access.max(access);
        }
    }
    let enabled: Vec<&AgentOffer> = enabled_agents(&settings).collect();
    let wanted = agent_filter.map(str::trim).filter(|s| !s.is_empty());
    let filtered: Vec<&AgentOffer> = match wanted {
        Some(filter) => {
            let matched = called(&enabled, filter);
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
    let host_auto = settings.agent.is_empty() || settings.agent == AGENT_AUTO;
    let effective = routing::choose_for_errand(&settings, &active_load, false);
    let recommended = routing::choose_for_errand(&settings, &active_load, true).map(|route| {
        let requires_auto = !host_auto && effective.as_ref().is_none_or(|eff| eff.id != route.id);
        json!({
            "id": route.id,
            "name": route.name,
            "reason": route.reason.unwrap_or_default(),
            "requires_auto": requires_auto,
        })
    });
    let agents: Vec<Value> = filtered
        .into_iter()
        .map(|agent| {
            let active = routing::agent_active_load(&agent.id, &agent.name, &active_load);
            agent_catalog_json(agent, settings.taking.as_deref(), active)
        })
        .collect();
    Ok(json!({
        "computer": computer_name,
        "here": is_here,
        "routing_mode": if host_auto { "auto" } else { "pinned" },
        "default_agent": settings.taking,
        "recommended_agent": recommended,
        "errand_defaults_only": settings.errand_defaults_only,
        "errand_pick": settings.errand_pick,
        "agents": agents,
    }))
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;

    fn minimal_settings() -> HostSettings {
        HostSettings { system: "Windows".into(), ..HostSettings::default() }
    }

    #[test]
    fn the_agents_listed_by_a_handle_are_the_one_a_session_would_start_with() {
        let agent = |id: &str, name: &str| AgentOffer { id: id.into(), name: name.into(), ..AgentOffer::default() };
        let all = [
            agent("claude-agent-acp", "Claude Code"),
            agent("codex-acp", "Codex"),
            agent("w-4k9m2x", "@claude"),
            agent("w-7p3q8r", "Codex"),
        ];
        let enabled: Vec<&AgentOffer> = all.iter().collect();
        let listed = |wanted: &str| called(&enabled, wanted).iter().map(|agent| agent.id.as_str()).collect::<Vec<_>>();
        assert_eq!(listed("@claude"), ["claude-agent-acp"], "not the one of that name");
        assert_eq!(listed("claude"), ["claude-agent-acp"]);
        assert_eq!(listed("@codex-2"), ["w-7p3q8r"]);
        assert_eq!(listed("codex"), ["codex-acp", "w-7p3q8r"], "a name lists each that has it");
        assert!(listed("@heron").is_empty());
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
        let got =
            wait_for_description("ROCKYPC".into(), &mut rx, || true, Duration::from_millis(60), Duration::from_secs(5))
                .await;
        assert!(got.is_none());
        assert!(started.elapsed() < Duration::from_secs(1), "should not wait for answering window");
    }

    #[tokio::test]
    async fn unpaired_peer_returns_immediately() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let _ = tx.send(Update::Link(Link::Unpaired));
        let started = Instant::now();
        let got =
            wait_for_description("ROCKYPC".into(), &mut rx, || true, Duration::from_secs(5), Duration::from_secs(5))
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

    #[test]
    fn active_sessions_past_recent_limit_are_retained_and_config_is_summarized() {
        let mut sessions: Vec<SessionSummary> = (0..15)
            .map(|idx| SessionSummary {
                id: icebow_proto::SessionId(format!("w{idx}")),
                title: format!("Task {idx}"),
                asked: None,
                projects: Vec::new(),
                state: if idx == 14 { SessionState::Running } else { SessionState::Done },
                says: String::new(),
                updated_ms: 0,
                settled: idx != 14,
                next: None,
                request: None,
                changes: None,
                handed: None,
                attached: None,
                chosen: Vec::new(),
                held: Vec::new(),
                agent: String::new(),
                agents: Vec::new(),
                since_ms: 0,
                turns: 1,
                archived: false,
                created_ms: 0,
                tasks: Vec::new(),
                ci: None,
                forks: false,
                worktree_branch: None,
                claims: Vec::new(),
                links: Vec::new(),
                plugin_links: Vec::new(),
                moving: None,
                pr_watch: None,
                paused: None,
                from: None,
                role: None,
                team: None,
                pinned: false,
                context_usage: None,
                draft: None,
                recovery: None,
                stall_warning: None,
                prepare_failure: None,
                git_work: None,
                schedule: None,
                project_paths: Vec::new(),
            })
            .collect();
        sessions[13].state = SessionState::Waiting;

        let mut settings = minimal_settings();
        settings.keep_awake = icebow_proto::KeepAwake::Always;
        settings.allow_tunnels = true;
        settings.guardian = true;
        settings.errand_defaults_only = true;
        settings.auto_failover = true;
        settings.plugins = vec![
            serde_json::from_value(json!({
                "id": "linear",
                "name": "Linear",
                "version": "1.0.0",
                "enabled": true
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "disabled-one",
                "name": "Disabled",
                "version": "1.0.0",
                "enabled": false
            }))
            .unwrap(),
        ];

        let out = described("Studio".into(), false, true, true, &settings, None, Vec::new(), sessions, Vec::new());
        let ids: Vec<&str> = out.sessions.iter().map(|s| s.id.0.as_str()).collect();
        assert!(ids.contains(&"w13"), "waiting session past MOST_SESSIONS should be kept: {ids:?}");
        assert!(ids.contains(&"w14"), "running session past MOST_SESSIONS should be kept: {ids:?}");
        assert!(!ids.contains(&"w12"), "done session past MOST_SESSIONS should be trimmed: {ids:?}");

        let cfg = out.config.expect("config should be populated");
        assert!(cfg.auto_allow);
        assert!(cfg.errand_defaults_only);
        assert_eq!(cfg.keep_awake, icebow_proto::KeepAwake::Always);
        assert!(cfg.allow_tunnels);
        assert!(cfg.guardian);
        assert!(cfg.auto_failover);
        assert_eq!(cfg.plugins, vec!["Linear"]);
    }
}
