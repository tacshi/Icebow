//! Sessions that move between computers: how far each has got, and all that is kept of one, taken out
//! to be sent and put in where it arrives.

use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
};

use anyhow::{Result, bail};
use icebow_proto::{Call, Event, Item, MoveStage, Saying, SessionId, SessionMove};
use rusqlite::{Connection, OptionalExtension, Transaction, params, types::ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{Store, changed, held_in, immediate_tx, lookup_row, now_ms, row_in};
use crate::files::Repath;

/// A row as it goes to another computer: what each column holds, by its name.
type Row = Map<String, Value>;

/// Rows kept of a session beside its own: the table, the column that says whose they are, what goes
/// along of each, and in which order.
struct Kind {
    table: &'static str,
    of: &'static str,
    columns: &'static [&'static str],
    order: &'static str,
}

/// What goes along of a session itself. What it was allowed to do stays: that was allowed for one
/// computer. So does what goes on with its turn there, such as tasks, claims and retries.
const SESSION: &[&str] = &[
    "title",
    "title_settled",
    "asked",
    "asked_by",
    "started_by",
    "state",
    "says",
    "next",
    "updated_ms",
    "since_ms",
    "created_ms",
    "items",
    "turns",
    "settled_turns",
    "changes",
    "git_work",
    "handed",
    "attached",
    "chosen",
    "held",
    "draft",
    "agents",
    "context_usage",
    "forks",
    "hops",
    "pinned",
    "pr_watch",
    "schedule_meta",
];
const ITEMS: Kind = Kind { table: "items", of: "session_id", columns: &["seq", "body", "at_ms"], order: "seq" };
/// What the person said while a turn ran that may not have been answered yet.
const STEERS: Kind =
    Kind { table: "session_steers", of: "session_id", columns: &["seq", "saw_step_done"], order: "seq" };
/// Which projects its agent was told of, and where in the conversation.
const TOLD_PROJECTS: Kind =
    Kind { table: "session_told_projects", of: "session_id", columns: &["seq", "folders"], order: "seq" };
const TURNS: Kind = Kind {
    table: "turns",
    of: "session_id",
    columns: &["turn", "position", "name", "path", "before", "after", "files", "branch", "head", "said", "shown"],
    order: "turn, position",
};
const LINKS: Kind = Kind {
    table: "session_github_links",
    of: "session_id",
    columns: &[
        "forge",
        "forge_host",
        "kind",
        "repo",
        "number",
        "title",
        "url",
        "state",
        "head_sha",
        "draft",
        "linked_ms",
        "linked_turn",
    ],
    order: "linked_ms",
};
const PLUGIN_LINKS: Kind = Kind {
    table: "session_plugin_links",
    of: "session_id",
    columns: &["plugin", "item_id", "kind_label", "title", "url", "canvas", "linked_ms"],
    order: "linked_ms",
};
const CANVASES: Kind = Kind {
    table: "canvases",
    of: "scope",
    columns: &[
        "producer",
        "id",
        "title",
        "rev",
        "html",
        "state",
        "focus",
        "updated_ms",
        "display",
        "height",
        "mcp_app",
    ],
    order: "producer, id",
};
const CANVAS_EVENTS: Kind = Kind {
    table: "canvas_events",
    of: "scope",
    columns: &["producer", "canvas_id", "action", "payload", "at_ms"],
    order: "seq",
};

/// All that is kept of a session, on its way to another computer.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct PackedSession {
    session: Row,
    items: Vec<Row>,
    steers: Vec<Row>,
    #[serde(default)]
    told_projects: Vec<Row>,
    turns: Vec<Row>,
    links: Vec<Row>,
    plugin_links: Vec<Row>,
    canvases: Vec<Row>,
    canvas_events: Vec<Row>,
}

/// A folder a session works in where it arrives, in place of the one at `position` it had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Placed {
    pub position: u32,
    pub name: String,
    pub path: PathBuf,
    pub origin: PathBuf,
    pub branch: String,
    pub made: bool,
}

/// With which agent a session goes on where it arrives: `session` names what that agent remembers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct GoesOnWith {
    pub name: String,
    pub choice: String,
    pub session: Option<String>,
}

/// The snapshots a turn is kept as.
const SNAPSHOTS: [&str; 3] = ["before", "after", "shown"];

impl PackedSession {
    /// Changes what was said and done, where `change` says it did.
    pub(crate) fn change_items(&mut self, mut change: impl FnMut(&mut Item) -> bool) -> Result<()> {
        for row in &mut self.items {
            let Some(mut item) = row["body"].as_str().and_then(|body| serde_json::from_str::<Item>(body).ok()) else {
                continue;
            };
            if item != Item::Unknown && change(&mut item) {
                row.insert("body".into(), serde_json::to_string(&item)?.into());
            }
        }
        Ok(())
    }

    /// Changes the messages that wait to be sent.
    pub(crate) fn change_held(&mut self, mut change: impl FnMut(&mut Saying)) -> Result<()> {
        let Some(held) = self.session.get("held").and_then(Value::as_str) else { return Ok(()) };
        let mut held: Vec<Value> = serde_json::from_str(held)?;
        for entry in &mut held {
            let call = &mut entry["sent"]["call"];
            if let Ok(Call::Send(mut said)) = serde_json::from_value(call.clone()) {
                change(&mut said);
                *call = serde_json::to_value(Call::Send(said))?;
            }
        }
        self.session.insert("held".into(), serde_json::to_string(&held)?.into());
        Ok(())
    }

    /// The commits the repository at `position` was kept as, turn by turn.
    pub(crate) fn snapshots(&self, position: u32) -> BTreeSet<String> {
        let of = self.turns.iter().filter(|row| row["position"] == position);
        of.flat_map(|row| SNAPSHOTS.iter().filter_map(|kept| row[*kept].as_str().map(str::to_owned))).collect()
    }

    /// Names the snapshots of the repository at `position` as `trees` has them. A turn whose first is
    /// gone goes with it: there is nothing to compare it with.
    pub(crate) fn name_snapshots(&mut self, position: u32, trees: &HashMap<String, String>) {
        self.turns.retain_mut(|row| {
            if row["position"] != position {
                return true;
            }
            for kept in SNAPSHOTS {
                let tree = row[kept].as_str().and_then(|commit| trees.get(commit));
                row.insert(kept.into(), tree.map_or(Value::Null, |tree| tree.as_str().into()));
            }
            !row["before"].is_null()
        });
    }

    /// Has only the turns of the repositories at `positions`, the ones that come along.
    pub(crate) fn keep_turns_of(&mut self, positions: &BTreeSet<u32>) {
        self.turns.retain(|row| row["position"].as_u64().is_some_and(|at| positions.contains(&(at as u32))));
    }

    /// Names the places in it as they are here.
    pub(crate) fn repath(&mut self, places: &Repath) {
        let read = |row: &mut Row, column: &str| {
            if let Some(kept) = row.get(column).and_then(Value::as_str) {
                let named = places.line(kept);
                row.insert(column.into(), named.into());
            }
        };
        for row in &mut self.items {
            read(row, "body");
        }
        for row in &mut self.turns {
            read(row, "path");
        }
        for row in &mut self.told_projects {
            read(row, "folders");
        }
        for column in ["held", "attached", "draft", "pr_watch"] {
            read(&mut self.session, column);
        }
    }

    /// Takes out what only the agent before knows how to use, for `agent` to go on without its memory:
    /// the messages it could go back to, how full it was and, of another agent, its options.
    pub(crate) fn forget_agent(&mut self, agent: &str) {
        let read = |row: &Row| row["body"].as_str().and_then(|body| serde_json::from_str::<Item>(body).ok());
        self.items.retain(|row| !matches!(read(row), Some(Item::Point { .. })));
        self.session.insert("context_usage".into(), Value::Null);
        self.session.insert("forks".into(), 0.into());
        let agents = self.session.get("agents").and_then(Value::as_str);
        let agents: Vec<String> = agents.and_then(|kept| serde_json::from_str(kept).ok()).unwrap_or_default();
        if agents.last().is_some_and(|last| last != agent) {
            self.session.insert("chosen".into(), Value::Null);
        }
    }
}

fn read_rows(db: &Connection, kind: &Kind, of: &dyn rusqlite::ToSql) -> Result<Vec<Row>> {
    let Kind { table, of: owner, columns, order } = kind;
    let asked = format!("SELECT {} FROM {table} WHERE {owner} = ?1 ORDER BY {order}", columns.join(", "));
    let mut asked = db.prepare(&asked)?;
    let rows = asked.query_map([of], |row| read_row(row, columns))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn read_row(row: &rusqlite::Row<'_>, columns: &[&str]) -> rusqlite::Result<Row> {
    let mut read = Row::new();
    for (at, column) in columns.iter().enumerate() {
        let value = match row.get_ref(at)? {
            ValueRef::Integer(number) => number.into(),
            ValueRef::Real(number) => number.into(),
            ValueRef::Text(text) => String::from_utf8_lossy(text).into(),
            ValueRef::Null | ValueRef::Blob(_) => Value::Null,
        };
        read.insert((*column).to_owned(), value);
    }
    Ok(read)
}

/// What `row` has for `column`, to be kept.
fn kept_value(row: &Row, column: &str) -> Result<rusqlite::types::Value> {
    use rusqlite::types::Value as Kept;
    Ok(match row.get(column) {
        None | Some(Value::Null) => Kept::Null,
        Some(Value::Bool(yes)) => Kept::Integer((*yes).into()),
        Some(Value::Number(number)) => match number.as_i64() {
            Some(whole) => Kept::Integer(whole),
            None => Kept::Real(number.as_f64().unwrap_or_default()),
        },
        Some(Value::String(text)) => Kept::Text(text.clone()),
        Some(other) => bail!("{column} came as {other}, which is not kept"),
    })
}

/// Keeps `rows` in place of the ones that are here.
fn write_rows(tx: &Transaction<'_>, kind: &Kind, of: &dyn rusqlite::ToSql, rows: &[Row]) -> Result<()> {
    tx.execute(&format!("DELETE FROM {} WHERE {} = ?1", kind.table, kind.of), [of])?;
    for row in rows {
        // One that says nothing for a column has what that starts with.
        let said: Vec<&str> = kind.columns.iter().copied().filter(|column| !row[*column].is_null()).collect();
        let marks: Vec<String> = (0..said.len()).map(|n| format!("?{}", n + 2)).collect();
        let put =
            format!("INSERT INTO {} ({}, {}) VALUES (?1, {})", kind.table, kind.of, said.join(", "), marks.join(", "),);
        let kept: Vec<rusqlite::types::Value> =
            said.iter().map(|column| kept_value(row, column)).collect::<Result<_>>()?;
        let mut told: Vec<&dyn rusqlite::ToSql> = vec![of];
        told.extend(kept.iter().map(|value| value as &dyn rusqlite::ToSql));
        tx.prepare_cached(&put)?.execute(told.as_slice())?;
    }
    Ok(())
}

fn stage_name(stage: MoveStage) -> String {
    serde_json::to_value(stage).ok().and_then(|name| name.as_str().map(str::to_owned)).unwrap_or_default()
}

fn scope(session: &SessionId) -> String {
    format!("session:{}", session.0)
}

impl Store {
    /// How far `session` has moved, if it ever did.
    pub(crate) fn move_of(&self, session: &SessionId) -> Result<Option<SessionMove>> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(None) };
        let told: Option<String> = self
            .db
            .query_row("SELECT told FROM session_moves WHERE session_id = ?1", [id], |row| row.get(0))
            .optional()?;
        Ok(told.and_then(|told| serde_json::from_str(&told).ok()))
    }

    /// Whether `session` waits to move once its turn ends, or is on its way: what was said to it
    /// meanwhile goes with it, rather than begin another turn here.
    pub(crate) fn is_moving(&self, session: &SessionId) -> Result<bool> {
        let moved = self.move_of(session)?;
        Ok(moved.is_some_and(|moved| moved.stage == MoveStage::Waits || moved.under_way()))
    }

    /// Refuses a session that went on at another computer: what is here is a copy.
    pub(crate) fn is_no_copy(&self, session: &SessionId) -> Result<()> {
        match self.move_of(session)? {
            Some(moved) if moved.is_copy() => {
                bail!("This session moved to {}. Go on with it there.", moved.computer)
            }
            _ => Ok(()),
        }
    }

    /// Refuses a session that is on its way to another computer, or went on there.
    pub(crate) fn stays_here(&self, session: &SessionId) -> Result<()> {
        self.is_no_copy(session)?;
        match self.move_of(session)? {
            Some(moved) if moved.under_way() => {
                bail!("This session is moving to {}. Wait until it is there, or cancel the move.", moved.computer)
            }
            _ => Ok(()),
        }
    }

    /// Keeps how far `session` has moved.
    pub(crate) fn set_move(&mut self, session: &SessionId, moved: &SessionMove) -> Result<Event> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        put_move(&tx, id, moved)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Has `session` set out, as `moved` says, unless it is archived, or a turn is under way in it that
    /// is not to be stopped. Nothing new begins in it from then on.
    pub(crate) fn set_out(
        &mut self,
        session: &SessionId,
        moved: &SessionMove,
        in_a_turn: bool,
    ) -> Result<Option<Event>> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        let ready = tx.execute(
            "UPDATE sessions SET settled = 0
             WHERE id = ?1 AND archived = 0 AND (?2 OR state NOT IN ('running', 'waiting'))",
            params![id, in_a_turn],
        )?;
        if ready == 0 {
            return Ok(None);
        }
        put_move(&tx, id, moved)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// Leaves only a copy of `session` here, with nothing that still goes on in it, unless a message
    /// not in `told` waits to be sent: it is to follow the session first.
    pub(crate) fn leave(&mut self, session: &SessionId, left: &SessionMove, told: &[String]) -> Result<Option<Event>> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        let waits = |entry: &Value| entry["id"].as_str().is_some_and(|held| !told.iter().any(|told| told == held));
        if held_in(&tx, id)?.iter().any(waits) {
            return Ok(None);
        }
        tx.execute(
            "UPDATE sessions SET held = NULL, draft = NULL, request = NULL, tasks = NULL, ci = NULL, pr_watch = NULL,
                 paused = NULL, recovery = NULL, stall_warning = NULL, pinned = 0
             WHERE id = ?1",
            [id],
        )?;
        put_move(&tx, id, left)?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// What was to be sent with the message `held`, which waits in `session`.
    pub(crate) fn held_message(&self, session: &SessionId, held: &str) -> Result<Option<Value>> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(None) };
        let found = held_in(&self.db, id)?.into_iter().find(|entry| entry["id"] == held);
        Ok(found.map(|mut entry| entry["sent"].take()))
    }

    /// The parcel `session` came here in last, if it did.
    pub(crate) fn came_in(&self, session: &SessionId) -> Result<Option<String>> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(None) };
        let came = self.db.query_row("SELECT parcel FROM session_moves WHERE session_id = ?1", [id], |row| row.get(0));
        Ok(came.optional()?.flatten())
    }

    /// Lets go of the move of `session`, which is where it was, but for the parcel it came here in: the
    /// computer it came from may ask about that yet.
    pub(crate) fn forget_move(&mut self, session: &SessionId) -> Result<Event> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        tx.execute(
            "UPDATE session_moves SET stage = '', told = '', asked = NULL, left_as = NULL WHERE session_id = ?1",
            [id],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Keeps what was asked of the move `session` is in, to go on with it after a restart.
    pub(crate) fn keep_asked_move(&mut self, session: &SessionId, asked: &str) -> Result<()> {
        let id = row_in(&self.db, session)?;
        self.db.execute("UPDATE session_moves SET asked = ?2 WHERE session_id = ?1", params![id, asked])?;
        Ok(())
    }

    /// Keeps how `session` was here as it left, to bring that up to date should it come back.
    pub(crate) fn keep_left_as(&mut self, session: &SessionId, left: &str) -> Result<()> {
        let id = row_in(&self.db, session)?;
        self.db.execute("UPDATE session_moves SET left_as = ?2 WHERE session_id = ?1", params![id, left])?;
        Ok(())
    }

    /// How `session` was here as it left.
    pub(crate) fn left_as(&self, session: &SessionId) -> Result<Option<String>> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(None) };
        let left = self.db.query_row("SELECT left_as FROM session_moves WHERE session_id = ?1", [id], |row| row.get(0));
        Ok(left.optional()?.flatten())
    }

    /// The sessions with a move, each with what was asked of it.
    pub(crate) fn moves(&self) -> Result<Vec<(SessionId, SessionMove, Option<String>)>> {
        let mut asked = self.db.prepare(
            "SELECT COALESCE(sessions.public_id, 'w' || sessions.id), told, session_moves.asked
             FROM session_moves JOIN sessions ON sessions.id = session_id ORDER BY session_id",
        )?;
        let rows = asked.query_map([], |row| Ok((row.get(0)?, row.get::<_, String>(1)?, row.get(2)?)))?;
        let mut moves = Vec::new();
        for row in rows {
            let (session, told, asked) = row?;
            if let Ok(moved) = serde_json::from_str(&told) {
                moves.push((SessionId(session), moved, asked));
            }
        }
        Ok(moves)
    }

    /// Takes out all that is kept of `session`, to be sent.
    pub(crate) fn pack_session(&self, session: &SessionId) -> Result<PackedSession> {
        let id = row_in(&self.db, session)?;
        let scope = scope(session);
        let asked = format!("SELECT {} FROM sessions WHERE id = ?1", SESSION.join(", "));
        Ok(PackedSession {
            session: self.db.query_row(&asked, [id], |row| read_row(row, SESSION))?,
            items: read_rows(&self.db, &ITEMS, &id)?,
            steers: read_rows(&self.db, &STEERS, &id)?,
            told_projects: read_rows(&self.db, &TOLD_PROJECTS, &id)?,
            turns: read_rows(&self.db, &TURNS, &id)?,
            links: read_rows(&self.db, &LINKS, &id)?,
            plugin_links: read_rows(&self.db, &PLUGIN_LINKS, &id)?,
            canvases: read_rows(&self.db, &CANVASES, &scope)?,
            canvas_events: read_rows(&self.db, &CANVAS_EVENTS, &scope)?,
        })
    }

    /// Puts in a session that arrives as `packed`, under the id it has always had. A copy it left here
    /// gives way to it: what was unlinked, removed or done over since is not to come up again.
    pub(crate) fn put_in_session(
        &mut self,
        session: &SessionId,
        packed: &PackedSession,
        placed: &[Placed],
        agent: &GoesOnWith,
        moved: &SessionMove,
        parcel: &str,
    ) -> Result<Event> {
        if !session.is_valid() {
            bail!("no session {}", session.0);
        }
        let tx = immediate_tx(&mut self.db)?;
        let id = match lookup_row(&tx, session)? {
            Some(id) => id,
            None => {
                tx.execute(
                    "INSERT INTO sessions (public_id, title, state, says, updated_ms) VALUES (?1, '', 'done', '', ?2)",
                    params![session.0, now_ms()],
                )?;
                tx.last_insert_rowid()
            }
        };
        for column in SESSION.iter().filter(|column| packed.session.contains_key(**column)) {
            let kept = kept_value(&packed.session, column)?;
            tx.execute(&format!("UPDATE sessions SET {column} = ?2 WHERE id = ?1"), params![id, kept])?;
        }
        tx.execute(
            "UPDATE sessions SET agent = ?2, agent_choice = ?3, agent_session = ?4, settled = 0, archived = 0,
                 request = NULL, tasks = NULL, ci = NULL, paused = NULL, recovery = NULL, stall_warning = NULL,
                 prepare_failure = NULL
             WHERE id = ?1",
            params![id, agent.name, agent.choice, agent.session],
        )?;
        write_rows(&tx, &ITEMS, &id, &packed.items)?;
        write_rows(&tx, &STEERS, &id, &packed.steers)?;
        write_rows(&tx, &TOLD_PROJECTS, &id, &packed.told_projects)?;
        write_rows(&tx, &TURNS, &id, &packed.turns)?;
        write_rows(&tx, &LINKS, &id, &packed.links)?;
        write_rows(&tx, &PLUGIN_LINKS, &id, &packed.plugin_links)?;
        let scope = scope(session);
        write_rows(&tx, &CANVASES, &scope, &packed.canvases)?;
        write_rows(&tx, &CANVAS_EVENTS, &scope, &packed.canvas_events)?;
        tx.execute(
            "UPDATE sessions SET items = max(items, (SELECT coalesce(max(seq), 0) FROM items WHERE session_id = ?1))
             WHERE id = ?1",
            [id],
        )?;
        tx.execute("DELETE FROM session_projects WHERE session_id = ?1", [id])?;
        for Placed { position, name, path, origin, branch, made } in placed {
            tx.execute(
                "INSERT INTO session_projects (session_id, position, name, path, origin, branch, made)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![id, position, name, path.to_string_lossy(), origin.to_string_lossy(), branch, made],
            )?;
        }
        tx.execute("DELETE FROM session_moves WHERE session_id = ?1", [id])?;
        put_move(&tx, id, moved)?;
        tx.execute("UPDATE session_moves SET parcel = ?2 WHERE session_id = ?1", params![id, parcel])?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(event)
    }

    /// Has a copy that is no longer kept, and whose worktrees are gone, go with what is archived.
    pub(crate) fn archive_copy(&mut self, session: &SessionId) -> Result<()> {
        let tx = immediate_tx(&mut self.db)?;
        let id = row_in(&tx, session)?;
        tx.execute("UPDATE sessions SET archived = 1, settled = 1 WHERE id = ?1", [id])?;
        // A session is kept for as long as there is a branch that Icebow made for it.
        tx.execute("UPDATE session_projects SET branch = NULL, made = 0 WHERE session_id = ?1", [id])?;
        tx.commit()?;
        Ok(())
    }
}

fn put_move(tx: &Transaction<'_>, id: i64, moved: &SessionMove) -> Result<()> {
    tx.execute(
        "INSERT INTO session_moves (session_id, stage, told) VALUES (?1, ?2, ?3)
         ON CONFLICT (session_id) DO UPDATE SET stage = excluded.stage, told = excluded.told",
        params![id, stage_name(moved.stage), serde_json::to_string(moved)?],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use icebow_proto::{HostId, SessionState, StepDetail};
    use serde_json::json;

    use super::*;
    use crate::store::Taken;

    fn store(name: &str) -> (PathBuf, Store) {
        let home = std::env::temp_dir().join(format!("icebow-store-moving-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let store = Store::open(&home.join("host.db")).unwrap();
        (home, store)
    }

    fn at(stage: MoveStage) -> SessionMove {
        let (host, computer) = (HostId("h1".into()), "RockyMac".to_owned());
        SessionMove { stage, host, computer, agent: String::new(), sent: 0, total: 0, why: None, at_ms: 1 }
    }

    fn begun(store: &mut Store) -> SessionId {
        let taken = Taken { agent: "Claude Code", choice: "claude-agent-acp", hops: 0 };
        let begun = store.start("Fix the tides", "Starting", &[], taken, None).unwrap();
        let Event::Session { session, .. } = begun else { panic!("a session begins") };
        store.append(&session.id, &step("Read /there/tides/a.txt"), None).unwrap();
        store.settle(&session.id, SessionState::Done, "Done.").unwrap();
        session.id
    }

    fn step(text: &str) -> Item {
        Item::Step { text: text.into(), moment: false, detail: None::<StepDetail> }
    }

    fn said(store: &Store, session: &SessionId) -> Vec<String> {
        let words = |item| match item {
            Item::Step { text, .. } => Some(text),
            _ => None,
        };
        store.items_after(session, None).unwrap().into_iter().filter_map(|timed| words(timed.item)).collect()
    }

    fn agent(session: Option<&str>) -> GoesOnWith {
        let (name, choice) = ("Claude Code".to_owned(), "claude-agent-acp".to_owned());
        GoesOnWith { name, choice, session: session.map(str::to_owned) }
    }

    #[test]
    fn a_session_sets_out_once_its_turn_is_over_and_not_once_it_is_archived() {
        let (home, mut store) = store("sets-out");
        let id = begun(&mut store);
        store.set_move(&id, &at(MoveStage::Waits)).unwrap();
        store.archive(&id, true).unwrap();
        assert!(store.set_out(&id, &at(MoveStage::Packing), true).unwrap().is_none());
        assert_eq!(store.move_of(&id).unwrap().unwrap().stage, MoveStage::Waits);
        store.archive(&id, false).unwrap();
        store.db.execute("UPDATE sessions SET state = 'running'", []).unwrap();
        assert!(store.set_out(&id, &at(MoveStage::Packing), false).unwrap().is_none());
        assert!(store.set_out(&id, &at(MoveStage::Packing), true).unwrap().is_some());
        assert_eq!(store.move_of(&id).unwrap().unwrap().stage, MoveStage::Packing);
        let _ = std::fs::remove_dir_all(home);
    }

    /// What is linked to the only session of `store`, and how its first turn ended.
    fn linked_and_ended(store: &Store) -> (Vec<i64>, Option<String>) {
        let mut numbers = store.db.prepare("SELECT number FROM session_github_links ORDER BY number").unwrap();
        let numbers = numbers.query_map([], |row| row.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap();
        (numbers, store.db.query_row("SELECT after FROM turns WHERE turn = 1", [], |row| row.get(0)).unwrap())
    }

    #[test]
    fn a_session_is_put_in_elsewhere_as_it_was_and_comes_back_as_it_is_by_then() {
        let ((here_home, mut here), (there_home, mut there)) = (store("here"), store("there"));
        let id = begun(&mut here);
        here.db
            .execute_batch(
                "INSERT INTO turns (session_id, turn, position, name, path, before, after)
                     SELECT id, 1, 0, 'tides', '/there/tides', 'a', 'b' FROM sessions;
                 INSERT INTO session_github_links (session_id, kind, repo, number, title, url, state, linked_ms)
                     SELECT id, 'issue', 'ada/tides', 7, 'Ebb', '', 'open', 1 FROM sessions;
                 INSERT INTO session_steers (session_id, seq, saw_step_done)
                     SELECT session_id, max(seq), 1 FROM items GROUP BY session_id;
                 UPDATE sessions SET schedule_meta = '{\"title\":\"Every morning\"}';
                 INSERT INTO session_told_projects (session_id, seq, folders)
                     SELECT id, 0, '[\"/there/tides\"]' FROM sessions;",
            )
            .unwrap();
        here.set_move(&id, &at(MoveStage::Packing)).unwrap();
        let mut packed = here.pack_session(&id).unwrap();
        here.set_move(&id, &at(MoveStage::Left)).unwrap();
        here.keep_left_as(&id, "{}").unwrap();

        packed.repath(&Repath::default().folder("/there/tides", "/here/tides"));
        let packed: PackedSession = serde_json::from_value(serde_json::to_value(&packed).unwrap()).unwrap();
        let placed = Placed {
            position: 0,
            name: "tides".into(),
            path: "/here/tides".into(),
            origin: "/code/tides".into(),
            branch: id.0.clone(),
            made: true,
        };
        there.put_in_session(&id, &packed, &[placed], &agent(Some("s-1")), &at(MoveStage::Came), "p1").unwrap();
        let known = there.summary(&id).unwrap().unwrap();
        assert_eq!((known.id.clone(), known.title.as_str(), known.turns), (id.clone(), "Fix the tides", 1));
        assert_eq!(known.moving.map(|moved| moved.stage), Some(MoveStage::Came));
        assert_eq!(known.worktree_branch.as_ref(), Some(&id.0));
        assert_eq!(known.schedule.map(|schedule| schedule.title).as_deref(), Some("Every morning"));
        assert_eq!(there.agent_session(&id).unwrap().as_deref(), Some("s-1"));
        assert_eq!(there.told_projects(&id, None).unwrap(), Some(vec!["/here/tides".into()]));
        assert_eq!(said(&there, &id), ["Read /here/tides/a.txt"]);
        assert_eq!(linked_and_ended(&there), (vec![7], Some("b".into())));
        assert_eq!(there.unanswered_steers(&id).unwrap().len(), 1);
        assert_eq!(there.came_in(&id).unwrap().as_deref(), Some("p1"));

        // What the copy says once the session has left gives way to what comes back, and so does what
        // was unlinked or done over there.
        here.append_any(&id, &step("Noticed something late")).unwrap();
        there.append_any(&id, &step("Went on there")).unwrap();
        there
            .db
            .execute_batch("DELETE FROM session_github_links; DELETE FROM session_steers; UPDATE turns SET after = 'c'")
            .unwrap();
        let mut back = there.pack_session(&id).unwrap();
        back.repath(&Repath::default().folder("/here/tides", "/there/tides"));
        here.put_in_session(&id, &back, &[], &agent(None), &at(MoveStage::Came), "p2").unwrap();
        assert_eq!(said(&here, &id), ["Read /there/tides/a.txt", "Went on there"]);
        assert_eq!(linked_and_ended(&here), (vec![], Some("c".into())));
        assert_eq!(here.unanswered_steers(&id).unwrap(), []);
        // Which parcel it came in is known even once nothing is said of the move any more.
        here.forget_move(&id).unwrap();
        assert_eq!(here.came_in(&id).unwrap().as_deref(), Some("p2"));
        let _ = (std::fs::remove_dir_all(here_home), std::fs::remove_dir_all(there_home));
    }

    #[test]
    fn what_is_said_while_a_session_moves_waits_for_it() {
        let (home, mut store) = store("waits");
        let id = begun(&mut store);
        assert!(store.hold(&id, "And the ebb", json!({})).unwrap().is_none(), "one at rest is asked at once");
        for stage in [MoveStage::Packing, MoveStage::Sending, MoveStage::Starting] {
            store.set_move(&id, &at(stage)).unwrap();
            assert!(store.hold(&id, "And the ebb", json!({})).unwrap().is_some(), "{stage:?}");
        }
        store.forget_move(&id).unwrap();
        assert_eq!((store.move_of(&id).unwrap(), store.moves().unwrap().len()), (None, 0));
        assert!(store.hold(&id, "And the ebb", json!({})).unwrap().is_none());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_turn_whose_first_snapshot_is_gone_does_not_come_along() {
        let turn = |turn: u64, position: u32, before: &str, after: Value| {
            let row = json!({ "turn": turn, "position": position, "before": before, "after": after, "shown": null });
            row.as_object().cloned().unwrap()
        };
        let turns = vec![turn(1, 0, "a", json!("b")), turn(2, 0, "gone", json!("b")), turn(2, 1, "c", json!(null))];
        let mut packed = PackedSession { turns, ..Default::default() };
        assert_eq!(packed.snapshots(0), BTreeSet::from(["a".into(), "b".into(), "gone".into()]));
        packed.name_snapshots(0, &HashMap::from([("a".into(), "tree-a".into()), ("b".into(), "tree-b".into())]));
        let kept: Vec<(u64, &Value, &Value)> =
            packed.turns.iter().map(|row| (row["turn"].as_u64().unwrap(), &row["before"], &row["after"])).collect();
        assert_eq!(kept, [(1, &json!("tree-a"), &json!("tree-b")), (2, &json!("c"), &json!(null))]);
        packed.keep_turns_of(&BTreeSet::from([0]));
        assert_eq!(packed.turns.len(), 1);
    }
}
