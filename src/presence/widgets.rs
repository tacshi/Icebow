//! Writes a compact JSON quota snapshot into the shared iOS App Group container
//! (`group.dev.icebow.app/quota.json`) so Icebow's WidgetKit extension can display
//! remaining agent quotas and live offline reset countdowns.

#[cfg(target_os = "ios")]
mod ios;

use icebow_proto::{AgentOffer, AgentQuota, HostSettings, OptionKind};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct QuotaSnapshot {
    pub host_name: String,
    pub updated_ms: u64,
    pub agents: Vec<WidgetAgent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct WidgetAgent {
    pub id: String,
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
}

fn short_name(name: &str) -> String {
    match name.trim() {
        "Claude Code" => "Claude".to_owned(),
        other => other.to_owned(),
    }
}

fn widget_agent(agent: &AgentOffer) -> Option<WidgetAgent> {
    if !agent.found || agent.disabled || agent.signed_in == Some(false) {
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
    Some(WidgetAgent {
        id: agent.id.clone(),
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
    })
}

pub(crate) fn snapshot_from(host_name: &str, settings: &HostSettings, now_ms: u64) -> QuotaSnapshot {
    let name = if host_name.trim().is_empty() {
        if settings.name.trim().is_empty() { "Icebow" } else { settings.name.trim() }
    } else {
        host_name.trim()
    };
    let agents: Vec<WidgetAgent> = settings.agents.iter().filter_map(widget_agent).collect();
    QuotaSnapshot { host_name: name.to_owned(), updated_ms: now_ms, agents }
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
        assert_eq!(snap.agents[0].remaining_pct, Some(5));
        assert_eq!(snap.agents[0].window_label, "Gemini · Weekly");
        assert_eq!(snap.agents[0].secondary_pct, Some(96));
        assert_eq!(snap.agents[0].secondary_label, "Gemini · 5-hour");
    }
}
