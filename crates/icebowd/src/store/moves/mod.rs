//! Sessions that move between computers: how far each has got, and all that is kept of one, taken out
//! to be sent and put in where it arrives.

mod brought;

use std::{
    collections::{BTreeSet, HashMap},
    path::PathBuf,
};

use anyhow::{Result, bail};
use icebow_proto::{
    Asker, Call, Event, HostId, Item, MoveStage, MovedTeam, Saying, SessionId, SessionMove, SessionTeam,
    is_stopped_to_go_on,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params, types::ValueRef};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub(crate) use self::brought::{Brought, Grown};

use crate::{
    files::Repath,
    store::{
        Store,
        database::{canvas_scope, immediate_tx},
        items::find_again,
        lookup_row, now_ms, row_in,
        summaries::changed,
        team,
    },
};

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
    "team_meta",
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
/// What its agent is still to be told with its next words.
const UNTOLD: Kind =
    Kind { table: "session_untold", of: "session_id", columns: &["text", "before_waits"], order: "session_id" };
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
    #[serde(default)]
    untold: Vec<Row>,
    turns: Vec<Row>,
    links: Vec<Row>,
    plugin_links: Vec<Row>,
    canvases: Vec<Row>,
    canvas_events: Vec<Row>,
    /// How its last turn ended, which the computer its team is led from did not hear yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owed: Option<String>,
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

    /// Has it be a member of `team`, if of any, as it is known on the computer `own`, where it arrives:
    /// one there need not be told where the board is. `from` is the computer it comes from.
    pub(crate) fn join_team(&mut self, team: Option<&MovedTeam>, own: Option<&HostId>, from: &str) -> Result<()> {
        let Some(team) = team else {
            self.session.insert("team_meta".into(), Value::Null);
            return Ok(());
        };
        let led_from = (own != Some(&team.host)).then(|| (team.host.clone(), team.computer.clone()));
        let member = SessionTeam::member(team.root.clone(), led_from.clone());
        self.session.insert("team_meta".into(), serde_json::to_string(&member)?.into());
        let asked_by = self.session.get("asked_by").and_then(Value::as_str);
        if let Some(mut asker) = asked_by.and_then(|kept| serde_json::from_str::<Asker>(kept).ok()) {
            asker.team_root = Some(team.root.clone());
            (asker.team_host, asker.team_computer) = led_from.unzip();
            if asker.on.trim().is_empty() {
                asker.on = from.to_owned();
            }
            self.session.insert("asked_by".into(), serde_json::to_string(&asker)?.into());
        }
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

    /// Adapts a packed session to its destination paths and, when arriving without its agent's
    /// remembered thread, clears agent-specific state for `forget_agent`.
    pub(crate) fn place_here(&mut self, places: &Repath, forget_agent: Option<&str>) {
        self.repath(places);
        if let Some(agent) = forget_agent {
            self.forget_agent(agent);
        }
    }

    /// Names the places in it as they are here.
    fn repath(&mut self, places: &Repath) {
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
        for row in &mut self.untold {
            read(row, "text");
        }
        for column in ["held", "attached", "draft", "pr_watch"] {
            read(&mut self.session, column);
        }
    }

    /// Takes out what only the agent before knows how to use, for `agent` to go on without its memory:
    /// the messages it could go back to, how full it was and, of another agent, its options.
    fn forget_agent(&mut self, agent: &str) {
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
        let said: Vec<&str> = kind
            .columns
            .iter()
            .copied()
            .filter(|column| row.get(*column).is_some_and(|value| !value.is_null()))
            .collect();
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
        if Self::held_in(&tx, id)?.iter().any(waits) {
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
        let found = Self::held_in(&self.db, id)?.into_iter().find(|entry| entry["id"] == held);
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

    /// Keeps `why` the team of `session` does not know yet where that went, as `asked` has it, or for
    /// none that it does, which leaves nothing to do of what was asked. Gives nothing until the session
    /// has left, and once something else became of it.
    pub(crate) fn team_waits(&mut self, session: &SessionId, asked: &str, why: Option<&str>) -> Result<Option<Event>> {
        let tx = immediate_tx(&mut self.db)?;
        let Some(id) = lookup_row(&tx, session)? else { return Ok(None) };
        let left: Option<String> = tx
            .query_row(
                "SELECT told FROM session_moves WHERE session_id = ?1 AND stage = ?2 AND asked = ?3",
                params![id, stage_name(MoveStage::Left), asked],
                |row| row.get(0),
            )
            .optional()?;
        let Some(left) = left else { return Ok(None) };
        let left: SessionMove = serde_json::from_str(&left)?;
        put_move(&tx, id, &SessionMove { why: why.map(str::to_owned), ..left })?;
        if why.is_none() {
            tx.execute("UPDATE session_moves SET asked = NULL WHERE session_id = ?1", [id])?;
        }
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
    }

    /// What `session` came here with that the computer its team is led from is still to hear.
    pub(crate) fn owed(&self, session: &SessionId) -> Result<Option<String>> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(None) };
        let owed = self.db.query_row(
            "SELECT asked FROM session_moves WHERE session_id = ?1 AND stage = ?2",
            params![id, stage_name(MoveStage::Came)],
            |row| row.get(0),
        );
        Ok(owed.optional()?.flatten())
    }

    /// Lets go of what was `owed` by `session`: it was heard.
    pub(crate) fn is_heard(&mut self, session: &SessionId, owed: &str) -> Result<()> {
        let Some(id) = lookup_row(&self.db, session)? else { return Ok(()) };
        self.db.execute(
            "UPDATE session_moves SET asked = NULL WHERE session_id = ?1 AND stage = ?2 AND asked = ?3",
            params![id, stage_name(MoveStage::Came), owed],
        )?;
        Ok(())
    }

    /// Has the turn of `session` that Icebow was to try again go on where the session does, which it
    /// `says`. Gives nothing where there is none.
    pub(crate) fn retries_elsewhere(&mut self, session: &SessionId, says: &str) -> Result<Option<Event>> {
        self.stopped_says(session, says, |_, recovers| recovers)
    }

    /// Has the turn of `session` that was stopped to go on with it be over, as it could not: it `says`
    /// why. Gives nothing where it did go on, or something else was done about it since.
    pub(crate) fn fails_to_go_on(&mut self, session: &SessionId, says: &str) -> Result<Option<Event>> {
        self.stopped_says(session, says, |said, _| is_stopped_to_go_on(said))
    }

    /// Has a stopped `session` say `says` if it is one to do so, by what it said and whether its turn is
    /// to be tried again, which it is no longer.
    fn stopped_says(
        &mut self,
        session: &SessionId,
        says: &str,
        is_one: impl Fn(&str, bool) -> bool,
    ) -> Result<Option<Event>> {
        let tx = immediate_tx(&mut self.db)?;
        let Some(id) = lookup_row(&tx, session)? else { return Ok(None) };
        let stopped: Option<(String, bool)> = tx
            .query_row(
                "SELECT says, recovery IS NOT NULL FROM sessions WHERE id = ?1 AND state = 'stopped'",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if !stopped.is_some_and(|(said, recovers)| is_one(&said, recovers)) {
            return Ok(None);
        }
        tx.execute(
            "UPDATE sessions SET says = ?2, recovery = NULL, updated_ms = ?3 WHERE id = ?1",
            params![id, says, now_ms()],
        )?;
        let event = changed(&tx, id)?;
        tx.commit()?;
        Ok(Some(event))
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
            "SELECT sessions.public_id, told, session_moves.asked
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
        let scope = canvas_scope(session);
        let asked = format!("SELECT {} FROM sessions WHERE id = ?1", SESSION.join(", "));
        Ok(PackedSession {
            session: self.db.query_row(&asked, [id], |row| read_row(row, SESSION))?,
            items: read_rows(&self.db, &ITEMS, &id)?,
            steers: read_rows(&self.db, &STEERS, &id)?,
            told_projects: read_rows(&self.db, &TOLD_PROJECTS, &id)?,
            untold: read_rows(&self.db, &UNTOLD, &id)?,
            turns: read_rows(&self.db, &TURNS, &id)?,
            links: read_rows(&self.db, &LINKS, &id)?,
            plugin_links: read_rows(&self.db, &PLUGIN_LINKS, &id)?,
            canvases: read_rows(&self.db, &CANVASES, &scope)?,
            canvas_events: read_rows(&self.db, &CANVAS_EVENTS, &scope)?,
            owed: None,
        })
    }

    /// Puts in a session that arrives as `packed`, under the id it has always had. A copy it left here
    /// gives way to it: what was unlinked, removed or done over since is not to come up again. A member
    /// of a team led from here is one on this computer from then on, and refused if that team does not
    /// know it on the computer it comes from.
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
        find_again(&tx, id)?;
        write_rows(&tx, &STEERS, &id, &packed.steers)?;
        write_rows(&tx, &TOLD_PROJECTS, &id, &packed.told_projects)?;
        write_rows(&tx, &UNTOLD, &id, &packed.untold)?;
        write_rows(&tx, &TURNS, &id, &packed.turns)?;
        write_rows(&tx, &LINKS, &id, &packed.links)?;
        write_rows(&tx, &PLUGIN_LINKS, &id, &packed.plugin_links)?;
        let scope = canvas_scope(session);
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
        let owed = &packed.owed;
        tx.execute(
            "UPDATE session_moves SET parcel = ?2, asked = ?3 WHERE session_id = ?1",
            params![id, parcel, owed],
        )?;
        team::member_came(&tx, id, session, &moved.host)?;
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
    use crate::store::{MemberGoesOn, Taken, TeamOp, items::assert_in_step};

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
        here.set_untold(&id, "Main moved on").unwrap();
        here.keep_before_waits(&id, true).unwrap();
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
        assert_in_step(&mut there.db);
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
        let untold = |store: &Store| (store.untold(&id).unwrap(), store.before_waits(&id).unwrap());
        assert_eq!(untold(&there), ("Main moved on".to_owned(), true), "its agent is still to be told");

        // What the copy says once the session has left gives way to what comes back, and so does what
        // was unlinked or done over there.
        here.append_any(&id, &step("Noticed something late")).unwrap();
        there.append_any(&id, &step("Went on there")).unwrap();
        there
            .db
            .execute_batch("DELETE FROM session_github_links; DELETE FROM session_steers; UPDATE turns SET after = 'c'")
            .unwrap();
        there.set_untold(&id, "").unwrap();
        there.keep_before_waits(&id, false).unwrap();
        let mut back = there.pack_session(&id).unwrap();
        back.repath(&Repath::default().folder("/here/tides", "/there/tides"));
        here.put_in_session(&id, &back, &[], &agent(None), &at(MoveStage::Came), "p2").unwrap();
        assert_in_step(&mut here.db);
        assert_eq!(said(&here, &id), ["Read /there/tides/a.txt", "Went on there"]);
        assert_eq!(linked_and_ended(&here), (vec![], Some("c".into())));
        assert_eq!(here.unanswered_steers(&id).unwrap(), []);
        assert_eq!(untold(&here), (String::new(), false), "what it was told there is not told again");
        // Which parcel it came in is known even once nothing is said of the move any more.
        here.forget_move(&id).unwrap();
        assert_eq!(here.came_in(&id).unwrap().as_deref(), Some("p2"));
        let _ = (std::fs::remove_dir_all(here_home), std::fs::remove_dir_all(there_home));
    }

    /// The team of a session of `store`, and who asked it, as it is kept.
    fn team_and_asker(store: &Store, session: &SessionId) -> (SessionTeam, Asker) {
        let known = store.summary(session).unwrap().unwrap();
        (known.team.expect("it is in a team"), known.from.expect("another session asked it"))
    }

    #[test]
    fn a_member_knows_where_its_board_is_wherever_it_arrives() {
        let ((here_home, mut here), (there_home, mut there)) = (store("led-here"), store("led-there"));
        let (lead, id) = (begun(&mut here), begun(&mut here));
        let asker = Asker {
            session: lead.clone(),
            title: "Lead".into(),
            on: "RockyMac".into(),
            hops: 1,
            team_root: None,
            team_host: None,
            team_computer: None,
            report: true,
        };
        let asked = "UPDATE sessions SET asked_by = ?1 WHERE public_id = ?2";
        here.db.execute(asked, params![serde_json::to_string(&asker).unwrap(), id.0]).unwrap();
        here.team_mutate(TeamOp::RegisterLocal { root: &lead, parent: &lead, member: &id }).unwrap();
        let (mac, pc) = (HostId("mac".into()), HostId("pc".into()));
        let team = MovedTeam { root: lead.clone(), host: mac.clone(), computer: "RockyMac".into() };

        let mut packed = here.pack_session(&id).unwrap();
        packed.join_team(Some(&team), Some(&pc), "RockyMac").unwrap();
        there.put_in_session(&id, &packed, &[], &agent(None), &at(MoveStage::Came), "p1").unwrap();
        let (member, from) = team_and_asker(&there, &id);
        assert_eq!((&member.root, member.is_root), (&lead, false));
        assert_eq!((member.root_host, member.root_computer.as_deref()), (Some(mac.clone()), Some("RockyMac")));
        assert_eq!((from.team_host, from.team_computer.as_deref()), (Some(mac.clone()), Some("RockyMac")));
        assert_eq!((from.team_root, from.on.as_str(), from.report), (Some(team.root.clone()), "RockyMac", true));

        // Where the board is, nothing says it is elsewhere.
        here.set_move(&id, &at(MoveStage::Left)).unwrap();
        let goes_on = MemberGoesOn {
            member: &id,
            from: None,
            to: &at(MoveStage::Came).host,
            computer: "ROCKYPC",
            agent_id: "",
            agent_name: "",
        };
        here.team_mutate(TeamOp::MemberGoesOn { root: &lead, goes_on: &goes_on, max_wakes: 24 }).unwrap();
        let mut back = there.pack_session(&id).unwrap();
        back.join_team(Some(&team), Some(&mac), "ROCKYPC").unwrap();
        here.put_in_session(&id, &back, &[], &agent(None), &at(MoveStage::Came), "p2").unwrap();
        let (member, from) = team_and_asker(&here, &id);
        assert_eq!((member.root_host, member.root_computer), (None, None));
        assert_eq!((from.team_host, from.team_computer, from.team_root), (None, None, Some(team.root)));

        // One of no team is in none there either, whatever it was before.
        let mut alone = here.pack_session(&id).unwrap();
        alone.join_team(None, Some(&pc), "RockyMac").unwrap();
        there.set_move(&id, &at(MoveStage::Left)).unwrap();
        there.put_in_session(&id, &alone, &[], &agent(None), &at(MoveStage::Came), "p3").unwrap();
        let kept: Option<String> = there.db.query_row("SELECT team_meta FROM sessions", [], |row| row.get(0)).unwrap();
        assert_eq!(kept, None);
        let _ = (std::fs::remove_dir_all(here_home), std::fs::remove_dir_all(there_home));
    }

    #[test]
    fn a_member_comes_home_only_from_the_computer_its_team_knows_it_on() {
        let (home, mut store) = store("comes-home");
        let (lead, id) = (begun(&mut store), begun(&mut store));
        store.team_mutate(TeamOp::RegisterLocal { root: &lead, parent: &lead, member: &id }).unwrap();
        let (mac, pc) = (HostId("mac".into()), HostId("pc".into()));
        let goes_on =
            MemberGoesOn { member: &id, from: None, to: &pc, computer: "ROCKYPC", agent_id: "", agent_name: "" };
        store.team_mutate(TeamOp::MemberGoesOn { root: &lead, goes_on: &goes_on, max_wakes: 24 }).unwrap();
        store.set_move(&id, &at(MoveStage::Left)).unwrap();
        let team = |root: &SessionId| MovedTeam { root: root.clone(), host: mac.clone(), computer: "RockyMac".into() };
        let mut packed = store.pack_session(&id).unwrap();
        packed.join_team(Some(&team(&lead)), Some(&mac), "ROCKYPC").unwrap();
        let on = |store: &Store| -> String {
            store.db.query_row("SELECT remote_host FROM team_members", [], |row| row.get(0)).unwrap()
        };
        let from = |host: &str| SessionMove { host: HostId(host.into()), ..at(MoveStage::Came) };

        // It went on elsewhere since the computer that sends it was asked whether it may come.
        let refused = store.put_in_session(&id, &packed, &[], &agent(None), &from("mini"), "p1").unwrap_err();
        assert!(refused.to_string().contains("does not know it on"), "{refused:#}");
        assert_eq!((on(&store).as_str(), store.came_in(&id).unwrap()), ("pc", None));
        assert!(store.is_no_copy(&id).is_err(), "what is here is still a copy");

        store.put_in_session(&id, &packed, &[], &agent(None), &from("pc"), "p2").unwrap();
        assert_eq!((on(&store).as_str(), store.came_in(&id).unwrap().as_deref()), ("", Some("p2")));
        assert!(store.put_in_session(&id, &packed, &[], &agent(None), &from("pc"), "p3").is_err(), "it is here");

        // Nor does one come whose team is not here at all.
        packed.join_team(Some(&team(&SessionId("w-1eader".into()))), Some(&mac), "ROCKYPC").unwrap();
        assert!(store.put_in_session(&id, &packed, &[], &agent(None), &from("pc"), "p4").is_err());
        assert_eq!(store.came_in(&id).unwrap().as_deref(), Some("p2"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_session_from_an_icebow_that_keeps_less_of_it_comes_in_all_the_same() {
        let ((here_home, mut here), (there_home, mut there)) = (store("older"), store("newer"));
        let id = begun(&mut here);
        here.db
            .execute_batch(
                "INSERT INTO turns (session_id, turn, position, name, path, before, after)
                     SELECT id, 1, 0, 'tides', '/there/tides', 'a', 'b' FROM sessions;
                 INSERT INTO session_github_links (session_id, kind, repo, number, title, url, state, linked_ms)
                     SELECT id, 'issue', 'ada/tides', 7, 'Ebb', '', 'open', 1 FROM sessions;",
            )
            .unwrap();
        let mut packed = here.pack_session(&id).unwrap();
        let without = |rows: &mut Vec<Row>, column: &str| {
            assert!(!rows.is_empty() && rows.iter_mut().all(|row| row.remove(column).is_some()), "{column} is kept");
        };
        without(&mut packed.turns, "after");
        without(&mut packed.turns, "shown");
        there.put_in_session(&id, &packed, &[], &agent(None), &at(MoveStage::Came), "p1").unwrap();
        assert_eq!(linked_and_ended(&there), (vec![7], None));
        let _ = (std::fs::remove_dir_all(here_home), std::fs::remove_dir_all(there_home));
    }

    #[test]
    fn a_turn_that_was_to_go_on_is_over_once_it_cannot_and_only_then() {
        let (home, mut store) = store("fails-to-go-on");
        let id = begun(&mut store);
        let fails = |store: &mut Store| match store.fails_to_go_on(&id, "Could not go on by itself: no room.").unwrap()
        {
            Some(Event::Session { session, .. }) => Some((session.state, session.says.clone())),
            _ => None,
        };
        assert_eq!(fails(&mut store), None, "its turn ended well");
        let says = |store: &Store, state: &str, says: &str| {
            store.db.execute("UPDATE sessions SET state = ?1, says = ?2", [state, says]).unwrap();
        };
        says(&store, "running", "Starting");
        assert_eq!(fails(&mut store), None, "it went on");
        says(&store, "stopped", "Stopped by you.");
        assert_eq!(fails(&mut store), None, "the person stopped it since");
        says(&store, "stopped", &icebow_proto::stopped_to_go_on("ROCKYPC"));
        assert_eq!(fails(&mut store), Some((SessionState::Stopped, "Could not go on by itself: no room.".to_owned())));
        assert_eq!(fails(&mut store), None, "it is told once");

        // One that Icebow was to try again is tried where it goes on.
        let goes_on = icebow_proto::stopped_to_go_on("ROCKYPC");
        assert!(store.retries_elsewhere(&id, &goes_on).unwrap().is_none(), "nothing is to be tried again");
        store.set_recovery(&id, Some(&icebow_proto::Recovery::default())).unwrap();
        let Some(Event::Session { session, .. }) = store.retries_elsewhere(&id, &goes_on).unwrap() else {
            panic!("it is tried again elsewhere")
        };
        assert_eq!((session.says, session.recovery), (goes_on, None));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn what_a_team_is_still_to_hear_is_kept_with_the_copy_until_it_did() {
        let (home, mut store) = store("team-waits");
        let id = begun(&mut store);
        store.set_move(&id, &at(MoveStage::Starting)).unwrap();
        store.keep_asked_move(&id, "{}").unwrap();
        let why = |store: &Store| store.move_of(&id).unwrap().unwrap().why;
        assert!(store.team_waits(&id, "{}", None).unwrap().is_none(), "it has not left yet");
        assert_eq!(store.moves().unwrap()[0].2.as_deref(), Some("{}"), "so that is asked again after a restart");
        store.leave(&id, &at(MoveStage::Left), &[]).unwrap().unwrap();
        assert!(store.team_waits(&id, "{}", Some("RockyMac did not answer.")).unwrap().is_some());
        assert_eq!(why(&store).as_deref(), Some("RockyMac did not answer."));
        assert!(store.team_waits(&id, "[]", None).unwrap().is_none(), "another move was asked for since");
        assert!(store.team_waits(&id, "{}", None).unwrap().is_some());
        assert_eq!((why(&store), store.moves().unwrap()[0].2.as_deref()), (None, None));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn what_a_team_is_owed_comes_along_and_is_kept_until_it_heard() {
        let (from, mut here) = store("owed-from");
        let (home, mut there) = store("owed-there");
        let id = begun(&mut here);
        let came = |parcel: &str, owed: Option<&str>, there: &mut Store| {
            let packed = PackedSession { owed: owed.map(str::to_owned), ..here.pack_session(&id).unwrap() };
            // As it is in the file it is sent in.
            let packed = serde_json::from_str(&serde_json::to_string(&packed).unwrap()).unwrap();
            there.put_in_session(&id, &packed, &[], &agent(None), &at(MoveStage::Came), parcel).unwrap();
        };
        came("p1", Some("turn 3"), &mut there);
        assert_eq!(there.came_in(&id).unwrap().as_deref(), Some("p1"));
        drop(there);
        let mut there = Store::open(&home.join("host.db")).unwrap();
        assert_eq!(there.owed(&id).unwrap().as_deref(), Some("turn 3"), "a restart leaves it");

        there.is_heard(&id, "turn 2").unwrap();
        assert_eq!(there.owed(&id).unwrap().as_deref(), Some("turn 3"), "that was another one");
        there.is_heard(&id, "turn 3").unwrap();
        assert_eq!(there.owed(&id).unwrap(), None);
        assert_eq!(there.move_of(&id).unwrap().unwrap().stage, MoveStage::Came);

        // What is asked of its next move is nothing that it owes.
        there.set_move(&id, &at(MoveStage::Fetching)).unwrap();
        there.keep_asked_move(&id, "to the mini").unwrap();
        assert_eq!(there.owed(&id).unwrap(), None);
        there.is_heard(&id, "to the mini").unwrap();
        assert_eq!(there.moves().unwrap()[0].2.as_deref(), Some("to the mini"));
        came("p2", None, &mut there);
        assert_eq!(there.owed(&id).unwrap(), None);
        for home in [from, home] {
            let _ = std::fs::remove_dir_all(home);
        }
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
