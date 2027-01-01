//! What starts a plugin by itself: durable schedules (`every_secs` intervals and 5-field UTC cron
//! expressions), and the webhooks its manifest declares.

use std::{
    collections::BTreeSet,
    future::Future,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{MAX_PLUGIN_WEBHOOKS, PluginScheduleSummary, PluginWebhookVerifyKind, valid_plugin_tool_name};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;

use crate::host::shared::Shared;

const DEFAULT_MIN_INTERVAL_SECS: u64 = 30;
const MAX_INTERVAL_SECS: u64 = 365 * 86_400;
/// Cap sleeps when schedules exist at 60s so wall-clock jumps after macOS system sleep
/// (where monotonic timers pause) fire missed schedules promptly upon wake. When zero
/// schedules exist, the loop still parks indefinitely on `Notify`.
const MAX_SCHEDULE_SLEEP: Duration = Duration::from_secs(60);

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

/// Persisted schedule row in `state.sqlite` (`plugin_schedules`). `spec` is `None` when the
/// kept spec no longer reads as one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct StoredSchedule {
    pub plugin: String,
    pub id: String,
    pub spec: Option<ScheduleSpec>,
    pub declarative: bool,
    pub next_run_ms: u64,
    pub last_run_ms: u64,
    pub last_status: String,
}

impl StoredSchedule {
    pub(super) fn summary(&self) -> Option<PluginScheduleSummary> {
        let spec = self.spec.as_ref()?;
        Some(PluginScheduleSummary {
            id: self.id.clone(),
            cadence: spec.cadence_label(),
            next_run_ms: self.next_run_ms,
            last_run_ms: self.last_run_ms,
            last_status: self.last_status.clone(),
        })
    }
}

pub(super) fn now_unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

/// A time for a change to what was last changed at `prev`: now, or just after it if that lies ahead.
pub(super) fn later_than(prev: u64) -> u64 {
    now_unix_ms().max(prev.saturating_add(1))
}

pub(super) fn min_interval_secs() -> u64 {
    if cfg!(test) {
        return 1;
    }
    std::env::var("ICEBOW_PLUGIN_MIN_SCHEDULE_SECS")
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

/// Every plugin's schedules in `plugin_schedules`, and the wake-up for the loop that runs them.
pub(super) struct Schedules {
    shared: Arc<Shared>,
    notify: Notify,
    stopped: AtomicBool,
}

const COLUMNS: &str = "SELECT plugin, schedule_id, spec, declarative, next_run_ms, last_run_ms, last_status
     FROM plugin_schedules";

/// What goes in when a schedule is set; a schedule set again keeps its next run if its spec is
/// unchanged.
const SET: &str = "INSERT INTO plugin_schedules (plugin, schedule_id, spec, declarative, next_run_ms)
     VALUES (?1, ?2, ?3, ?4, ?5)
     ON CONFLICT (plugin, schedule_id) DO UPDATE SET
        spec = excluded.spec,
        declarative = excluded.declarative,
        next_run_ms = CASE
            WHEN plugin_schedules.spec = excluded.spec THEN plugin_schedules.next_run_ms
            ELSE excluded.next_run_ms
        END";

impl Schedules {
    pub(super) fn new(shared: Arc<Shared>) -> Self {
        Self { shared, notify: Notify::new(), stopped: AtomicBool::new(false) }
    }

    pub(super) fn nudge(&self) {
        self.notify.notify_one();
    }

    pub(super) fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    async fn wait(&self) {
        let notified = self.notify.notified();
        tokio::pin!(notified);
        // Register the notification before reading SQLite so a concurrent `set`/`declare`
        // cannot slip between the query and parking.
        notified.as_mut().enable();
        match self.next_due_ms() {
            Ok(Some(next_ms)) => {
                let wait = Duration::from_millis(next_ms.saturating_sub(now_unix_ms())).min(MAX_SCHEDULE_SLEEP);
                if wait.is_zero() {
                    return;
                }
                tokio::select! {
                    () = &mut notified => {}
                    () = tokio::time::sleep(wait) => {}
                }
            }
            Ok(None) => {
                notified.await;
            }
            Err(_) => {
                tokio::select! {
                    () = &mut notified => {}
                    () = tokio::time::sleep(Duration::from_secs(30)) => {}
                }
            }
        }
    }

    fn next_due_ms(&self) -> Result<Option<u64>> {
        self.shared.store().read(|db| {
            let next: Option<i64> = db.query_row("SELECT MIN(next_run_ms) FROM plugin_schedules", [], |r| r.get(0))?;
            Ok(next.map(|v| v.max(0) as u64))
        })
    }

    /// Sets a schedule a running plugin asked for, first due at `next_ms`, and wakes the loop.
    pub(super) fn set(&self, plugin: &str, spec: &ScheduleSpec, next_ms: u64) -> Result<()> {
        let spec_json = serde_json::to_string(spec)?;
        self.shared.store().write(|tx| Ok(tx.execute(SET, params![plugin, spec.id, spec_json, 0, sql(next_ms)])?))?;
        self.nudge();
        Ok(())
    }

    /// Makes `plugin`'s declared schedules exactly `declared`, leaving the ones it set while
    /// running alone.
    pub(super) fn declare(&self, plugin: &str, declared: &[ScheduleSpec], now: u64) -> Result<()> {
        let mut rows = Vec::with_capacity(declared.len());
        for spec in declared {
            if let Some(next_ms) = spec.compute_next_ms(now) {
                rows.push((spec.id.as_str(), serde_json::to_string(spec)?, next_ms));
            }
        }
        self.shared.store().write(|tx| {
            let kept: Vec<String> = tx
                .prepare("SELECT schedule_id FROM plugin_schedules WHERE plugin = ?1 AND declarative = 1")?
                .query_map([plugin], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            for id in kept.iter().filter(|id| !rows.iter().any(|(keep, _, _)| keep == id)) {
                tx.execute("DELETE FROM plugin_schedules WHERE plugin = ?1 AND schedule_id = ?2", params![plugin, id])?;
            }
            for (id, spec_json, next_ms) in &rows {
                tx.execute(SET, params![plugin, id, spec_json, 1, sql(*next_ms)])?;
            }
            Ok(())
        })?;
        self.nudge();
        Ok(())
    }

    /// Records a run of `due` at `ran_ms` and moves it on to `next_ms`, unless the run itself
    /// already moved it.
    pub(super) fn ran(&self, due: &StoredSchedule, ran_ms: u64, next_ms: u64, status: &str) {
        let _ = self.shared.store().write(|tx| {
            tx.execute(
                "UPDATE plugin_schedules
                 SET last_run_ms = ?3,
                     next_run_ms = CASE WHEN next_run_ms = ?4 THEN ?5 ELSE next_run_ms END,
                     last_status = ?6
                 WHERE plugin = ?1 AND schedule_id = ?2",
                params![due.plugin, due.id, sql(ran_ms), sql(due.next_run_ms), sql(next_ms), status],
            )?;
            Ok(())
        });
    }

    /// Removes one schedule, saying whether there was one.
    pub(super) fn cancel(&self, plugin: &str, id: &str) -> Result<bool> {
        let removed = self.shared.store().write(|tx| {
            Ok(tx.execute("DELETE FROM plugin_schedules WHERE plugin = ?1 AND schedule_id = ?2", params![plugin, id])?)
        })?;
        if removed > 0 {
            self.nudge();
        }
        Ok(removed > 0)
    }

    /// Removes every schedule of a removed plugin.
    pub(super) fn forget(&self, plugin: &str) {
        let _ =
            self.shared.store().write(|tx| Ok(tx.execute("DELETE FROM plugin_schedules WHERE plugin = ?1", [plugin])?));
        self.nudge();
    }

    /// `plugin`'s schedules, by id.
    pub(super) fn of(&self, plugin: &str) -> Result<Vec<StoredSchedule>> {
        self.shared.store().read(|db| {
            db.prepare(&format!("{COLUMNS} WHERE plugin = ?1 ORDER BY schedule_id ASC"))?
                .query_map([plugin], stored)?
                .collect::<rusqlite::Result<_>>()
                .map_err(Into::into)
        })
    }

    /// Up to 32 schedules due by `now`, earliest first.
    pub(super) fn due(&self, now: u64) -> Result<Vec<StoredSchedule>> {
        self.shared.store().read(|db| {
            db.prepare(&format!("{COLUMNS} WHERE next_run_ms <= ?1 ORDER BY next_run_ms ASC LIMIT 32"))?
                .query_map([sql(now)], stored)?
                .collect::<rusqlite::Result<_>>()
                .map_err(Into::into)
        })
    }
}

fn stored(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredSchedule> {
    let spec: String = r.get(2)?;
    Ok(StoredSchedule {
        plugin: r.get(0)?,
        id: r.get(1)?,
        spec: serde_json::from_str(&spec).ok(),
        declarative: r.get::<_, i64>(3)? != 0,
        next_run_ms: r.get::<_, i64>(4)?.max(0) as u64,
        last_run_ms: r.get::<_, i64>(5)?.max(0) as u64,
        last_status: r.get(6)?,
    })
}

fn sql(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

pub(super) fn spawn_loop<F>(schedules: Arc<Schedules>, step: F)
where
    F: Fn() -> BoxTickFuture + Send + Sync + 'static,
{
    tokio::spawn(async move {
        loop {
            if schedules.is_stopped() {
                return;
            }
            if !step().await {
                return;
            }
            schedules.wait().await;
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
        let expr = Self { minutes, hours, days_of_month, months, days_of_week, dom_star, dow_star };
        if expr.next_after_ms(0).is_none() {
            bail!("Cron `{raw}` names a day that never comes.");
        }
        Ok(expr)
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
        let (range_part, step, is_stepped) = match part.split_once('/') {
            Some((r, s)) => {
                let st: u8 = s.parse().context("invalid cron step")?;
                if st == 0 {
                    bail!("Cron step cannot be 0.");
                }
                (r, st, true)
            }
            None => (part, 1, false),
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
            // `5/15` is every 15 from 5 on.
            (single, if is_stepped { max } else { single })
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

/// Encoding of the HMAC-SHA256 digest sent in a webhook signature header.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum WebhookEncoding {
    #[default]
    Hex,
    Base64,
}

/// How `icebowd` verifies incoming webhook requests before starting the plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WebhookVerify {
    HmacSha256 {
        header: String,
        secret: String,
        encoding: WebhookEncoding,
        prefix: String,
    },
    /// The plugin verifies signatures itself (for custom or timestamped schemes).
    Plugin,
}

impl WebhookVerify {
    pub(super) fn kind(&self) -> PluginWebhookVerifyKind {
        match self {
            Self::HmacSha256 { .. } => PluginWebhookVerifyKind::HmacSha256,
            Self::Plugin => PluginWebhookVerifyKind::Plugin,
        }
    }
}

impl<'de> Deserialize<'de> for WebhookVerify {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct HmacSpec {
            kind: String,
            header: String,
            secret: String,
            #[serde(default)]
            encoding: WebhookEncoding,
            #[serde(default)]
            prefix: String,
        }

        let value = Value::deserialize(deserializer)?;
        match value {
            Value::String(s) if s == "plugin" => Ok(Self::Plugin),
            Value::String(other) => {
                Err(serde::de::Error::custom(format!("unknown webhook verify mode `{other}` (expected \"plugin\")")))
            }
            Value::Object(_) => {
                let spec: HmacSpec = serde_json::from_value(value).map_err(serde::de::Error::custom)?;
                if spec.kind != "hmac-sha256" {
                    return Err(serde::de::Error::custom(format!(
                        "unsupported webhook verify kind `{}` (expected \"hmac-sha256\")",
                        spec.kind
                    )));
                }
                Ok(Self::HmacSha256 {
                    header: spec.header,
                    secret: spec.secret,
                    encoding: spec.encoding,
                    prefix: spec.prefix,
                })
            }
            _ => Err(serde::de::Error::custom("webhook `verify` must be \"plugin\" or an hmac-sha256 object")),
        }
    }
}

/// One incoming webhook endpoint declared in `icebow-plugin.json` (`"webhooks"`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(super) struct DeclaredWebhook {
    pub(super) id: String,
    #[serde(default)]
    pub(super) label: String,
    pub(super) verify: WebhookVerify,
}

impl DeclaredWebhook {
    pub(super) fn display_label(&self) -> &str {
        let trimmed = self.label.trim();
        if trimmed.is_empty() { &self.id } else { trimmed }
    }
}

/// Whether the webhooks `plugin` declares can be used, with `secrets` the keys it asks for.
pub(super) fn check_webhooks(plugin: &str, declared: &[DeclaredWebhook], secrets: &BTreeSet<&str>) -> Result<()> {
    if declared.len() > MAX_PLUGIN_WEBHOOKS {
        bail!("Plugin `{plugin}` declares {} `webhooks` (maximum {MAX_PLUGIN_WEBHOOKS} per plugin).", declared.len());
    }
    let mut seen = BTreeSet::new();
    for webhook in declared {
        let id = webhook.id.as_str();
        if !valid_plugin_tool_name(id) {
            bail!("Plugin `{plugin}` declares invalid webhook id `{id}`.");
        }
        if !seen.insert(id) {
            bail!("Plugin `{plugin}` declares duplicate webhook `{id}`.");
        }
        let label = webhook.label.trim();
        if label.chars().count() > 60 || label.chars().any(char::is_control) {
            bail!("Plugin `{plugin}` webhook `{id}` has an invalid `label`.");
        }
        let WebhookVerify::HmacSha256 { header, secret, prefix, .. } = &webhook.verify else { continue };
        if !is_header_name(header.trim()) {
            bail!("Plugin `{plugin}` webhook `{id}` specifies invalid signature header `{header}`.");
        }
        if is_stripped_header(header.trim()) {
            bail!("Plugin `{plugin}` webhook `{id}` cannot verify using stripped header `{header}`.");
        }
        if !secrets.contains(secret.as_str()) {
            bail!(
                "Plugin `{plugin}` webhook `{id}` references undeclared secret `{secret}` (declare it in `secrets`)."
            );
        }
        if prefix.len() > 32 || !prefix.bytes().all(|b| (0x20..=0x7e).contains(&b)) {
            bail!("Plugin `{plugin}` webhook `{id}` has an invalid signature `prefix`.");
        }
    }
    Ok(())
}

/// Whether the service takes this header off before it passes a request on.
fn is_stripped_header(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("cf-")
        || name.starts_with("x-forwarded-")
        || matches!(name.as_str(), "x-real-ip" | "true-client-ip" | "forwarded" | "cdn-loop")
}

fn is_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'!' | b'#'
                        | b'$'
                        | b'%'
                        | b'&'
                        | b'\''
                        | b'*'
                        | b'+'
                        | b'-'
                        | b'.'
                        | b'^'
                        | b'_'
                        | b'`'
                        | b'|'
                        | b'~'
                )
        })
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

        let cron = |expr: &str| ScheduleSpec { cron: Some(expr.into()), ..weekday_nine.clone() };
        let quarterly = cron("0/15 * * * *");
        assert_eq!(quarterly.compute_next_ms(fri_0900), Some(fri_0900 + 15 * 60_000));
        assert_eq!(quarterly.compute_next_ms(fri_0855), Some(fri_0900));
        cron("0 0 29 2 *").validate(30).unwrap();
        for never in ["0 0 31 2 *", "0 0 31 4,6,9,11 *", "0 0 30 2 *"] {
            assert!(cron(never).validate(30).is_err(), "{never}");
        }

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

    fn every(id: &str, secs: u64) -> ScheduleSpec {
        ScheduleSpec {
            id: id.into(),
            every_secs: Some(secs),
            cron: None,
            prompt: None,
            folders: Vec::new(),
            payload: json!({}),
        }
    }

    #[test]
    fn a_run_does_not_undo_a_reschedule_made_while_it_ran() {
        let home = std::env::temp_dir().join(format!("icebow-schedules-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let schedules = Schedules::new(Shared::open(&home).unwrap());

        schedules.set("alpha", &every("s1", 60), 1_000).unwrap();
        let due = schedules.due(1_000).unwrap().remove(0);
        // The plugin sets `s1` again, differently, while the run is under way.
        schedules.set("alpha", &every("s1", 90), 9_999).unwrap();
        schedules.ran(&due, 1_050, 2_000, "ok");
        let kept = schedules.of("alpha").unwrap();
        assert_eq!(kept[0].next_run_ms, 9_999, "the reschedule must not be overwritten");
        assert_eq!(kept[0].last_status, "ok");

        // Declaring schedules replaces only the declared ones.
        schedules.declare("alpha", &[every("d1", 60)], 0).unwrap();
        schedules.declare("alpha", &[every("d2", 60)], 0).unwrap();
        let ids: Vec<String> = schedules.of("alpha").unwrap().into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["d2", "s1"]);

        assert!(schedules.cancel("alpha", "s1").unwrap());
        assert!(!schedules.cancel("alpha", "s1").unwrap());
        schedules.forget("alpha");
        assert!(schedules.of("alpha").unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&home);
    }
}
