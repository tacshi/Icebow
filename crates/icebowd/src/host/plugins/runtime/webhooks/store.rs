//! Durable SQLite queue and delivery-id deduplication for verified incoming webhooks.
//!
//! Deliveries are written here BEFORE `icebowd` sends `ack` to the relay, so they survive restarts
//! and are tried up to 3 times with a bounded per-plugin storage quota. Held local rows expire
//! after 24 hours so a disabled or unavailable plugin never accumulates stale deliveries forever.

use std::{collections::BTreeMap, sync::Arc};

use anyhow::Result;
use rusqlite::{OptionalExtension, params};

use crate::host::{plugins::triggers::now_unix_ms, shared::Shared};

pub(crate) const MAX_WEBHOOK_ATTEMPTS: u32 = 3;
pub(crate) const MAX_STORED_PER_PLUGIN: i64 = 100;
pub(crate) const MAX_STORED_BYTES_PER_PLUGIN: i64 = 8 * 1024 * 1024;
/// Verified deliveries held locally while a plugin is disabled or unavailable expire after 24 hours.
pub(crate) const LOCAL_QUEUE_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const SEEN_RETENTION_MS: u64 = 48 * 60 * 60 * 1000;
const RETRY_DELAYS_MS: &[u64] = &[5_000, 15_000];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QueuedWebhook {
    pub(crate) seq: u64,
    pub(crate) plugin: String,
    pub(crate) webhook_id: String,
    pub(crate) delivery_id: String,
    pub(crate) headers: BTreeMap<String, String>,
    pub(crate) body: Vec<u8>,
    pub(crate) received_ms: u64,
    pub(crate) attempts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EnqueueOutcome {
    Queued,
    Duplicate,
    QueueFull,
}

pub(crate) struct WebhookStore {
    shared: Arc<Shared>,
}

impl WebhookStore {
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    /// Persists a verified webhook atomically with its `delivery_id` dedupe marker.
    /// Callers acknowledge the relay ONLY on `Queued` or `Duplicate`.
    pub(crate) fn enqueue_verified(
        &self,
        plugin: &str,
        webhook_id: &str,
        delivery_id: &str,
        headers: &BTreeMap<String, String>,
        body: &[u8],
        received_ms: u64,
    ) -> Result<EnqueueOutcome> {
        let headers_json = serde_json::to_string(headers)?;
        let now_ms = now_unix_ms();
        let entry_bytes = (headers_json.len() + body.len()) as i64;
        self.shared.store().write(|tx| {
            let seen_cutoff = sql(now_ms.saturating_sub(SEEN_RETENTION_MS));
            tx.execute("DELETE FROM plugin_webhook_seen WHERE seen_ms < ?1", [seen_cutoff])?;

            let queue_cutoff = sql(now_ms.saturating_sub(LOCAL_QUEUE_TTL_MS));
            tx.execute("DELETE FROM plugin_webhook_queue WHERE queued_ms <= ?1", [queue_cutoff])?;

            let already: Option<i64> = tx
                .query_row(
                    "SELECT 1 FROM plugin_webhook_seen WHERE plugin = ?1 AND delivery_id = ?2",
                    params![plugin, delivery_id],
                    |row| row.get(0),
                )
                .optional()?;
            if already.is_some() {
                return Ok(EnqueueOutcome::Duplicate);
            }

            let (count, total_bytes): (i64, i64) = tx.query_row(
                "SELECT COUNT(*), COALESCE(SUM(LENGTH(headers_json) + LENGTH(body)), 0)
                 FROM plugin_webhook_queue WHERE plugin = ?1",
                [plugin],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if count >= MAX_STORED_PER_PLUGIN || total_bytes.saturating_add(entry_bytes) > MAX_STORED_BYTES_PER_PLUGIN {
                return Ok(EnqueueOutcome::QueueFull);
            }

            tx.execute(
                "INSERT INTO plugin_webhook_seen (plugin, delivery_id, seen_ms) VALUES (?1, ?2, ?3)",
                params![plugin, delivery_id, sql(now_ms)],
            )?;
            tx.execute(
                "INSERT INTO plugin_webhook_queue
                    (plugin, webhook_id, delivery_id, headers_json, body, received_ms, attempts, next_try_ms, queued_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, 0, ?7)",
                params![plugin, webhook_id, delivery_id, headers_json, body, sql(received_ms), sql(now_ms)],
            )?;
            Ok(EnqueueOutcome::Queued)
        })
    }

    /// Drops locally queued rows older than [`LOCAL_QUEUE_TTL_MS`], returning how many were removed.
    pub(crate) fn prune_expired(&self, now_ms: u64) -> Result<usize> {
        let cutoff = sql(now_ms.saturating_sub(LOCAL_QUEUE_TTL_MS));
        self.shared.store().write(|tx| {
            let removed = tx.execute("DELETE FROM plugin_webhook_queue WHERE queued_ms <= ?1", [cutoff])?;
            Ok(removed)
        })
    }

    /// Lists distinct plugins currently holding at least one queued delivery.
    pub(crate) fn queued_plugins(&self) -> Result<Vec<String>> {
        self.shared.store().read(|conn| {
            let mut stmt = conn.prepare("SELECT DISTINCT plugin FROM plugin_webhook_queue ORDER BY plugin ASC")?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row?);
            }
            Ok(out)
        })
    }

    /// Returns the oldest queued delivery for `plugin` (strict FIFO by `seq ASC`) together with
    /// its scheduled `next_try_ms`, so later webhooks never overtake an earlier one that is
    /// waiting for retry or circuit-breaker cooldown.
    pub(crate) fn oldest_for_plugin(&self, plugin: &str) -> Result<Option<(QueuedWebhook, u64)>> {
        self.shared.store().read(|conn| {
            conn.query_row(
                "SELECT seq, plugin, webhook_id, delivery_id, headers_json, body, received_ms, attempts, next_try_ms
                 FROM plugin_webhook_queue
                 WHERE plugin = ?1
                 ORDER BY seq ASC
                 LIMIT 1",
                [plugin],
                |row| {
                    let item = row_to_queued(row)?;
                    let next_try_ms = row.get::<_, i64>(8)?.max(0) as u64;
                    Ok((item, next_try_ms))
                },
            )
            .optional()
            .map_err(Into::into)
        })
    }

    #[cfg(test)]
    pub(crate) fn next_due(&self, now_ms: u64) -> Result<Option<QueuedWebhook>> {
        self.shared.store().read(|conn| {
            conn.query_row(
                "SELECT seq, plugin, webhook_id, delivery_id, headers_json, body, received_ms, attempts
                 FROM plugin_webhook_queue
                 WHERE next_try_ms <= ?1
                 ORDER BY next_try_ms ASC, seq ASC
                 LIMIT 1",
                [sql(now_ms)],
                row_to_queued,
            )
            .optional()
            .map_err(Into::into)
        })
    }

    pub(crate) fn mark_done(&self, seq: u64) -> Result<()> {
        self.shared.store().write(|tx| {
            tx.execute("DELETE FROM plugin_webhook_queue WHERE seq = ?1", [sql(seq)])?;
            Ok(())
        })
    }

    /// Records a failed delivery attempt. Drops the item after [`MAX_WEBHOOK_ATTEMPTS`] tries.
    /// Returns `true` when dropped permanently.
    pub(crate) fn mark_failed(&self, seq: u64, now_ms: u64) -> Result<bool> {
        self.shared.store().write(|tx| {
            let cur: Option<i64> = tx
                .query_row("SELECT attempts FROM plugin_webhook_queue WHERE seq = ?1", [sql(seq)], |row| row.get(0))
                .optional()?;
            let Some(cur) = cur else { return Ok(true) };
            let next_attempts = cur.saturating_add(1) as u32;
            if next_attempts >= MAX_WEBHOOK_ATTEMPTS {
                tx.execute("DELETE FROM plugin_webhook_queue WHERE seq = ?1", [sql(seq)])?;
                return Ok(true);
            }
            let delay = RETRY_DELAYS_MS
                .get((next_attempts - 1) as usize)
                .copied()
                .unwrap_or(*RETRY_DELAYS_MS.last().unwrap_or(&15_000));
            tx.execute(
                "UPDATE plugin_webhook_queue SET attempts = ?1, next_try_ms = ?2 WHERE seq = ?3",
                params![next_attempts as i64, sql(now_ms.saturating_add(delay)), sql(seq)],
            )?;
            Ok(false)
        })
    }

    pub(crate) fn defer_until(&self, seq: u64, next_try_ms: u64) -> Result<()> {
        self.shared.store().write(|tx| {
            tx.execute(
                "UPDATE plugin_webhook_queue SET next_try_ms = ?1 WHERE seq = ?2",
                params![sql(next_try_ms), sql(seq)],
            )?;
            Ok(())
        })
    }

    pub(crate) fn wake_plugin(&self, plugin: &str) {
        let _ = self.shared.store().write(|tx| {
            tx.execute("UPDATE plugin_webhook_queue SET next_try_ms = 0 WHERE plugin = ?1", [plugin])?;
            Ok(())
        });
    }

    pub(crate) fn forget_plugin(&self, plugin: &str) {
        let _ = self.shared.store().write(|tx| {
            tx.execute("DELETE FROM plugin_webhook_queue WHERE plugin = ?1", [plugin])?;
            tx.execute("DELETE FROM plugin_webhook_seen WHERE plugin = ?1", [plugin])?;
            Ok(())
        });
    }
}

fn row_to_queued(row: &rusqlite::Row<'_>) -> rusqlite::Result<QueuedWebhook> {
    let headers_raw: String = row.get(4)?;
    let headers: BTreeMap<String, String> = serde_json::from_str(&headers_raw).unwrap_or_default();
    Ok(QueuedWebhook {
        seq: row.get::<_, i64>(0)?.max(0) as u64,
        plugin: row.get(1)?,
        webhook_id: row.get(2)?,
        delivery_id: row.get(3)?,
        headers,
        body: row.get(5)?,
        received_ms: row.get::<_, i64>(6)?.max(0) as u64,
        attempts: row.get::<_, i64>(7)?.max(0) as u32,
    })
}

fn sql(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}
