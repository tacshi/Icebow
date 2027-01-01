//! The conversation of a session as it stands, and what is added to it.

use std::collections::HashMap;

use anyhow::Result;
use icebow_proto::{Event, HandedFile, Item, Seq, SessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::store::{
    Store,
    database::immediate_tx,
    items::{self, Kind, Timed, as_it_stands, of_kinds, put, seq},
    now_ms,
    summaries::changed,
};

impl Store {
    pub(crate) fn conversation(&self, session: &SessionId) -> Result<Vec<Timed>> {
        Ok(as_it_stands(self.items_after(session, None)?))
    }

    pub(crate) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<Timed>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        items::between(&self.db, id, cursor, None)
    }

    pub(crate) fn opening(&self, session: &SessionId) -> Result<(String, Vec<HandedFile>)> {
        let id = self.row(session)?;
        let asked = Self::query_session_opening_text(&self.db, id)?;
        let attached: Vec<HandedFile> = Self::json_column(&self.db, id, "attached")?;
        let said = if attached.is_empty() { Vec::new() } else { of_kinds(&self.db, id, &[Kind::Said])? };
        Ok((asked, initial_attachments(attached, &said)))
    }

    pub(crate) fn said(&self, session: &SessionId, turn: u64) -> Result<String> {
        let id = self.row(session)?;
        let opening = Self::query_session_opening_text(&self.db, id)?;
        if turn <= 1 {
            return Ok(opening);
        }
        let live = as_it_stands(of_kinds(&self.db, id, &[Kind::Said, Kind::Message, Kind::Compacted, Kind::Rewound])?);
        let mut by_turn: HashMap<u64, Vec<String>> = HashMap::from([(1, vec![opening])]);
        let mut current_turn = 1_u64;
        let mut turn_answered = false;
        let mut last_unanswered_turn: Option<u64> = None;
        for timed in live {
            match timed.item {
                Item::Message { turn: msg_turn, .. } => {
                    if let Some(prev) = last_unanswered_turn.take()
                        && prev != msg_turn
                        && !by_turn.contains_key(&msg_turn)
                        && let Some(said) = by_turn.remove(&prev)
                    {
                        by_turn.insert(msg_turn, said);
                    }
                    current_turn = current_turn.max(msg_turn);
                    turn_answered = true;
                }
                Item::Compacted { .. } => {
                    last_unanswered_turn = None;
                    current_turn = current_turn.saturating_add(1);
                    turn_answered = true;
                }
                Item::Said { delivery, text, .. } => {
                    let target_turn = match delivery {
                        Some(d) if d.turn > 0 => {
                            current_turn = d.turn;
                            turn_answered = false;
                            last_unanswered_turn = Some(d.turn);
                            d.turn
                        }
                        _ => {
                            if turn_answered || current_turn == 1 && !by_turn.contains_key(&2) {
                                current_turn = current_turn.saturating_add(1);
                                turn_answered = false;
                            }
                            last_unanswered_turn = Some(current_turn);
                            current_turn
                        }
                    };
                    by_turn.entry(target_turn).or_default().push(text);
                }
                _ => {}
            }
        }
        if let Some(parts) = by_turn.remove(&turn) {
            return Ok(parts.join("\n\n"));
        }
        if let Some(unanswered) = last_unanswered_turn.filter(|&u| u < turn)
            && let Some(parts) = by_turn.remove(&unanswered)
        {
            return Ok(parts.join("\n\n"));
        }
        Ok(String::new())
    }

    pub(crate) fn has_human_said(&self, session: &SessionId) -> Result<bool> {
        let Some(id) = self.lookup_row(session)? else { return Ok(false) };
        let mut found = self.db.prepare_cached(
            "SELECT EXISTS (
                SELECT 1 FROM items
                WHERE session_id = ?1
                  AND substr(body, 1, 12) = '{\"item\":\"sai'
                  AND json_extract(body, '$.from') IS NULL
            )",
        )?;
        Ok(found.query_row([id], |row| row.get(0))?)
    }

    /// The pictures the steps of `session` looked at, each where it is kept.
    pub(crate) fn looked_at(&self, session: &SessionId) -> Result<Vec<HandedFile>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let pictures = of_kinds(&self.db, id, &[Kind::Picture])?.into_iter().filter_map(|timed| match timed.item {
            Item::Picture { file, .. } => Some(file),
            _ => None,
        });
        Ok(pictures.collect())
    }

    /// The steps of `session` that read a file.
    pub(crate) fn reading_steps(&self, session: &SessionId) -> Result<Vec<Timed>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        items::reading(&self.db, id)
    }

    pub(crate) fn append(
        &mut self,
        session: &SessionId,
        item: &Item,
        says: Option<&str>,
    ) -> Result<Option<(Timed, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let Some(place) = Self::bump_running_item(&tx, id, says)? else { return Ok(None) };
        let timed = put(&tx, id, place, item)?;
        Self::advance_session_steers(&tx, id, place, item)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    pub(crate) fn append_any(&mut self, session: &SessionId, item: &Item) -> Result<Option<(Timed, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let Some(place) = Self::bump_any_item(&tx, id)? else { return Ok(None) };
        let timed = put(&tx, id, place, item)?;
        Self::advance_session_steers(&tx, id, place, item)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    fn query_session_opening_text(db: &Connection, id: i64) -> Result<String> {
        let mut asked = db.prepare_cached("SELECT coalesce(asked, title) FROM sessions WHERE id = ?1")?;
        Ok(asked.query_row([id], |row| row.get(0))?)
    }

    fn bump_running_item(tx: &Transaction<'_>, id: i64, says: Option<&str>) -> Result<Option<Seq>> {
        let mut next = tx.prepare_cached(
            "UPDATE sessions SET items = items + 1, updated_ms = ?3,
                 says = CASE state WHEN 'waiting' THEN says ELSE coalesce(?2, says) END
             WHERE id = ?1 AND state IN ('running', 'waiting') RETURNING items",
        )?;
        Ok(next.query_row(params![id, says, now_ms()], seq).optional()?)
    }

    fn bump_any_item(tx: &Transaction<'_>, id: i64) -> Result<Option<Seq>> {
        let mut next =
            tx.prepare_cached("UPDATE sessions SET items = items + 1, updated_ms = ?2 WHERE id = ?1 RETURNING items")?;
        Ok(next.query_row([id, now_ms()], seq).optional()?)
    }
}

/// The files `attached` as the session began: those that were not said with a later message.
pub(super) fn initial_attachments(mut files: Vec<HandedFile>, history: &[Timed]) -> Vec<HandedFile> {
    if files.is_empty() {
        return files;
    }
    for timed in history {
        if let Item::Said { files: later, .. } = &timed.item {
            for file in later {
                if let Some(i) = files.iter().rposition(|f| f == file) {
                    files.remove(i);
                }
            }
        }
    }
    files
}
