//! How a session begins, and each of its turns after the first.

use std::path::Path;

use anyhow::{Result, bail};
use icebow_proto::{Asker, Event, Item, Project, SessionId, SessionSchedule, SessionSidecar};
use rusqlite::{OptionalExtension, Transaction, params};

use crate::{
    files::Worktree,
    store::{
        Store,
        database::immediate_tx,
        items::{Timed, put, seq},
        now_ms,
        places::Kept,
        summaries::{agents_from, changed, new_session_id, push_agent},
    },
};

struct Opening<'a> {
    shared: &'a [(usize, Worktree)],
    title: &'a str,
    says: &'a str,
    taken: Taken<'a>,
    asked: bool,
    asked_by: Option<String>,
    started_by: Option<String>,
    role: Option<String>,
    schedule: Option<String>,
}

/// The places of chosen projects: a session makes its own worktree of a repository not on trunk, which
/// is read from the repository's own files, without starting git.
fn chosen_places(projects: &[Project]) -> Vec<(String, String, bool)> {
    let made = |project: &Project| !project.repository || crate::files::on_trunk(Path::new(&project.path));
    projects.iter().map(|project| (project.name.clone(), project.path.clone(), made(project))).collect()
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Taken<'a> {
    pub agent: &'a str,
    pub choice: &'a str,
    pub hops: u32,
}

impl Store {
    #[cfg(test)]
    pub(crate) fn start(
        &mut self,
        title: &str,
        says: &str,
        projects: &[Project],
        taken: Taken<'_>,
        from: Option<&Asker>,
    ) -> Result<Event> {
        self.start_with_shared(title, says, projects, taken, from, &[])
    }

    #[cfg(test)]
    pub(crate) fn start_with_shared(
        &mut self,
        title: &str,
        says: &str,
        projects: &[Project],
        taken: Taken<'_>,
        from: Option<&Asker>,
        shared: &[(usize, Worktree)],
    ) -> Result<Event> {
        self.start_with_shared_and_schedule(title, says, projects, taken, from, None, shared, None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_with_shared_and_schedule(
        &mut self,
        title: &str,
        says: &str,
        projects: &[Project],
        taken: Taken<'_>,
        from: Option<&Asker>,
        started_by: Option<&Asker>,
        shared: &[(usize, Worktree)],
        schedule: Option<&SessionSchedule>,
    ) -> Result<Event> {
        let asked_by = from.map(serde_json::to_string).transpose()?;
        let started_by = started_by.map(serde_json::to_string).transpose()?;
        let schedule = schedule.map(serde_json::to_string).transpose()?;
        self.open_session(
            Opening { shared, title, says, taken, asked: true, asked_by, started_by, role: None, schedule },
            &chosen_places(projects),
        )
    }

    /// Creates a draft parent session (`turns = 0`, resting in `done` state) when the user opens a
    /// blank New Session directly with `@brainstormer` or another role sidecar before starting Main.
    pub(crate) fn begin_draft(
        &mut self,
        title: &str,
        says: &str,
        projects: &[Project],
        taken: Taken<'_>,
    ) -> Result<Event> {
        let opening = Opening {
            shared: &[],
            title,
            says,
            taken,
            asked: false,
            asked_by: None,
            started_by: None,
            role: None,
            schedule: None,
        };
        self.open_session(opening, &chosen_places(projects))
    }

    /// Creates a `@provider` sidecar session working in `places`, its parent's own folders (`made = 0`,
    /// so the parent alone clears its worktree); `host::sessions::sidecars` binds it to the parent.
    pub(crate) fn begin_role(
        &mut self,
        title: &str,
        says: &str,
        places: &[Kept],
        taken: Taken<'_>,
        role: &SessionSidecar,
    ) -> Result<Event> {
        let shared: Vec<_> =
            places.iter().map(|place| (place.name.clone(), place.path.display().to_string(), false)).collect();
        let role = Some(serde_json::to_string(role)?);
        self.open_session(
            Opening {
                shared: &[],
                title,
                says,
                taken,
                asked: true,
                asked_by: None,
                started_by: None,
                role,
                schedule: None,
            },
            &shared,
        )
    }

    /// A new session in `places` (name, path, and whether the session made it): asked, it starts
    /// running its first turn; not, it rests as a draft with none.
    fn open_session(&mut self, opening: Opening<'_>, places: &[(String, String, bool)]) -> Result<Event> {
        let Opening { shared, title, says, taken, asked, asked_by, started_by, role, schedule } = opening;
        let tx = immediate_tx(&mut self.db)?;
        let now = now_ms();
        let agents = push_agent(Vec::new(), taken.agent);
        let kept_agents = (!agents.is_empty()).then(|| serde_json::to_string(&agents)).transpose()?;
        let (state, turns) = if asked { ("running", 1) } else { ("done", 0) };
        let public_id = new_session_id(&tx)?;
        let title_settled = role.is_some();
        tx.execute(
            "INSERT INTO sessions (public_id, title, asked, state, says, updated_ms, turns, agent, agents, since_ms, agent_choice, hops, created_ms, asked_by, role_meta, title_settled, schedule_meta, started_by)
             VALUES (?13, ?1, CASE WHEN ?10 THEN ?1 END, ?11, ?2, ?3, ?12, ?4, ?5, ?3, ?6, ?7, ?3, ?8, ?9, ?14, ?15, ?16)",
            params![
                title,
                says,
                now,
                taken.agent,
                kept_agents,
                taken.choice,
                taken.hops,
                asked_by,
                role,
                asked,
                state,
                turns,
                public_id.0,
                title_settled,
                schedule,
                started_by,
            ],
        )?;
        let id = tx.last_insert_rowid();
        for (position, (name, path, made)) in places.iter().enumerate() {
            tx.execute(
                "INSERT INTO session_projects (session_id, position, name, path, made) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, position as i64, name, path, made],
            )?;
        }
        for (position, tree) in shared {
            let changed = tx.execute(
                "UPDATE session_projects SET path = ?3, origin = path, branch = ?4, made = 0
                 WHERE session_id = ?1 AND position = ?2 AND path = ?5",
                params![id, *position as i64, tree.at.to_string_lossy(), tree.branch, tree.origin.to_string_lossy()],
            )?;
            if changed != 1 {
                bail!("The worker checkout changed. Refresh the project and retry.")
            }
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    pub(crate) fn again(
        &mut self,
        session: &SessionId,
        mut said: Item,
        says: &str,
        taken: Taken<'_>,
        queued: Option<&str>,
    ) -> Result<Option<(Timed, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let prior: Option<String> =
            tx.query_row("SELECT agents FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten();
        let history = push_agent(agents_from(prior), taken.agent);
        let kept_agents = (!history.is_empty()).then(|| serde_json::to_string(&history)).transpose()?;
        let continues = !matches!(said, Item::Said { .. });
        let place = tx
            .query_row(
                "UPDATE sessions SET state = 'running', settled = 0,
                 settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END,
                 next = NULL, items = items + 1, turns = turns + 1,
                 says = ?2, updated_ms = ?3,
                 since_ms = CASE WHEN ?7 AND since_ms > 0 THEN since_ms ELSE ?3 END,
                 agent = ?4, agents = coalesce(?6, agents), archived = 0,
                 hops = ?5, paused = NULL, stall_warning = NULL,
                 title_settled = CASE WHEN NOT ?7 AND turns > 0 THEN 1 ELSE title_settled END
                 WHERE id = ?1 AND state NOT IN ('running', 'waiting') AND id NOT IN moving RETURNING items",
                params![id, says, now_ms(), taken.agent, taken.hops, kept_agents, continues],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        tx.execute(
            "UPDATE session_projects SET branch = ?2, made = 1
             WHERE session_id = ?1 AND origin IS NOT NULL AND branch IS NULL",
            params![id, session.0],
        )?;
        if continues {
            let (turn, raw_handed): (i64, Option<String>) =
                tx.query_row("SELECT turns, handed FROM sessions WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let turn = turn as u64;
            if let Some(mut handed) = raw_handed.and_then(|s| serde_json::from_str::<icebow_proto::Handed>(&s).ok())
                && handed.changed_turn.unwrap_or(1) + 1 == turn
            {
                handed.changed_turn = Some(turn);
                tx.execute(
                    "UPDATE sessions SET handed = ?2 WHERE id = ?1",
                    params![id, serde_json::to_string(&handed)?],
                )?;
            }
        }
        if let Some(queued) = queued {
            let mut held = Self::held_in(&tx, id)?;
            if held.first().and_then(|entry| entry["id"].as_str()) != Some(queued) {
                bail!("That message is no longer next in the queue.")
            }
            let turn: i64 = tx.query_row("SELECT turns FROM sessions WHERE id = ?1", [id], |r| r.get(0))?;
            let Item::Said { delivery, .. } = &mut said else { bail!("Only a message can leave the queue.") };
            *delivery = Some(icebow_proto::Delivery { held: queued.to_owned(), turn: turn as u64 });
            held.remove(0);
            Self::write_held(&tx, id, &held)?;
        }
        let timed = put(&tx, id, place, &said)?;
        // Any steers carried over from a previous stopped turn are already included in the new
        // turn's opening prompt, so they must not look like a brand-new mid-turn steer to wait tools.
        tx.execute("UPDATE session_steers SET saw_step_done = 1 WHERE session_id = ?1", [id])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    pub(crate) fn begin_compact(
        &mut self,
        session: &SessionId,
        item: &Item,
        says: &str,
        taken: Taken<'_>,
        queued: Option<&str>,
    ) -> Result<Option<(Timed, Event)>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        let prior: Option<String> =
            tx.query_row("SELECT agents FROM sessions WHERE id = ?1", [id], |r| r.get(0)).optional()?.flatten();
        let history = push_agent(agents_from(prior), taken.agent);
        let kept_agents = (!history.is_empty()).then(|| serde_json::to_string(&history)).transpose()?;
        let place = tx
            .query_row(
                "UPDATE sessions SET state = 'running', settled = 0,
                 settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END,
                 next = NULL, items = items + 1, turns = turns + 1,
                 says = ?2, updated_ms = ?3, since_ms = ?3, agent = ?4, agents = coalesce(?6, agents), archived = 0,
                 hops = ?5, paused = NULL, recovery = NULL, stall_warning = NULL, title_settled = 1
                 WHERE id = ?1 AND state NOT IN ('running', 'waiting') AND id NOT IN moving RETURNING items",
                params![id, says, now_ms(), taken.agent, taken.hops, kept_agents],
                seq,
            )
            .optional()?;
        let Some(place) = place else { return Ok(None) };
        tx.execute(
            "UPDATE session_projects SET branch = ?2, made = 1
             WHERE session_id = ?1 AND origin IS NOT NULL AND branch IS NULL",
            params![id, session.0],
        )?;
        if let Some(queued) = queued {
            let mut held = Self::held_in(&tx, id)?;
            if held.first().and_then(|entry| entry["id"].as_str()) != Some(queued) {
                bail!("That message is no longer next in the queue.")
            }
            held.remove(0);
            Self::write_held(&tx, id, &held)?;
        }
        let timed = put(&tx, id, place, item)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some((timed, event)))
    }

    pub(crate) fn woke(&mut self, session: &SessionId, says: &str) -> Result<Option<Event>> {
        let Some(id) = self.lookup_row(session)? else { return Ok(None) };
        let tx = immediate_tx(&mut self.db)?;
        if !Self::wake_done_session(&tx, id, says)? {
            return Ok(None);
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    fn wake_done_session(tx: &Transaction<'_>, id: i64, says: &str) -> Result<bool> {
        let now = tx.execute(
            "UPDATE sessions SET state = 'running', settled = 0,
             settled_turns = CASE WHEN settled != 0 THEN turns ELSE settled_turns END,
             next = NULL, says = ?2, updated_ms = ?3, since_ms = ?3
             WHERE id = ?1 AND state = 'done'",
            params![id, says, now_ms()],
        )?;
        Ok(now > 0)
    }
}
