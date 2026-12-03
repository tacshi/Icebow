//! SQLite persistence for GitHub session links, reviewed PR head SHAs, and rich PR watch state.
//! Uses a short-lived WAL connection against `state.sqlite` and notifies `Store::session_changed`
//! on writes so `Store`'s internal connection stays private.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use gannet_proto::{Event, GitHubKind, GitHubLink, PrWatchState, SessionId};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use super::shared::Shared;
use crate::store::Failed;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PrWatchRecord {
    #[serde(flatten)]
    pub state: PrWatchState,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub folder: PathBuf,
    #[serde(default)]
    pub seen_comment_ids: Vec<String>,
    #[serde(default)]
    pub seen_failed_checks: Vec<String>,
    #[serde(default)]
    pub seen_awaiting_approval: Vec<String>,
    #[serde(default)]
    pub ready_announced: bool,
    #[serde(default)]
    pub conflict_woken: bool,
    #[serde(default)]
    pub since_ms: u64,
}

fn open_db(home: &Path) -> Result<Connection> {
    let db = Connection::open(home.join("state.sqlite"))?;
    db.pragma_update(None, "busy_timeout", 5000)?;
    Ok(db)
}

fn row_id(session: &SessionId) -> Result<i64> {
    session.0.strip_prefix('w').and_then(|n| n.parse().ok()).with_context(|| format!("no session {}", session.0))
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

pub(super) fn link_item(shared: &Shared, session: &SessionId, link: &GitHubLink) -> Result<Event> {
    let id = row_id(session)?;
    let db = open_db(shared.home())?;
    db.execute(
        "INSERT INTO session_github_links (session_id, kind, repo, number, title, url, state, head_sha, draft, linked_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT (session_id, kind, repo, number) DO UPDATE SET
           title = CASE WHEN excluded.title != '' THEN excluded.title ELSE title END,
           url = CASE WHEN excluded.url != '' THEN excluded.url ELSE url END,
           state = CASE WHEN excluded.state != '' THEN excluded.state ELSE state END,
           head_sha = coalesce(excluded.head_sha, head_sha),
           draft = excluded.draft",
        params![
            id,
            link.kind.as_str(),
            link.repo,
            link.number as i64,
            link.title,
            link.url,
            link.state,
            link.head_sha,
            link.draft,
            now_ms(),
        ],
    )?;
    drop(db);
    shared.store().session_changed(session)
}

pub(super) fn unlink_item(
    shared: &Shared,
    session: &SessionId,
    kind: GitHubKind,
    number: u64,
) -> Result<Option<Event>> {
    let id = row_id(session)?;
    let db = open_db(shared.home())?;
    let gone = db.execute(
        "DELETE FROM session_github_links WHERE session_id = ?1 AND kind = ?2 AND number = ?3",
        params![id, kind.as_str(), number as i64],
    )?;
    drop(db);
    if gone == 0 {
        return Ok(None);
    }
    Ok(Some(shared.store().session_changed(session)?))
}

pub(super) fn update_link_state(
    shared: &Shared,
    repo: &str,
    kind: GitHubKind,
    number: u64,
    state: &str,
    head_sha: Option<&str>,
) -> Result<(Vec<SessionId>, Vec<Event>)> {
    let db = open_db(shared.home())?;
    let ids: Vec<i64> = db
        .prepare("SELECT session_id FROM session_github_links WHERE repo = ?1 AND kind = ?2 AND number = ?3")?
        .query_map(params![repo, kind.as_str(), number as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if ids.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }
    db.execute(
        "UPDATE session_github_links SET state = ?4, head_sha = coalesce(?5, head_sha)
         WHERE repo = ?1 AND kind = ?2 AND number = ?3",
        params![repo, kind.as_str(), number as i64, state, head_sha],
    )?;
    drop(db);
    let sessions: Vec<SessionId> = ids.into_iter().map(|id| SessionId(format!("w{id}"))).collect();
    let mut store = shared.store();
    let events = sessions.iter().map(|s| store.session_changed(s)).collect::<Result<Vec<_>>>()?;
    Ok((sessions, events))
}

/// Whether `session` has at least one linked pull request and every linked pull request is merged.
pub(super) fn all_pull_links_merged(shared: &Shared, session: &SessionId) -> bool {
    let Ok(id) = row_id(session) else { return false };
    let Ok(db) = open_db(shared.home()) else { return false };
    let counts: rusqlite::Result<(i64, i64)> = db.query_row(
        "SELECT count(*), coalesce(sum(CASE WHEN lower(state) = 'merged' THEN 1 ELSE 0 END), 0)
         FROM session_github_links WHERE session_id = ?1 AND kind = 'pull_request'",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    counts.is_ok_and(|(total, merged)| total > 0 && total == merged)
}

/// Open pull requests `(folder_repo_slug, number)` linked to `session`, so `Landings` can notice
/// when an unwatched PR session (such as a zero-diff review worktree) has merged on GitHub.
pub(super) fn open_pull_links(shared: &Shared, session: &SessionId) -> Vec<(String, u64)> {
    let Ok(id) = row_id(session) else { return Vec::new() };
    let Ok(db) = open_db(shared.home()) else { return Vec::new() };
    let Ok(mut stmt) = db.prepare(
        "SELECT repo, number FROM session_github_links
         WHERE session_id = ?1 AND kind = 'pull_request' AND lower(state) = 'open'",
    ) else {
        return Vec::new();
    };
    let Ok(rows) = stmt.query_map([id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? as u64))) else {
        return Vec::new();
    };
    rows.filter_map(rusqlite::Result::ok).collect()
}

pub(super) fn linked_sessions_map(
    shared: &Shared,
    repo: &str,
    kind: GitHubKind,
) -> Result<HashMap<u64, Vec<SessionId>>> {
    let db = open_db(shared.home())?;
    let mut stmt = db.prepare(
        "SELECT l.number, l.session_id
         FROM session_github_links l
         JOIN sessions s ON s.id = l.session_id
         WHERE l.repo = ?1 AND l.kind = ?2 AND s.archived = 0
         ORDER BY s.updated_ms DESC",
    )?;
    let rows =
        stmt.query_map(params![repo, kind.as_str()], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)?)))?;
    let mut map: HashMap<u64, Vec<SessionId>> = HashMap::new();
    for found in rows {
        let (num, sid) = found?;
        map.entry(num).or_default().push(SessionId(format!("w{sid}")));
    }
    Ok(map)
}

pub(super) fn record_pr_review(
    shared: &Shared,
    repo: &str,
    number: u64,
    head_sha: &str,
    session: Option<&SessionId>,
) -> Result<()> {
    let sid = session.and_then(|s| row_id(s).ok()).unwrap_or(0);
    let db = open_db(shared.home())?;
    db.execute(
        "INSERT INTO pr_reviews (repo, number, head_sha, session_id, reviewed_ms)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (repo, number) DO UPDATE SET
           head_sha = excluded.head_sha,
           session_id = excluded.session_id,
           reviewed_ms = excluded.reviewed_ms",
        params![repo, number as i64, head_sha, sid, now_ms()],
    )?;
    Ok(())
}

pub(super) fn reviewed_shas(shared: &Shared, repo: &str) -> Result<HashMap<u64, String>> {
    let db = open_db(shared.home())?;
    let mut stmt = db.prepare("SELECT number, head_sha FROM pr_reviews WHERE repo = ?1")?;
    let rows = stmt.query_map([repo], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(super) fn pr_watch(shared: &Shared, session: &SessionId) -> Result<Option<PrWatchRecord>> {
    let db = open_db(shared.home())?;
    let kept: Option<Option<String>> =
        db.query_row("SELECT pr_watch FROM sessions WHERE id = ?1", [row_id(session)?], |r| r.get(0)).optional()?;
    Ok(kept.flatten().and_then(|raw| serde_json::from_str(&raw).ok()))
}

pub(super) fn save_pr_watch(
    shared: &Shared,
    session: &SessionId,
    watch: Option<&PrWatchRecord>,
    alert: Option<Failed<'_>>,
) -> Result<Option<Event>> {
    let id = row_id(session)?;
    let kept = watch.map(serde_json::to_string).transpose()?;
    let db = open_db(shared.home())?;
    db.execute("UPDATE sessions SET pr_watch = ?2 WHERE id = ?1", params![id, kept])?;
    if let Some(Failed { says, next }) = alert {
        db.execute(
            "UPDATE sessions SET settled = 0, updated_ms = ?2,
                 says = CASE WHEN state IN ('done', 'stopped') THEN ?3 ELSE says END,
                 next = CASE WHEN state = 'done' THEN ?4 ELSE next END
             WHERE id = ?1",
            params![id, now_ms(), says, next],
        )?;
    }
    drop(db);
    Ok(Some(shared.store().session_changed(session)?))
}

pub(super) fn active_pr_watches(shared: &Shared) -> Result<Vec<(SessionId, PrWatchRecord)>> {
    let db = open_db(shared.home())?;
    let mut stmt = db.prepare("SELECT id, pr_watch FROM sessions WHERE pr_watch IS NOT NULL AND archived = 0")?;
    let rows = stmt.query_map([], |r| {
        let sid = SessionId(format!("w{}", r.get::<_, i64>(0)?));
        let rec: Option<PrWatchRecord> = r.get::<_, Option<String>>(1)?.and_then(|s| serde_json::from_str(&s).ok());
        Ok((sid, rec))
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter_map(|(s, r)| Some((s, r?))).collect())
}
