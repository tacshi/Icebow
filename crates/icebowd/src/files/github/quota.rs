//! How much more GitHub lets the person ask of it this hour.

use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::gh::ask;

const RATE_TTL_MS: u64 = 5 * 60 * 1000;

const DEFAULT_MIN_QUOTA: u64 = 500;

/// Cached GitHub rate-limit snapshot (kept in `HOME/github-rate.json`, refreshed via free call).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct QuotaStatus {
    pub core: u64,
    pub graphql: u64,
    pub reset_ms: u64,
    pub checked_ms: u64,
}

impl QuotaStatus {
    pub(crate) fn starved(&self) -> bool {
        let floor = min_quota();
        let now = now_ms();
        self.reset_ms > now && (self.core < floor || self.graphql < floor)
    }

    pub(crate) fn reset_minutes(&self) -> Option<u64> {
        let now = now_ms();
        (self.reset_ms > now).then(|| (self.reset_ms - now).div_ceil(60_000))
    }
}

/// Checks cached GitHub rate limit (refreshing at most once per 5 minutes via free `gh api rate_limit`).
pub(crate) async fn check_quota(home: &Path, folder: &Path) -> Option<QuotaStatus> {
    let cache_path = home.join("github-rate.json");
    let now = now_ms();
    if let Ok(raw) = std::fs::read_to_string(&cache_path)
        && let Ok(cached) = serde_json::from_str::<QuotaStatus>(&raw)
        && now.saturating_sub(cached.checked_ms) < RATE_TTL_MS
    {
        return Some(cached);
    }
    let told = ask(folder, &["api", "rate_limit"]).await?;
    let status = parse_rate_limit(&told, now)?;
    if let Ok(raw) = serde_json::to_string(&status) {
        let tmp = home.join(format!("github-rate.json.tmp.{}", std::process::id()));
        if std::fs::write(&tmp, raw).is_ok() {
            let _ = std::fs::rename(&tmp, &cache_path);
        }
    }
    Some(status)
}

fn parse_rate_limit(told: &Value, now: u64) -> Option<QuotaStatus> {
    let res = &told["resources"];
    let core = res["core"]["remaining"].as_u64()?;
    let graphql = res["graphql"]["remaining"].as_u64()?;
    let core_reset = res["core"]["reset"].as_u64().unwrap_or(0);
    let gql_reset = res["graphql"]["reset"].as_u64().unwrap_or(core_reset);
    let reset_ms = core_reset.min(gql_reset).saturating_mul(1000);
    Some(QuotaStatus { core, graphql, reset_ms, checked_ms: now })
}

fn min_quota() -> u64 {
    std::env::var("ICEBOW_GH_MIN_QUOTA").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_MIN_QUOTA)
}

pub(super) fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rate_limit_parsing_detects_low_quota() {
        let now = 1_700_000_000_000_u64;
        let payload = json!({
            "resources": {
                "core": { "remaining": 4800, "reset": (now / 1000) + 600 },
                "graphql": { "remaining": 200, "reset": (now / 1000) + 300 }
            }
        });
        let status = parse_rate_limit(&payload, now).unwrap();
        assert_eq!(status.graphql, 200);
        assert_eq!(status.reset_ms, ((now / 1000) + 300) * 1000);
    }
}
