//! General session Team & shared Board engine.
//!
//! Any session that starts other sessions via `start_session` (locally or across paired computers)
//! automatically forms a Team rooted at the initiating session. Every member can read and post on
//! the team's shared `board` (with `@mention` wake-ups across machines), the host automatically
//! posts concise turn summaries when child sessions finish (unless `report: false`), and all team
//! updates run asynchronously off `Shared::listen()` so `tell()` never re-locks `Store`.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    Asker, BoardPost, Call, DeviceId, Event, HostId, Item, SessionId, SessionState, SessionSummary, THIS_COMPUTER,
    Task, TeamMemberState, TeamSnapshot,
};
use serde_json::{Value, json};

use super::super::Sessions;
use crate::{
    host::shared::{Change, Screen, Settings},
    store::{RemoteMemberRegistration, TeamInfo, TeamMemberRow, TeamMembership, TeamMut, TeamOp, TeamQuery},
};

const PEER_TEAM_TIMEOUT: Duration = Duration::from_secs(30);
const PEER_SYNC_TIMEOUT: Duration = Duration::from_secs(15);

impl Sessions {
    fn format_board_sender(posts: &[BoardPost]) -> String {
        let mut authors = Vec::new();
        for post in posts {
            let label = match post.author.as_str() {
                "user" => "You".to_owned(),
                "system" => "System".to_owned(),
                other => {
                    let title = post.author_title.trim();
                    if !title.is_empty() && title != other {
                        format!("@{other} ({title})")
                    } else {
                        format!("@{other}")
                    }
                }
            };
            if !authors.contains(&label) {
                authors.push(label);
            }
        }
        if authors.is_empty() { "Team Board".to_owned() } else { format!("Team Board ({})", authors.join(", ")) }
    }

    fn format_board_delta(posts: &[BoardPost]) -> String {
        let mut lines = Vec::with_capacity(posts.len() + 1);
        lines.push("[Team Board Update]".to_owned());
        for post in posts {
            let sender = match post.author.as_str() {
                "user" => "You (user)".to_owned(),
                "system" => "System".to_owned(),
                other => {
                    let title = post.author_title.trim();
                    if !title.is_empty() && title != other {
                        format!("@{other} ({title})")
                    } else {
                        format!("@{other}")
                    }
                }
            };
            lines.push(format!("#{} {sender}:\n{}", post.seq, post.body.trim()));
        }
        lines.join("\n\n")
    }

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

    fn query_team_has_post_since(&self, root: &SessionId, author: &str, since_ms: u64) -> Result<bool> {
        match self.store().team_query(TeamQuery::HasPostSince { root, author, since_ms })? {
            TeamInfo::Flag(b) => Ok(b),
            _ => Ok(false),
        }
    }

    fn mutate_team_take_unread(
        &self,
        root: &SessionId,
        member_session: &SessionId,
        is_root: bool,
    ) -> Result<Vec<BoardPost>> {
        match self.store().team_mutate(TeamOp::TakeUnread { root, member_session, is_root })? {
            TeamMut::Unread(posts) => Ok(posts),
            _ => Ok(Vec::new()),
        }
    }

    fn mutate_team_append_post(
        &self,
        root: &SessionId,
        author: &str,
        author_title: &str,
        body: &str,
    ) -> Result<(BoardPost, u32)> {
        match self.store().team_mutate(TeamOp::AppendPost { root, author, author_title, body })? {
            TeamMut::Posted { post, auto_wakes } => Ok((post, auto_wakes)),
            _ => bail!("unexpected board post outcome"),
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
            members
                .iter()
                .filter(|m| {
                    matches!(
                        m["state"].as_str(),
                        Some("starting" | "working" | "needs_you" | "waiting")
                    )
                })
                .count()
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
        let home = self.shared.home().to_path_buf();
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        let val = crate::vouch::ask_timeout(
            &home,
            &root_host,
            own_name,
            Call::TeamRead { session: member.root, since_post: Some(u64::MAX) },
            PEER_TEAM_TIMEOUT,
        )
        .await
        .context("Could not reach the team's root computer to verify the team live-session limit.")?;
        Self::enforce_remote_team_live_limit(&val, self.setup.team_max_live())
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
        let Some(member) = self.query_team_membership(session).ok().flatten() else {
            return;
        };
        let Some(root_host) = member.root_host else {
            return;
        };
        let Some(summary) = self.store().summary(session).ok().flatten() else {
            return;
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let sync_seq = self.team_remote_sync_seq.fetch_add(1, Ordering::Relaxed);
        let state = TeamMemberState::from_session(summary.state, summary.settled, summary.turns);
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
            turn_since_ms: None,
            completed_summary: None,
            report: member.report,
            reset_wakes: true,
        };
        let home = self.shared.home().to_path_buf();
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        handle.spawn(async move {
            let _ = crate::vouch::ask_timeout(&home, &root_host, own_name, call, PEER_SYNC_TIMEOUT).await;
        });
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
        if let Ok(TeamMut::BoundMeta(ev)) = self.store().team_mutate(TeamOp::BindRemoteChildMeta {
            member: session,
            root,
            root_host,
            root_computer,
        }) {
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
            };
            let root_host = root_host.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = crate::vouch::ask_timeout(&home, &root_host, own_name, call, PEER_TEAM_TIMEOUT).await;
                });
            }
            return;
        }

        let root = existing.map(|m| m.root).unwrap_or_else(|| parent.clone());
        let max_wakes = self.setup.team_max_wakes();
        if target_host.0 == THIS_COMPUTER {
            if let Ok(TeamMut::RegisteredLocal(events)) =
                self.store().team_mutate(TeamOp::RegisterLocal { root: &root, parent, member: child })
            {
                for ev in events {
                    self.shared.tell(Change::Shell(ev));
                }
            }
            if let Ok(Some(snap)) = self.query_team_snapshot(&root, None) {
                self.shared.tell(Change::Team(Box::new(snap)));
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
            if let Ok(TeamMut::Updated { snap, event }) =
                self.store().team_mutate(TeamOp::RegisterRemote { root: &root, reg: &reg, max_wakes })
            {
                if let Some(ev) = event {
                    self.shared.tell(Change::Shell(ev));
                }
                self.shared.tell(Change::Team(Box::new(snap)));
            }
        }
    }

    /// Dispatches all Team & Board RPCs for `Host::answer_team_on` / `Host::answer_on`.
    pub(in crate::host) async fn answer_team_call(
        self: &Arc<Self>,
        call: Call,
        home: &Path,
        from: Option<&DeviceId>,
        screen: Screen,
        agent_peer: bool,
        ui_client: bool,
    ) -> Result<Value> {
        let caller_peer = from.and_then(|d| crate::vouch::computer_screened_by(home, d));
        let is_user_client = !agent_peer && (ui_client || caller_peer.is_none());
        match call {
            Call::TeamRead { session, since_post } => self.team_read_async(&session, since_post).await,
            Call::BoardPost { session, body, from_user, author_session } => {
                self.board_post_async(
                    &session,
                    &body,
                    from_user,
                    author_session.as_ref(),
                    caller_peer.as_ref(),
                    is_user_client,
                    screen,
                )
                .await
            }
            Call::TeamDeliverRemote { session, prompt, from } => {
                let peer = caller_peer
                    .ok_or_else(|| anyhow::anyhow!("Remote team delivery requires an authenticated paired computer."))?;
                self.team_deliver_remote(&peer, &session, &prompt, from, screen)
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
                turn_since_ms,
                completed_summary,
                report,
                reset_wakes,
            } => {
                let peer = caller_peer
                    .ok_or_else(|| anyhow::anyhow!("Remote team sync requires an authenticated paired computer."))?;
                self.team_remote_sync_async(
                    &peer,
                    &root,
                    &member_session,
                    parent_session.as_ref(),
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
                    turn_since_ms,
                    completed_summary.as_deref(),
                    report,
                    reset_wakes,
                )
                .await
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
            } => {
                let peer = caller_peer.ok_or_else(|| {
                    anyhow::anyhow!("Remote team registration requires an authenticated paired computer.")
                })?;
                let members = self.query_team_members(&root)?;
                let parent_valid = members
                    .iter()
                    .any(|m| m.session == parent_session && m.remote_host.as_ref() == Some(&peer));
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
                    let snap = self
                        .query_team_snapshot(&root, None)?
                        .ok_or_else(|| anyhow::anyhow!("team missing after local grandchild registration"))?;
                    self.shared.tell(Change::Team(Box::new(snap.clone())));
                    return Ok(json!({ "team": snap }));
                }
                if target_peer != peer && !icebow_link::paired(&icebow_link::other(home, &target_peer)) {
                    bail!("Target computer `{}` is not paired with the team's root computer.", target_peer.0);
                }
                let max_wakes = self.setup.team_max_wakes();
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
                let TeamMut::Updated { snap, event } =
                    self.store().team_mutate(TeamOp::RegisterRemote { root: &root, reg: &reg, max_wakes })?
                else {
                    bail!("unexpected remote team registration outcome");
                };
                if let Some(ev) = event {
                    self.shared.tell(Change::Shell(ev));
                }
                self.shared.tell(Change::Team(Box::new(snap.clone())));
                Ok(json!({ "team": snap }))
            }
            _ => bail!("not a team call"),
        }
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
                let home = self.shared.home().to_path_buf();
                let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
                return crate::vouch::ask_timeout(
                    &home,
                    root_host,
                    own_name,
                    Call::TeamRead { session: member.root, since_post },
                    PEER_TEAM_TIMEOUT,
                )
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
            wakes_paused: false,
            updated_ms: summary.updated_ms,
        };
        Ok(json!({ "team": snap, "live_count": 0, "max_live": self.setup.team_max_live() }))
    }

    /// Posts a message to the team board (proxying to `root_host` if called from a remote member)
    /// and reactively wakes any `@mentioned` team members, enforcing host wake limits and peer auth.
    #[allow(clippy::too_many_arguments)]
    pub(in crate::host) async fn board_post_async(
        self: &Arc<Self>,
        session: &SessionId,
        body: &str,
        from_user: bool,
        author_session: Option<&SessionId>,
        caller_peer: Option<&HostId>,
        is_user_client: bool,
        screen: Screen,
    ) -> Result<Value> {
        let body = body.trim();
        if body.is_empty() {
            bail!("Board message cannot be empty.");
        }

        let membership = self.query_team_membership(session)?;
        if let Some(ref member) = membership
            && let Some(ref root_host) = member.root_host
        {
            if author_session.is_some() || from_user {
                bail!("Board posts to a remote team must be sent directly on the root session.");
            }
            let home = self.shared.home().to_path_buf();
            let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
            return crate::vouch::ask_timeout(
                &home,
                root_host,
                own_name,
                Call::BoardPost {
                    session: member.root.clone(),
                    body: body.to_owned(),
                    from_user: false,
                    author_session: Some(session.clone()),
                },
                PEER_TEAM_TIMEOUT,
            )
            .await
            .context("Could not reach the team's root computer to post on the board.");
        }

        let root = match membership.as_ref() {
            Some(m) => m.root.clone(),
            None => {
                if self.store().summary(session)?.is_none() {
                    bail!("That session is no longer on this host.");
                }
                if let TeamMut::Ensured(Some(ev)) = self.store().team_mutate(TeamOp::Ensure(session))? {
                    self.shared.tell(Change::Shell(ev));
                }
                session.clone()
            }
        };

        let members = self.query_team_members(&root)?;
        let root_title = self.store().summary(&root)?.map(|s| s.title).unwrap_or_default();

        let (author, author_title, author_parent) = if from_user {
            if !is_user_client || author_session.is_some() {
                bail!("Only an authenticated Icebow UI client can post on the board as `user`.");
            }
            ("user".to_owned(), "You".to_owned(), None)
        } else if let Some(remote_sid) = author_session {
            let Some(peer_id) = caller_peer else {
                bail!("`author_session` is reserved for authenticated paired computers hosting a team member.");
            };
            let Some(found) = members
                .iter()
                .find(|m| m.session == *remote_sid && m.remote_host.as_ref() == Some(peer_id))
            else {
                bail!("Paired computer is not authorized to post on the board as `{}`.", remote_sid.0);
            };
            (remote_sid.0.clone(), found.title.clone(), found.parent.clone())
        } else if *session == root {
            (root.0.clone(), root_title.clone(), None)
        } else {
            let found = members.iter().find(|m| m.session == *session);
            let title = found
                .map(|m| m.title.clone())
                .or_else(|| self.store().summary(session).ok().flatten().map(|s| s.title))
                .unwrap_or_default();
            let parent = found.and_then(|m| m.parent.clone());
            (session.0.clone(), title, parent)
        };

        let (post, auto_wakes) = self.mutate_team_append_post(&root, &author, &author_title, body)?;
        self.shared.tell(Change::BoardPost { root: root.clone(), post: post.clone() });

        let wants_all = post.mentions.iter().any(|m| m == "all");
        let wants_root = post.mentions.iter().any(|m| m == "root" || m == &root.0.to_ascii_lowercase());
        let parent_target = if post.mentions.iter().any(|m| m == "parent") {
            Some(author_parent.unwrap_or_else(|| root.clone()))
        } else {
            None
        };

        let mut local_wakes: Vec<(SessionId, bool)> = Vec::new();
        let mut remote_wakes: Vec<(HostId, SessionId)> = Vec::new();

        let root_mentioned = wants_all || wants_root || parent_target.as_ref() == Some(&root);
        if root_mentioned && author != root.0 {
            local_wakes.push((root.clone(), true));
        }
        for m in &members {
            if m.session.0 == author {
                continue;
            }
            let mentioned = wants_all
                || parent_target.as_ref() == Some(&m.session)
                || post.mentions.iter().any(|tag| tag == &m.session.0.to_ascii_lowercase());
            if mentioned {
                match &m.remote_host {
                    Some(peer_host) => remote_wakes.push((peer_host.clone(), m.session.clone())),
                    None => local_wakes.push((m.session.clone(), false)),
                }
            }
        }

        let max_wakes = self.setup.team_max_wakes();
        let mut woken = Vec::new();
        let mut wake_capped = false;
        if (!local_wakes.is_empty() || !remote_wakes.is_empty()) && auto_wakes > max_wakes && author != "user" {
            wake_capped = true;
            if auto_wakes == max_wakes + 1 {
                let notice = format!(
                    "Automatic board wakes paused after {max_wakes} wakes without your input (adjustable in Settings). \
                     Post on the board or reply to any team session to resume."
                );
                if let Ok((sys_post, _)) = self.mutate_team_append_post(&root, "system", "System", &notice) {
                    self.shared.tell(Change::BoardPost { root: root.clone(), post: sys_post });
                }
            }
        } else {
            for (target_session, is_root) in local_wakes {
                let unread = self.mutate_team_take_unread(&root, &target_session, is_root)?;
                if unread.is_empty() {
                    continue;
                }
                let sender = Self::format_board_sender(&unread);
                let delta = Self::format_board_delta(&unread);
                if let Err(why) = self.deliver_team_prompt(&target_session, &delta, Some(sender), screen) {
                    crate::host_log!("team board wake for {} failed: {why:#}", target_session.0);
                } else {
                    woken.push(target_session.0);
                }
            }
            if !remote_wakes.is_empty() {
                let home = self.shared.home().to_path_buf();
                let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
                for (peer_host, remote_session) in remote_wakes {
                    let unread = self.mutate_team_take_unread(&root, &remote_session, false)?;
                    if unread.is_empty() {
                        continue;
                    }
                    let sender = Self::format_board_sender(&unread);
                    let delta = Self::format_board_delta(&unread);
                    let delivered = crate::vouch::ask_timeout(
                        &home,
                        &peer_host,
                        own_name.clone(),
                        Call::TeamDeliverRemote { session: remote_session.clone(), prompt: delta, from: Some(sender) },
                        PEER_TEAM_TIMEOUT,
                    )
                    .await;
                    match delivered {
                        Ok(_) => woken.push(remote_session.0),
                        Err(why) => {
                            crate::host_log!(
                                "team remote wake for {} on {} failed: {why:#}",
                                remote_session.0,
                                peer_host.0
                            );
                        }
                    }
                }
            }
        }

        if let Some(snap) = self.query_team_snapshot(&root, None)? {
            self.shared.tell(Change::Team(Box::new(snap)));
        }
        Ok(json!({ "post": post, "woken": woken, "wake_capped": wake_capped }))
    }

    /// Peer RPC handler: wakes/steers a remote team member session on this computer after verifying
    /// `caller_peer` is that session's owning `root_host`.
    fn team_deliver_remote(
        self: &Arc<Self>,
        caller_peer: &HostId,
        session: &SessionId,
        prompt: &str,
        from: Option<String>,
        screen: Screen,
    ) -> Result<Value> {
        let Some(member) = self.query_team_membership(session)? else {
            bail!("Session `{}` is not part of a team.", session.0);
        };
        if member.is_root || member.root_host.as_ref() != Some(caller_peer) {
            bail!("Paired computer is not authorized to deliver board updates to session `{}`.", session.0);
        }
        let text = prompt.trim();
        if text.is_empty() {
            bail!("Board delivery prompt cannot be empty.");
        }
        let sender = from.or_else(|| Some("Team Board".to_owned()));
        self.deliver_team_prompt(session, text, sender, screen)?;
        Ok(json!({ "ok": true }))
    }

    /// Peer RPC handler on the team's root computer: receives ordered live member updates and
    /// optional automatic host turn reports from `caller_peer`.
    #[allow(clippy::too_many_arguments)]
    async fn team_remote_sync_async(
        self: &Arc<Self>,
        caller_peer: &HostId,
        root: &SessionId,
        member_session: &SessionId,
        parent_session: Option<&SessionId>,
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
        turn_since_ms: Option<u64>,
        completed_summary: Option<&str>,
        report: bool,
        reset_wakes: bool,
    ) -> Result<Value> {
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
            return Ok(json!({ "ok": false, "ignored": true }));
        };

        if let Some(ev) = ev {
            self.shared.tell(Change::Shell(ev));
        }
        self.shared.tell(Change::Team(Box::new(snap)));

        if report
            && let Some(summary_text) = completed_summary.map(str::trim).filter(|s| !s.is_empty())
        {
            let already_posted = turn_since_ms
                .and_then(|since| self.query_team_has_post_since(root, &member_session.0, since).ok())
                .unwrap_or(false);
            if !already_posted {
                let target_parent = parent_session.unwrap_or(root);
                let auto_body = format!(
                    "@{} Completed turn:\n{}",
                    target_parent.0,
                    Self::truncate_summary(summary_text, 900)
                );
                let _ = self
                    .board_post_async(
                        root,
                        &auto_body,
                        false,
                        Some(member_session),
                        Some(caller_peer),
                        false,
                        Screen::Elsewhere,
                    )
                    .await;
            }
        }
        Ok(json!({ "ok": true }))
    }

    fn claim_member_turn_completion(&self, member_id: &SessionId, turn: u64) -> bool {
        if turn == 0 {
            return false;
        }
        let mut map = self.team_auto_posted_turn.lock().unwrap_or_else(|p| p.into_inner());
        let prev = map.get(member_id).copied().unwrap_or(0);
        if turn <= prev {
            return false;
        }
        map.insert(member_id.clone(), turn);
        true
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
        weak: & std::sync::Weak<Self>,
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
    pub(in crate::host::sessions) fn start_team_listener(self: &Arc<Self>) {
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
                    Ok(Change::Shell(Event::Session { session, .. }))
                        if session.team.as_ref().is_some_and(|t| !t.is_root)
                            || session.from.as_ref().is_some_and(|a| a.team_host.is_some()) =>
                    {
                        let Some(this) = weak.upgrade() else { break };
                        this.route_team_member_change(*session, &weak, &mut remote_queues);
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
        let Some(root_host) = member.root_host else {
            return;
        };
        let member_id = summary.id.clone();
        let turn_just_completed =
            summary.state == SessionState::Done && self.claim_member_turn_completion(&member_id, summary.turns);
        let latest_answer = (turn_just_completed && member.report)
            .then(|| self.latest_answer_for_turn(&member_id, summary.turns))
            .flatten();
        let sync_seq = self.team_remote_sync_seq.fetch_add(1, Ordering::Relaxed);
        let state = TeamMemberState::from_session(summary.state, summary.settled, summary.turns);
        let call = Call::TeamRemoteSync {
            root: member.root,
            member_session: member_id,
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
            turn_since_ms: turn_just_completed.then_some(summary.since_ms),
            completed_summary: latest_answer,
            report: member.report,
            reset_wakes: false,
        };
        let home = self.shared.home().to_path_buf();
        let own_name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
        let _ = crate::vouch::ask_timeout(&home, &root_host, own_name, call, PEER_SYNC_TIMEOUT).await;
    }

    fn refresh_local_team_member(self: &Arc<Self>, summary: &SessionSummary) {
        let Ok(Some(member)) = self.query_team_membership(&summary.id) else {
            return;
        };
        if member.is_root || member.root_host.is_some() {
            return;
        }
        let member_id = summary.id.clone();
        let max_wakes = self.setup.team_max_wakes();
        let refreshed = self.store().team_mutate(TeamOp::RefreshForSession { session: &member_id, max_wakes });
        if let Ok(TeamMut::MaybeUpdated(Some((snap, root_event)))) = refreshed {
            if let Some(ev) = root_event {
                self.shared.tell(Change::Shell(ev));
            }
            self.shared.tell(Change::Team(Box::new(snap)));
        }

        let turn_just_completed =
            summary.state == SessionState::Done && self.claim_member_turn_completion(&member_id, summary.turns);
        if turn_just_completed
            && member.report
            && let Some(answer) = self.latest_answer_for_turn(&member_id, summary.turns)
        {
            let posted_this_turn = self
                .query_team_has_post_since(&member.root, &member_id.0, summary.since_ms)
                .unwrap_or(true);
            if !posted_this_turn
                && let Some(this) = self.me.upgrade()
                && let Ok(handle) = tokio::runtime::Handle::try_current()
            {
                let target_parent = member.parent.unwrap_or(member.root);
                let body = format!(
                    "@{} Completed turn:\n{}",
                    target_parent.0,
                    Self::truncate_summary(&answer, 900)
                );
                handle.spawn(async move {
                    let _ = this.board_post_async(&member_id, &body, false, None, None, false, Screen::Own).await;
                });
            }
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

    fn deliver_team_prompt(
        self: &Arc<Self>,
        target: &SessionId,
        prompt: &str,
        from: Option<String>,
        _screen: Screen,
    ) -> Result<()> {
        if let Some(turn) = self.steering(target) {
            let steered = self.live().get(target).is_some_and(|live| {
                live.asks
                    .send(crate::agent::Ask::Steer { turn, text: prompt.to_owned(), files: Vec::new() })
                    .is_ok()
            });
            if steered {
                let item = Item::Said {
                    delivery: None,
                    text: prompt.to_owned(),
                    about: Vec::new(),
                    from,
                    files: Vec::new(),
                };
                if let Some((timed, ev)) = self.store().append_any(target, &item)? {
                    self.tell(Change::Item { session: target.clone(), timed });
                    self.tell(Change::Shell(ev));
                }
                return Ok(());
            }
        }

        let said = Item::Said {
            delivery: None,
            text: prompt.to_owned(),
            about: Vec::new(),
            from,
            files: Vec::new(),
        };
        let of = self.again(target, said, 0, None)?;
        let (turn, ask) = self.turn_ask(target, prompt, Vec::new(), Some(of), None)?;
        self.hand(target, turn, ask, None)?;
        Ok(())
    }
}

#[cfg(test)]
#[path = "team_tests.rs"]
mod tests;
