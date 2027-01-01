//! Starting a new session in Team mode and promoting an ongoing solo session into a team lead
//! (`Call::StartTeam`), including the models the person lets it use and approval-preserving prompt
//! queueing.

use std::{collections::HashSet, sync::Arc, time::Instant};

use anyhow::{Result, bail};
use icebow_proto::{
    Call, Item, NO_POSTS, SessionId, SessionState, StepDetail, StepKind, TeamStart, TeamStartMember, find_provider,
};
use serde_json::{Value, json};

use super::super::super::{QueueMode, Sent, Sessions, recover};
use crate::{
    agent::Ask,
    host::shared::{Change, Screen},
    store::{TeamInfo, TeamMut, TeamOp, TeamQuery},
};

impl Sessions {
    /// Checks that `session` is eligible to lead or start a team (not already a child member).
    fn validate_team_start(&self, session: &SessionId) -> Result<()> {
        if let Some(member) = self.query_team_membership(session)?
            && (!member.is_root || member.root_host.is_some())
        {
            bail!("This session is already a member of another team.");
        }
        Ok(())
    }

    /// Canonical provider IDs explicitly chosen by the person in `start.members`, resolved against
    /// this host's known providers and the built-in agent catalog so aliases like `"codex"` normalize
    /// to `"codex-acp"` even when installed only on paired computers.
    fn canonical_allowed_agents(&self, start: &TeamStart) -> Vec<String> {
        let known = self.setup.settings().agents;
        let resolve_one = |raw: &str| -> String {
            find_provider(&known, raw, |a| (&a.id, &a.name))
                .map(|a| a.id.clone())
                .or_else(|| crate::agent::KnownAgent::canonical_id(raw).map(str::to_owned))
                .unwrap_or_else(|| raw.to_owned())
        };
        let mut allowed: Vec<String> = Vec::new();
        for member in &start.members {
            let raw_id = member.agent.trim();
            let raw_name = member.agent_name.trim();
            let canonical = if !raw_id.is_empty() {
                resolve_one(raw_id)
            } else if !raw_name.is_empty() {
                resolve_one(raw_name)
            } else {
                continue;
            };
            if !allowed.iter().any(|existing| existing.eq_ignore_ascii_case(&canonical)) {
                allowed.push(canonical);
            }
        }
        allowed
    }

    /// Local provider IDs explicitly allowed for `session`'s team.
    pub(super) fn query_team_allowed_agents(&self, session: &SessionId) -> Result<Vec<String>> {
        match self.store().team_query(TeamQuery::AllowedAgents(session))? {
            TeamInfo::AllowedAgents(agents) => Ok(agents),
            _ => Ok(Vec::new()),
        }
    }

    /// Provider IDs explicitly allowed by the person for `session`'s team, consulting the team's
    /// root computer when `session` is a remote member.
    pub(in crate::host) async fn team_allowed_agents_async(self: &Arc<Self>, session: &SessionId) -> HashSet<String> {
        let Ok(Some(member)) = self.query_team_membership(session) else {
            return HashSet::new();
        };
        if let Some(root_host) = member.root_host {
            let Ok(val) =
                self.ask_team_host(&root_host, Call::TeamRead { session: member.root, since_post: NO_POSTS }).await
            else {
                return HashSet::new();
            };
            return val["allowed_agents"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
        }
        self.query_team_allowed_agents(&member.root).unwrap_or_default().into_iter().collect()
    }

    /// Initializes or promotes `session` as an explicit team lead, emits the updated `Frame::Team`,
    /// and returns `(lead_instructions, localized_moment_text)`.
    ///
    /// Security invariant: `team_allowed_agents` is ONLY persisted when `from_user` is `true` so
    /// agents can never self-grant access to globally `ManualOnly` providers.
    pub(in crate::host::sessions) fn apply_team_start(
        &self,
        session: &SessionId,
        start: &TeamStart,
        promoting: bool,
        record_moment: bool,
        from_user: bool,
    ) -> Result<(String, String)> {
        self.validate_team_start(session)?;
        if let TeamMut::Ensured(Some(ev)) = self.store().team_mutate(TeamOp::MarkPlanned(session))? {
            self.shared.tell(Change::Shell(ev));
        }
        if from_user {
            let allowed = self.canonical_allowed_agents(start);
            self.store().team_mutate(TeamOp::SetAllowedAgents { root: session, agents: &allowed })?;
        }

        let _ = self.show_team(session);
        let moment = Self::team_start_moment(start);
        if record_moment {
            self.moment(session, &moment);
        }

        let prompt = Self::format_team_start_prompt(start, promoting);
        Ok((prompt, moment))
    }

    /// Promotes an existing solo session into a team lead: marks it planned, emits `Frame::Team`, and
    /// delivers or queues lead instructions without ever dismissing an open approval, permission,
    /// plan, or question card.
    pub(in crate::host) fn start_team(
        self: &Arc<Self>,
        session: &SessionId,
        team: &TeamStart,
        screen: Screen,
    ) -> Result<Sent> {
        self.start_team_with_origin(session, team, screen, true)
    }

    pub(in crate::host::sessions) fn start_team_with_origin(
        self: &Arc<Self>,
        session: &SessionId,
        team: &TeamStart,
        screen: Screen,
        from_user: bool,
    ) -> Result<Sent> {
        let summary =
            self.store().summary(session)?.ok_or_else(|| anyhow::anyhow!("That session is no longer on this host."))?;
        if summary.archived {
            bail!("Bring this session back before starting a team in it.");
        }
        self.store().stays_here(session)?;
        if summary.role.is_some() {
            bail!("Sidecar sessions cannot lead a team.");
        }
        self.validate_team_start(session)?;
        self.forget_recovery(session);
        self.reset_team_wakes_on_user_message(session);

        let (team_words, moment) = self.apply_team_start(session, team, true, false, from_user)?;
        let waiting = self.asking.dismiss_shown(session).is_some() || summary.state == SessionState::Waiting;
        if waiting {
            if let Some(held) = self.hold_team_prompt(session, &moment, &team_words, screen)? {
                return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
            }
        } else if self.steering(session).is_none()
            && let Some(held) = self.hold_team_prompt(session, &moment, &team_words, screen)?
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held) });
        }
        self.run_team_prompt(session, &team_words, &moment, QueueMode::Live)
    }

    fn hold_team_prompt(
        &self,
        session: &SessionId,
        moment: &str,
        prompt: &str,
        screen: Screen,
    ) -> Result<Option<String>> {
        let sent = json!({
            "own": screen == Screen::Own,
            "origin_plugin": Value::Null,
            "automated": false,
            "team_prompt": prompt,
            "team_moment": moment,
        });
        let Some((held, event)) = self.store().hold(session, moment, sent)? else { return Ok(None) };
        self.tell(Change::Shell(event));
        Ok(Some(held))
    }

    pub(in crate::host::sessions) fn try_run_held_team_prompt(
        self: &Arc<Self>,
        session: &SessionId,
        sent: &Value,
        queue: QueueMode<'_, '_>,
    ) -> Option<Result<Sent>> {
        let prompt = sent["team_prompt"].as_str()?;
        let moment = sent["team_moment"].as_str().unwrap_or("Started team (Auto)");
        Some(self.run_team_prompt(session, prompt, moment, queue))
    }

    fn run_team_prompt(
        self: &Arc<Self>,
        session: &SessionId,
        prompt: &str,
        moment: &str,
        queue: QueueMode<'_, '_>,
    ) -> Result<Sent> {
        let is_release = matches!(queue, QueueMode::Release(_));
        let steering = (!is_release).then(|| self.steering(session)).flatten();
        if let QueueMode::Steer(held) = queue
            && steering.is_none()
        {
            return Ok(Sent { session: session.clone(), turn: None, held: Some(held.to_owned()) });
        }
        let (release_claim, steer_held_id) = match queue {
            QueueMode::Live => (None, None),
            QueueMode::Release(claim) => (Some(claim), None),
            QueueMode::Steer(held) => (None, Some(held)),
        };
        let fail_back = |why: anyhow::Error| -> anyhow::Error {
            if steering.is_none() && !is_release {
                let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
            }
            why
        };
        let telling = self.tell_followup(session, None, prompt).map_err(fail_back)?;
        let asked = telling.asked.clone();
        if let Some(turn) = steering {
            if !self.steered(session, Self::team_start_step(moment), 0, steer_held_id)? {
                return Ok(Sent { session: session.clone(), turn: None, held: steer_held_id.map(str::to_owned) });
            }
            let steered = {
                let mut live_map = self.live();
                if let Some(live) = live_map.get_mut(session) {
                    let now = Instant::now();
                    let now_ms = recover::now_ms();
                    live.quiet.snooze_until = None;
                    live.quiet.pending_check_in = None;
                    live.quiet.pending_steer = Some((now, now_ms));
                    live.last_progress = now;
                    if live.asks.send(Ask::Steer { turn, text: asked.clone(), files: Vec::new() }).is_ok() {
                        true
                    } else {
                        live.quiet.pending_steer = None;
                        false
                    }
                } else {
                    false
                }
            };
            if steered {
                self.commit_telling(&telling);
                return Ok(Sent { session: session.clone(), turn: Some(turn), held: None });
            }
            // The live agent closed before the steer reached it; open a fresh turn instead.
            let of = self.again(session, Self::team_start_step(moment), 0, None, true)?;
            let turn = self.store().turn(session).inspect_err(|why| {
                let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
            })?;
            self.ask_of_our_own(session, &asked, Some(of)).inspect_err(|why| {
                let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
            })?;
            self.commit_telling(&telling);
            return Ok(Sent { session: session.clone(), turn: Some(turn), held: None });
        }
        let of = self.again(session, Self::team_start_step(moment), 0, release_claim, true)?;
        let turn = self.store().turn(session).map_err(fail_back)?;
        self.ask_of_our_own(session, &asked, Some(of)).map_err(fail_back)?;
        self.commit_telling(&telling);
        Ok(Sent { session: session.clone(), turn: Some(turn), held: None })
    }

    /// Host timeline sentence for starting or promoting a team, matched by `host.*` in the app's
    /// locale catalogs (`host.started_team_auto` / `host.started_team_members`).
    fn team_start_moment(start: &TeamStart) -> String {
        let mut names: Vec<&str> = Vec::new();
        for member in &start.members {
            // One agent may be there with several models.
            if let Some(name) = Self::offered_name(member)
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
        if names.is_empty() {
            "Started team (Auto)".to_owned()
        } else {
            format!("Started team \u{00b7} {}", names.join(", "))
        }
    }

    fn team_start_step(moment: &str) -> Item {
        let detail = StepDetail { kind: Some(StepKind::Plan), ..StepDetail::default() };
        Item::Step { text: moment.to_owned(), moment: true, detail: Some(detail) }
    }

    /// What to call what `member` offers: its agent, or else its model. One with neither says nothing
    /// about what to start.
    fn offered_name(member: &TeamStartMember) -> Option<&str> {
        let model = member.model.as_deref().unwrap_or_default();
        [member.agent_name.as_str(), member.agent.as_str(), model]
            .into_iter()
            .map(str::trim)
            .find(|name| !name.is_empty())
    }

    /// Instructions appended to the lead agent's turn prompt when the user starts a session in Team
    /// mode or promotes a solo session into a team.
    fn format_team_start_prompt(start: &TeamStart, promoting: bool) -> String {
        let intro = if promoting {
            "Team mode enabled on this session: continue as the team lead using the context already gathered here."
        } else {
            "Team mode: you are the team lead for this request."
        };
        let plan = format!(
            "{intro} Inspect what is needed and break large efforts into small, focused, independent tasks on the \
             shared team `board` (`action: \"task\"`) instead of giant monolithic tasks that stall the team. Follow \
             the full board workflow (`todo` \u{2192} `doing` \u{2192} `review` \u{2192} `done`), check \
             `list_computers` and distribute parallel tasks across every available paired computer (local and remote, \
             passing `task` and `worktree: \"new\"` whenever teammates edit files in parallel), and pipeline reviews \
             immediately: as soon as any independent task enters `review`, assign a reviewer right away with \
             `start_session(task: ...)` directly on that task (do not create separate review tasks) without waiting \
             for unrelated `doing` tasks, and keep `after` dependencies accurate whenever work bounces back so \
             downstream tasks do not appear falsely ready in `todo`. Coordinate findings on the `board` and \
             synthesize the final result."
        );
        let offered = start.members.iter().filter(|member| Self::offered_name(member).is_some());
        let models: Vec<String> = offered.map(Self::model_line).collect();
        if models.is_empty() {
            return plan;
        }
        format!(
            "{plan}\n\nThe person chose what teammates may run on. Start them only with these, passing the values as \
             written; use each for as many teammates as the work needs, several at once if that helps, or for none:\n\
             {}\nIf none of these can take a task, ask the person before using anything else.",
            models.join("\n")
        )
    }

    /// One model the lead may start teammates with: the `start_session` arguments, and what the
    /// person said to use it for.
    fn model_line(member: &TeamStartMember) -> String {
        let (id, name) = (member.agent.trim(), member.agent_name.trim());
        let mut parts = Vec::new();
        match (id, name) {
            ("", "") => {}
            ("", agent) | (agent, "") => parts.push(format!("agent `{agent}`")),
            (id, name) if id == name => parts.push(format!("agent `{id}`")),
            (id, name) => parts.push(format!("agent `{id}` ({name})")),
        }
        for (argument, value) in [("model", &member.model), ("effort", &member.effort), ("computer", &member.computer)]
        {
            if let Some(value) = value.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
                parts.push(format!("{argument} `{value}`"));
            }
        }
        let focus = member.focus.trim();
        let used_for = if focus.is_empty() { String::new() } else { format!(" \u{2014} use it for: {focus}") };
        format!("- {}{used_for}", parts.join(", "))
    }
}
