//! The projects on this host, and what was last seen of their repositories.

use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};
use icebow_proto::{Event, ForgeKind, ForgeRemote, Project, ProjectId, Seq};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    projects::Folder,
    store::{Store, database::immediate_tx, now_ms, summaries::bump},
};

/// A repository as it was seen: with no `slug`, on no code host, or none that is known here.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Repository {
    pub branch: Option<String>,
    pub slug: Option<String>,
    pub forge: Option<ForgeKind>,
    pub forge_host: Option<String>,
}

/// What was last seen of the projects' folders, by their paths, which is looked at again each time the
/// host starts.
#[derive(Default)]
pub(in crate::store) struct Seen {
    branches: HashMap<String, Repository>,
    /// The logo each project's folder gives it.
    logos: HashMap<String, String>,
}

impl Seen {
    /// The name its forge knows the repository at `path` by.
    pub(in crate::store) fn slug(&self, path: &str) -> Option<String> {
        self.branches.get(path)?.slug.clone()
    }

    /// The projects kept in `db`, each as it was last seen.
    fn projects(&self, db: &Connection) -> Result<Vec<Project>> {
        let mut all = db.prepare_cached(
            "SELECT id, name, path, repository, github, added_ms, managed, forge, forge_host, forge_repo
             FROM projects ORDER BY id",
        )?;
        let all = all.query_map([], |row| Ok(self.as_seen(project(row)?)))?;
        Ok(all.collect::<rusqlite::Result<_>>()?)
    }

    fn as_seen(&self, mut project: Project) -> Project {
        project.logo = self.logos.get(&project.path).cloned();
        if let Some(repository) = self.branches.get(&project.path) {
            project.repository = true;
            project.branch.clone_from(&repository.branch);
            project.github = repository.slug.is_some();
            project.github_repo.clone_from(&repository.slug);
            project.forge = repository.slug.as_ref().map(|_| repository.forge.unwrap_or(ForgeKind::GitHub));
            project.forge_host = repository.forge_host.clone().filter(|_| repository.slug.is_some());
            project.forge_repo.clone_from(&repository.slug);
        }
        project
    }

    /// Tells the projects again, as one of them changed.
    fn told(&self, tx: &Connection, seq: Seq) -> Result<Event> {
        Ok(Event::Projects { projects: self.projects(tx)?, seq })
    }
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

pub(super) fn project_row(id: &ProjectId) -> Result<i64> {
    id.0.strip_prefix('p').and_then(|n| n.parse().ok()).with_context(|| format!("no project {}", id.0))
}

impl Store {
    pub(crate) fn projects(&self) -> Result<Vec<Project>> {
        self.seen.projects(&self.db)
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
            self.seen.branches.insert(
                path.into_owned(),
                Repository {
                    branch: folder.branch.clone(),
                    slug: folder.slug.clone(),
                    forge: folder.forge,
                    forge_host: folder.forge_host.clone(),
                },
            );
        }
        let event = self.seen.told(&tx, bump(&tx)?)?;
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
        self.seen.branches.insert(
            path_str.clone(),
            Repository {
                branch,
                slug: Some(remote.repo.clone()),
                forge: Some(remote.kind),
                forge_host: Some(remote.host.clone()),
            },
        );
        let all = self.seen.projects(&tx)?;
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

    pub(crate) fn remove_project(&mut self, id: &ProjectId) -> Result<Option<Event>> {
        let tx = immediate_tx(&mut self.db)?;
        let row = project_row(id)?;
        let path: Option<String> =
            tx.query_row("SELECT path FROM projects WHERE id = ?1", [row], |r| r.get(0)).optional()?;
        if tx.execute("DELETE FROM projects WHERE id = ?1", [row])? == 0 {
            return Ok(None);
        }
        if let Some(path) = path {
            self.seen.branches.remove(&path);
        }
        let event = self.seen.told(&tx, bump(&tx)?)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Keeps the branch and remote each repository was seen on, by its path, the remote on the
    /// project's row too, and tells the projects again when one differs from what was kept. One that
    /// has no remote any more, or one on no code host known here, is no longer told to have its old one.
    pub(crate) fn branches_seen(&mut self, seen: HashMap<String, Repository>) -> Result<Option<Event>> {
        let switched = seen.iter().any(|(path, branch)| self.seen.branches.get(path) != Some(branch));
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
                 SET repository = 1, github = ?3, forge = ?4, forge_host = ?5, forge_repo = ?2
                 WHERE path = ?1
                   AND (repository = 0 OR github != ?3 OR forge != ?4 OR forge_host != ?5 OR forge_repo != ?2)",
                params![path, slug, github, forge, forge_host],
            )?;
        }
        self.seen.branches.extend(seen);
        let event = self.seen.told(&tx, bump(&tx)?)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Keeps the logo each project's folder was seen to give it, by its path, and tells the projects
    /// again when one differs from what was kept.
    pub(crate) fn logos_seen(&mut self, seen: HashMap<String, String>) -> Result<Option<Event>> {
        if seen == self.seen.logos {
            return Ok(None);
        }
        self.seen.logos = seen;
        let tx = immediate_tx(&mut self.db)?;
        let event = self.seen.told(&tx, bump(&tx)?)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Counts `(active_sessions, archived_sessions)` referencing a repository root `path`.
    pub(crate) fn session_counts_for_path(&self, path: &Path) -> Result<(u32, u32)> {
        let path_str = path.to_string_lossy();
        let mut stmt = self.db.prepare_cached(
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
}
