use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use gannet_proto::{
    Asker, Changes, Chosen, Ci, CiState, Claim, Device, DeviceId, Event, Handed, HandedFile, Held, HostId, Item, Point,
    Project, ProjectId, Request, Seq, SessionId, SessionRole, SessionState, SessionSummary, Task,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde_json::{Value, json};

use crate::{attached, files::Worktree, projects::Folder};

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
    hops INTEGER NOT NULL DEFAULT 0,
    created_ms INTEGER NOT NULL DEFAULT 0,
    tasks TEXT,
    ci TEXT,
    ci_folder TEXT,
    ci_told INTEGER NOT NULL DEFAULT 0,
    asked TEXT,
    forks INTEGER NOT NULL DEFAULT 0,
    pr_watch TEXT,
    allowed TEXT,
    paused TEXT,
    agents TEXT,
    asked_by TEXT,
    -- The turns it had when it last settled: it settles again only once a later turn leaves work.
    settled_turns INTEGER,
    -- JSON-encoded SessionRole when this session is a bound @role sidecar of another session.
    role_meta TEXT,
    -- Its role hooks are paused (`host::sessions::role_hooks` keeps it).
    role_hooks_muted INTEGER,
    pinned INTEGER NOT NULL DEFAULT 0
);
-- The devices this host trusts, each by its own key on the link.
CREATE TABLE IF NOT EXISTS devices (id TEXT PRIMARY KEY, name TEXT NOT NULL, added_ms INTEGER NOT NULL, given TEXT);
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
    branch TEXT,
    head TEXT,
    PRIMARY KEY (session_id, turn, position)
);
CREATE TABLE IF NOT EXISTS projects (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    repository INTEGER NOT NULL,
    github INTEGER NOT NULL DEFAULT 0,
    added_ms INTEGER NOT NULL DEFAULT 0
);
-- The folders a session runs in, as they were when it started: a project renamed or removed since
-- does not change where the session was.
CREATE TABLE IF NOT EXISTS inherited_pictures (
    session_id INTEGER NOT NULL,
    owner INTEGER NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (session_id, owner, name)
);
CREATE TABLE IF NOT EXISTS session_projects (
    session_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    path TEXT NOT NULL,
    origin TEXT,
    branch TEXT,
    made INTEGER NOT NULL DEFAULT 1,
    PRIMARY KEY (session_id, position)
);
CREATE TABLE IF NOT EXISTS items (
    session_id INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    body TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_id, seq)
);
-- What a working session holds that only one session here uses at a time, by its name as compared
-- (any case, any spacing), with the words it was first claimed in and why.
CREATE TABLE IF NOT EXISTS claims (
    name TEXT PRIMARY KEY,
    session_id INTEGER NOT NULL,
    what TEXT NOT NULL,
    why TEXT NOT NULL,
    since_ms INTEGER NOT NULL
);
-- A claim lasts as long as its session's turn: however the turn ends, what it held is let go.
CREATE TRIGGER IF NOT EXISTS claims_end_with_the_turn AFTER UPDATE OF state ON sessions
WHEN NEW.state IN ('done', 'stopped')
BEGIN
    DELETE FROM claims WHERE session_id = NEW.id;
END;
CREATE INDEX IF NOT EXISTS claims_by_session ON claims (session_id);
CREATE INDEX IF NOT EXISTS turns_by_path ON turns (path);
CREATE INDEX IF NOT EXISTS session_projects_by_path ON session_projects (path);
CREATE TABLE IF NOT EXISTS session_children (
    parent_session_id INTEGER NOT NULL,
    child_host TEXT NOT NULL,
    child_session TEXT NOT NULL,
    PRIMARY KEY (parent_session_id, child_host, child_session)
);
-- The diff each role's hook last showed it in a session (`host::sessions::role_hooks`).
CREATE TABLE IF NOT EXISTS session_role_hooks (
    session_id INTEGER NOT NULL,
    role TEXT NOT NULL,
    diff TEXT NOT NULL,
    PRIMARY KEY (session_id, role)
);
CREATE TABLE IF NOT EXISTS session_roles (
    parent_session_id INTEGER NOT NULL,
    role TEXT NOT NULL,
    child_session_id INTEGER NOT NULL,
    PRIMARY KEY (parent_session_id, role)
);
CREATE TABLE IF NOT EXISTS session_github_links (
    session_id INTEGER NOT NULL, kind TEXT NOT NULL, repo TEXT NOT NULL, number INTEGER NOT NULL,
    title TEXT NOT NULL, url TEXT NOT NULL, state TEXT NOT NULL, head_sha TEXT,
    draft INTEGER NOT NULL DEFAULT 0, linked_ms INTEGER NOT NULL, PRIMARY KEY (session_id, kind, repo, number)
);
CREATE INDEX IF NOT EXISTS session_github_links_by_item ON session_github_links (repo, kind, number);
-- A session brought in from an agent's own app: how much said there was brought, how many turns
-- it had then and when its app last wrote to it, to bring what its app adds later while Gannet has
-- not taken it up.
CREATE TABLE IF NOT EXISTS brought (
    session_id INTEGER PRIMARY KEY, said INTEGER NOT NULL, turns INTEGER NOT NULL, touched_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS pr_reviews (
    repo TEXT NOT NULL, number INTEGER NOT NULL, head_sha TEXT NOT NULL, session_id INTEGER NOT NULL,
    reviewed_ms INTEGER NOT NULL, PRIMARY KEY (repo, number)
);
CREATE TABLE IF NOT EXISTS canvases (
    scope TEXT NOT NULL,
    producer TEXT NOT NULL,
    id TEXT NOT NULL,
    title TEXT NOT NULL,
    rev INTEGER NOT NULL DEFAULT 1,
    html TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT '{}',
    focus TEXT NOT NULL DEFAULT 'auto',
    updated_ms INTEGER NOT NULL,
    PRIMARY KEY (scope, producer, id)
);
CREATE TABLE IF NOT EXISTS canvas_events (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    scope TEXT NOT NULL,
    producer TEXT NOT NULL,
    canvas_id TEXT NOT NULL,
    action TEXT NOT NULL,
    payload TEXT NOT NULL DEFAULT 'null',
    at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS canvas_events_by_canvas ON canvas_events (scope, producer, canvas_id, seq);";

const AFRESH: &str = "
DROP TABLE IF EXISTS items;
DROP TABLE IF EXISTS turns;
DROP TABLE IF EXISTS sessions;
DROP TABLE IF EXISTS session_projects;
DROP TABLE IF EXISTS session_children;
DROP TABLE IF EXISTS session_roles;
DROP TABLE IF EXISTS session_role_hooks;
DROP TABLE IF EXISTS works;
DROP TABLE IF EXISTS work_projects;";

fn add_column(db: &Connection, table: &str, column: &str, kind: &str) -> Result<()> {
    let kept: i64 =
        db.query_row(&format!("SELECT count(*) FROM pragma_table_info('{table}') WHERE name = ?1"), [column], |row| {
            row.get(0)
        })?;
    if kept == 0 {
        db.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {kind}"))?;
    }
    Ok(())
}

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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Repository {
    pub branch: Option<String>,
    pub slug: Option<String>,
}

pub(crate) struct Store {
    db: Connection,
    branches: HashMap<String, Repository>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Begun {
    pub turn: u64,
    pub said: u64,
}

/// What a new session opens with, besides its places.
struct Opening<'a> {
    title: &'a str,
    says: &'a str,
    taken: Taken<'a>,
    asked: bool,
    asked_by: Option<String>,
    role: Option<String>,
}

/// The places of chosen projects: a session makes its own worktree of a repository not on trunk.
fn chosen_places(projects: &[Project]) -> Vec<(String, String, bool)> {
    let made = |project: &Project| !project.repository || crate::files::on_trunk(Path::new(&project.path));
    projects.iter().map(|project| (project.name.clone(), project.path.clone(), made(project))).collect()
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Taken<'a> {
    pub agent: &'a str,
    pub choice: &'a str,
    pub hops: u32,
}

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Timed {
    pub seq: Seq,
    pub at: u64,
    pub item: Item,
}

impl Timed {
    pub(crate) fn frame(self, session: SessionId) -> gannet_proto::Frame {
        gannet_proto::Frame::Item { session, seq: self.seq, at: self.at, item: self.item }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Left {
    pub after: String,
    pub files: u32,
    pub branch: Option<String>,
    pub head: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Failed<'a> {
    pub says: &'a str,
    pub next: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Landing {
    pub path: PathBuf,
    pub branch: String,
    pub head: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MadePlace {
    pub folder: PathBuf,
    pub branches: Vec<String>,
    pub merged_prs: Vec<(u64, String)>,
    pub open_prs: Vec<(u64, String)>,
    pub held_elsewhere: Vec<String>,
}

/// Pure database projection for a session's `made = 1` repositories, resolved outside the `Store`
/// lock so filesystem checks and `git remote get-url origin` never block concurrent store readers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawMadePlace {
    pub folder: PathBuf,
    pub branches: Vec<String>,
    pub links: Vec<(String, u64, String, String)>,
    pub held_elsewhere: Vec<String>,
}

impl RawMadePlace {
    /// Filters to git repositories and matches PR links against the folder's GitHub slug.
    /// Avoids invoking `slug_of` when no link carries a repository slug to match against.
    pub(crate) fn resolve(
        self,
        mut is_repo: impl FnMut(&Path) -> bool,
        mut slug_of: impl FnMut(&Path) -> Option<String>,
    ) -> Option<MadePlace> {
        if !is_repo(&self.folder) {
            return None;
        }
        let needs_slug = self.links.iter().any(|(repo, _, _, _)| !repo.is_empty());
        let slug = if needs_slug { slug_of(&self.folder) } else { None };
        let mut merged_prs = Vec::new();
        let mut open_prs = Vec::new();
        for (repo, num, state, sha) in self.links {
            if !repo.is_empty() && slug.as_deref() != Some(repo.as_str()) {
                continue;
            }
            if state == "merged" {
                merged_prs.push((num, sha));
            } else if !sha.is_empty() {
                open_prs.push((num, sha));
            }
        }
        Some(MadePlace {
            folder: self.folder,
            branches: self.branches,
            merged_prs,
            open_prs,
            held_elsewhere: self.held_elsewhere,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Kept {
    pub position: u32,
    pub name: String,
    pub path: PathBuf,
    pub before: String,
    pub after: Option<String>,
    pub files: u32,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

/// A session an agent's own app kept, to bring into Gannet as it stands there.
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

/// A session brought in that its own app may have gone on with, while Gannet has not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Grown {
    pub session: SessionId,
    pub said: usize,
    pub touched_ms: u64,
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

fn seq(row: &rusqlite::Row<'_>) -> rusqlite::Result<Seq> {
    row.get::<_, i64>(0).map(|place| Seq(place as u64))
}

fn put(tx: &Transaction<'_>, id: i64, place: Seq, item: &Item) -> Result<Timed> {
    let at = now_ms();
    tx.execute(
        "INSERT INTO items (session_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)",
        params![id, place.0 as i64, serde_json::to_string(item)?, at],
    )?;
    Ok(Timed { seq: place, at: at as u64, item: item.clone() })
}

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

const BETWEEN: char = '\u{1f}';

const SUMMARY: &str = "SELECT id, title, state, says, updated_ms,
    (SELECT group_concat(name, char(31)) FROM (SELECT name FROM session_projects WHERE session_id = sessions.id ORDER BY position)),
    settled, next, request, changes, handed, attached, chosen, held, coalesce(agent, ''), since_ms, archived, turns,
    created_ms, tasks, ci, CASE WHEN asked IS NOT title THEN asked END, forks,
    (SELECT branch FROM session_projects WHERE session_id = sessions.id ORDER BY position LIMIT 1),
    (SELECT json_group_array(json_object('what', what, 'why', why, 'since_ms', since_ms))
        FROM (SELECT what, why, since_ms FROM claims WHERE session_id = sessions.id ORDER BY since_ms)),
    (SELECT json_group_array(json_object(
            'kind', kind, 'number', number, 'title', title, 'url', url,
            'state', state, 'repo', repo, 'head_sha', head_sha,
            'draft', json(CASE WHEN draft != 0 THEN 'true' ELSE 'false' END)))
        FROM (SELECT kind, number, title, url, state, repo, head_sha, draft
              FROM session_github_links WHERE session_id = sessions.id ORDER BY linked_ms)),
    pr_watch, paused, agents, asked_by, role_meta, coalesce(role_hooks_muted, 0), pinned
    FROM sessions";

fn agents_from(kept: Option<String>) -> Vec<String> {
    kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default()
}

/// Appends `agent` to the session's ordered history of agents, deduplicating earlier mentions so
/// the most recent agent always sits last.
fn push_agent(mut history: Vec<String>, agent: &str) -> Vec<String> {
    let agent = agent.trim();
    if agent.is_empty() {
        return history;
    }
    history.retain(|seen| !seen.eq_ignore_ascii_case(agent));
    history.push(agent.to_owned());
    history
}

fn summed(files: &[HandedFile]) -> Option<Handed> {
    (!files.is_empty()).then(|| Handed { files: files.len() as u32, bytes: files.iter().map(|file| file.bytes).sum() })
}

fn summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionSummary> {
    let projects: Option<String> = row.get(5)?;
    let agent: String = row.get(14)?;
    let agents = push_agent(agents_from(row.get(28)?), &agent);
    Ok(SessionSummary {
        id: SessionId(format!("w{}", row.get::<_, i64>(0)?)),
        title: row.get(1)?,
        asked: row.get(21)?,
        forks: row.get(22)?,
        projects: projects.map(|names| names.split(BETWEEN).map(str::to_owned).collect()).unwrap_or_default(),
        state: state_named(&row.get::<_, String>(2)?),
        says: row.get(3)?,
        updated_ms: row.get::<_, i64>(4)? as u64,
        settled: row.get(6)?,
        next: row.get(7)?,
        request: row.get::<_, Option<String>>(8)?.and_then(|asked| serde_json::from_str(&asked).ok()),
        changes: row.get::<_, Option<String>>(9)?.and_then(|changed| serde_json::from_str(&changed).ok()),
        handed: row.get::<_, Option<String>>(10)?.and_then(|handed| serde_json::from_str(&handed).ok()),
        attached: row
            .get::<_, Option<String>>(11)?
            .and_then(|kept| serde_json::from_str::<Vec<HandedFile>>(&kept).ok())
            .and_then(|files| summed(&files)),
        chosen: row.get::<_, Option<String>>(12)?.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default(),
        held: held_from(row.get(13)?)
            .iter()
            .filter_map(|held| {
                Some(Held {
                    id: held["id"].as_str()?.to_owned(),
                    text: held["text"].as_str()?.to_owned(),
                    error: held["error"].as_str().map(str::to_owned),
                })
            })
            .collect(),
        agent,
        agents,
        since_ms: row.get::<_, i64>(15)? as u64,
        archived: row.get(16)?,
        turns: row.get::<_, i64>(17)? as u64,
        created_ms: row.get::<_, i64>(18)? as u64,
        tasks: row.get::<_, Option<String>>(19)?.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default(),
        ci: ci_from(row.get(20)?),
        worktree_branch: row.get(23)?,
        claims: row.get::<_, Option<String>>(24)?.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default(),
        links: row.get::<_, Option<String>>(25)?.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default(),
        pr_watch: row.get::<_, Option<String>>(26)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        paused: row.get::<_, Option<String>>(27)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        from: row.get::<_, Option<String>>(29)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        role: row.get::<_, Option<String>>(30)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        role_hooks_muted: row.get(31)?,
        pinned: row.get(32)?,
    })
}

/// A claim's name as claims are compared: two sessions asking for "iOS Simulator" and "ios  simulator"
/// ask for the same thing.
fn claim_name(what: &str) -> String {
    what.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn holding(row: &rusqlite::Row<'_>) -> rusqlite::Result<Holding> {
    Ok(Holding {
        session: SessionId(format!("w{}", row.get::<_, i64>(0)?)),
        title: row.get(1)?,
        claim: Claim { what: row.get(2)?, why: row.get(3)?, since_ms: row.get::<_, i64>(4)? as u64 },
    })
}

const HOLDING: &str = "SELECT claims.session_id, sessions.title, claims.what, claims.why, claims.since_ms
    FROM claims JOIN sessions ON sessions.id = claims.session_id";

/// A claim and the session holding it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Holding {
    pub session: SessionId,
    pub title: String,
    pub claim: Claim,
}

/// What asking for a claim came to.
#[derive(Debug)]
pub(crate) enum Claimed {
    /// It is the session's now, and its summary says so.
    Taken(Event),
    /// The session held it already.
    Kept,
    /// Another session holds it.
    By(Holding),
}

fn as_it_stands(items: Vec<Timed>) -> Vec<Timed> {
    let mut kept: Vec<Timed> = Vec::new();
    for timed in items {
        match timed.item {
            Item::Rewound { to } => kept.retain(|earlier| earlier.seq.0 < to),
            Item::Point { .. } | Item::Withdrawn { .. } => {}
            _ => kept.push(timed),
        }
    }
    kept
}

fn add(tx: &Transaction<'_>, id: i64, item: &Item) -> Result<(Timed, Event)> {
    let place =
        tx.query_row("UPDATE sessions SET items = items + 1 WHERE id = ?1 RETURNING items", params![id], seq)?;
    let timed = put(tx, id, place, item)?;
    Ok((timed, changed(tx, id)?))
}

fn ci_from(kept: Option<String>) -> Option<Ci> {
    kept.and_then(|kept| serde_json::from_str(&kept).ok())
}

fn held_from(kept: Option<String>) -> Vec<Value> {
    kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default()
}

fn held_in(tx: &Transaction<'_>, id: i64) -> Result<Vec<Value>> {
    Ok(held_from(tx.query_row("SELECT held FROM sessions WHERE id = ?1", [id], |row| row.get(0))?))
}

fn keep_held(tx: &Transaction<'_>, id: i64, held: &[Value]) -> Result<Event> {
    write_held(tx, id, held)?;
    changed(tx, id)
}

fn write_held(tx: &Transaction<'_>, id: i64, held: &[Value]) -> Result<()> {
    let kept = (!held.is_empty()).then(|| serde_json::to_string(held)).transpose()?;
    tx.execute("UPDATE sessions SET held = ?2 WHERE id = ?1", params![id, kept])?;
    Ok(())
}

fn project(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    let path: String = row.get(2)?;
    let repository: bool = row.get(3)?;
    let stored_gh: bool = row.get(4)?;
    let github = stored_gh;
    Ok(Project {
        id: ProjectId(format!("p{}", row.get::<_, i64>(0)?)),
        name: row.get(1)?,
        path,
        repository,
        branch: None,
        github,
        github_repo: None,
        added_ms: row.get::<_, i64>(5)? as u64,
    })
}

fn projects(db: &Connection, branches: &HashMap<String, Repository>) -> rusqlite::Result<Vec<Project>> {
    let mut all = db.prepare("SELECT id, name, path, repository, github, added_ms FROM projects ORDER BY id")?;
    let all = all.query_map([], project)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let seen = |mut project: Project| {
        if let Some(repository) = branches.get(&project.path) {
            project.branch.clone_from(&repository.branch);
            project.github_repo.clone_from(&repository.slug);
            project.github = repository.slug.is_some();
        }
        project
    };
    Ok(all.into_iter().map(seen).collect())
}

fn project_row(id: &ProjectId) -> Result<i64> {
    id.0.strip_prefix('p').and_then(|n| n.parse().ok()).with_context(|| format!("no project {}", id.0))
}

fn bump(tx: &Transaction<'_>) -> rusqlite::Result<Seq> {
    tx.query_row(
        "INSERT INTO meta (key, value) VALUES ('shell_seq', 1)
         ON CONFLICT (key) DO UPDATE SET value = value + 1 RETURNING value",
        [],
        seq,
    )
}

fn changed(tx: &Transaction<'_>, id: i64) -> Result<Event> {
    let session = tx.query_row(&format!("{SUMMARY} WHERE id = ?1"), [id], summary)?;
    Ok(Event::Session { seq: bump(tx)?, session: Box::new(session) })
}

/// Old forks copied the picture item and its original timestamp verbatim, without copying the
/// file. Only restore a reference when exactly one earlier session recorded that original item.
fn restore_fork_pictures(db: &mut Connection) -> Result<()> {
    let tx = db.transaction()?;
    if tx.execute("INSERT OR IGNORE INTO meta (key, value) VALUES ('fork_picture_owners', 1)", [])? == 0 {
        return Ok(());
    }
    let copies = {
        let mut find = tx.prepare(
            "WITH pictures AS MATERIALIZED (
                 SELECT i.session_id, i.seq, i.at_ms, i.body, s.created_ms
                 FROM items i JOIN sessions s ON s.id = i.session_id
                 WHERE json_valid(i.body) AND json_extract(i.body, '$.item') = 'picture'
                   AND json_extract(i.body, '$.file.at') = 'shown'
             )
             SELECT copy.session_id, copy.seq, original.session_id, copy.body
             FROM pictures copy JOIN pictures original ON original.at_ms = copy.at_ms AND original.body = copy.body
             WHERE copy.at_ms < copy.created_ms AND original.at_ms >= original.created_ms
               AND original.session_id < copy.session_id
             GROUP BY copy.session_id, copy.seq HAVING count(DISTINCT original.session_id) = 1",
        )?;
        find.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    for (session, seq, owner, body) in copies {
        let Ok(Item::Picture { mut file }) = serde_json::from_str(&body) else { continue };
        file.at = format!("shown-w{owner}");
        tx.execute(
            "INSERT OR IGNORE INTO inherited_pictures (session_id, owner, name) VALUES (?1, ?2, ?3)",
            params![session, owner, file.name],
        )?;
        tx.execute(
            "UPDATE items SET body = ?3 WHERE session_id = ?1 AND seq = ?2",
            params![session, seq, serde_json::to_string(&Item::Picture { file })?],
        )?;
    }
    tx.commit()?;
    Ok(())
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut db = Connection::open(path).with_context(|| format!("could not open {}", path.display()))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "busy_timeout", 5000)?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        {
            let tx = db.transaction()?;
            if kept_before_sessions(&tx)? {
                tx.execute_batch(AFRESH)?;
            }
            tx.execute_batch(SCHEMA)?;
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
                ("created_ms", "INTEGER NOT NULL DEFAULT 0"),
                ("tasks", "TEXT"),
                ("ci", "TEXT"),
                ("ci_folder", "TEXT"),
                ("ci_told", "INTEGER NOT NULL DEFAULT 0"),
                ("asked", "TEXT"),
                ("forks", "INTEGER NOT NULL DEFAULT 0"),
                ("pr_watch", "TEXT"),
                ("allowed", "TEXT"),
                ("paused", "TEXT"),
                ("agents", "TEXT"),
                ("asked_by", "TEXT"),
                ("settled_turns", "INTEGER"),
                ("role_meta", "TEXT"),
                ("role_hooks_muted", "INTEGER"),
                ("pinned", "INTEGER NOT NULL DEFAULT 0"),
            ] {
                add_column(&tx, "sessions", column, kind)?;
            }
            for column in ["github", "added_ms"] {
                add_column(&tx, "projects", column, "INTEGER NOT NULL DEFAULT 0")?;
            }
            for (column, kind) in [("branch", "TEXT"), ("head", "TEXT")] {
                add_column(&tx, "turns", column, kind)?;
            }
            for column in ["origin", "branch"] {
                add_column(&tx, "session_projects", column, "TEXT")?;
            }
            add_column(&tx, "session_projects", "made", "INTEGER NOT NULL DEFAULT 1")?;
            tx.execute_batch(
                "UPDATE sessions SET created_ms = coalesce(
                     (SELECT min(at_ms) FROM items WHERE items.session_id = sessions.id), since_ms, updated_ms)
                 WHERE created_ms = 0;
                 UPDATE sessions SET agents = json_array(agent)
                 WHERE agents IS NULL AND agent IS NOT NULL AND agent != ''",
            )?;
            add_column(&tx, "devices", "given", "TEXT")?;
            tx.commit()?;
        }
        restore_fork_pictures(&mut db)?;
        Ok(Self { db, branches: HashMap::new() })
    }

    pub(crate) fn snapshot(&self) -> Result<Event> {
        let at = self.db.query_row("SELECT value FROM meta WHERE key = 'shell_seq'", [], seq).optional()?;
        let mut all = self.db.prepare(&format!("{SUMMARY} ORDER BY updated_ms DESC, id DESC"))?;
        let sessions = all.query_map([], summary)?.collect::<rusqlite::Result<_>>()?;
        Ok(Event::Snapshot { seq: at.unwrap_or(Seq(0)), sessions, projects: projects(&self.db, &self.branches)? })
    }

    pub(crate) fn projects(&self) -> Result<Vec<Project>> {
        Ok(projects(&self.db, &self.branches)?)
    }

    pub(crate) fn add_project(&mut self, name: &str, folder: &Folder) -> Result<Option<Event>> {
        let path = folder.path.to_string_lossy();
        let tx = self.db.transaction()?;
        let added = tx.execute(
            "INSERT INTO projects (name, path, repository, github, added_ms) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (path) DO NOTHING",
            params![name, path, folder.repository, folder.slug.is_some(), now_ms()],
        )?;
        if added == 0 {
            return Ok(None);
        }
        self.branches
            .insert(path.into_owned(), Repository { branch: folder.branch.clone(), slug: folder.slug.clone() });
        let event = Event::Projects { projects: projects(&tx, &self.branches)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(Some(event))
    }

    /// Keeps the branch each repository was seen on, by its path, and tells the projects again
    /// when one differs from what was kept: every project told carries the branch kept for it.
    pub(crate) fn branches_seen(&mut self, seen: HashMap<String, Repository>) -> Result<Option<Event>> {
        let switched = seen.iter().any(|(path, branch)| self.branches.get(path) != Some(branch));
        if !switched {
            return Ok(None);
        }
        self.branches.extend(seen);
        let tx = self.db.transaction()?;
        let event = Event::Projects { projects: projects(&tx, &self.branches)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(Some(event))
    }

    /// The branch each session's worktree was last seen on, by the worktree's path.
    pub(crate) fn worktree_branches(&self) -> Result<Vec<(String, String)>> {
        let mut of = self.db.prepare(
            "SELECT DISTINCT path, branch FROM session_projects WHERE origin IS NOT NULL AND branch IS NOT NULL",
        )?;
        let kept = of.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(kept.collect::<rusqlite::Result<_>>()?)
    }

    /// Worktrees found on another branch than the one kept, switched or renamed in them: each keeps
    /// the branch it is on now, and the sessions working in it are told again.
    pub(crate) fn worktree_branches_switched(&mut self, switched: &[(String, String)]) -> Result<Vec<Event>> {
        let tx = self.db.transaction()?;
        let mut sessions = Vec::new();
        for (path, branch) in switched {
            let mut of =
                tx.prepare("SELECT DISTINCT session_id FROM session_projects WHERE path = ?1 AND origin IS NOT NULL")?;
            let working = of.query_map([path], |row| row.get::<_, i64>(0))?;
            sessions.extend(working.collect::<rusqlite::Result<Vec<_>>>()?);
            drop(of);
            tx.execute(
                "UPDATE session_projects SET branch = ?2 WHERE path = ?1 AND origin IS NOT NULL",
                params![path, branch],
            )?;
        }
        sessions.sort_unstable();
        sessions.dedup();
        let told = sessions.into_iter().map(|id| changed(&tx, id)).collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(told)
    }

    pub(crate) fn remove_project(&mut self, id: &ProjectId) -> Result<Option<Event>> {
        let tx = self.db.transaction()?;
        let row = project_row(id)?;
        let path: Option<String> =
            tx.query_row("SELECT path FROM projects WHERE id = ?1", [row], |r| r.get(0)).optional()?;
        if tx.execute("DELETE FROM projects WHERE id = ?1", [row])? == 0 {
            return Ok(None);
        }
        if let Some(path) = path {
            self.branches.remove(&path);
        }
        let event = Event::Projects { projects: projects(&tx, &self.branches)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn start(
        &mut self,
        title: &str,
        says: &str,
        projects: &[Project],
        taken: Taken<'_>,
        from: Option<&Asker>,
    ) -> Result<Event> {
        let asked_by = from.map(serde_json::to_string).transpose()?;
        self.open_session(Opening { title, says, taken, asked: true, asked_by, role: None }, &chosen_places(projects))
    }

    /// Creates a draft parent session (`turns = 0`, resting in `done` state) when the user opens a
    /// blank New Session directly with `@brainstormer` or another role sidecar before starting Main.
    pub(crate) fn begin_draft(
        &mut self,
        title: &str,
        says: &str,
        projects: &[Project],
        taken: Taken<'_>,
    ) -> Result<Event> {
        let opening = Opening { title, says, taken, asked: false, asked_by: None, role: None };
        self.open_session(opening, &chosen_places(projects))
    }

    /// Creates a `@role` sidecar session working in `places`, its parent's own folders (`made = 0`,
    /// so the parent alone clears its worktree); `host::sessions::roles` binds it to the parent.
    pub(crate) fn begin_role(
        &mut self,
        title: &str,
        says: &str,
        places: &[Kept],
        taken: Taken<'_>,
        role: &SessionRole,
    ) -> Result<Event> {
        let shared: Vec<_> =
            places.iter().map(|place| (place.name.clone(), place.path.display().to_string(), false)).collect();
        let role = Some(serde_json::to_string(role)?);
        self.open_session(Opening { title, says, taken, asked: true, asked_by: None, role }, &shared)
    }

    /// A new session in `places` (name, path, and whether the session made it): asked, it starts
    /// running its first turn; not, it rests as a draft with none.
    fn open_session(&mut self, opening: Opening<'_>, places: &[(String, String, bool)]) -> Result<Event> {
        let Opening { title, says, taken, asked, asked_by, role } = opening;
        let tx = self.db.transaction()?;
        let now = now_ms();
        let agents = push_agent(Vec::new(), taken.agent);
        let kept_agents = (!agents.is_empty()).then(|| serde_json::to_string(&agents)).transpose()?;
        let (state, turns) = if asked { ("running", 1) } else { ("done", 0) };
        tx.execute(
            "INSERT INTO sessions (title, asked, state, says, updated_ms, turns, agent, agents, since_ms, agent_choice, hops, created_ms, asked_by, role_meta)
             VALUES (?1, CASE WHEN ?10 THEN ?1 END, ?11, ?2, ?3, ?12, ?4, ?5, ?3, ?6, ?7, ?3, ?8, ?9)",
            params![title, says, now, taken.agent, kept_agents, taken.choice, taken.hops, asked_by, role, asked, state, turns],
        )?;
        let id = tx.last_insert_rowid();
        for (position, (name, path, made)) in places.iter().enumerate() {
            tx.execute(
                "INSERT INTO session_projects (session_id, position, name, path, made) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, position as i64, name, path, made],
            )?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Marks an in-place session's repositories as carrying on existing work (such as an open pull
    /// request attached when starting the session) so Gannet never auto-deletes that branch.
    pub(crate) fn keep_carried(&mut self, session: &SessionId) -> Result<()> {
        self.db.execute(
            "UPDATE session_projects SET made = 0 WHERE session_id = ?1 AND origin IS NULL",
            [row(session)?],
        )?;
        Ok(())
    }

    pub(crate) fn again(
        &mut self,
        session: &SessionId,
        mut said: Item,
        says: &str,
        taken: Taken<'_>,
        queued: Option<&str>,
    ) -> Result<Option<(Timed, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let prior: Option<String> =
            tx.query_row("SELECT agents FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten();
        let history = push_agent(agents_from(prior), taken.agent);
        let kept_agents = (!history.is_empty()).then(|| serde_json::to_string(&history)).transpose()?;
        let place = tx
            .query_row(
                "UPDATE sessions SET state = 'running', settled = 0, next = NULL, items = items + 1, turns = turns + 1,
                 says = ?2, updated_ms = ?3, since_ms = ?3, agent = ?4, agents = coalesce(?6, agents), archived = 0,
                 hops = ?5, paused = NULL
                 WHERE id = ?1 AND state IN ('done', 'stopped') RETURNING items",
                params![id, says, now_ms(), taken.agent, taken.hops, kept_agents],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        if let Some(queued) = queued {
            let mut held = held_in(&tx, id)?;
            if held.first().and_then(|entry| entry["id"].as_str()) != Some(queued) {
                bail!("That message is no longer next in the queue.")
            }
            let turn: i64 = tx.query_row("SELECT turns FROM sessions WHERE id = ?1", [id], |r| r.get(0))?;
            let Item::Said { delivery, .. } = &mut said else { bail!("Only a message can leave the queue.") };
            *delivery = Some(gannet_proto::Delivery { held: queued.to_owned(), turn: turn as u64 });
            held.remove(0);
            write_held(&tx, id, &held)?;
        }
        let timed = put(&tx, id, place, &said)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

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
        let sequence: i64 = tx.query_row("SELECT value FROM meta WHERE key = 'shell_seq'", [], |r| r.get(0))?;
        let held_id = format!("q{sequence}");
        held.push(json!({ "id": held_id, "text": text, "sent": sent }));
        let event = keep_held(&tx, id, &held)?;
        tx.commit()?;
        Ok(Some((held_id, event)))
    }

    pub(crate) fn withdraw(&mut self, session: &SessionId, held: &str) -> Result<Option<(Timed, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let mut all = held_in(&tx, id)?;
        let before = all.len();
        all.retain(|kept| kept["id"].as_str() != Some(held));
        if all.len() == before {
            return Ok(None);
        }
        write_held(&tx, id, &all)?;
        let update = add(&tx, id, &Item::Withdrawn { held: held.to_owned() })?;
        tx.commit()?;
        Ok(Some(update))
    }

    pub(crate) fn next_held(&self, session: &SessionId) -> Result<Option<Value>> {
        let held: Option<String> = self
            .db
            .query_row(
                "SELECT held FROM sessions WHERE id = ?1 AND state IN ('done', 'stopped')",
                [row(session)?],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(held_from(held).into_iter().next())
    }

    pub(crate) fn held_error(
        &mut self,
        session: &SessionId,
        message: &Value,
        begun: Option<Begun>,
        why: &str,
    ) -> Result<Option<(Option<Timed>, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let mut held = held_in(&tx, id)?;
        let mut rewound = None;
        if let Some(begun) = begun {
            // Its turn began, but the agent never heard it: the turn is undone and the message waits again.
            let turns: i64 = tx.query_row("SELECT turns FROM sessions WHERE id = ?1", [id], |row| row.get(0))?;
            if turns as u64 == begun.turn {
                tx.execute(
                    "UPDATE sessions SET state = 'stopped', says = ?2, updated_ms = ?3
                     WHERE id = ?1 AND state = 'running'",
                    params![id, why, now_ms()],
                )?;
                rewound = Some(add(&tx, id, &Item::Rewound { to: begun.said })?.0);
            }
            let mut message = message.clone();
            message["error"] = json!(why);
            held.insert(0, message);
        } else {
            let Some(entry) = held.iter_mut().find(|entry| entry["id"] == message["id"]) else { return Ok(None) };
            entry["error"] = json!(why);
        }
        let event = keep_held(&tx, id, &held)?;
        tx.commit()?;
        Ok(Some((rewound, event)))
    }

    pub(crate) fn folders(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let mut of = self.db.prepare("SELECT path FROM session_projects WHERE session_id = ?1 ORDER BY position")?;
        let paths = of.query_map([row(session)?], |row| row.get::<_, String>(0))?;
        Ok(paths.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().map(PathBuf::from).collect())
    }

    pub(crate) fn work_apart(&mut self, session: &SessionId, position: u32, worktree: &Worktree) -> Result<Event> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        tx.execute(
            "UPDATE session_projects SET path = ?3, origin = ?4, branch = ?5, made = ?6
             WHERE session_id = ?1 AND position = ?2 AND origin IS NULL",
            params![
                id,
                position,
                worktree.at.to_string_lossy(),
                worktree.origin.to_string_lossy(),
                worktree.branch,
                worktree.made
            ],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    pub(crate) fn worktrees(&self, session: &SessionId) -> Result<Vec<Worktree>> {
        self.worktrees_where(session, "")
    }

    pub(crate) fn worktrees_left(&self, session: &SessionId) -> Result<Vec<Worktree>> {
        self.worktrees_where(
            session,
            "AND EXISTS (SELECT 1 FROM sessions WHERE sessions.id = mine.session_id
                         AND (sessions.settled = 1 OR sessions.archived = 1))
             AND NOT EXISTS (SELECT 1 FROM session_projects AS other JOIN sessions ON sessions.id = other.session_id
                 WHERE other.path = mine.path AND other.session_id != mine.session_id
                   AND sessions.settled = 0 AND sessions.archived = 0)",
        )
    }

    pub(crate) fn is_settled_or_archived(&self, session: &SessionId) -> Result<bool> {
        Ok(self
            .db
            .query_row("SELECT settled != 0 OR archived != 0 FROM sessions WHERE id = ?1", [row(session)?], |r| {
                r.get(0)
            })
            .optional()?
            .unwrap_or(false))
    }

    pub(crate) fn active_folders(&self) -> Result<Vec<PathBuf>> {
        let mut of = self.db.prepare(
            "SELECT DISTINCT sp.path FROM session_projects sp
             JOIN sessions s ON s.id = sp.session_id
             WHERE s.state IN ('running', 'waiting')",
        )?;
        let paths = of.query_map([], |r| r.get::<_, String>(0))?;
        Ok(paths.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().map(PathBuf::from).collect())
    }

    /// Repositories where a settled or archived session created branches of its own (`made = 1`),
    /// with the candidate branch names and raw PR links it left behind, excluding any branch still
    /// held by another unsettled, unarchived session.
    ///
    /// Performs only SQLite queries (no filesystem or `git` calls) so the caller can drop the
    /// `Store` lock before resolving repositories and GitHub slugs via [`RawMadePlace::resolve`].
    pub(crate) fn made_places(&self, session: &SessionId) -> Result<Vec<RawMadePlace>> {
        if !self.is_settled_or_archived(session)? {
            return Ok(Vec::new());
        }
        let id = row(session)?;
        let mut active_stmt = self.db.prepare(
            "SELECT DISTINCT sp.branch FROM session_projects sp
             JOIN sessions s ON s.id = sp.session_id
             WHERE s.id != ?1 AND s.settled = 0 AND s.archived = 0 AND sp.branch IS NOT NULL
             UNION
             SELECT DISTINCT t.branch FROM turns t
             JOIN sessions s ON s.id = t.session_id
             WHERE s.id != ?1 AND s.settled = 0 AND s.archived = 0 AND t.branch IS NOT NULL",
        )?;
        let held_elsewhere: Vec<String> =
            active_stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;

        let mut sp_stmt = self.db.prepare(
            "SELECT position, coalesce(origin, path) FROM session_projects
             WHERE session_id = ?1 AND made != 0 ORDER BY position",
        )?;
        let rows: Vec<(i64, String)> =
            sp_stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }

        let mut links_stmt = self.db.prepare(
            "SELECT repo, number, state, coalesce(head_sha, '') FROM session_github_links
             WHERE session_id = ?1 AND kind = 'pull_request' AND state IN ('merged', 'open')",
        )?;
        let links: Vec<(String, u64, String, String)> = links_stmt
            .query_map([id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?;

        let own = format!("gannet/{}", session.0);
        let mut places = Vec::new();
        for (pos, raw_folder) in rows {
            let folder = PathBuf::from(raw_folder);
            let mut branches = Vec::new();
            if !held_elsewhere.contains(&own) {
                branches.push(own.clone());
            }
            let mut turn_stmt = self.db.prepare(
                "SELECT DISTINCT branch FROM turns
                 WHERE session_id = ?1 AND position = ?2 AND branch IS NOT NULL",
            )?;
            let from_turns: Vec<String> =
                turn_stmt.query_map(params![id, pos], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
            for b in from_turns {
                if !b.is_empty() && !held_elsewhere.contains(&b) && !branches.contains(&b) {
                    branches.push(b);
                }
            }
            places.push(RawMadePlace {
                folder,
                branches,
                links: links.clone(),
                held_elsewhere: held_elsewhere.clone(),
            });
        }
        Ok(places)
    }

    pub(crate) fn settled_to_tidy(&self) -> Result<Vec<SessionId>> {
        let mut of = self.db.prepare(
            "SELECT DISTINCT s.id FROM sessions s
             JOIN session_projects sp ON sp.session_id = s.id
             WHERE (s.settled != 0 OR s.archived != 0)
               AND s.state IN ('done', 'stopped')
               AND ((sp.origin IS NOT NULL AND sp.branch IS NOT NULL) OR sp.made != 0)
             ORDER BY s.id DESC",
        )?;
        let ids = of.query_map([], |r| Ok(SessionId(format!("w{}", r.get::<_, i64>(0)?))))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn sessions_for_head(&self, head_sha: &str) -> Result<Vec<SessionId>> {
        if head_sha.is_empty() {
            return Ok(Vec::new());
        }
        let mut of = self.db.prepare("SELECT DISTINCT session_id FROM turns WHERE head = ?1")?;
        let ids = of.query_map([head_sha], |r| Ok(SessionId(format!("w{}", r.get::<_, i64>(0)?))))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

    fn worktrees_where(&self, session: &SessionId, unless: &str) -> Result<Vec<Worktree>> {
        let mut of = self.db.prepare(&format!(
            "SELECT path, origin, branch, made FROM session_projects AS mine
             WHERE session_id = ?1 AND origin IS NOT NULL AND branch IS NOT NULL {unless} ORDER BY position"
        ))?;
        let found = of.query_map([row(session)?], |row| {
            Ok(Worktree {
                at: PathBuf::from(row.get::<_, String>(0)?),
                origin: PathBuf::from(row.get::<_, String>(1)?),
                branch: row.get(2)?,
                made: row.get(3)?,
            })
        })?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    /// A worktree removed: its turns are read in the folder it was made from. When its branch went
    /// too, its sessions work in that folder from then on, and are told again without the branch.
    pub(crate) fn cleared(&mut self, worktree: &Worktree, branch_gone: bool) -> Result<Vec<Event>> {
        let (at, origin) = (worktree.at.to_string_lossy(), worktree.origin.to_string_lossy());
        let tx = self.db.transaction()?;
        tx.execute("UPDATE turns SET path = ?2 WHERE path = ?1", params![at, origin])?;
        let mut told = Vec::new();
        if branch_gone {
            let mut of =
                tx.prepare("SELECT DISTINCT session_id FROM session_projects WHERE path = ?1 AND origin = ?2")?;
            let sessions = of.query_map(params![at, origin], |row| row.get::<_, i64>(0))?;
            let sessions = sessions.collect::<rusqlite::Result<Vec<_>>>()?;
            drop(of);
            tx.execute(
                "UPDATE session_projects SET path = origin, origin = NULL, branch = NULL WHERE path = ?1 AND origin = ?2",
                params![at, origin],
            )?;
            for id in sessions {
                told.push(changed(&tx, id)?);
            }
        }
        tx.commit()?;
        Ok(told)
    }

    pub(crate) fn devices(&self) -> Result<Vec<Device>> {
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

    pub(crate) fn trust(&mut self, device: &DeviceId, name: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO devices (id, name, added_ms) VALUES (?1, ?2, ?3) ON CONFLICT (id) DO UPDATE SET name = ?2",
            params![device.0, name, now_ms()],
        )?;
        Ok(())
    }

    pub(crate) fn name_device(&mut self, device: &DeviceId, name: Option<&str>) -> Result<bool> {
        Ok(self.db.execute("UPDATE devices SET given = ?2 WHERE id = ?1", params![device.0, name])? > 0)
    }

    pub(crate) fn untrust(&mut self, device: &DeviceId) -> Result<bool> {
        Ok(self.db.execute("DELETE FROM devices WHERE id = ?1", [&device.0])? > 0)
    }

    pub(crate) fn place(&mut self) -> Result<Seq> {
        let tx = self.db.transaction()?;
        let place = bump(&tx)?;
        tx.commit()?;
        Ok(place)
    }

    pub(crate) fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self.db.query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0)).optional()?)
    }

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

    pub(crate) fn turn(&self, session: &SessionId) -> Result<u64> {
        let turns: i64 =
            self.db.query_row("SELECT turns FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))?;
        Ok(turns as u64)
    }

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

    pub(crate) fn keep_before(&mut self, session: &SessionId, turn: u64, kept: &Kept) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO turns (session_id, turn, position, name, path, before) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![row(session)?, turn as i64, kept.position, kept.name, kept.path.to_string_lossy(), kept.before],
        )?;
        Ok(())
    }

    pub(crate) fn keep_after(&mut self, session: &SessionId, turn: u64, position: u32, left: &Left) -> Result<()> {
        self.db.execute(
            "UPDATE turns SET after = ?4, files = ?5, branch = ?6, head = ?7
             WHERE session_id = ?1 AND turn = ?2 AND position = ?3",
            params![row(session)?, turn as i64, position, left.after, left.files, left.branch, left.head],
        )?;
        Ok(())
    }

    pub(crate) fn landings(&self, session: &SessionId) -> Result<Vec<Landing>> {
        let mut of = self.db.prepare(
            "SELECT path, branch, head FROM turns AS t
             WHERE session_id = ?1 AND branch IS NOT NULL AND head IS NOT NULL
               AND turn = (SELECT max(turn) FROM turns WHERE session_id = t.session_id AND position = t.position
                           AND branch IS NOT NULL)
               AND EXISTS (SELECT 1 FROM turns WHERE session_id = t.session_id AND position = t.position AND files > 0)
             ORDER BY position",
        )?;
        let landed = of.query_map([row(session)?], |row| {
            Ok(Landing { path: PathBuf::from(row.get::<_, String>(0)?), branch: row.get(1)?, head: row.get(2)? })
        })?;
        Ok(landed.collect::<rusqlite::Result<_>>()?)
    }

    /// The done sessions not settled yet, but for one taken up again once it settled whose later
    /// turns left no work: what it had left landed already, so it stays done for the person.
    pub(crate) fn unsettled(&self) -> Result<Vec<SessionId>> {
        let mut of = self.db.prepare(
            "SELECT id FROM sessions AS s
             WHERE state IN ('done', 'stopped') AND settled = 0 AND archived = 0
               AND (settled_turns IS NULL
                    OR EXISTS (SELECT 1 FROM turns WHERE session_id = s.id AND turn > s.settled_turns AND files > 0))
             ORDER BY id",
        )?;
        let ids = of.query_map([], |row| Ok(SessionId(format!("w{}", row.get::<_, i64>(0)?))))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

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

    pub(crate) fn changes(&mut self, session: &SessionId, changes: &Changes) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let changes = serde_json::to_string(changes)?;
        if tx.execute("UPDATE sessions SET changes = ?2 WHERE id = ?1 AND changes IS NOT ?2", params![id, changes])?
            == 0
        {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn handed(&mut self, session: &SessionId, files: &[HandedFile]) -> Result<Option<Event>> {
        let id = row(session)?;
        let now = summed(files).map(|handed| serde_json::to_string(&handed)).transpose()?;
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE sessions SET handed = ?2 WHERE id = ?1 AND handed IS NOT ?2", params![id, now])? == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn attached(&self, session: &SessionId) -> Result<Vec<HandedFile>> {
        let kept: Option<String> =
            self.db.query_row("SELECT attached FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))?;
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default())
    }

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

    pub(crate) fn preferred(&self, session: &SessionId) -> Result<Vec<Chosen>> {
        let kept: Option<String> =
            self.db.query_row("SELECT chosen FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))?;
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default())
    }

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

    pub(crate) fn unset(&mut self, key: &str) -> Result<()> {
        self.db.execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    pub(crate) fn summary(&self, session: &SessionId) -> Result<Option<SessionSummary>> {
        Ok(self.db.query_row(&format!("{SUMMARY} WHERE id = ?1"), [row(session)?], summary).optional()?)
    }

    pub(crate) fn hops(&self, session: &SessionId) -> Result<u32> {
        let hops: Option<i64> = self
            .db
            .query_row("SELECT hops FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))
            .optional()?;
        Ok(hops.unwrap_or(0) as u32)
    }

    pub(crate) fn agent_choice(&self, session: &SessionId) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT agent_choice FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))
            .optional()?
            .flatten())
    }

    pub(crate) fn agent_session(&self, session: &SessionId) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT agent_session FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))
            .optional()?
            .flatten())
    }

    /// Each agent's own session that a session here goes on with, by its id there: with what it
    /// was brought in with, while its own app may still go on with it and Gannet has not.
    pub(crate) fn agent_sessions(&self) -> Result<HashMap<String, Option<Grown>>> {
        let mut of = self.db.prepare(
            "SELECT s.agent_session, s.id, b.said, b.touched_ms,
                    b.session_id IS NOT NULL AND s.turns = b.turns AND s.state IN ('done', 'stopped')
             FROM sessions AS s LEFT JOIN brought AS b ON b.session_id = s.id WHERE s.agent_session IS NOT NULL",
        )?;
        let known = of.query_map([], |row| {
            let theirs: bool = row.get(4)?;
            let grown = theirs.then(|| -> rusqlite::Result<Grown> {
                Ok(Grown {
                    session: SessionId(format!("w{}", row.get::<_, i64>(1)?)),
                    said: row.get::<_, i64>(2)? as usize,
                    touched_ms: row.get::<_, i64>(3)? as u64,
                })
            });
            Ok((row.get::<_, String>(0)?, grown.transpose()?))
        })?;
        Ok(known.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn bring_in(&mut self, brought: &Brought<'_>) -> Result<Event> {
        let tx = self.db.transaction()?;
        let turns = brought.turns;
        let agents = serde_json::to_string(&push_agent(Vec::new(), brought.agent))?;
        tx.execute(
            "INSERT INTO sessions (title, asked, state, says, updated_ms, items, agent_session, settled, settled_turns,
                                   turns, agent, agents, since_ms, agent_choice, created_ms)
             VALUES (?1, ?1, 'done', ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?3, ?10, ?11)",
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
            ],
        )?;
        let id = tx.last_insert_rowid();
        let (name, path) = brought.project;
        tx.execute(
            "INSERT INTO session_projects (session_id, position, name, path, made) VALUES (?1, 0, ?2, ?3, 0)",
            params![id, name, path],
        )?;
        put_said(&tx, id, 0, brought.said)?;
        tx.execute(
            "INSERT INTO brought (session_id, said, turns, touched_ms) VALUES (?1, ?2, ?3, ?4)",
            params![id, brought.said.len() as i64, turns, brought.touched_ms as i64],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Brings what a session's own app said in it since it was brought in (`turns` more turns,
    /// ending with what `says`), when Gannet has not taken it up since: it rests done, for the
    /// person to see.
    pub(crate) fn bring_more(
        &mut self,
        session: &SessionId,
        more: &[(u64, Item)],
        (turns, says): (i64, &str),
        touched_ms: u64,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let grew = tx
            .query_row(
                "UPDATE sessions SET items = items + ?2, turns = turns + ?3, settled = 0, settled_turns = turns + ?3,
                        archived = 0, updated_ms = ?4, since_ms = ?4, says = coalesce(nullif(?5, ''), says)
                 WHERE id = ?1 AND state IN ('done', 'stopped')
                   AND turns = (SELECT turns FROM brought WHERE session_id = ?1)
                 RETURNING items - ?2",
                params![id, more.len() as i64, turns, touched_ms as i64, says],
                seq,
            )
            .optional()?;
        let Some(from) = grew else { return Ok(None) };
        let put = put_said(&tx, id, from.0, more)?;
        tx.execute(
            "UPDATE brought SET said = said + ?2, turns = turns + ?3, touched_ms = ?4 WHERE session_id = ?1",
            params![id, more.len() as i64, turns, touched_ms as i64],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((put, event)))
    }

    pub(crate) fn keep_agent_session(&mut self, session: &SessionId, id: &str) -> Result<()> {
        self.db.execute("UPDATE sessions SET agent_session = ?2 WHERE id = ?1", params![row(session)?, id])?;
        Ok(())
    }

    /// What the person let the session's agent run without asking: the words each such command
    /// starts with.
    pub(crate) fn allowed(&self, session: &SessionId) -> Result<Vec<Vec<String>>> {
        let kept: Option<String> = self
            .db
            .query_row("SELECT allowed FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0))
            .optional()?
            .flatten();
        Ok(kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default())
    }

    pub(crate) fn keep_allowed(&mut self, session: &SessionId, allowed: &[Vec<String>]) -> Result<()> {
        let kept = serde_json::to_string(allowed)?;
        self.db.execute("UPDATE sessions SET allowed = ?2 WHERE id = ?1", params![row(session)?, kept])?;
        Ok(())
    }

    pub(crate) fn keep_forks(&mut self, session: &SessionId, forks: bool) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE sessions SET forks = ?2 WHERE id = ?1 AND forks IS NOT ?2", params![id, forks])? == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn conversation(&self, session: &SessionId) -> Result<Vec<Timed>> {
        Ok(as_it_stands(self.items_after(session, None)?))
    }

    /// What the person first asked to begin `session`, and the files attached to that first
    /// request (those kept on the session that did not come with a later `Said` item).
    pub(crate) fn opening(&self, session: &SessionId) -> Result<(String, Vec<HandedFile>)> {
        let asked: String =
            self.db.query_row("SELECT coalesce(asked, title) FROM sessions WHERE id = ?1", [row(session)?], |row| {
                row.get(0)
            })?;
        let mut files = self.attached(session)?;
        if !files.is_empty() {
            for timed in self.items_after(session, None)? {
                if let Item::Said { files: later, .. } = timed.item {
                    for file in later {
                        if let Some(i) = files.iter().rposition(|f| *f == file) {
                            files.remove(i);
                        }
                    }
                }
            }
        }
        Ok((asked, files))
    }

    pub(crate) fn point(&self, session: &SessionId, of: u64) -> Result<Option<Point>> {
        let said = self.conversation(session)?.into_iter().any(|timed| timed.seq.0 == of);
        let point = self.items_after(session, None)?.into_iter().rev().find_map(|timed| match timed.item {
            Item::Point { of: at, point } if at == of => Some(point),
            _ => None,
        });
        Ok(point.filter(|_| said))
    }

    pub(crate) fn mark_point(&mut self, session: &SessionId, of: u64, point: &Point) -> Result<Option<(Timed, Event)>> {
        let known = self.point(session, of)?;
        if known.is_some_and(|known| known.cursor == point.cursor) {
            return Ok(None);
        }
        let item = Item::Point { of, point: point.clone() };
        let tx = self.db.transaction()?;
        let added = add(&tx, row(session)?, &item)?;
        tx.commit()?;
        Ok(Some(added))
    }

    pub(crate) fn rewind(&mut self, session: &SessionId, to: u64) -> Result<(Timed, Event)> {
        let said = self
            .conversation(session)?
            .into_iter()
            .any(|timed| timed.seq.0 == to && matches!(timed.item, Item::Said { .. }));
        if !said {
            bail!("That message is no longer in the conversation.")
        }
        let tx = self.db.transaction()?;
        let added = add(&tx, row(session)?, &Item::Rewound { to })?;
        tx.commit()?;
        Ok(added)
    }

    pub(crate) fn has_inherited_pictures(&self, session: &SessionId) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM inherited_pictures WHERE session_id = ?1)",
            [row(session)?],
            |r| r.get(0),
        )?)
    }

    pub(crate) fn picture_owner(&self, session: &SessionId, at: &str, name: &str) -> Result<Option<SessionId>> {
        let Some(owner) = at.strip_prefix("shown-w").and_then(|s| s.parse::<i64>().ok()) else { return Ok(None) };
        let kept: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM inherited_pictures WHERE session_id = ?1 AND owner = ?2 AND name = ?3)",
            params![row(session)?, owner, name],
            |r| r.get(0),
        )?;
        Ok(kept.then(|| SessionId(format!("w{owner}"))))
    }

    pub(crate) fn fork(
        &mut self,
        from: &SessionId,
        before: Option<u64>,
        agent_session: &str,
        says: &str,
    ) -> Result<Event> {
        let history = self.items_after(from, None)?;
        // The initial prompt's attachments predate the first Said item.
        let mut attachments = self.attached(from)?;
        if before.is_some() {
            // Directory attachments have no timeline reference from which to establish their turn.
            attachments.retain(|file| file.place.is_empty());
        }
        for timed in &history {
            if let Item::Said { files, .. } = &timed.item {
                for file in files {
                    if let Some(i) = attachments.iter().rposition(|f| f == file) {
                        attachments.remove(i);
                    }
                }
            }
        }
        let mut kept: Vec<Timed> = as_it_stands(history)
            .into_iter()
            .filter(|timed| before.is_none_or(|before| timed.seq.0 < before))
            .collect();
        let mut pictures = Vec::new();
        for timed in &mut kept {
            if let Item::Said { files, delivery, .. } = &mut timed.item {
                *delivery = None;
                attachments.extend(files.iter().cloned());
            }
            let owner_of = |file: &HandedFile| self.picture_owner(from, &file.at, &file.name);
            for (owner, name) in attached::inherited(&mut timed.item, from, owner_of)? {
                pictures.push((row(&owner)?, name));
            }
        }
        let turns = kept
            .iter()
            .filter_map(|timed| match timed.item {
                Item::Message { turn, .. } => Some(turn),
                _ => None,
            })
            .max()
            .unwrap_or(1);
        let source = row(from)?;
        let tx = self.db.transaction()?;
        let now = now_ms();
        let made = tx.execute(
            "INSERT INTO sessions (title, asked, state, says, updated_ms, turns, agent, agents, since_ms, agent_choice, hops,
                 created_ms, agent_session, forks, items, attached)
             SELECT title, coalesce(asked, title), 'done', ?2, ?3, ?4, agent, agents, ?3, agent_choice, 0, ?3, ?5, forks, ?6, ?7
             FROM sessions WHERE id = ?1",
            params![
                source,
                says,
                now,
                turns as i64,
                agent_session,
                kept.len() as i64,
                serde_json::to_string(&attachments)?
            ],
        )?;
        if made == 0 {
            bail!("That session is no longer on this host.")
        }
        let id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO session_projects (session_id, position, name, path, origin, branch, made)
             SELECT ?2, position, name, path, origin, branch, made FROM session_projects WHERE session_id = ?1",
            params![source, id],
        )?;
        for (owner, name) in pictures {
            tx.execute(
                "INSERT OR IGNORE INTO inherited_pictures (session_id, owner, name) VALUES (?1, ?2, ?3)",
                params![id, owner, name],
            )?;
        }
        for (place, timed) in kept.iter().enumerate() {
            tx.execute(
                "INSERT INTO items (session_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)",
                params![id, place as i64 + 1, serde_json::to_string(&timed.item)?, timed.at as i64],
            )?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    pub(crate) fn append(
        &mut self,
        session: &SessionId,
        item: &Item,
        says: Option<&str>,
    ) -> Result<Option<(Timed, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let place = tx
            .query_row(
                "UPDATE sessions SET items = items + 1, updated_ms = ?3,
                 says = CASE state WHEN 'waiting' THEN says ELSE coalesce(?2, says) END
                 WHERE id = ?1 AND state IN ('running', 'waiting') RETURNING items",
                params![id, says, now_ms()],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        let timed = put(&tx, id, place, item)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    /// Appends a timeline item to `session` regardless of its current state (used for sidecar
    /// `Item::Role` cards recorded while the parent session stays resting).
    pub(crate) fn append_any(&mut self, session: &SessionId, item: &Item) -> Result<Option<(Timed, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let place = tx
            .query_row(
                "UPDATE sessions SET items = items + 1, updated_ms = ?2 WHERE id = ?1 RETURNING items",
                params![id, now_ms()],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        let timed = put(&tx, id, place, item)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    pub(crate) fn steer(
        &mut self,
        session: &SessionId,
        before: Option<&Item>,
        said: &Item,
        hops: u32,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let added = 1 + i64::from(before.is_some());
        let place = tx
            .query_row(
                "UPDATE sessions SET items = items + ?4, updated_ms = ?2, hops = ?3
                 WHERE id = ?1 AND state IN ('running', 'waiting') RETURNING items",
                params![id, now_ms(), hops, added],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        let mut recorded = Vec::with_capacity(added as usize);
        if let Some(before) = before {
            recorded.push(put(&tx, id, Seq(place.0 - 1), before)?);
        }
        recorded.push(put(&tx, id, place, said)?);
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((recorded, event)))
    }

    /// Shows the person what a session asks, and it waits for the answer. A session that had
    /// finished waits too: what it said is given back, to say again once it is answered. None for
    /// a session that was stopped.
    pub(crate) fn ask(
        &mut self,
        session: &SessionId,
        request: &Request,
        says: &str,
    ) -> Result<Option<(Event, Option<String>)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let before: Option<(String, String)> = tx
            .query_row("SELECT state, says FROM sessions WHERE id = ?1 AND state IN ('running', 'done')", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let Some((state, said)) = before else { return Ok(None) };
        tx.execute(
            "UPDATE sessions SET state = 'waiting', request = ?2, says = ?3, updated_ms = ?4, settled = 0, archived = 0
             WHERE id = ?1",
            params![id, serde_json::to_string(request)?, says, now_ms()],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((event, (state == "done").then_some(said))))
    }

    /// Takes the person's answer to what the session shows, as `said` reads, and keeps it as a step
    /// of the session, after the plan it answers, if it asked to have one approved, so that the plan
    /// stays in the conversation. Then the session does what `then` says.
    pub(crate) fn answer(
        &mut self,
        session: &SessionId,
        request: &str,
        said: &str,
        then: Then<'_>,
    ) -> Result<Option<(Vec<Timed>, Event)>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let asked: Option<String> = tx
            .query_row("SELECT request FROM sessions WHERE id = ?1 AND state = 'waiting'", [id], |row| row.get(0))
            .optional()?
            .flatten();
        let asked =
            asked.and_then(|asked| serde_json::from_str::<Request>(&asked).ok()).filter(|asked| asked.id == request);
        let Some(answered) = asked else { return Ok(None) };
        let (state, asked, says) = match then {
            Then::Asks(next, says) => ("waiting", Some(serde_json::to_string(next)?), says.to_owned()),
            Then::GoesOn => ("running", None, format!("{said}. Going on")),
            Then::Rests(says) => ("done", None, says.to_owned()),
        };
        let kept: Vec<Item> = answered.plan.map(|text| Item::Proposal { text }).into_iter().collect();
        let items: Vec<Item> = kept.into_iter().chain([Item::Step { text: said.to_owned(), moment: true }]).collect();
        let last = tx.query_row(
            "UPDATE sessions SET state = ?2, request = ?3, says = ?4, updated_ms = ?5, items = items + ?6
             WHERE id = ?1 RETURNING items",
            params![id, state, asked, says, now_ms(), items.len() as i64],
            seq,
        )?;
        let first = last.0 + 1 - items.len() as u64;
        let timed = (first..).zip(&items).map(|(place, item)| put(&tx, id, Seq(place), item)).collect::<Result<_>>()?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    /// Keeps what follows a push: an offer only while no turn runs (one made meanwhile was passed
    /// over, as if the person said no), the checks it followed at any time.
    pub(crate) fn keep_ci(&mut self, session: &SessionId, ci: &Ci, folder: &Path) -> Result<Option<Event>> {
        let id = row(session)?;
        let offer = matches!(ci.state, CiState::Offered | CiState::PrOffered);
        let tx = self.db.transaction()?;
        let kept = tx.execute(
            "UPDATE sessions SET ci = ?2, ci_folder = ?3, ci_told = 0 WHERE id = ?1 AND NOT (?4 AND state = 'running')",
            params![id, serde_json::to_string(ci)?, folder.to_string_lossy(), offer],
        )?;
        if kept == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// What follows a push and is not followed yet, with its folder: an offer waiting for the
    /// person, or the pull request its agent was asked to open.
    pub(crate) fn ci_pending(&self, session: &SessionId) -> Result<Option<(Ci, PathBuf)>> {
        let kept: Option<(Option<String>, Option<String>)> = self
            .db
            .query_row("SELECT ci, ci_folder FROM sessions WHERE id = ?1", [row(session)?], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?;
        let Some((ci, folder)) = kept else { return Ok(None) };
        let pending =
            ci_from(ci).filter(|ci| matches!(ci.state, CiState::Offered | CiState::PrOffered | CiState::PrOpening));
        Ok(pending.zip(folder.map(PathBuf::from)))
    }

    pub(crate) fn ci(&self, session: &SessionId) -> Result<Option<Ci>> {
        let kept = self.db.query_row("SELECT ci FROM sessions WHERE id = ?1", [row(session)?], |row| row.get(0));
        Ok(ci_from(kept.optional()?.flatten()))
    }

    pub(crate) fn ci_heard(
        &mut self,
        session: &SessionId,
        commit: &str,
        ci: Option<&Ci>,
        failed: Option<Failed<'_>>,
    ) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let now = ci_from(tx.query_row("SELECT ci FROM sessions WHERE id = ?1", [id], |row| row.get(0))?);
        let over = |now: &Ci| now.commit != commit || now.state == CiState::Merged;
        if now.as_ref().is_none_or(over) || now.as_ref() == ci {
            return Ok(None);
        }
        let kept = ci.map(serde_json::to_string).transpose()?;
        tx.execute("UPDATE sessions SET ci = ?2 WHERE id = ?1", params![id, kept])?;
        if let Some(Failed { says, next }) = failed {
            tx.execute(
                "UPDATE sessions SET settled = 0, updated_ms = ?2,
                     says = CASE WHEN state IN ('done', 'stopped') THEN ?3 ELSE says END,
                     next = CASE WHEN state = 'done' THEN ?4 ELSE next END
                 WHERE id = ?1",
                params![id, now_ms(), says, next],
            )?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Clears stale CI state (from an earlier commit or a `PrOpening` placeholder) before
    /// quietly watching a new commit on a pull request.
    pub(crate) fn clear_stale_ci(&mut self, session: &SessionId, commit: &str) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let now = ci_from(tx.query_row("SELECT ci FROM sessions WHERE id = ?1", [id], |row| row.get(0))?);
        let stale = |now: &Ci| now.state != CiState::Merged && (now.commit != commit || now.state == CiState::PrOpening);
        if !now.as_ref().is_some_and(stale) {
            return Ok(None);
        }
        tx.execute("UPDATE sessions SET ci = NULL WHERE id = ?1", [id])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Records the first observed CI run for a quietly followed pull request commit, along with any
    /// immediate failure notice. Never overwrites an already-merged pull request.
    pub(crate) fn ci_appeared(
        &mut self,
        session: &SessionId,
        ci: &Ci,
        folder: &Path,
        failed: Option<Failed<'_>>,
    ) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let now = ci_from(tx.query_row("SELECT ci FROM sessions WHERE id = ?1", [id], |row| row.get(0))?);
        if now.as_ref().is_some_and(|now| now.state == CiState::Merged) || now.as_ref() == Some(ci) {
            return Ok(None);
        }
        tx.execute(
            "UPDATE sessions SET ci = ?2, ci_folder = ?3, ci_told = 0 WHERE id = ?1",
            params![id, serde_json::to_string(ci)?, folder.to_string_lossy()],
        )?;
        if let Some(Failed { says, next }) = failed {
            tx.execute(
                "UPDATE sessions SET settled = 0, updated_ms = ?2,
                     says = CASE WHEN state IN ('done', 'stopped') THEN ?3 ELSE says END,
                     next = CASE WHEN state = 'done' THEN ?4 ELSE next END
                 WHERE id = ?1",
                params![id, now_ms(), says, next],
            )?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// The session's work landed: the checks of its pull request, merged, are over.
    pub(crate) fn ci_landed(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let followed =
            |ci: &Ci| ci.pr.is_some() && matches!(ci.state, CiState::Running | CiState::Passed | CiState::Failed);
        let Some(ci) = self.ci(session)?.filter(followed) else { return Ok(None) };
        let merged = Ci { state: CiState::Merged, failed: Vec::new(), ..ci.clone() };
        self.ci_heard(session, &ci.commit, Some(&merged), None)
    }

    pub(crate) fn ci_to_tell(&mut self, session: &SessionId) -> Result<Option<Ci>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let (kept, told): (Option<String>, bool) =
            tx.query_row("SELECT ci, ci_told FROM sessions WHERE id = ?1", [id], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let failed = ci_from(kept).filter(|ci| ci.state == CiState::Failed && !told);
        if failed.is_some() {
            tx.execute("UPDATE sessions SET ci_told = 1 WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(failed)
    }

    pub(crate) fn watching_ci(&self) -> Result<Vec<(SessionId, Ci, PathBuf)>> {
        let mut of =
            self.db.prepare("SELECT id, ci, ci_folder FROM sessions WHERE ci IS NOT NULL AND ci_folder IS NOT NULL")?;
        let watched = of.query_map([], |row| {
            Ok((
                SessionId(format!("w{}", row.get::<_, i64>(0)?)),
                ci_from(row.get(1)?),
                PathBuf::from(row.get::<_, String>(2)?),
            ))
        })?;
        let running = |(session, ci, folder): (SessionId, Option<Ci>, PathBuf)| {
            Some((session, ci.filter(|ci| ci.state == CiState::Running)?, folder))
        };
        Ok(watched.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter_map(running).collect())
    }

    pub(crate) fn session_changed(&mut self, session: &SessionId) -> Result<Event> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    pub(crate) fn name(&mut self, session: &SessionId, name: &str) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let now = tx.execute("UPDATE sessions SET title = ?2 WHERE id = ?1 AND title IS NOT ?2", params![id, name])?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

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
        // Brought back, it is done again (not settled), where the person finds it.
        // Archiving also unpins it so it leaves the Pinned group.
        let now = tx.execute(
            "UPDATE sessions
             SET archived = ?2,
                 settled = CASE WHEN ?2 THEN settled ELSE 0 END,
                 pinned = CASE WHEN ?2 THEN 0 ELSE pinned END
             WHERE id = ?1 AND archived != ?2",
            params![id, archived],
        )?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn pin(&mut self, session: &SessionId, pinned: bool) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let (archived, role_meta): (bool, Option<String>) = tx
            .query_row("SELECT archived, role_meta FROM sessions WHERE id = ?1", [id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .optional()?
            .with_context(|| format!("no session {}", session.0))?;
        if pinned && archived {
            bail!("An archived session cannot be pinned. Bring it back first.");
        }
        if pinned && role_meta.is_some() {
            bail!("A role sidecar session cannot be pinned.");
        }
        let now = tx.execute("UPDATE sessions SET pinned = ?2 WHERE id = ?1 AND pinned != ?2", params![id, pinned])?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn settled(&mut self, session: &SessionId) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let now = tx.execute(
            "UPDATE sessions SET settled = 1, settled_turns = turns WHERE id = ?1 AND settled = 0 AND state IN ('done', 'stopped')",
            [id],
        )?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn add_child(&mut self, parent: &SessionId, host: &HostId, child: &SessionId) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO session_children (parent_session_id, child_host, child_session) VALUES (?1, ?2, ?3)",
            params![row(parent)?, host.0, child.0],
        )?;
        Ok(())
    }

    pub(crate) fn children(&self, parent: &SessionId) -> Result<Vec<(HostId, SessionId)>> {
        let mut of = self.db.prepare(
            "SELECT child_host, child_session FROM session_children WHERE parent_session_id = ?1 ORDER BY child_host, child_session",
        )?;
        let found = of.query_map([row(parent)?], |r| Ok((HostId(r.get(0)?), SessionId(r.get(1)?))))?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn has_human_said(&self, session: &SessionId) -> Result<bool> {
        let found: i64 = self.db.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM items
                WHERE session_id = ?1
                  AND json_extract(body, '$.item') = 'said'
                  AND json_extract(body, '$.from') IS NULL
            )",
            [row(session)?],
            |r| r.get(0),
        )?;
        Ok(found != 0)
    }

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

    pub(crate) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<Timed>> {
        let mut after =
            self.db.prepare("SELECT seq, at_ms, body FROM items WHERE session_id = ?1 AND seq > ?2 ORDER BY seq")?;
        let rows = after.query_map(params![row(session)?, cursor.map_or(0, |seq| seq.0 as i64)], |row| {
            Ok((seq(row)?, row.get::<_, i64>(1)?, row.get::<_, String>(2)?))
        })?;
        let mut items = Vec::new();
        for found in rows {
            let (seq, at, body) = found?;
            items.push(Timed { seq, at: at as u64, item: serde_json::from_str(&body).unwrap_or(Item::Unknown) });
        }
        Ok(items)
    }

    pub(crate) fn woke(&mut self, session: &SessionId, says: &str) -> Result<Option<Event>> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let now = tx.execute(
            "UPDATE sessions SET state = 'running', settled = 0, next = NULL, says = ?2, updated_ms = ?3, since_ms = ?3
             WHERE id = ?1 AND state = 'done'",
            params![id, says, now_ms()],
        )?;
        if now == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    pub(crate) fn keep_tasks(&mut self, session: &SessionId, tasks: &[Task]) -> Result<Option<Event>> {
        let id = row(session)?;
        let kept = (!tasks.is_empty()).then(|| serde_json::to_string(tasks)).transpose()?;
        let tx = self.db.transaction()?;
        if tx.execute("UPDATE sessions SET tasks = ?2 WHERE id = ?1 AND tasks IS NOT ?2", params![id, kept])? == 0 {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Gives `what` to the session if no other session holds it. Only a session that is working
    /// holds anything, and only until its turn ends.
    pub(crate) fn claim(&mut self, session: &SessionId, what: &str, why: &str) -> Result<Claimed> {
        let id = row(session)?;
        let name = claim_name(what);
        let tx = self.db.transaction()?;
        let held = tx.query_row(&format!("{HOLDING} WHERE claims.name = ?1"), [&name], holding).optional()?;
        match held {
            Some(held) if held.session == *session => return Ok(Claimed::Kept),
            Some(held) => return Ok(Claimed::By(held)),
            None => {}
        }
        let working = tx
            .query_row("SELECT state IN ('running', 'waiting') FROM sessions WHERE id = ?1", [id], |row| row.get(0))
            .optional()?
            .unwrap_or(false);
        if !working {
            bail!("Only a session that is working holds a claim, and this one is not.")
        }
        tx.execute(
            "INSERT INTO claims (name, session_id, what, why, since_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![name, id, what.split_whitespace().collect::<Vec<_>>().join(" "), why.trim(), now_ms()],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Claimed::Taken(event))
    }

    /// Lets go of the claim named, or else of all the session holds: gives the words each was
    /// claimed in, and the session's summary when it changed.
    pub(crate) fn release(&mut self, session: &SessionId, what: Option<&str>) -> Result<(Vec<String>, Option<Event>)> {
        let id = row(session)?;
        let tx = self.db.transaction()?;
        let gone = tx
            .prepare("DELETE FROM claims WHERE session_id = ?1 AND (?2 IS NULL OR name = ?2) RETURNING what")?
            .query_map(params![id, what.map(claim_name)], |row| row.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        if gone.is_empty() {
            return Ok((gone, None));
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok((gone, Some(event)))
    }

    /// Every claim held on this computer, the oldest first.
    pub(crate) fn claims(&self) -> Result<Vec<Holding>> {
        let mut all = self.db.prepare(&format!("{HOLDING} ORDER BY claims.since_ms, claims.name"))?;
        Ok(all.query_map([], holding)?.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub(crate) fn interrupt(&mut self, says: &str) -> Result<()> {
        let tx = self.db.transaction()?;
        let changed = tx.execute(
            "UPDATE sessions SET state = 'stopped', says = ?1, updated_ms = ?2, request = NULL
             WHERE state IN ('running', 'waiting')",
            params![says, now_ms()],
        )?;
        let forgotten = tx.execute("UPDATE sessions SET tasks = NULL WHERE tasks IS NOT NULL", [])?;
        if changed + forgotten > 0 {
            bump(&tx)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn upsert_canvas(
        &mut self,
        scope: &gannet_proto::CanvasScope,
        producer: &str,
        id: &str,
        title: &str,
        html: &str,
        state: &serde_json::Value,
        focus: gannet_proto::CanvasFocus,
    ) -> Result<(gannet_proto::Canvas, bool)> {
        let scope_key = canvas_scope_key(scope);
        let state_text = serde_json::to_string(state)?;
        let focus_text = canvas_focus_str(focus);
        let now = now_ms();
        let existing_rev: Option<i64> = self
            .db
            .query_row(
                "SELECT rev FROM canvases WHERE scope = ?1 AND producer = ?2 AND id = ?3",
                params![scope_key, producer, id],
                |row| row.get(0),
            )
            .optional()?;
        let (rev, created) = match existing_rev {
            Some(prev) => ((prev.max(0) as u64) + 1, false),
            None => (1, true),
        };
        self.db.execute(
            "INSERT INTO canvases (scope, producer, id, title, rev, html, state, focus, updated_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(scope, producer, id) DO UPDATE SET
                 title = excluded.title,
                 rev = excluded.rev,
                 html = excluded.html,
                 state = excluded.state,
                 focus = excluded.focus,
                 updated_ms = excluded.updated_ms",
            params![scope_key, producer, id, title, rev as i64, html, state_text, focus_text, now],
        )?;
        let canvas = gannet_proto::Canvas {
            id: id.to_owned(),
            producer: producer.to_owned(),
            scope: scope.clone(),
            title: title.to_owned(),
            rev,
            html: html.to_owned(),
            state: state.clone(),
            updated_at: now as u64,
            focus,
        };
        Ok((canvas, created))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn update_canvas(
        &mut self,
        scope: &gannet_proto::CanvasScope,
        producer: &str,
        id: &str,
        title: Option<&str>,
        html: Option<&str>,
        patches: &[gannet_proto::CanvasPatch],
        state: Option<serde_json::Value>,
    ) -> Result<gannet_proto::Canvas> {
        let mut current = self
            .canvas(scope, producer, id)?
            .ok_or_else(|| anyhow::anyhow!("No canvas `{id}` exists in this scope."))?;
        if let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) {
            current.title = title.to_owned();
        }
        if let Some(html) = html {
            current.html = html.to_owned();
        }
        for patch in patches {
            if patch.find.is_empty() {
                bail!("A canvas patch's `find` string cannot be empty.");
            }
            if !current.html.contains(&patch.find) {
                bail!("Could not find patch target in canvas `{id}` HTML.");
            }
            current.html = current.html.replacen(&patch.find, &patch.replace, 1);
        }
        if let Some(patch_state) = state {
            gannet_proto::merge_json_state(&mut current.state, patch_state);
        }
        if current.html.len() > gannet_proto::MAX_CANVAS_HTML {
            bail!("Canvas HTML is too large: keep it under {} KB.", gannet_proto::MAX_CANVAS_HTML / 1024);
        }
        let state_text = serde_json::to_string(&current.state)?;
        if state_text.len() > gannet_proto::MAX_CANVAS_STATE {
            bail!("Canvas state is too large: keep it under {} KB.", gannet_proto::MAX_CANVAS_STATE / 1024);
        }
        current.rev += 1;
        let now = now_ms();
        current.updated_at = now as u64;
        let scope_key = canvas_scope_key(scope);
        self.db.execute(
            "UPDATE canvases SET title = ?1, rev = ?2, html = ?3, state = ?4, updated_ms = ?5
             WHERE scope = ?6 AND producer = ?7 AND id = ?8",
            params![current.title, current.rev as i64, current.html, state_text, now, scope_key, producer, id],
        )?;
        Ok(current)
    }

    pub(crate) fn canvas(
        &self,
        scope: &gannet_proto::CanvasScope,
        producer: &str,
        id: &str,
    ) -> Result<Option<gannet_proto::Canvas>> {
        let scope_key = canvas_scope_key(scope);
        self.db
            .query_row(
                "SELECT scope, producer, id, title, rev, html, state, focus, updated_ms
                 FROM canvases WHERE scope = ?1 AND producer = ?2 AND id = ?3",
                params![scope_key, producer, id],
                canvas_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub(crate) fn canvases(&self, session: Option<&SessionId>) -> Result<Vec<gannet_proto::Canvas>> {
        let mut all = match session {
            Some(session) => {
                let session_key = canvas_scope_key(&gannet_proto::CanvasScope::session(session.clone()));
                let mut stmt = self.db.prepare(
                    "SELECT scope, producer, id, title, rev, html, state, focus, updated_ms
                     FROM canvases WHERE scope = ?1 OR scope = 'host'
                     ORDER BY updated_ms ASC, id ASC",
                )?;
                let rows = stmt.query_map([session_key], canvas_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            }
            None => {
                let mut stmt = self.db.prepare(
                    "SELECT scope, producer, id, title, rev, html, state, focus, updated_ms
                     FROM canvases WHERE scope = 'host'
                     ORDER BY updated_ms ASC, id ASC",
                )?;
                let rows = stmt.query_map([], canvas_row)?.collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            }
        };
        all.retain(|c| !c.id.is_empty());
        Ok(all)
    }

    pub(crate) fn record_canvas_event(
        &mut self,
        scope: &gannet_proto::CanvasScope,
        producer: &str,
        id: &str,
        action: &str,
        payload: &serde_json::Value,
    ) -> Result<gannet_proto::CanvasEvent> {
        let scope_key = canvas_scope_key(scope);
        let payload_text = serde_json::to_string(payload)?;
        let now = now_ms();
        self.db.execute(
            "INSERT INTO canvas_events (scope, producer, canvas_id, action, payload, at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![scope_key, producer, id, action, payload_text, now],
        )?;
        let seq = self.db.last_insert_rowid().max(0) as u64;
        Ok(gannet_proto::CanvasEvent { seq, action: action.to_owned(), payload: payload.clone(), at: now as u64 })
    }

    pub(crate) fn canvas_events(
        &self,
        scope: &gannet_proto::CanvasScope,
        producer: &str,
        id: &str,
        limit: usize,
    ) -> Result<Vec<gannet_proto::CanvasEvent>> {
        let scope_key = canvas_scope_key(scope);
        let mut stmt = self.db.prepare(
            "SELECT seq, action, payload, at_ms FROM (
                 SELECT seq, action, payload, at_ms FROM canvas_events
                 WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3
                 ORDER BY seq DESC LIMIT ?4
             ) ORDER BY seq ASC",
        )?;
        let rows = stmt
            .query_map(params![scope_key, producer, id, limit as i64], |row| {
                let seq: i64 = row.get(0)?;
                let action: String = row.get(1)?;
                let payload_text: String = row.get(2)?;
                let at_ms: i64 = row.get(3)?;
                let payload = serde_json::from_str(&payload_text).unwrap_or(serde_json::Value::Null);
                Ok(gannet_proto::CanvasEvent { seq: seq.max(0) as u64, action, payload, at: at_ms.max(0) as u64 })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub(crate) fn delete_canvas(
        &mut self,
        scope: &gannet_proto::CanvasScope,
        producer: &str,
        id: &str,
    ) -> Result<bool> {
        let scope_key = canvas_scope_key(scope);
        let tx = self.db.transaction()?;
        tx.execute(
            "DELETE FROM canvas_events WHERE scope = ?1 AND producer = ?2 AND canvas_id = ?3",
            params![scope_key, producer, id],
        )?;
        let removed = tx.execute(
            "DELETE FROM canvases WHERE scope = ?1 AND producer = ?2 AND id = ?3",
            params![scope_key, producer, id],
        )?;
        tx.commit()?;
        Ok(removed > 0)
    }
}

fn canvas_scope_key(scope: &gannet_proto::CanvasScope) -> String {
    match scope {
        gannet_proto::CanvasScope::Session { session } => format!("session:{}", session.0),
        gannet_proto::CanvasScope::Host => "host".to_owned(),
    }
}

fn parse_canvas_scope(raw: &str) -> gannet_proto::CanvasScope {
    match raw.strip_prefix("session:") {
        Some(session) if !session.is_empty() => gannet_proto::CanvasScope::session(SessionId(session.to_owned())),
        _ => gannet_proto::CanvasScope::Host,
    }
}

fn canvas_focus_str(focus: gannet_proto::CanvasFocus) -> &'static str {
    match focus {
        gannet_proto::CanvasFocus::Auto => "auto",
        gannet_proto::CanvasFocus::Passive => "passive",
    }
}

fn parse_canvas_focus(raw: &str) -> gannet_proto::CanvasFocus {
    match raw {
        "passive" => gannet_proto::CanvasFocus::Passive,
        _ => gannet_proto::CanvasFocus::Auto,
    }
}

fn canvas_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<gannet_proto::Canvas> {
    let scope_raw: String = row.get(0)?;
    let producer: String = row.get(1)?;
    let id: String = row.get(2)?;
    let title: String = row.get(3)?;
    let rev: i64 = row.get(4)?;
    let html: String = row.get(5)?;
    let state_raw: String = row.get(6)?;
    let focus_raw: String = row.get(7)?;
    let updated_ms: i64 = row.get(8)?;
    let state = serde_json::from_str(&state_raw).unwrap_or_else(|_| serde_json::json!({}));
    Ok(gannet_proto::Canvas {
        id,
        producer,
        scope: parse_canvas_scope(&scope_raw),
        title,
        rev: rev.max(1) as u64,
        html,
        state,
        updated_at: updated_ms.max(0) as u64,
        focus: parse_canvas_focus(&focus_raw),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> (u64, Item) {
        (1, Item::Said { delivery: None, text: text.into(), about: Vec::new(), from: None, files: Vec::new() })
    }

    fn reply(text: &str) -> (u64, Item) {
        (2, Item::Message { text: text.into(), turn: 1 })
    }

    #[test]
    fn a_session_brought_in_gets_what_its_app_says_later_until_gannet_takes_it_up() {
        let folder = std::env::temp_dir().join(format!("gannet-store-brought-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let mut store = Store::open(&folder.join("state.sqlite")).unwrap();
        let first = [said("Why does it flake?"), reply("A race.")];
        store
            .bring_in(&Brought {
                title: "Flaky test",
                agent: "Claude Code",
                choice: "claude-agent-acp",
                agent_session: "abc",
                project: ("api", "/code/api"),
                said: &first,
                turns: 1,
                says: "A race.",
                begun_ms: 10,
                touched_ms: 20,
                settled: true,
            })
            .unwrap();
        let session = SessionId("w1".into());
        let summary = store.summary(&session).unwrap().unwrap();
        assert!(summary.settled && summary.state == SessionState::Done);
        assert_eq!(summary.says, "A race.");
        let grown = store.agent_sessions().unwrap()["abc"].clone().expect("its app may go on with it");
        assert_eq!((grown.said, grown.touched_ms), (2, 20));
        let more = [said("Fix it"), reply("Fixed.")];
        let (put, _) =
            store.bring_more(&session, &more, (1, "Fixed."), 30).unwrap().expect("Gannet has not taken it up");
        assert_eq!(put.iter().map(|timed| timed.seq.0).collect::<Vec<_>>(), [3, 4]);
        let summary = store.summary(&session).unwrap().unwrap();
        assert!(!summary.settled && summary.state == SessionState::Done, "news rests done");
        assert_eq!(store.items_after(&session, None).unwrap().len(), 4);
        assert!(store.unsettled().unwrap().is_empty(), "it waits for the person, not for work to land");
        let taken = store.again(
            &session,
            said("Go on").1,
            "",
            Taken { agent: "Claude Code", choice: "claude-agent-acp", hops: 0 },
            None,
        );
        assert!(taken.unwrap().is_some());
        assert_eq!(store.agent_sessions().unwrap()["abc"], None, "once Gannet takes it up, it is Gannet's");
    }

    #[test]
    fn a_store_from_before_sessions_starts_its_list_afresh_and_keeps_its_devices_and_settings() {
        let folder = std::env::temp_dir().join(format!("gannet-store-before-{}", std::process::id()));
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
            store.start("Now", "Starting", &[], Taken { agent: "Codex", choice: "codex-acp", hops: 0 }, None).unwrap()
        else {
            panic!("a session that starts says so")
        };
        let step = Item::Step { text: "Reading what you asked".to_owned(), moment: false };
        assert!(store.append(&session.id, &step, Some("Reading")).unwrap().is_some());
        let steps: Vec<Item> =
            store.items_after(&session.id, None).unwrap().into_iter().map(|timed| timed.item).collect();
        assert_eq!(steps, vec![step]);
        assert!(store.trusts(&DeviceId("phone".to_owned())).unwrap());
        assert_eq!(store.setting("agent").unwrap().as_deref(), Some("codex"));
        drop(store);
        let store = Store::open(&path).unwrap();
        assert_eq!(store.items_after(&session.id, None).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&folder);
    }

    fn fresh(name: &str) -> (PathBuf, Store) {
        let folder = std::env::temp_dir().join(format!("gannet-store-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let store = Store::open(&folder.join("state.sqlite")).unwrap();
        (folder, store)
    }

    fn begun(store: &mut Store, title: &str) -> SessionSummary {
        let taken = Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 };
        let Event::Session { session, .. } = store.start(title, "Starting", &[], taken, None).unwrap() else {
            panic!("a session that starts says so")
        };
        *session
    }

    #[test]
    fn older_forks_recover_only_unambiguous_picture_owners() {
        let (folder, store) = fresh("fork-pictures");
        let picture = Item::Picture {
            file: HandedFile { name: "viewed.png".into(), bytes: 68, at: "shown".into(), place: String::new() },
        };
        let body = serde_json::to_string(&picture).unwrap();
        store.db.execute("DELETE FROM meta WHERE key = 'fork_picture_owners'", []).unwrap();
        for (id, created, at) in [(1, 1, 3), (2, 4, 3), (3, 1, 8), (4, 2, 8), (5, 9, 8)] {
            store
                .db
                .execute(
                    "INSERT INTO sessions (id,title,state,says,updated_ms,created_ms,items)
                              VALUES (?1, 'Session','done','Done',10,?2,1)",
                    params![id, created],
                )
                .unwrap();
            store
                .db
                .execute("INSERT INTO items (session_id,seq,at_ms,body) VALUES (?1,1,?2,?3)", params![id, at, body])
                .unwrap();
        }
        drop(store);
        let store = Store::open(&folder.join("state.sqlite")).unwrap();
        let fork = SessionId("w2".into());
        assert_eq!(store.picture_owner(&fork, "shown-w1", "viewed.png").unwrap(), Some(SessionId("w1".into())));
        assert!(
            matches!(&store.items_after(&fork, None).unwrap()[0].item, Item::Picture { file } if file.at == "shown-w1")
        );
        assert!(!store.has_inherited_pictures(&SessionId("w5".into())).unwrap());
    }

    #[test]
    fn a_claim_belongs_to_one_session_whatever_its_case_and_spacing_until_its_turn_ends() {
        let (folder, mut store) = fresh("claims");
        let (first, second) = (begun(&mut store, "Run the UI tests"), begun(&mut store, "Take screenshots"));
        let Claimed::Taken(Event::Session { session, .. }) =
            store.claim(&first.id, "iOS  Simulator", "UI tests").unwrap()
        else {
            panic!("what nobody holds is taken")
        };
        assert_eq!(session.claims[0].what, "iOS Simulator");
        assert!(matches!(store.claim(&first.id, "ios simulator", "again").unwrap(), Claimed::Kept));
        let Claimed::By(held) = store.claim(&second.id, " IOS simulator ", "screenshots").unwrap() else {
            panic!("what another session holds is not taken")
        };
        assert_eq!(
            (held.session, held.title.as_str(), held.claim.why.as_str()),
            (first.id.clone(), "Run the UI tests", "UI tests")
        );
        store.settle(&first.id, SessionState::Done, "Done").unwrap();
        assert!(store.claims().unwrap().is_empty(), "a claim ends with its turn");
        assert!(matches!(store.claim(&second.id, "iOS simulator", "screenshots").unwrap(), Claimed::Taken(_)));
        store.settle(&second.id, SessionState::Done, "Done").unwrap();
        assert!(store.claim(&second.id, "iOS simulator", "later").is_err(), "a session holds nothing between turns");
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn what_was_claimed_is_let_go_when_the_host_starts_again() {
        let (folder, mut store) = fresh("claims-restart");
        let working = begun(&mut store, "Push main");
        assert!(matches!(store.claim(&working.id, "pushing main", "release").unwrap(), Claimed::Taken(_)));
        store.interrupt("Interrupted").unwrap();
        assert!(store.claims().unwrap().is_empty());
        assert!(store.summary(&working.id).unwrap().unwrap().claims.is_empty());
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_session_named_later_still_says_what_the_person_first_asked() {
        let (folder, mut store) = fresh("asked");
        let session = begun(&mut store, "Make the floating terminal feel like part of the page");
        assert_eq!(session.asked, None, "the title is still what they asked");
        let Some(Event::Session { session, .. }) = store.name(&session.id, "Floating terminal UX").unwrap() else {
            panic!("a session named anew says so")
        };
        assert_eq!(session.title, "Floating terminal UX");
        assert_eq!(session.asked.as_deref(), Some("Make the floating terminal feel like part of the page"));
        let first_file =
            HandedFile { name: "first.png".into(), bytes: 10, at: "0123456789abcdef".into(), place: String::new() };
        let later_file =
            HandedFile { name: "later.png".into(), bytes: 20, at: "fedcba9876543210".into(), place: String::new() };
        store.attach(&session.id, std::slice::from_ref(&first_file)).unwrap();
        store.settle(&session.id, SessionState::Done, "Done").unwrap();
        let follow = Item::Said {
            delivery: None,
            text: "continue".into(),
            about: Vec::new(),
            from: None,
            files: vec![later_file.clone()],
        };
        store.again(&session.id, follow, "Starting", Taken { agent: "", choice: "", hops: 0 }, None).unwrap();
        store.attach(&session.id, &[later_file]).unwrap();
        let (asked, files) = store.opening(&session.id).unwrap();
        assert_eq!(asked, "Make the floating terminal feel like part of the page");
        assert_eq!(files, vec![first_file]);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_session_waits_to_settle_on_the_branch_it_last_left_in_each_repository_it_changed() {
        let (folder, mut store) = fresh("landing");
        let session = begun(&mut store, "Fix the tides").id;
        let kept = |position: u32, path: &str| Kept {
            position,
            name: path.to_owned(),
            path: PathBuf::from(path),
            before: "b".to_owned(),
            after: None,
            files: 0,
        };
        let left = |files: u32, branch: Option<&str>, head: &str| Left {
            after: "a".to_owned(),
            files,
            branch: branch.map(str::to_owned),
            head: branch.map(|_| head.to_owned()),
        };
        store.keep_before(&session, 1, &kept(0, "/code/web")).unwrap();
        store.keep_before(&session, 1, &kept(1, "/code/docs")).unwrap();
        store.keep_after(&session, 1, 0, &left(2, Some("tide-fix"), "c1")).unwrap();
        store.keep_after(&session, 1, 1, &left(0, Some("notes"), "d1")).unwrap();
        assert!(store.unsettled().unwrap().is_empty(), "a running session is not waiting to settle");
        store.settle(&session, SessionState::Done, "Done.").unwrap();
        assert_eq!(store.unsettled().unwrap(), std::slice::from_ref(&session));
        let landings = store.landings(&session).unwrap();
        assert_eq!(landings, [Landing { path: "/code/web".into(), branch: "tide-fix".into(), head: "c1".into() }]);
        store.keep_before(&session, 2, &kept(0, "/code/web")).unwrap();
        store.keep_after(&session, 2, 0, &left(0, Some("tide-fix"), "c2")).unwrap();
        assert_eq!(store.landings(&session).unwrap()[0].head, "c2");
        store.settled(&session).unwrap();
        assert!(store.unsettled().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_settled_session_taken_up_again_stays_done_until_a_later_turn_leaves_work() {
        let (folder, mut store) = fresh("settled-again");
        let session = begun(&mut store, "Fix the tides").id;
        let kept = Kept {
            position: 0,
            name: "web".into(),
            path: "/code/web".into(),
            before: "b".into(),
            after: None,
            files: 0,
        };
        let left = |files: u32, head: &str| Left {
            after: "a".into(),
            files,
            branch: Some("tide-fix".into()),
            head: Some(head.into()),
        };
        store.keep_before(&session, 1, &kept).unwrap();
        store.keep_after(&session, 1, 0, &left(2, "c1")).unwrap();
        store.settle(&session, SessionState::Done, "Done.").unwrap();
        store.settled(&session).unwrap();
        let asked = |text: &str| Item::Said {
            delivery: None,
            text: text.into(),
            about: Vec::new(),
            from: None,
            files: Vec::new(),
        };
        let taken = || Taken { agent: "", choice: "", hops: 0 };
        store.again(&session, asked("What did you change?"), "Starting", taken(), None).unwrap();
        let turn = store.turn(&session).unwrap();
        store.keep_before(&session, turn, &kept).unwrap();
        store.keep_after(&session, turn, 0, &left(0, "c1")).unwrap();
        store.settle(&session, SessionState::Done, "Done.").unwrap();
        assert!(store.unsettled().unwrap().is_empty(), "what it left had landed: it stays done");
        store.again(&session, asked("Fix Monday too"), "Starting", taken(), None).unwrap();
        let turn = store.turn(&session).unwrap();
        store.keep_before(&session, turn, &kept).unwrap();
        store.keep_after(&session, turn, 0, &left(1, "c2")).unwrap();
        store.settle(&session, SessionState::Done, "Done.").unwrap();
        assert_eq!(store.unsettled().unwrap(), [session], "new work waits to land, and settles once it does");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn checks_of_a_merged_pull_request_change_nothing_whatever_they_say_later() {
        let (folder, mut store) = fresh("merged-checks");
        let session = begun(&mut store, "Fix the tides").id;
        let pr = gannet_proto::PullRequest { number: 7, url: "https://github.com/ada/storefront/pull/7".into() };
        let running = Ci {
            state: CiState::Running,
            branch: "tide-fix".into(),
            commit: "c1".into(),
            failed: Vec::new(),
            url: String::new(),
            since_ms: 1,
            pr: Some(pr),
        };
        store.keep_ci(&session, &running, Path::new("/code/web")).unwrap();
        store.settle(&session, SessionState::Done, "Done.").unwrap();
        assert!(store.ci_landed(&session).unwrap().is_some(), "landing lets the checks go");
        store.settled(&session).unwrap();
        assert_eq!(store.ci(&session).unwrap().map(|ci| ci.state), Some(CiState::Merged));
        assert!(store.watching_ci().unwrap().is_empty(), "a host started again follows them no more");
        let failed = Ci { state: CiState::Failed, failed: vec!["app".into()], ..running.clone() };
        let said = Failed { says: "CI failed: app", next: "Fix CI" };
        assert!(store.ci_heard(&session, "c1", Some(&failed), Some(said)).unwrap().is_none());
        assert_eq!(store.ci(&session).unwrap().map(|ci| ci.state), Some(CiState::Merged));
        assert!(store.unsettled().unwrap().is_empty(), "the merged session stays settled");
        let trunk = Ci { pr: None, ..running.clone() };
        store.keep_ci(&session, &trunk, Path::new("/code/web")).unwrap();
        assert!(store.ci_landed(&session).unwrap().is_none(), "checks of a push to the trunk go on");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn clear_stale_ci_and_ci_appeared_manage_quiet_pr_checks_safely() {
        let (folder, mut store) = fresh("quiet-pr-ci");
        let session = begun(&mut store, "Resolve conflicts").id;
        let pr = gannet_proto::PullRequest { number: 183, url: "https://github.com/ada/storefront/pull/183".into() };
        let old = Ci {
            state: CiState::Failed,
            branch: "gannet/w1155".into(),
            commit: "old-sha".into(),
            failed: vec!["test".into()],
            url: "https://github.com/ada/storefront/actions/runs/1".into(),
            since_ms: 1,
            pr: Some(pr.clone()),
        };
        store.keep_ci(&session, &old, Path::new("/code/web")).unwrap();
        // New commit clears the old commit's CI instead of leaving stale Failed/Running behind.
        assert!(store.clear_stale_ci(&session, "new-sha").unwrap().is_some());
        assert_eq!(store.ci(&session).unwrap(), None);

        // When a real run appears (even if it already failed), ci_appeared stores it and marks the session unsettled.
        store.settle(&session, SessionState::Done, "Done.").unwrap();
        let failed = Ci {
            state: CiState::Failed,
            branch: "gannet/w1155".into(),
            commit: "new-sha".into(),
            failed: vec!["lint".into()],
            url: "https://github.com/ada/storefront/actions/runs/2".into(),
            since_ms: 2,
            pr: Some(pr),
        };
        let said = Failed { says: "CI failed: lint", next: "Fix CI" };
        assert!(store.ci_appeared(&session, &failed, Path::new("/code/web"), Some(said)).unwrap().is_some());
        let summary = store.summary(&session).unwrap().unwrap();
        assert_eq!(summary.ci.as_ref().map(|c| c.state), Some(CiState::Failed));
        assert_eq!(summary.says, "CI failed: lint");
        assert_eq!(summary.next.as_deref(), Some("Fix CI"));

        // Once merged, ci_appeared never overwrites Merged.
        assert!(store.ci_landed(&session).unwrap().is_some());
        assert!(store.ci_appeared(&session, &failed, Path::new("/code/web"), Some(said)).unwrap().is_none());
        assert_eq!(store.ci(&session).unwrap().map(|c| c.state), Some(CiState::Merged));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_session_says_when_it_began_and_what_runs_in_its_background_until_the_host_restarts() {
        let (folder, mut store) = fresh("tasks");
        let session = begun(&mut store, "Build it");
        assert!(session.created_ms > 0);
        let task = Task {
            id: "bg-1".to_owned(),
            name: "Build the app".to_owned(),
            kind: "shell".to_owned(),
            state: gannet_proto::TaskState::Running,
            says: String::new(),
            since_ms: 1,
            ended_ms: 0,
            can_stop: true,
        };
        let Some(Event::Session { session: kept, .. }) =
            store.keep_tasks(&session.id, std::slice::from_ref(&task)).unwrap()
        else {
            panic!("tasks kept change the session")
        };
        assert_eq!((kept.tasks.len(), kept.created_ms), (1, session.created_ms));
        assert!(store.keep_tasks(&session.id, &[task]).unwrap().is_none(), "the same tasks change nothing");
        store.settle(&session.id, SessionState::Done, "Started.").unwrap();
        assert!(store.woke(&session.id, "The build finished").unwrap().is_some());
        assert_eq!(store.summary(&session.id).unwrap().unwrap().state, SessionState::Running);
        store.interrupt("Interrupted").unwrap();
        assert!(store.summary(&session.id).unwrap().unwrap().tasks.is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_project_carries_when_it_was_added_and_the_branch_last_seen_and_a_switch_is_told_once() {
        let (folder, mut store) = fresh("branches");
        let tide =
            Folder { path: "/code/tide-tables".into(), repository: true, branch: Some("main".into()), slug: None };
        let Some(Event::Projects { projects, .. }) = store.add_project("tide-tables", &tide).unwrap() else {
            panic!("a project added is told")
        };
        assert_eq!((projects[0].branch.as_deref(), projects[0].added_ms > 0), (Some("main"), true));
        let seen = |branch: Option<&str>| {
            HashMap::from([(
                "/code/tide-tables".to_owned(),
                Repository { branch: branch.map(str::to_owned), slug: None },
            )])
        };
        assert!(store.branches_seen(seen(Some("main"))).unwrap().is_none(), "the same branch tells nothing");
        let Some(Event::Projects { projects, .. }) = store.branches_seen(seen(Some("tide-fix"))).unwrap() else {
            panic!("a branch switched is told")
        };
        assert_eq!(projects[0].branch.as_deref(), Some("tide-fix"));
        assert_eq!(store.projects().unwrap()[0].branch.as_deref(), Some("tide-fix"));
        assert!(store.branches_seen(seen(Some("tide-fix"))).unwrap().is_none());
        assert!(store.branches_seen(seen(None)).unwrap().is_some(), "a HEAD that cannot be read is told too");
        assert_eq!(store.projects().unwrap()[0].branch, None);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_session_tracks_agents_that_ran_turns_in_order_and_deduplicates() {
        let (folder, mut store) = fresh("agents-history");
        let Event::Session { session, .. } = store
            .start(
                "Switch providers",
                "Starting",
                &[],
                Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 },
                None,
            )
            .unwrap()
        else {
            panic!("expected session");
        };
        assert_eq!(session.agents, vec!["Claude Code"]);

        store.settle(&session.id, SessionState::Done, "Done.").unwrap();
        let said =
            Item::Said { delivery: None, text: "Take over".into(), about: Vec::new(), from: None, files: Vec::new() };
        store
            .again(
                &session.id,
                said.clone(),
                "Starting",
                Taken { agent: "Antigravity", choice: "agy-acp", hops: 0 },
                None,
            )
            .unwrap();
        assert_eq!(store.summary(&session.id).unwrap().unwrap().agents, vec!["Claude Code", "Antigravity"]);

        store.settle(&session.id, SessionState::Done, "Done.").unwrap();
        store
            .again(&session.id, said, "Starting", Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
            .unwrap();
        assert_eq!(
            store.summary(&session.id).unwrap().unwrap().agents,
            vec!["Antigravity", "Claude Code"],
            "returning to an earlier agent moves it to the end without duplicating"
        );
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn a_session_started_by_another_session_keeps_its_asker_in_summary_and_snapshot() {
        let (folder, mut store) = fresh("asked-by");
        let asker = Asker {
            session: SessionId("w65".into()),
            title: "Pasted image issue".into(),
            on: "ROCKYPC".into(),
            hops: 1,
        };
        let Event::Session { session, .. } = store
            .start(
                "Verify caret on macOS",
                "Starting",
                &[],
                Taken { agent: "Claude Code", choice: "claude-acp", hops: 1 },
                Some(&asker),
            )
            .unwrap()
        else {
            panic!("expected session");
        };
        assert_eq!(session.from.as_ref(), Some(&asker));
        assert_eq!(store.summary(&session.id).unwrap().unwrap().from.as_ref(), Some(&asker));
        let Event::Snapshot { sessions, .. } = store.snapshot().unwrap() else { panic!("expected snapshot") };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].from.as_ref(), Some(&asker));
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn session_children_tracks_local_and_remote_children_without_duplicates() {
        let (folder, mut store) = fresh("session-children");
        let Event::Session { session: parent, .. } = store
            .start("Parent", "Starting", &[], Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 }, None)
            .unwrap()
        else {
            panic!("expected session");
        };
        let here = HostId(gannet_proto::THIS_COMPUTER.to_owned());
        let remote = HostId("peer-1".to_owned());
        let c1 = SessionId("w2".into());
        let c2 = SessionId("w9".into());
        store.add_child(&parent.id, &here, &c1).unwrap();
        store.add_child(&parent.id, &here, &c1).unwrap();
        store.add_child(&parent.id, &remote, &c2).unwrap();
        assert_eq!(store.children(&parent.id).unwrap(), vec![(here, c1), (remote, c2)]);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn has_human_said_distinguishes_agent_only_helpers_from_human_turns() {
        let (folder, mut store) = fresh("human-said");
        let asker = Asker { session: SessionId("w1".into()), title: "Parent".into(), on: "Mac".into(), hops: 1 };
        let Event::Session { session, .. } = store
            .start(
                "Helper",
                "Starting",
                &[],
                Taken { agent: "Claude Code", choice: "claude-acp", hops: 1 },
                Some(&asker),
            )
            .unwrap()
        else {
            panic!("expected session");
        };
        let from_agent = Item::Said {
            delivery: None,
            text: "Do the check".into(),
            about: Vec::new(),
            from: Some("Parent on Mac".into()),
            files: Vec::new(),
        };
        store.steer(&session.id, None, &from_agent, 1).unwrap();
        assert!(!store.has_human_said(&session.id).unwrap());

        store.settle(&session.id, SessionState::Done, "Done.").unwrap();
        let from_human =
            Item::Said { delivery: None, text: "Follow up".into(), about: Vec::new(), from: None, files: Vec::new() };
        store
            .again(
                &session.id,
                from_human,
                "Starting",
                Taken { agent: "Claude Code", choice: "claude-acp", hops: 0 },
                None,
            )
            .unwrap();
        assert!(store.has_human_said(&session.id).unwrap());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn steering_records_the_agents_words_before_what_the_person_said() {
        let (folder, mut store) = fresh("steer-before");
        let Event::Session { session, .. } = store
            .start(
                "Check status",
                "Starting",
                &[],
                Taken { agent: "Antigravity", choice: "antigravity", hops: 0 },
                None,
            )
            .unwrap()
        else {
            panic!("expected session");
        };
        let note = Item::Note { text: "Want me to fix it?".into() };
        let reply = Item::Said { delivery: None, text: "Yes".into(), about: Vec::new(), from: None, files: Vec::new() };
        let (recorded, _) = store.steer(&session.id, Some(&note), &reply, 0).unwrap().unwrap();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].item, note);
        assert_eq!(recorded[1].item, reply);
        assert!(recorded[0].seq < recorded[1].seq);
        let items = store.items_after(&session.id, None).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].item, note);
        assert_eq!(items[1].item, reply);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn canvases_upsert_patch_record_events_and_delete() {
        let (folder, mut store) = fresh("canvases");
        let scope = gannet_proto::CanvasScope::session(SessionId("w1".into()));
        let (created, is_new) = store
            .upsert_canvas(
                &scope,
                gannet_proto::CANVAS_PRODUCER_AGENT,
                "pricing",
                "Pricing",
                "<div>Old</div>",
                &serde_json::json!({ "tier": "pro", "seats": 3 }),
                gannet_proto::CanvasFocus::Auto,
            )
            .unwrap();
        assert!(is_new);
        assert_eq!(created.rev, 1);

        let patched = store
            .update_canvas(
                &scope,
                gannet_proto::CANVAS_PRODUCER_AGENT,
                "pricing",
                Some("Pricing v2"),
                None,
                &[gannet_proto::CanvasPatch { find: "Old".into(), replace: "New".into() }],
                Some(serde_json::json!({ "seats": 5, "trial": true })),
            )
            .unwrap();
        assert_eq!(patched.rev, 2);
        assert_eq!(patched.title, "Pricing v2");
        assert_eq!(patched.html, "<div>New</div>");
        assert_eq!(patched.state, serde_json::json!({ "tier": "pro", "seats": 5, "trial": true }));

        let ev = store
            .record_canvas_event(
                &scope,
                gannet_proto::CANVAS_PRODUCER_AGENT,
                "pricing",
                "submit",
                &serde_json::json!({ "ok": true }),
            )
            .unwrap();
        assert_eq!(ev.action, "submit");
        assert_eq!(store.canvas_events(&scope, gannet_proto::CANVAS_PRODUCER_AGENT, "pricing", 10).unwrap().len(), 1);
        assert_eq!(store.canvases(Some(&SessionId("w1".into()))).unwrap().len(), 1);
        assert!(store.delete_canvas(&scope, gannet_proto::CANVAS_PRODUCER_AGENT, "pricing").unwrap());
        assert!(store.canvases(Some(&SessionId("w1".into()))).unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn made_places_does_not_touch_disk_and_resolve_skips_git_slug_when_unneeded() {
        let (folder, mut store) = fresh("made-places-pure");
        let missing = folder.join("nonexistent-repo");
        let project = Project {
            id: ProjectId("p1".into()),
            name: "demo".into(),
            path: missing.to_string_lossy().into_owned(),
            repository: false,
            branch: None,
            github: false,
            github_repo: None,
            added_ms: 0,
        };
        let Event::Session { session, .. } = store
            .start("Ship it", "Starting", &[project], Taken { agent: "a", choice: "auto", hops: 0 }, None)
            .unwrap()
        else {
            panic!("expected session");
        };
        store.settle(&session.id, SessionState::Done, "Done.").unwrap();
        assert!(store.settled(&session.id).unwrap().is_some());

        // `made_places` returns the raw DB row even when the path does not exist on disk.
        let raw = store.made_places(&session.id).unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw[0].folder, missing);
        assert_eq!(raw[0].branches, vec![format!("gannet/{}", session.id.0)]);
        assert!(raw[0].links.is_empty());

        // Resolving filters non-repositories without calling slug_of.
        let mut slug_calls = 0;
        let filtered = raw[0].clone().resolve(|_| false, |_| {
            slug_calls += 1;
            Some("acme/demo".into())
        });
        assert!(filtered.is_none());
        assert_eq!(slug_calls, 0);

        // Resolving a repository with no repo-qualified links skips slug_of completely.
        let resolved_no_links = raw[0].clone().resolve(|_| true, |_| {
            slug_calls += 1;
            Some("acme/demo".into())
        });
        assert!(resolved_no_links.is_some());
        assert_eq!(slug_calls, 0);

        // Resolving repo-qualified links invokes slug_of once and matches only the folder's repo.
        let with_links = RawMadePlace {
            links: vec![
                ("acme/demo".into(), 10, "merged".into(), "aaa".into()),
                ("acme/other".into(), 11, "merged".into(), "bbb".into()),
                ("acme/demo".into(), 12, "open".into(), "ccc".into()),
                ("acme/demo".into(), 13, "open".into(), String::new()),
                (String::new(), 14, "merged".into(), "ddd".into()),
            ],
            ..raw[0].clone()
        };
        let resolved = with_links
            .resolve(|_| true, |_| {
                slug_calls += 1;
                Some("acme/demo".into())
            })
            .unwrap();
        assert_eq!(slug_calls, 1);
        assert_eq!(resolved.merged_prs, vec![(10, "aaa".into()), (14, "ddd".into())]);
        assert_eq!(resolved.open_prs, vec![(12, "ccc".into())]);

        let _ = std::fs::remove_dir_all(&folder);
    }
}
