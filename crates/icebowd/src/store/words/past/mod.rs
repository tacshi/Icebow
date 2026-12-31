//! Earlier sessions, for an agent that looks back: what was said in them, found by its words within a
//! project and read around a place in one, and what was done (`steps`).

mod scope;
mod steps;

use std::path::Path;

use anyhow::{Result, bail};
use icebow_proto::{Item, SessionId, SessionMatch};
use rusqlite::{Connection, OptionalExtension};

pub(crate) use steps::{PastChange, PastChanges, PastFailure, past_changed, past_failed};

use self::scope::{Scope, projects_of};
use super::{Manner, every_match, reader};
use crate::{
    machine::vault::hiding::without_secrets,
    store::{as_it_stands, sessions::parse_timed_item_row},
};

const EXCERPT: Manner = Manner { before: 80, after: 240, for_agent: true };
/// How many messages are read on each side of a place.
const BESIDE: usize = 3;

/// Which of the sessions here a search looks in.
#[derive(Debug, Clone, Default)]
pub(crate) struct Reach {
    /// The session that asks, whose projects are looked in unless one is named. It is left out itself, and
    /// so is the session it is a side chat of.
    pub asking: String,
    /// A project by its name or folder.
    pub project: Option<String>,
    pub since_ms: u64,
}

/// A past session as it is told of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PastSession {
    pub id: String,
    pub title: String,
    pub agent: Option<String>,
    pub projects: Vec<String>,
    /// When what was found in it happened, or else when it began.
    pub at_ms: u64,
}

/// The latest sessions something was found in, with what that is.
#[derive(Debug)]
pub(crate) struct PastFound<T> {
    pub sessions: Vec<(PastSession, T)>,
    /// How many more sessions match than are named.
    pub more: usize,
    /// Other projects with matches, by name, and in how many sessions.
    pub elsewhere: Vec<(String, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PastSaid {
    pub seq: u64,
    /// Who said it: `None` for the session's own agent.
    pub by: Option<String>,
    pub text: String,
}

#[derive(Debug)]
pub(crate) struct PastRead {
    pub session: PastSession,
    pub said: Vec<PastSaid>,
    /// The place to read next for what came before, and after.
    pub earlier: Option<u64>,
    pub later: Option<u64>,
}

/// The session `id`, unless it is not listed on its own: archived, or a side chat of another.
fn listed(db: &Connection, id: &str) -> Result<Option<(i64, PastSession, PastSaid)>> {
    let found = db.query_row(
        "SELECT id, title, agent, COALESCE(asked, title), created_ms,
                asked_by IS NULL AND started_by IS NULL FROM sessions
         WHERE COALESCE(public_id, 'w' || id) = ?1 AND archived = 0 AND role_meta IS NULL",
        [id],
        |row| {
            let by = if row.get(5)? { "the person" } else { "another agent" };
            let at_ms = row.get::<_, i64>(4)?.try_into().unwrap_or(0);
            let title = without_secrets(&row.get::<_, String>(1)?);
            let session = PastSession { id: id.to_owned(), title, agent: row.get(2)?, projects: Vec::new(), at_ms };
            let text = without_secrets(&row.get::<_, String>(3)?);
            Ok((row.get(0)?, session, PastSaid { seq: 0, by: Some(by.to_owned()), text }))
        },
    );
    Ok(found.optional()?)
}

/// The latest sessions within `reach` where every word of `query` was said in one message.
pub(crate) fn past_found(path: &Path, query: &str, reach: &Reach) -> Result<PastFound<SessionMatch>> {
    let db = reader(path)?;
    let scope = Scope::of(&db, reach)?;
    let hits = every_match(&db, query, EXCERPT)?
        .into_iter()
        .filter_map(|said| scope.hit(said.session.0.clone(), said.at_ms, said));
    scope.sift(&db, hits.collect())
}

/// What was said in `session` around the place `at`, or last in it.
pub(crate) fn past_read(path: &Path, session: &SessionId, at: Option<u64>) -> Result<PastRead> {
    let db = reader(path)?;
    let Some((row, mut told, opening)) = listed(&db, &session.0)? else {
        bail!("There is no session {} to read here.", session.0)
    };
    told.projects = projects_of(&db, &session.0)?;
    let mut of = db.prepare(
        "SELECT seq, at_ms, body FROM items INDEXED BY said_items
         WHERE substr(body, 1, 12) IN ('{\"item\":\"mes', '{\"item\":\"sai', '{\"item\":\"rew') AND session_id = ?1
         ORDER BY seq",
    )?;
    let items = of.query_map([row], parse_timed_item_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut said = vec![opening];
    for timed in as_it_stands(items) {
        let (by, text) = match timed.item {
            Item::Message { text, .. } => (None, text),
            Item::Said { text, from, .. } => (Some(from.unwrap_or_else(|| "the person".to_owned())), text),
            _ => continue,
        };
        if !text.trim().is_empty() {
            said.push(PastSaid { seq: timed.seq.0, by, text });
        }
    }
    // The nearest message at or before the place asked for, as a place may have been taken back.
    let middle = at.map_or(said.len(), |at| said.partition_point(|one| one.seq <= at)).saturating_sub(1);
    let (from, to) = (middle.saturating_sub(BESIDE), (middle + BESIDE + 1).min(said.len()));
    let earlier = from.checked_sub(1).map(|before| said[before].seq);
    let later = said.get(to).map(|one| one.seq);
    // Who said it may be told by the title of another session.
    let read = said.drain(from..to).map(|PastSaid { seq, by, text }| {
        let by = by.map(|by| without_secrets(&by));
        PastSaid { seq, by, text: without_secrets(&text) }
    });
    Ok(PastRead { session: told, said: read.collect(), earlier, later })
}
