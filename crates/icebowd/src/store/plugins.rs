use anyhow::Result;
use icebow_proto::{Event, MAX_PLUGIN_LINKS_PER_SESSION, PluginLink, SessionId};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::{Store, Timed, add, changed, immediate_tx, now_ms};

fn clamp_i64(val: u64) -> i64 {
    i64::try_from(val).unwrap_or(i64::MAX)
}

fn turn_checkpoint_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<TurnCheckpoint> {
    Ok(TurnCheckpoint {
        name: r.get(0)?,
        path: r.get(1)?,
        before: r.get(2)?,
        after: r.get(3)?,
        files: r.get::<_, i64>(4)?.max(0) as u32,
        branch: r.get(5)?,
        head: r.get(6)?,
    })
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

impl Store {
    /// Persists or clears the `origin_plugin` (and optional opaque per-turn routing `meta` JSON)
    /// that started the most recent turn in `session`.
    pub(crate) fn set_session_plugin_origin(
        &mut self,
        session: &SessionId,
        plugin: Option<&str>,
        meta: Option<&serde_json::Value>,
    ) -> Result<()> {
        match plugin.map(str::trim).filter(|s| !s.is_empty()) {
            Some(plugin_id) => {
                let now = now_ms();
                let meta_json = meta.filter(|v| !v.is_null()).map(serde_json::to_string).transpose()?;
                self.db.execute(
                    "INSERT INTO session_plugin_origins (session_id, plugin, meta, updated_ms)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(session_id) DO UPDATE SET
                         plugin = excluded.plugin,
                         meta = excluded.meta,
                         updated_ms = excluded.updated_ms",
                    params![session.0, plugin_id, meta_json, now],
                )?;
            }
            None => {
                self.db.execute("DELETE FROM session_plugin_origins WHERE session_id = ?1", [&session.0])?;
            }
        }
        Ok(())
    }

    /// Reads the persisted `(origin_plugin, origin_meta)` for `session`, if its latest turn was
    /// started by a plugin.
    pub(crate) fn session_plugin_origin(
        &self,
        session: &SessionId,
    ) -> Result<Option<(String, Option<serde_json::Value>)>> {
        let row: Option<(String, Option<String>)> = self
            .db
            .query_row("SELECT plugin, meta FROM session_plugin_origins WHERE session_id = ?1", [&session.0], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .optional()?;
        Ok(row.map(|(plugin, meta_raw)| {
            let meta = meta_raw.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            (plugin, meta)
        }))
    }

    /// Reads the recorded Git before/after turn snapshots for `(session, turn)` from `turns`.
    pub(crate) fn turn_checkpoints(&self, session: &SessionId, turn: u64) -> Result<Vec<TurnCheckpoint>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut stmt = self.db.prepare(
            "SELECT name, path, before, after, files, branch, head
             FROM turns
             WHERE session_id = ?1 AND turn = ?2
             ORDER BY position ASC",
        )?;
        let rows = stmt
            .query_map(params![id, clamp_i64(turn)], turn_checkpoint_from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Upserts a bounded `PluginLink` into `session`'s Results Tray (keeping at most
    /// [`MAX_PLUGIN_LINKS_PER_SESSION`] links, evicting oldest entries if full) and returns
    /// the updated `Event::Session`.
    pub(crate) fn upsert_plugin_link(&mut self, session: &SessionId, link: &PluginLink) -> Result<Event> {
        let sid = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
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
        let tx = immediate_tx(&mut self.db)?;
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

    /// Refuses a press of a card's action that its plugin should not get, going by the card as it
    /// stands in `session` (see [`icebow_proto::check_card_action`]).
    pub(crate) fn check_card_action(
        &self,
        session: &SessionId,
        plugin: &str,
        card_id: &str,
        action_id: &str,
        payload: &serde_json::Value,
    ) -> Result<()> {
        let sid = self.row(session)?;
        let mut newest = self.db.prepare(
            "SELECT body FROM items WHERE session_id = ?1 AND instr(body, '\"card_id\"') > 0 ORDER BY seq DESC",
        )?;
        let mut rows = newest.query(params![sid])?;
        while let Some(row) = rows.next()? {
            let body: String = row.get(0)?;
            let Ok(icebow_proto::Item::PluginCard { plugin: by, card_id: id, blocks, actions, .. }) =
                serde_json::from_str(&body)
            else {
                continue;
            };
            if by == plugin && id == card_id {
                return icebow_proto::check_card_action(&blocks, &actions, action_id, payload)
                    .map_err(anyhow::Error::msg);
            }
        }
        Ok(())
    }

    /// Appends an `Item::PluginCard` into `session`'s conversation log.
    pub(crate) fn append_plugin_card(
        &mut self,
        session: &SessionId,
        card: &icebow_proto::Item,
    ) -> Result<(Timed, Event)> {
        let sid = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
        let out = add(&tx, sid, card)?;
        tx.commit()?;
        Ok(out)
    }
}
