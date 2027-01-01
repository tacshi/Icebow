//! The messages that wait for a session's turn to end.

use anyhow::Result;
use icebow_proto::{Event, Item, SessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use crate::store::{Store, database::immediate_tx, items::Timed, now_ms, summaries::changed};

/// A turn that began, and the message that began it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Begun {
    pub turn: u64,
    pub said: u64,
}

impl Store {
    pub(crate) fn hold(&mut self, session: &SessionId, text: &str, sent: Value) -> Result<Option<(String, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let going: Option<String> = tx
            .query_row(
                "SELECT state FROM sessions WHERE id = ?1 AND (state IN ('running', 'waiting') OR id IN moving)",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        if going.is_none() {
            return Ok(None);
        }
        let mut held = Self::held_in(&tx, id)?;
        let sequence: i64 = tx.query_row("SELECT value FROM meta WHERE key = 'shell_seq'", [], |r| r.get(0))?;
        let held_id = format!("q{sequence}");
        held.push(json!({ "id": held_id, "text": text, "sent": sent }));
        let event = Self::keep_held(&tx, id, &held)?;
        tx.commit()?;
        Ok(Some((held_id, event)))
    }

    pub(crate) fn withdraw(&mut self, session: &SessionId, held: &str) -> Result<Option<(Timed, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let mut all = Self::held_in(&tx, id)?;
        let before = all.len();
        all.retain(|kept| kept["id"].as_str() != Some(held));
        if all.len() == before {
            return Ok(None);
        }
        Self::write_held(&tx, id, &all)?;
        let update = Self::add(&tx, id, &Item::Withdrawn { held: held.to_owned() })?;
        tx.commit()?;
        Ok(Some(update))
    }

    fn next_held_where(&self, session: &SessionId, state_clause: &str) -> Result<Option<Value>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let sql = format!("SELECT held FROM sessions WHERE id = ?1 AND {state_clause}");
        let held: Option<String> = self.db.query_row(&sql, [id], |row| row.get(0)).optional()?.flatten();
        Ok(held_from(held).into_iter().next())
    }

    pub(crate) fn next_held(&self, session: &SessionId) -> Result<Option<Value>> {
        self.next_held_where(session, "state NOT IN ('running', 'waiting')")
    }

    pub(crate) fn next_held_running(&self, session: &SessionId) -> Result<Option<Value>> {
        self.next_held_where(session, "state = 'running'")
    }

    pub(crate) fn held_error(
        &mut self,
        session: &SessionId,
        message: &Value,
        begun: Option<Begun>,
        why: &str,
    ) -> Result<Option<(Option<Timed>, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let mut held = Self::held_in(&tx, id)?;
        let mut rewound = None;
        if let Some(begun) = begun {
            // Its turn began, but the agent never heard it: the turn is undone and the message waits again.
            let turns: i64 = tx.query_row("SELECT turns FROM sessions WHERE id = ?1", [id], |row| row.get(0))?;
            if turns as u64 == begun.turn {
                tx.execute(
                    "UPDATE sessions
                     SET state = 'stopped',
                         says = ?2,
                         updated_ms = ?3
                     WHERE id = ?1 AND state = 'running'",
                    params![id, why, now_ms()],
                )?;
                rewound = Some(Self::put_last(&tx, id, &Item::Rewound { to: begun.said })?);
            }
            let mut message = message.clone();
            message["error"] = json!(why);
            held.insert(0, message);
        } else {
            let Some(entry) = held.iter_mut().find(|entry| entry["id"] == message["id"]) else { return Ok(None) };
            entry["error"] = json!(why);
        }
        let event = Self::keep_held(&tx, id, &held)?;
        tx.commit()?;
        Ok(Some((rewound, event)))
    }

    pub(in crate::store) fn held_in(db: &Connection, id: i64) -> Result<Vec<Value>> {
        Ok(held_from(db.query_row("SELECT held FROM sessions WHERE id = ?1", [id], |row| row.get(0))?))
    }

    fn keep_held(tx: &Transaction<'_>, id: i64, held: &[Value]) -> Result<Event> {
        Self::write_held(tx, id, held)?;
        changed(tx, id)
    }

    pub(super) fn write_held(tx: &Transaction<'_>, id: i64, held: &[Value]) -> Result<()> {
        let kept = (!held.is_empty()).then(|| serde_json::to_string(held)).transpose()?;
        tx.execute("UPDATE sessions SET held = ?2 WHERE id = ?1", params![id, kept])?;
        Ok(())
    }
}

fn held_from(kept: Option<String>) -> Vec<Value> {
    kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default()
}
