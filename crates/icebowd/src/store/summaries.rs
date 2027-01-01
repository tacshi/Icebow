//! How a session stands, as the app lists it: what its own row has, with what is kept beside it read
//! for all sessions asked for at once. Each change of a session is told with its whole summary.

use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Ci, Claim, Event, ForgeKind, GitHubKind, GitHubLink, Handed, HandedFile, Held, PluginLink, Seq, SessionId,
    SessionState, SessionSummary,
};
use rusqlite::{Connection, Row, Transaction, params_from_iter, types::FromSql, types::Value};
use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};

use super::{items::seq, lookup_row};

/// What the row of a session has, in the order [`summary`] reads it.
const SUMMARY_BASE: &str = "SELECT s.id, s.public_id, s.title, CASE WHEN s.asked IS NOT s.title THEN s.asked END,
    s.forks, s.state, s.says, s.updated_ms, s.settled, s.next, s.request, s.changes, s.handed, s.attached, s.chosen,
    s.held, coalesce(s.agent, ''), s.agents, s.since_ms, s.archived, s.turns, s.created_ms, s.tasks, s.ci,
    s.pr_watch, s.paused, s.asked_by, s.role_meta, s.pinned, s.context_usage, s.draft, s.recovery, s.stall_warning,
    s.team_meta, s.prepare_failure, s.git_work, s.schedule_meta, m.told
    FROM sessions AS s LEFT JOIN session_moves AS m ON m.session_id = s.id";

/// Which sessions are asked for, by their rows.
#[derive(Clone, Copy)]
pub(in crate::store) enum Which<'a> {
    One(i64),
    These(&'a [i64]),
    All,
}

impl Which<'_> {
    /// `asked` of those whose row `column` names, for [`params_from_iter`] to give [`Which::rows`].
    fn of(self, asked: &str, column: &str, then: &str) -> String {
        match self {
            Self::One(_) => format!("{asked} WHERE {column} = ?1 {then}"),
            Self::These(_) => format!("{asked} WHERE {column} IN (SELECT value FROM json_each(?1)) {then}"),
            Self::All => format!("{asked} {then}"),
        }
    }

    fn rows(self) -> Option<Value> {
        match self {
            Self::One(id) => Some(id.into()),
            Self::These(ids) => {
                let ids: Vec<String> = ids.iter().map(i64::to_string).collect();
                Some(format!("[{}]", ids.join(",")).into())
            }
            Self::All => None,
        }
    }
}

/// The columns of a row, read one after the other.
struct Columns<'a, 'b> {
    row: &'a Row<'b>,
    at: usize,
}

impl Columns<'_, '_> {
    fn next<T: FromSql>(&mut self) -> rusqlite::Result<T> {
        self.at += 1;
        self.row.get(self.at - 1)
    }

    fn number(&mut self) -> rusqlite::Result<u64> {
        self.next::<i64>().map(|number| number as u64)
    }

    /// What is kept as JSON: nothing where that cannot be read, which an older Icebow may have kept.
    fn json<T: DeserializeOwned>(&mut self) -> rusqlite::Result<Option<T>> {
        self.at += 1;
        let kept = self.row.get_ref(self.at - 1)?.as_str_or_null()?;
        Ok(kept.and_then(|kept| serde_json::from_str(kept).ok()))
    }
}

/// A message that waits, without what is sent with it, or what cannot be read as one.
#[derive(Deserialize)]
#[serde(untagged)]
enum HeldRow {
    Message { id: String, text: String, error: Option<String> },
    Unread(IgnoredAny),
}

/// What is kept beside the rows of sessions, by those.
struct Beside {
    places: HashMap<i64, Vec<PlaceRow>>,
    claims: HashMap<i64, Vec<Claim>>,
    links: HashMap<i64, Vec<GitHubLink>>,
    plugin_links: HashMap<i64, Vec<PluginLink>>,
}

struct PlaceRow {
    name: String,
    root: String,
    branch: Option<String>,
}

fn by_session<T>(
    db: &Connection,
    which: Which<'_>,
    [asked, column, then]: [&str; 3],
    read: impl Fn(&mut Columns<'_, '_>) -> rusqlite::Result<T>,
) -> Result<HashMap<i64, Vec<T>>> {
    let mut of = db.prepare_cached(&which.of(asked, column, then))?;
    let mut rows = of.query(params_from_iter(which.rows()))?;
    let mut all: HashMap<i64, Vec<T>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let mut columns = Columns { row, at: 1 };
        all.entry(row.get(0)?).or_default().push(read(&mut columns)?);
    }
    Ok(all)
}

impl Beside {
    fn of(db: &Connection, which: Which<'_>) -> Result<Self> {
        let places = [
            "SELECT sp.session_id, coalesce(p.name, sp.name), coalesce(sp.origin, sp.path), sp.branch
             FROM session_projects AS sp LEFT JOIN projects AS p ON p.path = coalesce(sp.origin, sp.path)",
            "sp.session_id",
            "ORDER BY sp.session_id, sp.position",
        ];
        let claims = [
            "SELECT session_id, what, label, why, since_ms FROM claims",
            "session_id",
            "ORDER BY session_id, since_ms",
        ];
        let links = [
            "SELECT session_id, forge, forge_host, kind, number, title, url, state, repo, head_sha, draft
             FROM session_github_links",
            "session_id",
            "ORDER BY session_id, linked_ms",
        ];
        let plugin_links = [
            "SELECT session_id, plugin, item_id, kind_label, title, url, canvas FROM session_plugin_links",
            "session_id",
            "ORDER BY session_id, linked_ms",
        ];
        Ok(Self {
            places: by_session(db, which, places, |row| {
                Ok(PlaceRow { name: row.next()?, root: row.next()?, branch: row.next()? })
            })?,
            claims: by_session(db, which, claims, |row| {
                Ok(Claim { what: row.next()?, label: row.next()?, why: row.next()?, since_ms: row.number()? })
            })?,
            links: by_session(db, which, links, |row| {
                Ok(GitHubLink {
                    forge: ForgeKind::from_db(&row.next::<String>()?),
                    forge_host: row.next()?,
                    kind: link_kind(&row.next::<String>()?),
                    number: row.number()?,
                    title: row.next()?,
                    url: row.next()?,
                    state: row.next()?,
                    repo: row.next()?,
                    head_sha: row.next()?,
                    draft: row.next()?,
                })
            })?,
            plugin_links: by_session(db, which, plugin_links, |row| {
                Ok(PluginLink {
                    plugin: row.next()?,
                    id: row.next()?,
                    kind_label: row.next()?,
                    title: row.next()?,
                    url: row.next()?,
                    canvas: row.next()?,
                })
            })?,
        })
    }
}

/// Reads what [`SUMMARY_BASE`] asks, with what is `beside` it, and the session's row.
fn summary(row: &Row<'_>, beside: &mut Beside) -> rusqlite::Result<(i64, SessionSummary)> {
    let mut row = Columns { row, at: 0 };
    let id: i64 = row.next()?;
    let places = beside.places.remove(&id).unwrap_or_default();
    let worktree_branch = places.first().and_then(|first| first.branch.clone());
    let (projects, project_paths) = places.into_iter().map(|place| (place.name, place.root)).unzip();
    let summary = SessionSummary {
        id: SessionId(row.next()?),
        title: row.next()?,
        asked: row.next()?,
        forks: row.next()?,
        state: row.next::<String>().map(|name| state_named(&name))?,
        says: row.next()?,
        updated_ms: row.number()?,
        settled: row.next()?,
        next: row.next()?,
        request: row.json()?,
        changes: row.json()?,
        handed: row.json()?,
        attached: row.json::<Vec<HandedFile>>()?.and_then(|files| summed(&files)),
        chosen: row.json()?.unwrap_or_default(),
        held: row
            .json::<Vec<HeldRow>>()?
            .unwrap_or_default()
            .into_iter()
            .filter_map(|held| match held {
                HeldRow::Message { id, text, error } => Some(Held { id, text, error }),
                HeldRow::Unread(_) => None,
            })
            .collect(),
        agent: row.next()?,
        agents: row.json()?.unwrap_or_default(),
        since_ms: row.number()?,
        archived: row.next()?,
        turns: row.number()?,
        created_ms: row.number()?,
        tasks: row.json()?.unwrap_or_default(),
        ci: row.json()?,
        pr_watch: row.json()?,
        paused: row.json()?,
        from: row.json()?,
        role: row.json()?,
        pinned: row.next()?,
        context_usage: row.json()?,
        draft: row.json()?,
        recovery: row.json()?,
        stall_warning: row.json()?,
        team: row.json()?,
        prepare_failure: row.json()?,
        git_work: row.json()?,
        schedule: row.json()?,
        moving: row.json()?,
        projects,
        project_paths,
        worktree_branch,
        claims: beside.claims.remove(&id).unwrap_or_default(),
        links: beside.links.remove(&id).unwrap_or_default(),
        plugin_links: beside.plugin_links.remove(&id).unwrap_or_default(),
    };
    let agents = push_agent(summary.agents, &summary.agent);
    Ok((id, SessionSummary { agents, ..summary }))
}

/// How each of the sessions asked for stands, with its row, in no order.
pub(in crate::store) fn summaries(db: &Connection, which: Which<'_>) -> Result<Vec<(i64, SessionSummary)>> {
    let mut beside = Beside::of(db, which)?;
    let mut of = db.prepare_cached(&which.of(SUMMARY_BASE, "s.id", ""))?;
    let all = of.query_map(params_from_iter(which.rows()), |row| summary(row, &mut beside))?;
    Ok(all.collect::<rusqlite::Result<_>>()?)
}

pub(in crate::store) fn summary_of(db: &Connection, id: i64) -> Result<Option<SessionSummary>> {
    Ok(summaries(db, Which::One(id))?.pop().map(|(_, summary)| summary))
}

/// The number of the next shell event.
pub(in crate::store) fn bump(tx: &Transaction<'_>) -> Result<Seq> {
    let mut next = tx.prepare_cached(
        "INSERT INTO meta (key, value) VALUES ('shell_seq', 1)
         ON CONFLICT (key) DO UPDATE SET value = value + 1 RETURNING value",
    )?;
    Ok(next.query_row([], seq)?)
}

/// Tells how a session stands that changed.
pub(in crate::store) fn changed(tx: &Transaction<'_>, id: i64) -> Result<Event> {
    let session = summary_of(tx, id)?.context("that session is no longer on this host")?;
    Ok(Event::Session { seq: bump(tx)?, session: Box::new(session) })
}

pub(in crate::store) fn state_name(state: SessionState) -> &'static str {
    match state {
        SessionState::Running => "running",
        SessionState::Waiting => "waiting",
        SessionState::Done => "done",
        SessionState::Stopped => "stopped",
    }
}

pub(in crate::store) fn state_named(name: &str) -> SessionState {
    match name {
        "running" => SessionState::Running,
        "waiting" => SessionState::Waiting,
        "done" => SessionState::Done,
        _ => SessionState::Stopped,
    }
}

pub(in crate::store) fn agents_from(kept: Option<String>) -> Vec<String> {
    kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default()
}

/// Appends `agent` to the session's ordered history of agents, deduplicating earlier mentions so
/// the most recent agent always sits last.
pub(in crate::store) fn push_agent(mut history: Vec<String>, agent: &str) -> Vec<String> {
    let agent = agent.trim();
    if agent.is_empty() {
        return history;
    }
    history.retain(|seen| !seen.eq_ignore_ascii_case(agent));
    history.push(agent.to_owned());
    history
}

pub(in crate::store) fn summed(files: &[HandedFile]) -> Option<Handed> {
    (!files.is_empty()).then(|| Handed {
        changed_turn: None,
        files: files.len() as u32,
        bytes: files.iter().map(|file| file.bytes).sum(),
    })
}

pub(in crate::store) fn ci_from(kept: Option<String>) -> Option<Ci> {
    kept.and_then(|kept| serde_json::from_str(&kept).ok())
}

fn fresh_session_id() -> Result<SessionId> {
    let mut bytes = [0_u8; icebow_proto::SESSION_ID_RANDOM_LEN];
    getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the host could not make a session id: {why}"))?;
    Ok(SessionId::from_random_bytes(bytes))
}

/// An id that no session here goes by.
pub(in crate::store) fn new_session_id(tx: &Transaction<'_>) -> Result<SessionId> {
    for _ in 0..16 {
        let candidate = fresh_session_id()?;
        if lookup_row(tx, &candidate)?.is_none() {
            return Ok(candidate);
        }
    }
    bail!("the host could not allocate a unique session id")
}

fn link_kind(name: &str) -> GitHubKind {
    match name {
        "pull_request" => GitHubKind::PullRequest,
        "issue" => GitHubKind::Issue,
        _ => GitHubKind::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Event, Held};

    use crate::store::{Store, Taken};

    #[test]
    fn a_message_that_waits_is_told_of_though_one_beside_it_cannot_be_read() {
        let folder = std::env::temp_dir().join(format!("icebow-summaries-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let mut store = Store::open(&folder.join("state.sqlite")).unwrap();
        let taken = Taken { agent: "Codex", choice: "codex-acp", hops: 0 };
        let Event::Session { session, .. } = store.start("Tides", "Starting", &[], taken, None).unwrap() else {
            panic!("a session begins")
        };
        let held = r#"[7, {"id": 4, "text": "a number"}, {"id": "q1", "text": "first", "sent": {"any": []}}, null,
            {"id": "q2", "text": ["not text"]}, {"text": "of no name"}, {"id": "q3", "text": "last", "error": "why"}]"#;
        store.db.execute("UPDATE sessions SET held = ?1", [held]).unwrap();
        let held = |id: &str, text: &str, error: Option<&str>| Held {
            id: id.into(),
            text: text.into(),
            error: error.map(str::to_owned),
        };
        let summary = store.summary(&session.id).unwrap().unwrap();
        assert_eq!(summary.held, [held("q1", "first", None), held("q3", "last", Some("why"))]);
        drop(store);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
