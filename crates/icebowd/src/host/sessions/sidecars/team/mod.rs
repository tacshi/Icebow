//! General session Team & shared Board engine.
//!
//! Any session that starts other sessions via `start_session` (locally or across paired computers)
//! automatically forms a Team rooted at the initiating session. Every member can read and post on
//! the team's shared `board` (with `@mention` wake-ups across machines), the host logs how each
//! child turn ended there (unless `report: false`) and tells the parent if it does not know yet
//! (`returns`), and all team
//! updates run asynchronously off `Shared::listen()` so `tell()` never re-locks `Store`.

mod board;
mod tasks;

pub(in crate::host::sessions) use board::Wakes;

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Asker, Call, DeviceId, Event, HostId, Item, SessionId, SessionState, SessionSummary, THIS_COMPUTER, Task,
    TeamMemberState, TeamSnapshot, TeamStart, TeamStartMember, TeamTaskEdit, TurnReport,
    session_error::parse_stopped_error,
};
use serde_json::{Value, json};

use self::board::{Sleeper, TRIES_AGAIN};
use super::super::Sessions;
use crate::{
    host::shared::{Change, Settings},
    store::{RemoteMemberRegistration, TeamInfo, TeamMemberRow, TeamMembership, TeamMut, TeamOp, TeamQuery},
};

const PEER_TEAM_TIMEOUT: Duration = Duration::from_secs(30);
const PEER_SYNC_TIMEOUT: Duration = Duration::from_secs(15);
/// How much of a turn's answer its report keeps, in characters.
const REPORT_CHARS: usize = 900;

/// A member's turn that ended, as its own computer reports it.
#[derive(Clone)]
struct EndedTurn {
    report: TurnReport,
    /// Its answer, or why it failed.
    text: String,
    /// The member told its parent the result itself.
    told: bool,
}

/// Who asks for a change on a team's board, as the connection it came over shows.
#[derive(Clone, Copy)]
enum Caller<'a> {
    /// The person, in the app.
    Person,
    /// The agent of a session on this computer.
    Agent,
    /// The agent of `member`, which runs on the paired computer `peer`.
    Far { member: &'a SessionId, peer: &'a HostId },
}

impl<'a> Caller<'a> {
    /// Who a call says it is from, if where it came from may say so: only the person's own app
    /// speaks for the person, and another computer only for a session it names. `local` is whether
    /// it came from this computer.
    fn of(
        from_user: bool,
        author_session: Option<&'a SessionId>,
        peer: Option<&'a HostId>,
        is_user_client: bool,
        local: bool,
    ) -> Result<Self> {
        match (from_user, author_session, peer) {
            (true, None, _) if is_user_client => Ok(Self::Person),
            (true, ..) => bail!("Only an authenticated Icebow UI client can use the board as `user`."),
            (false, Some(member), Some(peer)) => Ok(Self::Far { member, peer }),
            (false, Some(_), None) => {
                bail!("`author_session` is reserved for authenticated paired computers hosting a team member.")
            }
            (false, None, None) if local => Ok(Self::Agent),
            (false, None, _) => bail!("Another computer has to say which of its sessions uses the board."),
        }
    }

    /// Refuses all but an agent here on the board of a team that is rooted on another computer: the
    /// others ask that computer themselves.
    fn needs_own_agent(self) -> Result<()> {
        match self {
            Self::Agent => Ok(()),
            _ => bail!("What is for the board of a remote team must be sent directly on the root session."),
        }
    }
}

/// Who a change on a team's board is by.
struct Speaker {
    /// `"user"`, or the member's session ID.
    id: String,
    title: String,
    parent: Option<SessionId>,
}

impl Speaker {
    fn is_person(&self) -> bool {
        self.id == "user"
    }
}

impl Sessions {
    fn truncate_summary(text: &str, max_chars: usize) -> String {
        let trimmed = text.trim();
        let kept: String = trimmed.chars().take(max_chars).collect();
        if kept.len() < trimmed.len() { format!("{}…", kept.trim_end()) } else { kept }
    }

    fn query_team_membership(&self, session: &SessionId) -> Result<Option<TeamMembership>> {
        match self.store().team_query(TeamQuery::Membership(session))? {
            TeamInfo::Membership(m) => Ok(m),
            _ => Ok(None),
        }
    }

    fn query_team_members(&self, root: &SessionId) -> Result<Vec<TeamMemberRow>> {
        match self.store().team_query(TeamQuery::Members(root))? {
            TeamInfo::Members(m) => Ok(m),
            _ => Ok(Vec::new()),
        }
    }

    fn query_team_snapshot(&self, session: &SessionId, since_post: Option<u64>) -> Result<Option<TeamSnapshot>> {
        let max_wakes = self.setup.team_max_wakes();
        match self.store().team_query(TeamQuery::Snapshot { session, since_post, max_wakes })? {
            TeamInfo::Snapshot(s) => Ok(s),
            _ => Ok(None),
        }
    }

    /// Checks the host's configured maximum live sessions per team before `start_session` spawns
    /// a new child session (local fast path).
    pub(in crate::host) fn check_team_live_limit(&self, session: &SessionId) -> Result<()> {
        let max_live = self.setup.team_max_live() as usize;
        let count = match self.store().team_query(TeamQuery::LiveCount(session))? {
            TeamInfo::Count(n) => n,
            _ => 0,
        };
        if count >= max_live {
            bail!(
                "Team live session limit reached ({count}/{max_live}). Wait for a running session to finish or raise \
                 the team live session limit in Settings."
            );
        }
        Ok(())
    }

    pub(in crate::host::sessions) fn enforce_remote_team_live_limit(val: &Value, fallback_max: u32) -> Result<()> {
        let max_live = val["max_live"].as_u64().unwrap_or(fallback_max as u64) as usize;
        let count = if let Some(n) = val["live_count"].as_u64() {
            n as usize
        } else if let Some(members) = val["team"]["members"].as_array() {
            members.iter().filter(|m| matches!(m["state"].as_str(), Some("starting" | "working" | "needs_you"))).count()
        } else {
            0
        };
        if count >= max_live {
            bail!(
                "Team live session limit reached ({count}/{max_live}). Wait for a running session to finish or raise \
                 the team live session limit in Settings."
            );
        }
        Ok(())
    }

    /// Enforces the team live-session limit both locally and across computers (querying the team's
    /// root computer when `session` is a remote member).
    pub(in crate::host) async fn check_team_live_limit_async(&self, session: &SessionId) -> Result<()> {
        self.check_team_live_limit(session)?;
        let Some(member) = self.query_team_membership(session)? else {
            return Ok(());
        };
        let Some(root_host) = member.root_host else {
            return Ok(());
        };
        let val = self
            .ask_team_host(&root_host, Call::TeamRead { session: member.root, since_post: Some(u64::MAX) })
            .await
            .context("Could not reach the team's root computer to verify the team live-session limit.")?;
        Self::enforce_remote_team_live_limit(&val, self.setup.team_max_live())
    }

    /// Asks the computer a team is rooted on.
    async fn ask_team_host(&self, root_host: &HostId, call: Call) -> Result<Value> {
        let home = self.shared.home().to_path_buf();
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        crate::vouch::ask_timeout(&home, root_host, own_name, call, PEER_TEAM_TIMEOUT).await
    }

    fn show_team(&self, root: &SessionId) -> Result<()> {
        if let Some(snap) = self.query_team_snapshot(root, None)? {
            self.shared.tell(Change::Team(Box::new(snap)));
        }
        Ok(())
    }

    /// Resets the team's automatic board wake counter when the user directly messages any team
    /// session (root, local child, or remote child).
    pub(in crate::host::sessions) fn reset_team_wakes_on_user_message(&self, session: &SessionId) {
        let max_wakes = self.setup.team_max_wakes();
        if let Ok(TeamMut::MaybeUpdated(Some((snap, _)))) =
            self.store().team_mutate(TeamOp::ResetAutoWakes { session, max_wakes })
        {
            self.shared.tell(Change::Team(Box::new(snap)));
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        if let Some(sync) = self.remote_sync(session, None, true) {
            handle.spawn(sync);
        }
    }

    /// Tells the computer the team of `session` is rooted on how that member stands, and of the turn
    /// that `ended`. It says whether that computer took it; there is nothing to do for a member of a
    /// team rooted here.
    fn remote_sync(
        &self,
        session: &SessionId,
        ended: Option<EndedTurn>,
        reset_wakes: bool,
    ) -> Option<impl Future<Output = bool> + Send + 'static> {
        let member = self.query_team_membership(session).ok().flatten()?;
        let root_host = member.root_host?;
        // Numbered before it is read, so that a later number never tells of an earlier state.
        let sync_seq = self.team_remote_sync_seq.fetch_add(1, Ordering::Relaxed);
        let summary = self.store().summary(session).ok().flatten()?;
        let state = TeamMemberState::from_session(summary.state, summary.settled, summary.turns, &summary.says);
        let (completed, completed_summary, told) = match ended {
            Some(EndedTurn { report, text, told }) => (Some(report), Some(text), told),
            None => (None, None, false),
        };
        let call = Call::TeamRemoteSync {
            root: member.root,
            member_session: summary.id,
            parent_session: member.parent,
            sync_seq,
            title: summary.title,
            state,
            activity: summary.says,
            branch: summary.worktree_branch,
            agent_id: None,
            agent_name: (!summary.agent.is_empty()).then_some(summary.agent),
            model: None,
            effort: None,
            tasks: summary.tasks,
            request_title: summary.request.map(|r| r.title),
            completed,
            completed_summary,
            told,
            report: member.report,
            reset_wakes,
        };
        let home = self.shared.home().to_path_buf();
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        Some(async move {
            let answer = crate::vouch::ask_timeout(&home, &root_host, own_name, call, PEER_SYNC_TIMEOUT).await;
            answer.is_ok_and(|answer| answer["ok"] == true)
        })
    }

    /// Computes `(team_root, team_host, team_computer)` metadata to attach to `Asker` when
    /// `session` spawns a child session locally (`target_here == true`) or on a paired computer.
    pub(in crate::host) fn asker_team_context(
        &self,
        session: &SessionId,
        target_here: bool,
    ) -> (Option<SessionId>, Option<HostId>, Option<String>) {
        let existing = self.query_team_membership(session).ok().flatten();
        match existing {
            Some(member) if member.root_host.is_some() => (Some(member.root), member.root_host, member.root_computer),
            Some(member) => {
                if target_here {
                    (Some(member.root), None, None)
                } else {
                    let own_host = icebow_link::own_host(self.shared.home());
                    let own_name = Settings::host_name(&self.shared);
                    (Some(member.root), own_host, own_name)
                }
            }
            None => {
                if target_here {
                    (Some(session.clone()), None, None)
                } else {
                    let own_host = icebow_link::own_host(self.shared.home());
                    let own_name = Settings::host_name(&self.shared);
                    (Some(session.clone()), own_host, own_name)
                }
            }
        }
    }

    /// Binds a newly started remote child session's `team_meta` on its own host when created via
    /// cross-computer `start_session` (or registers it locally if a remote member started it back
    /// on the team's root computer).
    pub(in crate::host::sessions) fn bind_remote_child_team_if_needed(&self, session: &SessionId, asker: &Asker) {
        let Some(ref root_host) = asker.team_host else {
            return;
        };
        let root = asker.effective_team_root();
        if icebow_link::own_host(self.shared.home()).as_ref() == Some(root_host) {
            if let Ok(TeamMut::RegisteredLocal(events)) =
                self.store().team_mutate(TeamOp::RegisterLocal { root, parent: &asker.session, member: session })
            {
                for ev in events {
                    self.tell(Change::Shell(ev));
                }
            }
            if let Ok(Some(snap)) = self.query_team_snapshot(root, None) {
                self.tell(Change::Team(Box::new(snap)));
            }
            return;
        }
        let root_computer = asker.team_computer.as_deref().unwrap_or(&asker.on);
        if let Ok(TeamMut::BoundMeta(ev)) =
            self.store().team_mutate(TeamOp::BindRemoteChildMeta { member: session, root, root_host, root_computer })
        {
            self.tell(Change::Shell(ev));
        }
    }

    /// Registers a newly started `start_session` child (local or on a paired computer) into its
    /// parent's team, creating the team lazily on first child and pushing a live `Frame::Team`.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) fn register_team_child(
        self: &Arc<Self>,
        parent: &SessionId,
        target_host: &HostId,
        child: &SessionId,
        computer: &str,
        title: &str,
        agent_id: &str,
        agent_name: &str,
        model: Option<&str>,
        effort: Option<&str>,
        branch: Option<&str>,
        task: Option<u32>,
    ) {
        let existing = self.query_team_membership(parent).ok().flatten();
        if let Some(member) = existing.as_ref()
            && let Some(ref root_host) = member.root_host
        {
            let home = self.shared.home().to_path_buf();
            let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
            let call = Call::TeamRegisterRemote {
                root: member.root.clone(),
                member_session: child.clone(),
                parent_session: parent.clone(),
                member_host: (target_host.0 != THIS_COMPUTER).then(|| target_host.clone()),
                title: title.to_owned(),
                computer: if target_host.0 == THIS_COMPUTER { own_name.clone() } else { computer.to_owned() },
                agent_id: agent_id.to_owned(),
                agent_name: agent_name.to_owned(),
                model: model.map(str::to_owned),
                effort: effort.map(str::to_owned),
                branch: branch.map(str::to_owned),
                task,
            };
            let root_host = root_host.clone();
            let child = child.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let asked = crate::vouch::ask_timeout(&home, &root_host, own_name, call, PEER_TEAM_TIMEOUT);
                    if let Err(why) = asked.await {
                        crate::host_log!("{} was not registered with its team's computer: {why:#}", child.0);
                    }
                });
            }
            return;
        }

        let root = existing.map(|m| m.root).unwrap_or_else(|| parent.clone());
        if target_host.0 == THIS_COMPUTER {
            if let Ok(TeamMut::RegisteredLocal(events)) =
                self.store().team_mutate(TeamOp::RegisterLocal { root: &root, parent, member: child })
            {
                for ev in events {
                    self.shared.tell(Change::Shell(ev));
                }
            }
        } else {
            let reg = RemoteMemberRegistration {
                member_session: child,
                parent_session: parent,
                remote_host: target_host,
                remote_computer: computer,
                title,
                agent_id,
                agent_name,
                model,
                effort,
                branch,
            };
            if let Ok(TeamMut::RegisteredRemote(Some(ev))) =
                self.store().team_mutate(TeamOp::RegisterRemote { root: &root, reg: &reg })
            {
                self.shared.tell(Change::Shell(ev));
            }
        }
        if let Some(task) = task {
            self.hand_task(&root, parent, child, task);
        }
        let _ = self.show_team(&root);
    }

    /// Dispatches all Team & Board RPCs for `Host::answer_team_on` / `Host::answer_on`.
    pub(in crate::host) async fn answer_team_call(
        self: &Arc<Self>,
        call: Call,
        home: &Path,
        from: Option<&DeviceId>,
        agent_peer: bool,
        ui_client: bool,
    ) -> Result<Value> {
        let caller_peer = from.and_then(|d| crate::vouch::computer_screened_by(home, d));
        let is_user_client = !agent_peer && (ui_client || caller_peer.is_none());
        let peer = caller_peer.as_ref();
        let caller_of = |from_user, author| Caller::of(from_user, author, peer, is_user_client, from.is_none());
        match call {
            Call::TeamRead { session, since_post } => self.team_read_async(&session, since_post).await,
            Call::BoardPost { session, body, from_user, author_session } => {
                let caller = caller_of(from_user, author_session.as_ref())?;
                self.board_post_async(&session, &body, caller).await
            }
            Call::BoardTask { session, edit, from_user, author_session } => {
                let caller = caller_of(from_user, author_session.as_ref())?;
                self.board_task(&session, edit, caller).await
            }
            Call::TeamDeliverRemote { session, prompt, from, report } => {
                let peer = caller_peer.ok_or_else(|| {
                    anyhow::anyhow!("Remote team delivery requires an authenticated paired computer.")
                })?;
                self.team_deliver_remote(&peer, &session, &prompt, from, report.as_ref()).await
            }
            Call::TeamRemoteSync {
                root,
                member_session,
                parent_session,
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
                completed,
                completed_summary,
                told,
                report,
                reset_wakes,
            } => {
                let peer = caller_peer
                    .ok_or_else(|| anyhow::anyhow!("Remote team sync requires an authenticated paired computer."))?;
                let taken = self.team_remote_sync(
                    &peer,
                    &root,
                    &member_session,
                    sync_seq,
                    &title,
                    state,
                    &activity,
                    branch.as_deref(),
                    agent_id.as_deref(),
                    agent_name.as_deref(),
                    model.as_deref(),
                    effort.as_deref(),
                    &tasks,
                    request_title.as_deref(),
                    reset_wakes,
                )?;
                if !taken {
                    return Ok(json!({ "ok": false, "ignored": true }));
                }
                if report && let Some(text) = completed_summary {
                    // An older Icebow does not say which turn it was.
                    let unnamed = TurnReport { session: member_session.clone(), turn: 0, failed: false };
                    let report = completed.filter(|of| of.session == member_session).unwrap_or(unnamed);
                    // It is reported again if our answer to the first time got lost.
                    if report.turn > 0 && !self.returns.claim(&member_session, report.turn) {
                        return Ok(json!({ "ok": true }));
                    }
                    self.report_turn(root, parent_session, EndedTurn { report, text, told });
                }
                Ok(json!({ "ok": true }))
            }
            Call::TeamRegisterRemote {
                root,
                member_session,
                parent_session,
                member_host,
                title,
                computer,
                agent_id,
                agent_name,
                model,
                effort,
                branch,
                task,
            } => {
                let peer = caller_peer.ok_or_else(|| {
                    anyhow::anyhow!("Remote team registration requires an authenticated paired computer.")
                })?;
                let members = self.query_team_members(&root)?;
                let parent_valid =
                    members.iter().any(|m| m.session == parent_session && m.remote_host.as_ref() == Some(&peer));
                if !parent_valid {
                    bail!(
                        "Paired computer is not authorized to register children under `{}` in team `{}`.",
                        parent_session.0,
                        root.0
                    );
                }
                let own_host = icebow_link::own_host(home);
                let target_peer = member_host.unwrap_or_else(|| peer.clone());
                if own_host.as_ref() == Some(&target_peer) || target_peer.0 == THIS_COMPUTER {
                    if let TeamMut::RegisteredLocal(events) = self.store().team_mutate(TeamOp::RegisterLocal {
                        root: &root,
                        parent: &parent_session,
                        member: &member_session,
                    })? {
                        for ev in events {
                            self.shared.tell(Change::Shell(ev));
                        }
                    }
                    return self.took_grandchild(&root, &parent_session, &member_session, task);
                }
                if target_peer != peer && !icebow_link::paired(&icebow_link::other(home, &target_peer)) {
                    bail!("Target computer `{}` is not paired with the team's root computer.", target_peer.0);
                }
                let reg = RemoteMemberRegistration {
                    member_session: &member_session,
                    parent_session: &parent_session,
                    remote_host: &target_peer,
                    remote_computer: &computer,
                    title: &title,
                    agent_id: &agent_id,
                    agent_name: &agent_name,
                    model: model.as_deref(),
                    effort: effort.as_deref(),
                    branch: branch.as_deref(),
                };
                let TeamMut::RegisteredRemote(event) =
                    self.store().team_mutate(TeamOp::RegisterRemote { root: &root, reg: &reg })?
                else {
                    bail!("unexpected remote team registration outcome");
                };
                if let Some(ev) = event {
                    self.shared.tell(Change::Shell(ev));
                }
                self.took_grandchild(&root, &parent_session, &member_session, task)
            }
            _ => bail!("not a team call"),
        }
    }

    /// Ends taking in `child`, which `parent` started on or from another computer.
    fn took_grandchild(
        &self,
        root: &SessionId,
        parent: &SessionId,
        child: &SessionId,
        task: Option<u32>,
    ) -> Result<Value> {
        if let Some(task) = task {
            self.hand_task(root, parent, child, task);
        }
        let snap = self
            .query_team_snapshot(root, None)?
            .ok_or_else(|| anyhow::anyhow!("team missing after a member of it was registered"))?;
        self.shared.tell(Change::Team(Box::new(snap.clone())));
        Ok(json!({ "team": snap }))
    }

    /// Reads the team roster and shared board posts for `session` (proxying to `root_host` if called
    /// from a remote team member). Solo sessions receive a clean empty team snapshot.
    pub(in crate::host) async fn team_read_async(
        self: &Arc<Self>,
        session: &SessionId,
        since_post: Option<u64>,
    ) -> Result<Value> {
        if let Some(member) = self.query_team_membership(session)? {
            if let Some(ref root_host) = member.root_host {
                return self
                    .ask_team_host(root_host, Call::TeamRead { session: member.root, since_post })
                    .await
                    .context("Could not reach the team's root computer to read the board.");
            }
            if let Some(snap) = self.query_team_snapshot(&member.root, since_post)? {
                let live_count = match self.store().team_query(TeamQuery::LiveCount(&member.root))? {
                    TeamInfo::Count(n) => n,
                    _ => 0,
                };
                let max_live = self.setup.team_max_live();
                return Ok(json!({ "team": snap, "live_count": live_count, "max_live": max_live }));
            }
        }
        let Some(summary) = self.store().summary(session)? else {
            bail!("That session is no longer on this host.");
        };
        let snap = TeamSnapshot {
            root: summary.id,
            title: summary.title,
            members: Vec::new(),
            posts: Vec::new(),
            tasks: Vec::new(),
            wakes_paused: false,
            updated_ms: summary.updated_ms,
        };
        Ok(json!({ "team": snap, "live_count": 0, "max_live": self.setup.team_max_live() }))
    }

    /// Posts a message to the team board (proxying to `root_host` if called from a remote member)
    /// and reactively wakes any `@mentioned` team members, enforcing host wake limits and peer auth.
    async fn board_post_async(self: &Arc<Self>, session: &SessionId, body: &str, caller: Caller<'_>) -> Result<Value> {
        let body = body.trim();
        if body.is_empty() {
            bail!("Board message cannot be empty.");
        }

        let membership = self.query_team_membership(session)?;
        if let Some(ref member) = membership
            && let Some(ref root_host) = member.root_host
        {
            caller.needs_own_agent()?;
            let call = Call::BoardPost {
                session: member.root.clone(),
                body: body.to_owned(),
                from_user: false,
                author_session: Some(session.clone()),
            };
            let answer = self
                .ask_team_host(root_host, call)
                .await
                .context("Could not reach the team's root computer to post on the board.")?;
            let parent = member.parent.as_ref().unwrap_or(&member.root);
            if answer["woken"].as_array().is_some_and(|woken| woken.iter().any(|id| *id == parent.0)) {
                self.returns.told(session, parent);
            }
            return Ok(answer);
        }

        let root = self.team_rooted_here(session, membership.as_ref())?;
        let members = self.query_team_members(&root)?;
        let Speaker { id: author, title: author_title, parent: author_parent } =
            self.speaker(&root, session, &members, caller)?;

        let post = self.post_to_board(&root, &author, &author_title, body)?;

        let wants_all = post.mentions.iter().any(|m| m == "all");
        let wants_root = post.mentions.iter().any(|m| m == "root" || m == &root.0.to_ascii_lowercase());
        let parent = author_parent.unwrap_or_else(|| root.clone());
        let wants_parent = |id: &SessionId| parent == *id && post.mentions.iter().any(|m| m == "parent");

        let mut sleepers = Vec::new();
        if (wants_all || wants_root || wants_parent(&root)) && author != root.0 {
            sleepers.push(Sleeper { root: root.clone(), session: root.clone(), host: None });
        }
        for m in members {
            let named =
                wants_parent(&m.session) || post.mentions.iter().any(|tag| tag == &m.session.0.to_ascii_lowercase());
            if m.session.0 != author && (wants_all || named) {
                sleepers.push(Sleeper { root: root.clone(), session: m.session, host: m.remote_host });
            }
        }
        let woken = self.wake_members(&root, sleepers, author == "user").await?;
        if author == session.0 && *session != root && woken.as_ref().is_some_and(|woken| woken.contains(&parent.0)) {
            self.returns.told(session, &parent);
        }

        self.show_team(&root)?;
        Ok(json!({ "post": post, "woken": woken.as_deref().unwrap_or_default(), "wake_capped": woken.is_none() }))
    }

    /// The session leading the team of `session`, which is rooted on this computer. A session that
    /// was in none leads its own from now on.
    fn team_rooted_here(&self, session: &SessionId, membership: Option<&TeamMembership>) -> Result<SessionId> {
        if let Some(member) = membership {
            return Ok(member.root.clone());
        }
        if self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.");
        }
        if let TeamMut::Ensured(Some(ev)) = self.store().team_mutate(TeamOp::Ensure(session))? {
            self.shared.tell(Change::Shell(ev));
        }
        Ok(session.clone())
    }

    /// Who `caller`, which asks on `session`, is on the board of `root`.
    fn speaker(
        &self,
        root: &SessionId,
        session: &SessionId,
        members: &[TeamMemberRow],
        caller: Caller<'_>,
    ) -> Result<Speaker> {
        let member = |found: &TeamMemberRow| Speaker {
            id: found.session.0.clone(),
            title: found.title.clone(),
            parent: found.parent.clone(),
        };
        match caller {
            Caller::Person => Ok(Speaker { id: "user".to_owned(), title: "You".to_owned(), parent: None }),
            Caller::Far { member: far, peer } => members
                .iter()
                .find(|m| m.session == *far && m.remote_host.as_ref() == Some(peer))
                .map(member)
                .with_context(|| format!("Paired computer is not authorized to use the board as `{}`.", far.0)),
            Caller::Agent => match members.iter().find(|m| m.session == *session && session != root) {
                Some(found) => Ok(member(found)),
                None => {
                    let title = self.store().summary(session)?.map(|summary| summary.title).unwrap_or_default();
                    Ok(Speaker { id: session.0.clone(), title, parent: None })
                }
            },
        }
    }

    /// Logs a member's turn that ended on the board of `root`, and tells its parent if it does not
    /// know of it yet.
    fn report_turn(self: &Arc<Self>, root: SessionId, parent: Option<SessionId>, ended: EndedTurn) {
        let this = self.clone();
        tokio::spawn(async move {
            let of = ended.report.session.clone();
            if let Err(why) = this.log_and_tell(&root, parent, ended).await {
                crate::host_log!("the report of a turn of {} failed: {why:#}", of.0);
            }
        });
    }

    async fn log_and_tell(
        self: &Arc<Self>,
        root: &SessionId,
        parent: Option<SessionId>,
        ended: EndedTurn,
    ) -> Result<()> {
        let EndedTurn { report, text, told } = ended;
        let members = self.query_team_members(root)?;
        let Some(member) = members.iter().find(|m| m.session == report.session) else { return Ok(()) };
        let how = if report.failed { "Failed" } else { "Finished" };
        let body = format!("{how}:\n{}", Self::truncate_summary(&text, REPORT_CHARS));
        let parent = parent.and_then(|parent| members.iter().find(|m| m.session == parent));
        let parent = Sleeper {
            root: root.clone(),
            session: parent.map_or(root, |m| &m.session).clone(),
            host: parent.and_then(|m| m.remote_host.clone()),
        };
        self.post_report(parent, &member.title, &body, report, told).await?;
        self.show_team(root)
    }

    /// Peer RPC handler: wakes/steers a remote team member session on this computer after verifying
    /// `caller_peer` is that session's owning `root_host`.
    async fn team_deliver_remote(
        self: &Arc<Self>,
        caller_peer: &HostId,
        session: &SessionId,
        prompt: &str,
        from: Option<String>,
        report: Option<&TurnReport>,
    ) -> Result<Value> {
        let Some(member) = self.query_team_membership(session)? else {
            bail!("Session `{}` is not part of a team.", session.0);
        };
        if member.is_root || member.root_host.as_ref() != Some(caller_peer) {
            bail!("Paired computer is not authorized to deliver board updates to session `{}`.", session.0);
        }
        let update = prompt.trim();
        if update.is_empty() {
            bail!("Board delivery prompt cannot be empty.");
        }
        let woken = self.wake_for_peer(session, update, from, report).await?;
        Ok(json!({ "ok": true, "told": !woken }))
    }

    /// Peer RPC handler on the team's root computer: receives ordered live member updates
    /// from `caller_peer`.
    #[allow(clippy::too_many_arguments)]
    fn team_remote_sync(
        self: &Arc<Self>,
        caller_peer: &HostId,
        root: &SessionId,
        member_session: &SessionId,
        sync_seq: u64,
        title: &str,
        state: TeamMemberState,
        activity: &str,
        branch: Option<&str>,
        agent_id: Option<&str>,
        agent_name: Option<&str>,
        model: Option<&str>,
        effort: Option<&str>,
        tasks: &[Task],
        request_title: Option<&str>,
        reset_wakes: bool,
    ) -> Result<bool> {
        let max_wakes = self.setup.team_max_wakes();
        let TeamMut::MaybeUpdated(Some((snap, ev))) = self.store().team_mutate(TeamOp::UpdateRemote {
            root,
            caller_host: caller_peer,
            member_session,
            sync_seq: (sync_seq > 0).then_some(sync_seq),
            title: (!title.trim().is_empty()).then_some(title),
            state,
            activity,
            branch,
            agent_id,
            agent_name,
            model,
            effort,
            tasks: Some(tasks),
            request_title: Some(request_title),
            reset_wakes,
            max_wakes,
        })?
        else {
            return Ok(false);
        };

        if let Some(ev) = ev {
            self.shared.tell(Change::Shell(ev));
        }
        self.shared.tell(Change::Team(Box::new(snap)));

        Ok(true)
    }

    /// How the turn that `summary` shows ended, the first time it is seen to have. A turn the
    /// person stopped, or that Icebow still retries, is none.
    fn ended_turn(&self, member: &TeamMembership, summary: &SessionSummary) -> Option<EndedTurn> {
        let failed = match summary.state {
            SessionState::Done => false,
            SessionState::Stopped if !summary.recovering() && !summary.settled => {
                parse_stopped_error(&summary.says).map(|_| true)?
            }
            _ => return None,
        };
        if !self.returns.claim(&summary.id, summary.turns) || !member.report {
            return None;
        }
        let text = if failed { summary.says.clone() } else { self.latest_answer_for_turn(&summary.id, summary.turns)? };
        let parent = member.parent.as_ref().unwrap_or(&member.root);
        let timeline = self.store().conversation(&summary.id).unwrap_or_default();
        Some(EndedTurn {
            report: TurnReport { session: summary.id.clone(), turn: summary.turns, failed },
            text,
            told: !failed && self.returns.told_last(&summary.id, parent, &timeline),
        })
    }

    /// Takes the turns that ended before this host started as reported: only those it sees end are
    /// news. The `interrupted` ones end once Icebow is done retrying them.
    fn pass_over_ended_turns(&self, interrupted: &[SessionId]) {
        let Ok(Event::Snapshot { sessions, .. }) = self.store().snapshot() else { return };
        for summary in sessions {
            let over = matches!(summary.state, SessionState::Done | SessionState::Stopped);
            if over && !interrupted.contains(&summary.id) {
                self.returns.claim(&summary.id, summary.turns);
            }
        }
    }

    fn latest_answer_for_turn(&self, member_id: &SessionId, completed_turn: u64) -> Option<String> {
        self.store().conversation(member_id).ok().and_then(|items| {
            items.into_iter().rev().find_map(|t| match t.item {
                Item::Message { text, turn } if turn == completed_turn && !text.trim().is_empty() => Some(text),
                _ => None,
            })
        })
    }

    fn route_team_member_change(
        self: &Arc<Self>,
        summary: SessionSummary,
        weak: &std::sync::Weak<Self>,
        remote_queues: &mut HashMap<SessionId, tokio::sync::mpsc::UnboundedSender<SessionSummary>>,
    ) {
        let own_host = icebow_link::own_host(self.shared.home());
        let remote_root_host = summary
            .team
            .as_ref()
            .and_then(|t| t.root_host.as_ref())
            .or_else(|| {
                let has_local_team_meta = summary.team.as_ref().is_some_and(|t| t.root_host.is_none());
                (!has_local_team_meta).then(|| summary.from.as_ref().and_then(|a| a.team_host.as_ref())).flatten()
            })
            .filter(|&h| own_host.as_ref() != Some(h));
        if remote_root_host.is_some() {
            let mid = summary.id.clone();
            let tx = remote_queues.entry(mid).or_insert_with(|| {
                let (m_tx, mut m_rx) = tokio::sync::mpsc::unbounded_channel();
                let m_weak = weak.clone();
                tokio::spawn(async move {
                    while let Some(item) = m_rx.recv().await {
                        let Some(host) = m_weak.upgrade() else { break };
                        host.sync_remote_member_update(item).await;
                    }
                });
                m_tx
            });
            let _ = tx.send(summary);
        } else {
            self.refresh_local_team_member(&summary);
        }
    }

    pub(in crate::host::sessions) fn reconcile_team_after_lag(
        self: &Arc<Self>,
        weak: &std::sync::Weak<Self>,
        remote_queues: &mut HashMap<SessionId, tokio::sync::mpsc::UnboundedSender<SessionSummary>>,
    ) {
        let candidates: Vec<SessionSummary> = match self.store().snapshot() {
            Ok(Event::Snapshot { sessions, .. }) => sessions
                .into_iter()
                .filter(|s| {
                    s.team.as_ref().is_some_and(|t| !t.is_root)
                        || s.from.as_ref().is_some_and(|a| a.team_host.is_some())
                })
                .collect(),
            _ => Vec::new(),
        };
        for summary in candidates {
            self.route_team_member_change(summary, weak, remote_queues);
        }
        if let Ok(active) = self.active_teams() {
            for snap in active {
                self.shared.tell(Change::Team(Box::new(snap)));
            }
        }
    }

    /// Spawns the background Team state listener subscribed to `Shared::listen()` so `tell()` never
    /// re-locks `Store` (preventing re-entrant mutex deadlocks), automatic host turn reports fire
    /// reliably on `Asking::end`, and remote syncs are dispatched strictly in order per member.
    ///
    /// The turns of the `interrupted` sessions are still to end.
    pub(in crate::host::sessions) fn start_team_listener(self: &Arc<Self>, interrupted: &[SessionId]) {
        self.pass_over_ended_turns(interrupted);
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let weak = Arc::downgrade(self);
        let mut rx = self.shared.listen();
        handle.spawn(async move {
            let mut remote_queues: HashMap<SessionId, tokio::sync::mpsc::UnboundedSender<SessionSummary>> =
                HashMap::new();
            loop {
                match rx.recv().await {
                    Ok(Change::Shell(Event::Session { session, .. })) => {
                        let Some(this) = weak.upgrade() else { break };
                        this.wake_if_owed(&session);
                        if session.team.as_ref().is_some_and(|t| !t.is_root)
                            || session.from.as_ref().is_some_and(|a| a.team_host.is_some())
                        {
                            this.route_team_member_change(*session, &weak, &mut remote_queues);
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let Some(this) = weak.upgrade() else { break };
                        this.reconcile_team_after_lag(&weak, &mut remote_queues);
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });
    }

    async fn sync_remote_member_update(self: &Arc<Self>, summary: SessionSummary) {
        let Ok(Some(member)) = self.query_team_membership(&summary.id) else {
            return;
        };
        let ended = self.ended_turn(&member, &summary);
        let Some(sync) = self.remote_sync(&summary.id, ended.clone(), false) else { return };
        if !sync.await
            && let Some(ended) = ended
        {
            self.report_again(ended);
        }
    }

    /// Reports a turn to the computer its team is rooted on again, which did not take it. Should it
    /// have, and only its answer got lost, it knows of the turn and takes it once.
    fn report_again(self: &Arc<Self>, ended: EndedTurn) {
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let of = ended.report.session.clone();
            for wait in TRIES_AGAIN {
                tokio::time::sleep(wait).await;
                let Some(this) = weak.upgrade() else { return };
                let Some(sync) = this.remote_sync(&of, Some(ended.clone()), false) else { return };
                drop(this);
                if sync.await {
                    return;
                }
            }
            crate::host_log!("the report of a turn of {} did not reach its team's computer", of.0);
        });
    }

    fn refresh_local_team_member(self: &Arc<Self>, summary: &SessionSummary) {
        let Ok(Some(member)) = self.query_team_membership(&summary.id) else {
            return;
        };
        if member.is_root || member.root_host.is_some() {
            return;
        }
        let max_wakes = self.setup.team_max_wakes();
        let refreshed = self.store().team_mutate(TeamOp::RefreshForSession { session: &summary.id, max_wakes });
        if let Ok(TeamMut::MaybeUpdated(Some((snap, root_event)))) = refreshed {
            if let Some(ev) = root_event {
                self.shared.tell(Change::Shell(ev));
            }
            self.shared.tell(Change::Team(Box::new(snap)));
        }

        if let Some(ended) = self.ended_turn(&member, summary) {
            self.report_turn(member.root, member.parent, ended);
        }
    }

    pub(in crate::host) fn active_teams(&self) -> Result<Vec<TeamSnapshot>> {
        let max_wakes = self.setup.team_max_wakes();
        match self.store().team_query(TeamQuery::Active { max_wakes })? {
            TeamInfo::Active(list) => Ok(list),
            _ => Ok(Vec::new()),
        }
    }

    pub(in crate::host) fn team_snapshot_for(&self, session: &SessionId) -> Result<Option<TeamSnapshot>> {
        self.query_team_snapshot(session, None)
    }

    /// Checks that `session` is eligible to lead or start a team (not already a child member).
    pub(in crate::host::sessions) fn validate_team_start(&self, session: &SessionId) -> Result<()> {
        if let Some(member) = self.query_team_membership(session)?
            && (!member.is_root || member.root_host.is_some())
        {
            bail!("This session is already a member of another team.");
        }
        Ok(())
    }

    /// Initializes or promotes `session` as an explicit team lead, seeds any teammates' explicit
    /// focuses as initial `Todo` tasks on the team board, emits the updated `Frame::Team`, and
    /// returns `(lead_instructions, localized_moment_text)`.
    pub(in crate::host::sessions) fn apply_team_start(
        &self,
        session: &SessionId,
        start: &TeamStart,
        promoting: bool,
        record_moment: bool,
    ) -> Result<(String, String)> {
        self.validate_team_start(session)?;
        if let TeamMut::Ensured(Some(ev)) = self.store().team_mutate(TeamOp::MarkPlanned(session))? {
            self.shared.tell(Change::Shell(ev));
        }

        let mut seeded: Vec<(Option<u32>, &TeamStartMember)> = Vec::with_capacity(start.members.len());
        for member in &start.members {
            let focus = member.focus.trim();
            let task_id = if !focus.is_empty() {
                let (title, overflow) = split_focus_for_task(focus);
                let details = seeded_task_details(member, overflow);
                let edit = TeamTaskEdit { title: Some(title), details, ..TeamTaskEdit::default() };
                let edited = self.edit_task(session, None, &edit)?;
                Some(edited.task.id)
            } else {
                None
            };
            seeded.push((task_id, member));
        }

        let _ = self.show_team(session);
        let moment = team_start_moment(start);
        if record_moment {
            self.moment(session, &moment);
        }

        Ok((format_team_start_prompt(&seeded, promoting), moment))
    }
}

/// Host timeline sentence for starting or promoting a team, matched by `host.*` in the app's
/// locale catalogs (`host.started_team_auto` / `host.started_team_members`).
pub(in crate::host::sessions) fn team_start_moment(start: &TeamStart) -> String {
    let names: Vec<&str> = start
        .members
        .iter()
        .filter_map(|m| {
            let n = m.agent_name.trim();
            if !n.is_empty() {
                Some(n)
            } else {
                let a = m.agent.trim();
                (!a.is_empty()).then_some(a)
            }
        })
        .collect();
    if names.is_empty() {
        "Started team (Auto)".to_owned()
    } else {
        format!("Started team \u{00b7} {}", names.join(", "))
    }
}

fn clamp_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Splits a teammate focus string into a valid task title (`<= MAX_TASK_TITLE_CHARS`) and optional
/// full-text overflow for `details`, so long focuses never fail session creation.
fn split_focus_for_task(focus: &str) -> (String, Option<String>) {
    let max_chars = icebow_proto::MAX_TASK_TITLE_CHARS;
    if focus.chars().count() <= max_chars {
        return (focus.to_owned(), None);
    }
    let prefix: String = focus.chars().take(max_chars.saturating_sub(1)).collect();
    let trimmed = match prefix.rfind(char::is_whitespace) {
        Some(pos) if prefix[pos..].chars().count() <= 40 && pos > 0 => prefix[..pos].trim_end(),
        _ => prefix.trim_end(),
    };
    let title = format!("{trimmed}\u{2026}");
    let overflow = clamp_utf8_bytes(focus, icebow_proto::MAX_TASK_DETAILS_BYTES).to_owned();
    (title, Some(overflow))
}

/// Builds language-neutral task details (proper-noun agent/model/effort/computer metadata plus any
/// truncated focus overflow), avoiding hard-coded English field labels.
fn seeded_task_details(member: &TeamStartMember, overflow_focus: Option<String>) -> Option<String> {
    let mut meta: Vec<&str> = Vec::new();
    let label = if !member.agent_name.trim().is_empty() { member.agent_name.trim() } else { member.agent.trim() };
    if !label.is_empty() {
        meta.push(label);
    }
    if let Some(model) = member.model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
        meta.push(model);
    }
    if let Some(effort) = member.effort.as_deref().map(str::trim).filter(|e| !e.is_empty()) {
        meta.push(effort);
    }
    if let Some(computer) = member.computer.as_deref().map(str::trim).filter(|c| !c.is_empty()) {
        meta.push(computer);
    }
    let meta_line = meta.join(" \u{00b7} ");
    let combined = match (overflow_focus, meta_line.is_empty()) {
        (Some(full), false) => format!("{full}\n\n{meta_line}"),
        (Some(full), true) => full,
        (None, false) => meta_line,
        (None, true) => return None,
    };
    Some(clamp_utf8_bytes(&combined, icebow_proto::MAX_TASK_DETAILS_BYTES).to_owned())
}

/// Formats concise, structured instructions appended to the lead agent's turn prompt when the user
/// starts a session in Team mode or promotes a solo session into a team.
pub(in crate::host::sessions) fn format_team_start_prompt(
    seeded: &[(Option<u32>, &TeamStartMember)],
    promoting: bool,
) -> String {
    let intro = if promoting {
        "Team mode enabled on this session: continue as the team lead using the context already gathered here."
    } else {
        "Team mode: you are the team lead for this request."
    };
    if seeded.is_empty() {
        return format!(
            "{intro} Inspect what is needed, break work into tasks on the shared team `board` (`action: \"task\"`), \
             and start teammate sessions with `start_session` (passing `task` and using `worktree: \"new\"` whenever \
             teammates edit files in parallel). Coordinate findings on the `board` and synthesize the final result."
        );
    }
    let mut lines = vec![format!("{intro} Coordinate the requested teammates using `board` and `start_session`:")];
    for (idx, (task_id, m)) in seeded.iter().enumerate() {
        let mut parts = Vec::new();
        let agent = if !m.agent.trim().is_empty() { m.agent.trim() } else { m.agent_name.trim() };
        if !agent.is_empty() {
            if !m.agent_name.trim().is_empty() && m.agent_name.trim() != agent {
                parts.push(format!("agent `{}` ({})", agent, m.agent_name.trim()));
            } else {
                parts.push(format!("agent `{agent}`"));
            }
        }
        if let Some(model) = m.model.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("model `{model}`"));
        }
        if let Some(effort) = m.effort.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("effort `{effort}`"));
        }
        if let Some(computer) = m.computer.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            parts.push(format!("computer `{computer}`"));
        }
        parts.push(format!("worktree `{}`", if m.worktree { "new" } else { "share" }));
        let focus = m.focus.trim();
        let task_note = match (task_id, focus.is_empty()) {
            (Some(id), _) => format!(" — board task #{id}: {focus} (pass `task: {id}` to `start_session`)"),
            (None, false) => format!(" — focus: {focus}"),
            (None, true) => " — decide its task on the board first, then hand it over with `start_session`".to_owned(),
        };
        lines.push(format!("{}. {}{}", idx + 1, parts.join(", "), task_note));
    }
    lines.push(
        "Use `board` (`action: \"task\"`) for any additional subtasks or dependencies, hand tasks to teammates with \
         `start_session`, and report progress clearly."
            .to_owned(),
    );
    lines.join("\n")
}

#[cfg(test)]
mod tests;
