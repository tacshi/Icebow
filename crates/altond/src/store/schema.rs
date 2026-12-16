use rusqlite::Transaction;

pub(super) const SCHEMA: &str = "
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
    pinned INTEGER NOT NULL DEFAULT 0,
    context_usage TEXT,
    draft TEXT,
    -- JSON-encoded Recovery while Alton retries a turn that stopped by itself.
    recovery TEXT,
    -- JSON-encoded StallWarning while a running turn has gone unusually quiet.
    stall_warning TEXT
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
    parent_seen_seq INTEGER NOT NULL DEFAULT 0,
    context_mode TEXT NOT NULL DEFAULT 'auto',
    last_diff_hash TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (parent_session_id, role)
);
CREATE TABLE IF NOT EXISTS session_github_links (
    session_id INTEGER NOT NULL, kind TEXT NOT NULL, repo TEXT NOT NULL, number INTEGER NOT NULL,
    title TEXT NOT NULL, url TEXT NOT NULL, state TEXT NOT NULL, head_sha TEXT,
    draft INTEGER NOT NULL DEFAULT 0, linked_ms INTEGER NOT NULL, linked_turn INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (session_id, kind, repo, number)
);
CREATE INDEX IF NOT EXISTS session_github_links_by_item ON session_github_links (repo, kind, number);
-- A session brought in from an agent's own app: how much said there was brought, how many turns
-- it had then and when its app last wrote to it, to bring what its app adds later while Alton has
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
CREATE INDEX IF NOT EXISTS canvas_events_by_canvas ON canvas_events (scope, producer, canvas_id, seq);
CREATE TABLE IF NOT EXISTS push_tokens (
    device TEXT PRIMARY KEY,
    token TEXT NOT NULL,
    sandbox INTEGER NOT NULL,
    key TEXT,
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
);";

const COLUMN_MIGRATIONS: &[(&str, &str, &str)] = &[
    ("plugin_cursors", "failed_seq", "INTEGER NOT NULL DEFAULT 0"),
    ("plugin_cursors", "failed_attempts", "INTEGER NOT NULL DEFAULT 0"),
    ("sessions", "context_usage", "TEXT"),
    ("sessions", "draft", "TEXT"),
    ("sessions", "recovery", "TEXT"),
    ("sessions", "stall_warning", "TEXT"),
    ("session_github_links", "linked_turn", "INTEGER NOT NULL DEFAULT 0"),
    ("session_roles", "parent_seen_seq", "INTEGER NOT NULL DEFAULT 0"),
    ("session_roles", "context_mode", "TEXT NOT NULL DEFAULT 'auto'"),
    ("session_roles", "last_diff_hash", "TEXT NOT NULL DEFAULT ''"),
];

pub(super) fn migrate(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(
        "DROP INDEX IF EXISTS goals_by_project;
         DROP TABLE IF EXISTS goals;",
    )?;
    for &(table, column, definition) in COLUMN_MIGRATIONS {
        if !has_column(tx, table, column)? {
            tx.execute(&format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"), [])?;
        }
    }
    Ok(())
}

fn has_column(tx: &Transaction<'_>, table: &str, column: &str) -> rusqlite::Result<bool> {
    let mut stmt = tx.prepare(&format!("PRAGMA table_info({table})"))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if row.get::<_, String>(1)? == column {
            return Ok(true);
        }
    }
    Ok(false)
}
