//! Native desktop tray icon (macOS menu bar / Windows system tray) reflecting Icebow's
//! Held Moment mark, active/waiting sessions, agent quota glance, and Keep awake mode.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use std::path::PathBuf;
#[cfg(any(target_os = "macos", windows))]
use std::sync::{Mutex, OnceLock, PoisonError};

use icebow_proto::{AgentOffer, CiState, HostSettings, KeepAwake, SessionId, SessionState, SessionSummary};
use tokio::sync::mpsc::UnboundedReceiver;
#[cfg(any(target_os = "macos", windows))]
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

use crate::timeline;

pub(super) const MAX_MENU_SESSIONS: usize = 4;
const MAX_TITLE_CHARS: usize = 34;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TrayTone {
    Offline,
    Idle,
    Running,
    Attention,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TraySession {
    pub host_home: PathBuf,
    pub id: SessionId,
    pub title: String,
    pub detail: String,
    pub attention: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrayQuota {
    pub name: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrayState {
    pub visible: bool,
    pub tone: TrayTone,
    pub header: String,
    pub sessions: Vec<TraySession>,
    pub quotas: Vec<TrayQuota>,
    pub keep_awake: KeepAwake,
    pub has_own_host: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(crate) enum TrayAction {
    OpenApp,
    OpenSession { host_home: PathBuf, id: SessionId },
    NewSession,
    OpenSettings { section: Option<&'static str> },
    SetKeepAwake(KeepAwake),
    Quit,
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn keep_awake_label(mode: KeepAwake) -> &'static str {
    match mode {
        KeepAwake::Off => "Off",
        KeepAwake::WhileBusy => "While busy",
        KeepAwake::Always => "Always",
    }
}

#[cfg(any(target_os = "macos", windows))]
struct Bus {
    send: UnboundedSender<TrayAction>,
    recv: Mutex<Option<UnboundedReceiver<TrayAction>>>,
}

#[cfg(any(target_os = "macos", windows))]
fn bus() -> &'static Bus {
    static BUS: OnceLock<Bus> = OnceLock::new();
    BUS.get_or_init(|| {
        let (send, recv) = unbounded_channel();
        Bus { send, recv: Mutex::new(Some(recv)) }
    })
}

#[cfg(any(target_os = "macos", windows))]
pub(crate) fn emit(action: TrayAction) {
    let _ = bus().send.send(action);
}

pub(crate) fn take_actions() -> Option<UnboundedReceiver<TrayAction>> {
    #[cfg(any(target_os = "macos", windows))]
    {
        bus().recv.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        None
    }
}

pub(crate) fn update(state: TrayState) {
    #[cfg(target_os = "macos")]
    macos::update(state);
    #[cfg(windows)]
    windows::update(state);
    #[cfg(not(any(target_os = "macos", windows)))]
    let _ = state;
}

pub(crate) fn activate_app() {
    #[cfg(target_os = "macos")]
    macos::activate_app();
}

pub(crate) fn quit_app() {
    #[cfg(target_os = "macos")]
    macos::quit_app();
    #[cfg(not(target_os = "macos"))]
    std::process::exit(0);
}

fn shorten(text: &str, max_chars: usize) -> String {
    let clean = text.trim();
    if clean.chars().count() <= max_chars {
        return clean.to_owned();
    }
    let kept: String = clean.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}\u{2026}", kept.trim_end())
}

fn needs_attention(session: &SessionSummary) -> Option<&'static str> {
    if session.state == SessionState::Waiting || session.request.is_some() {
        return Some("Needs approval");
    }
    if session.state == SessionState::Stopped && session.gave_up() {
        return Some("Stopped");
    }
    if session.stall_warning.is_some() {
        return Some("Quiet");
    }
    if let Some(ci) = &session.ci {
        match ci.state {
            CiState::Offered => return Some("Watch CI?"),
            CiState::PrOffered => return Some("PR ready"),
            CiState::Failed => return Some("Checks failed"),
            _ => {}
        }
    }
    if session
        .pr_watch
        .as_ref()
        .and_then(|w| w.pending_offer.as_ref())
        .is_some_and(|offer| !matches!(offer, icebow_proto::PrOffer::Unknown))
    {
        return Some("PR needs you");
    }
    None
}

fn is_running(session: &SessionSummary) -> bool {
    session.state == SessionState::Running
        || (session.state == SessionState::Stopped && session.retrying())
        || session.tasks.iter().any(timeline::live)
}

fn quota_summary(agent: &AgentOffer, now_ms: f64) -> Option<TrayQuota> {
    if !agent.found || agent.disabled || agent.signed_in == Some(false) {
        return None;
    }
    let quota = agent.quota.as_ref()?;
    let model = icebow_proto::OptionKind::Model.chosen_name(&agent.options);
    let model = (!model.is_empty()).then_some(model.as_str());
    let summary = if quota.is_spent_for(model) {
        if let Some(binding) = quota.binding_window_for(model).filter(|w| w.resets_at_ms > 0) {
            let left = timeline::resets_in(now_ms, binding.resets_at_ms);
            if left == "now" { "0%".to_owned() } else { format!("0% \u{00b7} {left}") }
        } else {
            "0%".to_owned()
        }
    } else if let Some(window) = quota.summary_window() {
        if window.resets_at_ms > 0 {
            let left = timeline::resets_in(now_ms, window.resets_at_ms);
            if left == "now" {
                format!("{}%", window.remaining_pct)
            } else {
                format!("{}% \u{00b7} {left}", window.remaining_pct)
            }
        } else {
            format!("{}%", window.remaining_pct)
        }
    } else if let Some(credits) = &quota.credits {
        if credits.unlimited {
            "Unlimited".to_owned()
        } else if !credits.balance.is_empty() {
            credits.balance.clone()
        } else {
            return None;
        }
    } else {
        return None;
    };
    Some(TrayQuota { name: agent.name.clone(), summary })
}

/// Pure projection from host state into a `TrayState` snapshot.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn compute_state(
    visible: bool,
    host_name: &str,
    connected: bool,
    has_own_host: bool,
    settings: Option<&HostSettings>,
    sessions: &[(PathBuf, SessionSummary)],
    now_ms: f64,
) -> TrayState {
    compute_state_with_limit(visible, host_name, connected, has_own_host, settings, sessions, now_ms, MAX_MENU_SESSIONS)
}

#[allow(clippy::too_many_arguments)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn compute_state_with_limit(
    visible: bool,
    host_name: &str,
    connected: bool,
    has_own_host: bool,
    settings: Option<&HostSettings>,
    sessions: &[(PathBuf, SessionSummary)],
    now_ms: f64,
    max_sessions: usize,
) -> TrayState {
    let keep_awake = settings.map(|s| s.keep_awake).unwrap_or_default();
    let agents = settings.map(|s| s.agents.as_slice()).unwrap_or(&[]);
    compute_state_with_agents(
        visible,
        host_name,
        connected,
        has_own_host,
        keep_awake,
        agents,
        sessions,
        now_ms,
        max_sessions,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_state_with_agents(
    visible: bool,
    host_name: &str,
    connected: bool,
    has_own_host: bool,
    keep_awake: KeepAwake,
    agents: &[AgentOffer],
    sessions: &[(PathBuf, SessionSummary)],
    now_ms: f64,
    max_sessions: usize,
) -> TrayState {
    let mut attention_items: Vec<(u64, TraySession)> = Vec::new();
    let mut running_items: Vec<(u64, TraySession)> = Vec::new();

    for (host_home, session) in sessions {
        if session.archived || session.settled {
            continue;
        }
        let title = if session.title.trim().is_empty() {
            "Untitled session".to_owned()
        } else {
            shorten(&session.title, MAX_TITLE_CHARS)
        };
        if let Some(detail) = needs_attention(session) {
            attention_items.push((
                session.updated_ms,
                TraySession {
                    host_home: host_home.clone(),
                    id: session.id.clone(),
                    title,
                    detail: detail.to_owned(),
                    attention: true,
                },
            ));
        } else if is_running(session) {
            running_items.push((
                session.updated_ms,
                TraySession {
                    host_home: host_home.clone(),
                    id: session.id.clone(),
                    title,
                    detail: "Running".to_owned(),
                    attention: false,
                },
            ));
        }
    }

    attention_items.sort_by_key(|item| std::cmp::Reverse(item.0));
    running_items.sort_by_key(|item| std::cmp::Reverse(item.0));

    let waiting_count = attention_items.len();
    let running_count = running_items.len();

    let tone = if !connected {
        TrayTone::Offline
    } else if waiting_count > 0 {
        TrayTone::Attention
    } else if running_count > 0 {
        TrayTone::Running
    } else {
        TrayTone::Idle
    };

    let name = if host_name.trim().is_empty() { "Icebow" } else { host_name.trim() };
    let status = match (connected, waiting_count, running_count) {
        (false, _, _) => "Reconnecting\u{2026}".to_owned(),
        (true, 0, 0) => "Ready".to_owned(),
        (true, w, 0) => format!("{w} waiting"),
        (true, 0, r) => format!("{r} running"),
        (true, w, r) => format!("{w} waiting, {r} running"),
    };
    let header = format!("{name} \u{00b7} {status}");

    let menu_sessions: Vec<TraySession> =
        attention_items.into_iter().chain(running_items).take(max_sessions).map(|(_, item)| item).collect();

    let quotas = agents.iter().filter_map(|agent| quota_summary(agent, now_ms)).collect();

    TrayState { visible, tone, header, sessions: menu_sessions, quotas, keep_awake, has_own_host }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{AgentQuota, QuotaWindow};

    use super::*;

    fn session(id: &str, title: &str, state: SessionState, updated_ms: u64) -> (PathBuf, SessionSummary) {
        (
            PathBuf::from("/tmp/host"),
            SessionSummary {
                pinned: false,
                context_usage: None,
                draft: None,
                recovery: None,
                stall_warning: None,
                prepare_failure: None,
                project_paths: Vec::new(),
                locked_project_paths: Vec::new(),
                id: SessionId(id.into()),
                title: title.into(),
                asked: None,
                projects: Vec::new(),
                state,
                says: String::new(),
                updated_ms,
                settled: false,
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
                turns: 0,
                archived: false,
                created_ms: 0,
                tasks: Vec::new(),
                ci: None,
                forks: false,
                worktree_branch: None,
                claims: Vec::new(),
                links: Vec::new(),
                plugin_links: Vec::new(),
                pr_watch: None,
                paused: None,
                from: None,
                role: None,
                team: None,
            },
        )
    }

    #[test]
    fn compute_state_prioritizes_attention_over_running_and_caps_menu_items() {
        let sessions = vec![
            session("w1", "Running oldest", SessionState::Running, 100),
            session("w2", "Waiting approval", SessionState::Waiting, 150),
            session("w3", "Running newest", SessionState::Running, 300),
            session("w4", "Running mid", SessionState::Running, 200),
            session("w5", "Running extra", SessionState::Running, 50),
            session("w6", "Already done", SessionState::Done, 400),
        ];
        let settings = HostSettings {
            keep_awake: KeepAwake::Always,
            agents: vec![AgentOffer {
                id: "claude".into(),
                name: "Claude Code".into(),
                found: true,
                signed_in: Some(true),
                quota: Some(AgentQuota {
                    windows: vec![QuotaWindow {
                        id: "5h".into(),
                        label: "5-hour".into(),
                        remaining_pct: 72,
                        window_mins: 300,
                        resets_at_ms: 10_000_000,
                        ..Default::default()
                    }],
                    ..AgentQuota::default()
                }),
                ..AgentOffer::default()
            }],
            ..HostSettings::default()
        };

        let state = compute_state(true, "Studio Mac", true, true, Some(&settings), &sessions, 2_000_000.0);
        assert_eq!(state.tone, TrayTone::Attention);
        assert_eq!(state.header, "Studio Mac \u{00b7} 1 waiting, 4 running");
        assert_eq!(state.sessions.len(), 4);
        assert_eq!(state.sessions[0].id.0, "w2");
        assert!(state.sessions[0].attention);
        assert_eq!(state.sessions[1].id.0, "w3");
        assert_eq!(state.keep_awake, KeepAwake::Always);
        assert_eq!(state.quotas.len(), 1);
        assert_eq!(state.quotas[0].name, "Claude Code");
        assert!(state.quotas[0].summary.starts_with("72%"), "{}", state.quotas[0].summary);
    }

    #[test]
    fn compute_state_marks_offline_and_idle_cleanly() {
        let offline = compute_state(true, "Studio", false, true, None, &[], 0.0);
        assert_eq!(offline.tone, TrayTone::Offline);
        assert_eq!(offline.header, "Studio \u{00b7} Reconnecting\u{2026}");

        let idle = compute_state(true, "Studio", true, true, None, &[], 0.0);
        assert_eq!(idle.tone, TrayTone::Idle);
        assert_eq!(idle.header, "Studio \u{00b7} Ready");
    }
}
