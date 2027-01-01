//! What the person says while a turn runs.

use anyhow::{Result, bail};
use icebow_proto::{Event, Item, Seq, SessionId, StepKind, StepStatus};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::store::{
    Store,
    database::immediate_tx,
    items::{self, Timed, put, seq},
    now_ms,
    summaries::changed,
};

impl Store {
    pub(crate) fn steer(
        &mut self,
        session: &SessionId,
        before: Option<&Item>,
        said: &Item,
        hops: u32,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        self.steer_with_queue(session, before, said.clone(), hops, None)
    }

    pub(crate) fn steer_held(
        &mut self,
        session: &SessionId,
        before: Option<&Item>,
        said: Item,
        hops: u32,
        queued: &str,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        self.steer_with_queue(session, before, said, hops, Some(queued))
    }

    /// Mid-turn human steers that have not yet received a post-step reply or completed turn.
    pub(crate) fn unanswered_steers(&self, session: &SessionId) -> Result<Vec<Timed>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut stmt = self.db.prepare_cached(
            "SELECT i.seq, i.at_ms, i.body
             FROM session_steers s
             JOIN items i ON i.session_id = s.session_id AND i.seq = s.seq
             WHERE s.session_id = ?1
             ORDER BY s.seq",
        )?;
        let rows = stmt.query_map([id], items::timed)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Leaves the steers not answered yet to the next turn of `session`, as the one that just began is not
    /// told of them: nothing it says answers them.
    pub(crate) fn owe_steers(&mut self, session: &SessionId) -> Result<()> {
        let Some(id) = self.lookup_row(session)? else { return Ok(()) };
        self.db.execute("UPDATE session_steers SET saw_step_done = 2 WHERE session_id = ?1", [id])?;
        Ok(())
    }

    /// Whether a mid-turn human steer arrived in the current turn before any tool step finished.
    pub(crate) fn has_pending_user_steer(&self, session: &SessionId) -> Result<bool> {
        let Some(id) = self.lookup_row(session)? else { return Ok(false) };
        let found: i64 = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_steers WHERE session_id = ?1 AND saw_step_done = 0)",
            [id],
            |r| r.get(0),
        )?;
        Ok(found != 0)
    }

    fn steer_with_queue(
        &mut self,
        session: &SessionId,
        before: Option<&Item>,
        said: Item,
        hops: u32,
        queued: Option<&str>,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let Some(recorded) = Self::record_steered_items(&tx, id, before, said, hops, queued)? else { return Ok(None) };
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((recorded, event)))
    }

    fn record_steered_items(
        tx: &Transaction<'_>,
        id: i64,
        before: Option<&Item>,
        mut said: Item,
        hops: u32,
        queued: Option<&str>,
    ) -> Result<Option<Vec<Timed>>> {
        let mut held_after = None;
        if let Some(queued) = queued {
            let mut held = Self::held_in(tx, id)?;
            if held.first().and_then(|entry| entry["id"].as_str()) != Some(queued) {
                return Ok(None);
            }
            held.remove(0);
            held_after = Some(held);
        }
        let added = 1 + i64::from(before.is_some());
        let sql = if queued.is_some() {
            "UPDATE sessions SET items = items + ?4, updated_ms = ?2, hops = ?3, stall_warning = NULL, title_settled = 1
             WHERE id = ?1 AND state = 'running' RETURNING items, turns"
        } else {
            "UPDATE sessions SET items = items + ?4, updated_ms = ?2, hops = ?3, stall_warning = NULL, title_settled = 1
             WHERE id = ?1 AND state IN ('running', 'waiting') RETURNING items, turns"
        };
        let updated: Option<(Seq, i64)> =
            tx.query_row(sql, params![id, now_ms(), hops, added], |row| Ok((seq(row)?, row.get(1)?))).optional()?;
        let Some((place, turn)) = updated else { return Ok(None) };
        if let (Some(queued), Some(held)) = (queued, held_after) {
            let Item::Said { delivery, .. } = &mut said else { bail!("Only a message can leave the queue.") };
            *delivery = Some(icebow_proto::Delivery { held: queued.to_owned(), turn: turn as u64 });
            Self::write_held(tx, id, &held)?;
        }
        let mut recorded = Vec::with_capacity(added as usize);
        if let Some(before) = before {
            recorded.push(put(tx, id, Seq(place.0 - 1), before)?);
        }
        recorded.push(put(tx, id, place, &said)?);
        if matches!(&said, Item::Said { from: None, .. }) {
            tx.execute(
                "INSERT OR IGNORE INTO session_steers (session_id, seq, saw_step_done) VALUES (?1, ?2, 0)",
                params![id, place.0 as i64],
            )?;
        }
        Ok(Some(recorded))
    }

    /// Advances mid-turn steer tracking as the agent finishes steps and emits post-step responses. Those left
    /// to the next turn (`owe_steers`) wait for it.
    pub(super) fn advance_session_steers(tx: &Transaction<'_>, id: i64, place: Seq, item: &Item) -> Result<()> {
        match item {
            Item::Step { moment: false, detail: Some(detail), .. }
                if matches!(detail.status, StepStatus::Done | StepStatus::Failed)
                    && detail.kind != Some(StepKind::Subagent) =>
            {
                tx.execute(
                    "UPDATE session_steers SET saw_step_done = 1 WHERE session_id = ?1 AND seq < ?2 AND saw_step_done = 0",
                    params![id, place.0 as i64],
                )?;
            }
            Item::Note { text } if !text.trim().is_empty() => {
                tx.execute(
                    "DELETE FROM session_steers WHERE session_id = ?1 AND seq < ?2 AND saw_step_done = 1",
                    params![id, place.0 as i64],
                )?;
            }
            Item::Proposal { .. } => {
                tx.execute(
                    "DELETE FROM session_steers WHERE session_id = ?1 AND seq < ?2 AND saw_step_done = 1",
                    params![id, place.0 as i64],
                )?;
            }
            _ => {}
        }
        Ok(())
    }
}
