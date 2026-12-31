//! Native desktop tray icon (macOS menu bar / Windows system tray) reflecting Icebow's
//! Held Moment mark, active/waiting sessions, agent quota glance, and Keep awake mode.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

use crate::i18n::tr_string;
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
pub(crate) struct TrayLabels {
    pub quota: String,
    pub keep_awake_title: String,
    pub keep_awake_off: String,
    pub keep_awake_while_busy: String,
    pub keep_awake_always: String,
    pub keep_display_awake: String,
    pub open_icebow: String,
    pub new_session: String,
    pub settings: String,
    pub quit_icebow: String,
}

impl TrayLabels {
    pub(crate) fn current(keep_awake: KeepAwake, keep_display_awake: bool) -> Self {
        let keep_awake_off = crate::i18n::tr_string("settings.general.keep_awake.off");
        let keep_awake_while_busy = crate::i18n::tr_string("settings.general.keep_awake.while_busy");
        let keep_awake_always = crate::i18n::tr_string("settings.general.keep_awake.always");
        let active_mode = match keep_awake {
            KeepAwake::Off => &keep_awake_off,
            KeepAwake::WhileBusy => &keep_awake_while_busy,
            KeepAwake::Always => &keep_awake_always,
        };
        let keep_awake_title = if keep_awake != KeepAwake::Off && keep_display_awake {
            crate::i18n::tr_args_string("tray.keep_awake_with_display", &[("mode", active_mode)])
        } else {
            crate::i18n::tr_args_string("tray.keep_awake", &[("mode", active_mode)])
        };
        Self {
            quota: crate::i18n::tr_string("widgets.quota.title"),
            keep_awake_title,
            keep_awake_off,
            keep_awake_while_busy,
            keep_awake_always,
            keep_display_awake: crate::i18n::tr_string("settings.general.keep_display_awake.title"),
            open_icebow: crate::i18n::tr_string("tray.open_icebow"),
            new_session: crate::i18n::tr_string("tray.new_session"),
            settings: crate::i18n::tr_string("tray.settings"),
            quit_icebow: crate::i18n::tr_string("tray.quit_icebow"),
        }
    }

    #[cfg(any(target_os = "macos", windows))]
    pub(crate) fn keep_awake_mode(&self, mode: KeepAwake) -> &str {
        match mode {
            KeepAwake::Off => &self.keep_awake_off,
            KeepAwake::WhileBusy => &self.keep_awake_while_busy,
            KeepAwake::Always => &self.keep_awake_always,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrayState {
    pub visible: bool,
    pub tone: TrayTone,
    pub header: String,
    pub sessions: Vec<TraySession>,
    pub quotas: Vec<TrayQuota>,
    pub keep_awake: KeepAwake,
    pub keep_display_awake: bool,
    pub has_own_host: bool,
    pub locale: String,
    pub labels: TrayLabels,
}

/// Whether a tray update is a no-op because the OS icon is already installed and matches `next`.
/// Returns `false` when `!added` (e.g. after Windows Explorer restarts and fires `TaskbarCreated`)
/// so the icon is always re-registered even if the state itself is unchanged.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(super) fn should_skip_tray_update(added: bool, current: Option<&TrayState>, next: &TrayState) -> bool {
    added && current == Some(next)
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(not(any(target_os = "macos", windows)), allow(dead_code))]
pub(crate) enum TrayAction {
    OpenApp,
    OpenSession { host_home: PathBuf, id: SessionId },
    NewSession,
    OpenSettings { section: Option<&'static str> },
    SetKeepAwake(KeepAwake),
    SetKeepDisplayAwake(bool),
    Quit,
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

fn needs_attention(session: &SessionSummary) -> Option<String> {
    if session.state == SessionState::Waiting || session.request.is_some() {
        return Some(crate::i18n::tr_string("tray.status.needs_approval"));
    }
    if session.state == SessionState::Stopped && session.gave_up() {
        return Some(crate::i18n::tr_string("tray.status.stopped"));
    }
    if session.stall_warning.is_some() {
        return Some(crate::i18n::tr_string("sessions.status.quiet"));
    }
    if let Some(ci) = &session.ci {
        match ci.state {
            CiState::Offered => return Some(crate::i18n::tr_string("tray.status.watch_ci")),
            CiState::PrOffered => return Some(crate::i18n::tr_string("tray.status.pr_ready")),
            CiState::Failed => return Some(crate::i18n::tr_string("tray.status.checks_failed")),
            _ => {}
        }
    }
    if session
        .pr_watch
        .as_ref()
        .and_then(|w| w.pending_offer.as_ref())
        .is_some_and(|offer| !matches!(offer, icebow_proto::PrOffer::Unknown))
    {
        return Some(crate::i18n::tr_string("tray.status.pr_needs_you"));
    }
    None
}

fn is_running(session: &SessionSummary) -> bool {
    session.state == SessionState::Running
        || (session.state == SessionState::Stopped && (session.retrying() || timeline::on_its_way(session)))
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
            if left == tr_string("app.time.now") { "0%".to_owned() } else { format!("0% \u{00b7} {left}") }
        } else {
            "0%".to_owned()
        }
    } else if let Some(window) = quota.summary_window() {
        if window.resets_at_ms > 0 {
            let left = timeline::resets_in(now_ms, window.resets_at_ms);
            if left == tr_string("app.time.now") {
                format!("{}%", window.remaining_pct)
            } else {
                format!("{}% \u{00b7} {left}", window.remaining_pct)
            }
        } else {
            format!("{}%", window.remaining_pct)
        }
    } else if let Some(credits) = &quota.credits {
        if credits.unlimited {
            tr_string("app.presence.unlimited")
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
    let keep_display_awake = settings.is_some_and(|s| s.keep_display_awake);
    let agents = settings.map(|s| s.agents.as_slice()).unwrap_or(&[]);
    compute_state_with_agents(
        visible,
        host_name,
        connected,
        has_own_host,
        keep_awake,
        keep_display_awake,
        agents,
        sessions,
        now_ms,
        max_sessions,
    )
}

pub(crate) fn is_relevant(session: &SessionSummary) -> bool {
    !session.archived && !session.settled && (needs_attention(session).is_some() || is_running(session))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_state_with_agents(
    visible: bool,
    host_name: &str,
    connected: bool,
    has_own_host: bool,
    keep_awake: KeepAwake,
    keep_display_awake: bool,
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
        let (detail, attention) = if let Some(detail) = needs_attention(session) {
            (detail, true)
        } else if is_running(session) {
            (crate::i18n::tr_string("settings.host_status.running"), false)
        } else {
            continue;
        };
        let clean = session.clean_title();
        let title = if clean.is_empty() {
            crate::i18n::tr_string("tray.untitled_session")
        } else {
            shorten(clean, MAX_TITLE_CHARS)
        };
        let item = TraySession { host_home: host_home.clone(), id: session.id.clone(), title, detail, attention };
        if attention {
            attention_items.push((session.updated_ms, item));
        } else {
            running_items.push((session.updated_ms, item));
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
        (false, _, _) => crate::i18n::tr_string("settings.host_status.reconnecting"),
        (true, 0, 0) => crate::i18n::tr_string("tray.status.ready"),
        (true, w, 0) => crate::i18n::tr_args_string("sessions.status.waiting_count", &[("count", &w)]),
        (true, 0, r) => crate::i18n::tr_args_string("tray.status.running_count", &[("count", &r)]),
        (true, w, r) => {
            crate::i18n::tr_args_string("tray.status.waiting_and_running", &[("waiting", &w), ("running", &r)])
        }
    };
    let header = format!("{name} \u{00b7} {status}");

    let menu_sessions: Vec<TraySession> =
        attention_items.into_iter().chain(running_items).take(max_sessions).map(|(_, item)| item).collect();

    let quotas = agents.iter().filter_map(|agent| quota_summary(agent, now_ms)).collect();

    TrayState {
        visible,
        tone,
        header,
        sessions: menu_sessions,
        quotas,
        keep_awake,
        keep_display_awake,
        has_own_host,
        locale: crate::i18n::active_locale_tag(),
        labels: TrayLabels::current(keep_awake, keep_display_awake),
    }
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
                git_work: None,
                schedule: None,
                project_paths: Vec::new(),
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
                moving: None,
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
            keep_display_awake: true,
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
        assert!(state.keep_display_awake);
        assert_eq!(state.labels.keep_awake_title, "Keep awake: Always \u{00b7} Display");
        assert_eq!(state.labels.keep_display_awake, "Keep display awake");
        assert_eq!(TrayLabels::current(KeepAwake::Off, true).keep_awake_title, "Keep awake: Off");
        assert_eq!(TrayLabels::current(KeepAwake::WhileBusy, false).keep_awake_title, "Keep awake: While busy");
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

    #[test]
    fn tray_update_does_not_skip_when_icon_not_yet_added_after_taskbar_recreation() {
        let state = compute_state(true, "Studio", true, true, None, &[], 0.0);
        assert!(should_skip_tray_update(true, Some(&state), &state), "installed identical state skips NIM_MODIFY");
        assert!(
            !should_skip_tray_update(false, Some(&state), &state),
            "after Explorer restarts (TaskbarCreated resets added=false), identical state must still re-add icon"
        );
        let offline = compute_state(true, "Studio", false, true, None, &[], 0.0);
        assert!(!should_skip_tray_update(true, Some(&state), &offline), "changed state must update icon");
    }
}
