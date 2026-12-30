use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Asker, Branching, Ci, Event, ForgeKind, ForgeRemote, Handed, HandedFile, Held, Item, PrepareFailure, Project,
    ProjectId, Request, Seq, SessionId, SessionSidecar, SessionState, SessionSummary, SyncedText,
    options_by_present_names,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{files::Worktree, projects::Folder};

mod brought;
mod ci;
mod claims;
mod github;
mod intelligence;
pub(crate) mod plugins;
mod schedules;
mod schema;
mod sessions;
pub(crate) use sessions::ClearArchivedResult;
#[cfg(test)]
mod clear_archived_tests;
mod team;
#[cfg(test)]
mod tests;
mod words;

pub(crate) use brought::{Brought, Grown};
pub(crate) use claims::{Claimed, Holding};
pub(crate) use github::PrWatchRecord;
pub(crate) use schedules::NewScheduleRun;
pub(crate) use team::{
    RemoteMemberRegistration, TaskEdited, TeamInfo, TeamMemberRow, TeamMembership, TeamMut, TeamOp, TeamQuery,
    posts_at_once,
};

use schema::{CALL_AGY_BY_ITS_NAME, SCHEMA};
pub(crate) use words::{
    PastChange, PastChanges, PastFailure, PastFound, PastRead, PastSaid, PastSession, Reach, past_changed, past_failed,
    past_found, past_read, said_in,
};
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Repository {
    pub branch: Option<String>,
    pub slug: Option<String>,
    pub forge: Option<icebow_proto::ForgeKind>,
    pub forge_host: Option<String>,
}

pub(crate) struct Store {
    pub(super) db: Connection,
    branches: HashMap<String, Repository>,
    /// The logo each project's folder gives it, by its path.
    logos: HashMap<String, String>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Begun {
    pub turn: u64,
    pub said: u64,
}

struct Opening<'a> {
    shared: &'a [(usize, Worktree)],
    title: &'a str,
    says: &'a str,
    taken: Taken<'a>,
    asked: bool,
    asked_by: Option<String>,
    role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PendingPrepare {
    #[serde(default)]
    pub repos: Vec<ForgeRemote>,
    pub branching: Branching,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_base: Option<String>,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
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
    pub(crate) fn frame(self, session: SessionId) -> icebow_proto::Frame {
        icebow_proto::Frame::Item { session, seq: self.seq, at: self.at, item: self.item }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeftOver {
    /// The files with that taken away, when they are not as the last turn left them.
    pub shown: Option<String>,
    /// How many files the last turn changed that still are.
    pub of_turn: u32,
    /// How many files all turns together changed that still are.
    pub in_all: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Left {
    pub after: String,
    pub files: u32,
    pub branch: Option<String>,
    pub head: Option<String>,
}

/// A session whose turn the host's stopping interrupted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Interrupted {
    pub session: SessionId,
    /// When it last moved.
    pub moved_ms: u64,
    /// Its agent worked then, rather than waited on the person.
    pub worked: bool,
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
            if !repo.is_empty() && slug.as_deref().is_some_and(|s| !s.eq_ignore_ascii_case(&repo)) {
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Kept {
    pub position: u32,
    pub name: String,
    pub path: PathBuf,
    pub before: String,
    pub after: Option<String>,
    /// What is left of it, once a person took some of what the session changed away again.
    pub shown: Option<String>,
    pub files: u32,
}

impl Kept {
    /// The files as they stand since the turn, which it is compared with: for `all_turns`, also what a
    /// person took away since that earlier ones changed, and else only what this one did.
    pub(crate) fn stands(&self, scratch: &Path, all_turns: bool) -> Option<String> {
        let after = self.after.as_ref()?;
        let Some(shown) = &self.shown else { return Some(after.clone()) };
        if all_turns {
            return Some(shown.clone());
        }
        let of_it = crate::files::changed(&self.path, &self.before, after).ok()?;
        let of_it = of_it.into_iter().map(|file| file.path).collect();
        crate::files::laid_over(scratch, &self.path, after, shown, &of_it).ok()
    }
}

/// Outcome of detaching a project folder from an open session.
pub(crate) struct RemovedSessionProject {
    pub name: String,
    pub path: PathBuf,
    pub worktree: Option<Worktree>,
    pub active_turn: bool,
    pub event: Event,
}

/// Adds a folder the session did not make after all its others. Positions stay strictly above both
/// active `session_projects` and historical `turns` rows, so removing and re-adding folders never
/// collides with prior turn history.
fn append_place(tx: &Transaction<'_>, id: i64, name: &str, path: &str) -> Result<()> {
    let max_pos: i64 = tx.query_row(
        "SELECT MAX(pos) FROM (
            SELECT COALESCE(MAX(position), 0) AS pos FROM session_projects WHERE session_id = ?1
            UNION ALL
            SELECT COALESCE(MAX(position), 0) AS pos FROM turns WHERE session_id = ?1
        )",
        [id],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT INTO session_projects (session_id, position, name, path, made) VALUES (?1, ?2, ?3, ?4, 0)",
        params![id, max_pos + 1, name, path],
    )?;
    Ok(())
}

pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

pub(super) fn seq(row: &rusqlite::Row<'_>) -> rusqlite::Result<Seq> {
    row.get::<_, i64>(0).map(|place| Seq(place as u64))
}

pub(super) fn put(tx: &Transaction<'_>, id: i64, place: Seq, item: &Item) -> Result<Timed> {
    let at = now_ms();
    tx.execute(
        "INSERT INTO items (session_id, seq, body, at_ms) VALUES (?1, ?2, ?3, ?4)",
        params![id, place.0 as i64, serde_json::to_string(item)?, at],
    )?;
    Ok(Timed { seq: place, at: at as u64, item: item.clone() })
}

fn fresh_session_id() -> Result<SessionId> {
    let mut bytes = [0_u8; icebow_proto::SESSION_ID_RANDOM_LEN];
    getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the host could not make a session id: {why}"))?;
    Ok(SessionId::from_random_bytes(bytes))
}

pub(super) fn alloc_public_id(tx: &Transaction<'_>) -> Result<SessionId> {
    for _ in 0..16 {
        let candidate = fresh_session_id()?;
        let exists: bool =
            tx.query_row("SELECT EXISTS(SELECT 1 FROM sessions WHERE public_id = ?1)", [&candidate.0], |r| r.get(0))?;
        if !exists {
            return Ok(candidate);
        }
    }
    bail!("the host could not allocate a unique session id")
}

pub(crate) fn lookup_row(db: &Connection, session: &SessionId) -> Result<Option<i64>> {
    if !session.is_valid() {
        bail!("no session {}", session.0);
    }
    if let Some(id) =
        db.query_row("SELECT id FROM sessions WHERE public_id = ?1", [&session.0], |r| r.get::<_, i64>(0)).optional()?
    {
        return Ok(Some(id));
    }
    if let Some(legacy) = session.legacy_row_id()
        && let Some(id) = db
            .query_row("SELECT id FROM sessions WHERE id = ?1 AND public_id IS NULL", [legacy], |r| r.get::<_, i64>(0))
            .optional()?
    {
        return Ok(Some(id));
    }
    Ok(None)
}

pub(crate) fn row_in(db: &Connection, session: &SessionId) -> Result<i64> {
    lookup_row(db, session)?.with_context(|| format!("no session {}", session.0))
}

fn migrate_sessions_public_id(tx: &Transaction<'_>) -> Result<()> {
    let has_column: bool =
        tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'public_id')", [], |r| {
            r.get(0)
        })?;
    if !has_column {
        tx.execute("ALTER TABLE sessions ADD COLUMN public_id TEXT", [])?;
    }
    tx.execute("UPDATE sessions SET public_id = 'w' || id WHERE public_id IS NULL", [])?;
    tx.execute("CREATE UNIQUE INDEX IF NOT EXISTS sessions_by_public_id ON sessions (public_id)", [])?;
    Ok(())
}

fn migrate_canvases_inline_and_mcp_app(tx: &Transaction<'_>) -> Result<()> {
    for (name, alter) in [
        ("display", "ALTER TABLE canvases ADD COLUMN display TEXT NOT NULL DEFAULT 'stage'"),
        ("height", "ALTER TABLE canvases ADD COLUMN height INTEGER"),
        ("mcp_app", "ALTER TABLE canvases ADD COLUMN mcp_app TEXT"),
    ] {
        let exists: bool =
            tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('canvases') WHERE name = ?1)", [name], |r| {
                r.get(0)
            })?;
        if !exists {
            tx.execute(alter, [])?;
        }
    }
    Ok(())
}

fn migrate_session_roles_remote(tx: &Transaction<'_>) -> Result<()> {
    for (name, alter) in [
        ("remote_host", "ALTER TABLE session_roles ADD COLUMN remote_host TEXT NOT NULL DEFAULT ''"),
        ("remote_child_id", "ALTER TABLE session_roles ADD COLUMN remote_child_id TEXT NOT NULL DEFAULT ''"),
        ("remote_computer", "ALTER TABLE session_roles ADD COLUMN remote_computer TEXT NOT NULL DEFAULT ''"),
        ("report_turn", "ALTER TABLE session_roles ADD COLUMN report_turn INTEGER NOT NULL DEFAULT 0"),
    ] {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('session_roles') WHERE name = ?1)",
            [name],
            |r| r.get(0),
        )?;
        if !exists {
            tx.execute(alter, [])?;
        }
    }
    Ok(())
}

fn migrate_sessions_team(tx: &Transaction<'_>) -> Result<()> {
    let exists: bool =
        tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('sessions') WHERE name = 'team_meta')", [], |r| {
            r.get(0)
        })?;
    if !exists {
        tx.execute("ALTER TABLE sessions ADD COLUMN team_meta TEXT", [])?;
    }
    let has_planned: bool =
        tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('teams') WHERE name = 'planned')", [], |r| {
            r.get(0)
        })?;
    if !has_planned {
        tx.execute("ALTER TABLE teams ADD COLUMN planned INTEGER NOT NULL DEFAULT 0", [])?;
    }
    Ok(())
}

fn migrate_push_tokens_kind(tx: &Transaction<'_>) -> Result<()> {
    let exists: bool =
        tx.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('push_tokens') WHERE name = 'kind')", [], |r| {
            r.get(0)
        })?;
    if !exists {
        tx.execute("ALTER TABLE push_tokens ADD COLUMN kind TEXT NOT NULL DEFAULT 'apns'", [])?;
    }
    Ok(())
}

/// Moves the options kept for agy under its earlier name to the one it goes by now. A paired computer
/// that had the new name first may have synced some under that already, so each is settled as sync
/// settles it: the later choice, or clearing, stands.
fn migrate_agy_options(tx: &Transaction<'_>) -> Result<()> {
    const OF_AGY: &str = "key GLOB 'option:Antigravity:*' OR key GLOB 'option-at:Antigravity:*'
        OR key GLOB 'option:agy:*' OR key GLOB 'option-at:agy:*'";
    let mut kept: BTreeMap<String, SyncedText> = BTreeMap::new();
    let mut rows = tx.prepare(&format!("SELECT key, value FROM settings WHERE {OF_AGY}"))?;
    for row in rows.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))? {
        let (key, value) = row?;
        // One never stamped is older than any that was, as sync reads it.
        let unstamped = SyncedText { updated_ms: 1, text: String::new() };
        if let Some(option) = key.strip_prefix("option:") {
            kept.entry(option.to_owned()).or_insert(unstamped).text = value;
        } else if let Some(option) = key.strip_prefix("option-at:")
            && let Ok(updated_ms) = value.parse()
        {
            kept.entry(option.to_owned()).or_insert(unstamped).updated_ms = updated_ms;
        }
    }
    tx.execute(&format!("DELETE FROM settings WHERE {OF_AGY}"), [])?;
    let mut keep = tx.prepare("INSERT INTO settings (key, value) VALUES (?1, ?2)")?;
    for (option, choice) in options_by_present_names(&kept) {
        if !choice.text.is_empty() {
            keep.execute(params![format!("option:{option}"), choice.text])?;
        }
        keep.execute(params![format!("option-at:{option}"), choice.updated_ms.to_string()])?;
    }
    Ok(())
}

pub(super) fn state_name(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "running",
        SessionState::Waiting => "waiting",
        SessionState::Done => "done",
        SessionState::Stopped => "stopped",
    }
}

pub(super) fn state_named(name: &str) -> SessionState {
    match name {
        "running" => SessionState::Running,
        "waiting" => SessionState::Waiting,
        "done" => SessionState::Done,
        _ => SessionState::Stopped,
    }
}

const BETWEEN: char = '\u{1f}';

pub(super) const SUMMARY: &str = "SELECT COALESCE(public_id, 'w' || id), title, state, says, updated_ms,
    (SELECT group_concat(name, char(31)) FROM (SELECT COALESCE(projects.name, session_projects.name) AS name FROM session_projects LEFT JOIN projects ON projects.path = COALESCE(session_projects.origin, session_projects.path) WHERE session_id = sessions.id ORDER BY position)),
    settled, next, request, changes, handed, attached, chosen, held, coalesce(agent, ''), since_ms, archived, turns,
    created_ms, tasks, ci, CASE WHEN asked IS NOT title THEN asked END, forks,
    (SELECT branch FROM session_projects WHERE session_id = sessions.id ORDER BY position LIMIT 1),
    (SELECT json_group_array(json_object('what', what, 'why', why, 'since_ms', since_ms))
        FROM (SELECT what, why, since_ms FROM claims WHERE session_id = sessions.id ORDER BY since_ms)),
    (SELECT json_group_array(json_object(
            'forge', forge, 'forge_host', forge_host,
            'kind', kind, 'number', number, 'title', title, 'url', url,
            'state', state, 'repo', repo, 'head_sha', head_sha,
            'draft', json(CASE WHEN draft != 0 THEN 'true' ELSE 'false' END)))
        FROM (SELECT forge, forge_host, kind, number, title, url, state, repo, head_sha, draft
              FROM session_github_links WHERE session_id = sessions.id ORDER BY linked_ms)),
    pr_watch, paused, agents, asked_by, role_meta, pinned,
    (SELECT json_group_array(json_object(
            'plugin', plugin, 'id', item_id, 'kind_label', kind_label,
            'title', title, 'url', url, 'canvas', canvas))
        FROM (SELECT plugin, item_id, kind_label, title, url, canvas
              FROM session_plugin_links WHERE session_id = sessions.id ORDER BY linked_ms)),
    context_usage, draft, recovery,
    (SELECT group_concat(root, char(31)) FROM (SELECT COALESCE(origin, path) AS root FROM session_projects WHERE session_id = sessions.id ORDER BY position)),
    stall_warning, team_meta, prepare_failure, git_work
    FROM sessions";

fn agents_from(kept: Option<String>) -> Vec<String> {
    kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default()
}

/// Appends `agent` to the session's ordered history of agents, deduplicating earlier mentions so
/// the most recent agent always sits last.
pub(super) fn push_agent(mut history: Vec<String>, agent: &str) -> Vec<String> {
    let agent = agent.trim();
    if agent.is_empty() {
        return history;
    }
    history.retain(|seen| !seen.eq_ignore_ascii_case(agent));
    history.push(agent.to_owned());
    history
}

pub(super) fn summed(files: &[HandedFile]) -> Option<Handed> {
    (!files.is_empty()).then(|| Handed {
        changed_turn: None,
        files: files.len() as u32,
        bytes: files.iter().map(|file| file.bytes).sum(),
    })
}

pub(super) fn summary(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionSummary> {
    let projects: Option<String> = row.get(5)?;
    let agent: String = row.get(14)?;
    let agents = push_agent(agents_from(row.get(28)?), &agent);
    Ok(SessionSummary {
        id: SessionId(row.get(0)?),
        title: row.get(1)?,
        asked: row.get(21)?,
        forks: row.get(22)?,
        projects: projects.map(|names| names.split(BETWEEN).map(str::to_owned).collect()).unwrap_or_default(),
        project_paths: row
            .get::<_, Option<String>>(36)?
            .map(|paths| paths.split(BETWEEN).map(str::to_owned).collect())
            .unwrap_or_default(),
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
        plugin_links: row
            .get::<_, Option<String>>(32)?
            .and_then(|kept| serde_json::from_str(&kept).ok())
            .unwrap_or_default(),
        pr_watch: row.get::<_, Option<String>>(26)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        paused: row.get::<_, Option<String>>(27)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        from: row.get::<_, Option<String>>(29)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        role: row.get::<_, Option<String>>(30)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        pinned: row.get(31)?,
        context_usage: row.get::<_, Option<String>>(33)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        draft: row.get::<_, Option<String>>(34)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        recovery: row.get::<_, Option<String>>(35)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        stall_warning: row.get::<_, Option<String>>(37)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        team: row.get::<_, Option<String>>(38)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        prepare_failure: row.get::<_, Option<String>>(39)?.and_then(|kept| serde_json::from_str(&kept).ok()),
        git_work: row.get::<_, Option<String>>(40)?.and_then(|kept| serde_json::from_str(&kept).ok()),
    })
}

pub(super) fn as_it_stands(items: Vec<Timed>) -> Vec<Timed> {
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

pub(super) fn add(tx: &Transaction<'_>, id: i64, item: &Item) -> Result<(Timed, Event)> {
    let place =
        tx.query_row("UPDATE sessions SET items = items + 1 WHERE id = ?1 RETURNING items", params![id], seq)?;
    let timed = put(tx, id, place, item)?;
    Ok((timed, changed(tx, id)?))
}

pub(super) fn ci_from(kept: Option<String>) -> Option<Ci> {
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
    let managed: bool = row.get(6)?;
    let stored_forge: String = row.get(7)?;
    let stored_forge_host: String = row.get(8)?;
    let stored_forge_repo: String = row.get(9)?;
    let forge = if !stored_forge.is_empty() {
        Some(ForgeKind::from_db(&stored_forge))
    } else {
        stored_gh.then_some(ForgeKind::GitHub)
    };
    let forge_host = (!stored_forge_host.is_empty()).then_some(stored_forge_host);
    let forge_repo = (!stored_forge_repo.is_empty()).then_some(stored_forge_repo);
    let github_repo = if forge.is_none_or(|k| k.is_github()) { forge_repo.clone() } else { None };
    let github = stored_gh || github_repo.is_some();
    Ok(Project {
        id: ProjectId(format!("p{}", row.get::<_, i64>(0)?)),
        name: row.get(1)?,
        path,
        repository,
        branch: None,
        github,
        github_repo,
        forge,
        forge_host,
        forge_repo,
        added_ms: row.get::<_, i64>(5)? as u64,
        logo: None,
        managed,
    })
}

fn projects(
    db: &Connection,
    branches: &HashMap<String, Repository>,
    logos: &HashMap<String, String>,
) -> rusqlite::Result<Vec<Project>> {
    let mut all = db.prepare(
        "SELECT id, name, path, repository, github, added_ms, managed, forge, forge_host, forge_repo
         FROM projects ORDER BY id",
    )?;
    let all = all.query_map([], project)?.collect::<rusqlite::Result<Vec<_>>>()?;
    let seen = |mut project: Project| {
        project.logo = logos.get(&project.path).cloned();
        if let Some(repository) = branches.get(&project.path) {
            project.repository = true;
            project.branch.clone_from(&repository.branch);
            if repository.slug.is_some() {
                project.github_repo.clone_from(&repository.slug);
                project.github = true;
                project.forge =
                    repository.forge.or_else(|| repository.slug.as_ref().map(|_| icebow_proto::ForgeKind::GitHub));
                project.forge_host.clone_from(&repository.forge_host);
                project.forge_repo.clone_from(&repository.slug);
            }
        }
        project
    };
    Ok(all.into_iter().map(seen).collect())
}

fn project_row(id: &ProjectId) -> Result<i64> {
    id.0.strip_prefix('p').and_then(|n| n.parse().ok()).with_context(|| format!("no project {}", id.0))
}

pub(super) fn bump(tx: &Transaction<'_>) -> rusqlite::Result<Seq> {
    tx.query_row(
        "INSERT INTO meta (key, value) VALUES ('shell_seq', 1)
         ON CONFLICT (key) DO UPDATE SET value = value + 1 RETURNING value",
        [],
        seq,
    )
}

pub(super) fn changed(tx: &Transaction<'_>, id: i64) -> Result<Event> {
    let session = tx.query_row(&format!("{SUMMARY} WHERE id = ?1"), [id], summary)?;
    Ok(Event::Session { seq: bump(tx)?, session: Box::new(session) })
}

const CURRENT_SCHEMA_VERSION: i64 = 8;

fn table_has_column(tx: &Transaction<'_>, table: &str, column: &str) -> rusqlite::Result<bool> {
    let pragma = match table {
        "session_github_links" => "PRAGMA table_info(session_github_links)",
        "pr_reviews" => "PRAGMA table_info(pr_reviews)",
        "projects" => "PRAGMA table_info(projects)",
        "sessions" => "PRAGMA table_info(sessions)",
        "turns" => "PRAGMA table_info(turns)",
        "session_plugin_origins" => "PRAGMA table_info(session_plugin_origins)",
        _ => return Ok(false),
    };
    let mut stmt = tx.prepare(pragma)?;
    let names = stmt.query_map([], |row| row.get::<_, String>(1))?.collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(names.iter().any(|name| name.eq_ignore_ascii_case(column)))
}

/// Runs versioned, idempotent schema migrations inside `Store::open`'s immediate transaction.
fn migrate(tx: &Transaction<'_>) -> Result<()> {
    let version: i64 = tx
        .query_row("SELECT value FROM meta WHERE key = 'schema_version'", [], |row| row.get(0))
        .optional()?
        .unwrap_or(0);

    if version < 1 {
        if !table_has_column(tx, "session_github_links", "forge")? {
            tx.execute_batch(
                "CREATE TABLE session_github_links_v1 (
                    session_id INTEGER NOT NULL,
                    forge TEXT NOT NULL DEFAULT 'github',
                    forge_host TEXT NOT NULL DEFAULT '',
                    kind TEXT NOT NULL,
                    repo TEXT NOT NULL,
                    number INTEGER NOT NULL,
                    title TEXT NOT NULL,
                    url TEXT NOT NULL,
                    state TEXT NOT NULL,
                    head_sha TEXT,
                    draft INTEGER NOT NULL DEFAULT 0,
                    linked_ms INTEGER NOT NULL,
                    linked_turn INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY (session_id, forge, forge_host, kind, repo, number)
                );
                INSERT INTO session_github_links_v1
                    (session_id, forge, forge_host, kind, repo, number, title, url, state, head_sha, draft, linked_ms, linked_turn)
                SELECT session_id, 'github', '', kind, repo, number, title, url, state, head_sha, draft, linked_ms, linked_turn
                FROM session_github_links;
                DROP TABLE session_github_links;
                ALTER TABLE session_github_links_v1 RENAME TO session_github_links;",
            )?;
        }
        tx.execute_batch(
            "DROP INDEX IF EXISTS session_github_links_by_item;
             CREATE INDEX IF NOT EXISTS session_github_links_by_item
                 ON session_github_links (forge, forge_host, repo, kind, number);",
        )?;

        if !table_has_column(tx, "pr_reviews", "forge")? {
            tx.execute_batch(
                "CREATE TABLE pr_reviews_v1 (
                    forge TEXT NOT NULL DEFAULT 'github',
                    forge_host TEXT NOT NULL DEFAULT '',
                    repo TEXT NOT NULL,
                    number INTEGER NOT NULL,
                    head_sha TEXT NOT NULL,
                    session_id INTEGER NOT NULL,
                    reviewed_ms INTEGER NOT NULL,
                    PRIMARY KEY (forge, forge_host, repo, number)
                );
                INSERT INTO pr_reviews_v1 (forge, forge_host, repo, number, head_sha, session_id, reviewed_ms)
                SELECT 'github', '', repo, number, head_sha, session_id, reviewed_ms
                FROM pr_reviews;
                DROP TABLE pr_reviews;
                ALTER TABLE pr_reviews_v1 RENAME TO pr_reviews;",
            )?;
        }

        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [1_i64],
        )?;
    }

    if version < 2 {
        for (column, alter) in [
            ("managed", "ALTER TABLE projects ADD COLUMN managed INTEGER NOT NULL DEFAULT 0"),
            ("forge", "ALTER TABLE projects ADD COLUMN forge TEXT NOT NULL DEFAULT ''"),
            ("forge_host", "ALTER TABLE projects ADD COLUMN forge_host TEXT NOT NULL DEFAULT ''"),
            ("forge_repo", "ALTER TABLE projects ADD COLUMN forge_repo TEXT NOT NULL DEFAULT ''"),
        ] {
            if !table_has_column(tx, "projects", column)? {
                tx.execute(alter, [])?;
            }
        }
        if !table_has_column(tx, "sessions", "prepare_failure")? {
            tx.execute("ALTER TABLE sessions ADD COLUMN prepare_failure TEXT", [])?;
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS session_pending_prepare (
                session_id INTEGER PRIMARY KEY,
                repos_json TEXT NOT NULL DEFAULT '[]',
                branching_json TEXT NOT NULL,
                preferred_base TEXT,
                prompt_json TEXT NOT NULL
            );",
        )?;
    }

    if version < 3 && !table_has_column(tx, "sessions", "git_work")? {
        tx.execute("ALTER TABLE sessions ADD COLUMN git_work TEXT", [])?;
    }

    if version < 4 {
        for (column, kind) in [("said", "INTEGER"), ("shown", "TEXT")] {
            if !table_has_column(tx, "turns", column)? {
                tx.execute(&format!("ALTER TABLE turns ADD COLUMN {column} {kind}"), [])?;
            }
        }
    }

    if version < 5 {
        team::note_planned_tasks(tx)?;
    }

    if version < 6 {
        if !table_has_column(tx, "sessions", "title_settled")? {
            tx.execute("ALTER TABLE sessions ADD COLUMN title_settled INTEGER NOT NULL DEFAULT 0", [])?;
        }
        tx.execute(
            "UPDATE sessions SET title_settled = 1
             WHERE role_meta IS NOT NULL
                OR turns > 1
                OR EXISTS (SELECT 1 FROM brought WHERE brought.session_id = sessions.id)",
            [],
        )?;
    }

    if version < 7 && !table_has_column(tx, "session_plugin_origins", "meta")? {
        tx.execute("ALTER TABLE session_plugin_origins ADD COLUMN meta TEXT", [])?;
    }

    if version < 8 {
        tx.execute_batch(CALL_AGY_BY_ITS_NAME)?;
        migrate_agy_options(tx)?;
    }

    if version < CURRENT_SCHEMA_VERSION {
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
             ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            [CURRENT_SCHEMA_VERSION],
        )?;
    }

    Ok(())
}

impl Store {
    pub(crate) fn open(path: &Path) -> Result<Self> {
        let mut db = Connection::open(path).with_context(|| format!("could not open {}", path.display()))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "busy_timeout", 5000)?;
        db.pragma_update(None, "temp_store", "MEMORY")?;
        db.pragma_update(None, "wal_autocheckpoint", 1000)?;
        db.pragma_update(None, "foreign_keys", "ON")?;
        {
            let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            tx.execute_batch(SCHEMA)?;
            migrate_sessions_public_id(&tx)?;
            migrate_canvases_inline_and_mcp_app(&tx)?;
            migrate_session_roles_remote(&tx)?;
            migrate_sessions_team(&tx)?;
            migrate_push_tokens_kind(&tx)?;
            migrate(&tx)?;
            tx.commit()?;
        }
        Ok(Self { db, branches: HashMap::new(), logos: HashMap::new() })
    }

    pub(crate) fn team_query(&self, query: TeamQuery<'_>) -> Result<TeamInfo> {
        team::answer(&self.db, query)
    }

    pub(crate) fn team_mutate(&mut self, op: TeamOp<'_>) -> Result<TeamMut> {
        team::change(&mut self.db, op)
    }

    pub(super) fn row(&self, session: &SessionId) -> Result<i64> {
        row_in(&self.db, session)
    }

    pub(super) fn lookup_row(&self, session: &SessionId) -> Result<Option<i64>> {
        lookup_row(&self.db, session)
    }

    /// The sequence number of the latest shell event, or 0 before the first.
    fn shell_seq(&self) -> Result<Seq> {
        let at = self.db.query_row("SELECT value FROM meta WHERE key = 'shell_seq'", [], seq).optional()?;
        Ok(at.unwrap_or(Seq(0)))
    }

    pub(crate) fn snapshot(&self) -> Result<Event> {
        let at = self.shell_seq()?;
        let mut all = self.db.prepare(&format!("{SUMMARY} ORDER BY updated_ms DESC, id DESC"))?;
        let sessions = all.query_map([], summary)?.collect::<rusqlite::Result<_>>()?;
        Ok(Event::Snapshot { seq: at, sessions, projects: projects(&self.db, &self.branches, &self.logos)? })
    }

    /// Lightweight snapshot carrying only `session` (if specified) and the current `shell_seq`,
    /// avoiding scanning or transferring the full session history on errand connections.
    pub(crate) fn light_snapshot(&self, session: Option<&SessionId>) -> Result<Event> {
        let at = self.shell_seq()?;
        let sessions = match session {
            Some(id) => self.summary(id)?.into_iter().collect(),
            None => Vec::new(),
        };
        Ok(Event::Snapshot { seq: at, sessions, projects: Vec::new() })
    }

    /// Compact snapshot carrying all active/claimed sessions plus the `limit` most recent
    /// non-archived sessions (and `extra` if given), plus projects when `include_projects` is set.
    pub(crate) fn recent_snapshot(
        &self,
        extra: Option<&SessionId>,
        limit: usize,
        include_projects: bool,
    ) -> Result<Event> {
        let at = self.shell_seq()?;
        let mut stmt = self.db.prepare(&format!(
            "{SUMMARY} WHERE archived = 0 AND (state IN ('running', 'waiting') \
             OR EXISTS (SELECT 1 FROM claims WHERE session_id = sessions.id)) \
             ORDER BY updated_ms DESC, id DESC"
        ))?;
        let mut sessions: Vec<SessionSummary> = stmt.query_map([], summary)?.collect::<rusqlite::Result<_>>()?;
        let mut recent =
            self.db.prepare(&format!("{SUMMARY} WHERE archived = 0 ORDER BY updated_ms DESC, id DESC LIMIT ?1"))?;
        let mut top: Vec<SessionSummary> =
            recent.query_map([limit as i64], summary)?.collect::<rusqlite::Result<_>>()?;
        for s in top.drain(..) {
            if !sessions.iter().any(|kept| kept.id == s.id) {
                sessions.push(s);
            }
        }
        if let Some(id) = extra
            && !sessions.iter().any(|kept| kept.id == *id)
            && let Some(found) = self.summary(id)?
        {
            sessions.push(found);
        }
        sessions.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then_with(|| b.id.0.cmp(&a.id.0)));
        let projects = if include_projects { projects(&self.db, &self.branches, &self.logos)? } else { Vec::new() };
        Ok(Event::Snapshot { seq: at, sessions, projects })
    }

    pub(crate) fn projects(&self) -> Result<Vec<Project>> {
        Ok(projects(&self.db, &self.branches, &self.logos)?)
    }

    pub(crate) fn add_project(&mut self, name: &str, folder: &Folder) -> Result<Option<Event>> {
        let path = folder.path.to_string_lossy();
        let tx = immediate_tx(&mut self.db)?;
        let added = tx.execute(
            "INSERT INTO projects (name, path, repository, github, added_ms, managed, forge, forge_host, forge_repo)
             VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6, ?7, ?8)
             ON CONFLICT (path) DO NOTHING",
            params![
                name,
                path,
                folder.repository,
                folder.slug.is_some(),
                now_ms(),
                folder.forge.map(ForgeKind::as_str).unwrap_or(""),
                folder.forge_host.as_deref().unwrap_or(""),
                folder.slug.as_deref().unwrap_or(""),
            ],
        )?;
        if added == 0 {
            return Ok(None);
        }
        if folder.repository {
            self.branches.insert(
                path.into_owned(),
                Repository {
                    branch: folder.branch.clone(),
                    slug: folder.slug.clone(),
                    forge: folder.forge,
                    forge_host: folder.forge_host.clone(),
                },
            );
        }
        let event = Event::Projects { projects: projects(&tx, &self.branches, &self.logos)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(Some(event))
    }

    /// Registers (or returns an existing) host-managed repository clone under `<ICEBOW_HOME>/repos/`.
    pub(crate) fn add_managed_project(
        &mut self,
        name: &str,
        path: &Path,
        remote: &ForgeRemote,
        branch: Option<String>,
    ) -> Result<(Project, Option<Event>)> {
        let path_str = path.to_string_lossy().into_owned();
        let tx = immediate_tx(&mut self.db)?;
        let forge_db = remote.kind.as_str();
        let github = remote.kind.is_github();
        let added = tx.execute(
            "INSERT INTO projects (name, path, repository, github, added_ms, managed, forge, forge_host, forge_repo)
             VALUES (?1, ?2, 1, ?3, ?4, 1, ?5, ?6, ?7)
             ON CONFLICT (path) DO UPDATE SET
                 managed = 1,
                 repository = 1,
                 github = excluded.github,
                 forge = excluded.forge,
                 forge_host = excluded.forge_host,
                 forge_repo = excluded.forge_repo
             WHERE projects.managed = 1",
            params![name, path_str, github, now_ms(), forge_db, remote.host, remote.repo],
        )?;
        self.branches.insert(
            path_str.clone(),
            Repository {
                branch,
                slug: Some(remote.repo.clone()),
                forge: Some(remote.kind),
                forge_host: Some(remote.host.clone()),
            },
        );
        let all = projects(&tx, &self.branches, &self.logos)?;
        let found = all
            .iter()
            .find(|project| project.path == path_str)
            .cloned()
            .with_context(|| format!("managed project at {path_str} missing after insert"))?;
        let event = (added > 0)
            .then(|| -> Result<Event> { Ok(Event::Projects { projects: all, seq: bump(&tx)? }) })
            .transpose()?;
        tx.commit()?;
        Ok((found, event))
    }

    /// Persists pending preparation metadata (repos, branching, preferred base, prompt) so retries
    /// survive network failures and daemon restarts.
    pub(crate) fn set_pending_prepare(&mut self, session: &SessionId, pending: &PendingPrepare) -> Result<()> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        let repos_json = serde_json::to_string(&pending.repos)?;
        let branching_json = serde_json::to_string(&pending.branching)?;
        let prompt_json = serde_json::to_string(&json!({
            "prompt": pending.prompt,
            "files": pending.files,
            "turn": pending.turn,
        }))?;
        tx.execute(
            "INSERT INTO session_pending_prepare (session_id, repos_json, branching_json, preferred_base, prompt_json)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (session_id) DO UPDATE SET
                 repos_json = excluded.repos_json,
                 branching_json = excluded.branching_json,
                 preferred_base = excluded.preferred_base,
                 prompt_json = excluded.prompt_json",
            params![id, repos_json, branching_json, pending.preferred_base, prompt_json],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn pending_prepare(&self, session: &SessionId) -> Result<Option<PendingPrepare>> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(None) };
        let row: Option<(String, String, Option<String>, String)> = self
            .db
            .query_row(
                "SELECT repos_json, branching_json, preferred_base, prompt_json
                 FROM session_pending_prepare WHERE session_id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        let Some((repos_json, branching_json, preferred_base, prompt_json)) = row else {
            return Ok(None);
        };
        let repos: Vec<ForgeRemote> = serde_json::from_str(&repos_json)?;
        let branching: Branching = serde_json::from_str(&branching_json)?;
        let prompt_val: Value = serde_json::from_str(&prompt_json)?;
        let prompt = prompt_val["prompt"].as_str().unwrap_or_default().to_owned();
        let files = prompt_val["files"]
            .as_array()
            .map(|items| items.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let turn = prompt_val["turn"].as_u64();
        Ok(Some(PendingPrepare { repos, branching, preferred_base, prompt, files, turn }))
    }

    pub(crate) fn clear_pending_prepare(&mut self, session: &SessionId) -> Result<()> {
        let tx = immediate_tx(&mut self.db)?;
        let Some(id) = lookup_row(&tx, session)? else { return Ok(()) };
        tx.execute("DELETE FROM session_pending_prepare WHERE session_id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }

    /// What `session` is left to be told with its next words; empty when nothing is.
    pub(crate) fn untold(&self, session: &SessionId) -> Result<String> {
        Ok(self.left_untold(session, "text")?.unwrap_or_default())
    }

    pub(crate) fn set_untold(&mut self, session: &SessionId, text: &str) -> Result<()> {
        self.leave_untold(session, "text", text)
    }

    /// Whether the agent's session is still to be told what came before in `session`.
    pub(crate) fn before_waits(&self, session: &SessionId) -> Result<bool> {
        Ok(self.left_untold(session, "before_waits")?.unwrap_or_default())
    }

    pub(crate) fn keep_before_waits(&mut self, session: &SessionId, waits: bool) -> Result<()> {
        self.leave_untold(session, "before_waits", waits)
    }

    fn left_untold<T: rusqlite::types::FromSql>(&self, session: &SessionId, column: &'static str) -> Result<Option<T>> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(None) };
        let of = format!("SELECT {column} FROM session_untold WHERE session_id = ?1");
        Ok(self.db.query_row(&of, [id], |row| row.get(0)).optional()?)
    }

    fn leave_untold(
        &mut self,
        session: &SessionId,
        column: &'static str,
        value: impl rusqlite::types::ToSql,
    ) -> Result<()> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        tx.execute(
            &format!(
                "INSERT INTO session_untold (session_id, {column}) VALUES (?1, ?2)
                 ON CONFLICT (session_id) DO UPDATE SET {column} = excluded.{column}"
            ),
            params![id, value],
        )?;
        tx.execute("DELETE FROM session_untold WHERE session_id = ?1 AND text = '' AND before_waits = 0", [id])?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn set_prepare_failure(
        &mut self,
        session: &SessionId,
        failure: Option<&PrepareFailure>,
    ) -> Result<Event> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        let encoded = failure.map(serde_json::to_string).transpose()?;
        tx.execute("UPDATE sessions SET prepare_failure = ?2 WHERE id = ?1", params![id, encoded])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Re-opens a stopped session back to `Running` for `sessions.retryPrepare`, clearing
    /// `prepare_failure` without duplicating turn 1's user message.
    pub(crate) fn reopen_for_prepare(&mut self, session: &SessionId, says: &str) -> Result<Event> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        let state: String = tx.query_row("SELECT state FROM sessions WHERE id = ?1", [id], |r| r.get(0))?;
        if state != "stopped" {
            bail!("This session is not stopped and cannot retry preparation.");
        }
        let now = now_ms();
        tx.execute(
            "UPDATE sessions
             SET state = 'running', says = ?2, prepare_failure = NULL, updated_ms = ?3, since_ms = ?3
             WHERE id = ?1",
            params![id, says, now],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Appends a freshly materialized managed repository into `session_projects` (if not already
    /// attached) so `work_apart` can create its linked worktree.
    pub(crate) fn attach_materialized_project(&mut self, session: &SessionId, project: &Project) -> Result<Event> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_projects WHERE session_id = ?1 AND COALESCE(origin, path) = ?2)",
            params![id, project.path],
            |r| r.get(0),
        )?;
        if !exists {
            let next_pos: i64 = tx.query_row(
                "SELECT COALESCE(MAX(position) + 1, 0) FROM session_projects WHERE session_id = ?1",
                [id],
                |r| r.get(0),
            )?;
            tx.execute(
                "INSERT INTO session_projects (session_id, position, name, path, made) VALUES (?1, ?2, ?3, ?4, 1)",
                params![id, next_pos, project.name, project.path],
            )?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Counts `(active_sessions, archived_sessions)` referencing a repository root `path`.
    pub(crate) fn session_counts_for_path(&self, path: &Path) -> Result<(u32, u32)> {
        let path_str = path.to_string_lossy();
        let mut stmt = self.db.prepare(
            "SELECT DISTINCT s.id, s.state, s.archived
             FROM sessions s
             JOIN session_projects sp ON sp.session_id = s.id
             WHERE COALESCE(sp.origin, sp.path) = ?1",
        )?;
        let mut active = 0_u32;
        let mut archived = 0_u32;
        for row in stmt.query_map([path_str.as_ref()], |r| Ok((r.get::<_, String>(1)?, r.get::<_, bool>(2)?)))? {
            let (state, is_archived) = row?;
            if matches!(state.as_str(), "running" | "waiting") && !is_archived {
                active += 1;
            } else if is_archived {
                archived += 1;
            }
        }
        Ok((active, archived))
    }

    /// Keeps the branch and remote each repository was seen on, by its path, persists newly
    /// discovered git/forge metadata on the project row, and tells the projects again when one
    /// differs from what was kept.
    pub(crate) fn branches_seen(&mut self, seen: HashMap<String, Repository>) -> Result<Option<Event>> {
        let switched = seen.iter().any(|(path, branch)| self.branches.get(path) != Some(branch));
        if !switched {
            return Ok(None);
        }
        let tx = immediate_tx(&mut self.db)?;
        for (path, repo) in &seen {
            let slug = repo.slug.as_deref().unwrap_or("");
            let (github, forge, forge_host) = if slug.is_empty() {
                (false, "", "")
            } else {
                let kind = repo.forge.unwrap_or(ForgeKind::GitHub);
                (kind.is_github(), kind.as_str(), repo.forge_host.as_deref().unwrap_or(""))
            };
            tx.execute(
                "UPDATE projects
                 SET repository = 1,
                     github = CASE WHEN ?2 != '' THEN ?3 ELSE github END,
                     forge = CASE WHEN ?2 != '' THEN ?4 ELSE forge END,
                     forge_host = CASE WHEN ?2 != '' THEN ?5 ELSE forge_host END,
                     forge_repo = CASE WHEN ?2 != '' THEN ?2 ELSE forge_repo END
                 WHERE path = ?1
                   AND (
                       repository = 0
                       OR (?2 != '' AND (github != ?3 OR forge != ?4 OR forge_host != ?5 OR forge_repo != ?2))
                   )",
                params![path, slug, github, forge, forge_host],
            )?;
        }
        self.branches.extend(seen);
        let event = Event::Projects { projects: projects(&tx, &self.branches, &self.logos)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(Some(event))
    }

    /// Keeps the logo each project's folder was seen to give it, by its path, and tells the projects
    /// again when one differs from what was kept.
    pub(crate) fn logos_seen(&mut self, seen: HashMap<String, String>) -> Result<Option<Event>> {
        if seen == self.logos {
            return Ok(None);
        }
        self.logos = seen;
        let tx = immediate_tx(&mut self.db)?;
        let event = Event::Projects { projects: projects(&tx, &self.branches, &self.logos)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(Some(event))
    }

    /// The branch each session's worktree was last seen on, by `(session_id, created_ms, path, branch)`.
    pub(crate) fn worktree_branches(&self) -> Result<Vec<(SessionId, u64, String, String)>> {
        let mut of = self.db.prepare(
            "SELECT COALESCE(s.public_id, 'w' || s.id), s.created_ms, sp.path, sp.branch
             FROM session_projects sp
             JOIN sessions s ON s.id = sp.session_id
             WHERE sp.origin IS NOT NULL AND sp.branch IS NOT NULL",
        )?;
        let kept = of.query_map([], |row| {
            Ok((SessionId(row.get(0)?), row.get::<_, i64>(1)?.max(0) as u64, row.get(2)?, row.get(3)?))
        })?;
        Ok(kept.collect::<rusqlite::Result<_>>()?)
    }

    /// Worktrees found on another branch than the one kept, switched or renamed in them: each keeps
    /// the branch it is on now (`keep_made = Some(true)` marks a session-created branch, `Some(false)`
    /// marks a pre-existing user branch, and `None` preserves `made` when temporarily on trunk), and
    /// the sessions working in it are told again.
    pub(crate) fn worktree_branches_switched(
        &mut self,
        switched: &[(SessionId, String, String, Option<bool>)],
    ) -> Result<Vec<Event>> {
        let tx = immediate_tx(&mut self.db)?;
        let mut sessions = Vec::new();
        for (session, path, branch, keep_made) in switched {
            let id = row_in(&tx, session)?;
            let updated = tx.execute(
                "UPDATE session_projects
                 SET branch = ?3,
                     made = CASE
                         WHEN ?4 IS NULL THEN made
                         WHEN ?4 != 0 THEN 1
                         ELSE 0
                     END
                 WHERE session_id = ?1 AND path = ?2 AND origin IS NOT NULL",
                params![id, path, branch, *keep_made],
            )?;
            if updated > 0 {
                sessions.push(id);
            }
        }
        sessions.sort_unstable();
        sessions.dedup();
        let told = sessions.into_iter().map(|id| changed(&tx, id)).collect::<Result<Vec<_>>>()?;
        tx.commit()?;
        Ok(told)
    }

    pub(crate) fn remove_project(&mut self, id: &ProjectId) -> Result<Option<Event>> {
        let tx = immediate_tx(&mut self.db)?;
        let row = project_row(id)?;
        let path: Option<String> =
            tx.query_row("SELECT path FROM projects WHERE id = ?1", [row], |r| r.get(0)).optional()?;
        if tx.execute("DELETE FROM projects WHERE id = ?1", [row])? == 0 {
            return Ok(None);
        }
        if let Some(path) = path {
            self.branches.remove(&path);
        }
        let event = Event::Projects { projects: projects(&tx, &self.branches, &self.logos)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(Some(event))
    }

    #[cfg(test)]
    pub(crate) fn start(
        &mut self,
        title: &str,
        says: &str,
        projects: &[Project],
        taken: Taken<'_>,
        from: Option<&Asker>,
    ) -> Result<Event> {
        self.start_with_shared(title, says, projects, taken, from, &[])
    }

    pub(crate) fn start_with_shared(
        &mut self,
        title: &str,
        says: &str,
        projects: &[Project],
        taken: Taken<'_>,
        from: Option<&Asker>,
        shared: &[(usize, Worktree)],
    ) -> Result<Event> {
        let asked_by = from.map(serde_json::to_string).transpose()?;
        self.open_session(
            Opening { shared, title, says, taken, asked: true, asked_by, role: None },
            &chosen_places(projects),
        )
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
        let opening = Opening { shared: &[], title, says, taken, asked: false, asked_by: None, role: None };
        self.open_session(opening, &chosen_places(projects))
    }

    /// Creates a `@provider` sidecar session working in `places`, its parent's own folders (`made = 0`,
    /// so the parent alone clears its worktree); `host::sessions::sidecars` binds it to the parent.
    pub(crate) fn begin_role(
        &mut self,
        title: &str,
        says: &str,
        places: &[Kept],
        taken: Taken<'_>,
        role: &SessionSidecar,
    ) -> Result<Event> {
        let shared: Vec<_> =
            places.iter().map(|place| (place.name.clone(), place.path.display().to_string(), false)).collect();
        let role = Some(serde_json::to_string(role)?);
        self.open_session(Opening { shared: &[], title, says, taken, asked: true, asked_by: None, role }, &shared)
    }

    /// A new session in `places` (name, path, and whether the session made it): asked, it starts
    /// running its first turn; not, it rests as a draft with none.
    fn open_session(&mut self, opening: Opening<'_>, places: &[(String, String, bool)]) -> Result<Event> {
        let Opening { shared, title, says, taken, asked, asked_by, role } = opening;
        let tx = immediate_tx(&mut self.db)?;
        let now = now_ms();
        let agents = push_agent(Vec::new(), taken.agent);
        let kept_agents = (!agents.is_empty()).then(|| serde_json::to_string(&agents)).transpose()?;
        let (state, turns) = if asked { ("running", 1) } else { ("done", 0) };
        let public_id = alloc_public_id(&tx)?;
        let title_settled = role.is_some();
        tx.execute(
            "INSERT INTO sessions (public_id, title, asked, state, says, updated_ms, turns, agent, agents, since_ms, agent_choice, hops, created_ms, asked_by, role_meta, title_settled)
             VALUES (?13, ?1, CASE WHEN ?10 THEN ?1 END, ?11, ?2, ?3, ?12, ?4, ?5, ?3, ?6, ?7, ?3, ?8, ?9, ?14)",
            params![
                title,
                says,
                now,
                taken.agent,
                kept_agents,
                taken.choice,
                taken.hops,
                asked_by,
                role,
                asked,
                state,
                turns,
                public_id.0,
                title_settled,
            ],
        )?;
        let id = tx.last_insert_rowid();
        for (position, (name, path, made)) in places.iter().enumerate() {
            tx.execute(
                "INSERT INTO session_projects (session_id, position, name, path, made) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, position as i64, name, path, made],
            )?;
        }
        for (position, tree) in shared {
            let changed = tx.execute(
                "UPDATE session_projects SET path = ?3, origin = path, branch = ?4, made = 0
                 WHERE session_id = ?1 AND position = ?2 AND path = ?5",
                params![id, *position as i64, tree.at.to_string_lossy(), tree.branch, tree.origin.to_string_lossy()],
            )?;
            if changed != 1 {
                bail!("The worker checkout changed. Refresh the project and retry.")
            }
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Marks an in-place session's repositories as carrying on existing work (such as an open pull
    /// request attached when starting the session) so Icebow never auto-deletes that branch.
    pub(crate) fn keep_carried(&mut self, session: &SessionId) -> Result<()> {
        let id = self.row(session)?;
        self.db.execute("UPDATE session_projects SET made = 0 WHERE session_id = ?1 AND origin IS NULL", [id])?;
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
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let prior: Option<String> =
            tx.query_row("SELECT agents FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten();
        let history = push_agent(agents_from(prior), taken.agent);
        let kept_agents = (!history.is_empty()).then(|| serde_json::to_string(&history)).transpose()?;
        let continues = !matches!(said, Item::Said { .. });
        let place = tx
            .query_row(
                "UPDATE sessions SET state = 'running', settled = 0,
                 settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END,
                 next = NULL, items = items + 1, turns = turns + 1,
                 says = ?2, updated_ms = ?3,
                 since_ms = CASE WHEN ?7 AND since_ms > 0 THEN since_ms ELSE ?3 END,
                 agent = ?4, agents = coalesce(?6, agents), archived = 0,
                 hops = ?5, paused = NULL, stall_warning = NULL,
                 title_settled = CASE WHEN NOT ?7 AND turns > 0 THEN 1 ELSE title_settled END
                 WHERE id = ?1 AND state NOT IN ('running', 'waiting') RETURNING items",
                params![id, says, now_ms(), taken.agent, taken.hops, kept_agents, continues],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        tx.execute(
            "UPDATE session_projects SET branch = ?2, made = 1
             WHERE session_id = ?1 AND origin IS NOT NULL AND branch IS NULL",
            params![id, session.0],
        )?;
        if continues {
            let (turn, raw_handed): (i64, Option<String>) =
                tx.query_row("SELECT turns, handed FROM sessions WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let turn = turn as u64;
            if let Some(mut handed) = raw_handed.and_then(|s| serde_json::from_str::<icebow_proto::Handed>(&s).ok())
                && handed.changed_turn.unwrap_or(1) + 1 == turn
            {
                handed.changed_turn = Some(turn);
                tx.execute(
                    "UPDATE sessions SET handed = ?2 WHERE id = ?1",
                    params![id, serde_json::to_string(&handed)?],
                )?;
            }
        }
        if let Some(queued) = queued {
            let mut held = held_in(&tx, id)?;
            if held.first().and_then(|entry| entry["id"].as_str()) != Some(queued) {
                bail!("That message is no longer next in the queue.")
            }
            let turn: i64 = tx.query_row("SELECT turns FROM sessions WHERE id = ?1", [id], |r| r.get(0))?;
            let Item::Said { delivery, .. } = &mut said else { bail!("Only a message can leave the queue.") };
            *delivery = Some(icebow_proto::Delivery { held: queued.to_owned(), turn: turn as u64 });
            held.remove(0);
            write_held(&tx, id, &held)?;
        }
        let timed = put(&tx, id, place, &said)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    pub(crate) fn begin_compact(
        &mut self,
        session: &SessionId,
        item: &Item,
        says: &str,
        taken: Taken<'_>,
        queued: Option<&str>,
    ) -> Result<Option<(Timed, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let prior: Option<String> =
            tx.query_row("SELECT agents FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten();
        let history = push_agent(agents_from(prior), taken.agent);
        let kept_agents = (!history.is_empty()).then(|| serde_json::to_string(&history)).transpose()?;
        let place = tx
            .query_row(
                "UPDATE sessions SET state = 'running', settled = 0,
                 settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END,
                 next = NULL, items = items + 1, turns = turns + 1,
                 says = ?2, updated_ms = ?3, since_ms = ?3, agent = ?4, agents = coalesce(?6, agents), archived = 0,
                 hops = ?5, paused = NULL, recovery = NULL, stall_warning = NULL, title_settled = 1
                 WHERE id = ?1 AND state NOT IN ('running', 'waiting') RETURNING items",
                params![id, says, now_ms(), taken.agent, taken.hops, kept_agents],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        tx.execute(
            "UPDATE session_projects SET branch = ?2, made = 1
             WHERE session_id = ?1 AND origin IS NOT NULL AND branch IS NULL",
            params![id, session.0],
        )?;
        if let Some(queued) = queued {
            let mut held = held_in(&tx, id)?;
            if held.first().and_then(|entry| entry["id"].as_str()) != Some(queued) {
                bail!("That message is no longer next in the queue.")
            }
            held.remove(0);
            write_held(&tx, id, &held)?;
        }
        let timed = put(&tx, id, place, item)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    pub(crate) fn hold(&mut self, session: &SessionId, text: &str, sent: Value) -> Result<Option<(String, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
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
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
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

    fn next_held_where(&self, session: &SessionId, state_clause: &str) -> Result<Option<Value>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let sql = format!("SELECT held FROM sessions WHERE id = ?1 AND {state_clause}");
        let held: Option<String> = self.db.query_row(&sql, [id], |row| row.get(0)).optional()?.flatten();
        Ok(held_from(held).into_iter().next())
    }

    pub(crate) fn next_held(&self, session: &SessionId) -> Result<Option<Value>> {
        self.next_held_where(session, "state NOT IN ('running', 'waiting')")
    }

    pub(crate) fn next_held_running(&self, session: &SessionId) -> Result<Option<Value>> {
        self.next_held_where(session, "state = 'running'")
    }

    pub(crate) fn held_error(
        &mut self,
        session: &SessionId,
        message: &Value,
        begun: Option<Begun>,
        why: &str,
    ) -> Result<Option<(Option<Timed>, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let mut held = held_in(&tx, id)?;
        let mut rewound = None;
        if let Some(begun) = begun {
            // Its turn began, but the agent never heard it: the turn is undone and the message waits again.
            let turns: i64 = tx.query_row("SELECT turns FROM sessions WHERE id = ?1", [id], |row| row.get(0))?;
            if turns as u64 == begun.turn {
                tx.execute(
                    "UPDATE sessions
                     SET state = 'stopped',
                         says = ?2,
                         updated_ms = ?3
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
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare("SELECT path FROM session_projects WHERE session_id = ?1 ORDER BY position")?;
        let paths = of.query_map([id], |row| row.get::<_, String>(0))?;
        Ok(paths.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().map(PathBuf::from).collect())
    }

    /// `(worktree, origin)` pairs for repositories of `session` that run in a worktree.
    pub(crate) fn worktree_origins(&self, session: &SessionId) -> Result<Vec<(PathBuf, PathBuf)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare(
            "SELECT path, origin FROM session_projects WHERE session_id = ?1 AND origin IS NOT NULL ORDER BY position",
        )?;
        let pairs = of.query_map([id], |row| {
            Ok((PathBuf::from(row.get::<_, String>(0)?), PathBuf::from(row.get::<_, String>(1)?)))
        })?;
        Ok(pairs.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Attaches an existing host project in-place (`origin = NULL, made = 0`) as a context
    /// repository on `session`. Returns `None` if already attached.
    pub(crate) fn add_session_project(
        &mut self,
        session: &SessionId,
        project: &ProjectId,
    ) -> Result<Option<(String, PathBuf, Event)>> {
        let Some(id) = self.lookup_row(session)? else { bail!("That session is no longer on this host.") };
        let project_id = project_row(project)?;
        let tx = immediate_tx(&mut self.db)?;
        let archived: Option<bool> =
            tx.query_row("SELECT archived != 0 FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        let Some(archived) = archived else { bail!("That session is no longer on this host.") };
        if archived {
            bail!("Archived sessions cannot change folders.")
        }
        let Some((name, path)): Option<(String, String)> = tx
            .query_row("SELECT name, path FROM projects WHERE id = ?1", [project_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?
        else {
            bail!("That project is no longer on this host.")
        };
        let target = PathBuf::from(&path);
        {
            let mut existing =
                tx.prepare("SELECT COALESCE(origin, path) FROM session_projects WHERE session_id = ?1")?;
            let roots = existing.query_map([id], |r| r.get::<_, String>(0))?;
            for root in roots {
                if crate::projects::matches_checkout(Path::new(&root?), &target) {
                    return Ok(None);
                }
            }
        }
        append_place(&tx, id, &name, &path)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((name, target, event)))
    }

    /// Records folders `session` came to work in after it began, leaving out those it already has.
    /// Returns `None` if there was nothing to add.
    pub(crate) fn add_session_places(&mut self, session: &SessionId, places: &[Kept]) -> Result<Option<Event>> {
        let known = self.places(session)?;
        let fresh: Vec<&Kept> =
            places.iter().filter(|place| !known.iter().any(|kept| kept.path == place.path)).collect();
        if fresh.is_empty() {
            return Ok(None);
        }
        let id = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
        for place in fresh {
            append_place(&tx, id, &place.name, &place.path.to_string_lossy())?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Removes an attached project from `session`. Returns `None` if the project is not attached.
    /// When the removed entry was backed by a session worktree unused by any other active session,
    /// returns that [`Worktree`] alongside whether the session is currently mid-turn so the caller
    /// can safely tidy a clean worktree once idle.
    pub(crate) fn remove_session_project(
        &mut self,
        session: &SessionId,
        project: &ProjectId,
    ) -> Result<Option<RemovedSessionProject>> {
        let Some(id) = self.lookup_row(session)? else { bail!("That session is no longer on this host.") };
        let project_id = project_row(project)?;
        let tx = immediate_tx(&mut self.db)?;
        let meta: Option<(bool, String)> = tx
            .query_row("SELECT archived != 0, state FROM sessions WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((archived, state)) = meta else { bail!("That session is no longer on this host.") };
        if archived {
            bail!("Archived sessions cannot change folders.")
        }
        let Some(project_path): Option<String> =
            tx.query_row("SELECT path FROM projects WHERE id = ?1", [project_id], |r| r.get(0)).optional()?
        else {
            bail!("That project is no longer on this host.")
        };
        let target = PathBuf::from(&project_path);
        let matched = {
            let mut stmt = tx.prepare(
                "SELECT position, name, path, origin, branch, made FROM session_projects
                 WHERE session_id = ?1 ORDER BY position",
            )?;
            let rows = stmt.query_map([id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            })?;
            let mut found = None;
            for entry in rows {
                let (position, name, path, origin, branch, made) = entry?;
                let root = origin.as_deref().unwrap_or(&path);
                if crate::projects::matches_checkout(Path::new(root), &target) {
                    found = Some((position, name, PathBuf::from(path), origin, branch, made));
                    break;
                }
            }
            found
        };
        let Some((position, name, path, origin, branch, made)) = matched else {
            return Ok(None);
        };
        let worktree = match origin {
            Some(origin_path) => {
                let shared_elsewhere: bool = tx.query_row(
                    "SELECT EXISTS(
                        SELECT 1 FROM session_projects AS other
                        JOIN sessions ON sessions.id = other.session_id
                        WHERE other.path = ?1 AND other.session_id != ?2
                          AND sessions.settled = 0 AND sessions.archived = 0
                    )",
                    params![path.to_string_lossy().as_ref(), id],
                    |r| r.get::<_, i64>(0),
                )? != 0;
                (!shared_elsewhere).then(|| Worktree {
                    at: path.clone(),
                    origin: PathBuf::from(origin_path),
                    branch: branch.unwrap_or_else(|| session.0.clone()),
                    made,
                })
            }
            None => None,
        };
        tx.execute("DELETE FROM session_projects WHERE session_id = ?1 AND position = ?2", params![id, position])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        let active_turn = matches!(state_named(&state), SessionState::Running | SessionState::Waiting);
        Ok(Some(RemovedSessionProject { name, path, worktree, active_turn, event }))
    }

    pub(crate) fn work_apart(&mut self, session: &SessionId, position: u32, worktree: &Worktree) -> Result<Event> {
        let id = self.row(session)?;
        let tx = immediate_tx(&mut self.db)?;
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
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare(
            "SELECT path, origin, COALESCE(branch, ?2), CASE WHEN branch IS NULL THEN 1 ELSE made END
             FROM session_projects
             WHERE session_id = ?1 AND origin IS NOT NULL
             ORDER BY position",
        )?;
        let found = of.query_map(params![id, session.0], worktree_from_row)?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn worktree_for_checkout(&self, checkout: &Path) -> Result<Option<Worktree>> {
        let mut stmt = self.db.prepare(
            "SELECT path, origin, branch, made FROM session_projects
             WHERE origin IS NOT NULL AND branch IS NOT NULL
             ORDER BY session_id DESC",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let worktree = worktree_from_row(r)?;
            if crate::projects::matches_checkout(&worktree.at, checkout) {
                return Ok(Some(worktree));
            }
        }
        Ok(None)
    }

    pub(crate) fn origin_repositories(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut stmt = self.db.prepare(
            "SELECT COALESCE(origin, path) FROM session_projects
             WHERE session_id = ?1 ORDER BY position",
        )?;
        let mut out = Vec::new();
        for raw in stmt.query_map([id], |r| r.get::<_, String>(0))? {
            let path = PathBuf::from(raw?);
            if crate::files::is_repository(&path) && !out.contains(&path) {
                out.push(path);
            }
        }
        Ok(out)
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
        let Some(id) = self.lookup_row(session)? else { return Ok(false) };
        Ok(self
            .db
            .query_row("SELECT settled != 0 OR archived != 0 FROM sessions WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .unwrap_or(false))
    }

    /// Reads tables kept apart from the session timeline, as of one moment.
    pub(crate) fn read<T>(&self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let tx = self.db.unchecked_transaction()?;
        f(&tx)
    }

    /// Changes tables kept apart from the session timeline in one transaction, committed only
    /// when `f` succeeds.
    pub(crate) fn write<T>(&mut self, f: impl FnOnce(&Transaction<'_>) -> Result<T>) -> Result<T> {
        let tx = immediate_tx(&mut self.db)?;
        let out = f(&tx)?;
        tx.commit()?;
        Ok(out)
    }

    pub(crate) fn paused_sessions(&self, name: Option<&str>) -> Result<Vec<(SessionId, icebow_proto::Paused)>> {
        query_paused_sessions(&self.db, name)
    }

    pub(crate) fn set_paused(&mut self, session: &SessionId, paused: Option<&icebow_proto::Paused>) -> Result<Event> {
        let id = self.row(session)?;
        let raw = paused.map(serde_json::to_string).transpose()?;
        self.write(|tx| {
            tx.execute("UPDATE sessions SET paused = ?2 WHERE id = ?1", params![id, raw])?;
            changed(tx, id)
        })
    }

    pub(crate) fn switch_resting_agent(
        &mut self,
        session: &SessionId,
        name: &str,
        choice: &str,
        recovery: Option<&icebow_proto::Recovery>,
    ) -> Result<bool> {
        let Some(id) = self.lookup_row(session)? else { return Ok(false) };
        update_resting_agent(&self.db, id, name, choice, recovery)
    }
}

pub(super) fn immediate_tx(db: &mut Connection) -> Result<Transaction<'_>> {
    Ok(db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?)
}

fn worktree_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Worktree> {
    Ok(Worktree {
        at: PathBuf::from(row.get::<_, String>(0)?),
        origin: PathBuf::from(row.get::<_, String>(1)?),
        branch: row.get(2)?,
        made: row.get(3)?,
    })
}

fn query_paused_sessions(db: &Connection, name: Option<&str>) -> Result<Vec<(SessionId, icebow_proto::Paused)>> {
    let mut asked = db.prepare(
        "SELECT COALESCE(public_id, 'w' || id), paused FROM sessions WHERE paused IS NOT NULL AND archived = 0 ORDER BY updated_ms",
    )?;
    let rows = asked.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    let read = rows.filter_map(parse_paused_row);
    Ok(read.filter(|(_, paused)| name.is_none_or(|n| paused.name == n)).collect())
}

fn parse_paused_row(found: rusqlite::Result<(String, String)>) -> Option<(SessionId, icebow_proto::Paused)> {
    let (id, paused) = found.ok()?;
    Some((SessionId(id), serde_json::from_str(&paused).ok()?))
}

/// Gives a session at rest another agent, with nothing left of the one before: a session stopped only
/// until the new agent goes on keeps that `recovery` throughout, so no one sees it stopped for good.
fn update_resting_agent(
    db: &Connection,
    id: i64,
    name: &str,
    choice: &str,
    recovery: Option<&icebow_proto::Recovery>,
) -> Result<bool> {
    let recovery = recovery.map(serde_json::to_string).transpose()?;
    let switched = db.execute(
        "UPDATE sessions SET agent = ?2, agent_choice = ?3, agent_session = NULL, forks = 0, context_usage = NULL,
             paused = NULL, recovery = ?4, stall_warning = NULL
         WHERE id = ?1 AND state NOT IN ('running', 'waiting')",
        params![id, name, choice, recovery],
    )?;
    Ok(switched > 0)
}
