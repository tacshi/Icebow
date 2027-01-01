//! What a move asks of the team of a session that is a member of one. Its lead and the board stay where
//! they are, so the computer those are on is told where the member went, by the one it left: it is the
//! only one that may say so.

use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{Call, HostId, MoveInAct, MovedTeam, NO_POSTS, SessionId, TeamMember};
use serde_json::{Value, json};

use super::Sessions;
use crate::store::MemberGoesOn;

impl Sessions {
    /// The team `session` is a member of, and stays one of as it moves.
    pub(super) fn team_to_keep(&self, session: &SessionId) -> Result<Option<MovedTeam>> {
        let Some(member) = self.query_team_membership(session)?.filter(|member| !member.is_root) else {
            return Ok(None);
        };
        let (host, computer) = match member.root_host {
            Some(host) => {
                let known = self.name_of(&host).or(member.root_computer);
                (host, known.unwrap_or_else(|| "the computer its lead is on".to_owned()))
            }
            None => {
                let own = icebow_link::own_host(self.shared.home());
                (own.context("This computer is not paired with another one.")?, self.own_name())
            }
        };
        Ok(Some(MovedTeam { root: member.root, host, computer }))
    }

    /// Refuses a move of `session` to the computer `to` that its `team` could not follow.
    pub(super) async fn ask_team_to_follow(
        &self,
        session: &SessionId,
        team: &MovedTeam,
        to: &HostId,
        computer: &str,
    ) -> Result<()> {
        let has_it_here = team.host == *to || icebow_link::own_host(self.shared.home()).as_ref() == Some(&team.host);
        if !has_it_here {
            let goes_on = MemberGoesOn { member: session, from: None, to, computer, agent_id: "", agent_name: "" };
            self.team_host_follows(team, &goes_on, false).await.map_err(|why| {
                anyhow!(
                    "The team\u{2019}s board is on {}, which has to know where its teammates are. {why}",
                    team.computer
                )
            })?;
        }
        // What it came here with is told from here, so it does not leave before that.
        if !self.team_heard(session).await {
            bail!(
                "The team\u{2019}s board is on {}, which has not heard yet how its last turn ended. Try again in a \
                 moment.",
                team.computer
            )
        }
        Ok(())
    }

    /// Tells the computer the board of `team` is on that a member is to go on elsewhere, or for `gone`
    /// that it does. Gives whether it has the member there by then.
    async fn team_host_follows(&self, team: &MovedTeam, goes_on: &MemberGoesOn<'_>, gone: bool) -> Result<bool> {
        let act = MoveInAct::TeamFollows {
            root: team.root.clone(),
            to: goes_on.to.clone(),
            computer: goes_on.computer.to_owned(),
            agent_id: goes_on.agent_id.to_owned(),
            agent_name: goes_on.agent_name.to_owned(),
            gone,
        };
        let told = self.ask_team_host(&team.host, Call::MoveIn { session: goes_on.member.clone(), act }).await;
        let told = told.map_err(|why| anyhow!(why.to_string().replace("That computer", &team.computer)))?;
        Ok(told["ok"] == true)
    }

    /// Tells the computer its team is led from that a member goes on at another one. An error says why
    /// that one could not hear it yet.
    pub(super) async fn tell_team_it_goes_on(self: &Arc<Self>, goes_on: MemberGoesOn<'_>) -> Result<()> {
        let Some(team) = self.team_to_keep(goes_on.member)? else { return Ok(()) };
        if team.host == *goes_on.to {
            return Ok(());
        }
        let knows = if icebow_link::own_host(self.shared.home()).as_ref() == Some(&team.host) {
            self.member_goes_on(&team.root, &goes_on)?
        } else {
            self.team_host_follows(&team, &goes_on, true).await?
        };
        if !knows {
            // It went on from there since, or is in the team no more: only the last one it was on says.
            crate::host_log!("{} has {} on another computer already", team.computer, goes_on.member.0);
        }
        Ok(())
    }

    /// Refuses a member of `team` that comes here from the computer `from` and could not reach its team
    /// from here, or that is not one of a team led from here.
    pub(super) fn may_join(&self, session: &SessionId, team: Option<&MovedTeam>, from: &HostId) -> Result<()> {
        let Some(team) = team else { return Ok(()) };
        let home = self.shared.home();
        if icebow_link::own_host(home).as_ref() == Some(&team.host) {
            let members = self.query_team_members(&team.root)?;
            if members.iter().any(|known| known.session == *session && known.remote_host.as_ref() == Some(from)) {
                return Ok(());
            }
            bail!("Its team on {} does not know it on the computer it comes from.", self.own_name())
        }
        if team.host != *from && !icebow_link::paired(&icebow_link::other(home, &team.host)) {
            bail!(
                "{} is not paired with {}, where the team\u{2019}s board is. Pair the two first.",
                self.own_name(),
                team.computer
            )
        }
        Ok(())
    }

    /// The computer a member of a team led from here is on says that it moves, or for `gone` that it did.
    pub(super) fn has_team_follow(
        self: &Arc<Self>,
        root: &SessionId,
        goes_on: &MemberGoesOn<'_>,
        gone: bool,
    ) -> Result<Value> {
        let &MemberGoesOn { member, from, to, computer, .. } = goes_on;
        let home = self.shared.home();
        let comes_here = icebow_link::own_host(home).as_ref() == Some(to);
        if !comes_here && !icebow_link::paired(&icebow_link::other(home, to)) {
            bail!("{} is not paired with {computer}. Pair the two first.", self.own_name())
        }
        if gone && !comes_here {
            let named = self.name_of(to).unwrap_or_else(|| computer.to_owned());
            let goes_on = MemberGoesOn { computer: &named, ..*goes_on };
            return Ok(json!({ "ok": self.member_goes_on(root, &goes_on)? }));
        }
        let members = self.query_team_members(root)?;
        let known = members.iter().find(|known| known.session == *member);
        if gone {
            return Ok(json!({ "ok": known.is_some_and(|known| known.remote_host.is_none()) }));
        }
        let Some(known) = known else { bail!("It is not a teammate there, as far as {} knows.", self.own_name()) };
        if known.remote_host.as_ref() != from {
            let on = known.remote_host.as_ref().and_then(|on| self.name_of(on));
            bail!(
                "That still has it on {}, and hears soon where it is now. Try again in a moment.",
                on.unwrap_or_else(|| self.own_name())
            )
        }
        Ok(json!({ "ok": true }))
    }

    /// The teammate `member` of the team that `lead` leads, for it to have move. A session beside another
    /// moves none, whatever else it may do and whomever it started.
    pub(in crate::host) fn teammate_to_move(&self, lead: &SessionId, member: &SessionId) -> Result<TeamMember> {
        if self.store().summary(lead)?.is_some_and(|known| known.role.is_some()) {
            bail!("A session beside another moves no teammates. Ask the lead of the team to.")
        }
        match self.query_team_membership(lead)? {
            Some(team) if team.is_root => {}
            Some(team) => bail!("Only the lead of your team, {}, moves its teammates.", team.root.0),
            None => bail!("Only the lead of a team moves sessions, and only its teammates. This session leads none."),
        }
        if member == lead {
            bail!("You lead this team, so you stay on the computer its board is on. Only your teammates move.")
        }
        let team = self.query_team_snapshot(lead, NO_POSTS)?;
        let known = team.and_then(|team| team.members.into_iter().find(|known| known.session == *member));
        known.with_context(|| {
            format!("{} is no teammate of yours. The `board` tool lists those you have, with their ids.", member.0)
        })
    }
}
