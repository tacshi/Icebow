//! How many sessions of a team are at work at once: as many as Settings say, counting those that are
//! about to start, as each may wait for the person's answer first.

use anyhow::{Context, Result, bail};
use icebow_proto::{Call, NO_POSTS, SessionId};
use serde_json::Value;

use crate::{
    host::{sessions::Sessions, shared::Tallied},
    store::{TeamInfo, TeamQuery},
};

impl Sessions {
    /// Keeps a place for one more session in the team of `session` until that has joined it, or
    /// refuses it if all are taken. Of a team rooted on another computer only that one knows, which
    /// [`Self::check_team_place`] asks.
    pub(in crate::host) fn take_team_place(&self, session: &SessionId) -> Result<Tallied> {
        let member = self.query_team_membership(session)?;
        let is_elsewhere = member.as_ref().is_some_and(|member| member.root_host.is_some());
        let place = self.team_places.hold(&member.map_or_else(|| session.clone(), |member| member.root));
        if is_elsewhere {
            return Ok(place);
        }
        let live = match self.store().team_query(TeamQuery::LiveCount(session))? {
            TeamInfo::Count(live) => live,
            _ => 0,
        };
        Self::has_room(live + place.before(), self.setup.team_max_live() as usize)?;
        Ok(place)
    }

    /// Whether the team of `session` has room on the computer it is rooted on, if that is another, for
    /// the one that has `place` here. Of two that come for the last room, the first has it.
    pub(in crate::host) async fn check_team_place(&self, session: &SessionId, place: &Tallied) -> Result<()> {
        let Some(member) = self.query_team_membership(session)? else { return Ok(()) };
        let Some(root_host) = member.root_host else { return Ok(()) };
        let read = self
            .ask_team_host(&root_host, Call::TeamRead { session: member.root, since_post: NO_POSTS })
            .await
            .context("Could not reach the team's root computer to verify the team live-session limit.")?;
        Self::has_room_there(&read, place.before(), self.setup.team_max_live())
    }

    /// Refuses one more session where `taken` of the `most` are at work or about to start.
    fn has_room(taken: usize, most: usize) -> Result<()> {
        if taken >= most {
            bail!(
                "Team live session limit reached ({taken}/{most}). Wait for a running session to finish or raise the \
                 team live session limit in Settings."
            );
        }
        Ok(())
    }

    /// Refuses one more session in the team `read` on its root's computer, with `starting` others on
    /// their way from here. An older host does not say how many it has at work, nor how many it allows.
    pub(super) fn has_room_there(read: &Value, starting: usize, most_here: u32) -> Result<()> {
        let most = read["max_live"].as_u64().unwrap_or(u64::from(most_here)) as usize;
        let live = match (read["live_count"].as_u64(), read["team"]["members"].as_array()) {
            (Some(live), _) => live as usize,
            (None, Some(members)) => members
                .iter()
                .filter(|member| matches!(member["state"].as_str(), Some("starting" | "working" | "needs_you")))
                .count(),
            (None, None) => 0,
        };
        Self::has_room(live + starting, most)
    }
}
