//! Team-mode send helpers, mid-session promotion (`Call::StartTeam`), and open-session repository
//! branching detection on [`Host`].

use super::*;

impl Host {
    /// Whether `session` runs in a git repository so teammates can isolate edits in new worktrees.
    pub(crate) fn session_can_branch(&self, session: &SessionSummary) -> bool {
        if session.worktree_branch.as_deref().is_some_and(|b| !b.trim().is_empty()) {
            return true;
        }
        let ids = self.session_project_ids(session);
        if ids.is_empty() {
            return false;
        }
        self.projects.with(|all| all.iter().any(|p| p.repository && ids.contains(&p.id)))
    }

    /// Whether the currently open session runs in a git repository.
    pub(crate) fn open_session_can_branch(&self) -> bool {
        self.open_session().is_some_and(|session| self.session_can_branch(&session))
    }

    /// Consumes the active inline New Session [`TeamDraft`] when starting a new session on a host
    /// that supports team boards.
    pub(super) fn take_new_session_team_draft(&self, starts: bool) -> Option<TeamDraft> {
        if !starts || !self.supports_board.get_untracked() {
            return None;
        }
        let current = self.team_draft.get_untracked();
        if current.enabled {
            self.team_draft.set(TeamDraft::default());
            Some(current)
        } else {
            None
        }
    }

    /// Resolves `team_draft` into either wire `Saying.team` (when the host advertises
    /// `Feature::TeamStart`) or a fallback prompt suffix appended to `text` on older hosts.
    pub(super) fn wire_or_fallback_team(
        &self,
        starts: bool,
        can_branch: bool,
        team_draft: Option<&TeamDraft>,
        text: &mut String,
    ) -> Option<icebow_proto::TeamStart> {
        if !starts {
            return None;
        }
        let team = team_draft?.to_team_start(can_branch);
        if self.supports_team_start.get_untracked() {
            return Some(team);
        }
        let note = fallback_team_prompt(&team, false);
        if text.trim().is_empty() {
            *text = note;
        } else {
            *text = format!("{}\n\n{note}", text.trim_end());
        }
        None
    }

    /// Promotes an existing solo session into a team lead using its current conversation context.
    /// Against hosts supporting `Feature::TeamStart`, uses `Call::StartTeam` so pending approvals
    /// are never dismissed and the team board opens immediately.
    pub(crate) fn promote_to_team(&self, session: &SessionId, team: icebow_proto::TeamStart) -> bool {
        if !untracked(|| self.connected()) {
            self.say(tr("common.host_did_not_hear"));
            return false;
        }
        let state = untracked(|| self.session(session).map(|s| s.state));
        let call = if self.supports_team_start.get_untracked() {
            Call::StartTeam { session: session.clone(), team }
        } else {
            Call::Send(Saying {
                session: Some(session.clone()),
                text: fallback_team_prompt(&team, true),
                ..Saying::default()
            })
        };
        let asked = self.ask(call);
        if !asked {
            self.say(tr("common.host_did_not_hear"));
        } else if state == Some(SessionState::Waiting) {
            self.say(tr("app.sessions_team.team_ready_waiting_for_approval"));
        }
        asked
    }
}

/// Compact fallback instructions used when talking to an older host that supports `board` but does
/// not yet advertise `Feature::TeamStart`.
fn fallback_team_prompt(team: &icebow_proto::TeamStart, promoting: bool) -> String {
    let lead = if promoting {
        "Continue from this session as a team lead using the team board (`board`) and `start_session`."
    } else {
        "Work as a team lead using the team board (`board`) and `start_session`."
    };
    let plan = "Plan tasks on the board and start teammates as needed, with `worktree: \"new\"` for those that edit files \
                in parallel.";
    if team.members.is_empty() {
        return format!("{lead} {plan}");
    }
    let models: Vec<String> = team
        .members
        .iter()
        .map(|m| {
            let who = if !m.agent_name.trim().is_empty() { m.agent_name.trim() } else { m.agent.trim() };
            let mut desc = who.to_owned();
            if let Some(model) = m.model.as_deref().filter(|s| !s.trim().is_empty()) {
                desc.push_str(&format!(" ({model})"));
            }
            if let Some(effort) = m.effort.as_deref().filter(|s| !s.trim().is_empty()) {
                desc.push_str(&format!(" [{effort}]"));
            }
            if let Some(comp) = m.computer.as_deref().filter(|s| !s.trim().is_empty()) {
                desc.push_str(&format!(" on {comp}"));
            }
            if !m.focus.trim().is_empty() {
                desc.push_str(&format!(", for {}", m.focus.trim()));
            }
            desc
        })
        .collect();
    format!(
        "{lead} {plan} Start teammates only with these, each as many times as the work needs: {}. If \
         none of these can take a task, ask the person first.",
        models.join("; ")
    )
}
