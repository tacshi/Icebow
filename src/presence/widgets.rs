//! Writes a compact JSON quota snapshot into the shared iOS App Group container
//! (`group.dev.icebow.app/quota.json`) so Icebow's WidgetKit extension can display
//! remaining agent quotas and live offline reset countdowns.

#[cfg(target_os = "ios")]
mod ios;

use crate::i18n::tr_string;

#[cfg(test)]
use icebow_proto::HostSettings;
use icebow_proto::{AgentOffer, AgentQuota, OptionKind, QuotaWindow, SessionState, SessionSummary};
use serde::Serialize;

use crate::prefs::AppIcon;
use crate::timeline;

const MAX_WINDOWS_PER_AGENT: usize = 6;
const MAX_READY_PROVIDERS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct QuotaSnapshot {
    pub host_name: String,
    pub updated_ms: u64,
    pub connected: bool,
    pub app_icon: String,
    pub active_sessions: u32,
    pub waiting_sessions: u32,
    pub agents: Vec<WidgetAgent>,
    pub ready_providers: Vec<ReadyProvider>,
}

impl QuotaSnapshot {
    pub(crate) fn same_content(&self, other: &Self) -> bool {
        self.host_name == other.host_name
            && self.connected == other.connected
            && self.app_icon == other.app_icon
            && self.active_sessions == other.active_sessions
            && self.waiting_sessions == other.waiting_sessions
            && self.agents == other.agents
            && self.ready_providers == other.ready_providers
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct WidgetWindow {
    pub id: String,
    pub label: String,
    pub short_label: String,
    pub remaining_pct: u8,
    pub window_mins: u64,
    pub resets_at_ms: u64,
    pub pool: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct ReadyProvider {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub short_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct WidgetAgent {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub short_name: String,
    pub remaining_pct: Option<u8>,
    pub resets_at_ms: u64,
    pub spent: bool,
    pub unlimited: bool,
    pub balance: String,
    pub window_label: String,
    pub secondary_pct: Option<u8>,
    pub secondary_label: String,
    pub secondary_resets_at_ms: u64,
    pub reset_tickets: u32,
    pub windows: Vec<WidgetWindow>,
}

pub(crate) struct WidgetContext<'a> {
    pub connected: bool,
    pub app_icon: &'a str,
    pub sessions: &'a [SessionSummary],
}

fn short_name(name: &str) -> String {
    match name.trim() {
        "Claude Code" => "Claude".to_owned(),
        "GitHub Copilot" => "Copilot".to_owned(),
        "Gemini CLI" => "Gemini".to_owned(),
        "Grok Build" => "Grok".to_owned(),
        "Factory Droid" => "Droid".to_owned(),
        "Oh My Pi" => "OMP".to_owned(),
        other => other.to_owned(),
    }
}

fn provider_key(id: &str, name: &str) -> &'static str {
    let combined = format!("{} {}", id.to_lowercase(), name.to_lowercase());
    let has_word = |needle: &str| combined.split(|c: char| !c.is_alphanumeric()).any(|word| word == needle);
    if combined.contains("claude") {
        "claude"
    } else if combined.contains("codex") || combined.contains("openai") {
        "codex"
    } else if combined.contains("antigravity") || has_word("agy") {
        "antigravity"
    } else if combined.contains("opencode") {
        "opencode"
    } else if combined.contains("gemini") {
        "gemini"
    } else if combined.contains("grok") {
        "grok"
    } else if combined.contains("copilot") {
        "copilot"
    } else if combined.contains("oh-my-pi") || combined.contains("oh my pi") || has_word("omp") {
        "omp"
    } else if has_word("pi") {
        "pi"
    } else if combined.contains("droid") {
        "droid"
    } else if has_word("amp") {
        "amp"
    } else if combined.contains("trae") {
        "trae"
    } else {
        "agent"
    }
}

fn compact_duration(mins: u64) -> Option<String> {
    match mins {
        0 => None,
        300 => Some("5h".to_owned()),
        1_440 => Some("24h".to_owned()),
        10_080 => Some("7d".to_owned()),
        m if m % 1_440 == 0 => Some(format!("{}d", m / 1_440)),
        m if m % 60 == 0 => Some(format!("{}h", m / 60)),
        m => Some(format!("{m}m")),
    }
}

fn short_window_label(window: &QuotaWindow) -> String {
    let label = window.label.trim();
    if label.eq_ignore_ascii_case("5-hour") || label.eq_ignore_ascii_case("5h") {
        return "5h".to_owned();
    }
    if label.eq_ignore_ascii_case("weekly") || label.eq_ignore_ascii_case("7-day") || label.eq_ignore_ascii_case("7d") {
        return "7d".to_owned();
    }
    if label.eq_ignore_ascii_case("daily") {
        return "24h".to_owned();
    }
    if let Some((prefix, rest)) = label.split_once('\u{00b7}') {
        let prefix = prefix.trim();
        let rest = rest.trim();
        let tail = if rest.eq_ignore_ascii_case("5-hour") {
            "5h".to_owned()
        } else if rest.eq_ignore_ascii_case("weekly") {
            "7d".to_owned()
        } else if rest.eq_ignore_ascii_case("daily") {
            "24h".to_owned()
        } else {
            compact_duration(window.window_mins).unwrap_or_else(|| rest.to_owned())
        };
        if !prefix.is_empty() {
            return format!("{prefix} {tail}");
        }
        return tail;
    }
    if let Some(stem) = label.strip_suffix(" weekly").or_else(|| label.strip_suffix(" Weekly")) {
        let stem = stem.trim();
        if !stem.is_empty() {
            return format!("{stem} 7d");
        }
    }
    if !label.is_empty() {
        return label.to_owned();
    }
    compact_duration(window.window_mins).unwrap_or_else(|| tr_string("app.presence.limit"))
}

fn ordered_windows(quota: &AgentQuota, primary: Option<&QuotaWindow>) -> Vec<WidgetWindow> {
    let primary_id = primary.map(|w| w.id.as_str());
    let primary_pool = primary.map(|w| w.pool.as_str()).unwrap_or_default();

    let mut ranked: Vec<(u8, u64, usize, &QuotaWindow)> = quota
        .windows
        .iter()
        .enumerate()
        .map(|(idx, window)| {
            let tier = if Some(window.id.as_str()) == primary_id {
                0
            } else if primary_pool.is_empty() || window.pool.eq_ignore_ascii_case(primary_pool) {
                1
            } else {
                2
            };
            let mins = if window.window_mins == 0 { u64::MAX } else { window.window_mins };
            (tier, mins, idx, window)
        })
        .collect();
    ranked.sort_by_key(|&(tier, mins, idx, _)| (tier, mins, idx));

    ranked
        .into_iter()
        .take(MAX_WINDOWS_PER_AGENT)
        .map(|(_, _, _, w)| WidgetWindow {
            id: w.id.clone(),
            label: w.label.clone(),
            short_label: short_window_label(w),
            remaining_pct: w.remaining_pct,
            window_mins: w.window_mins,
            resets_at_ms: w.resets_at_ms,
            pool: w.pool.clone(),
        })
        .collect()
}

fn is_available(agent: &AgentOffer) -> bool {
    agent.found && !agent.disabled && agent.signed_in != Some(false)
}

fn widget_agent(agent: &AgentOffer) -> Option<WidgetAgent> {
    if !is_available(agent) {
        return None;
    }
    let quota = agent.quota.as_ref()?;
    let model = OptionKind::Model.chosen_name(&agent.options);
    let model = (!model.is_empty()).then_some(model.as_str());
    // The limit closest to running out leads within the agent's active pool: a roomy 5-hour
    // window must not hide a nearly spent weekly one, and another pool (e.g. Claude/GPT on
    // Antigravity) must not mask the active Gemini pool.
    let primary = quota.binding_window_for(model);
    let secondary = primary.and_then(|p| {
        let rest = AgentQuota {
            windows: quota
                .windows
                .iter()
                .filter(|w| w.id != p.id && (p.pool.is_empty() || w.pool.eq_ignore_ascii_case(&p.pool)))
                .cloned()
                .collect(),
            ..AgentQuota::default()
        };
        rest.binding_window_for(model).cloned()
    });
    let secondary = secondary.as_ref();
    let (unlimited, balance) = match &quota.credits {
        Some(credits) => (credits.unlimited, credits.balance.clone()),
        None => (false, String::new()),
    };
    let spent = quota.is_spent_for(model);
    let remaining_pct = if spent { Some(0) } else { primary.map(|w| w.remaining_pct) };
    if remaining_pct.is_none() && !unlimited && balance.is_empty() {
        return None;
    }
    let windows = ordered_windows(quota, primary);
    let reset_tickets = quota.reset_tickets.as_ref().map_or(0, |t| t.available);
    Some(WidgetAgent {
        id: agent.id.clone(),
        provider: provider_key(&agent.id, &agent.name).to_owned(),
        name: agent.name.clone(),
        short_name: short_name(&agent.name),
        remaining_pct,
        resets_at_ms: primary.map_or(0, |w| w.resets_at_ms),
        spent,
        unlimited,
        balance,
        window_label: primary.map(|w| w.label.clone()).unwrap_or_default(),
        secondary_pct: secondary.map(|w| w.remaining_pct),
        secondary_label: secondary.map(|w| w.label.clone()).unwrap_or_default(),
        secondary_resets_at_ms: secondary.map_or(0, |w| w.resets_at_ms),
        reset_tickets,
        windows,
    })
}

fn session_counts(sessions: &[SessionSummary]) -> (u32, u32) {
    let mut active = 0_u32;
    let mut waiting = 0_u32;
    for session in sessions {
        if session.archived || session.settled {
            continue;
        }
        let shown = timeline::shown_state(session);
        let ci_failed = session.ci.as_ref().is_some_and(|ci| ci.state == icebow_proto::CiState::Failed);
        if shown == SessionState::Waiting || session.request.is_some() || session.stall_warning.is_some() || ci_failed {
            waiting = waiting.saturating_add(1);
        } else if shown == SessionState::Running {
            active = active.saturating_add(1);
        }
    }
    (active, waiting)
}

pub(crate) fn snapshot_from_agents(
    host_name: &str,
    offers: &[AgentOffer],
    context: WidgetContext<'_>,
    now_ms: u64,
) -> QuotaSnapshot {
    let name = if host_name.trim().is_empty() { "Icebow" } else { host_name.trim() };
    let mut agents = Vec::new();
    let mut ready_providers = Vec::new();
    for offer in offers {
        if let Some(agent) = widget_agent(offer) {
            agents.push(agent);
        } else if is_available(offer) && ready_providers.len() < MAX_READY_PROVIDERS {
            ready_providers.push(ReadyProvider {
                id: offer.id.clone(),
                provider: provider_key(&offer.id, &offer.name).to_owned(),
                name: offer.name.clone(),
                short_name: short_name(&offer.name),
            });
        }
    }
    let (active_sessions, waiting_sessions) = session_counts(context.sessions);
    let app_icon = if context.app_icon.trim().is_empty() { AppIcon::default().key() } else { context.app_icon.trim() };
    QuotaSnapshot {
        host_name: name.to_owned(),
        updated_ms: now_ms,
        connected: context.connected,
        app_icon: app_icon.to_owned(),
        active_sessions,
        waiting_sessions,
        agents,
        ready_providers,
    }
}

#[cfg(test)]
pub(crate) fn snapshot_from_context(
    host_name: &str,
    settings: &HostSettings,
    context: WidgetContext<'_>,
    now_ms: u64,
) -> QuotaSnapshot {
    let name = if host_name.trim().is_empty() { settings.name.trim() } else { host_name.trim() };
    snapshot_from_agents(name, &settings.agents, context, now_ms)
}

#[cfg(test)]
pub(crate) fn snapshot_from(host_name: &str, settings: &HostSettings, now_ms: u64) -> QuotaSnapshot {
    snapshot_from_context(
        host_name,
        settings,
        WidgetContext { connected: true, app_icon: AppIcon::default().key(), sessions: &[] },
        now_ms,
    )
}

pub(crate) fn sync(snapshot: &QuotaSnapshot) {
    #[cfg(target_os = "ios")]
    ios::write_snapshot(snapshot);
    #[cfg(not(target_os = "ios"))]
    let _ = snapshot;
}

#[cfg(test)]
mod tests {
    use icebow_proto::{AgentQuota, QuotaWindow};

    use super::*;

    #[test]
    fn snapshot_leads_with_the_limit_closest_to_running_out() {
        let settings = HostSettings {
            name: "Studio Mac".into(),
            agents: vec![
                AgentOffer {
                    id: "claude-agent-acp".into(),
                    name: "Claude Code".into(),
                    found: true,
                    signed_in: Some(true),
                    quota: Some(AgentQuota {
                        windows: vec![
                            QuotaWindow {
                                id: "5h".into(),
                                label: "5-hour".into(),
                                remaining_pct: 72,
                                window_mins: 300,
                                resets_at_ms: 9_000_000,
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "7d".into(),
                                label: "Weekly".into(),
                                remaining_pct: 4,
                                window_mins: 10_080,
                                resets_at_ms: 99_000_000,
                                ..Default::default()
                            },
                        ],
                        ..AgentQuota::default()
                    }),
                    ..AgentOffer::default()
                },
                AgentOffer {
                    id: "codex-acp".into(),
                    name: "Codex".into(),
                    found: true,
                    signed_in: Some(false),
                    quota: Some(AgentQuota::default()),
                    ..AgentOffer::default()
                },
            ],
            ..HostSettings::default()
        };

        let snap = snapshot_from("Studio Mac", &settings, 1_000_000);
        assert_eq!(snap.host_name, "Studio Mac");
        assert_eq!(snap.agents.len(), 1);
        assert_eq!(snap.agents[0].short_name, "Claude");
        // The nearly spent weekly limit leads, not the roomy 5-hour one listed first.
        assert_eq!(snap.agents[0].remaining_pct, Some(4));
        assert_eq!(snap.agents[0].window_label, "Weekly");
        assert_eq!(snap.agents[0].resets_at_ms, 99_000_000);
        assert_eq!(snap.agents[0].secondary_pct, Some(72));
        assert_eq!(snap.agents[0].secondary_label, "5-hour");
    }

    #[test]
    fn snapshot_keeps_antigravity_on_gemini_pool_when_claude_pool_is_lower() {
        let settings = HostSettings {
            name: "ROCKYPC".into(),
            agents: vec![AgentOffer {
                id: "agy".into(),
                name: "Antigravity".into(),
                found: true,
                signed_in: Some(true),
                quota: Some(AgentQuota {
                    windows: vec![
                        QuotaWindow {
                            id: "gemini-5h".into(),
                            label: "Gemini · 5-hour".into(),
                            remaining_pct: 96,
                            window_mins: 300,
                            resets_at_ms: 9_000_000,
                            pool: "Gemini".into(),
                            models: vec!["Gemini Neon".into()],
                        },
                        QuotaWindow {
                            id: "gemini-weekly".into(),
                            label: "Gemini · Weekly".into(),
                            remaining_pct: 5,
                            window_mins: 10_080,
                            resets_at_ms: 80_000_000,
                            pool: "Gemini".into(),
                            models: vec!["Gemini Neon".into()],
                        },
                        QuotaWindow {
                            id: "3p-weekly".into(),
                            label: "Claude/GPT · Weekly".into(),
                            remaining_pct: 0,
                            window_mins: 10_080,
                            resets_at_ms: 99_000_000,
                            pool: "Claude/GPT".into(),
                            models: vec!["Claude Opus 5.5".into()],
                        },
                    ],
                    ..AgentQuota::default()
                }),
                ..AgentOffer::default()
            }],
            ..HostSettings::default()
        };

        let snap = snapshot_from("ROCKYPC", &settings, 1_000_000);
        assert_eq!(snap.agents.len(), 1);
        assert!(!snap.agents[0].spent);
        assert_eq!(snap.agents[0].provider, "antigravity");
        assert_eq!(snap.agents[0].remaining_pct, Some(5));
        assert_eq!(snap.agents[0].window_label, "Gemini · Weekly");
        assert_eq!(snap.agents[0].secondary_pct, Some(96));
        assert_eq!(snap.agents[0].secondary_label, "Gemini · 5-hour");
        // All windows including alternate pools are preserved, ordered with active pool first.
        assert_eq!(snap.agents[0].windows.len(), 3);
        assert_eq!(snap.agents[0].windows[0].id, "gemini-weekly");
        assert_eq!(snap.agents[0].windows[0].short_label, "Gemini 7d");
        assert_eq!(snap.agents[0].windows[1].id, "gemini-5h");
        assert_eq!(snap.agents[0].windows[1].short_label, "Gemini 5h");
        assert_eq!(snap.agents[0].windows[2].id, "3p-weekly");
        assert_eq!(snap.agents[0].windows[2].short_label, "Claude/GPT 7d");
    }

    #[test]
    fn snapshot_includes_ready_providers_tickets_and_session_counts() {
        use icebow_proto::{ResetTickets, SessionId};

        let settings = HostSettings {
            name: "RockyMac".into(),
            agents: vec![
                AgentOffer {
                    id: "codex-acp".into(),
                    name: "Codex".into(),
                    found: true,
                    signed_in: Some(true),
                    quota: Some(AgentQuota {
                        windows: vec![
                            QuotaWindow {
                                id: "codex:primary".into(),
                                label: "5-hour".into(),
                                remaining_pct: 42,
                                window_mins: 300,
                                resets_at_ms: 5_000_000,
                                ..Default::default()
                            },
                            QuotaWindow {
                                id: "codex:secondary".into(),
                                label: "Weekly".into(),
                                remaining_pct: 80,
                                window_mins: 10_080,
                                resets_at_ms: 90_000_000,
                                ..Default::default()
                            },
                        ],
                        reset_tickets: Some(ResetTickets { available: 2, ..Default::default() }),
                        ..AgentQuota::default()
                    }),
                    ..AgentOffer::default()
                },
                AgentOffer {
                    id: "opencode".into(),
                    name: "OpenCode".into(),
                    found: true,
                    signed_in: Some(true),
                    ..AgentOffer::default()
                },
                AgentOffer {
                    id: "gemini".into(),
                    name: "Gemini CLI".into(),
                    found: true,
                    disabled: true,
                    ..AgentOffer::default()
                },
            ],
            ..HostSettings::default()
        };

        let running = SessionSummary {
            id: SessionId("s1".into()),
            title: "Build".into(),
            state: SessionState::Running,
            says: String::new(),
            ..serde_json::from_str(r#"{"id":"s1","title":"Build","state":"running","says":""}"#).unwrap()
        };
        let waiting = SessionSummary {
            id: SessionId("s2".into()),
            title: "Approve".into(),
            state: SessionState::Waiting,
            says: String::new(),
            ..serde_json::from_str(r#"{"id":"s2","title":"Approve","state":"waiting","says":""}"#).unwrap()
        };
        let archived = SessionSummary {
            archived: true,
            ..serde_json::from_str(r#"{"id":"s3","title":"Old","state":"running","says":""}"#).unwrap()
        };

        let snap = snapshot_from_context(
            "RockyMac",
            &settings,
            WidgetContext { connected: false, app_icon: "glacier", sessions: &[running, waiting, archived] },
            1_000_000,
        );
        assert!(!snap.connected);
        assert_eq!(snap.app_icon, "glacier");
        assert_eq!(snap.active_sessions, 1);
        assert_eq!(snap.waiting_sessions, 1);
        assert_eq!(snap.agents.len(), 1);
        assert_eq!(snap.agents[0].provider, "codex");
        assert_eq!(snap.agents[0].reset_tickets, 2);
        assert_eq!(snap.agents[0].secondary_resets_at_ms, 90_000_000);
        assert_eq!(snap.ready_providers.len(), 1);
        assert_eq!(snap.ready_providers[0].provider, "opencode");
        assert_eq!(snap.ready_providers[0].short_name, "OpenCode");
    }
}
