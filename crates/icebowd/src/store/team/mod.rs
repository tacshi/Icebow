//! SQLite persistence for general session teams (any session plus all sessions it starts across
//! computers), their shared message boards and what they have to do.

mod moved;
mod tasks;

use std::collections::HashSet;

use anyhow::Result;
use icebow_proto::{
    Asker, BoardPost, Chosen, Event, HostId, MAX_BOARD_POST_BYTES, MAX_BOARD_SNAPSHOT_POSTS, NO_POSTS, Request,
    SessionId, SessionTeam, Task, TeamMember, TeamMemberState, TeamSnapshot, TeamTaskEdit, parse_board_mentions,
};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::Serialize;

pub(super) use self::moved::member_came;
pub(crate) use self::{moved::MemberGoesOn, tasks::TaskEdited};
use super::{
    Store,
    database::immediate_tx,
    lookup_row, now_ms, row_in,
    summaries::{changed, state_named},
};

/// How many bytes the posts an agent is told of at once take, together.
const POSTS_AT_ONCE_BYTES: usize = 128 * 1024;
/// How many posts one message to a member brings at most.
const POSTS_IN_A_MESSAGE: usize = 50;

fn public_id_in(db: &Connection, id: i64) -> Result<SessionId> {
    let public: String = db.query_row("SELECT public_id FROM sessions WHERE id = ?1", [id], |r| r.get(0))?;
    Ok(SessionId(public))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TeamMembership {
    pub root: SessionId,
    /// `0` when `root_host.is_some()` (remote child running on a different computer than the root).
    pub root_row: i64,
    pub root_host: Option<HostId>,
    pub root_computer: Option<String>,
    pub is_root: bool,
    pub parent: Option<SessionId>,
    pub report: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TeamMemberRow {
    pub session: SessionId,
    pub parent: Option<SessionId>,
    pub session_row: Option<i64>,
    pub remote_host: Option<HostId>,
    pub remote_computer: String,
    pub title: String,
    pub state: TeamMemberState,
    pub last_seen_seq: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct RemoteMemberRegistration<'a> {
    pub member_session: &'a SessionId,
    pub parent_session: &'a SessionId,
    pub remote_host: &'a HostId,
    pub remote_computer: &'a str,
    pub title: &'a str,
    pub agent_id: &'a str,
    pub agent_name: &'a str,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub branch: Option<&'a str>,
}

/// Read-only Team queries executed through [`Store::team_query`].
pub(crate) enum TeamQuery<'a> {
    Membership(&'a SessionId),
    Snapshot { session: &'a SessionId, since_post: Option<u64>, max_wakes: u32 },
    Active { max_wakes: u32 },
    Members(&'a SessionId),
    LiveCount(&'a SessionId),
    AllowedAgents(&'a SessionId),
}

/// Read-only Team query result returned by [`Store::team_query`].
pub(crate) enum TeamInfo {
    Membership(Option<TeamMembership>),
    Snapshot(Option<TeamSnapshot>),
    Active(Vec<TeamSnapshot>),
    Members(Vec<TeamMemberRow>),
    Count(usize),
    AllowedAgents(Vec<String>),
}

/// State-mutating Team operations executed atomically through [`Store::team_mutate`].
pub(crate) enum TeamOp<'a> {
    Ensure(&'a SessionId),
    /// Marks `root` as explicitly started or promoted as a team lead so it surfaces as a team even
    /// before its first task or child session exists.
    MarkPlanned(&'a SessionId),
    /// Persists the person-chosen provider IDs allowed for `root`'s team.
    SetAllowedAgents {
        root: &'a SessionId,
        agents: &'a [String],
    },
    RegisterLocal {
        root: &'a SessionId,
        parent: &'a SessionId,
        member: &'a SessionId,
    },
    RegisterRemote {
        root: &'a SessionId,
        reg: &'a RemoteMemberRegistration<'a>,
    },
    BindRemoteChildMeta {
        member: &'a SessionId,
        root: &'a SessionId,
        root_host: &'a HostId,
        root_computer: &'a str,
    },
    UpdateRemote {
        root: &'a SessionId,
        caller_host: &'a HostId,
        member_session: &'a SessionId,
        sync_seq: Option<u64>,
        title: Option<&'a str>,
        state: TeamMemberState,
        activity: &'a str,
        branch: Option<&'a str>,
        agent_id: Option<&'a str>,
        agent_name: Option<&'a str>,
        model: Option<&'a str>,
        effort: Option<&'a str>,
        tasks: Option<&'a [Task]>,
        request_title: Option<Option<&'a str>>,
        reset_wakes: bool,
        max_wakes: u32,
    },
    /// A member went on at another computer, which the one it was on says.
    MemberGoesOn {
        root: &'a SessionId,
        goes_on: &'a MemberGoesOn<'a>,
        max_wakes: u32,
    },
    AppendPost {
        root: &'a SessionId,
        author: &'a str,
        author_title: &'a str,
        body: &'a str,
    },
    /// Adds or changes a task, for the member `by`, or for the person.
    EditTask {
        root: &'a SessionId,
        by: Option<&'a SessionId>,
        edit: &'a TeamTaskEdit,
    },
    /// Gives the posts others wrote that `member_session` was not given yet, oldest first and as many
    /// as one message has room for, and takes them as given.
    TakeUnread {
        root: &'a SessionId,
        member_session: &'a SessionId,
    },
    /// The posts from `seq` on did not reach `member_session`: they are unread again.
    GiveBack {
        root: &'a SessionId,
        member_session: &'a SessionId,
        seq: u64,
    },
    /// Members are about to be woken without the person having asked for it.
    CountWake(&'a SessionId),
    /// The wake that was counted woke nobody.
    UncountWake(&'a SessionId),
    ResetAutoWakes {
        session: &'a SessionId,
        max_wakes: u32,
    },
    RefreshForSession {
        session: &'a SessionId,
        max_wakes: u32,
    },
}

/// What a [`TeamOp`] came to.
pub(crate) enum TeamMut {
    Ensured(Option<Event>),
    AllowedAgentsUpdated,
    RegisteredLocal(Vec<Event>),
    RegisteredRemote(Option<Event>),
    MaybeUpdated(Option<(TeamSnapshot, Option<Event>)>),
    BoundMeta(Event),
    Posted(BoardPost),
    TaskEdited(Box<TaskEdited>),
    /// With whether there are `more` than one message has room for.
    Unread {
        posts: Vec<BoardPost>,
        more: bool,
    },
    GivenBack,
    /// Automatic wakes since the person last said something, with this one.
    Wakes(u32),
}

fn state_as_str(state: TeamMemberState) -> &'static str {
    match state {
        TeamMemberState::Starting => "starting",
        TeamMemberState::Working => "working",
        TeamMemberState::NeedsYou => "needs_you",
        TeamMemberState::Waiting => "waiting",
        TeamMemberState::Stopped => "stopped",
        TeamMemberState::Failed => "failed",
        TeamMemberState::Unknown => "waiting",
    }
}

fn parse_member_state(raw: &str) -> TeamMemberState {
    match raw.trim().to_ascii_lowercase().as_str() {
        "starting" => TeamMemberState::Starting,
        "working" => TeamMemberState::Working,
        "needs_you" => TeamMemberState::NeedsYou,
        "waiting" => TeamMemberState::Waiting,
        "stopped" => TeamMemberState::Stopped,
        "failed" => TeamMemberState::Failed,
        _ => TeamMemberState::Waiting,
    }
}

/// Whether a member has a turn going. One that finished its turn rests, and takes no place in the
/// team's limit.
fn is_live_state(state: TeamMemberState) -> bool {
    matches!(state, TeamMemberState::Starting | TeamMemberState::Working | TeamMemberState::NeedsYou)
}

fn chosen_value(chosen_json: Option<&str>, key: &str) -> Option<String> {
    let list: Vec<Chosen> = chosen_json.and_then(|raw| serde_json::from_str(raw).ok())?;
    list.into_iter().find(|c| c.id.eq_ignore_ascii_case(key)).map(|c| c.value).filter(|v| !v.trim().is_empty())
}

fn request_title(request_json: Option<&str>) -> Option<String> {
    let req: Request = request_json.and_then(|raw| serde_json::from_str(raw).ok())?;
    let t = req.title.trim();
    (!t.is_empty()).then(|| t.to_owned())
}

fn parse_tasks(tasks_json: Option<&str>) -> Vec<Task> {
    tasks_json.and_then(|raw| serde_json::from_str(raw).ok()).unwrap_or_default()
}

pub(super) struct TeamClearImpact {
    orphaned_members: Vec<i64>,
    affected_roots: Vec<i64>,
}

/// Collects surviving local teammates whose cached `sessions.team_meta` must be updated after
/// `to_delete` rows are removed by `clear_archived`.
pub(super) fn team_impact_before_delete(
    tx: &Transaction<'_>,
    to_delete: &[(i64, SessionId)],
    deleting_rows: &HashSet<i64>,
) -> Result<TeamClearImpact> {
    let mut orphaned_members = Vec::new();
    let mut affected_roots = Vec::new();
    let mut members_of_root = tx.prepare(
        "SELECT member_session_id FROM team_members
         WHERE root_session_id = ?1 AND remote_host = '' AND member_session_id IS NOT NULL",
    )?;
    let mut roots_of_member = tx.prepare(
        "SELECT root_session_id FROM team_members
         WHERE member_session_id = ?1 AND remote_host = ''",
    )?;
    for &(row_id, _) in to_delete {
        for member_row in members_of_root.query_map([row_id], |r| r.get::<_, i64>(0))? {
            let member_row = member_row?;
            if !deleting_rows.contains(&member_row) && !orphaned_members.contains(&member_row) {
                orphaned_members.push(member_row);
            }
        }
        for root_row in roots_of_member.query_map([row_id], |r| r.get::<_, i64>(0))? {
            let root_row = root_row?;
            if !deleting_rows.contains(&root_row) && !affected_roots.contains(&root_row) {
                affected_roots.push(root_row);
            }
        }
    }
    Ok(TeamClearImpact { orphaned_members, affected_roots })
}

/// Clears stale `sessions.team_meta` on surviving local members of deleted roots and recomputes
/// cached `sessions.team_meta` on surviving roots of deleted local members.
pub(super) fn repair_team_meta_after_delete(tx: &Transaction<'_>, impact: TeamClearImpact) -> Result<Vec<Event>> {
    let mut events = Vec::new();
    for member_row in impact.orphaned_members {
        if tx.execute("UPDATE sessions SET team_meta = NULL WHERE id = ?1 AND team_meta IS NOT NULL", [member_row])? > 0
        {
            events.push(changed(tx, member_row)?);
        }
    }
    for root_row in impact.affected_roots {
        if let Some(ev) = recompute_root_meta_in(tx, root_row)? {
            events.push(ev);
        }
    }
    Ok(events)
}

fn recompute_root_meta_in(tx: &Transaction<'_>, root_row: i64) -> Result<Option<Event>> {
    let Some((root_id, planned)): Option<(String, bool)> = tx
        .query_row(
            "SELECT s.public_id, COALESCE(t.planned, 0) != 0
             FROM teams t
             JOIN sessions s ON s.id = t.root_session_id
             WHERE t.root_session_id = ?1",
            [root_row],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };

    let mut stmt = tx.prepare_cached(
        "SELECT m.remote_host, m.remote_state, s.state, COALESCE(s.settled, 0), COALESCE(s.turns, 0),
                COALESCE(s.says, '')
         FROM team_members m
         LEFT JOIN sessions s ON s.id = m.member_session_id AND m.remote_host = ''
         WHERE m.root_session_id = ?1",
    )?;
    let rows = stmt
        .query_map([root_row], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)? != 0,
                row.get::<_, i64>(4)?.max(0) as u64,
                row.get::<_, String>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);

    let mut working = 0u16;
    let mut waiting = 0u16;
    let mut needs_you = 0u16;
    let mut total_members = 0u16;
    for (remote_host, remote_state, local_state, settled, turns, says) in rows {
        total_members = total_members.saturating_add(1);
        let st = if !remote_host.is_empty() {
            parse_member_state(&remote_state)
        } else if let Some(s_str) = local_state {
            TeamMemberState::from_session(state_named(&s_str), settled, turns, &says)
        } else {
            TeamMemberState::Stopped
        };
        match st {
            TeamMemberState::Starting | TeamMemberState::Working => working = working.saturating_add(1),
            TeamMemberState::NeedsYou => needs_you = needs_you.saturating_add(1),
            TeamMemberState::Waiting => waiting = waiting.saturating_add(1),
            TeamMemberState::Stopped | TeamMemberState::Failed | TeamMemberState::Unknown => {}
        }
    }

    let has_tasks: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM team_tasks WHERE root_session_id = ?1 AND status != 'removed')",
        [root_row],
        |row| row.get(0),
    )?;
    let meta = if total_members == 0 && !has_tasks && !planned {
        None
    } else {
        Some(SessionTeam {
            root: SessionId(root_id),
            root_host: None,
            root_computer: None,
            is_root: true,
            working,
            waiting,
            needs_you,
            total_members,
            has_tasks,
            planned,
        })
    };
    let encoded = meta.as_ref().map(serde_json::to_string).transpose()?;
    let current: Option<String> = tx
        .query_row("SELECT team_meta FROM sessions WHERE id = ?1", [root_row], |row| row.get(0))
        .optional()?
        .flatten();
    if current == encoded {
        return Ok(None);
    }
    tx.execute("UPDATE sessions SET team_meta = ?2 WHERE id = ?1", params![root_row, encoded])?;
    Ok(Some(changed(tx, root_row)?))
}

fn load_snapshot_in(
    db: &Connection,
    root_row: i64,
    since_post: Option<u64>,
    max_wakes: u32,
) -> Result<Option<TeamSnapshot>> {
    let Some((root_id, title, auto_wakes, updated_ms)): Option<(String, String, i64, i64)> = db
        .query_row(
            "SELECT s.public_id, s.title, t.auto_wakes, t.updated_ms
             FROM teams t
             JOIN sessions s ON s.id = t.root_session_id
             WHERE t.root_session_id = ?1",
            [root_row],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .optional()?
    else {
        return Ok(None);
    };

    let mut m_stmt = db.prepare_cached(
        "SELECT m.member_key,
                m.parent_session_id,
                m.remote_host,
                m.remote_session_id,
                m.remote_computer,
                m.remote_title,
                m.remote_agent_id,
                m.remote_agent_name,
                m.remote_model,
                m.remote_effort,
                m.remote_branch,
                m.remote_state,
                m.remote_activity,
                m.remote_tasks,
                m.remote_request_title,
                m.created_ms,
                m.updated_ms,
                s.public_id,
                COALESCE(s.title, ''),
                COALESCE(s.agent_choice, ''),
                COALESCE(s.agent, ''),
                s.chosen,
                (SELECT branch FROM session_projects WHERE session_id = s.id ORDER BY position LIMIT 1),
                s.state,
                COALESCE(s.settled, 0),
                COALESCE(s.says, ''),
                COALESCE(s.turns, 0),
                s.tasks,
                s.request,
                COALESCE(s.updated_ms, 0)
         FROM team_members m
         LEFT JOIN sessions s ON s.id = m.member_session_id AND m.remote_host = ''
         WHERE m.root_session_id = ?1
         ORDER BY m.created_ms ASC, m.member_key ASC",
    )?;
    let members = m_stmt
        .query_map([root_row], |row| {
            let member_key: String = row.get(0)?;
            let parent_raw: String = row.get(1)?;
            let parent = (!parent_raw.is_empty()).then_some(SessionId(parent_raw));
            let remote_host: String = row.get(2)?;
            let remote_sid: String = row.get(3)?;
            let remote_computer: String = row.get(4)?;
            let m_created: i64 = row.get(15)?;
            let m_updated: i64 = row.get(16)?;

            if !remote_host.is_empty() {
                let r_model: String = row.get(8)?;
                let r_effort: String = row.get(9)?;
                let r_branch: String = row.get(10)?;
                let r_state: String = row.get(11)?;
                let r_tasks: Option<String> = row.get(13)?;
                let r_req: Option<String> = row.get(14)?;
                Ok(TeamMember {
                    session: SessionId(remote_sid),
                    parent,
                    title: row.get(5)?,
                    host: Some(HostId(remote_host)),
                    computer: remote_computer,
                    agent_id: row.get(6)?,
                    agent_name: row.get(7)?,
                    model: (!r_model.is_empty()).then_some(r_model),
                    effort: (!r_effort.is_empty()).then_some(r_effort),
                    branch: (!r_branch.is_empty()).then_some(r_branch),
                    state: parse_member_state(&r_state),
                    activity: row.get(12)?,
                    request_title: r_req.filter(|s| !s.is_empty()),
                    tasks: parse_tasks(r_tasks.as_deref()),
                    created_ms: m_created.max(0) as u64,
                    updated_ms: m_updated.max(0) as u64,
                })
            } else {
                let local_sid: Option<String> = row.get(17)?;
                let local_title: String = row.get(18)?;
                let chosen_json: Option<String> = row.get(21)?;
                let state_raw: Option<String> = row.get(23)?;
                let settled = row.get::<_, i64>(24)? != 0;
                let says: String = row.get(25)?;
                let turns: u64 = row.get::<_, i64>(26)?.max(0) as u64;
                let tasks_json: Option<String> = row.get(27)?;
                let req_json: Option<String> = row.get(28)?;
                let s_updated: i64 = row.get(29)?;
                let state = match state_raw {
                    Some(ref st) => TeamMemberState::from_session(state_named(st), settled, turns, &says),
                    None => TeamMemberState::Stopped,
                };
                Ok(TeamMember {
                    session: SessionId(local_sid.unwrap_or(member_key)),
                    parent,
                    title: local_title,
                    host: None,
                    computer: String::new(),
                    agent_id: row.get(19)?,
                    agent_name: row.get(20)?,
                    model: chosen_value(chosen_json.as_deref(), "model"),
                    effort: chosen_value(chosen_json.as_deref(), "thought_level")
                        .or_else(|| chosen_value(chosen_json.as_deref(), "reasoning_effort"))
                        .or_else(|| chosen_value(chosen_json.as_deref(), "effort")),
                    branch: row.get(22)?,
                    state,
                    activity: says,
                    request_title: request_title(req_json.as_deref()),
                    tasks: parse_tasks(tasks_json.as_deref()),
                    created_ms: m_created.max(0) as u64,
                    updated_ms: m_updated.max(s_updated).max(0) as u64,
                })
            }
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut posts = if let Some(since) = since_post {
        let mut p_stmt = db.prepare_cached(
            "SELECT seq, author, author_title, mentions_json, body, at_ms
             FROM team_posts
             WHERE root_session_id = ?1 AND seq > ?2
             ORDER BY seq ASC
             LIMIT ?3",
        )?;
        p_stmt
            .query_map(
                params![root_row, i64::try_from(since).unwrap_or(i64::MAX), MAX_BOARD_SNAPSHOT_POSTS as i64],
                |row| {
                    let mentions_raw: String = row.get(3)?;
                    let mentions: Vec<String> = serde_json::from_str(&mentions_raw).unwrap_or_default();
                    Ok(BoardPost {
                        seq: row.get::<_, i64>(0)?.max(0) as u64,
                        author: row.get(1)?,
                        author_title: row.get(2)?,
                        mentions,
                        body: row.get(4)?,
                        at_ms: row.get::<_, i64>(5)?.max(0) as u64,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        let mut p_stmt = db.prepare_cached(
            "SELECT seq, author, author_title, mentions_json, body, at_ms
             FROM team_posts
             WHERE root_session_id = ?1
             ORDER BY seq DESC
             LIMIT ?2",
        )?;
        let mut collected = p_stmt
            .query_map(params![root_row, MAX_BOARD_SNAPSHOT_POSTS as i64], |row| {
                let mentions_raw: String = row.get(3)?;
                let mentions: Vec<String> = serde_json::from_str(&mentions_raw).unwrap_or_default();
                Ok(BoardPost {
                    seq: row.get::<_, i64>(0)?.max(0) as u64,
                    author: row.get(1)?,
                    author_title: row.get(2)?,
                    mentions,
                    body: row.get(4)?,
                    at_ms: row.get::<_, i64>(5)?.max(0) as u64,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        collected.reverse();
        collected
    };
    posts.shrink_to_fit();
    let newest_post: i64 =
        db.query_row("SELECT COALESCE(MAX(seq), 0) FROM team_posts WHERE root_session_id = ?1", [root_row], |row| {
            row.get(0)
        })?;

    Ok(Some(TeamSnapshot {
        root: SessionId(root_id),
        title,
        members,
        posts,
        newest_post: newest_post.max(0) as u64,
        tasks: tasks::tasks_in(db, root_row)?,
        wakes_paused: (auto_wakes.max(0) as u32) >= max_wakes,
        updated_ms: updated_ms.max(0) as u64,
    }))
}

fn membership_in(db: &Connection, session: &SessionId) -> Result<Option<TeamMembership>> {
    let Some(row_id) = lookup_row(db, session)? else {
        return Ok(None);
    };
    let is_root: bool = db
        .query_row("SELECT EXISTS(SELECT 1 FROM teams WHERE root_session_id = ?1)", [row_id], |r| r.get(0))
        .unwrap_or(false);
    if is_root {
        let root = public_id_in(db, row_id)?;
        return Ok(Some(TeamMembership {
            root,
            root_row: row_id,
            root_host: None,
            root_computer: None,
            is_root: true,
            parent: None,
            report: false,
        }));
    }
    let asked_by_raw: Option<String> =
        db.query_row("SELECT asked_by FROM sessions WHERE id = ?1", [row_id], |r| r.get(0)).optional()?.flatten();
    let asker: Option<Asker> = asked_by_raw.as_deref().and_then(|s| serde_json::from_str(s).ok());
    let report = asker.as_ref().is_none_or(|a| a.report);

    let local_member: Option<(i64, String)> = db
        .query_row(
            "SELECT root_session_id, parent_session_id
             FROM team_members
             WHERE member_session_id = ?1 AND remote_host = ''",
            [row_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if let Some((root_row, parent_raw)) = local_member {
        let root = public_id_in(db, root_row)?;
        let parent = (!parent_raw.is_empty()).then_some(SessionId(parent_raw)).or_else(|| Some(root.clone()));
        return Ok(Some(TeamMembership {
            root,
            root_row,
            root_host: None,
            root_computer: None,
            is_root: false,
            parent,
            report,
        }));
    }

    if let Some(asker) = asker
        && let Some(root_host) = asker.team_host.clone()
    {
        return Ok(Some(TeamMembership {
            root: asker.effective_team_root().clone(),
            root_row: 0,
            root_host: Some(root_host),
            root_computer: asker.team_computer.or_else(|| Some(asker.on.clone())),
            is_root: false,
            parent: Some(asker.session),
            report: asker.report,
        }));
    }

    let raw_meta: Option<String> =
        db.query_row("SELECT team_meta FROM sessions WHERE id = ?1", [row_id], |r| r.get(0)).optional()?.flatten();
    if let Some(meta) = raw_meta.and_then(|s| serde_json::from_str::<SessionTeam>(&s).ok())
        && !meta.is_root
        && meta.root_host.is_some()
    {
        return Ok(Some(TeamMembership {
            root: meta.root,
            root_row: 0,
            root_host: meta.root_host,
            root_computer: meta.root_computer,
            is_root: false,
            parent: None,
            report,
        }));
    }
    Ok(None)
}

fn snapshot_in(
    db: &Connection,
    session: &SessionId,
    since_post: Option<u64>,
    max_wakes: u32,
) -> Result<Option<TeamSnapshot>> {
    let Some(member) = membership_in(db, session)? else {
        return Ok(None);
    };
    if member.root_host.is_some() {
        return Ok(None);
    }
    load_snapshot_in(db, member.root_row, since_post, max_wakes)
}

fn active_teams_in(db: &Connection, max_wakes: u32) -> Result<Vec<TeamSnapshot>> {
    let mut stmt = db.prepare_cached(
        "SELECT t.root_session_id, COALESCE(t.planned, 0) != 0
         FROM teams t
         JOIN sessions s ON s.id = t.root_session_id
         WHERE s.archived = 0
         ORDER BY t.updated_ms DESC",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, bool>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut out = Vec::with_capacity(rows.len());
    for (root_row, planned) in rows {
        if let Some(snap) = load_snapshot_in(db, root_row, NO_POSTS, max_wakes)?
            && (planned || !(snap.members.is_empty() && snap.newest_post == 0 && snap.tasks.is_empty()))
        {
            out.push(snap);
        }
    }
    Ok(out)
}

fn members_in(db: &Connection, root: &SessionId) -> Result<Vec<TeamMemberRow>> {
    let Some(root_row) = lookup_row(db, root)? else {
        return Ok(Vec::new());
    };
    let mut stmt = db.prepare_cached(
        "SELECT m.member_key, m.parent_session_id, m.member_session_id,
                m.remote_host, m.remote_session_id, m.remote_computer, m.remote_title,
                m.remote_state, m.last_seen_seq,
                s.public_id, COALESCE(s.title, ''),
                s.state, COALESCE(s.settled, 0), COALESCE(s.turns, 0), COALESCE(s.says, '')
         FROM team_members m
         LEFT JOIN sessions s ON s.id = m.member_session_id AND m.remote_host = ''
         WHERE m.root_session_id = ?1
         ORDER BY m.created_ms ASC, m.member_key ASC",
    )?;
    let rows = stmt
        .query_map([root_row], |row| {
            let key: String = row.get(0)?;
            let parent_raw: String = row.get(1)?;
            let local_row: Option<i64> = row.get(2)?;
            let remote_host: String = row.get(3)?;
            let remote_sid: String = row.get(4)?;
            let remote_computer: String = row.get(5)?;
            let remote_title: String = row.get(6)?;
            let remote_state: String = row.get(7)?;
            let last_seen_seq = row.get::<_, i64>(8)?.max(0) as u64;
            let local_sid: Option<String> = row.get(9)?;
            let local_title: String = row.get(10)?;
            let local_state: Option<String> = row.get(11)?;
            let local_settled = row.get::<_, i64>(12)? != 0;
            let local_turns = row.get::<_, i64>(13)?.max(0) as u64;
            let local_says: String = row.get(14)?;

            let (session, session_row, host, title, state) = if !remote_host.is_empty() {
                (
                    SessionId(remote_sid),
                    None,
                    Some(HostId(remote_host)),
                    remote_title,
                    parse_member_state(&remote_state),
                )
            } else {
                let st = local_state
                    .as_deref()
                    .map(|s| TeamMemberState::from_session(state_named(s), local_settled, local_turns, &local_says))
                    .unwrap_or(TeamMemberState::Stopped);
                (SessionId(local_sid.unwrap_or(key)), local_row, None, local_title, st)
            };
            Ok(TeamMemberRow {
                session,
                parent: (!parent_raw.is_empty()).then_some(SessionId(parent_raw)),
                session_row,
                remote_host: host,
                remote_computer,
                title,
                state,
                last_seen_seq,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

fn live_count_in(db: &Connection, session: &SessionId) -> Result<usize> {
    let Some(member) = membership_in(db, session)? else {
        return Ok(0);
    };
    if member.root_host.is_some() {
        return Ok(0);
    }
    let rows = members_in(db, &member.root)?;
    Ok(rows.into_iter().filter(|m| is_live_state(m.state)).count())
}

fn allowed_agents_in(db: &Connection, session: &SessionId) -> Result<Vec<String>> {
    let Some(member) = membership_in(db, session)? else {
        return Ok(Vec::new());
    };
    if member.root_host.is_some() {
        return Ok(Vec::new());
    }
    let mut stmt =
        db.prepare("SELECT agent_id FROM team_allowed_agents WHERE root_session_id = ?1 ORDER BY agent_id ASC")?;
    let rows = stmt.query_map([member.root_row], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn set_allowed_agents_in(db: &mut Connection, root: &SessionId, agents: &[String]) -> Result<TeamMut> {
    let now = now_ms();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let root_row = row_in(&tx, root)?;
    ensure_team_row_in(&tx, root_row, now)?;
    tx.execute("DELETE FROM team_allowed_agents WHERE root_session_id = ?1", [root_row])?;
    let mut insert =
        tx.prepare("INSERT OR IGNORE INTO team_allowed_agents (root_session_id, agent_id) VALUES (?1, ?2)")?;
    for agent in agents {
        let trimmed = agent.trim();
        if !trimmed.is_empty() {
            insert.execute(params![root_row, trimmed])?;
        }
    }
    drop(insert);
    tx.execute("UPDATE teams SET updated_ms = ?2 WHERE root_session_id = ?1", params![root_row, now])?;
    tx.commit()?;
    Ok(TeamMut::AllowedAgentsUpdated)
}

fn ensure_team_row_in(tx: &Transaction<'_>, root_row: i64, now: i64) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO teams (root_session_id, created_ms, updated_ms) VALUES (?1, ?2, ?2)",
        params![root_row, now],
    )?;
    Ok(())
}

fn ensure_in(db: &mut Connection, root: &SessionId) -> Result<TeamMut> {
    let now = now_ms();
    let tx = immediate_tx(db)?;
    let root_row = row_in(&tx, root)?;
    ensure_team_row_in(&tx, root_row, now)?;
    let ev = recompute_root_meta_in(&tx, root_row)?;
    tx.commit()?;
    Ok(TeamMut::Ensured(ev))
}

fn mark_planned_in(db: &mut Connection, root: &SessionId) -> Result<TeamMut> {
    let now = now_ms();
    let tx = immediate_tx(db)?;
    let root_row = row_in(&tx, root)?;
    tx.execute(
        "INSERT INTO teams (root_session_id, planned, created_ms, updated_ms) VALUES (?1, 1, ?2, ?2)
         ON CONFLICT(root_session_id) DO UPDATE SET planned = 1, updated_ms = excluded.updated_ms",
        params![root_row, now],
    )?;
    let ev = recompute_root_meta_in(&tx, root_row)?;
    tx.commit()?;
    Ok(TeamMut::Ensured(ev))
}

fn register_local_in(db: &mut Connection, root: &SessionId, parent: &SessionId, member: &SessionId) -> Result<TeamMut> {
    let now = now_ms();
    let tx = immediate_tx(db)?;
    let root_row = row_in(&tx, root)?;
    let member_row = row_in(&tx, member)?;
    ensure_team_row_in(&tx, root_row, now)?;

    let latest_seq: i64 = tx
        .query_row("SELECT COALESCE(MAX(seq), 0) FROM team_posts WHERE root_session_id = ?1", [root_row], |r| r.get(0))
        .unwrap_or(0);

    tx.execute(
        "INSERT OR IGNORE INTO team_members
            (root_session_id, member_key, parent_session_id, member_session_id, last_seen_seq, created_ms, updated_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
        params![root_row, member.0, parent.0, member_row, latest_seq, now],
    )?;
    tx.execute("UPDATE teams SET updated_ms = ?2 WHERE root_session_id = ?1", params![root_row, now])?;

    let child_meta = SessionTeam {
        root: root.clone(),
        root_host: None,
        root_computer: None,
        is_root: false,
        working: 0,
        waiting: 0,
        needs_you: 0,
        total_members: 0,
        has_tasks: false,
        planned: false,
    };
    let encoded_child = serde_json::to_string(&child_meta)?;
    tx.execute("UPDATE sessions SET team_meta = ?2 WHERE id = ?1", params![member_row, encoded_child])?;

    let mut events = Vec::new();
    events.push(changed(&tx, member_row)?);
    if let Some(root_ev) = recompute_root_meta_in(&tx, root_row)? {
        events.push(root_ev);
    }
    tx.commit()?;
    Ok(TeamMut::RegisteredLocal(events))
}

fn register_remote_in(db: &mut Connection, root: &SessionId, reg: &RemoteMemberRegistration<'_>) -> Result<TeamMut> {
    let now = now_ms();
    let tx = immediate_tx(db)?;
    let root_row = row_in(&tx, root)?;
    ensure_team_row_in(&tx, root_row, now)?;

    let latest_seq: i64 = tx
        .query_row("SELECT COALESCE(MAX(seq), 0) FROM team_posts WHERE root_session_id = ?1", [root_row], |r| r.get(0))
        .unwrap_or(0);

    tx.execute(
        "INSERT INTO team_members (
            root_session_id, member_key, parent_session_id, member_session_id,
            remote_host, remote_session_id, remote_computer, remote_title,
            remote_agent_id, remote_agent_name, remote_model, remote_effort, remote_branch,
            remote_state, remote_activity, last_seen_seq, created_ms, updated_ms
         ) VALUES (
            ?1, ?2, ?3, NULL,
            ?4, ?5, ?6, ?7,
            ?8, ?9, ?10, ?11, ?12,
            'working', 'Starting', ?13, ?14, ?14
         )
         ON CONFLICT(root_session_id, member_key) DO UPDATE SET
            remote_title = CASE WHEN excluded.remote_title != '' THEN excluded.remote_title ELSE team_members.remote_title END,
            remote_agent_id = CASE WHEN excluded.remote_agent_id != '' THEN excluded.remote_agent_id ELSE team_members.remote_agent_id END,
            remote_agent_name = CASE WHEN excluded.remote_agent_name != '' THEN excluded.remote_agent_name ELSE team_members.remote_agent_name END,
            remote_model = CASE WHEN excluded.remote_model != '' THEN excluded.remote_model ELSE team_members.remote_model END,
            remote_effort = CASE WHEN excluded.remote_effort != '' THEN excluded.remote_effort ELSE team_members.remote_effort END,
            remote_branch = CASE WHEN excluded.remote_branch != '' THEN excluded.remote_branch ELSE team_members.remote_branch END,
            updated_ms = excluded.updated_ms",
        params![
            root_row,
            reg.member_session.0,
            reg.parent_session.0,
            reg.remote_host.0,
            reg.member_session.0,
            reg.remote_computer,
            reg.title,
            reg.agent_id,
            reg.agent_name,
            reg.model.unwrap_or(""),
            reg.effort.unwrap_or(""),
            reg.branch.unwrap_or(""),
            latest_seq,
            now
        ],
    )?;
    tx.execute("UPDATE teams SET updated_ms = ?2 WHERE root_session_id = ?1", params![root_row, now])?;

    let event = recompute_root_meta_in(&tx, root_row)?;
    tx.commit()?;
    Ok(TeamMut::RegisteredRemote(event))
}

fn bind_remote_child_meta_in(
    db: &mut Connection,
    member: &SessionId,
    root: &SessionId,
    root_host: &HostId,
    root_computer: &str,
) -> Result<TeamMut> {
    let tx = immediate_tx(db)?;
    let member_row = row_in(&tx, member)?;
    let meta = SessionTeam {
        root: root.clone(),
        root_host: Some(root_host.clone()),
        root_computer: (!root_computer.is_empty()).then(|| root_computer.to_owned()),
        is_root: false,
        working: 0,
        waiting: 0,
        needs_you: 0,
        total_members: 0,
        has_tasks: false,
        planned: false,
    };
    let encoded = serde_json::to_string(&meta)?;
    tx.execute("UPDATE sessions SET team_meta = ?2 WHERE id = ?1", params![member_row, encoded])?;
    let ev = changed(&tx, member_row)?;
    tx.commit()?;
    Ok(TeamMut::BoundMeta(ev))
}

#[allow(clippy::too_many_arguments)]
fn update_remote_in(
    db: &mut Connection,
    root: &SessionId,
    caller_host: &HostId,
    member_session: &SessionId,
    sync_seq: Option<u64>,
    title: Option<&str>,
    state: TeamMemberState,
    activity: &str,
    branch: Option<&str>,
    agent_id: Option<&str>,
    agent_name: Option<&str>,
    model: Option<&str>,
    effort: Option<&str>,
    tasks: Option<&[Task]>,
    request_title_opt: Option<Option<&str>>,
    reset_wakes: bool,
    max_wakes: u32,
) -> Result<TeamMut> {
    let now = now_ms();
    let tx = immediate_tx(db)?;
    let Some(root_row) = lookup_row(&tx, root)? else {
        return Ok(TeamMut::MaybeUpdated(None));
    };
    let tasks_json = tasks.map(serde_json::to_string).transpose()?;
    let (update_req, req_val) = match request_title_opt {
        Some(val) => (1i64, val),
        None => (0i64, None),
    };
    let clean_title = title.map(str::trim).filter(|s| !s.is_empty());
    let updated = if let Some(seq) = sync_seq.filter(|&s| s > 0) {
        tx.execute(
            "UPDATE team_members SET
                remote_title = COALESCE(?3, remote_title),
                remote_state = ?4,
                remote_activity = ?5,
                remote_branch = COALESCE(?6, remote_branch),
                remote_agent_id = COALESCE(?7, remote_agent_id),
                remote_agent_name = COALESCE(?8, remote_agent_name),
                remote_model = COALESCE(?9, remote_model),
                remote_effort = COALESCE(?10, remote_effort),
                remote_tasks = COALESCE(?11, remote_tasks),
                remote_request_title = CASE WHEN ?12 != 0 THEN ?13 ELSE remote_request_title END,
                remote_sync_seq = ?16,
                updated_ms = ?14
             WHERE root_session_id = ?1
               AND remote_host = ?15
               AND remote_session_id = ?2
               AND remote_sync_seq < ?16",
            params![
                root_row,
                member_session.0,
                clean_title,
                state_as_str(state),
                activity,
                branch,
                agent_id,
                agent_name,
                model,
                effort,
                tasks_json,
                update_req,
                req_val,
                now,
                caller_host.0,
                seq as i64,
            ],
        )?
    } else {
        tx.execute(
            "UPDATE team_members SET
                remote_title = COALESCE(?3, remote_title),
                remote_state = ?4,
                remote_activity = ?5,
                remote_branch = COALESCE(?6, remote_branch),
                remote_agent_id = COALESCE(?7, remote_agent_id),
                remote_agent_name = COALESCE(?8, remote_agent_name),
                remote_model = COALESCE(?9, remote_model),
                remote_effort = COALESCE(?10, remote_effort),
                remote_tasks = COALESCE(?11, remote_tasks),
                remote_request_title = CASE WHEN ?12 != 0 THEN ?13 ELSE remote_request_title END,
                updated_ms = ?14
             WHERE root_session_id = ?1
               AND remote_host = ?15
               AND remote_session_id = ?2",
            params![
                root_row,
                member_session.0,
                clean_title,
                state_as_str(state),
                activity,
                branch,
                agent_id,
                agent_name,
                model,
                effort,
                tasks_json,
                update_req,
                req_val,
                now,
                caller_host.0,
            ],
        )?
    };
    if updated == 0 {
        return Ok(TeamMut::MaybeUpdated(None));
    }
    if reset_wakes {
        tx.execute(
            "UPDATE teams SET auto_wakes = 0, updated_ms = ?2 WHERE root_session_id = ?1 AND auto_wakes != 0",
            params![root_row, now],
        )?;
    }
    let event = recompute_root_meta_in(&tx, root_row)?;
    let snap = load_snapshot_in(&tx, root_row, NO_POSTS, max_wakes)?;
    tx.commit()?;
    Ok(TeamMut::MaybeUpdated(snap.map(|s| (s, event))))
}

fn cut_to(body: &str, most: usize) -> String {
    if body.len() <= most {
        return body.to_owned();
    }
    format!("{}…", body[..body.floor_char_boundary(most)].trim_end())
}

/// How many of `posts`, in this order, an agent may be told of at once, each of them whole.
pub(crate) fn posts_at_once<'a, P: Serialize + 'a>(posts: impl Iterator<Item = &'a P>) -> usize {
    let mut taken = 0;
    posts
        .take_while(|post| {
            // As it is sent, where line breaks and quotes take more.
            taken += serde_json::to_vec(post).map_or(POSTS_AT_ONCE_BYTES, |sent| sent.len());
            taken <= POSTS_AT_ONCE_BYTES
        })
        .count()
}

fn append_post_in(
    db: &mut Connection,
    root: &SessionId,
    author: &str,
    author_title: &str,
    body: &str,
) -> Result<TeamMut> {
    let now = now_ms();
    let bounded_body = cut_to(body, MAX_BOARD_POST_BYTES);
    let mentions = parse_board_mentions(&bounded_body);
    let mentions_json = serde_json::to_string(&mentions)?;
    let tx = immediate_tx(db)?;
    let root_row = row_in(&tx, root)?;
    ensure_team_row_in(&tx, root_row, now)?;

    let next_seq: i64 =
        tx.query_row("SELECT COALESCE(MAX(seq), 0) + 1 FROM team_posts WHERE root_session_id = ?1", [root_row], |r| {
            r.get(0)
        })?;
    tx.execute(
        "INSERT INTO team_posts (root_session_id, seq, author, author_title, mentions_json, body, at_ms)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![root_row, next_seq, author, author_title, mentions_json, bounded_body, now],
    )?;

    if author == "user" {
        tx.execute("UPDATE teams SET auto_wakes = 0 WHERE root_session_id = ?1", [root_row])?;
    }
    tx.execute("UPDATE teams SET updated_ms = ?2 WHERE root_session_id = ?1", params![root_row, now])?;
    tx.commit()?;
    Ok(TeamMut::Posted(BoardPost {
        seq: next_seq as u64,
        author: author.to_owned(),
        author_title: author_title.to_owned(),
        mentions,
        body: bounded_body,
        at_ms: now.max(0) as u64,
    }))
}

fn count_wake_in(db: &Connection, root: &SessionId, by: i64) -> Result<TeamMut> {
    let count: Option<i64> = match lookup_row(db, root)? {
        Some(root_row) => db
            .query_row(
                "UPDATE teams SET auto_wakes = MAX(auto_wakes + ?2, 0) WHERE root_session_id = ?1 RETURNING auto_wakes",
                [root_row, by],
                |r| r.get(0),
            )
            .optional()?,
        None => None,
    };
    Ok(TeamMut::Wakes(count.unwrap_or(0).max(0) as u32))
}

fn take_unread_in(db: &mut Connection, root: &SessionId, member_session: &SessionId) -> Result<TeamMut> {
    let tx = immediate_tx(db)?;
    let Some(root_row) = lookup_row(&tx, root)? else {
        return Ok(TeamMut::Unread { posts: Vec::new(), more: false });
    };
    let last_seen: i64 = if member_session == root {
        tx.query_row("SELECT root_seen_seq FROM teams WHERE root_session_id = ?1", [root_row], |r| r.get(0))
            .optional()?
            .unwrap_or(0)
    } else {
        tx.query_row(
            "SELECT last_seen_seq FROM team_members WHERE root_session_id = ?1 AND member_key = ?2",
            params![root_row, member_session.0],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0)
    };
    let mut stmt = tx.prepare_cached(
        "SELECT seq, author, author_title, mentions_json, body, at_ms
         FROM team_posts
         WHERE root_session_id = ?1 AND seq > ?2 AND author != ?3
         ORDER BY seq ASC
         LIMIT ?4",
    )?;
    // One more than it brings, to see whether there are more.
    let most = POSTS_IN_A_MESSAGE as i64 + 1;
    let mut posts = stmt
        .query_map(params![root_row, last_seen, member_session.0, most], |row| {
            let mentions_raw: String = row.get(3)?;
            let mentions: Vec<String> = serde_json::from_str(&mentions_raw).unwrap_or_default();
            Ok(BoardPost {
                seq: row.get::<_, i64>(0)?.max(0) as u64,
                author: row.get(1)?,
                author_title: row.get(2)?,
                mentions,
                body: row.get(4)?,
                at_ms: row.get::<_, i64>(5)?.max(0) as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let fit = posts_at_once(posts.iter().take(POSTS_IN_A_MESSAGE));
    let more = fit < posts.len();
    posts.truncate(fit);
    if let Some(max_seq) = posts.last().map(|p| p.seq as i64) {
        if member_session == root {
            tx.execute(
                "UPDATE teams SET root_seen_seq = MAX(root_seen_seq, ?2) WHERE root_session_id = ?1",
                params![root_row, max_seq],
            )?;
        } else {
            tx.execute(
                "UPDATE team_members SET last_seen_seq = MAX(last_seen_seq, ?3)
                 WHERE root_session_id = ?1 AND member_key = ?2",
                params![root_row, member_session.0, max_seq],
            )?;
        }
    }
    tx.commit()?;
    Ok(TeamMut::Unread { posts, more })
}

fn give_back_in(db: &Connection, root: &SessionId, member_session: &SessionId, seq: u64) -> Result<TeamMut> {
    let before = seq.saturating_sub(1) as i64;
    if let Some(root_row) = lookup_row(db, root)? {
        if member_session == root {
            db.execute(
                "UPDATE teams SET root_seen_seq = MIN(root_seen_seq, ?2) WHERE root_session_id = ?1",
                params![root_row, before],
            )?;
        } else {
            db.execute(
                "UPDATE team_members SET last_seen_seq = MIN(last_seen_seq, ?3)
                 WHERE root_session_id = ?1 AND member_key = ?2",
                params![root_row, member_session.0, before],
            )?;
        }
    }
    Ok(TeamMut::GivenBack)
}

fn reset_auto_wakes_in(db: &mut Connection, session: &SessionId, max_wakes: u32) -> Result<TeamMut> {
    let Some(member) = membership_in(db, session)? else {
        return Ok(TeamMut::MaybeUpdated(None));
    };
    if member.root_host.is_some() {
        return Ok(TeamMut::MaybeUpdated(None));
    }
    let changed_rows = db.execute(
        "UPDATE teams SET auto_wakes = 0, updated_ms = ?2 WHERE root_session_id = ?1 AND auto_wakes != 0",
        params![member.root_row, now_ms()],
    )?;
    if changed_rows == 0 {
        return Ok(TeamMut::MaybeUpdated(None));
    }
    let snap = load_snapshot_in(db, member.root_row, NO_POSTS, max_wakes)?;
    Ok(TeamMut::MaybeUpdated(snap.map(|s| (s, None))))
}

fn refresh_for_session_in(db: &mut Connection, session: &SessionId, max_wakes: u32) -> Result<TeamMut> {
    let Some(member) = membership_in(db, session)? else {
        return Ok(TeamMut::MaybeUpdated(None));
    };
    if member.root_host.is_some() {
        return Ok(TeamMut::MaybeUpdated(None));
    }
    let tx = immediate_tx(db)?;
    let event = recompute_root_meta_in(&tx, member.root_row)?;
    let snap = load_snapshot_in(&tx, member.root_row, NO_POSTS, max_wakes)?;
    tx.commit()?;
    Ok(TeamMut::MaybeUpdated(snap.map(|s| (s, event))))
}

impl Store {
    /// Answers a question about a team.
    pub(crate) fn team_query(&self, query: TeamQuery<'_>) -> Result<TeamInfo> {
        answer(&self.db, query)
    }

    /// Makes a change to a team, all of it or none.
    pub(crate) fn team_mutate(&mut self, op: TeamOp<'_>) -> Result<TeamMut> {
        change(&mut self.db, op)
    }
}

fn answer(db: &Connection, query: TeamQuery<'_>) -> Result<TeamInfo> {
    match query {
        TeamQuery::Membership(session) => Ok(TeamInfo::Membership(membership_in(db, session)?)),
        TeamQuery::Snapshot { session, since_post, max_wakes } => {
            Ok(TeamInfo::Snapshot(snapshot_in(db, session, since_post, max_wakes)?))
        }
        TeamQuery::Active { max_wakes } => Ok(TeamInfo::Active(active_teams_in(db, max_wakes)?)),
        TeamQuery::Members(root) => Ok(TeamInfo::Members(members_in(db, root)?)),
        TeamQuery::LiveCount(session) => Ok(TeamInfo::Count(live_count_in(db, session)?)),
        TeamQuery::AllowedAgents(session) => Ok(TeamInfo::AllowedAgents(allowed_agents_in(db, session)?)),
    }
}

fn change(db: &mut Connection, op: TeamOp<'_>) -> Result<TeamMut> {
    match op {
        TeamOp::Ensure(root) => ensure_in(db, root),
        TeamOp::MarkPlanned(root) => mark_planned_in(db, root),
        TeamOp::SetAllowedAgents { root, agents } => set_allowed_agents_in(db, root, agents),
        TeamOp::RegisterLocal { root, parent, member } => register_local_in(db, root, parent, member),
        TeamOp::RegisterRemote { root, reg } => register_remote_in(db, root, reg),
        TeamOp::BindRemoteChildMeta { member, root, root_host, root_computer } => {
            bind_remote_child_meta_in(db, member, root, root_host, root_computer)
        }
        TeamOp::UpdateRemote {
            root,
            caller_host,
            member_session,
            sync_seq,
            title,
            state,
            activity,
            branch,
            agent_id,
            agent_name,
            model,
            effort,
            tasks,
            request_title,
            reset_wakes,
            max_wakes,
        } => update_remote_in(
            db,
            root,
            caller_host,
            member_session,
            sync_seq,
            title,
            state,
            activity,
            branch,
            agent_id,
            agent_name,
            model,
            effort,
            tasks,
            request_title,
            reset_wakes,
            max_wakes,
        ),
        TeamOp::MemberGoesOn { root, goes_on, max_wakes } => moved::member_goes_on_in(db, root, goes_on, max_wakes),
        TeamOp::AppendPost { root, author, author_title, body } => append_post_in(db, root, author, author_title, body),
        TeamOp::EditTask { root, by, edit } => Ok(TeamMut::TaskEdited(Box::new(tasks::edit_in(db, root, by, edit)?))),
        TeamOp::TakeUnread { root, member_session } => take_unread_in(db, root, member_session),
        TeamOp::GiveBack { root, member_session, seq } => give_back_in(db, root, member_session, seq),
        TeamOp::CountWake(root) => count_wake_in(db, root, 1),
        TeamOp::UncountWake(root) => count_wake_in(db, root, -1),
        TeamOp::ResetAutoWakes { session, max_wakes } => reset_auto_wakes_in(db, session, max_wakes),
        TeamOp::RefreshForSession { session, max_wakes } => refresh_for_session_in(db, session, max_wakes),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::store::Taken;

    pub(super) fn temp_store() -> Store {
        // Counted, for two tests can ask for one within the same millisecond.
        static MADE: AtomicU64 = AtomicU64::new(0);
        let made = MADE.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("icebow-team-store-{}-{made}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Store::open(&dir.join("icebow.db")).unwrap()
    }

    pub(super) fn open_test_session(store: &mut Store, title: &str, says: &str) -> SessionId {
        let taken = Taken { agent: "Antigravity", choice: "agy", hops: 0 };
        let Event::Session { session, .. } = store.start(title, says, &[], taken, None).unwrap() else {
            panic!("expected session event");
        };
        session.id
    }

    #[test]
    fn a_team_is_told_of_without_its_posts_which_come_whole_when_read() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Refactor auth", "Working");
        let body = "a\n".repeat(MAX_BOARD_POST_BYTES / 2);
        let count = MAX_BOARD_SNAPSHOT_POSTS as u64 + 1;
        for _ in 0..count {
            let op = TeamOp::AppendPost { root: &root, author: "w-far", author_title: "", body: &body };
            store.team_mutate(op).unwrap();
        }

        let refreshed = store.team_mutate(TeamOp::RefreshForSession { session: &root, max_wakes: 24 }).unwrap();
        let TeamMut::MaybeUpdated(Some((told, _))) = refreshed else { panic!("expected a team") };
        assert_eq!((told.posts.len(), told.newest_post), (0, count));

        let read = |since_post| {
            let op = TeamQuery::Snapshot { session: &root, since_post, max_wakes: 24 };
            let TeamInfo::Snapshot(Some(snap)) = store.team_query(op).unwrap() else { panic!("expected a team") };
            assert_eq!(snap.newest_post, count);
            assert!(snap.posts.iter().all(|post| post.body == body));
            snap.posts.iter().map(|post| post.seq).collect::<Vec<_>>()
        };
        assert_eq!(read(None), (2..=count).collect::<Vec<_>>());
        assert_eq!(read(Some(count - 2)), [count - 1, count]);
        assert_eq!(read(NO_POSTS), [0; 0]);
    }

    #[test]
    fn one_that_has_not_read_long_posts_is_given_them_in_turn_and_whole() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Refactor auth", "Working");
        let body = "a\n".repeat(MAX_BOARD_POST_BYTES / 2);
        for _ in 0..40 {
            let op = TeamOp::AppendPost { root: &root, author: "w-far", author_title: "", body: &body };
            store.team_mutate(op).unwrap();
        }
        let mut given = Vec::new();
        loop {
            let unread = TeamOp::TakeUnread { root: &root, member_session: &root };
            let TeamMut::Unread { posts, more } = store.team_mutate(unread).unwrap() else { panic!("expected Unread") };
            assert!(serde_json::to_vec(&posts).unwrap().len() <= POSTS_AT_ONCE_BYTES + posts.len() + 1);
            assert!(posts.iter().all(|post| post.body == body));
            given.extend(posts.iter().map(|post| post.seq));
            if !more {
                break;
            }
        }
        assert_eq!(given, (1..=40).collect::<Vec<_>>());

        // Short ones too: the one past what a message brings is told to be left.
        for _ in 0..=POSTS_IN_A_MESSAGE {
            let op = TeamOp::AppendPost { root: &root, author: "w-far", author_title: "", body: "Noted" };
            store.team_mutate(op).unwrap();
        }
        let mut take = || {
            let unread = TeamOp::TakeUnread { root: &root, member_session: &root };
            let TeamMut::Unread { posts, more } = store.team_mutate(unread).unwrap() else { panic!("expected Unread") };
            (posts.len(), more)
        };
        assert_eq!([take(), take(), take()], [(POSTS_IN_A_MESSAGE, true), (1, false), (0, false)]);
    }

    #[test]
    fn team_store_handles_local_remote_ordered_syncs_and_wakes() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Refactor auth", "Working");
        let child = open_test_session(&mut store, "Audit tokens", "Scanning");

        store.team_mutate(TeamOp::RegisterLocal { root: &root, parent: &root, member: &child }).unwrap();
        let peer_host = HostId("host-rockypc".into());
        let remote_sid = SessionId("w-gpu99".into());
        let reg = RemoteMemberRegistration {
            member_session: &remote_sid,
            parent_session: &root,
            remote_host: &peer_host,
            remote_computer: "ROCKYPC",
            title: "Run CUDA bench",
            agent_id: "claude-agent-acp",
            agent_name: "Claude Code",
            model: Some("Sonnet"),
            effort: Some("High"),
            branch: Some("w-gpu99"),
        };
        store.team_mutate(TeamOp::RegisterRemote { root: &root, reg: &reg }).unwrap();
        let shown = TeamQuery::Snapshot { session: &root, since_post: None, max_wakes: 24 };
        let TeamInfo::Snapshot(Some(snap)) = store.team_query(shown).unwrap() else { panic!("expected a team") };
        assert_eq!(snap.members.len(), 2);
        let remote = snap.members.iter().find(|m| m.session == remote_sid).unwrap();
        assert_eq!(remote.host, Some(peer_host.clone()));
        assert_eq!(remote.computer, "ROCKYPC");

        let TeamInfo::Members(rows) = store.team_query(TeamQuery::Members(&root)).unwrap() else {
            panic!("expected Members");
        };
        assert!(rows.iter().find(|m| m.session == child).unwrap().session_row.is_some());
        assert_eq!(
            rows.iter().find(|m| m.session == remote_sid).unwrap().session_row,
            None,
            "remote member must store NULL member_session_id"
        );

        let TeamMut::MaybeUpdated(Some((snap, _))) = store
            .team_mutate(TeamOp::UpdateRemote {
                root: &root,
                caller_host: &peer_host,
                member_session: &remote_sid,
                sync_seq: Some(20),
                title: None,
                state: TeamMemberState::NeedsYou,
                activity: "Allow nvidia-smi?",
                branch: None,
                agent_id: None,
                agent_name: None,
                model: None,
                effort: None,
                tasks: None,
                request_title: Some(Some("Allow nvidia-smi?")),
                reset_wakes: false,
                max_wakes: 24,
            })
            .unwrap()
        else {
            panic!("expected MaybeUpdated(Some)");
        };
        let remote = snap.members.iter().find(|m| m.session == remote_sid).unwrap();
        assert_eq!(remote.state, TeamMemberState::NeedsYou);
        assert_eq!(remote.request_title.as_deref(), Some("Allow nvidia-smi?"));

        // Out-of-order older sync_seq is ignored.
        assert!(matches!(
            store
                .team_mutate(TeamOp::UpdateRemote {
                    root: &root,
                    caller_host: &peer_host,
                    member_session: &remote_sid,
                    sync_seq: Some(19),
                    title: None,
                    state: TeamMemberState::Working,
                    activity: "Stale",
                    branch: None,
                    agent_id: None,
                    agent_name: None,
                    model: None,
                    effort: None,
                    tasks: None,
                    request_title: None,
                    reset_wakes: false,
                    max_wakes: 24,
                })
                .unwrap(),
            TeamMut::MaybeUpdated(None)
        ));

        // Spoofed host is rejected.
        assert!(matches!(
            store
                .team_mutate(TeamOp::UpdateRemote {
                    root: &root,
                    caller_host: &HostId("spoofed".into()),
                    member_session: &remote_sid,
                    sync_seq: Some(21),
                    title: None,
                    state: TeamMemberState::Stopped,
                    activity: "Spoof",
                    branch: None,
                    agent_id: None,
                    agent_name: None,
                    model: None,
                    effort: None,
                    tasks: None,
                    request_title: None,
                    reset_wakes: false,
                    max_wakes: 24,
                })
                .unwrap(),
            TeamMut::MaybeUpdated(None)
        ));

        let post = |store: &mut Store, author: &SessionId, body: &str| {
            let op = TeamOp::AppendPost { root: &root, author: &author.0, author_title: "", body };
            let TeamMut::Posted(post) = store.team_mutate(op).unwrap() else { panic!("expected Posted") };
            post
        };
        let count = |store: &mut Store| {
            let TeamMut::Wakes(wakes) = store.team_mutate(TeamOp::CountWake(&root)).unwrap() else {
                panic!("expected Wakes")
            };
            wakes
        };
        let take = |store: &mut Store, member: &SessionId| {
            let op = TeamOp::TakeUnread { root: &root, member_session: member };
            let TeamMut::Unread { posts, .. } = store.team_mutate(op).unwrap() else { panic!("expected Unread") };
            posts.iter().map(|post| post.seq).collect::<Vec<_>>()
        };
        assert_eq!(post(&mut store, &root, &format!("@{} @{} start", child.0, remote_sid.0)).seq, 1);
        post(&mut store, &child, "a note for nobody");
        assert_eq!(count(&mut store), 1, "posts take nothing from the wakes: only a wake does");

        // ResetAutoWakes works when messaging a child member as well as the root!
        store.team_mutate(TeamOp::ResetAutoWakes { session: &child, max_wakes: 24 }).unwrap();
        assert_eq!(count(&mut store), 1, "ResetAutoWakes must reset the counter to 0 before the next wake");

        // What a member was given is read, unless it did not reach it.
        assert_eq!(take(&mut store, &remote_sid), [1, 2]);
        assert_eq!(take(&mut store, &remote_sid), [0_u64; 0]);
        store.team_mutate(TeamOp::GiveBack { root: &root, member_session: &remote_sid, seq: 2 }).unwrap();
        assert_eq!(take(&mut store, &remote_sid), [2]);

        // What a member writes does not mark what others wrote before it.
        assert_eq!(take(&mut store, &child), [1]);
        assert_eq!(take(&mut store, &root), [2]);
        store.team_mutate(TeamOp::GiveBack { root: &root, member_session: &root, seq: 2 }).unwrap();
        assert_eq!(take(&mut store, &root), [2]);

        // A member that finished its turn rests, and takes no place in the team's limit.
        let live = |store: &Store| match store.team_query(TeamQuery::LiveCount(&root)).unwrap() {
            TeamInfo::Count(live) => live,
            _ => panic!("expected Count"),
        };
        assert_eq!(live(&store), 2);
        store.settle(&child, icebow_proto::SessionState::Done, "Done").unwrap();
        assert_eq!(live(&store), 1);

        // A finite background job still running does not consume the team's live-session limit or
        // turn state in the daemon; the tasks travel in the snapshot for display surfaces.
        let bg = Task {
            id: "bg-1".into(),
            name: "cargo test".into(),
            kind: "command".into(),
            state: icebow_proto::TaskState::Running,
            says: String::new(),
            since_ms: 0,
            ended_ms: 0,
            can_stop: true,
        };
        store.keep_tasks(&child, &[bg]).unwrap();
        assert_eq!(live(&store), 1, "finished turn with background job takes no place in the team's limit");
        let TeamInfo::Snapshot(Some(snap)) =
            store.team_query(TeamQuery::Snapshot { session: &root, since_post: None, max_wakes: 24 }).unwrap()
        else {
            panic!("expected a team")
        };
        let member = snap.members.iter().find(|m| m.session == child).unwrap();
        assert_eq!(member.state, TeamMemberState::Waiting);
        assert_eq!(member.tasks.len(), 1);
    }

    #[test]
    fn mark_planned_surfaces_auto_team_without_promoting_ordinary_single_child() {
        let mut store = temp_store();
        let auto_root = open_test_session(&mut store, "Review auth", "Starting");
        let TeamMut::Ensured(Some(Event::Session { session, .. })) =
            store.team_mutate(TeamOp::MarkPlanned(&auto_root)).unwrap()
        else {
            panic!("expected Ensured session event for planned team");
        };
        let meta = session.team.expect("planned team metadata");
        assert!(meta.is_root && meta.planned && meta.total_members == 0 && !meta.has_tasks);

        let TeamInfo::Active(active) = store.team_query(TeamQuery::Active { max_wakes: 24 }).unwrap() else {
            panic!("expected Active");
        };
        assert!(active.iter().any(|snap| snap.root == auto_root), "planned auto team must stay active");

        // An ordinary session with one child still has planned = false.
        let solo = open_test_session(&mut store, "Solo parent", "Working");
        let one_child = open_test_session(&mut store, "One child", "Working");
        store.team_mutate(TeamOp::RegisterLocal { root: &solo, parent: &solo, member: &one_child }).unwrap();
        let solo_summary = store.summary(&solo).unwrap().unwrap();
        let solo_meta = solo_summary.team.unwrap();
        assert!(!solo_meta.planned && solo_meta.total_members == 1 && !solo_meta.has_tasks);
    }

    #[test]
    fn allowed_agents_persist_for_team_root_and_members_and_never_leak_to_other_sessions() {
        let mut store = temp_store();
        let root = open_test_session(&mut store, "Team lead", "Working");
        let child = open_test_session(&mut store, "Worker", "Working");
        let solo = open_test_session(&mut store, "Solo", "Working");
        store.team_mutate(TeamOp::RegisterLocal { root: &root, parent: &root, member: &child }).unwrap();
        let agents = vec!["grok".into(), "codex-acp".into(), "grok".into(), "  ".into()];
        store.team_mutate(TeamOp::SetAllowedAgents { root: &root, agents: &agents }).unwrap();

        let allowed = |session: &SessionId| match store.team_query(TeamQuery::AllowedAgents(session)).unwrap() {
            TeamInfo::AllowedAgents(list) => list,
            _ => panic!("expected AllowedAgents"),
        };
        assert_eq!(allowed(&root), ["codex-acp", "grok"]);
        assert_eq!(allowed(&child), ["codex-acp", "grok"]);
        assert!(allowed(&solo).is_empty(), "team allowlist must never leak to non-team sessions");
    }
}
