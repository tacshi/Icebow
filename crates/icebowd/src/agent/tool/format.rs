//! Formatting host answers (computers, agents, sessions, remote jobs, terminals, dev servers,
//! and errands) into concise text for MCP tool responses.

mod projects;
mod sessions;

use std::time::{SystemTime, UNIX_EPOCH};

use icebow_proto::{
    AgentModelChoice, AgentTeamAccess, Described, DescribedAgent, DescribedConfig, Errand, ErrandState, GpuUtilization,
    KeepAwake, MachineInfo, MachineResources, MemoryPressure, RemoteJob, RexHostState, RexHostStatus, SessionSummary,
    Shell,
};
use serde_json::Value;

use super::{REMOTE_JOB, WAIT};
use crate::agent::routing;

/// What stands between the folders of a path, on this computer or a paired one.
const SEPARATORS: [char; 2] = ['/', '\\'];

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

pub(crate) fn told_dev_server_started(answer: &Value) -> String {
    // It has not started: the person is still to allow it.
    if let Some(told) = answer["told"].as_str() {
        return told.to_owned();
    }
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

/// `text` on one line.
pub(super) fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// What icebowd said back in words, for a call that answers so.
pub(super) fn words(answer: Value) -> String {
    answer["told"].as_str().unwrap_or_default().to_owned()
}

#[cfg(test)]
pub(super) fn told(errand: &Errand) -> String {
    told_with_steer(errand, false)
}

pub(super) fn told_with_steer(errand: &Errand, interrupted_by_user: bool) -> String {
    let Errand { id, computer, says, .. } = errand;
    let again = format!("Call {WAIT} with errand \"{id}\" to go on waiting for it.");
    let steer_note = if interrupted_by_user {
        " Paused waiting because the person sent a new message; respond to them first."
    } else {
        ""
    };
    let session = match &errand.session {
        Some(session) => format!(" The session is {} on {computer}.", session.0),
        None => String::new(),
    };
    match errand.state {
        ErrandState::Asking => format!(
            "The person is being asked whether to allow this, and has not answered yet. Nothing has been passed \
             on.{steer_note} {again}"
        ),
        ErrandState::Reaching => format!("{computer} is being reached.{steer_note} {again}"),
        ErrandState::Working | ErrandState::Unknown => {
            format!("It is being worked on, on {computer}. It says: {says}{session}{steer_note} {again}")
        }
        ErrandState::NeedsYou => format!(
            "The agent there is waiting for the person to allow something: {says} They can answer it in Icebow, \
             where {computer}'s sessions are listed.{session}{steer_note} {again}"
        ),
        ErrandState::Refused | ErrandState::Failed => says.clone(),
        ErrandState::Done if errand.mode.is_detached() => {
            let what = if errand.mode.is_new_team() { "a new team in session" } else { "new session" };
            match &errand.session {
                Some(id) => format!(
                    "Started {what} {} on {computer}. It runs on its own and does not report back here; reference \
                     `{}` so the person can open it.",
                    id.0, id.0
                ),
                None => says.clone(),
            }
        }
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

#[cfg(test)]
pub(super) fn told_job(job: &RemoteJob) -> String {
    told_job_with_steer(job, false)
}

pub(super) fn told_job_with_steer(job: &RemoteJob, interrupted_by_user: bool) -> String {
    let RemoteJob { id, computer, says, .. } = job;
    let again = format!("Call {REMOTE_JOB} with job \"{id}\" to keep waiting, or with action \"stop\" to cancel it.");
    let steer_note = if interrupted_by_user {
        " Paused waiting because the person sent a new message; respond to them first."
    } else {
        ""
    };
    match job.state {
        ErrandState::Asking => format!(
            "The person is being asked whether to allow this command on {computer}, and has not answered yet.{steer_note} {again}"
        ),
        ErrandState::Reaching => format!("{computer} is being reached.{steer_note} {again}"),
        ErrandState::Working | ErrandState::NeedsYou | ErrandState::Unknown => {
            let mut out = format!("Running on {computer}: {says}{steer_note} {again}");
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

/// An agent with its standing. That only the person can start it is for the line it is on to say.
fn described_agent_line(agent: &DescribedAgent, active_sessions: usize) -> String {
    let name = if agent.name.is_empty() { &agent.id } else { &agent.name };
    let mut parts = Vec::new();
    if agent.usual {
        parts.push("usual".to_owned());
    }
    match agent.team_access {
        AgentTeamAccess::Allowed | AgentTeamAccess::ManualOnly => {}
        AgentTeamAccess::Ask => parts.push("asks first".to_owned()),
    }
    if agent.signed_in == Some(false) {
        parts.push("signed out".to_owned());
    } else if !agent.default_model.is_empty() {
        parts.push(agent.default_model.clone());
    }
    if let Some(quota) = &agent.quota {
        if quota.is_spent() {
            parts.push("quota spent".to_owned());
        } else if let Some(win) = quota.glance_window((!agent.default_model.is_empty()).then_some(&agent.default_model))
        {
            if win.label.is_empty() {
                parts.push(format!("{}% left", win.remaining_pct));
            } else {
                parts.push(format!("{} {}% left", win.label, win.remaining_pct));
            }
        }
    }
    if active_sessions > 0 {
        parts.push(format!("{active_sessions} active"));
    }
    if parts.is_empty() { name.to_owned() } else { format!("{name} ({})", parts.join(", ")) }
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
        parts.push(format!("{active_sessions} active"));
    }
    if active_jobs > 0 {
        let word = if active_jobs == 1 { "job" } else { "jobs" };
        parts.push(format!("{active_jobs} {word}"));
    }
    if parts.is_empty() { "[idle]".to_owned() } else { format!("[{}]", parts.join(", ")) }
}

/// What limits agents on a computer, or `None` when nothing does.
fn described_limits(config: &DescribedConfig) -> Option<String> {
    let mut parts = Vec::new();
    if !config.auto_allow {
        parts.push("asks first");
    } else {
        match AgentModelChoice::of_flags(config.errand_defaults_only, config.errand_pick) {
            AgentModelChoice::Any => {}
            AgentModelChoice::DefaultsOnly => parts.push("asks first for other than default models"),
            AgentModelChoice::PersonPicks => parts.push("person picks model"),
        }
    }
    match config.keep_awake {
        KeepAwake::Always => {}
        KeepAwake::WhileBusy => parts.push("may sleep when idle"),
        KeepAwake::Off => parts.push("may sleep"),
    }
    if !config.allow_tunnels {
        parts.push("no tunnels");
    }
    if !config.guardian {
        parts.push("no guardian");
    }
    if config.auto_failover {
        parts.push("paused sessions may switch agent");
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// A computer's system, hardware and capabilities, less the totals its live resources tell.
fn described_spec(computer: &Described) -> String {
    let mut machine = computer.machine.clone();
    if let Some(live) = &computer.resources {
        if live.memory_avail_mb.is_some() {
            machine.memory_mb = 0;
        }
        if live.load_avg_1m_x100.is_some() {
            machine.cores = 0;
        }
        let tells_total =
            |gpu: &GpuUtilization| gpu.vram_free_mb.is_some() && gpu.vram_total_mb.is_some_and(|mb| mb > 0);
        if live.gpus.len() == machine.gpus.len() && live.gpus.iter().all(tells_total) {
            machine.gpus.iter_mut().for_each(|gpu| gpu.vram_mb = 0);
        }
    }
    let spec = machine.summary(&computer.system);
    if machine.capabilities.is_empty() { spec } else { format!("{spec} \u{b7} {}", machine.capabilities.join(", ")) }
}

/// The agents another agent can start there, then those only the person can.
fn described_agents(computer: &Described) -> Vec<String> {
    if computer.agent_details.is_empty() {
        let agents: Vec<String> = computer
            .agents
            .iter()
            .map(
                |agent| if computer.usual.as_ref() == Some(agent) { format!("{agent} (usual)") } else { agent.clone() },
            )
            .collect();
        return vec![format!("  Agents: {}", if agents.is_empty() { "none".to_owned() } else { agents.join(", ") })];
    }
    let load = routing::active_load_from_sessions(&computer.sessions);
    let (manual, open): (Vec<&DescribedAgent>, Vec<&DescribedAgent>) =
        computer.agent_details.iter().partition(|agent| agent.team_access == AgentTeamAccess::ManualOnly);
    let mut told: Vec<String> = [("Agents", open), ("Manual only", manual)]
        .into_iter()
        .filter(|(_, agents)| !agents.is_empty())
        .map(|(label, agents)| {
            let agents: Vec<String> = agents
                .into_iter()
                .map(|agent| described_agent_line(agent, routing::agent_active_load(&agent.id, &agent.name, &load)))
                .collect();
            format!("  {label}: {}", agents.join(", "))
        })
        .collect();
    if let Some((host_auto, hint)) = routing::computer_auto_route_hint(computer) {
        let label = if host_auto { "Auto route" } else { "Auto route (agent: \"auto\")" };
        told.push(format!("  {label}: {hint}"));
    }
    told
}

fn normalize_project_needle(raw: &str) -> Option<&str> {
    let trimmed = raw.trim().trim_end_matches(SEPARATORS);
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(test)]
pub(super) fn listed(computers: &[Described]) -> String {
    listed_with_options(computers, now_ms(), false, false, None)
}

fn rex_host_summary(host: &RexHostStatus) -> String {
    let status = match host.state {
        RexHostState::Connected => {
            let sessions = match host.session_count {
                1 => "1 session".to_owned(),
                n => format!("{n} sessions"),
            };
            if host.blocked_count > 0 { format!("{sessions}, {} blocked", host.blocked_count) } else { sessions }
        }
        RexHostState::Connecting => "connecting".to_owned(),
        RexHostState::Disconnected => "disconnected".to_owned(),
        RexHostState::Error => "error".to_owned(),
    };
    format!("{} ({status})", host.label)
}

fn format_online_computer(
    computer: &Described,
    who: &str,
    now_ms: u64,
    running_only: bool,
    project_filter: Option<&str>,
) -> String {
    let total_active = computer.sessions.iter().filter(|session| sessions::is_active(session)).count();
    let (active_sessions, recent_sessions): (Vec<&SessionSummary>, Vec<&SessionSummary>) = computer
        .sessions
        .iter()
        .filter(|session| project_filter.is_none_or(|needle| sessions::is_of_project(session, needle)))
        .partition(|session| sessions::is_active(session));
    let badge = load_badge(total_active, computer.jobs.len());
    let mut told = if running_only {
        vec![format!("{who} {badge}")]
    } else {
        vec![format!("{who} {badge}, {}", described_spec(computer))]
    };
    if let Some(resources) = computer.resources.as_ref()
        && let Some(line) = resources_line(&computer.machine, resources)
    {
        told.push(format!("  Resources: {line}"));
    }
    if !running_only {
        if !computer.machine.note.trim().is_empty() {
            told.push(format!("  Note: {}", computer.machine.note.trim()));
        }
        if let Some(config) = &computer.config {
            told.extend(described_limits(config).map(|limits| format!("  Config: {limits}")));
            if !computer.here && !config.plugins.is_empty() {
                told.push(format!("  Plugins: {}", config.plugins.join(", ")));
            }
        }
        told.extend(described_agents(computer));
        if !computer.rex_hosts.is_empty() {
            let rex_list: Vec<String> = computer.rex_hosts.iter().map(rex_host_summary).collect();
            told.push(format!("  Rex: {}", rex_list.join(", ")));
        }
    }
    told.extend(sessions::running(&active_sessions, &computer.jobs, now_ms, project_filter));
    let claims: Vec<String> = computer
        .sessions
        .iter()
        .flat_map(|session| {
            session.claims.iter().map(|claim| {
                let why = claim.why.trim();
                if why.is_empty() {
                    format!("  - {} ({})", claim.what, session.id.0)
                } else {
                    format!("  - {} ({}): {why}", claim.what, session.id.0)
                }
            })
        })
        .collect();
    if !claims.is_empty() {
        told.push("  Claimed:".to_owned());
        told.extend(claims);
    }
    if !running_only {
        told.extend(projects::lines(&computer.projects));
        told.extend(sessions::recent(&recent_sessions, project_filter));
    }
    told.join("\n")
}

fn format_offline_computer(computer: &Described, who: &str, why: &str, now_ms: u64, running_only: bool) -> String {
    let seen = format_elapsed(now_ms, computer.last_seen_ms)
        .map_or_else(|| "offline".to_owned(), |ago| format!("offline, {ago} ago"));
    if running_only {
        return format!("{who} [{seen}]");
    }
    let has_cached = !computer.machine.is_empty() || !computer.system.trim().is_empty();
    if !has_cached {
        return if why.trim().is_empty() {
            format!("{who} [{seen}]")
        } else {
            format!("{who} [{seen}]: {}", why.trim())
        };
    }
    let mut told = vec![format!("{who} [{seen}], {}", described_spec(computer))];
    if !computer.machine.note.trim().is_empty() {
        told.push(format!("  Note: {}", computer.machine.note.trim()));
    }
    told.join("\n")
}

pub(super) fn listed_with_options(
    computers: &[Described],
    now_ms: u64,
    filtered_single: bool,
    running_only: bool,
    project_filter: Option<&str>,
) -> String {
    let project_filter = project_filter.and_then(normalize_project_needle);
    let all: Vec<String> = computers
        .iter()
        .map(|computer| {
            let who = if computer.here { format!("{} (here)", computer.name) } else { computer.name.clone() };
            match &computer.unreached {
                None => format_online_computer(computer, &who, now_ms, running_only, project_filter),
                Some(why) => format_offline_computer(computer, &who, why, now_ms, running_only),
            }
        })
        .collect();
    let routing_summary = if filtered_single || running_only {
        String::new()
    } else {
        routing::fleet_routing_summary(computers).map(|s| format!("\n\n{s}")).unwrap_or_default()
    };
    let more = if filtered_single || running_only || computers.iter().any(|computer| !computer.here) {
        String::new()
    } else {
        "\n\nNo paired computers.".to_owned()
    };
    format!("{}{routing_summary}{more}", all.join("\n\n"))
}
