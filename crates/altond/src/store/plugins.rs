use alton_proto::{Event, MAX_PLUGIN_LINKS_PER_SESSION, PluginLink, SessionId};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Store, Timed, add, changed, now_ms, row};

const IDLE_MAX_OUTBOX_ROWS: i64 = 1_000;
const HARD_MAX_OUTBOX_ROWS: i64 = 10_000;

fn clamp_i64(val: u64) -> i64 {
    i64::try_from(val).unwrap_or(i64::MAX)
}

/// One durable post-hook event persisted in `plugin_outbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OutboxEvent {
    pub seq: u64,
    pub event: String,
    pub session: Option<SessionId>,
    pub payload: Value,
    pub at_ms: u64,
}

/// Immutable per-repository Git snapshot recorded for a completed session turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TurnCheckpoint {
    pub name: String,
    pub path: String,
    pub before: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    pub files: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
}

/// Raw persisted plugin schedule row in `plugin_schedules` (kept independent of `host::plugins`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StoredScheduleRow {
    pub plugin: String,
    pub schedule_id: String,
    pub spec_json: String,
    pub declarative: bool,
    pub next_run_ms: u64,
    pub last_run_ms: u64,
    pub last_status: String,
}

impl Store {
    /// Appends a durable plugin post-hook event to `plugin_outbox` and prunes only events already
    /// acknowledged by every active hook-subscribed plugin (subject to [`HARD_MAX_OUTBOX_ROWS`]).
    pub(crate) fn enqueue_plugin_event(
        &mut self,
        event: &str,
        session: Option<&SessionId>,
        payload: &Value,
        active_plugins: &[String],
    ) -> Result<u64> {
        let payload_text = serde_json::to_string(payload)?;
        let now = now_ms();
        let session_str = session.map(|s| s.0.as_str());
        self.db.execute(
            "INSERT INTO plugin_outbox (event, session_id, payload, at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![event, session_str, payload_text, now],
        )?;
        let seq = self.db.last_insert_rowid().max(0) as u64;
        self.prune_plugin_outbox(active_plugins);
        Ok(seq)
    }

    fn prune_plugin_outbox(&mut self, active_plugins: &[String]) {
        if active_plugins.is_empty() {
            let _ = self.db.execute(
                "DELETE FROM plugin_outbox
                 WHERE seq <= COALESCE((
                     SELECT seq FROM plugin_outbox ORDER BY seq DESC LIMIT 1 OFFSET ?1
                 ), -1)",
                [IDLE_MAX_OUTBOX_ROWS],
            );
            return;
        }
        let mut min_cursor: Option<i64> = None;
        for plugin in active_plugins {
            let cur: i64 = self
                .db
                .query_row("SELECT last_seq FROM plugin_cursors WHERE plugin = ?1", [plugin], |r| r.get(0))
                .optional()
                .ok()
                .flatten()
                .unwrap_or(0);
            min_cursor = Some(min_cursor.map_or(cur, |m| m.min(cur)));
        }
        if let Some(acked_floor) = min_cursor {
            let _ = self.db.execute("DELETE FROM plugin_outbox WHERE seq <= ?1", [acked_floor]);
        }
        let _ = self.db.execute(
            "DELETE FROM plugin_outbox
             WHERE seq <= COALESCE((
                 SELECT seq FROM plugin_outbox ORDER BY seq DESC LIMIT 1 OFFSET ?1
             ), -1)",
            [HARD_MAX_OUTBOX_ROWS],
        );
    }

    /// Seeds `plugin`'s cursor to the current outbox head if no cursor row exists yet.
    pub(crate) fn ensure_plugin_cursor(&mut self, plugin: &str) -> Result<u64> {
        let head: i64 =
            self.db.query_row("SELECT COALESCE(MAX(seq), 0) FROM plugin_outbox", [], |r| r.get(0)).unwrap_or(0);
        let now = now_ms();
        self.db.execute(
            "INSERT INTO plugin_cursors (plugin, last_seq, failed_seq, failed_attempts, updated_ms)
             VALUES (?1, ?2, 0, 0, ?3)
             ON CONFLICT(plugin) DO NOTHING",
            params![plugin, head, now],
        )?;
        let cur: i64 = self
            .db
            .query_row("SELECT last_seq FROM plugin_cursors WHERE plugin = ?1", [plugin], |r| r.get(0))
            .optional()?
            .unwrap_or(head);
        Ok(cur.max(0) as u64)
    }

    /// Advances `plugin`'s cursor to the current outbox head (used when re-enabling a disabled
    /// plugin so stale historical events accumulated while disabled are not replayed).
    pub(crate) fn reseed_plugin_cursor_to_head(&mut self, plugin: &str) -> Result<u64> {
        let head: i64 =
            self.db.query_row("SELECT COALESCE(MAX(seq), 0) FROM plugin_outbox", [], |r| r.get(0)).unwrap_or(0);
        let now = now_ms();
        self.db.execute(
            "INSERT INTO plugin_cursors (plugin, last_seq, failed_seq, failed_attempts, updated_ms)
             VALUES (?1, ?2, 0, 0, ?3)
             ON CONFLICT(plugin) DO UPDATE SET
                 last_seq = MAX(plugin_cursors.last_seq, excluded.last_seq),
                 failed_seq = 0,
                 failed_attempts = 0,
                 updated_ms = excluded.updated_ms",
            params![plugin, head, now],
        )?;
        Ok(head.max(0) as u64)
    }

    /// Reads up to `limit` unacknowledged outbox events after `plugin`'s committed `last_seq`.
    pub(crate) fn pending_plugin_events(&self, plugin: &str, limit: usize) -> Result<Vec<OutboxEvent>> {
        let last_seq: i64 = self
            .db
            .query_row("SELECT last_seq FROM plugin_cursors WHERE plugin = ?1", [plugin], |r| r.get(0))
            .optional()?
            .unwrap_or(0);
        let mut stmt = self.db.prepare(
            "SELECT seq, event, session_id, payload, at_ms
             FROM plugin_outbox
             WHERE seq > ?1
             ORDER BY seq ASC
             LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![last_seq, limit.max(1) as i64], |r| {
                let seq: i64 = r.get(0)?;
                let event: String = r.get(1)?;
                let session_raw: Option<String> = r.get(2)?;
                let payload_raw: String = r.get(3)?;
                let at_ms: i64 = r.get(4)?;
                let payload = serde_json::from_str(&payload_raw).unwrap_or(Value::Null);
                Ok(OutboxEvent {
                    seq: seq.max(0) as u64,
                    event,
                    session: session_raw.filter(|s| !s.is_empty()).map(SessionId),
                    payload,
                    at_ms: at_ms.max(0) as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Advances `plugin`'s durable cursor monotonically to at least `seq` and clears failure counts.
    pub(crate) fn ack_plugin_event(&mut self, plugin: &str, seq: u64) -> Result<()> {
        let now = now_ms();
        self.db.execute(
            "INSERT INTO plugin_cursors (plugin, last_seq, failed_seq, failed_attempts, updated_ms)
             VALUES (?1, ?2, 0, 0, ?3)
             ON CONFLICT(plugin) DO UPDATE SET
                 last_seq = MAX(plugin_cursors.last_seq, excluded.last_seq),
                 failed_seq = 0,
                 failed_attempts = 0,
                 updated_ms = excluded.updated_ms",
            params![plugin, clamp_i64(seq), now],
        )?;
        Ok(())
    }

    /// Records a failed delivery attempt on `seq` for `plugin` and returns the cumulative attempt count.
    pub(crate) fn record_plugin_event_failure(&mut self, plugin: &str, seq: u64) -> Result<u32> {
        let now = now_ms();
        self.db.execute(
            "INSERT INTO plugin_cursors (plugin, last_seq, failed_seq, failed_attempts, updated_ms)
             VALUES (?1, 0, ?2, 1, ?3)
             ON CONFLICT(plugin) DO UPDATE SET
                 failed_attempts = CASE WHEN plugin_cursors.failed_seq = ?2 THEN plugin_cursors.failed_attempts + 1 ELSE 1 END,
                 failed_seq = ?2,
                 updated_ms = ?3",
            params![plugin, clamp_i64(seq), now],
        )?;
        let attempts: i64 = self
            .db
            .query_row("SELECT failed_attempts FROM plugin_cursors WHERE plugin = ?1", [plugin], |r| r.get(0))
            .unwrap_or(1);
        Ok(attempts.max(1) as u32)
    }

    /// Deletes a removed plugin's cursor row.
    pub(crate) fn delete_plugin_cursor(&mut self, plugin: &str) -> Result<()> {
        self.db.execute("DELETE FROM plugin_cursors WHERE plugin = ?1", [plugin])?;
        Ok(())
    }

    /// Persists or clears the `origin_plugin` that started the most recent turn in `session`.
    pub(crate) fn set_session_plugin_origin(&mut self, session: &SessionId, plugin: Option<&str>) -> Result<()> {
        match plugin.map(str::trim).filter(|s| !s.is_empty()) {
            Some(plugin_id) => {
                let now = now_ms();
                self.db.execute(
                    "INSERT INTO session_plugin_origins (session_id, plugin, updated_ms)
                     VALUES (?1, ?2, ?3)
                     ON CONFLICT(session_id) DO UPDATE SET
                         plugin = excluded.plugin,
                         updated_ms = excluded.updated_ms",
                    params![session.0, plugin_id, now],
                )?;
            }
            None => {
                self.db.execute("DELETE FROM session_plugin_origins WHERE session_id = ?1", [&session.0])?;
            }
        }
        Ok(())
    }

    /// Reads the persisted `origin_plugin` for `session`, if its latest turn was started by a plugin.
    pub(crate) fn session_plugin_origin(&self, session: &SessionId) -> Result<Option<String>> {
        self.db
            .query_row("SELECT plugin FROM session_plugin_origins WHERE session_id = ?1", [&session.0], |r| r.get(0))
            .optional()
            .map_err(Into::into)
    }

    /// Reads the recorded Git before/after turn snapshots for `(session, turn)` from `turns`.
    pub(crate) fn turn_checkpoints(&self, session: &SessionId, turn: u64) -> Result<Vec<TurnCheckpoint>> {
        let id = row(session)?;
        let mut stmt = self.db.prepare(
            "SELECT name, path, before, after, files, branch, head
             FROM turns
             WHERE session_id = ?1 AND turn = ?2
             ORDER BY position ASC",
        )?;
        let rows = stmt
            .query_map(params![id, clamp_i64(turn)], |r| {
                Ok(TurnCheckpoint {
                    name: r.get(0)?,
                    path: r.get(1)?,
                    before: r.get(2)?,
                    after: r.get(3)?,
                    files: r.get::<_, i64>(4)?.max(0) as u32,
                    branch: r.get(5)?,
                    head: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Upserts a bounded `PluginLink` into `session`'s Results Tray (keeping at most
    /// [`MAX_PLUGIN_LINKS_PER_SESSION`] links, evicting oldest entries if full) and returns
    /// the updated `Event::Session`.
    pub(crate) fn upsert_plugin_link(&mut self, session: &SessionId, link: &PluginLink) -> Result<Event> {
        let sid = row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = now_ms();
        tx.execute(
            "INSERT INTO session_plugin_links
                (session_id, plugin, item_id, kind_label, title, url, canvas, linked_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT (session_id, plugin, item_id) DO UPDATE SET
                kind_label = excluded.kind_label,
                title = excluded.title,
                url = excluded.url,
                canvas = excluded.canvas,
                linked_ms = excluded.linked_ms",
            params![sid, link.plugin, link.id, link.kind_label, link.title, link.url, link.canvas, now],
        )?;
        tx.execute(
            "DELETE FROM session_plugin_links
             WHERE session_id = ?1
               AND rowid NOT IN (
                   SELECT rowid FROM session_plugin_links
                   WHERE session_id = ?1
                   ORDER BY linked_ms DESC
                   LIMIT ?2
               )",
            params![sid, MAX_PLUGIN_LINKS_PER_SESSION as i64],
        )?;
        let ev = changed(&tx, sid)?;
        tx.commit()?;
        Ok(ev)
    }

    /// Removes all `session_plugin_links` contributed by `plugin` (e.g. when disabled or removed).
    pub(crate) fn remove_plugin_links_for_plugin(&mut self, plugin: &str) -> Result<Vec<Event>> {
        let affected: Vec<i64> = {
            let mut stmt = self.db.prepare("SELECT DISTINCT session_id FROM session_plugin_links WHERE plugin = ?1")?;
            stmt.query_map([plugin], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if affected.is_empty() {
            return Ok(Vec::new());
        }
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute("DELETE FROM session_plugin_links WHERE plugin = ?1", [plugin])?;
        let mut events = Vec::with_capacity(affected.len());
        for sid in affected {
            if let Ok(ev) = changed(&tx, sid) {
                events.push(ev);
            }
        }
        tx.commit()?;
        Ok(events)
    }

    /// Appends an `Item::PluginCard` into `session`'s conversation log.
    pub(crate) fn append_plugin_card(
        &mut self,
        session: &SessionId,
        card: &alton_proto::Item,
    ) -> Result<(Timed, Event)> {
        let sid = row(session)?;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let out = add(&tx, sid, card)?;
        tx.commit()?;
        Ok(out)
    }

    /// Upserts a durable plugin schedule row into `plugin_schedules`, preserving `last_run_ms` and
    /// `last_status` when re-seeding an existing schedule with identical `spec_json`.
    pub(crate) fn upsert_plugin_schedule(
        &mut self,
        plugin: &str,
        schedule_id: &str,
        spec_json: &str,
        declarative: bool,
        next_run_ms: u64,
    ) -> Result<()> {
        self.db.execute(
            "INSERT INTO plugin_schedules (plugin, schedule_id, spec, declarative, next_run_ms)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (plugin, schedule_id) DO UPDATE SET
                spec = excluded.spec,
                declarative = excluded.declarative,
                next_run_ms = CASE
                    WHEN plugin_schedules.spec = excluded.spec THEN plugin_schedules.next_run_ms
                    ELSE excluded.next_run_ms
                END",
            params![plugin, schedule_id, spec_json, i64::from(declarative), clamp_i64(next_run_ms)],
        )?;
        Ok(())
    }

    /// Synchronizes `plugin`'s declarative schedules (`alton-plugin.json` `"schedules"`) with SQLite,
    /// removing stale declarative schedules while leaving dynamic `triggers.schedule` rows intact.
    pub(crate) fn sync_declarative_schedules(&mut self, plugin: &str, entries: &[(String, String, u64)]) -> Result<()> {
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let keep: std::collections::BTreeSet<&str> = entries.iter().map(|(id, _, _)| id.as_str()).collect();
        let existing_decl: Vec<String> = {
            let mut stmt =
                tx.prepare("SELECT schedule_id FROM plugin_schedules WHERE plugin = ?1 AND declarative = 1")?;
            stmt.query_map([plugin], |r| r.get(0))?.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for old_id in existing_decl {
            if !keep.contains(old_id.as_str()) {
                tx.execute(
                    "DELETE FROM plugin_schedules WHERE plugin = ?1 AND schedule_id = ?2",
                    params![plugin, old_id],
                )?;
            }
        }
        for (id, spec_text, next_ms) in entries {
            tx.execute(
                "INSERT INTO plugin_schedules (plugin, schedule_id, spec, declarative, next_run_ms)
                 VALUES (?1, ?2, ?3, 1, ?4)
                 ON CONFLICT (plugin, schedule_id) DO UPDATE SET
                    spec = excluded.spec,
                    declarative = 1,
                    next_run_ms = CASE
                        WHEN plugin_schedules.spec = excluded.spec THEN plugin_schedules.next_run_ms
                        ELSE excluded.next_run_ms
                    END",
                params![plugin, id, spec_text, clamp_i64(*next_ms)],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Updates `last_run_ms`, `last_status`, and advances `next_run_ms` ONLY if the schedule handler
    /// did not already reschedule `next_run_ms` away from `expected_scheduled_ms` during execution.
    pub(crate) fn update_plugin_schedule_run(
        &mut self,
        plugin: &str,
        schedule_id: &str,
        expected_scheduled_ms: u64,
        last_run_ms: u64,
        next_run_ms: u64,
        status: &str,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE plugin_schedules
             SET last_run_ms = ?3,
                 next_run_ms = CASE WHEN next_run_ms = ?4 THEN ?5 ELSE next_run_ms END,
                 last_status = ?6
             WHERE plugin = ?1 AND schedule_id = ?2",
            params![
                plugin,
                schedule_id,
                clamp_i64(last_run_ms),
                clamp_i64(expected_scheduled_ms),
                clamp_i64(next_run_ms),
                status
            ],
        )?;
        Ok(())
    }

    pub(crate) fn delete_plugin_schedule(&mut self, plugin: &str, schedule_id: &str) -> Result<bool> {
        let rows = self.db.execute(
            "DELETE FROM plugin_schedules WHERE plugin = ?1 AND schedule_id = ?2",
            params![plugin, schedule_id],
        )?;
        Ok(rows > 0)
    }

    pub(crate) fn delete_plugin_schedules_for_plugin(&mut self, plugin: &str) -> Result<()> {
        self.db.execute("DELETE FROM plugin_schedules WHERE plugin = ?1", [plugin])?;
        Ok(())
    }

    pub(crate) fn list_plugin_schedules(&self, plugin: &str) -> Result<Vec<StoredScheduleRow>> {
        let mut stmt = self.db.prepare(
            "SELECT plugin, schedule_id, spec, declarative, next_run_ms, last_run_ms, last_status
             FROM plugin_schedules
             WHERE plugin = ?1
             ORDER BY schedule_id ASC",
        )?;
        let rows = stmt.query_map([plugin], parse_schedule_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub(crate) fn due_plugin_schedules(&self, now_ms: u64) -> Result<Vec<StoredScheduleRow>> {
        let mut stmt = self.db.prepare(
            "SELECT plugin, schedule_id, spec, declarative, next_run_ms, last_run_ms, last_status
             FROM plugin_schedules
             WHERE next_run_ms <= ?1
             ORDER BY next_run_ms ASC
             LIMIT 32",
        )?;
        let rows = stmt.query_map([clamp_i64(now_ms)], parse_schedule_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }
}

fn parse_schedule_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredScheduleRow> {
    Ok(StoredScheduleRow {
        plugin: r.get(0)?,
        schedule_id: r.get(1)?,
        spec_json: r.get(2)?,
        declarative: r.get::<_, i64>(3)? != 0,
        next_run_ms: r.get::<_, i64>(4)?.max(0) as u64,
        last_run_ms: r.get::<_, i64>(5)?.max(0) as u64,
        last_status: r.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn outbox_preserves_unacked_events_past_1000_rows_and_tracks_failure_attempts() {
        let dir = std::env::temp_dir().join(format!("alton-store-outbox-{}", std::process::id()));
        let _ = std::fs::remove_file(&dir);
        let mut store = Store::open(&dir).unwrap();

        store.ack_plugin_event("alpha", 0).unwrap();
        let active = vec!["alpha".to_owned()];
        for i in 1..=1_050 {
            store
                .enqueue_plugin_event(
                    "session.turn.after",
                    Some(&SessionId("w1".into())),
                    &json!({ "turn": i }),
                    &active,
                )
                .unwrap();
        }
        // Because `alpha` is at cursor 0, seq=1 is NOT pruned despite >1000 rows!
        let first_batch = store.pending_plugin_events("alpha", 5).unwrap();
        assert_eq!(first_batch[0].seq, 1);

        // Failure tracking increments per poison event and resets on ack:
        assert_eq!(store.record_plugin_event_failure("alpha", 1).unwrap(), 1);
        assert_eq!(store.record_plugin_event_failure("alpha", 1).unwrap(), 2);
        assert_eq!(store.record_plugin_event_failure("alpha", 1).unwrap(), 3);
        store.ack_plugin_event("alpha", 1_040).unwrap();

        // Next enqueue prunes <= 1_040 cleanly:
        store.enqueue_plugin_event("ci.failed", Some(&SessionId("w1".into())), &json!({ "pr": 9 }), &active).unwrap();
        let after_prune = store.pending_plugin_events("alpha", 20).unwrap();
        assert_eq!(after_prune[0].seq, 1_041);

        // Reseed on re-enable jumps cursor to head (1_051):
        assert_eq!(store.reseed_plugin_cursor_to_head("alpha").unwrap(), 1_051);
        assert!(store.pending_plugin_events("alpha", 10).unwrap().is_empty());

        // Schedule CAS preserves handler-initiated reschedule:
        store.upsert_plugin_schedule("alpha", "s1", "{\"id\":\"s1\",\"every_secs\":60}", false, 1_000).unwrap();
        // Simulate handler rescheduling to 9_999 while trigger was running:
        store.upsert_plugin_schedule("alpha", "s1", "{\"id\":\"s1\",\"every_secs\":90}", false, 9_999).unwrap();
        store.update_plugin_schedule_run("alpha", "s1", 1_000, 1_050, 2_000, "ok").unwrap();
        let scheds = store.list_plugin_schedules("alpha").unwrap();
        assert_eq!(scheds[0].next_run_ms, 9_999, "handler reschedule must not be overwritten");

        let _ = std::fs::remove_file(&dir);
    }
}
