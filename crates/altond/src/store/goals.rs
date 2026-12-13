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

pub(super) fn link_new(tx: &Transaction<'_>, id: i64, session: i64) -> Result<()> {
    let data: String = tx
        .query_row("SELECT data FROM goals WHERE id=?", [id], |r| r.get(0))
        .optional()?
        .context("Goal no longer available.")?;
    let mut goal: Goal = serde_json::from_str(&data)?;
    if goal.completed {
        bail!("Reopen this goal first.")
    }
    link(tx, &mut goal, SessionId(format!("w{session}")))?;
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
    pub(crate) fn goal_context(&self, session: &SessionId) -> Result<String> {
        let mut stmt = self.db.prepare(
            "SELECT data FROM goals WHERE project_path IN (
                SELECT COALESCE(origin,path) FROM session_projects WHERE session_id=?)
             AND project_path IN (SELECT path FROM projects) ORDER BY id",
        )?;
        let mut lines = Vec::new();
        for data in stmt.query_map([row(session)?], |r| r.get::<_, String>(0))? {
            let g: Goal = serde_json::from_str(&data?)?;
            if !g.completed && g.sessions.contains(session) {
                let mut line = format!("- {}", g.title);
                if !g.objective.is_empty() {
                    line.push_str(&format!(" — {}", g.objective));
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
                    Session(s, false) => g.sessions.retain(|v| *v != s),
                    Create(_) | Delete => unreachable!(),
                }
                save(&tx, &g)?;
            }
        }
        let event = Event::Projects { projects: projects(&tx, &self.branches)?, seq: bump(&tx)? };
        tx.commit()?;
        Ok(event)
    }
}
