use std::collections::HashMap;

use alton_proto::{Event, GitHubKind, GitHubLink, SessionId};
use anyhow::Result;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::de::DeserializeOwned;

use super::{Failed, Store, changed, now_ms, row};

fn session_id(id: i64) -> SessionId {
    SessionId(format!("w{id}"))
}

fn upsert_link(tx: &Transaction<'_>, id: i64, link: &GitHubLink) -> Result<()> {
    tx.execute(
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
    Ok(())
}

fn delete_link(tx: &Transaction<'_>, id: i64, kind: GitHubKind, number: u64) -> Result<usize> {
    Ok(tx.execute(
        "DELETE FROM session_github_links WHERE session_id = ?1 AND kind = ?2 AND number = ?3",
        params![id, kind.as_str(), number as i64],
    )?)
}

fn query_link_session_ids(tx: &Transaction<'_>, repo: &str, kind: GitHubKind, number: u64) -> Result<Vec<i64>> {
    Ok(tx
        .prepare("SELECT session_id FROM session_github_links WHERE repo = ?1 AND kind = ?2 AND number = ?3")?
        .query_map(params![repo, kind.as_str(), number as i64], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

fn apply_link_state(
    tx: &Transaction<'_>,
    repo: &str,
    kind: GitHubKind,
    number: u64,
    state: &str,
    head_sha: Option<&str>,
) -> Result<()> {
    tx.execute(
        "UPDATE session_github_links SET state = ?4, head_sha = coalesce(?5, head_sha)
         WHERE repo = ?1 AND kind = ?2 AND number = ?3",
        params![repo, kind.as_str(), number as i64, state, head_sha],
    )?;
    Ok(())
}

fn count_pull_links(db: &Transaction<'_>, id: i64) -> bool {
    let counts: rusqlite::Result<(i64, i64)> = db.query_row(
        "SELECT count(*), coalesce(sum(CASE WHEN lower(state) = 'merged' THEN 1 ELSE 0 END), 0)
         FROM session_github_links WHERE session_id = ?1 AND kind = 'pull_request'",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    counts.is_ok_and(|(total, merged)| total > 0 && total == merged)
}

fn read_open_pulls(db: &Transaction<'_>, id: i64) -> Vec<(String, u64)> {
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

fn read_linked_map(db: &Transaction<'_>, repo: &str, kind: GitHubKind) -> Result<HashMap<u64, Vec<SessionId>>> {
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
        map.entry(num).or_default().push(session_id(sid));
    }
    Ok(map)
}

fn write_pr_alert(tx: &Transaction<'_>, id: i64, alert: Failed<'_>) -> Result<()> {
    tx.execute(
        "UPDATE sessions SET settled = 0, updated_ms = ?2,
             says = CASE WHEN state IN ('done', 'stopped') THEN ?3 ELSE says END,
             next = CASE WHEN state = 'done' THEN ?4 ELSE next END
         WHERE id = ?1",
        params![id, now_ms(), alert.says, alert.next],
    )?;
    Ok(())
}

fn parse_pr_watch<T: DeserializeOwned>(raw: Option<String>) -> Option<T> {
    raw.and_then(|s| serde_json::from_str(&s).ok())
}

fn upsert_pr_review(db: &Transaction<'_>, repo: &str, number: u64, head_sha: &str, sid: i64) -> Result<()> {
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

fn query_reviewed_shas(db: &Transaction<'_>, repo: &str) -> Result<HashMap<u64, String>> {
    let mut stmt = db.prepare("SELECT number, head_sha FROM pr_reviews WHERE repo = ?1")?;
    let rows = stmt.query_map([repo], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn link_item(store: &mut Store, session: &SessionId, link: &GitHubLink) -> Result<Event> {
    let id = row(session)?;
    store.write_tx(|tx| {
        upsert_link(tx, id, link)?;
        changed(tx, id)
    })
}

pub(crate) fn unlink_item(
    store: &mut Store,
    session: &SessionId,
    kind: GitHubKind,
    number: u64,
) -> Result<Option<Event>> {
    let id = row(session)?;
    store.write_tx(|tx| {
        if delete_link(tx, id, kind, number)? == 0 {
            return Ok(None);
        }
        Ok(Some(changed(tx, id)?))
    })
}

pub(crate) fn update_link_state(
    store: &mut Store,
    repo: &str,
    kind: GitHubKind,
    number: u64,
    state: &str,
    head_sha: Option<&str>,
) -> Result<(Vec<SessionId>, Vec<Event>)> {
    store.write_tx(|tx| {
        let ids = query_link_session_ids(tx, repo, kind, number)?;
        if ids.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        apply_link_state(tx, repo, kind, number, state, head_sha)?;
        let events = ids.iter().map(|&id| changed(tx, id)).collect::<Result<Vec<_>>>()?;
        Ok((ids.into_iter().map(session_id).collect(), events))
    })
}

pub(crate) fn all_pull_links_merged(store: &Store, session: &SessionId) -> bool {
    let Ok(id) = row(session) else { return false };
    store.read_tx(|db| Ok(count_pull_links(db, id))).unwrap_or(false)
}

pub(crate) fn open_pull_links(store: &Store, session: &SessionId) -> Vec<(String, u64)> {
    let Ok(id) = row(session) else { return Vec::new() };
    store.read_tx(|db| Ok(read_open_pulls(db, id))).unwrap_or_default()
}

pub(crate) fn linked_sessions_map(store: &Store, repo: &str, kind: GitHubKind) -> Result<HashMap<u64, Vec<SessionId>>> {
    store.read_tx(|db| read_linked_map(db, repo, kind))
}

pub(crate) fn record_pr_review(
    store: &mut Store,
    repo: &str,
    number: u64,
    head_sha: &str,
    session: Option<&SessionId>,
) -> Result<()> {
    let sid = session.and_then(|s| row(s).ok()).unwrap_or(0);
    store.write_tx(|tx| upsert_pr_review(tx, repo, number, head_sha, sid))
}

pub(crate) fn reviewed_shas(store: &Store, repo: &str) -> Result<HashMap<u64, String>> {
    store.read_tx(|db| query_reviewed_shas(db, repo))
}

pub(crate) fn pr_watch_json<T: DeserializeOwned>(store: &Store, session: &SessionId) -> Result<Option<T>> {
    let id = row(session)?;
    store.read_tx(|db| {
        let kept: Option<Option<String>> =
            db.query_row("SELECT pr_watch FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?;
        Ok(parse_pr_watch(kept.flatten()))
    })
}

pub(crate) fn save_pr_watch_json(
    store: &mut Store,
    session: &SessionId,
    kept: Option<&str>,
    alert: Option<Failed<'_>>,
) -> Result<Event> {
    let id = row(session)?;
    store.write_tx(|tx| {
        tx.execute("UPDATE sessions SET pr_watch = ?2 WHERE id = ?1", params![id, kept])?;
        if let Some(alert) = alert {
            write_pr_alert(tx, id, alert)?;
        }
        changed(tx, id)
    })
}

pub(crate) fn active_pr_watches_json<T: DeserializeOwned>(store: &Store) -> Result<Vec<(SessionId, T)>> {
    store.read_tx(|db| {
        let mut stmt = db.prepare("SELECT id, pr_watch FROM sessions WHERE pr_watch IS NOT NULL AND archived = 0")?;
        let rows = stmt.query_map([], |r| Ok((session_id(r.get::<_, i64>(0)?), parse_pr_watch(r.get(1)?))))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter_map(|(s, r)| Some((s, r?))).collect())
    })
}
