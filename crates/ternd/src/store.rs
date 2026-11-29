//! The host's one SQLite file (`docs/architecture.md`, "The store"). The tables are the truth; a
//! Session's items are its timeline and a device's resume cursor.
//!
//! One transaction per change: the item, the row it changes, and a bump of `shell_seq`, the place
//! the sessions list resumes from.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use tern_proto::{
    Changes, Choice, Chosen, Device, DeviceId, Event, Handed, HandedFile, Held, Item, Project, ProjectId, Request, Seq,
    SessionId, SessionState, SessionSummary,
};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sessions (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    state TEXT NOT NULL,
    says TEXT NOT NULL,
    updated_ms INTEGER NOT NULL,
    items INTEGER NOT NULL DEFAULT 0,
    agent_session TEXT,
    settled INTEGER NOT NULL DEFAULT 0,
    next TEXT,
    request TEXT,
    turns INTEGER NOT NULL DEFAULT 0,
    changes TEXT,
    handed TEXT,
    attached TEXT,
    chosen TEXT,
    held TEXT,
    agent TEXT,
    since_ms INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    agent_choice TEXT,
    hops INTEGER NOT NULL DEFAULT 0
);
-- The devices this host trusts, each by its own key on the link.
CREATE TABLE IF NOT EXISTS devices (id TEXT PRIMARY KEY, name TEXT NOT NULL, added_ms INTEGER NOT NULL);
-- What a person chose for this host, by name: where they open results.
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- A session's repositories as each turn found them and left them: the snapshots its Changes
-- compares, by the commit each is kept as.
CREATE TABLE IF NOT EXISTS turns (
    session_id INTEGER NOT NULL,
    turn INTEGER NOT NULL,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    before TEXT NOT NULL,
    after TEXT,
    files INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, turn, position)
);
CREATE TABLE IF NOT EXISTS projects (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    repository INTEGER NOT NULL
);
-- The folders a session runs in, as they were when it started: a project renamed or removed since
-- does not change where the session was.
CREATE TABLE IF NOT EXISTS session_projects (
    session_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    PRIMARY KEY (session_id, position)
);
CREATE TABLE IF NOT EXISTS items (
    session_id INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    body TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_id, seq)
);";

/// What a store kept before a session was called one is let go, as its owner chose: its history
/// names sessions by numbers the list now gives again, and the tables it is in take nothing
/// written now. The list starts afresh. The devices the host trusts, what was chosen for it and
/// its projects stay.
const AFRESH: &str = "
DROP TABLE IF EXISTS items;
DROP TABLE IF EXISTS turns;
DROP TABLE IF EXISTS sessions;
DROP TABLE IF EXISTS session_projects;
DROP TABLE IF EXISTS works;
DROP TABLE IF EXISTS work_projects;";

/// Whether the store holds history from before a session was called one.
fn kept_before_sessions(db: &Connection) -> Result<bool> {
    let found: i64 = db.query_row(
        "SELECT (SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name IN ('works', 'work_projects'))
              + (SELECT count(*) FROM pragma_table_info('items') WHERE name = 'work_id')
              + (SELECT count(*) FROM pragma_table_info('turns') WHERE name = 'work_id')",
        [],
        |row| row.get(0),
    )?;
    Ok(found > 0)
}

pub(crate) struct Store {
    db: Connection,
}

/// Who takes a turn that begins: the agent, by what a person calls it, the choice of agent it
/// comes of (`auto`, `custom` or an agent's id; kept by a new session only), and how many agents
/// passed the work along before it, since a person last said something.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Taken<'a> {
    pub agent: &'a str,
    pub choice: &'a str,
    pub hops: u32,
}

/// One repository of a session, as a turn found it and left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    /// Its place among the session's projects.
    pub position: u32,
    /// Its project's name.
    pub name: String,
    pub path: PathBuf,
    /// The commit its files are kept as from before the turn.
    pub before: String,
    /// The same from after it, once it has ended.
    pub after: Option<String>,
    /// How many files differ between the two.
    pub files: u32,
}

/// SQLite keeps whole numbers as `i64`. The times, counts and places kept here are never negative.
fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

fn seq(row: &rusqlite::Row<'_>) -> rusqlite::Result<Seq> {
    row.get::<_, i64>(0).map(|place| Seq(place as u64))
}

/// A session's row number, from the id devices know it by (`w12`).
fn row(session: &SessionId) -> Result<i64> {
    session.0.strip_prefix('w').and_then(|n| n.parse().ok()).with_context(|| format!("no session {}", session.0))
}

fn state_name(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "running",
        SessionState::Waiting => "waiting",
        SessionState::Done => "done",
        SessionState::Stopped => "stopped",
    }
}

fn state_named(name: &str) -> SessionState {
    match name {
        "running" => SessionState::Running,
        "waiting" => SessionState::Waiting,
        "done" => SessionState::Done,
        _ => SessionState::Stopped,
    }
}

/// Between the names of a session's projects, in one column: a character no folder is named with.
const BETWEEN: char = '\u{1f}';

const SUMMARY: &str = "SELECT id, title, state, says, updated_ms,
    (SELECT group_concat(name, char(31)) FROM (SELECT name FROM session_projects WHERE session_id = sessions.id ORDER BY position)),
    settled, next, request, changes, handed, attached, chosen, held, coalesce(agent, ''), since_ms, archived, turns
    FROM sessions";

/// What a session's list says of the files attached in it: how many, how much, and the first by
/// name. `None` with none.
fn attached_summary(files: &[HandedFile]) -> Option<Handed> {
    let first = files.first()?;
    Some(Handed {
        files: files.len() as u32,
        bytes: files.iter().map(|file| file.bytes).sum(),
        name: first.name.clone(),
    })
}

fn summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionSummary> {
    let projects: Option<String> = row.get(5)?;
    Ok(SessionSummary {
        id: SessionId(format!("w{}", row.get::<_, i64>(0)?)),
        title: row.get(1)?,
        projects: projects.map(|names| names.split(BETWEEN).map(str::to_owned).collect()).unwrap_or_default(),
        state: state_named(&row.get::<_, String>(2)?),
        says: row.get(3)?,
        updated_ms: row.get::<_, i64>(4)? as u64,
        settled: row.get(6)?,
        next: row.get(7)?,
        // A request this build cannot read is one it cannot show.
        request: row.get::<_, Option<String>>(8)?.and_then(|asked| serde_json::from_str(&asked).ok()),
        changes: row.get::<_, Option<String>>(9)?.and_then(|changed| serde_json::from_str(&changed).ok()),
        handed: row.get::<_, Option<String>>(10)?.and_then(|handed| serde_json::from_str(&handed).ok()),
        attached: row
            .get::<_, Option<String>>(11)?
            .and_then(|kept| serde_json::from_str::<Vec<HandedFile>>(&kept).ok())
            .and_then(|files| attached_summary(&files)),
        chosen: row.get::<_, Option<String>>(12)?.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default(),
        held: held_from(row.get(13)?)
            .iter()
            .filter_map(|held| {
                Some(Held { id: held["id"].as_str()?.to_owned(), text: held["text"].as_str()?.to_owned() })
            })
            .collect(),
        agent: row.get(14)?,
        since_ms: row.get::<_, i64>(15)? as u64,
        archived: row.get(16)?,
        turns: row.get::<_, i64>(17)? as u64,
    })
}

/// What is held for a session, as its column keeps it: each with its id, its words, and all of
/// what was sent, as it came.
fn held_from(kept: Option<String>) -> Vec<Value> {
    kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default()
}

/// What is held for the session `id`, inside a change.
fn held_in(tx: &Transaction<'_>, id: i64) -> Result<Vec<Value>> {
    Ok(held_from(tx.query_row("SELECT held FROM sessions WHERE id = ?1", [id], |row| row.get(0))?))
}

/// Keeps what is held for the session `id` as `held`, and gives the session as it now stands.
fn keep_held(tx: &Transaction<'_>, id: i64, held: &[Value]) -> Result<Event> {
    let kept = (!held.is_empty()).then(|| serde_json::to_string(held)).transpose()?;
    tx.execute("UPDATE sessions SET held = ?2 WHERE id = ?1", params![id, kept])?;
    changed(tx, id)
}

fn project(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: ProjectId(format!("p{}", row.get::<_, i64>(0)?)),
        name: row.get(1)?,
        path: row.get(2)?,
        repository: row.get(3)?,
    })
}

fn projects(db: &Connection) -> rusqlite::Result<Vec<Project>> {
    db.prepare("SELECT id, name, path, repository FROM projects ORDER BY id")?.query_map([], project)?.collect()
}

/// A project's row number, from the id devices know it by (`p3`).
fn project_row(id: &ProjectId) -> Result<i64> {
    id.0.strip_prefix('p').and_then(|n| n.parse().ok()).with_context(|| format!("no project {}", id.0))
}

/// The next place in the sessions list. Every change takes one, inside its own transaction.
fn bump(tx: &Transaction<'_>) -> rusqlite::Result<Seq> {
    tx.query_row(
        "INSERT INTO meta (key, value) VALUES ('shell_seq', 1)
         ON CONFLICT (key) DO UPDATE SET value = value + 1 RETURNING value",
        [],
        seq,
    )
}

/// The session as it now stands, as an event at the next place in the list.
fn changed(tx: &Transaction<'_>, id: i64) -> Result<Event> {
    let session = tx.query_row(&format!("{SUMMARY} WHERE id = ?1"), [id], summary)?;
    Ok(Event::Session { seq: bump(tx)?, session: Box::new(session) })
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).with_context(|| format!("could not open {}", path.display()))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        if kept_before_sessions(&db)? {
            db.execute_batch(AFRESH)?;
        }
        db.execute_batch(SCHEMA)?;
        // A store made before sessions kept their agent's session, or could be settled.
        for (column, kind) in [
            ("agent_session", "TEXT"),
            ("settled", "INTEGER NOT NULL DEFAULT 0"),
            ("next", "TEXT"),
            ("request", "TEXT"),
            ("turns", "INTEGER NOT NULL DEFAULT 0"),
            ("changes", "TEXT"),
            ("handed", "TEXT"),
            ("attached", "TEXT"),
            ("chosen", "TEXT"),
            ("held", "TEXT"),
            ("agent", "TEXT"),
            ("since_ms", "INTEGER NOT NULL DEFAULT 0"),
            ("archived", "INTEGER NOT NULL DEFAULT 0"),
            ("agent_choice", "TEXT"),
            ("hops", "INTEGER NOT NULL DEFAULT 0"),
        ] {
            let kept: i64 =
                db.query_row("SELECT count(*) FROM pragma_table_info('sessions') WHERE name = ?1", [column], |row| {
                    row.get(0)
                })?;
            if kept == 0 {
                db.execute_batch(&format!("ALTER TABLE sessions ADD COLUMN {column} {kind}"))?;
            }
        }
        // The name a device's owner gave it here, beside the one it said for itself.
        let given: i64 =
            db.query_row("SELECT count(*) FROM pragma_table_info('devices') WHERE name = 'given'", [], |row| {
                row.get(0)
            })?;
        if given == 0 {
            db.execute_batch("ALTER TABLE devices ADD COLUMN given TEXT")?;
        }
        Ok(Self { db })
    }

    /// Every session, newest activity first, the host's projects, and the place the list is at.
    pub(crate) fn snapshot(&self) -> Result<Event> {
        let at = self.db.query_row("SELECT value FROM meta WHERE key = 'shell_seq'", [], seq).optional()?;
        let mut all = self.db.prepare(&format!("{SUMMARY} ORDER BY updated_ms DESC, id DESC"))?;
        let sessions = all.query_map([], summary)?.collect::<rusqlite::Result<_>>()?;
        Ok(Event::Snapshot { seq: at.unwrap_or(Seq(0)), sessions, projects: projects(&self.db)? })
    }

    pub(crate) fn projects(&self) -> Result<Vec<Project>> {
        Ok(projects(&self.db)?)
    }

    /// Remembers a folder as a project. `None` if that folder already is one.
    pub(crate) fn add_project(&mut self, name: &str, path: &str, repository: bool) -> Result<Option<Event>> {
        let tx = self.db.transaction()?;
        let added = tx.execute(
            "INSERT INTO projects (name, path, repository) VALUES (?1, ?2, ?3) ON CONFLICT (path) DO NOTHING",
            params![name, path, repository],
        )?;
        if added == 0 {
            return Ok(None);
        }
        let event = Event::Projects { projects: projects(&tx)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(Some(event))
    }

    /// Forgets a project. `None` if there was none by that id.
    pub(crate) fn remove_project(&mut self, id: &ProjectId) -> Result<Option<Event>> {
        let tx = self.db.transaction()?;
        if tx.execute("DELETE FROM projects WHERE id = ?1", [project_row(id)?])? == 0 {
            return Ok(None);
        }
        let event = Event::Projects { projects: projects(&tx)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(Some(event))
    }

    /// A new session, running, with its first sentence, in `projects` in the order given. Its
    /// turns are taken by the agent its owner chooses as `choice` (`auto`, `custom` or an agent's
    /// id), now called `agent`. Its first turn is `hops` agents from a person.
    pub(crate) fn start(&mut self, title: &str, says: &str, projects: &[Project], taken: Taken<'_>) -> Result<Event> {
        let tx = self.db.transaction()?;
        let now = now_ms();
        tx.execute(
            "INSERT INTO sessions (title, state, says, updated_ms, turns, agent, since_ms, agent_choice, hops)
             VALUES (?1, 'running', ?2, ?3, 1, ?4, ?3, ?5, ?6)",
            params![title, says, now, taken.agent, taken.choice, taken.hops],
        )?;
        let id = tx.last_insert_rowid();
        for (position, project) in projects.iter().enumerate() {
            tx.execute(
                "INSERT INTO session_projects (session_id, position, name, path) VALUES (?1, ?2, ?3, ?4)",
                params![id, position as i64, project.name, project.path],
            )?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// A session that had ended runs again, with what was said to continue it (`said`: whose
    /// words, about what, and from which other session's agent, if one said it), its turn taken
    /// by `taken.agent`. `None` if it has not ended.
    pub(crate) fn again(
        &mut self,
        session: &SessionId,
        said: Item,
        says: &str,
        taken: Taken<'_>,
    ) -> Result<Option<(Seq, Item, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let place = tx
            .query_row(
                "UPDATE sessions SET state = 'running', settled = 0, next = NULL, items = items + 1, turns = turns + 1,
                 says = ?2, updated_ms = ?3, since_ms = ?3, agent = ?4, archived = 0, hops = ?5
                 WHERE id = ?1 AND state IN ('done', 'stopped') RETURNING items",
                params![id, says, now_ms(), taken.agent, taken.hops],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        let item = said;
        tx.execute(
            "INSERT INTO items (session_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, place.0 as i64, serde_json::to_string(&item)?, now_ms()],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((place, item, event)))
    }

    /// Holds what a person said to a session while a turn of it runs, to be sent once the turn
    /// ends: `text` is their words, and `sent` all of what was sent, as it came. `None` if no
    /// turn of it runs.
    pub(crate) fn hold(&mut self, session: &SessionId, text: &str, sent: Value) -> Result<Option<(String, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let going: Option<String> = tx
            .query_row("SELECT state FROM sessions WHERE id = ?1 AND state IN ('running', 'waiting')", [id], |row| {
                row.get(0)
            })
            .optional()?;
        if going.is_none() {
            return Ok(None);
        }
        let mut held = held_in(&tx, id)?;
        // Ids are never used twice in a session: one taken back is not mistaken for a later one.
        let last = held.iter().filter_map(|held| held["id"].as_str()?.strip_prefix('h')?.parse::<u64>().ok()).max();
        let held_id = format!("h{}", last.map_or(0, |last| last + 1).max(now_ms() as u64));
        held.push(json!({ "id": held_id, "text": text, "sent": sent }));
        let event = keep_held(&tx, id, &held)?;
        tx.commit()?;
        Ok(Some((held_id, event)))
    }

    /// Takes back what is held for a session as `held`. `None` if nothing is held by that id.
    pub(crate) fn withdraw(&mut self, session: &SessionId, held: &str) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let mut all = held_in(&tx, id)?;
        let before = all.len();
        all.retain(|kept| kept["id"].as_str() != Some(held));
        if all.len() == before {
            return Ok(None);
        }
        let event = keep_held(&tx, id, &all)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Takes the first thing held for a session whose turn has ended, to send now: all of what was
    /// sent, as it came. `None` if a turn of it runs, or nothing is held.
    pub(crate) fn unhold(&mut self, session: &SessionId) -> Result<Option<(Value, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let ended: Option<String> = tx
            .query_row("SELECT state FROM sessions WHERE id = ?1 AND state IN ('done', 'stopped')", [id], |row| {
                row.get(0)
            })
            .optional()?;
        let mut held = held_in(&tx, id)?;
        if ended.is_none() || held.is_empty() {
            return Ok(None);
        }
        let first = held.remove(0);
        let event = keep_held(&tx, id, &held)?;
        tx.commit()?;
        Ok(Some((first["sent"].clone(), event)))
    }

    /// The folders a session runs in, the first being where its agent starts.
    pub(crate) fn folders(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let mut of = self.db.prepare("SELECT path FROM session_projects WHERE session_id = ?1 ORDER BY position")?;
        let paths = of.query_map([row(session)?], |row| row.get::<_, String>(0))?;
        Ok(paths.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().map(PathBuf::from).collect())
    }

    /// The devices this host trusts, in the order they paired.
    pub(crate) fn devices(&self) -> Result<Vec<Device>> {
        // A device goes by the name it was given here, if it was given one.
        let mut all =
            self.db.prepare("SELECT id, coalesce(given, name), added_ms FROM devices ORDER BY added_ms, id")?;
        let devices = all.query_map([], |row| {
            Ok(Device {
                id: DeviceId(row.get(0)?),
                name: row.get(1)?,
                added_ms: row.get::<_, i64>(2)? as u64,
                here: false,
            })
        })?;
        Ok(devices.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn trusts(&self, device: &DeviceId) -> Result<bool> {
        let known: i64 =
            self.db.query_row("SELECT count(*) FROM devices WHERE id = ?1", [&device.0], |row| row.get(0))?;
        Ok(known > 0)
    }

    /// Trusts a device from now on, by the name it gave.
    pub(crate) fn trust(&mut self, device: &DeviceId, name: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO devices (id, name, added_ms) VALUES (?1, ?2, ?3) ON CONFLICT (id) DO UPDATE SET name = ?2",
            params![device.0, name, now_ms()],
        )?;
        Ok(())
    }

    /// Names a device, in place of the name it gave; with no name, its own is back. False if
    /// it is not trusted.
    pub(crate) fn name_device(&mut self, device: &DeviceId, name: Option<&str>) -> Result<bool> {
        Ok(self.db.execute("UPDATE devices SET given = ?2 WHERE id = ?1", params![device.0, name])? > 0)
    }

    /// Stops trusting a device. False if it was not trusted.
    pub(crate) fn untrust(&mut self, device: &DeviceId) -> Result<bool> {
        Ok(self.db.execute("DELETE FROM devices WHERE id = ?1", [&device.0])? > 0)
    }

    /// The next place in the sessions list, for an event the store keeps nothing of.
    pub(crate) fn place(&mut self) -> Result<Seq> {
        let tx = self.db.transaction()?;
        let place = bump(&tx)?;
        tx.commit()?;
        Ok(place)
    }

    /// What a person chose for this host under `key`, if they have.
    pub(crate) fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).optional()?)
    }

    /// What was kept under each key that begins with `prefix`, by key.
    pub(crate) fn settings_under(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut kept = self.db.prepare("SELECT key, value FROM settings WHERE substr(key, 1, length(?1)) = ?1")?;
        let rows = kept.query_map([prefix], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn set(&mut self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }

    /// Which turn a session is on, counted from 1.
    pub(crate) fn turn(&self, session: &SessionId) -> Result<u64> {
        let turns: i64 =
            self.db.query_row("SELECT turns FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))?;
        Ok(turns as u64)
    }

    /// What the person said to start `turn`: the session's title for its first, and what they
    /// said to continue it for a later one.
    pub(crate) fn said(&self, session: &SessionId, turn: u64) -> Result<String> {
        let id = row(session)?;
        if turn <= 1 {
            return Ok(self.db.query_row("SELECT title FROM sessions WHERE id = ?1", [id], |row| row.get(0))?);
        }
        let mut all = self.db.prepare("SELECT body FROM items WHERE session_id = ?1 ORDER BY seq")?;
        let said = all
            .query_map([id], |row| row.get::<_, String>(0))?
            .filter_map(|body| match serde_json::from_str(&body.ok()?).ok()? {
                Item::Said { text, .. } => Some(text),
                _ => None,
            })
            .nth(turn as usize - 2);
        Ok(said.unwrap_or_default())
    }

    /// The folders a session runs in, each with its place among them and its project's name.
    pub(crate) fn places(&self, session: &SessionId) -> Result<Vec<Kept>> {
        let mut of = self
            .db
            .prepare("SELECT position, name, path FROM session_projects WHERE session_id = ?1 ORDER BY position")?;
        let places = of.query_map([row(session)?], |row| {
            Ok(Kept {
                position: row.get::<_, i64>(0)? as u32,
                name: row.get(1)?,
                path: PathBuf::from(row.get::<_, String>(2)?),
                before: String::new(),
                after: None,
                files: 0,
            })
        })?;
        Ok(places.collect::<rusqlite::Result<_>>()?)
    }

    /// A repository's files were kept as `kept.before` when `turn` began.
    pub(crate) fn keep_before(&mut self, session: &SessionId, turn: u64, kept: &Kept) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO turns (session_id, turn, position, name, path, before) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![row(session)?, turn as i64, kept.position, kept.name, kept.path.to_string_lossy(), kept.before],
        )?;
        Ok(())
    }

    /// The same repository's files were kept as `after` when the turn ended, `files` of them
    /// differing.
    pub(crate) fn keep_after(
        &mut self,
        session: &SessionId,
        turn: u64,
        position: u32,
        after: &str,
        files: u32,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE turns SET after = ?4, files = ?5 WHERE session_id = ?1 AND turn = ?2 AND position = ?3",
            params![row(session)?, turn as i64, position, after, files],
        )?;
        Ok(())
    }

    /// What was kept of a session's repositories for `turn`, or with none, for every turn that
    /// changed files, latest first.
    pub(crate) fn kept(&self, session: &SessionId, turn: Option<u64>) -> Result<Vec<(u64, Kept)>> {
        let mut of = self.db.prepare(
            "SELECT turn, position, name, path, before, after, files FROM turns
             WHERE session_id = ?1 AND (turn = ?2 OR (?2 IS NULL AND files > 0)) ORDER BY turn DESC, position",
        )?;
        let kept = of.query_map(params![row(session)?, turn.map(|turn| turn as i64)], |row| {
            Ok((
                row.get::<_, i64>(0)? as u64,
                Kept {
                    position: row.get::<_, i64>(1)? as u32,
                    name: row.get(2)?,
                    path: PathBuf::from(row.get::<_, String>(3)?),
                    before: row.get(4)?,
                    after: row.get(5)?,
                    files: row.get::<_, i64>(6)? as u32,
                },
            ))
        })?;
        Ok(kept.collect::<rusqlite::Result<_>>()?)
    }

    /// A turn changed files: the session says so, whatever state it is in. `None` if there is no
    /// such session.
    pub(crate) fn changes(&mut self, session: &SessionId, changes: &Changes) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE sessions SET changes = ?2 WHERE id = ?1", params![id, serde_json::to_string(changes)?])?
            == 0
        {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// The files a session has handed over are now these, or none. `None` if that is what it said
    /// already, or there is no such session.
    pub(crate) fn handed(&mut self, session: &SessionId, handed: Option<&Handed>) -> Result<Option<Event>> {
        let id = row(session)?;
        let now = handed.map(serde_json::to_string).transpose()?;
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE sessions SET handed = ?2 WHERE id = ?1 AND handed IS NOT ?2", params![id, now])? == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// The files attached to what was said in a session, in the order they were attached.
    pub(crate) fn attached(&self, session: &SessionId) -> Result<Vec<HandedFile>> {
        let kept: Option<String> =
            self.db.query_row("SELECT attached FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))?;
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default())
    }

    /// More files were attached to what was said in a session. `None` with none.
    pub(crate) fn attach(&mut self, session: &SessionId, files: &[HandedFile]) -> Result<Option<Event>> {
        if files.is_empty() {
            return Ok(None);
        }
        let mut all = self.attached(session)?;
        all.extend_from_slice(files);
        let id = row(session)?;
        let tx = self.db.transaction()?;
        tx.execute("UPDATE sessions SET attached = ?2 WHERE id = ?1", params![id, serde_json::to_string(&all)?])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// What was chosen for a session alone among its agent's own options.
    pub(crate) fn preferred(&self, session: &SessionId) -> Result<Vec<Chosen>> {
        let kept: Option<String> =
            self.db.query_row("SELECT chosen FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))?;
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default())
    }

    /// Chooses one of them for a session alone: `value`, or with none what its host's owner
    /// chose for every session. `None` if that is how it stood.
    pub(crate) fn prefer(&mut self, session: &SessionId, option: &str, value: Option<&str>) -> Result<Option<Event>> {
        let before = self.preferred(session)?;
        let mut now: Vec<Chosen> = before.iter().filter(|chosen| chosen.id != option).cloned().collect();
        if let Some(value) = value {
            now.push(Chosen { id: option.to_owned(), value: value.to_owned() });
        }
        if now.len() == before.len() && now.iter().all(|chosen| before.contains(chosen)) {
            return Ok(None);
        }
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let kept = (!now.is_empty()).then(|| serde_json::to_string(&now)).transpose()?;
        tx.execute("UPDATE sessions SET chosen = ?2 WHERE id = ?1", params![id, kept])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Forgets what a person chose for this host under `key`.
    pub(crate) fn unset(&mut self, key: &str) -> Result<()> {
        self.db.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    /// One session as the list shows it, if it is on this host.
    pub(crate) fn summary(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        Ok(self.db.query_row(&format!("{SUMMARY} WHERE id = ?1"), [row(session)?], summary).optional()?)
    }

    /// How many agents passed the work along before the session's latest turn, since a person
    /// last said something: 0 when a person did.
    pub(crate) fn hops(&self, session: &SessionId) -> Result<u32> {
        let hops: Option<i64> = self
            .db
            .query_row("SELECT hops FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))
            .optional()?;
        Ok(hops.unwrap_or(0) as u32)
    }

    /// Which agent takes the session's turns, as its owner chooses one: `None` for a session
    /// from before sessions kept theirs, whose turns the host's choice takes.
    pub(crate) fn agent_choice(&self, session: &SessionId) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT agent_choice FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))
            .optional()?
            .flatten())
    }

    /// What the session's agent needs to pick its own session up again, if it gave any.
    pub(crate) fn agent_session(&self, session: &SessionId) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT agent_session FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))
            .optional()?
            .flatten())
    }

    pub(crate) fn keep_agent_session(&mut self, session: &SessionId, id: &str) -> Result<()> {
        self.db.execute("UPDATE sessions SET agent_session = ?2 WHERE id = ?1", params![row(session)?, id])?;
        Ok(())
    }

    /// Adds an item to a session's timeline and, when it has one, the sentence the session now shows.
    /// `None` if the session is no longer running: what a stopped agent still says is dropped.
    pub(crate) fn append(
        &mut self,
        session: &SessionId,
        item: &Item,
        says: Option<&str>,
    ) -> Result<Option<(Seq, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let place = tx
            .query_row(
                "UPDATE sessions SET items = items + 1, says = coalesce(?2, says), updated_ms = ?3
                 WHERE id = ?1 AND state = 'running' RETURNING items",
                params![id, says, now_ms()],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        tx.execute(
            "INSERT INTO items (session_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, place.0 as i64, serde_json::to_string(item)?, now_ms()],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((place, event)))
    }

    /// A running session's agent asks to be allowed something: the session waits. `None` if it is not
    /// running.
    pub(crate) fn ask(&mut self, session: &SessionId, request: &Request, says: &str) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let now = tx.execute(
            "UPDATE sessions SET state = 'waiting', request = ?2, says = ?3, updated_ms = ?4
             WHERE id = ?1 AND state = 'running'",
            params![id, serde_json::to_string(request)?, says, now_ms()],
        )?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// A person answers a waiting session's request with one of its choices: the session runs again.
    /// `None` if that request is not waiting, which is so once anyone has answered it.
    pub(crate) fn answer(
        &mut self,
        session: &SessionId,
        request: &str,
        choice: &str,
    ) -> Result<Option<(Choice, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let asked: Option<String> = tx
            .query_row("SELECT request FROM sessions WHERE id = ?1 AND state = 'waiting'", [id], |row| row.get(0))
            .optional()?
            .flatten();
        let asked =
            asked.and_then(|asked| serde_json::from_str::<Request>(&asked).ok()).filter(|asked| asked.id == request);
        let Some(asked) = asked else { return Ok(None) };
        let chosen = asked
            .choices
            .into_iter()
            .find(|offered| offered.id == choice)
            .context("That is not one of the choices.")?;
        tx.execute(
            "UPDATE sessions SET state = 'running', request = NULL, says = ?2, updated_ms = ?3 WHERE id = ?1",
            params![id, format!("You chose \u{201c}{}\u{201d}. Going on", chosen.name), now_ms()],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((chosen, event)))
    }

    /// What a finished session's agent predicts the person will say next, or `None` to take it back.
    /// `None` if the session has not finished, or nothing changed.
    pub(crate) fn predict(&mut self, session: &SessionId, next: Option<&str>) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let now = tx.execute(
            "UPDATE sessions SET next = ?2 WHERE id = ?1 AND state = 'done' AND next IS NOT ?2",
            params![id, next],
        )?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Puts an ended session away, or brings one back. `None` if it already stood so. Refused
    /// for a session that has not ended: it is put away once it has.
    pub(crate) fn archive(&mut self, session: &SessionId, archived: bool) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let state: String = tx
            .query_row("SELECT state FROM sessions WHERE id = ?1", [id], |row| row.get(0))
            .optional()?
            .with_context(|| format!("no session {}", session.0))?;
        if archived && !matches!(state_named(&state), SessionState::Done | SessionState::Stopped) {
            bail!("A session that is going cannot be archived. Stop it first, or wait for it to finish.")
        }
        let now =
            tx.execute("UPDATE sessions SET archived = ?2 WHERE id = ?1 AND archived != ?2", params![id, archived])?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// A person has looked at an ended session and left it. `None` if it has not ended, or was
    /// settled already.
    pub(crate) fn settled(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let now = tx.execute(
            "UPDATE sessions SET settled = 1 WHERE id = ?1 AND settled = 0 AND state IN ('done', 'stopped')",
            [id],
        )?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Ends a running session in `state` with its last sentence. `None` if it had already ended.
    pub(crate) fn settle(&mut self, session: &SessionId, state: SessionState, says: &str) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let ended = tx.execute(
            "UPDATE sessions SET state = ?2, says = ?3, updated_ms = ?4, next = NULL, request = NULL
             WHERE id = ?1 AND state IN ('running', 'waiting')",
            params![id, state_name(state), says, now_ms()],
        )?;
        if ended == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// A session's items after `cursor`, oldest first.
    pub(crate) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<(Seq, Item)>> {
        let mut after =
            self.db.prepare("SELECT seq, body FROM items WHERE session_id = ?1 AND seq > ?2 ORDER BY seq")?;
        let rows = after.query_map(params![row(session)?, cursor.map_or(0, |seq| seq.0 as i64)], |row| {
            Ok((seq(row)?, row.get::<_, String>(1)?))
        })?;
        let mut items = Vec::new();
        for found in rows {
            let (place, body) = found?;
            items.push((place, serde_json::from_str(&body).unwrap_or(Item::Unknown)));
        }
        Ok(items)
    }

    /// Sessions left running by a daemon that stopped: their agents went with it.
    pub(crate) fn interrupt(&mut self, says: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        let changed = tx.execute(
            "UPDATE sessions SET state = 'stopped', says = ?1, updated_ms = ?2, request = NULL
             WHERE state IN ('running', 'waiting')",
            params![says, now_ms()],
        )?;
        if changed > 0 {
            bump(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_store_from_before_sessions_starts_its_list_afresh_and_keeps_its_devices_and_settings() {
        let folder = std::env::temp_dir().join(format!("tern-store-before-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("state.sqlite");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(
                "CREATE TABLE works (id INTEGER PRIMARY KEY, title TEXT NOT NULL);
                 CREATE TABLE items (work_id INTEGER NOT NULL, seq INTEGER NOT NULL, body TEXT NOT NULL,
                     at_ms INTEGER NOT NULL, PRIMARY KEY (work_id, seq));
                 CREATE TABLE turns (work_id INTEGER NOT NULL, turn INTEGER NOT NULL, position INTEGER NOT NULL,
                     name TEXT NOT NULL, path TEXT NOT NULL, before TEXT NOT NULL, after TEXT,
                     files INTEGER NOT NULL DEFAULT 0, PRIMARY KEY (work_id, turn, position));
                 INSERT INTO works (id, title) VALUES (1, 'Before');
                 INSERT INTO items VALUES (1, 1, 'kept before', 0);
                 CREATE TABLE devices (id TEXT PRIMARY KEY, name TEXT NOT NULL, added_ms INTEGER NOT NULL);
                 INSERT INTO devices VALUES ('phone', 'iPad', 0);
                 CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO settings VALUES ('agent', 'codex');",
            )
            .unwrap();
        }
        let mut store = Store::open(&path).unwrap();
        let Event::Session { session, .. } =
            store.start("Now", "Starting", &[], Taken { agent: "Codex", choice: "codex-acp", hops: 0 }).unwrap()
        else {
            panic!("a session that starts says so")
        };
        let step = Item::Step { text: "Reading what you asked".to_owned() };
        assert!(store.append(&session.id, &step, Some("Reading")).unwrap().is_some());
        let steps: Vec<Item> =
            store.items_after(&session.id, None).unwrap().into_iter().map(|(_, item)| item).collect();
        assert_eq!(steps, vec![step]);
        assert!(store.trusts(&DeviceId("phone".to_owned())).unwrap());
        assert_eq!(store.setting("agent").unwrap().as_deref(), Some("codex"));
        drop(store);
        // Opened again, it is the store it now is: nothing more is let go.
        let store = Store::open(&path).unwrap();
        assert_eq!(store.items_after(&session.id, None).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
