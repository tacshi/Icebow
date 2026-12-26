//! Shared fleet-routing health, quota headroom, and active session workload scoring.
//!
//! Used by both `icebowd::agent::catalog::routing` (host-side routing) and `icebow::desk::routing`
//! (client-side preview and folderless routing) so both sides always agree on tiering and load.

use std::collections::HashMap;

use crate::{AgentOffer, AgentQuota, OptionKind, SessionState, SessionSummary};

/// Remaining quota percentage at or below which a provider is considered low on headroom.
pub const LOW_QUOTA_PCT: u8 = 15;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum HealthTier {
    Healthy,
    LowQuota,
    Unavailable,
}

/// Counts active (`Running`, `Waiting`, or scheduled retry backoff `retrying()`, non-archived,
/// non-settled) sessions in total and per normalized agent identifier/display name.
pub fn active_session_load(sessions: &[SessionSummary]) -> (usize, HashMap<String, usize>) {
    let mut total = 0usize;
    let mut per_agent = HashMap::new();
    for session in sessions {
        if session.archived || session.settled {
            continue;
        }
        if !matches!(session.state, SessionState::Running | SessionState::Waiting) && !session.retrying() {
            continue;
        }
        total += 1;
        let key = session.agent.trim().to_ascii_lowercase();
        if !key.is_empty() {
            *per_agent.entry(key).or_insert(0) += 1;
        }
    }
    (total, per_agent)
}

pub fn agent_active_load(id: &str, name: &str, per_agent: &HashMap<String, usize>) -> usize {
    let name_key = name.trim().to_ascii_lowercase();
    let id_key = id.trim().to_ascii_lowercase();
    let by_name = if name_key.is_empty() { 0 } else { per_agent.get(&name_key).copied().unwrap_or(0) };
    if id_key.is_empty() || id_key == name_key {
        by_name
    } else {
        by_name + per_agent.get(&id_key).copied().unwrap_or(0)
    }
}

pub fn glance_remaining_pct(offer: &AgentOffer) -> Option<u8> {
    let quota = offer.quota.as_ref()?;
    let model = OptionKind::Model.chosen_name(&offer.options);
    let win = quota.glance_window((!model.is_empty()).then_some(model.as_str())).or_else(|| quota.binding_window())?;
    Some(win.remaining_pct)
}

pub fn is_offer_spent(offer: &AgentOffer) -> bool {
    offer.quota.as_ref().is_some_and(AgentQuota::is_spent) || glance_remaining_pct(offer) == Some(0)
}

pub fn agent_health_tier(offer: &AgentOffer) -> HealthTier {
    if !offer.found || offer.disabled || offer.signed_in == Some(false) || is_offer_spent(offer) {
        return HealthTier::Unavailable;
    }
    if glance_remaining_pct(offer).is_some_and(|pct| pct <= LOW_QUOTA_PCT) {
        return HealthTier::LowQuota;
    }
    HealthTier::Healthy
}

/// Coarse quota headroom bucket so routing prefers meaningful headroom differences without
/// jittering on 1-5% quota ticks.
pub fn quota_headroom_bucket(remaining_pct: Option<u8>) -> u8 {
    match remaining_pct {
        Some(pct) if pct >= 75 => 0,
        Some(pct) if pct >= 50 => 1,
        None => 1,
        Some(pct) if pct >= 25 => 2,
        Some(_) => 3,
    }
}

pub fn signed_in_rank(signed_in: Option<bool>) -> u8 {
    match signed_in {
        Some(true) => 0,
        None => 1,
        Some(false) => 2,
    }
}
