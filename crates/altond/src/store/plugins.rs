use alton_proto::{Event, MAX_PLUGIN_LINKS_PER_SESSION, PluginLink, SessionId};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Store, Timed, add, changed, now_ms, row};

const MAX_OUTBOX_ROWS: i64 = 1_000;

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
    /// Appends a durable plugin post-hook event to `plugin_outbox` and prunes old entries past
    /// [`MAX_OUTBOX_ROWS`]. Returns the assigned monotonic `seq`.
    pub(crate) fn enqueue_plugin_event(
        &mut self,
        event: &str,
        session: Option<&SessionId>,
        payload: &Value,
    ) -> Result<u64> {
        let payload_text = serde_json::to_string(payload)?;
        let now = now_ms();
        let session_str = session.map(|s| s.0.as_str());
        self.db.execute(
            "INSERT INTO plugin_outbox (event, session_id, payload, at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![event, session_str, payload_text, now],
        )?;
        let seq = self.db.last_insert_rowid().max(0) as u64;
        let _ = self.db.execute(
            "DELETE FROM plugin_outbox
             WHERE seq <= COALESCE((
                 SELECT seq FROM plugin_outbox ORDER BY seq DESC LIMIT 1 OFFSET ?1
             ), -1)",
            [MAX_OUTBOX_ROWS],
        );
        Ok(seq)
    }

    /// Seeds `plugin`'s cursor to the current outbox head if no cursor row exists yet, so newly
    /// installed plugins only receive events from installation onward while restarted plugins
    /// keep their existing cursor and replay missed events.
    pub(crate) fn ensure_plugin_cursor(&mut self, plugin: &str) -> Result<u64> {
        let head: i64 =
            self.db.query_row("SELECT COALESCE(MAX(seq), 0) FROM plugin_outbox", [], |r| r.get(0)).unwrap_or(0);
        let now = now_ms();
        self.db.execute(
            "INSERT INTO plugin_cursors (plugin, last_seq, updated_ms)
             VALUES (?1, ?2, ?3)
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

    /// Advances `plugin`'s durable cursor monotonically to at least `seq`.
    pub(crate) fn ack_plugin_event(&mut self, plugin: &str, seq: u64) -> Result<()> {
        let now = now_ms();
        self.db.execute(
            "INSERT INTO plugin_cursors (plugin, last_seq, updated_ms)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(plugin) DO UPDATE SET
                 last_seq = MAX(plugin_cursors.last_seq, excluded.last_seq),
                 updated_ms = excluded.updated_ms",
            params![plugin, seq as i64, now],
        )?;
        Ok(())
    }

    /// Deletes a removed plugin's cursor row.
    pub(crate) fn delete_plugin_cursor(&mut self, plugin: &str) -> Result<()> {
        self.db.execute("DELETE FROM plugin_cursors WHERE plugin = ?1", [plugin])?;
        Ok(())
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
            .query_map(params![id, turn as i64], |r| {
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
            params![plugin, schedule_id, spec_json, i64::from(declarative), next_run_ms as i64],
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
                params![plugin, id, spec_text, *next_ms as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn update_plugin_schedule_run(
        &mut self,
        plugin: &str,
        schedule_id: &str,
        last_run_ms: u64,
        next_run_ms: u64,
        status: &str,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE plugin_schedules
             SET last_run_ms = ?3, next_run_ms = ?4, last_status = ?5
             WHERE plugin = ?1 AND schedule_id = ?2",
            params![plugin, schedule_id, last_run_ms as i64, next_run_ms as i64, status],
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
        let rows = stmt.query_map([now_ms as i64], parse_schedule_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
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
    fn outbox_persists_events_tracks_per_plugin_cursors_and_seeds_new_plugins_at_head() {
        let dir = std::env::temp_dir().join(format!("alton-store-outbox-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = Store::open(&dir).unwrap();

        let s1 = store
            .enqueue_plugin_event("session.turn.after", Some(&SessionId("w1".into())), &json!({ "turn": 1 }))
            .unwrap();
        assert_eq!(s1, 1);

        // Plugin `alpha` registered at seq=0 (explicit ack/init before event) vs `beta` seeded at head.
        store.ack_plugin_event("alpha", 0).unwrap();
        let seeded_beta = store.ensure_plugin_cursor("beta").unwrap();
        assert_eq!(seeded_beta, 1);

        let s2 = store.enqueue_plugin_event("ci.failed", Some(&SessionId("w1".into())), &json!({ "pr": 9 })).unwrap();
        assert_eq!(s2, 2);

        // `alpha` sees both 1 and 2; `beta` only sees 2 (arrived after install).
        let alpha_pending = store.pending_plugin_events("alpha", 10).unwrap();
        assert_eq!(alpha_pending.len(), 2);
        assert_eq!(alpha_pending[0].event, "session.turn.after");
        assert_eq!(alpha_pending[1].event, "ci.failed");

        let beta_pending = store.pending_plugin_events("beta", 10).unwrap();
        assert_eq!(beta_pending.len(), 1);
        assert_eq!(beta_pending[0].seq, 2);

        store.ack_plugin_event("alpha", 1).unwrap();
        assert_eq!(store.pending_plugin_events("alpha", 10).unwrap().len(), 1);

        // Reopening SQLite preserves durable cursors across daemon restarts.
        drop(store);
        let mut reopened = Store::open(&dir).unwrap();
        assert_eq!(reopened.ensure_plugin_cursor("alpha").unwrap(), 1);
        assert_eq!(reopened.pending_plugin_events("alpha", 10).unwrap()[0].seq, 2);

        reopened.delete_plugin_cursor("alpha").unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
