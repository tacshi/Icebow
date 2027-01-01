//! The folders each session works in.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use icebow_proto::{Event, Project, ProjectId, SessionId, SessionState};
use rusqlite::{OptionalExtension, Transaction, params};

use super::projects::project_row;
use crate::{
    files::Worktree,
    store::{
        Store,
        database::immediate_tx,
        row_in,
        summaries::{changed, state_named},
    },
};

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
    pub worktree: Option<Worktree>,
    pub active_turn: bool,
    pub event: Event,
}

impl Store {
    pub(crate) fn folders(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of =
            self.db.prepare_cached("SELECT path FROM session_projects WHERE session_id = ?1 ORDER BY position")?;
        let paths = of.query_map([id], |row| row.get::<_, String>(0))?;
        Ok(paths.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().map(PathBuf::from).collect())
    }

    /// `(worktree, origin)` pairs for repositories of `session` that run in a worktree.
    pub(crate) fn worktree_origins(&self, session: &SessionId) -> Result<Vec<(PathBuf, PathBuf)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare_cached(
            "SELECT path, origin FROM session_projects WHERE session_id = ?1 AND origin IS NOT NULL ORDER BY position",
        )?;
        let pairs = of.query_map([id], |row| {
            Ok((PathBuf::from(row.get::<_, String>(0)?), PathBuf::from(row.get::<_, String>(1)?)))
        })?;
        Ok(pairs.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The folders `session` was given to work in, each once: for one it has a worktree of, the
    /// repository that is from. Whether one is a repository is for the caller to look at, once it no
    /// longer has the store: a disk may take its time.
    pub(crate) fn origin_folders(&self, session: &SessionId) -> Result<Vec<PathBuf>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare_cached(
            "SELECT coalesce(origin, path) FROM session_projects WHERE session_id = ?1
             GROUP BY 1 ORDER BY min(position)",
        )?;
        let folders = of.query_map([id], |row| row.get::<_, String>(0).map(PathBuf::from))?;
        Ok(folders.collect::<rusqlite::Result<_>>()?)
    }

    /// Attaches an existing host project in-place (`origin = NULL, made = 0`) as a context
    /// repository on `session`. Returns `None` if already attached.
    pub(crate) fn add_session_project(
        &mut self,
        session: &SessionId,
        project: &ProjectId,
    ) -> Result<Option<(String, Event)>> {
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
                tx.prepare_cached("SELECT COALESCE(origin, path) FROM session_projects WHERE session_id = ?1")?;
            let roots = existing.query_map([id], |r| r.get::<_, String>(0))?;
            for root in roots {
                if crate::projects::matches_checkout(Path::new(&root?), &target) {
                    return Ok(None);
                }
            }
        }
        Self::append_place(&tx, id, &name, &path)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((name, event)))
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
            Self::append_place(&tx, id, &place.name, &place.path.to_string_lossy())?;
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
            let mut stmt = tx.prepare_cached(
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
        Ok(Some(RemovedSessionProject { name, worktree, active_turn, event }))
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

    /// Marks an in-place session's repositories as carrying on existing work (such as an open pull
    /// request attached when starting the session) so Icebow never auto-deletes that branch.
    pub(crate) fn keep_carried(&mut self, session: &SessionId) -> Result<()> {
        let id = self.row(session)?;
        self.db.execute("UPDATE session_projects SET made = 0 WHERE session_id = ?1 AND origin IS NULL", [id])?;
        Ok(())
    }

    pub(crate) fn places(&self, session: &SessionId) -> Result<Vec<Kept>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(Vec::new()) };
        let mut of = self.db.prepare_cached(
            "SELECT position, name, path FROM session_projects WHERE session_id = ?1 ORDER BY position",
        )?;
        let places = of.query_map([id], parse_place_row)?;
        Ok(places.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn active_folders(&self) -> Result<Vec<PathBuf>> {
        let mut of = self.db.prepare_cached(
            "SELECT DISTINCT sp.path FROM session_projects sp
             JOIN sessions s ON s.id = sp.session_id
             WHERE s.state IN ('running', 'waiting')
                OR (s.state = 'stopped' AND coalesce(json_extract(s.recovery, '$.retry_ms'), 0) > 0)",
        )?;
        let paths = of.query_map([], |r| r.get::<_, String>(0))?;
        Ok(paths.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().map(PathBuf::from).collect())
    }

    /// Repository paths where `session` either owns a dedicated worktree (`origin IS NOT NULL`) or
    /// itself changed files in a turn since it was last settled. Shared checkouts that the session
    /// never touched are excluded so unrelated dirty edits never surface quick-commit buttons.
    pub(crate) fn git_work_eligible_paths(&self, session: &SessionId) -> Result<HashSet<PathBuf>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(HashSet::new()) };
        let mut stmt = self.db.prepare_cached(
            "SELECT path FROM session_projects WHERE session_id = ?1 AND origin IS NOT NULL
             UNION
             SELECT DISTINCT path FROM turns
             WHERE session_id = ?1 AND files > 0
               AND turn > COALESCE((SELECT settled_turns FROM sessions WHERE id = ?1), 0)",
        )?;
        let rows = stmt.query_map([id], |row| Ok(PathBuf::from(row.get::<_, String>(0)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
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
}

fn parse_place_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Kept> {
    Ok(Kept {
        position: row.get::<_, i64>(0)? as u32,
        name: row.get(1)?,
        path: PathBuf::from(row.get::<_, String>(2)?),
        before: String::new(),
        after: None,
        shown: None,
        files: 0,
    })
}
