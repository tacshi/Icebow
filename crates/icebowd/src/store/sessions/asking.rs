//! What a session asks the person, and what comes of the answer.

use anyhow::Result;
use icebow_proto::{Event, Item, Request, Seq, SessionId, StepDetail};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::store::{
    Store,
    database::immediate_tx,
    items::{Timed, put, seq},
    now_ms,
    summaries::changed,
};

/// What a session does once the person has answered what it showed.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Then<'a> {
    /// It shows what it asks next, saying these words.
    Asks(&'a Request, &'a str),
    /// Its turn goes on.
    GoesOn,
    /// It rests, saying these words.
    Rests(&'a str),
}

impl Store {
    pub(crate) fn ask(
        &mut self,
        session: &SessionId,
        request: &Request,
        says: &str,
    ) -> Result<Option<(Event, Option<String>)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let Some(said_before) = Self::enter_waiting_state(&tx, id, request, says)? else { return Ok(None) };
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((event, said_before)))
    }

    pub(crate) fn answer(
        &mut self,
        session: &SessionId,
        request: &str,
        said: &str,
        detail: Option<StepDetail>,
        then: Then<'_>,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let Some(timed) = Self::apply_request_answer(&tx, id, request, said, detail, then)? else { return Ok(None) };
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    fn enter_waiting_state(
        tx: &Transaction<'_>,
        id: i64,
        request: &Request,
        says: &str,
    ) -> Result<Option<Option<String>>> {
        let before: Option<(String, String)> = tx
            .query_row("SELECT state, says FROM sessions WHERE id = ?1 AND state IN ('running', 'done')", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let Some((state, said)) = before else { return Ok(None) };
        tx.execute(
            "UPDATE sessions SET state = 'waiting', request = ?2, says = ?3, updated_ms = ?4,
             stall_warning = NULL,
             settled = 0, settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END, archived = 0
             WHERE id = ?1",
            params![id, serde_json::to_string(request)?, says, now_ms()],
        )?;
        Ok(Some((state == "done").then_some(said)))
    }

    fn apply_request_answer(
        tx: &Transaction<'_>,
        id: i64,
        request: &str,
        said: &str,
        detail: Option<StepDetail>,
        then: Then<'_>,
    ) -> Result<Option<Vec<Timed>>> {
        let asked: Option<String> = tx
            .query_row("SELECT request FROM sessions WHERE id = ?1 AND state = 'waiting'", [id], |row| row.get(0))
            .optional()?
            .flatten();
        let Some(answered) =
            asked.and_then(|raw| serde_json::from_str::<Request>(&raw).ok()).filter(|a| a.id == request)
        else {
            return Ok(None);
        };
        let (state, next_req, says) = match then {
            Then::Asks(next, says) => ("waiting", Some(serde_json::to_string(next)?), says.to_owned()),
            Then::GoesOn => {
                let said = said.trim_end();
                let sep = if said.ends_with(['.', '?', '!']) { " " } else { ". " };
                ("running", None, format!("{said}{sep}Going on"))
            }
            Then::Rests(says) => ("done", None, says.to_owned()),
        };
        let items: Vec<Item> = answered
            .plan
            .map(|text| Item::Proposal { text })
            .into_iter()
            .chain([Item::Step { text: said.to_owned(), moment: true, detail }])
            .collect();
        let last = tx.query_row(
            "UPDATE sessions SET state = ?2, request = ?3, says = ?4, updated_ms = ?5, items = items + ?6
             WHERE id = ?1 RETURNING items",
            params![id, state, next_req, says, now_ms(), items.len() as i64],
            seq,
        )?;
        let first = last.0 + 1 - items.len() as u64;
        let timed = (first..).zip(&items).map(|(place, item)| put(tx, id, Seq(place), item)).collect::<Result<_>>()?;
        Ok(Some(timed))
    }
}
