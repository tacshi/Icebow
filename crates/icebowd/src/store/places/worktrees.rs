//! The worktrees sessions work in, and which of them, and of the branches made there, can go.

use std::path::{Path, PathBuf};

use anyhow::Result;
use icebow_proto::{Event, SessionId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};

use crate::{
    files::Worktree,
    store::{Store, database::immediate_tx, row_in, summaries::changed},
};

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

impl Store {
    pub(crate) fn worktrees(&self, session: &SessionId) -> Result<Vec<Worktree>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare_cached(
            "SELECT path, origin, COALESCE(branch, ?2), CASE WHEN branch IS NULL THEN 1 ELSE made END
             FROM session_projects
             WHERE session_id = ?1 AND origin IS NOT NULL
             ORDER BY position",
        )?;
        let found = of.query_map(params![id, session.0], worktree_from_row)?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn worktree_for_checkout(&self, checkout: &Path) -> Result<Option<Worktree>> {
        let mut stmt = self.db.prepare_cached(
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

    /// The branch each session's worktree was last seen on, by `(session_id, created_ms, path, branch)`.
    pub(crate) fn worktree_branches(&self) -> Result<Vec<(SessionId, u64, String, String)>> {
        let mut of = self.db.prepare_cached(
            "SELECT s.public_id, s.created_ms, sp.path, sp.branch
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

    pub(crate) fn is_settled_or_archived(&self, session: &SessionId) -> Result<bool> {
        let Some(id) = self.lookup_row(session)? else { return Ok(false) };
        Ok(self
            .db
            .query_row("SELECT settled != 0 OR archived != 0 FROM sessions WHERE id = ?1", [id], |r| r.get(0))
            .optional()?
            .unwrap_or(false))
    }

    fn worktrees_where(&self, session: &SessionId, unless: &str) -> Result<Vec<Worktree>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare_cached(&format!(
            "SELECT path, origin, branch, made FROM session_projects AS mine
             WHERE session_id = ?1 AND origin IS NOT NULL AND branch IS NOT NULL {unless} ORDER BY position"
        ))?;
        let found = of.query_map([id], worktree_from_row)?;
        Ok(found.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn cleared(&mut self, worktree: &Worktree, branch_gone: bool) -> Result<Vec<Event>> {
        let (at, origin) = (worktree.at.to_string_lossy(), worktree.origin.to_string_lossy());
        let tx = immediate_tx(&mut self.db)?;
        let told = Self::apply_cleared_worktree(&tx, &at, &origin, branch_gone)?;
        tx.commit()?;
        Ok(told)
    }

    pub(crate) fn made_places(&self, session: &SessionId) -> Result<Vec<RawMadePlace>> {
        if !self.is_settled_or_archived(session)? {
            return Ok(Vec::new());
        }
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let held_elsewhere = Self::query_active_branches_elsewhere(&self.db, id)?;
        let rows = Self::query_made_project_rows(&self.db, id)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let links = Self::query_made_pr_links(&self.db, id)?;
        let own_branch = &session.0;
        let mut places = Vec::new();
        for (pos, raw_folder) in rows {
            let mut branches = Vec::new();
            if !held_elsewhere.contains(own_branch) {
                branches.push(own_branch.clone());
            }
            for b in Self::query_turn_branches(&self.db, id, pos)? {
                if !b.is_empty() && !held_elsewhere.contains(&b) && !branches.contains(&b) {
                    branches.push(b);
                }
            }
            places.push(RawMadePlace {
                folder: PathBuf::from(raw_folder),
                branches,
                links: links.clone(),
                held_elsewhere: held_elsewhere.clone(),
            });
        }
        Ok(places)
    }

    pub(crate) fn settled_to_tidy(&self) -> Result<Vec<SessionId>> {
        let mut of = self.db.prepare_cached(
            "SELECT s.public_id FROM sessions s
             JOIN session_projects sp ON sp.session_id = s.id
             WHERE (s.settled != 0 OR s.archived != 0)
               AND s.state IN ('done', 'stopped')
               AND ((sp.origin IS NOT NULL AND sp.branch IS NOT NULL) OR sp.made != 0)
             GROUP BY s.id
             ORDER BY s.id DESC",
        )?;
        let ids = of.query_map([], |r| Ok(SessionId(r.get(0)?)))?;
        Ok(ids.collect::<rusqlite::Result<_>>()?)
    }

    fn apply_cleared_worktree(tx: &Transaction<'_>, at: &str, origin: &str, branch_gone: bool) -> Result<Vec<Event>> {
        tx.execute("UPDATE turns SET path = ?2 WHERE path = ?1", params![at, origin])?;
        if !branch_gone {
            return Ok(Vec::new());
        }
        // The session keeps its folder and origin: its agent's conversation is kept by the folder it
        // began in, and going on makes the worktree there again on a branch of the session's own from
        // the trunk. Clearing `branch` while settled drops the deleted branch from summaries and skips
        // redundant tidy/poll passes until the session goes on.
        let mut sessions: Vec<i64> = tx
            .prepare_cached(
                "UPDATE session_projects SET branch = NULL, made = 1
                 WHERE path = ?1 AND origin = ?2 AND branch IS NOT NULL
                 RETURNING session_id",
            )?
            .query_map(params![at, origin], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        sessions.sort_unstable();
        sessions.dedup();
        sessions.into_iter().map(|id| changed(tx, id)).collect()
    }

    fn query_active_branches_elsewhere(db: &Connection, id: i64) -> Result<Vec<String>> {
        let mut active_stmt = db.prepare_cached(
            "SELECT DISTINCT sp.branch FROM session_projects sp
             JOIN sessions s ON s.id = sp.session_id
             WHERE s.id != ?1 AND s.settled = 0 AND s.archived = 0 AND sp.branch IS NOT NULL
             UNION
             SELECT DISTINCT t.branch FROM turns t
             JOIN sessions s ON s.id = t.session_id
             WHERE s.id != ?1 AND s.settled = 0 AND s.archived = 0 AND t.branch IS NOT NULL",
        )?;
        Ok(active_stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }

    fn query_made_project_rows(db: &Connection, id: i64) -> Result<Vec<(i64, String)>> {
        let mut sp_stmt = db.prepare_cached(
            "SELECT position, coalesce(origin, path) FROM session_projects
             WHERE session_id = ?1 AND made != 0 ORDER BY position",
        )?;
        Ok(sp_stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?)
    }

    fn query_made_pr_links(db: &Connection, id: i64) -> Result<Vec<(String, u64, String, String)>> {
        let mut links_stmt = db.prepare_cached(
            "SELECT repo, number, state, coalesce(head_sha, '') FROM session_github_links
             WHERE session_id = ?1 AND kind = 'pull_request' AND state IN ('merged', 'open')",
        )?;
        Ok(links_stmt
            .query_map([id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?, r.get(3)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn query_turn_branches(db: &Connection, id: i64, pos: i64) -> Result<Vec<String>> {
        let mut turn_stmt = db.prepare_cached(
            "SELECT DISTINCT branch FROM turns
             WHERE session_id = ?1 AND position = ?2 AND branch IS NOT NULL",
        )?;
        Ok(turn_stmt.query_map(params![id, pos], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?)
    }
}

fn worktree_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Worktree> {
    Ok(Worktree {
        at: PathBuf::from(row.get::<_, String>(0)?),
        origin: PathBuf::from(row.get::<_, String>(1)?),
        branch: row.get(2)?,
        made: row.get(3)?,
    })
}
