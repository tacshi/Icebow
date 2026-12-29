//! Formatting host answers (computers, agents, sessions, remote jobs, terminals, dev servers,
//! and errands) into concise text for MCP tool responses.

use std::time::{SystemTime, UNIX_EPOCH};

use icebow_proto::{
    AgentModelChoice, AgentTeamAccess, Ci, CiState, Described, DescribedAgent, DescribedConfig, Errand, ErrandState,
    GitHubKind, GitHubLink, JobSummary, MachineInfo, MachineResources, MemoryPressure, RemoteJob, RexHostState,
    RexHostStatus, SessionState, SessionSummary, Shell,
};
use serde_json::Value;

use super::{
    CLAIM, LIST_AGENTS, LIST_REX, MESSAGE, MESSAGE_REX, READ_REX, REMOTE_JOB, RUN_ON_COMPUTER, START, START_REX, WAIT,
};
use crate::agent::routing;

/// This computer's load right now, for an agent deciding whether to start heavy work such as a Rust
/// build: its resources, and whether it is short of them.
pub(crate) fn load_now(machine: &MachineInfo, resources: Option<&MachineResources>) -> Option<String> {
    let mut told = format!("This computer now: {}", resources_line(machine, resources?)?);
    let assessment = routing::assess_resource_pressure(machine, resources, false);
    if assessment.pressure >= routing::ResourcePressure::Constrained {
        let why = assessment.reason.map(|why| format!(" ({why})")).unwrap_or_default();
        told.push_str(&format!(
            "\nIt is short of resources{why}: hold off on heavy builds, and run only narrow tests."
        ));
    }
    Some(told)
}

pub(super) fn listed_terminals(shells: &[Shell]) -> String {
    if shells.is_empty() {
        return "No terminals are open on this computer.".to_owned();
    }
    let lines: Vec<String> = shells
        .iter()
        .map(|shell| {
            let mut details = Vec::new();
            if shell.agent {
                details.push("agent".to_owned());
            }
            if let Some(server) = &shell.dev_server {
                match server.preview_url() {
                    Some(url) => details.push(format!("dev server {url}")),
                    None => details.push("dev server".to_owned()),
                }
            }
            if !shell.folder.is_empty() {
                details.push(shell.folder.clone());
            }
            if let Some(session) = &shell.session {
                details.push(format!("session {}", session.0));
            }
            details.push(match shell.ended {
                None => "running".to_owned(),
                Some(code) => format!("ended, exit {code}"),
            });
            let label = match (&shell.dev_server, shell.command.as_deref()) {
                (Some(server), cmd) => server.display_name(cmd),
                (None, Some(cmd)) if !cmd.trim().is_empty() => cmd.trim().lines().next().unwrap_or(cmd),
                _ => shell.title.as_str(),
            };
            format!("- {} ({label}): {}", shell.id.0, details.join(", "))
        })
        .collect();
    format!("Open terminals on this computer:\n{}\n\nRead one with read_terminal.", lines.join("\n"))
}

pub(super) fn told_dev_server_started(answer: &Value) -> String {
    let id = answer["terminal_id"].as_str().unwrap_or("?");
    let name = answer["name"].as_str().unwrap_or("Dev server");
    let status = answer["status"].as_str().unwrap_or("starting");
    let url = answer["url"].as_str();
    let folder = answer["folder"].as_str().unwrap_or_default();
    let allow_tunnels = answer["allow_tunnels"].as_bool().unwrap_or(false);
    let output = answer["output"].as_str().unwrap_or_default().trim_end();
    let exit_code = answer["exit_code"].as_u64();

    let mut lines = Vec::new();
    match status {
        "running" => {
            if let Some(url) = url {
                lines.push(format!("Dev server `{name}` is running at {url} (terminal `{id}`)."));
            } else {
                lines.push(format!("Dev server `{name}` is running (terminal `{id}`)."));
            }
        }
        "exited" => {
            let code = exit_code.map_or_else(|| "unknown".to_owned(), |c| c.to_string());
            lines.push(format!("Dev server `{name}` exited during startup with code {code} (terminal `{id}`)."));
        }
        _ => {
            if let Some(url) = url {
                lines.push(format!(
                    "Dev server `{name}` is still starting at {url} (terminal `{id}`). Check logs with `read_terminal`."
                ));
            } else {
                lines.push(format!(
                    "Dev server `{name}` is still starting (terminal `{id}`; no listening port detected yet). Check logs with `read_terminal`."
                ));
            }
        }
    }
    if !folder.is_empty() {
        lines.push(format!("Folder: {folder}"));
    }
    if status != "exited" {
        if allow_tunnels {
            lines.push(
                "Paired desktop previews: enabled (sharing the http://localhost:<port> link will auto-tunnel)."
                    .to_owned(),
            );
        } else {
            lines.push(
                "Paired desktop previews: off on this host (person can enable Allow localhost previews in Settings)."
                    .to_owned(),
            );
        }
    }
    if !output.is_empty() {
        lines.push(format!("\nStartup output:\n```\n{output}\n```"));
    }
    lines.join("\n")
}

pub(super) fn told_dev_server_stopped(answer: &Value) -> String {
    let Some(items) = answer["stopped"].as_array() else {
        return "No dev servers were running for this session.".to_owned();
    };
    if items.is_empty() {
        return "No dev servers were running for this session.".to_owned();
    }
    let names: Vec<String> = items
        .iter()
        .map(|item| {
            let id = item["terminal_id"].as_str().unwrap_or("?");
            let name = item["name"].as_str().unwrap_or("Dev server");
            match item["url"].as_str() {
                Some(url) => format!("`{name}` ({id}, {url})"),
                None => format!("`{name}` ({id})"),
            }
        })
        .collect();
    format!("Stopped dev server{}: {}.", if names.len() == 1 { "" } else { "s" }, names.join(", "))
}

/// What icebowd said back in words, for a call that answers so.
pub(super) fn words(answer: Value) -> String {
    answer["told"].as_str().unwrap_or_default().to_owned()
}

pub(super) fn told(errand: &Errand) -> String {
    let Errand { id, computer, says, .. } = errand;
    let again = format!("Call {WAIT} with errand \"{id}\" to go on waiting for it.");
    let session = match &errand.session {
        Some(session) => format!(" The session is {} on {computer}.", session.0),
        None => String::new(),
    };
    match errand.state {
        ErrandState::Asking => format!(
            "The person is being asked whether to allow this, and has not answered yet. Nothing has been passed \
             on. {again}"
        ),
        ErrandState::Reaching => format!("{computer} is being reached. {again}"),
        ErrandState::Working | ErrandState::Unknown => {
            format!("It is being worked on, on {computer}. It says: {says}{session} {again}")
        }
        ErrandState::NeedsYou => format!(
            "The agent there is waiting for the person to allow something: {says} They can answer it in Icebow, \
             where {computer}'s sessions are listed.{session} {again}"
        ),
        ErrandState::Refused | ErrandState::Failed => says.clone(),
        ErrandState::Done => {
            let said = errand.answer.as_deref().unwrap_or(says).trim();
            let mut all = format!("It is done, on {computer}.{session} Its agent said:\n\n{said}");
            if !errand.files.is_empty() {
                all.push_str("\n\nThe files it handed over are now on this computer:");
                for file in &errand.files {
                    all.push_str(&format!("\n- {file}"));
                }
            }
            all
        }
    }
}

pub(super) fn told_job(job: &RemoteJob) -> String {
    let RemoteJob { id, computer, says, .. } = job;
    let again = format!("Call {REMOTE_JOB} with job \"{id}\" to keep waiting, or with action \"stop\" to cancel it.");
    match job.state {
        ErrandState::Asking => format!(
            "The person is being asked whether to allow this command on {computer}, and has not answered yet. {again}"
        ),
        ErrandState::Reaching => format!("{computer} is being reached. {again}"),
        ErrandState::Working | ErrandState::NeedsYou | ErrandState::Unknown => {
            let mut out = format!("Running on {computer}: {says} {again}");
            if !job.tail.trim().is_empty() {
                out.push_str(&format!("\n\nLatest output:\n```\n{}\n```", job.tail.trim_end()));
            }
            out
        }
        ErrandState::Refused => says.clone(),
        ErrandState::Done | ErrandState::Failed => {
            let mut out = says.clone();
            if !job.tail.trim().is_empty() {
                let heading = if job.cut { "Output (tail):" } else { "Output:" };
                out.push_str(&format!("\n\n{heading}\n```\n{}\n```", job.tail.trim_end()));
            }
            if !job.files.is_empty() {
                out.push_str("\n\nFiles brought back to this computer:");
                for file in &job.files {
                    out.push_str(&format!("\n- {file}"));
                }
            }
            out
        }
    }
}

fn standing(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "working",
        SessionState::Waiting => "waiting for the person",
        SessionState::Done => "done",
        SessionState::Stopped => "stopped",
    }
}

fn described_agent_line(agent: &DescribedAgent, active_sessions: usize) -> String {
    let mut parts = Vec::new();
    if !agent.id.is_empty() && !agent.id.eq_ignore_ascii_case(&agent.name) {
        parts.push(agent.id.clone());
    }
    if agent.usual {
        parts.push("usual".to_owned());
    }
    match agent.team_access {
        AgentTeamAccess::Allowed => {}
        AgentTeamAccess::Ask => parts.push("asks first".to_owned()),
        AgentTeamAccess::ManualOnly => parts.push("manual only".to_owned()),
    }
    if agent.signed_in == Some(false) {
        parts.push("signed out".to_owned());
    } else if !agent.default_model.is_empty() {
        parts.push(format!("default: {}", agent.default_model));
    }
    if let Some(quota) = &agent.quota {
        if quota.is_spent() {
            parts.push("quota spent".to_owned());
        } else if let Some(win) = quota.glance_window((!agent.default_model.is_empty()).then_some(&agent.default_model))
        {
            let label = if win.label.is_empty() { "quota" } else { win.label.as_str() };
            parts.push(format!("{label}: {}%", win.remaining_pct));
        }
    }
    if active_sessions > 0 {
        parts.push(format!("{active_sessions} active"));
    }
    if parts.is_empty() { agent.name.clone() } else { format!("{} ({})", agent.name, parts.join(", ")) }
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

pub(crate) fn format_elapsed(now_ms: u64, since_ms: u64) -> Option<String> {
    if since_ms == 0 || now_ms < since_ms {
        return None;
    }
    let secs = (now_ms - since_ms) / 1000;
    if secs < 60 {
        Some(format!("{secs}s"))
    } else if secs < 3600 {
        Some(format!("{}m", secs / 60))
    } else if secs < 86_400 {
        Some(format!("{}h", secs / 3600))
    } else {
        Some(format!("{}d", secs / 86_400))
    }
}

fn is_active_session(session: &SessionSummary) -> bool {
    matches!(session.state, SessionState::Running | SessionState::Waiting)
}

fn format_mb(mb: u64) -> String {
    if mb >= 10_240 {
        format!("{} GB", (mb + 512) / 1024)
    } else if mb >= 1024 {
        format!("{:.1} GB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MB")
    }
}

fn format_pair_mb(free_mb: u64, total_mb: u64) -> String {
    if total_mb >= 10_240 {
        let total_gb = (total_mb + 512) / 1024;
        if free_mb >= 10_240 {
            format!("{}/{total_gb} GB", (free_mb + 512) / 1024)
        } else if free_mb >= 1024 {
            format!("{:.1}/{total_gb} GB", free_mb as f64 / 1024.0)
        } else {
            format!("{free_mb} MB/{total_gb} GB")
        }
    } else if total_mb >= 1024 {
        format!("{}/{:.1} GB", format_mb(free_mb), total_mb as f64 / 1024.0)
    } else if total_mb > 0 {
        format!("{free_mb}/{total_mb} MB")
    } else {
        format_mb(free_mb)
    }
}

fn resources_line(machine: &MachineInfo, res: &MachineResources) -> Option<String> {
    let mut parts = Vec::new();

    match (res.cpu_used_pct, res.load_avg_1m_x100) {
        (Some(pct), Some(load_x100)) => {
            let load = load_x100 as f64 / 100.0;
            if machine.cores > 0 {
                parts.push(format!("CPU {pct}% (load {load:.1}/{})", machine.cores));
            } else {
                parts.push(format!("CPU {pct}% (load {load:.1})"));
            }
        }
        (Some(pct), None) => parts.push(format!("CPU {pct}%")),
        (None, Some(load_x100)) => {
            let load = load_x100 as f64 / 100.0;
            if machine.cores > 0 {
                parts.push(format!("Load {load:.1}/{}", machine.cores));
            } else {
                parts.push(format!("Load {load:.1}"));
            }
        }
        (None, None) => {}
    }

    let pressure_tag = match res.memory_pressure {
        Some(MemoryPressure::Warn) => Some("warn"),
        Some(MemoryPressure::Critical) => Some("critical"),
        _ => None,
    };
    if let Some(avail_mb) = res.memory_avail_mb {
        let mem = format_pair_mb(avail_mb, machine.memory_mb);
        match pressure_tag {
            Some(tag) => parts.push(format!("RAM {mem} free ({tag})")),
            None => parts.push(format!("RAM {mem} free")),
        }
    } else if let Some(tag) = pressure_tag {
        parts.push(format!("RAM pressure: {tag}"));
    }

    if let Some(disk_mb) = res.disk_avail_mb {
        parts.push(format!("Disk {} free", format_mb(disk_mb)));
    }

    let multi_gpu = res.gpus.len() > 1;
    for (idx, gpu) in res.gpus.iter().enumerate() {
        let mut gparts = Vec::new();
        if let Some(util) = gpu.util_pct {
            gparts.push(format!("{util}% util"));
        }
        if let Some(free_mb) = gpu.vram_free_mb {
            let total_mb = gpu.vram_total_mb.unwrap_or(0);
            gparts.push(format!("{} VRAM free", format_pair_mb(free_mb, total_mb)));
        }
        if !gparts.is_empty() {
            let label = if multi_gpu { format!("GPU {idx}") } else { "GPU".to_owned() };
            parts.push(format!("{label}: {}", gparts.join(", ")));
        }
    }

    match (res.on_battery, res.battery_pct) {
        (Some(true), Some(pct)) => parts.push(format!("Battery {pct}%")),
        (Some(true), None) => parts.push("Battery".to_owned()),
        (Some(false), Some(pct)) => parts.push(format!("AC ({pct}%)")),
        _ => {}
    }

    if parts.is_empty() {
        return None;
    }

    let assessment = routing::assess_resource_pressure(machine, Some(res), !res.gpus.is_empty());
    let mut line = parts.join(" \u{b7} ");
    if assessment.pressure >= routing::ResourcePressure::Constrained {
        line.push_str(&format!(" [{}]", assessment.pressure.label()));
    }
    Some(line)
}

fn load_badge(active_sessions: usize, active_jobs: usize) -> String {
    let mut parts = Vec::new();
    if active_sessions > 0 {
        let word = if active_sessions == 1 { "session" } else { "sessions" };
        parts.push(format!("{active_sessions} {word}"));
    }
    if active_jobs > 0 {
        let word = if active_jobs == 1 { "job" } else { "jobs" };
        parts.push(format!("{active_jobs} {word}"));
    }
    if parts.is_empty() { "[idle]".to_owned() } else { format!("[busy: {}]", parts.join(", ")) }
}

fn described_config_line(config: &DescribedConfig) -> String {
    let mut parts = Vec::new();
    if config.auto_allow {
        let models = match AgentModelChoice::of_flags(config.errand_defaults_only, config.errand_pick) {
            AgentModelChoice::Any => "",
            AgentModelChoice::DefaultsOnly => " (defaults only)",
            AgentModelChoice::PersonPicks => " (the person picks each new session's model)",
        };
        parts.push(format!("auto-allow{models}"));
    } else {
        parts.push("asks before starting".to_owned());
    }
    let awake = if config.awake_now { " (awake)" } else { "" };
    parts.push(format!("keep-awake: {}{awake}", config.keep_awake.as_str()));
    if config.allow_tunnels {
        parts.push("tunnels".to_owned());
    }
    if config.guardian {
        parts.push("guardian".to_owned());
    }
    if config.auto_failover {
        parts.push("auto-failover".to_owned());
    }
    parts.join(", ")
}

fn session_pr_ci(ci: Option<&Ci>, links: &[GitHubLink]) -> Option<String> {
    if let Some(ci) = ci {
        let pr_prefix = ci.pr.as_ref().map(|p| format!("PR #{} ", p.number)).unwrap_or_default();
        match ci.state {
            CiState::Failed => {
                let failed = ci.failed.join(", ").split_whitespace().collect::<Vec<_>>().join(" ");
                return Some(if failed.is_empty() {
                    format!("{pr_prefix}CI failed")
                } else {
                    format!("{pr_prefix}CI failed: {failed}")
                });
            }
            CiState::Passed => return Some(format!("{pr_prefix}CI passed")),
            CiState::Merged => return Some(format!("{pr_prefix}merged")),
            CiState::Running => return Some(format!("{pr_prefix}CI running")),
            CiState::Offered | CiState::PrOffered | CiState::PrOpening | CiState::Unknown => {}
        }
    }
    let link = links.iter().find(|link| link.kind == GitHubKind::PullRequest)?;
    let state = link.state.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(if state.is_empty() { format!("PR #{}", link.number) } else { format!("PR #{} {state}", link.number) })
}

fn session_line(session: &SessionSummary, now_ms: u64, active: bool) -> String {
    let title = session.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let says = session.says.split_whitespace().collect::<Vec<_>>().join(" ");
    let retrying = !active && session.recovery.as_ref().is_some_and(|rec| !rec.given_up && rec.waits());
    let mut meta = vec![if retrying { "retrying" } else { standing(session.state) }.to_owned()];
    if let Some(paused) = &session.paused {
        let why = paused.why.split_whitespace().collect::<Vec<_>>().join(" ");
        if why.is_empty() {
            meta.push("paused".to_owned());
        } else {
            meta.push(format!("paused: {why}"));
        }
    }
    if !session.agent.is_empty() {
        meta.push(session.agent.clone());
    }
    if !session.projects.is_empty() {
        meta.push(format!("in {}", session.projects.join(", ")));
    }
    if let Some(branch) = session.worktree_branch.as_deref().map(str::trim).filter(|b| !b.is_empty()) {
        meta.push(format!("branch {branch}"));
    }
    if let Some(changes) = &session.changes
        && changes.files > 0
    {
        meta.push(format!("{} file{}", changes.files, if changes.files == 1 { "" } else { "s" }));
    }
    if let Some(pr_ci) = session_pr_ci(session.ci.as_ref(), &session.links) {
        meta.push(pr_ci);
    }
    if active && let Some(elapsed) = format_elapsed(now_ms, session.since_ms) {
        meta.push(elapsed);
    }
    let prefix = if active { "session " } else { "" };
    if says.is_empty() {
        format!("  - {prefix}{} \u{201c}{title}\u{201d} ({})", session.id.0, meta.join(", "))
    } else {
        format!("  - {prefix}{} \u{201c}{title}\u{201d} ({}): {says}", session.id.0, meta.join(", "))
    }
}

fn job_line(job: &JobSummary, now_ms: u64) -> String {
    let mut meta = vec!["running".to_owned()];
    if let Some(folder) = job.folder.as_deref().map(str::trim).filter(|f| !f.is_empty()) {
        meta.push(format!("in {folder}"));
    }
    if let Some(elapsed) = format_elapsed(now_ms, job.started_ms) {
        meta.push(elapsed);
    }
    let cmd = job.command.split_whitespace().collect::<Vec<_>>().join(" ");
    if cmd.is_empty() {
        format!("  - job {} ({})", job.id.0, meta.join(", "))
    } else {
        format!("  - job {} ({}): {cmd}", job.id.0, meta.join(", "))
    }
}

#[cfg(test)]
#[cfg(test)]
pub(super) fn listed(computers: &[Described]) -> String {
    listed_with_options(computers, now_ms(), false, false)
}

fn rex_host_summary(host: &RexHostStatus) -> String {
    let mut parts = Vec::new();
    match host.state {
        RexHostState::Connected => {
            parts.push("connected".to_owned());
            let sessions = match host.session_count {
                0 => "no sessions".to_owned(),
                1 => "1 session".to_owned(),
                n => format!("{n} sessions"),
            };
            parts.push(sessions);
            if host.blocked_count > 0 {
                parts.push(format!("{} blocked", host.blocked_count));
            }
            if let Some(label) = host.client_label.as_deref().filter(|s| !s.is_empty()) {
                parts.push(format!("rex -C {label}"));
            }
        }
        RexHostState::Connecting => parts.push("connecting".to_owned()),
        RexHostState::Disconnected => parts.push("disconnected".to_owned()),
        RexHostState::Error => parts.push("error".to_owned()),
    }
    format!("{} ({})", host.label, parts.join(", "))
}

pub(super) fn listed_with_options(
    computers: &[Described],
    now_ms: u64,
    filtered_single: bool,
    running_only: bool,
) -> String {
    let mut all = Vec::new();
    for computer in computers {
        let who = if computer.here { format!("{} (this computer)", computer.name) } else { computer.name.clone() };
        let Some(why) = &computer.unreached else {
            let active_sessions: Vec<&SessionSummary> =
                computer.sessions.iter().filter(|session| is_active_session(session)).collect();
            let recent_sessions: Vec<&SessionSummary> =
                computer.sessions.iter().filter(|session| !is_active_session(session)).collect();
            let badge = load_badge(active_sessions.len(), computer.jobs.len());
            let spec = computer.machine.summary(&computer.system);
            let mut told = vec![format!("{who} {badge}, {spec}")];
            if !computer.machine.capabilities.is_empty() {
                told.push(format!("  Capabilities: {}", computer.machine.capabilities.join(", ")));
            }
            if let Some(resources) = computer.resources.as_ref()
                && let Some(line) = resources_line(&computer.machine, resources)
            {
                told.push(format!("  Resources: {line}"));
            }
            if !computer.machine.note.trim().is_empty() {
                told.push(format!("  Note: {}", computer.machine.note.trim()));
            }
            if let Some(config) = &computer.config {
                told.push(format!("  Config: {}", described_config_line(config)));
                if !config.plugins.is_empty() {
                    told.push(format!("  Plugins: {}", config.plugins.join(", ")));
                }
            }
            if !running_only {
                let agent_load = routing::active_load_from_sessions(&computer.sessions);
                if !computer.agent_details.is_empty() {
                    let agents: Vec<String> = computer
                        .agent_details
                        .iter()
                        .map(|agent| {
                            let active = routing::agent_active_load(&agent.id, &agent.name, &agent_load);
                            described_agent_line(agent, active)
                        })
                        .collect();
                    told.push(format!("  Agents: {}", agents.join(", ")));
                    if let Some((host_auto, hint)) = routing::computer_auto_route_hint(computer) {
                        let label = if host_auto { "Auto route" } else { "Auto route (with agent: \"auto\")" };
                        told.push(format!("  {label}: {hint}"));
                    }
                } else {
                    let agents: Vec<String> = computer
                        .agents
                        .iter()
                        .map(|agent| {
                            if computer.usual.as_ref() == Some(agent) {
                                format!("{agent} (its usual)")
                            } else {
                                agent.clone()
                            }
                        })
                        .collect();
                    told.push(match agents.as_slice() {
                        [] => "  Agents: none installed".to_owned(),
                        agents => format!("  Agents: {}", agents.join(", ")),
                    });
                }
                if computer.runs_jobs {
                    told.push(format!("  Remote commands: supported ({RUN_ON_COMPUTER})"));
                }
            }
            if !computer.rex_hosts.is_empty() {
                let rex_list: Vec<String> = computer.rex_hosts.iter().map(rex_host_summary).collect();
                if computer.here {
                    told.push(format!(
                        "  Rex servers: {} ({LIST_REX}, {START_REX}, {MESSAGE_REX}, {READ_REX})",
                        rex_list.join(", ")
                    ));
                } else {
                    told.push(format!("  Rex servers: {}", rex_list.join(", ")));
                }
            }
            if !active_sessions.is_empty() || !computer.jobs.is_empty() {
                told.push("  Running now:".to_owned());
                told.extend(active_sessions.iter().map(|session| session_line(session, now_ms, true)));
                told.extend(computer.jobs.iter().map(|job| job_line(job, now_ms)));
            } else if running_only {
                told.push("  Running now: none".to_owned());
            }
            let claims: Vec<String> = computer
                .sessions
                .iter()
                .flat_map(|session| {
                    session.claims.iter().map(|claim| format!("  - {}, by {}: {}", claim.what, session.id.0, claim.why))
                })
                .collect();
            if !claims.is_empty() {
                told.push(format!("  Claimed, for one session at a time ({CLAIM} waits for them):"));
                told.extend(claims);
            }
            if !running_only {
                if computer.projects.is_empty() {
                    told.push("  Projects: none".to_owned());
                } else {
                    told.push("  Projects:".to_owned());
                    told.extend(
                        computer.projects.iter().map(|project| format!("  - {}: {}", project.name, project.path)),
                    );
                }
                if !recent_sessions.is_empty() {
                    told.push("  Recent sessions:".to_owned());
                    told.extend(recent_sessions.iter().map(|session| session_line(session, now_ms, false)));
                }
            }
            all.push(told.join("\n"));
            continue;
        };
        let has_cached = !computer.machine.is_empty() || !computer.system.trim().is_empty();
        if has_cached {
            let seen = format_elapsed(now_ms, computer.last_seen_ms)
                .map_or_else(|| "offline".to_owned(), |ago| format!("offline, last seen {ago} ago"));
            let spec = computer.machine.summary(&computer.system);
            let mut told = vec![format!("{who} [{seen}], {spec}")];
            if !computer.machine.capabilities.is_empty() {
                told.push(format!("  Capabilities: {}", computer.machine.capabilities.join(", ")));
            }
            if !computer.machine.note.trim().is_empty() {
                told.push(format!("  Note: {}", computer.machine.note.trim()));
            }
            told.push(format!("  Status: {why}"));
            all.push(told.join("\n"));
        } else {
            all.push(format!("{who}: not reached. {why}"));
        }
    }
    let routing_summary = if filtered_single {
        String::new()
    } else {
        routing::fleet_routing_summary(computers).map(|s| format!("\n\n{s}")).unwrap_or_default()
    };
    let more = if filtered_single || computers.iter().any(|computer| !computer.here) {
        String::new()
    } else {
        "\n\nNo other computer is paired with this one. The person pairs one in Icebow's Settings, under Devices."
            .to_owned()
    };
    format!(
        "{}{routing_summary}{more}\n\nInspect full model lists and options with {LIST_AGENTS}, start work with \
         {START}, run a command with {RUN_ON_COMPUTER}, or say something to a session with {MESSAGE}.",
        all.join("\n\n")
    )
}
