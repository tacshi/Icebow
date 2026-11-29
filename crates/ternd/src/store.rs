//! The host's one SQLite file (`docs/architecture.md`, "The store"). The tables are the truth; a
//! Work's items are its timeline and a device's resume cursor.
//!
//! One transaction per change: the item, the row it changes, and a bump of `shell_seq`, the place
//! the Works list resumes from.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use tern_proto::{
    Changes, Choice, Chosen, Device, DeviceId, Event, Handed, HandedFile, Held, Item, Project, ProjectId, Request, Seq,
    WorkId, WorkState, WorkSummary,
};

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS works (
    id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    state TEXT NOT NULL,
    says TEXT NOT NULL,
    updated_ms INTEGER NOT NULL,
    items INTEGER NOT NULL DEFAULT 0,
    session TEXT,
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
    since_ms INTEGER NOT NULL DEFAULT 0
);
-- The devices this host trusts, each by its own key on the link.
CREATE TABLE IF NOT EXISTS devices (id TEXT PRIMARY KEY, name TEXT NOT NULL, added_ms INTEGER NOT NULL);
-- What a person chose for this host, by name: where they open results.
CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
-- A Work's repositories as each turn found them and left them: the snapshots its Changes
-- compares, by the commit each is kept as.
CREATE TABLE IF NOT EXISTS turns (
    work_id INTEGER NOT NULL,
    turn INTEGER NOT NULL,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    before TEXT NOT NULL,
    after TEXT,
    files INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (work_id, turn, position)
);
CREATE TABLE IF NOT EXISTS projects (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    repository INTEGER NOT NULL
);
-- The folders a Work runs in, as they were when it started: a project renamed or removed since
-- does not change where the Work was.
CREATE TABLE IF NOT EXISTS work_projects (
    work_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    PRIMARY KEY (work_id, position)
);
CREATE TABLE IF NOT EXISTS items (
    work_id INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    body TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (work_id, seq)
);";

pub(crate) struct Store {
    db: Connection,
}

/// One repository of a Work, as a turn found it and left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    /// Its place among the Work's projects.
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

/// A Work's row number, from the id devices know it by (`w12`).
fn row(work: &WorkId) -> Result<i64> {
    work.0.strip_prefix('w').and_then(|n| n.parse().ok()).with_context(|| format!("no Work {}", work.0))
}

fn state_name(state: WorkState) -> &'static str {
    match state {
        WorkState::Running => "running",
        WorkState::Waiting => "waiting",
        WorkState::Done => "done",
        WorkState::Stopped => "stopped",
    }
}

fn state_named(name: &str) -> WorkState {
    match name {
        "running" => WorkState::Running,
        "waiting" => WorkState::Waiting,
        "done" => WorkState::Done,
        _ => WorkState::Stopped,
    }
}

/// Between the names of a Work's projects, in one column: a character no folder is named with.
const BETWEEN: char = '\u{1f}';

const SUMMARY: &str = "SELECT id, title, state, says, updated_ms,
    (SELECT group_concat(name, char(31)) FROM (SELECT name FROM work_projects WHERE work_id = works.id ORDER BY position)),
    settled, next, request, changes, handed, attached, chosen, held, coalesce(agent, ''), since_ms
    FROM works";

/// What a Work's list says of the files attached in it: how many, how much, and the first by
/// name. `None` with none.
fn attached_summary(files: &[HandedFile]) -> Option<Handed> {
    let first = files.first()?;
    Some(Handed {
        files: files.len() as u32,
        bytes: files.iter().map(|file| file.bytes).sum(),
        name: first.name.clone(),
    })
}

fn summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkSummary> {
    let projects: Option<String> = row.get(5)?;
    Ok(WorkSummary {
        id: WorkId(format!("w{}", row.get::<_, i64>(0)?)),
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
    })
}

/// What is held for a Work, as its column keeps it: each with its id, its words, and all of
/// what was sent, as it came.
fn held_from(kept: Option<String>) -> Vec<Value> {
    kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default()
}

/// What is held for the Work `id`, inside a change.
fn held_in(tx: &Transaction<'_>, id: i64) -> Result<Vec<Value>> {
    Ok(held_from(tx.query_row("SELECT held FROM works WHERE id = ?1", [id], |row| row.get(0))?))
}

/// Keeps what is held for the Work `id` as `held`, and gives the Work as it now stands.
fn keep_held(tx: &Transaction<'_>, id: i64, held: &[Value]) -> Result<Event> {
    let kept = (!held.is_empty()).then(|| serde_json::to_string(held)).transpose()?;
    tx.execute("UPDATE works SET held = ?2 WHERE id = ?1", params![id, kept])?;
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

/// The next place in the Works list. Every change takes one, inside its own transaction.
fn bump(tx: &Transaction<'_>) -> rusqlite::Result<Seq> {
    tx.query_row(
        "INSERT INTO meta (key, value) VALUES ('shell_seq', 1)
         ON CONFLICT (key) DO UPDATE SET value = value + 1 RETURNING value",
        [],
        seq,
    )
}

/// The Work as it now stands, as an event at the next place in the list.
fn changed(tx: &Transaction<'_>, id: i64) -> Result<Event> {
    let work = tx.query_row(&format!("{SUMMARY} WHERE id = ?1"), [id], summary)?;
    Ok(Event::Work { seq: bump(tx)?, work: Box::new(work) })
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path).with_context(|| format!("could not open {}", path.display()))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.execute_batch(SCHEMA)?;
        // A store made before Works kept their agent's session, or could be settled.
        for (column, kind) in [
            ("session", "TEXT"),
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
        ] {
            let kept: i64 =
                db.query_row("SELECT count(*) FROM pragma_table_info('works') WHERE name = ?1", [column], |row| {
                    row.get(0)
                })?;
            if kept == 0 {
                db.execute_batch(&format!("ALTER TABLE works ADD COLUMN {column} {kind}"))?;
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

    /// Every Work, newest activity first, the host's projects, and the place the list is at.
    pub(crate) fn snapshot(&self) -> Result<Event> {
        let at = self.db.query_row("SELECT value FROM meta WHERE key = 'shell_seq'", [], seq).optional()?;
        let mut all = self.db.prepare(&format!("{SUMMARY} ORDER BY updated_ms DESC, id DESC"))?;
        let works = all.query_map([], summary)?.collect::<rusqlite::Result<_>>()?;
        Ok(Event::Snapshot { seq: at.unwrap_or(Seq(0)), works, projects: projects(&self.db)? })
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

    /// A new Work, running, with its first sentence, in `projects` in the order given.
    pub(crate) fn start(&mut self, title: &str, says: &str, projects: &[Project], agent: &str) -> Result<Event> {
        let tx = self.db.transaction()?;
        let now = now_ms();
        tx.execute(
            "INSERT INTO works (title, state, says, updated_ms, turns, agent, since_ms)
             VALUES (?1, 'running', ?2, ?3, 1, ?4, ?3)",
            params![title, says, now, agent],
        )?;
        let id = tx.last_insert_rowid();
        for (position, project) in projects.iter().enumerate() {
            tx.execute(
                "INSERT INTO work_projects (work_id, position, name, path) VALUES (?1, ?2, ?3, ?4)",
                params![id, position as i64, project.name, project.path],
            )?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// A Work that had ended runs again, with what the person said to continue it, its turn
    /// taken by `agent`. `None` if it has not ended.
    pub(crate) fn again(
        &mut self,
        work: &WorkId,
        said: &str,
        about: Option<&str>,
        says: &str,
        agent: &str,
    ) -> Result<Option<(Seq, Item, Event)>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let place = tx
            .query_row(
                "UPDATE works SET state = 'running', settled = 0, next = NULL, items = items + 1, turns = turns + 1,
                 says = ?2, updated_ms = ?3, since_ms = ?3, agent = ?4
                 WHERE id = ?1 AND state IN ('done', 'stopped') RETURNING items",
                params![id, says, now_ms(), agent],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        let item = Item::Said { text: said.to_owned(), about: about.map(str::to_owned) };
        tx.execute(
            "INSERT INTO items (work_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, place.0 as i64, serde_json::to_string(&item)?, now_ms()],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((place, item, event)))
    }

    /// Holds what a person said to a Work while a turn of it runs, to be sent once the turn
    /// ends: `text` is their words, and `sent` all of what was sent, as it came. `None` if no
    /// turn of it runs.
    pub(crate) fn hold(&mut self, work: &WorkId, text: &str, sent: Value) -> Result<Option<Event>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let going: Option<String> = tx
            .query_row("SELECT state FROM works WHERE id = ?1 AND state IN ('running', 'waiting')", [id], |row| {
                row.get(0)
            })
            .optional()?;
        if going.is_none() {
            return Ok(None);
        }
        let mut held = held_in(&tx, id)?;
        // Ids are never used twice in a Work: one taken back is not mistaken for a later one.
        let last = held.iter().filter_map(|held| held["id"].as_str()?.strip_prefix('h')?.parse::<u64>().ok()).max();
        let held_id = format!("h{}", last.map_or(0, |last| last + 1).max(now_ms() as u64));
        held.push(json!({ "id": held_id, "text": text, "sent": sent }));
        let event = keep_held(&tx, id, &held)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Takes back what is held for a Work as `held`. `None` if nothing is held by that id.
    pub(crate) fn withdraw(&mut self, work: &WorkId, held: &str) -> Result<Option<Event>> {
        let id = row(work)?;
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

    /// Takes the first thing held for a Work whose turn has ended, to send now: all of what was
    /// sent, as it came. `None` if a turn of it runs, or nothing is held.
    pub(crate) fn unhold(&mut self, work: &WorkId) -> Result<Option<(Value, Event)>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let ended: Option<String> = tx
            .query_row("SELECT state FROM works WHERE id = ?1 AND state IN ('done', 'stopped')", [id], |row| row.get(0))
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

    /// The folders a Work runs in, the first being where its agent starts.
    pub(crate) fn folders(&self, work: &WorkId) -> Result<Vec<PathBuf>> {
        let mut of = self.db.prepare("SELECT path FROM work_projects WHERE work_id = ?1 ORDER BY position")?;
        let paths = of.query_map([row(work)?], |row| row.get::<_, String>(0))?;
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

    /// The next place in the Works list, for an event the store keeps nothing of.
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

    pub(crate) fn set(&mut self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = ?2",
            params![key, value],
        )?;
        Ok(())
    }

    /// Which turn a Work is on, counted from 1.
    pub(crate) fn turn(&self, work: &WorkId) -> Result<u64> {
        let turns: i64 = self.db.query_row("SELECT turns FROM works WHERE id = ?1", [row(work)?], |row| row.get(0))?;
        Ok(turns as u64)
    }

    /// What the person said to start `turn`: the Work's title for its first, and what they
    /// said to continue it for a later one.
    pub(crate) fn said(&self, work: &WorkId, turn: u64) -> Result<String> {
        let id = row(work)?;
        if turn <= 1 {
            return Ok(self.db.query_row("SELECT title FROM works WHERE id = ?1", [id], |row| row.get(0))?);
        }
        let mut all = self.db.prepare("SELECT body FROM items WHERE work_id = ?1 ORDER BY seq")?;
        let said = all
            .query_map([id], |row| row.get::<_, String>(0))?
            .filter_map(|body| match serde_json::from_str(&body.ok()?).ok()? {
                Item::Said { text, .. } => Some(text),
                _ => None,
            })
            .nth(turn as usize - 2);
        Ok(said.unwrap_or_default())
    }

    /// The folders a Work runs in, each with its place among them and its project's name.
    pub(crate) fn places(&self, work: &WorkId) -> Result<Vec<Kept>> {
        let mut of =
            self.db.prepare("SELECT position, name, path FROM work_projects WHERE work_id = ?1 ORDER BY position")?;
        let places = of.query_map([row(work)?], |row| {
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
    pub(crate) fn keep_before(&mut self, work: &WorkId, turn: u64, kept: &Kept) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO turns (work_id, turn, position, name, path, before) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![row(work)?, turn as i64, kept.position, kept.name, kept.path.to_string_lossy(), kept.before],
        )?;
        Ok(())
    }

    /// The same repository's files were kept as `after` when the turn ended, `files` of them
    /// differing.
    pub(crate) fn keep_after(
        &mut self,
        work: &WorkId,
        turn: u64,
        position: u32,
        after: &str,
        files: u32,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE turns SET after = ?4, files = ?5 WHERE work_id = ?1 AND turn = ?2 AND position = ?3",
            params![row(work)?, turn as i64, position, after, files],
        )?;
        Ok(())
    }

    /// What was kept of a Work's repositories for `turn`, or with none, for every turn that
    /// changed files, latest first.
    pub(crate) fn kept(&self, work: &WorkId, turn: Option<u64>) -> Result<Vec<(u64, Kept)>> {
        let mut of = self.db.prepare(
            "SELECT turn, position, name, path, before, after, files FROM turns
             WHERE work_id = ?1 AND (turn = ?2 OR (?2 IS NULL AND files > 0)) ORDER BY turn DESC, position",
        )?;
        let kept = of.query_map(params![row(work)?, turn.map(|turn| turn as i64)], |row| {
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

    /// A turn changed files: the Work says so, whatever state it is in. `None` if there is no
    /// such Work.
    pub(crate) fn changes(&mut self, work: &WorkId, changes: &Changes) -> Result<Option<Event>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE works SET changes = ?2 WHERE id = ?1", params![id, serde_json::to_string(changes)?])? == 0
        {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// The files a Work has handed over are now these, or none. `None` if that is what it said
    /// already, or there is no such Work.
    pub(crate) fn handed(&mut self, work: &WorkId, handed: Option<&Handed>) -> Result<Option<Event>> {
        let id = row(work)?;
        let now = handed.map(serde_json::to_string).transpose()?;
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE works SET handed = ?2 WHERE id = ?1 AND handed IS NOT ?2", params![id, now])? == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// The files attached to what was said in a Work, in the order they were attached.
    pub(crate) fn attached(&self, work: &WorkId) -> Result<Vec<HandedFile>> {
        let kept: Option<String> =
            self.db.query_row("SELECT attached FROM works WHERE id = ?1", [row(work)?], |row| row.get(0))?;
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default())
    }

    /// More files were attached to what was said in a Work. `None` with none.
    pub(crate) fn attach(&mut self, work: &WorkId, files: &[HandedFile]) -> Result<Option<Event>> {
        if files.is_empty() {
            return Ok(None);
        }
        let mut all = self.attached(work)?;
        all.extend_from_slice(files);
        let id = row(work)?;
        let tx = self.db.transaction()?;
        tx.execute("UPDATE works SET attached = ?2 WHERE id = ?1", params![id, serde_json::to_string(&all)?])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// What was chosen for a Work alone among its agent's own options.
    pub(crate) fn preferred(&self, work: &WorkId) -> Result<Vec<Chosen>> {
        let kept: Option<String> =
            self.db.query_row("SELECT chosen FROM works WHERE id = ?1", [row(work)?], |row| row.get(0))?;
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default())
    }

    /// Chooses one of them for a Work alone: `value`, or with none what its host's owner
    /// chose for every Work. `None` if that is how it stood.
    pub(crate) fn prefer(&mut self, work: &WorkId, option: &str, value: Option<&str>) -> Result<Option<Event>> {
        let before = self.preferred(work)?;
        let mut now: Vec<Chosen> = before.iter().filter(|chosen| chosen.id != option).cloned().collect();
        if let Some(value) = value {
            now.push(Chosen { id: option.to_owned(), value: value.to_owned() });
        }
        if now.len() == before.len() && now.iter().all(|chosen| before.contains(chosen)) {
            return Ok(None);
        }
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let kept = (!now.is_empty()).then(|| serde_json::to_string(&now)).transpose()?;
        tx.execute("UPDATE works SET chosen = ?2 WHERE id = ?1", params![id, kept])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Forgets what a person chose for this host under `key`.
    pub(crate) fn unset(&mut self, key: &str) -> Result<()> {
        self.db.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    /// What the Work's agent needs to pick its session up again, if it gave any.
    pub(crate) fn session(&self, work: &WorkId) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT session FROM works WHERE id = ?1", [row(work)?], |row| row.get(0))
            .optional()?
            .flatten())
    }

    pub(crate) fn keep_session(&mut self, work: &WorkId, session: &str) -> Result<()> {
        self.db.execute("UPDATE works SET session = ?2 WHERE id = ?1", params![row(work)?, session])?;
        Ok(())
    }

    /// Adds an item to a Work's timeline and, when it has one, the sentence the Work now shows.
    /// `None` if the Work is no longer running: what a stopped agent still says is dropped.
    pub(crate) fn append(&mut self, work: &WorkId, item: &Item, says: Option<&str>) -> Result<Option<(Seq, Event)>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let place = tx
            .query_row(
                "UPDATE works SET items = items + 1, says = coalesce(?2, says), updated_ms = ?3
                 WHERE id = ?1 AND state = 'running' RETURNING items",
                params![id, says, now_ms()],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        tx.execute(
            "INSERT INTO items (work_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, place.0 as i64, serde_json::to_string(item)?, now_ms()],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((place, event)))
    }

    /// A running Work's agent asks to be allowed something: the Work waits. `None` if it is not
    /// running.
    pub(crate) fn ask(&mut self, work: &WorkId, request: &Request, says: &str) -> Result<Option<Event>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let now = tx.execute(
            "UPDATE works SET state = 'waiting', request = ?2, says = ?3, updated_ms = ?4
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

    /// A person answers a waiting Work's request with one of its choices: the Work runs again.
    /// `None` if that request is not waiting, which is so once anyone has answered it.
    pub(crate) fn answer(&mut self, work: &WorkId, request: &str, choice: &str) -> Result<Option<(Choice, Event)>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let asked: Option<String> = tx
            .query_row("SELECT request FROM works WHERE id = ?1 AND state = 'waiting'", [id], |row| row.get(0))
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
            "UPDATE works SET state = 'running', request = NULL, says = ?2, updated_ms = ?3 WHERE id = ?1",
            params![id, format!("You chose \u{201c}{}\u{201d}. Going on", chosen.name), now_ms()],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((chosen, event)))
    }

    /// What a finished Work's agent predicts the person will say next, or `None` to take it back.
    /// `None` if the Work has not finished, or nothing changed.
    pub(crate) fn predict(&mut self, work: &WorkId, next: Option<&str>) -> Result<Option<Event>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let now = tx.execute(
            "UPDATE works SET next = ?2 WHERE id = ?1 AND state = 'done' AND next IS NOT ?2",
            params![id, next],
        )?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// A person has looked at an ended Work and left it. `None` if it has not ended, or was
    /// settled already.
    pub(crate) fn settled(&mut self, work: &WorkId) -> Result<Option<Event>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let now = tx.execute(
            "UPDATE works SET settled = 1 WHERE id = ?1 AND settled = 0 AND state IN ('done', 'stopped')",
            [id],
        )?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Ends a running Work in `state` with its last sentence. `None` if it had already ended.
    pub(crate) fn settle(&mut self, work: &WorkId, state: WorkState, says: &str) -> Result<Option<Event>> {
        let id = row(work)?;
        let tx = self.db.transaction()?;
        let ended = tx.execute(
            "UPDATE works SET state = ?2, says = ?3, updated_ms = ?4, next = NULL, request = NULL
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

    /// A Work's items after `cursor`, oldest first.
    pub(crate) fn items_after(&self, work: &WorkId, cursor: Option<Seq>) -> Result<Vec<(Seq, Item)>> {
        let mut after = self.db.prepare("SELECT seq, body FROM items WHERE work_id = ?1 AND seq > ?2 ORDER BY seq")?;
        let rows = after.query_map(params![row(work)?, cursor.map_or(0, |seq| seq.0 as i64)], |row| {
            Ok((seq(row)?, row.get::<_, String>(1)?))
        })?;
        let mut items = Vec::new();
        for found in rows {
            let (place, body) = found?;
            items.push((place, serde_json::from_str(&body).unwrap_or(Item::Unknown)));
        }
        Ok(items)
    }

    /// Works left running by a daemon that stopped: their agents went with it.
    pub(crate) fn interrupt(&mut self, says: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        let changed = tx.execute(
            "UPDATE works SET state = 'stopped', says = ?1, updated_ms = ?2, request = NULL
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
