//! Sessions brought in from the agents' own apps, and what is said in them there later.

use std::collections::{HashMap, HashSet};

use anyhow::Result;
use icebow_proto::{Event, Item, Seq, SessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use super::{Store, Timed, alloc_public_id, changed, push_agent, seq};

/// A session an agent's own app kept, to bring into Icebow as it stands there.
pub(crate) struct Brought<'a> {
    pub title: &'a str,
    /// The agent's name, and the id of the one that takes it up again.
    pub agent: &'a str,
    pub choice: &'a str,
    pub agent_session: &'a str,
    /// The project it worked in: its name and path.
    pub project: (&'a str, &'a str),
    pub said: &'a [(u64, Item)],
    /// How many turns it had, and what to show under its title.
    pub turns: i64,
    pub says: &'a str,
    pub begun_ms: u64,
    pub touched_ms: u64,
    /// Whether it is past work, which rests settled, or news, which rests done.
    pub settled: bool,
}

/// A session brought in that its own app may have gone on with, while Icebow has not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Grown {
    pub session: SessionId,
    pub said: usize,
    pub touched_ms: u64,
}

impl Store {
    pub(crate) fn agent_sessions(&self) -> Result<HashMap<String, Option<Grown>>> {
        query_agent_sessions(&self.db)
    }

    /// When things were said in the sessions that go on in an agent and began at one of `times`,
    /// by when each began.
    pub(crate) fn said_in_those_begun(&self, times: &HashSet<u64>) -> Result<HashMap<u64, HashSet<u64>>> {
        query_said_in_those_begun(&self.db, times)
    }

    pub(crate) fn bring_in(&mut self, brought: &Brought<'_>) -> Result<Event> {
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let id = insert_brought_session(&tx, brought)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    pub(crate) fn bring_more(
        &mut self,
        session: &SessionId,
        more: &[(u64, Item)],
        (turns, says): (i64, &str),
        touched_ms: u64,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let Some(put) = grow_brought_session(&tx, id, more, turns, says, touched_ms)? else {
            return Ok(None);
        };
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((put, event)))
    }
}

fn query_agent_sessions(db: &Connection) -> Result<HashMap<String, Option<Grown>>> {
    let mut of = db.prepare(
        "SELECT s.agent_session, COALESCE(s.public_id, 'w' || s.id), b.said, b.touched_ms,
                b.session_id IS NOT NULL AND s.turns = b.turns AND s.state IN ('done', 'stopped')
         FROM sessions AS s LEFT JOIN brought AS b ON b.session_id = s.id WHERE s.agent_session IS NOT NULL",
    )?;
    let known = of.query_map([], parse_agent_session_row)?;
    Ok(known.collect::<rusqlite::Result<_>>()?)
}

fn query_said_in_those_begun(db: &Connection, times: &HashSet<u64>) -> Result<HashMap<u64, HashSet<u64>>> {
    let mut said: HashMap<u64, HashSet<u64>> = HashMap::new();
    if times.is_empty() {
        return Ok(said);
    }
    let mut all = db.prepare("SELECT id, created_ms FROM sessions WHERE agent_session IS NOT NULL")?;
    let all = all.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)? as u64)))?;
    let begun: Vec<(i64, u64)> =
        all.filter(|row| row.as_ref().map_or(true, |(_, at)| times.contains(at))).collect::<rusqlite::Result<_>>()?;
    let mut items = db.prepare("SELECT at_ms FROM items WHERE session_id = ?1")?;
    for (id, at) in begun {
        let when = items.query_map([id], |row| Ok(row.get::<_, i64>(0)? as u64))?;
        let of = said.entry(at).or_default();
        for one in when {
            of.insert(one?);
        }
    }
    Ok(said)
}

fn parse_agent_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Option<Grown>)> {
    let theirs: bool = row.get(4)?;
    let grown = theirs
        .then(|| {
            Ok::<_, rusqlite::Error>(Grown {
                session: SessionId(row.get(1)?),
                said: row.get::<_, i64>(2)? as usize,
                touched_ms: row.get::<_, i64>(3)? as u64,
            })
        })
        .transpose()?;
    Ok((row.get::<_, String>(0)?, grown))
}

fn insert_brought_session(tx: &Transaction<'_>, brought: &Brought<'_>) -> Result<i64> {
    let turns = brought.turns;
    let agents = serde_json::to_string(&push_agent(Vec::new(), brought.agent))?;
    let public_id = alloc_public_id(tx)?;
    tx.execute(
        "INSERT INTO sessions (public_id, title, asked, state, says, updated_ms, items, agent_session, settled, settled_turns,
                               turns, agent, agents, since_ms, agent_choice, created_ms)
         VALUES (?12, ?1, ?1, 'done', ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?3, ?10, ?11)",
        params![
            brought.title,
            brought.says,
            brought.touched_ms as i64,
            brought.said.len() as i64,
            brought.agent_session,
            brought.settled,
            turns,
            brought.agent,
            agents,
            brought.choice,
            brought.begun_ms as i64,
            public_id.0,
        ],
    )?;
    let id = tx.last_insert_rowid();
    let (name, path) = brought.project;
    tx.execute(
        "INSERT INTO session_projects (session_id, position, name, path, made) VALUES (?1, 0, ?2, ?3, 0)",
        params![id, name, path],
    )?;
    put_said(tx, id, 0, brought.said)?;
    tx.execute(
        "INSERT INTO brought (session_id, said, turns, touched_ms) VALUES (?1, ?2, ?3, ?4)",
        params![id, brought.said.len() as i64, turns, brought.touched_ms as i64],
    )?;
    Ok(id)
}

fn grow_brought_session(
    tx: &Transaction<'_>,
    id: i64,
    more: &[(u64, Item)],
    turns: i64,
    says: &str,
    touched_ms: u64,
) -> Result<Option<Vec<Timed>>> {
    let grew = tx
        .query_row(
            "UPDATE sessions SET items = items + ?2, turns = turns + ?3, settled = 0, settled_turns = turns + ?3,
                    archived = 0, updated_ms = ?4, since_ms = ?4, says = coalesce(nullif(?5, ''), says)
             WHERE id = ?1 AND state NOT IN ('running', 'waiting')
               AND turns = (SELECT turns FROM brought WHERE session_id = ?1)
             RETURNING items - ?2",
            params![id, more.len() as i64, turns, touched_ms as i64, says],
            seq,
        )
        .optional()?;
    let Some(from) = grew else { return Ok(None) };
    let put = put_said(tx, id, from.0, more)?;
    tx.execute(
        "UPDATE brought SET said = said + ?2, turns = turns + ?3, touched_ms = ?4 WHERE session_id = ?1",
        params![id, more.len() as i64, turns, touched_ms as i64],
    )?;
    Ok(Some(put))
}

/// Puts what was said at the places after `from`, each at the time it was said.
fn put_said(tx: &Transaction<'_>, id: i64, from: u64, said: &[(u64, Item)]) -> Result<Vec<Timed>> {
    let mut put = Vec::with_capacity(said.len());
    for (n, (at, item)) in said.iter().enumerate() {
        let place = Seq(from + n as u64 + 1);
        tx.execute(
            "INSERT INTO items (session_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, place.0 as i64, serde_json::to_string(item)?, *at as i64],
        )?;
        put.push(Timed { seq: place, at: *at, item: item.clone() });
    }
    Ok(put)
}
