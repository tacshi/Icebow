//! What was said in earlier sessions, for an agent that looks back: found by its words within a
//! project, and read around a place in one session.

use std::{collections::HashMap, path::Path};

use anyhow::{Result, bail};
use icebow_proto::{Item, SessionId, SessionMatch};
use rusqlite::{Connection, OptionalExtension};

use super::{Around, every_match, reader};
use crate::store::{as_it_stands, sessions::parse_timed_item_row};

/// How many sessions one search names.
const NAMED: usize = 10;
/// How many other projects it tells of.
const ELSEWHERE: usize = 5;
const EXCERPT: Around = Around { before: 80, after: 240 };
/// How many messages are read on each side of a place.
const BESIDE: usize = 3;

/// Which of the sessions here a search looks in.
#[derive(Debug, Clone, Default)]
pub(crate) struct Reach {
    /// The session that asks, which is left out, and whose projects are looked in unless one is named.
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
}

#[derive(Debug, Default)]
pub(crate) struct PastFound {
    pub sessions: Vec<(PastSession, SessionMatch)>,
    /// How many more sessions match than are named.
    pub more: usize,
    /// Other projects with matches, by name, and in how many sessions.
    pub elsewhere: Vec<(String, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PastSaid {
    pub seq: u64,
    pub at_ms: u64,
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

struct Place {
    path: String,
    name: String,
    /// What the project was called when the session ran in it.
    was: String,
}

/// The projects each session ran in, a worktree counting as the project it was made from.
fn places(db: &Connection) -> Result<HashMap<String, Vec<Place>>> {
    let mut of = db.prepare(
        "SELECT COALESCE(s.public_id, 'w' || s.id), COALESCE(sp.origin, sp.path), COALESCE(p.name, sp.name), sp.name
         FROM session_projects sp JOIN sessions s ON s.id = sp.session_id
         LEFT JOIN projects p ON p.path = COALESCE(sp.origin, sp.path)
         ORDER BY sp.session_id, sp.position",
    )?;
    let mut rows = of.query([])?;
    let mut places: HashMap<String, Vec<Place>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let place = Place { path: row.get(1)?, name: row.get(2)?, was: row.get(3)? };
        places.entry(row.get(0)?).or_default().push(place);
    }
    Ok(places)
}

fn names(places: &[Place]) -> Vec<String> {
    places.iter().map(|place| place.name.clone()).collect()
}

/// The session `id`, unless it is not listed on its own: archived, or a side chat of another.
fn listed(db: &Connection, id: &str) -> Result<Option<(i64, PastSession, PastSaid)>> {
    let found = db.query_row(
        "SELECT id, title, agent, COALESCE(asked, title), created_ms, asked_by IS NULL FROM sessions
         WHERE COALESCE(public_id, 'w' || id) = ?1 AND archived = 0 AND role_meta IS NULL",
        [id],
        |row| {
            let session =
                PastSession { id: id.to_owned(), title: row.get(1)?, agent: row.get(2)?, projects: Vec::new() };
            let by = if row.get(5)? { "the person" } else { "another agent" };
            let at_ms = row.get::<_, i64>(4)?.try_into().unwrap_or(0);
            Ok((row.get(0)?, session, PastSaid { seq: 0, at_ms, by: Some(by.to_owned()), text: row.get(3)? }))
        },
    );
    Ok(found.optional()?)
}

/// The latest sessions within `reach` where every word of `query` was said in one message.
pub(crate) fn past_found(path: &Path, query: &str, reach: &Reach) -> Result<PastFound> {
    let db = reader(path)?;
    let places = places(&db)?;
    let of = |id: &str| places.get(id).map_or(&[][..], Vec::as_slice);
    let own = of(&reach.asking);
    let within = |id: &str| match reach.project.as_deref() {
        Some(named) => of(id).iter().any(|place| {
            let folder = place.path.trim_end_matches(['/', '\\']);
            [place.name.as_str(), &place.was, folder].iter().any(|one| one.eq_ignore_ascii_case(named))
        }),
        None if own.is_empty() => of(id).is_empty(),
        None => of(id).iter().any(|place| own.iter().any(|mine| mine.path == place.path)),
    };

    let mut found = PastFound::default();
    let mut elsewhere: HashMap<&str, usize> = HashMap::new();
    for one in every_match(&db, query, EXCERPT, true)? {
        if one.session.0 == reach.asking || one.at_ms < reach.since_ms {
            continue;
        }
        if !within(&one.session.0) {
            if let Some(place) = of(&one.session.0).first() {
                *elsewhere.entry(&place.name).or_default() += 1;
            }
        } else if found.sessions.len() == NAMED {
            found.more += 1;
        } else if let Some((_, mut session, _)) = listed(&db, &one.session.0)? {
            session.projects = names(of(&one.session.0));
            found.sessions.push((session, one));
        }
    }
    found.elsewhere = elsewhere.into_iter().map(|(name, count)| (name.to_owned(), count)).collect();
    found.elsewhere.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    found.elsewhere.truncate(ELSEWHERE);
    Ok(found)
}

/// What was said in `session` around the place `at`, or last in it.
pub(crate) fn past_read(path: &Path, session: &SessionId, at: Option<u64>) -> Result<PastRead> {
    let db = reader(path)?;
    let Some((row, mut told, opening)) = listed(&db, &session.0)? else {
        bail!("There is no session {} to read here.", session.0)
    };
    told.projects = names(places(&db)?.get(&session.0).map_or(&[][..], Vec::as_slice));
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
            said.push(PastSaid { seq: timed.seq.0, at_ms: timed.at, by, text });
        }
    }
    // The nearest message at or before the place asked for, as a place may have been taken back.
    let middle = at.map_or(said.len(), |at| said.partition_point(|one| one.seq <= at)).saturating_sub(1);
    let (from, to) = (middle.saturating_sub(BESIDE), (middle + BESIDE + 1).min(said.len()));
    let earlier = from.checked_sub(1).map(|before| said[before].seq);
    let later = said.get(to).map(|one| one.seq);
    Ok(PastRead { session: told, said: said.drain(from..to).collect(), earlier, later })
}
