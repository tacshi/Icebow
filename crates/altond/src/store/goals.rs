use super::*;
use alton_proto::{Goal, GoalEdit};

pub(super) fn load(db: &Connection, projects: &mut [Project]) -> rusqlite::Result<()> {
    let mut query = db.prepare("SELECT data FROM goals WHERE project_path=?1 ORDER BY id DESC")?;
    for project in projects {
        project.goals = query
            .query_map([&project.path], |row| {
                serde_json::from_str(&row.get::<_, String>(0)?)
                    .map_err(|e| rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e)))
            })?
            .collect::<rusqlite::Result<_>>()?;
    }
    Ok(())
}

fn save(tx: &Transaction<'_>, goal: &Goal) -> Result<()> {
    tx.execute("UPDATE goals SET data=? WHERE id=?", params![serde_json::to_string(goal)?, goal.id])?;
    // Projects share one wire event. Keep room for folder metadata and the snapshot envelope.
    let bytes: i64 = tx.query_row(
        "SELECT COALESCE(SUM(length(CAST(data AS BLOB))), 0) FROM goals
         WHERE project_path IN (SELECT path FROM projects)",
        [],
        |row| row.get(0),
    )?;
    if bytes > (alton_proto::MAX_FRAME / 2) as i64 {
        bail!("Goals exceed the project sync limit. Shorten the objective or delete unused goals.")
    }
    Ok(())
}

fn link(tx: &Transaction<'_>, goal: &mut Goal, session: SessionId) -> Result<()> {
    let valid: bool = tx.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM goals g JOIN session_projects p ON COALESCE(p.origin,p.path)=g.project_path
            JOIN sessions s ON s.id=p.session_id
            WHERE g.id=? AND s.id=? AND s.role_meta IS NULL
        )",
        params![goal.id, row(&session)?],
        |r| r.get(0),
    )?;
    if !valid {
        bail!("Choose a session in this project.")
    }
    if !goal.sessions.contains(&session) {
        goal.sessions.push(session);
    }
    Ok(())
}

pub(super) fn link_new(tx: &Transaction<'_>, start: GoalStart, session: i64) -> Result<()> {
    if let GoalStart::Worker(_, shared) = &start {
        for (position, tree) in shared {
            let changed = tx.execute(
                "UPDATE session_projects SET path=?3, origin=path, branch=?4, made=0
                 WHERE session_id=?1 AND position=?2 AND path=?5",
                params![
                    session,
                    *position as i64,
                    tree.at.to_string_lossy(),
                    tree.branch,
                    tree.origin.to_string_lossy()
                ],
            )?;
            if changed != 1 {
                bail!("The worker checkout changed. Refresh the project and retry.")
            }
        }
    }
    let id = match start {
        GoalStart::Member(id) | GoalStart::Coordinator(id) | GoalStart::Worker(id, _) => id,
    };
    let data: String = tx
        .query_row("SELECT data FROM goals WHERE id=?", [id], |r| r.get(0))
        .optional()?
        .context("Goal no longer available.")?;
    let mut goal: Goal = serde_json::from_str(&data)?;
    if goal.completed {
        bail!("Reopen this goal first.")
    }
    let session = SessionId(format!("w{session}"));
    if matches!(start, GoalStart::Coordinator(_)) {
        if let Some(previous) = &goal.coordinator {
            let existing: Option<(String, Option<String>)> = tx
                .query_row("SELECT state, recovery FROM sessions WHERE id=? AND archived=0", [row(previous)?], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            let active = existing.is_some_and(|(state, recovery)| {
                matches!(state.as_str(), "running" | "waiting")
                    || (state == "stopped"
                        && recovery
                            .and_then(|raw| serde_json::from_str::<alton_proto::Recovery>(&raw).ok())
                            .is_some_and(|rec| !rec.given_up && rec.waits()))
            });
            if active {
                bail!("This goal already has a running coordinator.")
            }
        }
        goal.coordinator = Some(session.clone());
    }
    link(tx, &mut goal, session)?;
    save(tx, &goal)
}

fn clean(text: String) -> Result<String> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 500 {
        bail!("Enter 1–500 characters.")
    }
    Ok(text.to_owned())
}

impl Store {
    pub(crate) fn goal_title(&self, id: i64) -> Result<Option<String>> {
        let data: Option<String> =
            self.db.query_row("SELECT data FROM goals WHERE id=?", [id], |r| r.get(0)).optional()?;
        let Some(data) = data else {
            return Ok(None);
        };
        let goal: Goal = serde_json::from_str(&data)?;
        Ok(Some(goal.title))
    }

    pub(crate) fn delegated_goal(&self, parent: &SessionId, folders: &[PathBuf]) -> Result<Option<i64>> {
        let mut stmt = self.db.prepare(
            "SELECT g.data,p.path,p.origin FROM session_projects p
             JOIN goals g ON g.project_path=COALESCE(p.origin,p.path)
             JOIN projects root ON root.path=g.project_path WHERE p.session_id=?",
        )?;
        let mut found = None;
        let mut rows = stmt.query([row(parent)?])?;
        while let Some(r) = rows.next()? {
            let path = PathBuf::from(r.get::<_, String>(1)?);
            let origin = r.get::<_, Option<String>>(2)?.map(PathBuf::from);
            if !origin.is_some_and(|p| folders.contains(&p))
                && !folders.iter().any(|f| crate::projects::matches_checkout(&path, f))
            {
                continue;
            }
            let goal: Goal = serde_json::from_str(&r.get::<_, String>(0)?)?;
            if goal.completed || !goal.sessions.contains(parent) {
                continue;
            }
            if found.is_some_and(|id| id != goal.id) {
                return Ok(None);
            }
            found = Some(goal.id);
        }
        Ok(found)
    }

    pub(crate) fn goal_context(&self, session: &SessionId) -> Result<String> {
        let mut stmt = self.db.prepare(
            "SELECT data, project_path FROM goals WHERE project_path IN (
                SELECT COALESCE(origin,path) FROM session_projects WHERE session_id=?)
             AND project_path IN (SELECT path FROM projects) ORDER BY id",
        )?;
        let mut lines = Vec::new();
        for data in stmt.query_map([row(session)?], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (data, path) = data?;
            let g: Goal = serde_json::from_str(&data)?;
            if !g.completed && g.sessions.contains(session) {
                let mut line = format!("- {}", g.title);
                if !g.objective.is_empty() {
                    line.push_str(&format!(" — {}", g.objective));
                }
                if g.coordinator.as_ref() == Some(session) {
                    let linked = g.sessions.iter().filter(|s| *s != session).map(|s| s.0.as_str()).collect::<Vec<_>>();
                    line.push_str(&format!("\nBaseline checkout: {path}"));
                    if !linked.is_empty() {
                        line.push_str(&format!("\nLinked sessions: {}", linked.join(", ")));
                    }
                }
                lines.push(line);
            }
        }
        Ok(lines.join("\n"))
    }

    pub(crate) fn projects_event(&mut self) -> Result<Event> {
        let tx = self.db.transaction()?;
        let event = Event::Projects { projects: projects(&tx, &self.branches)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(event)
    }

    pub(crate) fn edit_goal(&mut self, project: &ProjectId, id: i64, edit: GoalEdit) -> Result<Event> {
        use GoalEdit::*;
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let path: String = tx
            .query_row("SELECT path FROM projects WHERE id=?", [project_row(project)?], |r| r.get(0))
            .optional()?
            .context("Project no longer available.")?;
        match edit {
            Create(title) => {
                let title = clean(title)?;
                tx.execute("INSERT INTO goals(project_path,data) VALUES (?,'{}')", [path])?;
                save(
                    &tx,
                    &Goal {
                        id: tx.last_insert_rowid(),
                        title,
                        coordinator: None,
                        objective: String::new(),
                        sessions: vec![],
                        completed: false,
                    },
                )?;
            }
            Delete => {
                if tx.execute("DELETE FROM goals WHERE id=? AND project_path=?", params![id, path])? == 0 {
                    bail!("Goal no longer available.")
                }
            }
            change => {
                let data: String = tx
                    .query_row("SELECT data FROM goals WHERE id=? AND project_path=?", params![id, path], |r| r.get(0))
                    .optional()?
                    .context("Goal no longer available.")?;
                let mut g: Goal = serde_json::from_str(&data)?;
                match change {
                    Rename(s) => g.title = clean(s)?,
                    Objective(s) => g.objective = if s.trim().is_empty() { String::new() } else { clean(s)? },
                    Completed(done) => g.completed = done,
                    Session(s, true) => link(&tx, &mut g, s)?,
                    Session(s, false) => {
                        if g.coordinator.as_ref() == Some(&s) {
                            g.coordinator = None;
                        }
                        g.sessions.retain(|v| *v != s)
                    }
                    Create(_) | Delete => unreachable!(),
                }
                save(&tx, &g)?;
            }
        }
        let event = Event::Projects { projects: projects(&tx, &self.branches)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(event)
    }

    /// Updates the open goal led by `session` (clarifying its objective and/or marking it
    /// complete). Only the active lead session for an open goal may call this, and it can never
    /// reopen an already-completed goal.
    pub(crate) fn update_lead_goal(
        &mut self,
        session: &SessionId,
        objective: Option<String>,
        complete: bool,
    ) -> Result<(Goal, Event)> {
        if objective.is_none() && !complete {
            bail!("Pass `objective` and/or `complete: true` to update the goal.")
        }
        let tx = self.db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut stmt = tx.prepare(
            "SELECT g.data FROM goals g
             JOIN projects root ON root.path = g.project_path
             WHERE g.project_path IN (
                 SELECT COALESCE(origin, path) FROM session_projects WHERE session_id = ?
             )
             ORDER BY g.id DESC",
        )?;
        let mut found: Option<Goal> = None;
        for raw in stmt.query_map([row(session)?], |r| r.get::<_, String>(0))? {
            let g: Goal = serde_json::from_str(&raw?)?;
            if g.coordinator.as_ref() == Some(session) && !g.completed {
                found = Some(g);
                break;
            }
        }
        drop(stmt);
        let Some(mut goal) = found else { bail!("This session is not the active lead for an open goal.") };
        if let Some(text) = objective {
            goal.objective = if text.trim().is_empty() { String::new() } else { clean(text)? };
        }
        if complete {
            goal.completed = true;
        }
        save(&tx, &goal)?;
        let event = Event::Projects { projects: projects(&tx, &self.branches)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok((goal, event))
    }
}
