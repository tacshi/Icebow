//! What the database is made of, and where it keeps something of a session.

use icebow_proto::SessionId;

pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value INTEGER NOT NULL);
-- The row of a session or project that is gone is no other's: what is kept elsewhere by it would be
-- taken for that other's.
CREATE TABLE IF NOT EXISTS sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    public_id TEXT NOT NULL,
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
    started_by TEXT,
    -- JSON-encoded SessionTeam while this session leads a team, or is a member of one.
    team_meta TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS sessions_by_public_id ON sessions (public_id);
CREATE INDEX IF NOT EXISTS sessions_by_beginning ON sessions (created_ms);
CREATE INDEX IF NOT EXISTS sessions_by_last_move ON sessions (archived, updated_ms DESC, id DESC);
CREATE INDEX IF NOT EXISTS sessions_by_settling ON sessions (archived, settled);
-- Those with a turn under way, which are few of all that are kept.
CREATE INDEX IF NOT EXISTS sessions_going ON sessions (state) WHERE state IN ('running', 'waiting');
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
CREATE INDEX IF NOT EXISTS turns_by_path ON turns (path);
CREATE INDEX IF NOT EXISTS turns_by_head ON turns (head) WHERE head IS NOT NULL;
CREATE TABLE IF NOT EXISTS projects (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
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
CREATE TABLE IF NOT EXISTS inherited_pictures (
    session_id INTEGER NOT NULL,
    owner INTEGER NOT NULL,
    name TEXT NOT NULL,
    PRIMARY KEY (session_id, owner, name)
);
CREATE INDEX IF NOT EXISTS inherited_pictures_by_owner ON inherited_pictures (owner);
-- The folders a session runs in, as they were when it started: a project renamed or removed since
-- does not change where the session was.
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
CREATE INDEX IF NOT EXISTS session_projects_by_path ON session_projects (path);
CREATE TABLE IF NOT EXISTS items (
    session_id INTEGER NOT NULL,
    seq INTEGER NOT NULL,
    body TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_id, seq)
);
-- Each item is known by its first letters, as it is kept with its kind first: what was said is read
-- without going through what agents did, most of what is kept (`store::items`).
CREATE INDEX IF NOT EXISTS items_by_kind ON items (session_id, substr(body, 1, 12), seq);
CREATE INDEX IF NOT EXISTS reading_steps ON items (session_id, seq)
    WHERE substr(body, 1, 12) = '{\"item\":\"ste' AND instr(body, '\"kind\":\"read\"') > 0;
-- What can be found again of the items that stand (`store::searched`), each by its place: its
-- session's row, and then its own number in the last 32 bits. What was said, in small letters, and the
-- files that steps changed, by their name, the commands they ran, and how those went that failed. That
-- every item can be found is noted in `meta`, which is no longer so where one of these is missing.
DELETE FROM meta WHERE key = 'searched' AND 5 > (
    SELECT count(*) FROM sqlite_master WHERE type = 'table'
        AND name IN ('messages_fts', 'step_edits', 'step_commands_fts', 'step_failures', 'step_failures_fts')
);
CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5 (text, tokenize = 'trigram case_sensitive 1');
CREATE TABLE IF NOT EXISTS step_edits (place INTEGER PRIMARY KEY, name TEXT NOT NULL);
CREATE INDEX IF NOT EXISTS step_edits_by_name ON step_edits (name);
CREATE VIRTUAL TABLE IF NOT EXISTS step_commands_fts USING fts5 (
    text, tokenize = 'trigram case_sensitive 1', detail = none, content = '', contentless_delete = 1
);
CREATE TABLE IF NOT EXISTS step_failures (
    place INTEGER PRIMARY KEY,
    at_ms INTEGER NOT NULL,
    call TEXT NOT NULL,
    -- Whether the step itself failed, rather than something in it.
    itself INTEGER NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS step_failures_fts USING fts5 (
    text, tokenize = 'trigram case_sensitive 1', detail = none, content = '', contentless_delete = 1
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
CREATE INDEX IF NOT EXISTS claims_by_session ON claims (session_id);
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
CREATE INDEX IF NOT EXISTS session_roles_by_child ON session_roles (child_session_id);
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
-- A repository is the same one however its name is written.
CREATE INDEX IF NOT EXISTS session_github_links_by_repo
    ON session_github_links (lower(repo), forge, kind, number);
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
CREATE INDEX IF NOT EXISTS session_plugin_links_by_plugin ON session_plugin_links (plugin);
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
-- Person-selected provider IDs explicitly allowed for this team even when globally manual-only.
CREATE TABLE IF NOT EXISTS team_allowed_agents (
    root_session_id INTEGER NOT NULL,
    agent_id TEXT NOT NULL,
    PRIMARY KEY (root_session_id, agent_id)
);
-- Active reviewer assigned to a task while it stays In review without overwriting its owner.
CREATE TABLE IF NOT EXISTS team_task_reviewers (
    root_session_id INTEGER NOT NULL,
    task_id INTEGER NOT NULL,
    reviewer TEXT NOT NULL,
    PRIMARY KEY (root_session_id, task_id)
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

/// Where something is kept of a session by its row: each table, and the column that names the row.
/// All of it goes with the session.
pub(in crate::store) const KEPT_BY_ROW: &[(&str, &str)] = &[
    ("brought", "session_id"),
    ("claims", "session_id"),
    ("inherited_pictures", "owner"),
    ("inherited_pictures", "session_id"),
    ("items", "session_id"),
    ("pr_reviews", "session_id"),
    ("session_children", "parent_session_id"),
    ("session_github_links", "session_id"),
    ("session_moves", "session_id"),
    ("session_pending_prepare", "session_id"),
    ("session_plugin_links", "session_id"),
    ("session_projects", "session_id"),
    ("session_role_hooks", "session_id"),
    ("session_roles", "child_session_id"),
    ("session_roles", "parent_session_id"),
    ("session_steers", "session_id"),
    ("session_told_projects", "session_id"),
    ("session_untold", "session_id"),
    ("team_allowed_agents", "root_session_id"),
    ("team_members", "root_session_id"),
    ("team_posts", "root_session_id"),
    ("team_task_reviewers", "root_session_id"),
    ("team_tasks", "root_session_id"),
    ("teams", "root_session_id"),
    ("turns", "session_id"),
];

/// Where something is kept of a session by the id it goes by, as in [`KEPT_BY_ROW`].
pub(in crate::store) const KEPT_BY_ID: &[(&str, &str)] =
    &[("session_children", "child_session"), ("session_plugin_origins", "session_id")];

/// Where something is kept of a session by its scope, as in [`KEPT_BY_ROW`].
pub(in crate::store) const KEPT_BY_SCOPE: &[(&str, &str)] = &[("canvas_events", "scope"), ("canvases", "scope")];

/// What the canvases of `session` are kept under.
pub(in crate::store) fn canvas_scope(session: &SessionId) -> String {
    format!("session:{}", session.0)
}
