//! A session, from its beginning until it is deleted: its turns, what is said in them, and how they end.

mod about;
mod asking;
mod beginning;
mod children;
mod clearing;
mod held;
mod intelligence;
mod points;
mod settling;
mod steers;
mod timeline;
mod turns;
mod working;

use anyhow::Result;
use icebow_proto::{Event, Item, SessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::de::DeserializeOwned;

pub(crate) use self::{
    asking::Then,
    beginning::Taken,
    clearing::ClearArchivedResult,
    held::Begun,
    settling::Interrupted,
    turns::{Landing, Left, LeftOver},
    working::WakeKind,
};
use super::{
    Store,
    items::{Timed, put, seq},
    summaries::changed,
};

impl Store {
    /// Keeps `value` in a `column` of the session's own row, and tells of it where that changed.
    fn keep_column(&mut self, session: &SessionId, name: &str, value: Option<&str>) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        // Most often nothing did, and then nothing has to wait to write.
        if Self::column(&self.db, id, name)?.as_deref() == value {
            return Ok(None);
        }
        self.change(session, |tx, id| {
            let keep = format!("UPDATE sessions SET {name} = ?2 WHERE id = ?1 AND {name} IS NOT ?2");
            Ok(tx.prepare_cached(&keep)?.execute(params![id, value])? > 0)
        })
    }

    /// Adds `item` to the end of a session, whatever state it is in.
    pub(in crate::store) fn add(tx: &Transaction<'_>, id: i64, item: &Item) -> Result<(Timed, Event)> {
        let timed = Self::put_last(tx, id, item)?;
        Ok((timed, changed(tx, id)?))
    }

    fn put_last(tx: &Transaction<'_>, id: i64, item: &Item) -> Result<Timed> {
        let mut next = tx.prepare_cached("UPDATE sessions SET items = items + 1 WHERE id = ?1 RETURNING items")?;
        put(tx, id, next.query_row([id], seq)?, item)
    }

    /// What a session's own row has in `column`.
    fn column(db: &Connection, id: i64, column: &str) -> Result<Option<String>> {
        let mut of = db.prepare_cached(&format!("SELECT {column} FROM sessions WHERE id = ?1"))?;
        Ok(of.query_row([id], |row| row.get(0)).optional()?.flatten())
    }

    fn json_column<T: DeserializeOwned + Default>(db: &Connection, id: i64, name: &str) -> Result<T> {
        Ok(Self::column(db, id, name)?.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default())
    }
}
