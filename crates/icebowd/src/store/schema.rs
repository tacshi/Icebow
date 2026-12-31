use std::collections::BTreeMap;

use anyhow::Result;
use icebow_proto::{Schedule, SessionSchedule, SyncedText, options_by_present_names};
use rusqlite::{OptionalExtension, Transaction, params};

use super::team;

pub(super) const CURRENT_SCHEMA_VERSION: i64 = 13;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE IF NOT EXISTS sessions (
    id INTEGER PRIMARY KEY,
    public_id TEXT,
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
    pinned INTEGER NOT NULL DEFAULT 0,
    context_usage TEXT,
    draft TEXT,
    -- JSON-encoded Recovery while Icebow retries a turn that stopped by itself.
    recovery TEXT,
    -- JSON-encoded StallWarning while a running turn has gone unusually quiet.
    stall_warning TEXT,
    -- JSON-encoded PrepareFailure when fetching a managed repository or creating its worktree failed.
    prepare_failure TEXT,
    -- JSON-encoded GitWork describing unshipped local git state observed when a turn ended.
    git_work TEXT,
    -- Whether the session's title is already settled (from an accepted agent title, an explicit
    -- title, a follow-up message, or a bound sidecar) so later agent updates do not replace it.
    title_settled INTEGER NOT NULL DEFAULT 0,
    -- JSON-encoded SessionSchedule when this session was started by a schedule.
    schedule_meta TEXT,
    -- JSON-encoded Asker when this detached top-level session was started by another agent.
    started_by TEXT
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
    -- The message that began the turn: none for one that went on by itself.
    said INTEGER,
    -- What is left of `after` once a person took some of it away again.
    shown TEXT,
    PRIMARY KEY (session_id, turn, position)
);
CREATE TABLE IF NOT EXISTS projects (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    path TEXT NOT NULL UNIQUE,
    repository INTEGER NOT NULL,
    github INTEGER NOT NULL DEFAULT 0,
    added_ms INTEGER NOT NULL DEFAULT 0,
    managed INTEGER NOT NULL DEFAULT 0,
    forge TEXT NOT NULL DEFAULT '',
    forge_host TEXT NOT NULL DEFAULT '',
    forge_repo TEXT NOT NULL DEFAULT ''
);
CREATE TABLE IF NOT EXISTS session_pending_prepare (
    session_id INTEGER PRIMARY KEY,
    repos_json TEXT NOT NULL DEFAULT '[]',
    branching_json TEXT NOT NULL,
    preferred_base TEXT,
    prompt_json TEXT NOT NULL
);
-- What an agent is left to be told with its next words, as a command it was asked is said alone: a
-- sidecar's news of its main session, and whether what came before in the session waits too.
-- It goes with its session, whose row a later one may get.
CREATE TABLE IF NOT EXISTS session_untold (
    session_id INTEGER PRIMARY KEY REFERENCES sessions (id) ON DELETE CASCADE,
    text TEXT NOT NULL DEFAULT '',
    before_waits INTEGER NOT NULL DEFAULT 0
);
-- Mid-turn human messages steered into a running turn that have not yet been answered, so a stop,
-- crash, restart, or follow-up after stopping never loses them from the agent's context.
CREATE TABLE IF NOT EXISTS session_steers (
    session_id INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    saw_step_done INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, seq)
);
-- The projects an agent's session knows of, as a JSON list of their folders, from each place in the
-- conversation where it was told: 0 is as its session was opened. Going back takes out what it was
-- told since.
CREATE TABLE IF NOT EXISTS session_told_projects (
    session_id INTEGER NOT NULL REFERENCES sessions (id) ON DELETE CASCADE,
    seq INTEGER NOT NULL,
    folders TEXT NOT NULL,
    PRIMARY KEY (session_id, seq)
);
-- A session's move to or from another computer, the last one: how far it is, as it is told
-- (`SessionMove`), what was asked, how the session was here as it left, and the parcel it last came in.
CREATE TABLE IF NOT EXISTS session_moves (
    session_id INTEGER PRIMARY KEY REFERENCES sessions (id) ON DELETE CASCADE,
    stage TEXT NOT NULL,
    told TEXT NOT NULL,
    asked TEXT,
    left_as TEXT,
    parcel TEXT
);
-- The sessions on their way to another computer, in which nothing new begins meanwhile.
CREATE VIEW IF NOT EXISTS moving AS SELECT session_id FROM session_moves
    WHERE stage IN ('fetching', 'packing', 'sending', 'setting_up', 'starting');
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
    label TEXT,
    why TEXT NOT NULL,
    since_ms INTEGER NOT NULL
);
-- A claim lasts as long as its session's turn: however the turn ends, what it held is let go.
CREATE TRIGGER IF NOT EXISTS claims_end_with_the_turn AFTER UPDATE OF state ON sessions
WHEN NEW.state IN ('done', 'stopped')
BEGIN
    DELETE FROM claims WHERE session_id = NEW.id;
END;
-- What was said, and what took some of it back: found by its first letters, as each item is kept with
-- its kind first. What agents did, most of what is kept, stays out (`store::words`).
CREATE INDEX IF NOT EXISTS said_items ON items (session_id, seq)
    WHERE substr(body, 1, 12) IN ('{\"item\":\"mes', '{\"item\":\"sai', '{\"item\":\"rew');
CREATE INDEX IF NOT EXISTS sessions_by_beginning ON sessions (created_ms);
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
    parent_seen_seq INTEGER NOT NULL DEFAULT 0,
    context_mode TEXT NOT NULL DEFAULT 'auto',
    last_diff_hash TEXT NOT NULL DEFAULT '',
    remote_host TEXT NOT NULL DEFAULT '',
    remote_child_id TEXT NOT NULL DEFAULT '',
    remote_computer TEXT NOT NULL DEFAULT '',
    report_turn INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (parent_session_id, role)
);
CREATE TABLE IF NOT EXISTS session_github_links (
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
-- A session brought in from an agent's own app: how much said there was brought, how many turns
-- it had then and when its app last wrote to it, to bring what its app adds later while Icebow has
-- not taken it up.
CREATE TABLE IF NOT EXISTS brought (
    session_id INTEGER PRIMARY KEY, said INTEGER NOT NULL, turns INTEGER NOT NULL, touched_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS pr_reviews (
    forge TEXT NOT NULL DEFAULT 'github',
    forge_host TEXT NOT NULL DEFAULT '',
    repo TEXT NOT NULL,
    number INTEGER NOT NULL,
    head_sha TEXT NOT NULL,
    session_id INTEGER NOT NULL,
    reviewed_ms INTEGER NOT NULL,
    PRIMARY KEY (forge, forge_host, repo, number)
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
    display TEXT NOT NULL DEFAULT 'stage',
    height INTEGER,
    mcp_app TEXT,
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
CREATE INDEX IF NOT EXISTS canvas_events_by_canvas ON canvas_events (scope, producer, canvas_id, seq);
CREATE TABLE IF NOT EXISTS push_tokens (
    device TEXT PRIMARY KEY,
    token TEXT NOT NULL,
    sandbox INTEGER NOT NULL,
    key TEXT,
    kind TEXT NOT NULL DEFAULT 'apns',
    given_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS plugin_outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    event TEXT NOT NULL,
    session_id TEXT,
    payload TEXT NOT NULL DEFAULT '{}',
    at_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS plugin_cursors (
    plugin TEXT PRIMARY KEY,
    last_seq INTEGER NOT NULL DEFAULT 0,
    failed_seq INTEGER NOT NULL DEFAULT 0,
    failed_attempts INTEGER NOT NULL DEFAULT 0,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS session_plugin_origins (
    session_id TEXT PRIMARY KEY,
    plugin TEXT NOT NULL,
    meta TEXT,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS session_plugin_links (
    session_id INTEGER NOT NULL,
    plugin TEXT NOT NULL,
    item_id TEXT NOT NULL,
    kind_label TEXT NOT NULL DEFAULT '',
    title TEXT NOT NULL,
    url TEXT NOT NULL DEFAULT '',
    canvas TEXT NOT NULL DEFAULT '',
    linked_ms INTEGER NOT NULL,
    PRIMARY KEY (session_id, plugin, item_id)
);
CREATE TABLE IF NOT EXISTS plugin_schedules (
    plugin TEXT NOT NULL,
    schedule_id TEXT NOT NULL,
    spec TEXT NOT NULL,
    declarative INTEGER NOT NULL DEFAULT 0,
    next_run_ms INTEGER NOT NULL,
    last_run_ms INTEGER NOT NULL DEFAULT 0,
    last_status TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (plugin, schedule_id)
);
CREATE TABLE IF NOT EXISTS teams (
    root_session_id INTEGER PRIMARY KEY,
    root_seen_seq INTEGER NOT NULL DEFAULT 0,
    auto_wakes INTEGER NOT NULL DEFAULT 0,
    planned INTEGER NOT NULL DEFAULT 0,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS team_members (
    root_session_id INTEGER NOT NULL,
    member_key TEXT NOT NULL,
    parent_session_id TEXT NOT NULL DEFAULT '',
    member_session_id INTEGER REFERENCES sessions(id) ON DELETE SET NULL,
    remote_host TEXT NOT NULL DEFAULT '',
    remote_session_id TEXT NOT NULL DEFAULT '',
    remote_computer TEXT NOT NULL DEFAULT '',
    remote_title TEXT NOT NULL DEFAULT '',
    remote_agent_id TEXT NOT NULL DEFAULT '',
    remote_agent_name TEXT NOT NULL DEFAULT '',
    remote_model TEXT NOT NULL DEFAULT '',
    remote_effort TEXT NOT NULL DEFAULT '',
    remote_branch TEXT NOT NULL DEFAULT '',
    remote_state TEXT NOT NULL DEFAULT 'working',
    remote_activity TEXT NOT NULL DEFAULT '',
    remote_tasks TEXT NOT NULL DEFAULT '[]',
    remote_request_title TEXT,
    remote_sync_seq INTEGER NOT NULL DEFAULT 0,
    last_seen_seq INTEGER NOT NULL DEFAULT 0,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    PRIMARY KEY (root_session_id, member_key)
);
CREATE INDEX IF NOT EXISTS team_members_by_session ON team_members (member_session_id);
CREATE TABLE IF NOT EXISTS team_posts (
    root_session_id INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    author TEXT NOT NULL,
    author_title TEXT NOT NULL DEFAULT '',
    mentions_json TEXT NOT NULL DEFAULT '[]',
    body TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (root_session_id, seq)
);
CREATE TABLE IF NOT EXISTS team_tasks (
    root_session_id INTEGER NOT NULL,
    id INTEGER NOT NULL,
    title TEXT NOT NULL,
    details TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'todo',
    owner TEXT NOT NULL DEFAULT '',
    after_json TEXT NOT NULL DEFAULT '[]',
    added_by TEXT NOT NULL DEFAULT '',
    updated_ms INTEGER NOT NULL,
    PRIMARY KEY (root_session_id, id)
);
CREATE TABLE IF NOT EXISTS schedule_runs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    schedule_id TEXT NOT NULL,
    session_id TEXT,
    begun_ms INTEGER NOT NULL,
    ended_ms INTEGER,
    outcome TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    summary TEXT NOT NULL DEFAULT '',
    commit_sha TEXT NOT NULL DEFAULT '',
    quiet_reported INTEGER,
    taken_over INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS schedule_runs_by_schedule ON schedule_runs (schedule_id, begun_ms DESC, id DESC);
CREATE INDEX IF NOT EXISTS schedule_runs_by_session ON schedule_runs (session_id);
CREATE TABLE IF NOT EXISTS plugin_webhook_queue (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    plugin TEXT NOT NULL,
    webhook_id TEXT NOT NULL,
    delivery_id TEXT NOT NULL,
    headers_json TEXT NOT NULL,
    body BLOB NOT NULL,
    received_ms INTEGER NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_try_ms INTEGER NOT NULL DEFAULT 0,
    queued_ms INTEGER NOT NULL,
    UNIQUE (plugin, delivery_id)
);
CREATE INDEX IF NOT EXISTS plugin_webhook_queue_due ON plugin_webhook_queue (next_try_ms, seq);
CREATE TABLE IF NOT EXISTS plugin_webhook_seen (
    plugin TEXT NOT NULL,
    delivery_id TEXT NOT NULL,
    seen_ms INTEGER NOT NULL,
    PRIMARY KEY (plugin, delivery_id)
);
CREATE INDEX IF NOT EXISTS plugin_webhook_seen_age ON plugin_webhook_seen (seen_ms);";

/// Calls agy by the name it goes by now wherever its earlier one, Antigravity, was kept to be matched
/// or shown: sessions and their sidecars, team members, and what it offers. What was said in a session
/// stays as it was said, and `migrate_agy_options` moves what a person chose for it.
const CALL_AGY_BY_ITS_NAME: &str = r#"
UPDATE sessions SET agent = 'agy' WHERE agent = 'Antigravity';
UPDATE sessions SET agents = replace(agents, '"Antigravity"', '"agy"') WHERE agents IS NOT NULL;
UPDATE sessions SET paused = replace(paused, '"name":"Antigravity"', '"name":"agy"') WHERE paused IS NOT NULL;
UPDATE sessions SET title = 'agy (@agy)' WHERE title = 'Antigravity (@antigravity)' AND role_meta IS NOT NULL;
UPDATE sessions SET role_meta = replace(replace(role_meta,
    '"handle":"antigravity"', '"handle":"agy"'), '"label":"Antigravity"', '"label":"agy"')
    WHERE role_meta IS NOT NULL;
UPDATE team_members SET remote_agent_name = 'agy' WHERE remote_agent_name = 'Antigravity';
UPDATE OR IGNORE settings SET key = replace(key, ':Antigravity', ':agy')
    WHERE key IN ('offers:Antigravity', 'commands:Antigravity', 'logins:Antigravity');
DELETE FROM settings WHERE key IN ('offers:Antigravity', 'commands:Antigravity', 'logins:Antigravity');
"#;

/// Runs all legacy column guards followed by versioned schema migrations inside `tx`.
pub(super) fn migrate_all(tx: &Transaction<'_>) -> Result<()> {
    migrate_sessions_public_id(tx)?;
    migrate_canvases_inline_and_mcp_app(tx)?;
    migrate_session_roles_remote(tx)?;
    migrate_sessions_team(tx)?;
    migrate_push_tokens_kind(tx)?;
    migrate_session_steers_step_done(tx)?;
    migrate(tx)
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

fn migrate_session_steers_step_done(tx: &Transaction<'_>) -> Result<()> {
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('session_steers') WHERE name = 'saw_step_done')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        tx.execute("ALTER TABLE session_steers ADD COLUMN saw_step_done INTEGER NOT NULL DEFAULT 0", [])?;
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

/// Copies historical scheduled-session provenance from `schedule_runs` (enriched from live
/// `settings['schedule/...']` entries when present) into `sessions.schedule_meta` once so older
/// scheduled sessions keep their badge even after the schedule is deleted or its runs are pruned.
fn backfill_schedule_meta(tx: &Transaction<'_>) -> Result<()> {
    let mut schedules: BTreeMap<String, Schedule> = BTreeMap::new();
    {
        let mut stmt = tx.prepare("SELECT key, value FROM settings WHERE substr(key, 1, 9) = 'schedule/'")?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        for row in rows {
            let (key, value) = row?;
            if let Ok(sched) = serde_json::from_str::<Schedule>(&value) {
                let id = if !sched.id.is_empty() {
                    sched.id.clone()
                } else {
                    key.strip_prefix("schedule/").unwrap_or_default().to_owned()
                };
                if !id.is_empty() {
                    schedules.insert(id, sched);
                }
            }
        }
    }

    let linked: Vec<(i64, String)> = {
        let mut stmt = tx.prepare(
            "SELECT s.id, (
                 SELECT r.schedule_id FROM schedule_runs r
                 WHERE r.session_id = COALESCE(s.public_id, 'w' || s.id)
                 ORDER BY r.id DESC LIMIT 1
             )
             FROM sessions s
             WHERE s.schedule_meta IS NULL
               AND COALESCE(s.public_id, 'w' || s.id) IN (
                   SELECT DISTINCT session_id FROM schedule_runs
                   WHERE session_id IS NOT NULL AND session_id != ''
               )",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    let mut update = tx.prepare("UPDATE sessions SET schedule_meta = ?1 WHERE id = ?2")?;
    for (row_id, schedule_id) in linked {
        let meta = match schedules.get(&schedule_id) {
            Some(live) => SessionSchedule {
                id: schedule_id,
                title: live.title.trim().to_owned(),
                when: Some(live.when.clone()),
                plugin: live.plugin.as_ref().map(|keeper| keeper.plugin.clone()),
            },
            None => SessionSchedule { id: schedule_id, title: String::new(), when: None, plugin: None },
        };
        update.execute(params![serde_json::to_string(&meta)?, row_id])?;
    }
    Ok(())
}

fn table_has_column(tx: &Transaction<'_>, table: &str, column: &str) -> rusqlite::Result<bool> {
    let pragma = match table {
        "session_github_links" => "PRAGMA table_info(session_github_links)",
        "pr_reviews" => "PRAGMA table_info(pr_reviews)",
        "projects" => "PRAGMA table_info(projects)",
        "sessions" => "PRAGMA table_info(sessions)",
        "turns" => "PRAGMA table_info(turns)",
        "session_plugin_origins" => "PRAGMA table_info(session_plugin_origins)",
        "claims" => "PRAGMA table_info(claims)",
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

    if version < 9 && !table_has_column(tx, "claims", "label")? {
        tx.execute("ALTER TABLE claims ADD COLUMN label TEXT", [])?;
    }

    if version < 10 {
        if !table_has_column(tx, "sessions", "schedule_meta")? {
            tx.execute("ALTER TABLE sessions ADD COLUMN schedule_meta TEXT", [])?;
        }
        backfill_schedule_meta(tx)?;
    }

    if version < 11 {
        // An agent that was there before is taken to know of the projects its session has.
        tx.execute(
            "INSERT OR IGNORE INTO session_told_projects (session_id, seq, folders)
             SELECT id, 0, (SELECT json_group_array(path) FROM session_projects WHERE session_id = sessions.id)
             FROM sessions WHERE agent_session IS NOT NULL",
            [],
        )?;
    }

    if version < 12 && !table_has_column(tx, "sessions", "started_by")? {
        tx.execute("ALTER TABLE sessions ADD COLUMN started_by TEXT", [])?;
    }

    if version < 13 {
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS plugin_webhook_queue (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                plugin TEXT NOT NULL,
                webhook_id TEXT NOT NULL,
                delivery_id TEXT NOT NULL,
                headers_json TEXT NOT NULL,
                body BLOB NOT NULL,
                received_ms INTEGER NOT NULL,
                attempts INTEGER NOT NULL DEFAULT 0,
                next_try_ms INTEGER NOT NULL DEFAULT 0,
                queued_ms INTEGER NOT NULL,
                UNIQUE (plugin, delivery_id)
            );
            CREATE INDEX IF NOT EXISTS plugin_webhook_queue_due ON plugin_webhook_queue (next_try_ms, seq);
            CREATE TABLE IF NOT EXISTS plugin_webhook_seen (
                plugin TEXT NOT NULL,
                delivery_id TEXT NOT NULL,
                seen_ms INTEGER NOT NULL,
                PRIMARY KEY (plugin, delivery_id)
            );
            CREATE INDEX IF NOT EXISTS plugin_webhook_seen_age ON plugin_webhook_seen (seen_ms);",
        )?;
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
