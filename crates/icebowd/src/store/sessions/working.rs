//! Which sessions are at work, read without all that is told of each.

use std::collections::HashMap;

use anyhow::Result;
use icebow_proto::{Recovery, Seq, SessionId, SessionState, Task, TaskState};

use crate::store::{Store, summaries::state_named};

/// Why a single open session keeps the computer awake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WakeKind {
    /// A turn runs, or is retried shortly, or something runs in its background.
    Working,
    /// It waits for the person, since then.
    Waiting { since_ms: u64 },
}

/// Whether anything here is at work that the computer is to stay awake for.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BusyWake {
    /// A turn runs, or is retried shortly, or something runs in the background of a session.
    Working,
    /// The person was asked something: when a session was last asked.
    Asking {
        since_ms: u64,
    },
    Resting,
}

/// A session that is neither settled nor archived, with what says whether it is at work.
struct Open {
    id: SessionId,
    agent: String,
    state: SessionState,
    updated_ms: u64,
    /// Whether it is stopped only until Icebow retries its turn.
    retrying: bool,
    /// Whether anything runs in its background.
    tasks: bool,
}

impl Store {
    fn open_sessions(&self) -> Result<Vec<Open>> {
        let mut of = self.db.prepare_cached(
            "SELECT public_id, coalesce(agent, ''), state, updated_ms, recovery, tasks FROM sessions
             WHERE archived = 0 AND settled = 0
               AND (state IN ('running', 'waiting') OR recovery IS NOT NULL OR tasks IS NOT NULL)",
        )?;
        let mut rows = of.query([])?;
        let mut open = Vec::new();
        while let Some(row) = rows.next()? {
            let state = state_named(row.get_ref(2)?.as_str()?);
            let (recovery, tasks) = (row.get_ref(4)?.as_str_or_null()?, row.get_ref(5)?.as_str_or_null()?);
            let waits =
                recovery.and_then(|kept| serde_json::from_str::<Recovery>(kept).ok()).is_some_and(|of| of.waits());
            let tasks: Vec<Task> = tasks.and_then(|kept| serde_json::from_str(kept).ok()).unwrap_or_default();
            open.push(Open {
                id: SessionId(row.get(0)?),
                agent: row.get(1)?,
                state,
                updated_ms: row.get::<_, i64>(3)? as u64,
                retrying: state == SessionState::Stopped && waits,
                tasks: tasks.iter().any(|task| task.state == TaskState::Running),
            });
        }
        Ok(open)
    }

    /// The current shell sequence and every open session keeping this computer awake, read without
    /// scanning full summaries.
    pub(crate) fn open_wake_sessions(&self) -> Result<(Seq, Vec<(SessionId, WakeKind)>)> {
        let at = self.shell_seq()?;
        let mut awake = Vec::new();
        for one in self.open_sessions()? {
            if one.state == SessionState::Running || one.retrying || one.tasks {
                awake.push((one.id, WakeKind::Working));
            } else if one.state == SessionState::Waiting {
                awake.push((one.id, WakeKind::Waiting { since_ms: one.updated_ms }));
            }
        }
        Ok((at, awake))
    }

    /// Whether anything here is at work, and if the person was asked something, when.
    #[cfg(test)]
    pub(crate) fn busy_wake_state(&self) -> Result<BusyWake> {
        let (_, open) = self.open_wake_sessions()?;
        if open.iter().any(|(_, kind)| matches!(kind, WakeKind::Working)) {
            return Ok(BusyWake::Working);
        }
        let asked = open
            .iter()
            .filter_map(|(_, kind)| match kind {
                WakeKind::Waiting { since_ms } => Some(*since_ms),
                WakeKind::Working => None,
            })
            .max();
        Ok(asked.map_or(BusyWake::Resting, |since_ms| BusyWake::Asking { since_ms }))
    }

    /// How many sessions each agent, by its name in small letters, has a turn of under way or retried.
    pub(crate) fn active_agent_load(&self) -> Result<HashMap<String, usize>> {
        let mut load = HashMap::new();
        for one in self.open_sessions()? {
            let agent = one.agent.trim().to_ascii_lowercase();
            let in_a_turn = matches!(one.state, SessionState::Running | SessionState::Waiting) || one.retrying;
            if in_a_turn && !agent.is_empty() {
                *load.entry(agent).or_insert(0) += 1;
            }
        }
        Ok(load)
    }

    /// Running, unarchived, unsettled sessions with their last `updated_ms`, for host-wide health sweeps.
    pub(crate) fn running_sessions_for_monitor(&self) -> Result<Vec<(SessionId, u64)>> {
        let mut stmt = self.db.prepare_cached(
            "SELECT public_id, updated_ms FROM sessions
             WHERE state = 'running' AND archived = 0 AND settled = 0",
        )?;
        let rows = stmt.query_map([], |r| Ok((SessionId(r.get(0)?), r.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Event, SessionSummary, routing::active_session_load};

    use super::*;
    use crate::store::Taken;

    fn listed(store: &Store) -> Vec<SessionSummary> {
        let Event::Snapshot { sessions, .. } = store.snapshot().unwrap() else { panic!("a snapshot") };
        sessions
    }

    #[test]
    fn what_keeps_the_computer_awake_and_each_agent_busy_is_as_the_sessions_say() {
        let home = std::env::temp_dir().join(format!("icebow-working-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let mut store = Store::open(&home.join("state.sqlite")).unwrap();
        assert_eq!(store.busy_wake_state().unwrap(), BusyWake::Resting);

        let recovery = |retry_ms: u64| format!(r#"{{"turn":1,"why":"Too many at once","retry_ms":{retry_ms}}}"#);
        let task = |state: &str| format!(r#"[{{"id":"t","name":"Serve","state":"{state}"}}]"#);
        let states = [
            ("running", "Codex", None, None, BusyWake::Working),
            ("waiting", "codex ", None, None, BusyWake::Asking { since_ms: 7 }),
            ("waiting", "Claude Code", None, Some(task("running")), BusyWake::Working),
            ("stopped", "Codex", Some(recovery(5)), None, BusyWake::Working),
            ("stopped", "Codex", Some(recovery(0)), None, BusyWake::Resting),
            ("done", "Codex", Some(recovery(5)), Some(task("done")), BusyWake::Resting),
            ("done", "Codex", None, Some(task("running")), BusyWake::Working),
            ("running", "", None, None, BusyWake::Working),
        ];
        for (at, (state, agent, recovery, tasks, wake)) in states.into_iter().enumerate() {
            let taken = Taken { agent, choice: "codex-acp", hops: 0 };
            let Event::Session { session, .. } = store.start("Tides", "Starting", &[], taken, None).unwrap() else {
                panic!("a session begins")
            };
            let id = session.id;
            let set = "UPDATE sessions SET state = ?2, recovery = ?3, tasks = ?4, updated_ms = 7 WHERE public_id = ?1";
            store.db.execute(set, (&id.0, state, recovery, tasks)).unwrap();
            let told = listed(&store).into_iter().find(|one| one.id == id).unwrap();
            assert_eq!(told.recovery.is_some() || told.tasks.len() == 1, matches!(at, 2..=6), "{at} can be read");
            assert_eq!(store.busy_wake_state().unwrap(), wake, "{at}");
            assert_eq!(store.active_agent_load().unwrap(), active_session_load(&listed(&store)).1, "{at}");
            // One that is settled or put away keeps nothing awake.
            let put_away = if at % 2 == 0 { "settled" } else { "archived" };
            let set = format!("UPDATE sessions SET {put_away} = 1 WHERE public_id = ?1");
            store.db.execute(&set, [&id.0]).unwrap();
            assert_eq!(store.busy_wake_state().unwrap(), BusyWake::Resting, "{at}");
            assert_eq!(store.active_agent_load().unwrap(), HashMap::new(), "{at}");
        }
        store.db.execute("UPDATE sessions SET settled = 0, archived = 0", []).unwrap();
        let load = store.active_agent_load().unwrap();
        assert_eq!(load, active_session_load(&listed(&store)).1);
        assert_eq!(load, HashMap::from([("codex".to_owned(), 3), ("claude code".to_owned(), 1)]));
        drop(store);
        let _ = std::fs::remove_dir_all(&home);
    }
}
