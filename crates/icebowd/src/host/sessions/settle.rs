//! Watching for landed work and settling finished sessions: settling a session when its work lands
//! or when the person marks it settled, cascading to resting pure-helper children (locally and on
//! paired computers), and awaiting worktree cleanup when callers need updated branches right away.

use std::{collections::HashSet, sync::Arc, time::Duration};

use anyhow::Result;
use icebow_proto::{Call, CiState, HostId, PrOffer, SessionId, SessionState, SessionSummary, THIS_COMPUTER, TaskState};
use serde_json::json;

use super::Sessions;
use crate::host::shared::{Change, Settings};

const REMOTE_SETTLE_TIMEOUT: Duration = Duration::from_secs(10);

fn is_pure_resting_helper(summary: &SessionSummary, has_human_said: bool) -> bool {
    if !matches!(summary.state, SessionState::Done | SessionState::Stopped) {
        return false;
    }
    if summary.paused.is_some() || summary.recovering() || !summary.held.is_empty() {
        return false;
    }
    if summary.tasks.iter().any(|task| matches!(task.state, TaskState::Running | TaskState::Paused)) {
        return false;
    }
    let ci_offered = summary.ci.as_ref().is_some_and(|ci| matches!(ci.state, CiState::Offered | CiState::PrOffered));
    let pr_offered = summary
        .pr_watch
        .as_ref()
        .and_then(|watch| watch.pending_offer.as_ref())
        .is_some_and(|offer| !matches!(offer, PrOffer::Unknown));
    if ci_offered || pr_offered {
        return false;
    }
    summary.from.is_some() && !has_human_said
}

impl Sessions {
    /// Settles each done session once its work lands, and tidies any leftover worktrees or
    /// merged session branches left by already-settled sessions.
    pub(in crate::host) fn watch_landings(self: &Arc<Self>) {
        let settle_sessions = Arc::downgrade(self);
        let tidy_sessions = Arc::downgrade(self);
        self.landings.watch(
            move |session| {
                if let Some(sessions) = settle_sessions.upgrade() {
                    sessions.ci.landed(session);
                    let _ = sessions.settle_seen(session);
                }
            },
            move |ask_github| {
                if let Some(sessions) = tidy_sessions.upgrade() {
                    sessions.tidy_settled(ask_github);
                }
            },
        );
    }

    pub(in crate::host) fn archive(self: &Arc<Self>, session: &SessionId, archived: bool) -> Result<()> {
        self.archive_with(session, archived, || self.settle_sidecar_children(session))
    }

    pub(in crate::host) fn in_front(&self) {
        self.landings.looked_at();
    }

    pub(in crate::host) fn settle_seen(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let (settled, should_clear) = {
            let mut store = self.store();
            let event = store.settled(session)?;
            let clear = event.is_some() || store.is_settled_or_archived(session).unwrap_or(false);
            (event, clear)
        };
        if let Some(event) = settled {
            self.terminals.forget(session);
            self.tell(Change::Shell(event));
            self.plugins.emit_hook("session.settled", Some(session), json!({ "session": session.0 }));
        }
        if should_clear {
            // Its sidecars work in its worktree: they stop before the worktree goes.
            self.settle_sidecar_children(session);
            self.clear_worktrees(session);
            self.cascade_settle_children(session);
        }
        Ok(())
    }

    pub(in crate::host) fn settle_explicit(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        self.ci.forget(session);
        let _ = self.ci.dismiss_pr_offer(session);
        if self.watches.stop_all(session) > 0 {
            let _ = self.sync_tasks(session);
        }
        let (newly_settled, settled, should_clear) = {
            let mut store = self.store();
            let was_settled = store.is_settled_or_archived(session).unwrap_or(false);
            let event = store.settle_explicit(session)?;
            let clear = event.is_some() || store.is_settled_or_archived(session).unwrap_or(false);
            (!was_settled && event.is_some(), event, clear)
        };
        if let Some(event) = settled {
            self.terminals.forget(session);
            self.tell(Change::Shell(event));
            if newly_settled {
                self.plugins.emit_hook("session.settled", Some(session), json!({ "session": session.0 }));
            }
        }
        if should_clear {
            self.settle_sidecar_children(session);
            self.clear_worktrees(session);
            self.cascade_settle_children(session);
        }
        Ok(())
    }

    /// Settles `session` only if it is a resting pure-helper session (no running background tasks,
    /// no pending CI/PR offers, and no human-authored turns), then cascades to its own children.
    pub(in crate::host) fn settle_helper(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let (settled, should_clear) = {
            let mut store = self.store();
            let Some(summary) = store.summary(session)? else {
                return Ok(());
            };
            let has_human = store.has_human_said(session)?;
            if !is_pure_resting_helper(&summary, has_human) {
                return Ok(());
            }
            let event = store.settled(session)?;
            let clear = event.is_some() || store.is_settled_or_archived(session).unwrap_or(false);
            (event, clear)
        };
        if let Some(event) = &settled {
            self.terminals.forget(session);
            self.tell(Change::Shell(event.clone()));
        }
        if should_clear {
            self.settle_sidecar_children(session);
            self.clear_worktrees(session);
        }
        if settled.is_some() {
            self.cascade_settle_children(session);
        }
        Ok(())
    }

    fn cascade_settle_children(self: &Arc<Self>, root: &SessionId) {
        let mut visited = HashSet::new();
        visited.insert(root.clone());
        let mut queue = vec![root.clone()];
        let mut remote: Vec<(HostId, SessionId)> = Vec::new();

        while let Some(parent) = queue.pop() {
            let children = self.store().children(&parent).unwrap_or_default();
            for (host, child) in children {
                if host.0 != THIS_COMPUTER {
                    let pair = (host, child);
                    if !remote.contains(&pair) {
                        remote.push(pair);
                    }
                    continue;
                }
                if !visited.insert(child.clone()) {
                    continue;
                }
                let (eligible, settled, should_clear) = {
                    let mut store = self.store();
                    let Some(summary) = store.summary(&child).ok().flatten() else {
                        continue;
                    };
                    let has_human = store.has_human_said(&child).unwrap_or(true);
                    if !is_pure_resting_helper(&summary, has_human) {
                        (false, None, false)
                    } else {
                        let event = store.settled(&child).ok().flatten();
                        let clear = event.is_some() || store.is_settled_or_archived(&child).unwrap_or(false);
                        (true, event, clear)
                    }
                };
                if !eligible {
                    continue;
                }
                if let Some(event) = settled {
                    self.terminals.forget(&child);
                    self.tell(Change::Shell(event));
                }
                if should_clear {
                    self.settle_sidecar_children(&child);
                    self.clear_worktrees(&child);
                }
                queue.push(child);
            }
        }

        if !remote.is_empty() {
            let home = self.shared.home().to_path_buf();
            let name = Settings::host_name(&self.shared).unwrap_or_else(|| "Another computer".to_owned());
            tokio::spawn(async move {
                for (host, child) in remote {
                    if !icebow_link::paired(&icebow_link::other(&home, &host)) {
                        continue;
                    }
                    let call = Call::SettleHelper { session: child };
                    let _ = tokio::time::timeout(
                        REMOTE_SETTLE_TIMEOUT,
                        crate::vouch::ask(&home, &host, name.clone(), call),
                    )
                    .await;
                }
            });
        }
    }

    /// Settles `sessions` and awaits their worktree and branch tidying so callers (such as merging
    /// a pull request in the GitHub view) see the updated repository and branch state right away.
    pub(in crate::host) async fn settle_and_tidy(self: &Arc<Self>, sessions: &[SessionId]) {
        let mut ready = Vec::new();
        for session in sessions {
            let (event, clear) = {
                let mut store = self.store();
                let ev = store.settled(session).ok().flatten();
                let is_done = ev.is_some() || store.is_settled_or_archived(session).unwrap_or(false);
                (ev, is_done)
            };
            if let Some(event) = event {
                self.terminals.forget(session);
                self.tell(Change::Shell(event));
                self.plugins.emit_hook("session.settled", Some(session), json!({ "session": session.0 }));
            }
            if clear {
                // Its sidecars work in its worktree: they stop before the worktree goes.
                self.settle_sidecar_children(session);
                self.retire_settled(session);
                ready.push(session.clone());
            }
        }
        for session in &ready {
            self.cascade_settle_children(session);
        }
        for session in ready {
            for _ in 0..80 {
                if !self.live().contains_key(&session) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Self::tidy_session(self.clone(), session, true).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::Task;

    use super::*;

    fn helper_summary() -> SessionSummary {
        SessionSummary {
            pinned: false,
            context_usage: None,
            draft: None,
            recovery: None,
            stall_warning: None,
            prepare_failure: None,
            git_work: None,
            schedule: None,
            project_paths: Vec::new(),
            id: SessionId("w2".into()),
            title: "Helper".into(),
            asked: None,
            projects: Vec::new(),
            state: SessionState::Done,
            says: "Done.".into(),
            updated_ms: 0,
            settled: false,
            next: None,
            request: None,
            changes: None,
            handed: None,
            attached: None,
            chosen: Vec::new(),
            held: Vec::new(),
            agent: String::new(),
            agents: Vec::new(),
            since_ms: 0,
            turns: 1,
            archived: false,
            created_ms: 0,
            tasks: Vec::new(),
            ci: None,
            forks: false,
            worktree_branch: None,
            claims: Vec::new(),
            links: Vec::new(),
            plugin_links: Vec::new(),
            moving: None,
            pr_watch: None,
            paused: None,
            from: Some(icebow_proto::Asker {
                session: SessionId("w1".into()),
                title: "Parent".into(),
                on: "Mac".into(),
                hops: 1,
                team_root: None,
                team_host: None,
                team_computer: None,
                report: true,
            }),
            role: None,
            team: None,
        }
    }

    #[test]
    fn pure_resting_helper_enforces_all_safety_rules() {
        let base = helper_summary();
        assert!(is_pure_resting_helper(&base, false));
        assert!(is_pure_resting_helper(&SessionSummary { state: SessionState::Stopped, ..base.clone() }, false));

        // Rule 1: Running, Waiting, paused, held, or running/paused background tasks.
        assert!(!is_pure_resting_helper(&SessionSummary { state: SessionState::Running, ..base.clone() }, false));
        assert!(!is_pure_resting_helper(&SessionSummary { state: SessionState::Waiting, ..base.clone() }, false));
        assert!(!is_pure_resting_helper(
            &SessionSummary { paused: Some(icebow_proto::Paused::default()), ..base.clone() },
            false
        ));
        assert!(!is_pure_resting_helper(
            &SessionSummary {
                state: SessionState::Stopped,
                recovery: Some(icebow_proto::Recovery {
                    turn: 1,
                    attempts: 1,
                    limit: 2,
                    why: "The agent stopped unexpectedly.".into(),
                    retry_ms: 10_000,
                    given_up: false,
                }),
                ..base.clone()
            },
            false
        ));
        assert!(is_pure_resting_helper(
            &SessionSummary {
                state: SessionState::Stopped,
                recovery: Some(icebow_proto::Recovery {
                    turn: 1,
                    attempts: 2,
                    limit: 2,
                    why: "The agent stopped unexpectedly.".into(),
                    retry_ms: 0,
                    given_up: true,
                }),
                ..base.clone()
            },
            false
        ));
        assert!(!is_pure_resting_helper(
            &SessionSummary {
                held: vec![icebow_proto::Held { id: "q1".into(), text: "Next".into(), error: None }],
                ..base.clone()
            },
            false
        ));
        let task = |state| Task {
            id: "t1".into(),
            name: "Build".into(),
            kind: String::new(),
            state,
            says: String::new(),
            since_ms: 0,
            ended_ms: 0,
            can_stop: false,
        };
        assert!(!is_pure_resting_helper(
            &SessionSummary { tasks: vec![task(TaskState::Running)], ..base.clone() },
            false
        ));
        assert!(!is_pure_resting_helper(
            &SessionSummary { tasks: vec![task(TaskState::Paused)], ..base.clone() },
            false
        ));
        assert!(is_pure_resting_helper(
            &SessionSummary { tasks: vec![task(TaskState::Completed)], ..base.clone() },
            false
        ));

        // Rule 2: Pending CI or PR offers.
        let ci = |state| icebow_proto::Ci {
            state,
            branch: "main".into(),
            commit: "abc".into(),
            failed: Vec::new(),
            url: String::new(),
            since_ms: 0,
            pr: None,
        };
        assert!(!is_pure_resting_helper(&SessionSummary { ci: Some(ci(CiState::Offered)), ..base.clone() }, false));
        assert!(!is_pure_resting_helper(&SessionSummary { ci: Some(ci(CiState::PrOffered)), ..base.clone() }, false));
        assert!(is_pure_resting_helper(&SessionSummary { ci: Some(ci(CiState::Passed)), ..base.clone() }, false));

        let pr_watch = |offer| icebow_proto::PrWatchState {
            number: 10,
            head_sha: "abc".into(),
            wake_limit: 5,
            pending_offer: offer,
            ..Default::default()
        };
        assert!(!is_pure_resting_helper(
            &SessionSummary {
                pr_watch: Some(pr_watch(Some(PrOffer::ReadyToMerge { pr: 10, head_sha: "abc".into() }))),
                ..base.clone()
            },
            false
        ));
        assert!(is_pure_resting_helper(
            &SessionSummary { pr_watch: Some(pr_watch(Some(PrOffer::Unknown))), ..base.clone() },
            false
        ));

        // Rule 3: Must be created by an agent and have no human-authored turns.
        assert!(!is_pure_resting_helper(&SessionSummary { from: None, ..base.clone() }, false));
        assert!(!is_pure_resting_helper(&base, true));
    }
}
