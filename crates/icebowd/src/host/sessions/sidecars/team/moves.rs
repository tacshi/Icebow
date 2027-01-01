//! Members that go on at another computer, or come back from one, as their team here has it.

use std::{
    sync::{Arc, PoisonError},
    time::Duration,
};

use anyhow::Result;
use icebow_proto::{SessionId, SessionSummary, is_stopped_to_go_on};

use super::{super::super::Sessions, EndedTurn};
use crate::{
    host::shared::Change,
    store::{MemberGoesOn, TeamMut, TeamOp},
};

/// How long until the computer a team is led from is told again that a member came, at first and at most.
const TELLS_AGAIN: (Duration, Duration) = (Duration::from_secs(1), Duration::from_secs(60));

impl Sessions {
    /// Has the team of `root`, led from here, know a member where it goes on, and wakes it there with
    /// what it did not get on the way. Says whether that is where it is known to be.
    pub(in crate::host::sessions) fn member_goes_on(
        self: &Arc<Self>,
        root: &SessionId,
        goes_on: &MemberGoesOn<'_>,
    ) -> Result<bool> {
        let max_wakes = self.setup.team_max_wakes();
        let knows = self.store().team_mutate(TeamOp::MemberGoesOn { root, goes_on, max_wakes })?;
        let TeamMut::MaybeUpdated(Some((team, event))) = knows else { return Ok(false) };
        if let Some(event) = event {
            self.tell(Change::Shell(event));
        }
        self.tell(Change::Team(Box::new(team)));
        let (this, member) = (Arc::clone(self), goes_on.member.clone());
        tokio::spawn(async move { this.wake_again(&member).await });
        Ok(true)
    }

    /// How the last turn of `known` ended, for it to take along, if the computer its team is led from did
    /// not hear that yet. Its team is told of that here and now if nobody saw it end before.
    pub(in crate::host::sessions) fn owes_report(self: &Arc<Self>, known: &SessionSummary) -> Option<String> {
        self.refresh_local_team_member(known);
        if let Some(sync) = self.sync_remote_member(known) {
            tokio::spawn(sync);
        }
        let heard =
            self.team_unheard.lock().unwrap_or_else(PoisonError::into_inner).get(&known.id) != Some(&known.turns);
        if heard {
            return None;
        }
        let member = self.query_team_membership(&known.id).ok().flatten()?;
        serde_json::to_string(&self.how_it_ended(&member, known)?).ok()
    }

    /// What `session` came here with that its team is still to hear: as it is kept, and what it says.
    pub(super) fn owed(&self, session: &SessionId) -> Option<(String, EndedTurn)> {
        let kept = self.store().owed(session).ok().flatten()?;
        let ended = serde_json::from_str(&kept).ok()?;
        Some((kept, ended))
    }

    /// Whether the computer the team of `session` is led from heard what that came here with, which it is
    /// told once more if not.
    pub(in crate::host::sessions) async fn team_heard(&self, session: &SessionId) -> bool {
        match self.owed(session).and_then(|_| self.remote_sync(session, None, false)) {
            Some(told) => told.await,
            None => true,
        }
    }

    /// Has a session that came here go on as the member of a team it was, if it was one. What it did
    /// before it came was reported from there, but for a turn that is to go on here and what it is owed.
    pub(in crate::host::sessions) fn join_team_here(self: &Arc<Self>, known: &SessionSummary) {
        let to_come = is_stopped_to_go_on(&known.says) || self.owed(&known.id).is_some();
        self.returns.claim(&known.id, known.turns.saturating_sub(u64::from(to_come)));
        self.catches_up_with_team(&known.id);
    }

    /// Goes on telling the team of a session that came here before a restart what it is owed, if anything.
    pub(in crate::host::sessions) fn tell_what_is_owed(self: &Arc<Self>, session: &SessionId) {
        if self.owed(session).is_some() {
            self.catches_up_with_team(session);
        }
    }

    /// Has the team of a session that came here know it here and hear what it is owed, until it did.
    fn catches_up_with_team(self: &Arc<Self>, session: &SessionId) {
        let Ok(Some(member)) = self.query_team_membership(session) else { return };
        let owed = self.owed(session);
        // The computer it left may have told of that as well.
        let is_news = owed.as_ref().is_some_and(|(_, ended)| self.returns.claim(session, ended.report.turn));
        let session = session.clone();
        if member.root_host.is_none() {
            let (this, Some((kept, ended))) = (Arc::clone(self), owed) else { return };
            tokio::spawn(async move {
                let told = if is_news { this.log_and_tell(&member.root, member.parent, ended).await } else { Ok(()) };
                if let Err(why) = told.and_then(|()| this.store().is_heard(&session, &kept)) {
                    crate::host_log!("the report of a turn of {} failed: {why:#}", session.0);
                }
            });
            return;
        }
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            // The computer it left says so first, which may take that one a while.
            let mut pause = TELLS_AGAIN.0;
            loop {
                let Some(this) = weak.upgrade() else { return };
                if this.store().is_no_copy(&session).is_err() {
                    return;
                }
                let Some(told) = this.remote_sync(&session, None, false) else { return };
                drop(this);
                if told.await {
                    return;
                }
                tokio::time::sleep(pause).await;
                pause = (pause * 2).min(TELLS_AGAIN.1);
            }
        });
    }
}
