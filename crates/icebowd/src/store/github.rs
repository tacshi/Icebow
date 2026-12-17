//! GitHub links and rich pull-request watch state tied to sessions: `session_github_links` and
//! `sessions.pr_watch` are both embedded in `SessionSummary` and emit a session change whenever
//! updated.

use std::{collections::HashMap, path::PathBuf};

use anyhow::Result;
use icebow_proto::{Event, ForgeKind, GitHubKind, GitHubLink, PrWatchState, SessionId};
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{Failed, Store, changed, now_ms};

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
    pub green_announced: bool,
    #[serde(default)]
    pub conflict_woken: bool,
    #[serde(default)]
    pub fix_ci_dismissed: bool,
    #[serde(default)]
    pub since_ms: u64,
}

impl Store {
    pub(crate) fn link_github_item(&mut self, session: &SessionId, link: &GitHubLink) -> Result<Event> {
        let id = self.row(session)?;
        self.write(|tx| {
            upsert_link(tx, id, link)?;
            changed(tx, id)
        })
    }

    pub(crate) fn unlink_github_item(
        &mut self,
        session: &SessionId,
        kind: GitHubKind,
        number: u64,
        repo: Option<&str>,
        forge: Option<ForgeKind>,
        forge_host: Option<&str>,
    ) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        self.write(|tx| {
            if delete_link(tx, id, kind, number, repo, forge, forge_host)? == 0 {
                return Ok(None);
            }
            Ok(Some(changed(tx, id)?))
        })
    }

    pub(crate) fn update_github_link_state(
        &mut self,
        repo: &str,
        kind: GitHubKind,
        number: u64,
        state: &str,
        head_sha: Option<&str>,
    ) -> Result<(Vec<SessionId>, Vec<Event>)> {
        self.write(|tx| {
            apply_link_state(tx, repo, kind, number, state, head_sha)?;
            let ids = query_link_session_ids(tx, repo, kind, number)?;
            if ids.is_empty() {
                return Ok((Vec::new(), Vec::new()));
            }
            let events = ids.iter().map(|(id, _, _)| changed(tx, *id)).collect::<Result<Vec<_>>>()?;
            let settleable = ids.into_iter().filter(|(_, _, eligible)| *eligible).map(|(_, sid, _)| sid).collect();
            Ok((settleable, events))
        })
    }

    /// Whether `session` has at least one linked pull request and every linked pull request is merged.
    pub(crate) fn all_pull_links_merged(&self, session: &SessionId) -> bool {
        let Ok(Some(id)) = self.lookup_row(session) else { return false };
        self.read(|db| Ok(count_pull_links(db, id))).unwrap_or(false)
    }

    /// Whether `session` has at least one pull request linked since it last settled and every such
    /// pull request is merged.
    pub(crate) fn unsettled_pull_links_merged(&self, session: &SessionId) -> bool {
        let Ok(Some(id)) = self.lookup_row(session) else { return false };
        self.read(|db| Ok(count_unsettled_pull_links(db, id))).unwrap_or(false)
    }

    /// Open pull requests `(folder_repo_slug, number)` linked to `session`, so `Landings` can notice
    /// when an unwatched PR session (such as a zero-diff review worktree) has merged on GitHub.
    pub(crate) fn open_pull_links(&self, session: &SessionId) -> Vec<(String, u64)> {
        let Ok(Some(id)) = self.lookup_row(session) else { return Vec::new() };
        self.read(|db| Ok(read_open_pulls(db, id))).unwrap_or_default()
    }

    pub(crate) fn linked_sessions_map(&self, repo: &str, kind: GitHubKind) -> Result<HashMap<u64, Vec<SessionId>>> {
        self.read(|db| read_linked_map(db, repo, kind))
    }

    /// Whether `repo`/`number` is already linked to a different non-archived session.
    pub(crate) fn pr_linked_to_other_session(&self, session: &SessionId, repo: &str, number: u64) -> bool {
        let Ok(Some(id)) = self.lookup_row(session) else { return false };
        self.read(|db| {
            let found: i64 = db.query_row(
                "SELECT EXISTS(
                    SELECT 1 FROM session_github_links AS l
                    JOIN sessions AS s ON s.id = l.session_id
                    WHERE l.session_id != ?1
                      AND lower(l.repo) = lower(?2)
                      AND l.kind = 'pull_request'
                      AND l.number = ?3
                      AND s.archived = 0
                )",
                params![id, repo, number as i64],
                |r| r.get(0),
            )?;
            Ok(found != 0)
        })
        .unwrap_or(false)
    }

    pub(crate) fn pr_watch(&self, session: &SessionId) -> Result<Option<PrWatchRecord>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        self.read(|db| {
            let kept: Option<Option<String>> =
                db.query_row("SELECT pr_watch FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?;
            Ok(parse_pr_watch(kept.flatten()))
        })
    }

    pub(crate) fn save_pr_watch(
        &mut self,
        session: &SessionId,
        watch: Option<&PrWatchRecord>,
        alert: Option<Failed<'_>>,
    ) -> Result<Event> {
        let id = self.row(session)?;
        let kept = watch.map(serde_json::to_string).transpose()?;
        self.write(|tx| {
            tx.execute("UPDATE sessions SET pr_watch = ?2 WHERE id = ?1", params![id, kept])?;
            if let Some(alert) = alert {
                write_pr_alert(tx, id, alert)?;
            }
            changed(tx, id)
        })
    }

    pub(crate) fn active_pr_watches(&self) -> Result<Vec<(SessionId, PrWatchRecord)>> {
        self.read(|db| {
            let mut stmt = db.prepare(
                "SELECT COALESCE(public_id, 'w' || id), pr_watch FROM sessions WHERE pr_watch IS NOT NULL AND archived = 0",
            )?;
            let rows = stmt.query_map([], |r| Ok((SessionId(r.get(0)?), parse_pr_watch(r.get(1)?))))?;
            Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().filter_map(|(s, r)| Some((s, r?))).collect())
        })
    }
}

fn upsert_link(tx: &Transaction<'_>, id: i64, link: &GitHubLink) -> Result<()> {
    tx.execute(
        "INSERT INTO session_github_links
            (session_id, forge, forge_host, kind, repo, number, title, url, state, head_sha, draft, linked_ms, linked_turn)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, coalesce((SELECT turns FROM sessions WHERE id = ?1), 0))
         ON CONFLICT (session_id, forge, forge_host, kind, repo, number) DO UPDATE SET
           title = CASE WHEN excluded.title != '' THEN excluded.title ELSE title END,
           url = CASE WHEN excluded.url != '' THEN excluded.url ELSE url END,
           state = CASE WHEN excluded.state != '' THEN excluded.state ELSE state END,
           head_sha = coalesce(excluded.head_sha, head_sha),
           draft = excluded.draft",
        params![
            id,
            link.forge.as_str(),
            link.forge_host,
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

fn delete_link(
    tx: &Transaction<'_>,
    id: i64,
    kind: GitHubKind,
    number: u64,
    repo: Option<&str>,
    forge: Option<ForgeKind>,
    forge_host: Option<&str>,
) -> Result<usize> {
    let repo = repo.map(str::trim).filter(|s| !s.is_empty());
    let forge = forge.map(ForgeKind::as_str);
    let forge_host = forge_host.map(str::trim).filter(|s| !s.is_empty());
    Ok(tx.execute(
        "DELETE FROM session_github_links
         WHERE session_id = ?1
           AND kind = ?2
           AND number = ?3
           AND (?4 IS NULL OR lower(repo) = lower(?4))
           AND (?5 IS NULL OR forge = ?5)
           AND (?6 IS NULL OR lower(forge_host) = lower(?6))",
        params![id, kind.as_str(), number as i64, repo, forge, forge_host],
    )?)
}

fn query_link_session_ids(
    tx: &Transaction<'_>,
    repo: &str,
    kind: GitHubKind,
    number: u64,
) -> Result<Vec<(i64, SessionId, bool)>> {
    Ok(tx
        .prepare(
            "SELECT l.session_id,
                    COALESCE(s.public_id, 'w' || s.id),
                    (s.settled != 0
                     OR ((s.settled_turns IS NULL OR l.linked_turn > s.settled_turns)
                         AND NOT EXISTS (
                             SELECT 1 FROM session_github_links AS o
                             WHERE o.session_id = l.session_id
                               AND o.kind = 'pull_request'
                               AND lower(o.state) = 'open'
                               AND (s.settled_turns IS NULL OR o.linked_turn > s.settled_turns)
                         )))
             FROM session_github_links AS l
             JOIN sessions AS s ON s.id = l.session_id
             WHERE lower(l.repo) = lower(?1) AND l.kind = ?2 AND l.number = ?3",
        )?
        .query_map(params![repo, kind.as_str(), number as i64], |r| {
            Ok((r.get(0)?, SessionId(r.get(1)?), r.get::<_, i64>(2)? != 0))
        })?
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
         WHERE lower(repo) = lower(?1) AND kind = ?2 AND number = ?3",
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

fn count_unsettled_pull_links(db: &Transaction<'_>, id: i64) -> bool {
    let counts: rusqlite::Result<(i64, i64)> = db.query_row(
        "SELECT count(*), coalesce(sum(CASE WHEN lower(l.state) = 'merged' THEN 1 ELSE 0 END), 0)
         FROM session_github_links AS l
         JOIN sessions AS s ON s.id = l.session_id
         WHERE l.session_id = ?1 AND l.kind = 'pull_request'
           AND (s.settled_turns IS NULL OR l.linked_turn > s.settled_turns)",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    );
    counts.is_ok_and(|(total, merged)| total > 0 && total == merged)
}

fn read_open_pulls(db: &Transaction<'_>, id: i64) -> Vec<(String, u64)> {
    let Ok(mut stmt) = db.prepare(
        "SELECT l.repo, l.number
         FROM session_github_links AS l
         JOIN sessions AS s ON s.id = l.session_id
         WHERE l.session_id = ?1 AND l.kind = 'pull_request' AND lower(l.state) = 'open'
           AND (s.settled_turns IS NULL OR l.linked_turn > s.settled_turns)",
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
        "SELECT l.number, COALESCE(s.public_id, 'w' || s.id)
         FROM session_github_links l
         JOIN sessions s ON s.id = l.session_id
         WHERE l.repo = ?1 AND l.kind = ?2 AND s.archived = 0
         ORDER BY s.updated_ms DESC",
    )?;
    let rows =
        stmt.query_map(params![repo, kind.as_str()], |r| Ok((r.get::<_, i64>(0)? as u64, SessionId(r.get(1)?))))?;
    let mut map: HashMap<u64, Vec<SessionId>> = HashMap::new();
    for found in rows {
        let (num, sid) = found?;
        map.entry(num).or_default().push(sid);
    }
    Ok(map)
}

fn write_pr_alert(tx: &Transaction<'_>, id: i64, alert: Failed<'_>) -> Result<()> {
    tx.execute(
        "UPDATE sessions SET settled = 0,
             settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END,
             updated_ms = ?2,
             says = CASE WHEN state IN ('done', 'stopped') THEN ?3 ELSE says END,
             next = CASE WHEN state = 'done' THEN ?4 ELSE next END
         WHERE id = ?1",
        params![id, now_ms(), alert.says, alert.next],
    )?;
    Ok(())
}

fn parse_pr_watch(raw: Option<String>) -> Option<PrWatchRecord> {
    raw.and_then(|s| serde_json::from_str(&s).ok())
}
