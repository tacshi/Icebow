//! Durable plugin schedules (`every_secs` intervals and 5-field UTC cron expressions).

use std::{
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use alton_proto::{PluginScheduleSummary, valid_plugin_tool_name};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;

const DEFAULT_MIN_INTERVAL_SECS: u64 = 30;
const MAX_INTERVAL_SECS: u64 = 365 * 86_400;
const TICK_POLL: Duration = Duration::from_secs(1);

pub(super) type BoxTickFuture = Pin<Box<dyn Future<Output = bool> + Send + 'static>>;

/// Declarative or dynamic schedule specification owned by a plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScheduleSpec {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    #[serde(default)]
    pub payload: Value,
}

/// Persisted schedule row in `state.sqlite` (`plugin_schedules`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoredSchedule {
    pub plugin: String,
    pub spec: ScheduleSpec,
    pub declarative: bool,
    pub next_run_ms: u64,
    pub last_run_ms: u64,
    pub last_status: String,
}

impl StoredSchedule {
    pub(crate) fn summary(&self) -> PluginScheduleSummary {
        PluginScheduleSummary {
            id: self.spec.id.clone(),
            cadence: self.spec.cadence_label(),
            next_run_ms: self.next_run_ms,
            last_run_ms: self.last_run_ms,
            last_status: self.last_status.clone(),
        }
    }
}

pub(super) fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

pub(super) fn min_interval_secs() -> u64 {
    if cfg!(test) {
        return 1;
    }
    std::env::var("ALTON_PLUGIN_MIN_SCHEDULE_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v >= 1)
        .unwrap_or(DEFAULT_MIN_INTERVAL_SECS)
}

impl ScheduleSpec {
    pub(crate) fn validate(&self, min_secs: u64) -> Result<()> {
        if !valid_plugin_tool_name(&self.id) {
            bail!("Invalid schedule `id` `{}` (use 1..=40 lowercase letters, digits, `-`, or `_`).", self.id);
        }
        match (self.every_secs, self.cron.as_deref()) {
            (Some(secs), None) => {
                if secs < min_secs {
                    bail!("Schedule `{}` interval `{secs}s` is below minimum `{min_secs}s`.", self.id);
                }
                if secs > MAX_INTERVAL_SECS {
                    bail!("Schedule `{}` interval `{secs}s` exceeds maximum `{MAX_INTERVAL_SECS}s` (1 year).", self.id);
                }
            }
            (None, Some(expr)) => {
                let _ = CronExpr::parse(expr).with_context(|| format!("invalid cron in schedule `{}`", self.id))?;
            }
            (Some(_), Some(_)) => {
                bail!("Schedule `{}` cannot set both `every_secs` and `cron`.", self.id);
            }
            (None, None) => {
                bail!("Schedule `{}` must set either `every_secs` or `cron`.", self.id);
            }
        }
        Ok(())
    }

    pub(crate) fn cadence_label(&self) -> String {
        if let Some(secs) = self.every_secs {
            format!("every {secs}s")
        } else if let Some(expr) = &self.cron {
            format!("cron: {}", expr.trim())
        } else {
            "custom".to_owned()
        }
    }

    pub(crate) fn compute_next_ms(&self, after_ms: u64) -> Option<u64> {
        if let Some(secs) = self.every_secs {
            return Some(after_ms.saturating_add(secs.saturating_mul(1_000)));
        }
        let expr = CronExpr::parse(self.cron.as_deref()?).ok()?;
        expr.next_after_ms(after_ms)
    }
}

#[derive(Default)]
pub(super) struct TriggerSignal {
    notify: Notify,
    stopped: AtomicBool,
}

impl TriggerSignal {
    pub(super) fn nudge(&self) {
        self.notify.notify_one();
    }

    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    pub(super) async fn wait(&self) {
        tokio::select! {
            _ = self.notify.notified() => {}
            _ = tokio::time::sleep(TICK_POLL) => {}
        }
    }
}

pub(super) fn spawn_loop<F>(signal: Arc<TriggerSignal>, step: F)
where
    F: Fn() -> BoxTickFuture + Send + Sync + 'static,
{
    tokio::spawn(async move {
        loop {
            if signal.is_stopped() {
                return;
            }
            if !step().await {
                return;
            }
            signal.wait().await;
        }
    });
}

/// Standard 5-field UTC cron matcher (`minute hour day_of_month month day_of_week`).
struct CronExpr {
    minutes: u64,
    hours: u32,
    days_of_month: u32,
    months: u16,
    days_of_week: u8,
    dom_star: bool,
    dow_star: bool,
}

impl CronExpr {
    fn parse(raw: &str) -> Result<Self> {
        let parts: Vec<&str> = raw.split_whitespace().collect();
        if parts.len() != 5 {
            bail!("Expected 5 cron fields (`min hour dom month dow`), got {}.", parts.len());
        }
        let minutes = parse_field_u64(parts[0], 0, 59, false)?;
        let hours = parse_field_u64(parts[1], 0, 23, false)? as u32;
        let dom_star = parts[2] == "*";
        let days_of_month = parse_field_u64(parts[2], 1, 31, false)? as u32;
        let months = parse_field_u64(parts[3], 1, 12, false)? as u16;
        let dow_star = parts[4] == "*";
        let days_of_week = parse_field_u64(parts[4], 0, 7, true)? as u8;
        Ok(Self { minutes, hours, days_of_month, months, days_of_week, dom_star, dow_star })
    }

    fn next_after_ms(&self, after_ms: u64) -> Option<u64> {
        // Advance to the start of the next whole UTC minute.
        let mut minute_epoch = (after_ms / 60_000).saturating_add(1);
        let max_minute = minute_epoch.saturating_add(4 * 366 * 24 * 60);
        while minute_epoch <= max_minute {
            let days = (minute_epoch / 1_440) as i64;
            let rem_min = (minute_epoch % 1_440) as u32;
            let hour = rem_min / 60;
            let minute = rem_min % 60;
            let (_year, month, dom, dow) = civil_from_days(days);

            if (self.months & (1u16 << month)) == 0 {
                minute_epoch = ((days + 1) as u64) * 1_440;
                continue;
            }
            let dom_ok = (self.days_of_month & (1u32 << dom)) != 0;
            let dow_ok = (self.days_of_week & (1u8 << dow)) != 0;
            let day_matches = match (self.dom_star, self.dow_star) {
                (true, true) => true,
                (true, false) => dow_ok,
                (false, true) => dom_ok,
                (false, false) => dom_ok || dow_ok,
            };
            if !day_matches {
                minute_epoch = ((days + 1) as u64) * 1_440;
                continue;
            }
            if (self.hours & (1u32 << hour)) == 0 {
                minute_epoch = ((days as u64) * 1_440) + ((hour as u64 + 1) * 60);
                continue;
            }
            if (self.minutes & (1u64 << minute)) == 0 {
                minute_epoch += 1;
                continue;
            }
            return Some(minute_epoch * 60_000);
        }
        None
    }
}

fn parse_field_u64(field: &str, min: u8, max: u8, fold_sunday_7: bool) -> Result<u64> {
    let mut mask = 0u64;
    for part in field.split(',') {
        let part = part.trim();
        if part.is_empty() {
            bail!("Empty cron field segment in `{field}`.");
        }
        let (range_part, step) = match part.split_once('/') {
            Some((r, s)) => {
                let st: u8 = s.parse().context("invalid cron step")?;
                if st == 0 {
                    bail!("Cron step cannot be 0.");
                }
                (r, st)
            }
            None => (part, 1),
        };
        let (lo, hi) = if range_part == "*" {
            (min, max)
        } else if let Some((a, b)) = range_part.split_once('-') {
            let start: u8 = a.parse().context("invalid cron range start")?;
            let end: u8 = b.parse().context("invalid cron range end")?;
            if start < min || end > max || start > end {
                bail!("Cron range `{range_part}` out of bounds ({min}..={max}).");
            }
            (start, end)
        } else {
            let single: u8 = range_part.parse().context("invalid cron value")?;
            if single < min || single > max {
                bail!("Cron value `{single}` out of bounds ({min}..={max}).");
            }
            (single, single)
        };
        let mut v = lo;
        while v <= hi {
            let bit = if fold_sunday_7 && v == 7 { 0 } else { v };
            mask |= 1u64 << bit;
            match v.checked_add(step) {
                Some(next) if next > v => v = next,
                _ => break,
            }
        }
    }
    if mask == 0 {
        bail!("Cron field `{field}` matched no values.");
    }
    Ok(mask)
}

/// Converts days since 1970-01-01 UTC into `(year, month 1..=12, day 1..=31, weekday 0=Sun..=6=Sat)`.
fn civil_from_days(days_since_epoch: i64) -> (i32, u32, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + i64::from(m <= 2)) as i32;
    let dow = (days_since_epoch + 4).rem_euclid(7) as u32;
    (year, m, d, dow)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn cron_and_interval_schedules_validate_and_compute_next_ticks() {
        let interval = ScheduleSpec {
            id: "heartbeat".into(),
            every_secs: Some(60),
            cron: None,
            prompt: None,
            folders: Vec::new(),
            payload: json!({}),
        };
        interval.validate(30).unwrap();
        assert_eq!(interval.compute_next_ms(1_000_000), Some(1_060_000));

        // 2026-01-02T08:55:00Z is Friday (epoch ms = 1767344100000).
        // `0 9 * * 1-5` should fire 5 minutes later at 2026-01-02T09:00:00Z (1767344400000),
        // and from Friday 09:00:00Z should skip Saturday/Sunday to Monday 2026-01-05T09:00:00Z!
        let weekday_nine = ScheduleSpec {
            id: "morning-sweep".into(),
            every_secs: None,
            cron: Some("0 9 * * 1-5".into()),
            prompt: None,
            folders: Vec::new(),
            payload: json!({}),
        };
        weekday_nine.validate(30).unwrap();
        let fri_0855 = 1_767_344_100_000_u64;
        let fri_0900 = 1_767_344_400_000_u64;
        let mon_0900 = fri_0900 + 3 * 86_400_000;
        assert_eq!(weekday_nine.compute_next_ms(fri_0855), Some(fri_0900));
        assert_eq!(weekday_nine.compute_next_ms(fri_0900), Some(mon_0900));

        let invalid = ScheduleSpec {
            id: "bad".into(),
            every_secs: Some(60),
            cron: Some("* * * * *".into()),
            prompt: None,
            folders: Vec::new(),
            payload: json!({}),
        };
        assert!(invalid.validate(30).is_err());
    }
}
