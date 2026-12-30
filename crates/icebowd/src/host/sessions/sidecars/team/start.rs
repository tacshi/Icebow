//! Starting a new session in Team mode and promoting an ongoing solo session into a team lead
//! (`Call::StartTeam`), including safe focus splitting, language-neutral task details, and
//! approval-preserving prompt queueing.

use std::{sync::Arc, time::Instant};

use anyhow::{Result, bail};
use icebow_proto::{Item, SessionId, SessionState, StepDetail, StepKind, TeamStart, TeamStartMember, TeamTaskEdit};
use serde_json::{Value, json};

use super::super::super::{QueueMode, Sent, Sessions, recover};
use crate::{
    agent::Ask,
    host::shared::{Change, Screen},
    store::{TeamMut, TeamOp},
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
                let (title, overflow) = Self::split_focus_for_task(focus);
                let details = Self::seeded_task_details(member, overflow);
                let edit = TeamTaskEdit { title: Some(title), details, ..TeamTaskEdit::default() };
                Some(self.edit_task(session, None, &edit)?.task.id)
            } else {
                None
            };
            seeded.push((task_id, member));
        }

        let _ = self.show_team(session);
        let moment = Self::team_start_moment(start);
        if record_moment {
            self.moment(session, &moment);
        }

        let prompt = Self::format_team_start_prompt(&seeded, promoting);
        Ok((prompt, moment))
    }

    /// Promotes an existing solo session into a team lead: marks it planned, seeds explicit focus
    /// tasks onto the board, emits `Frame::Team`, and delivers or queues lead instructions without
    /// ever dismissing an open approval, permission, plan, or question card.
    pub(in crate::host) fn start_team(
        self: &Arc<Self>,
        session: &SessionId,
        team: &TeamStart,
        screen: Screen,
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

        let (team_words, moment) = self.apply_team_start(session, team, true, false)?;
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
            self.ask(session, &asked, Vec::new(), Some(of), None, None).inspect_err(|why| {
                let _ = self.asking.end(session, SessionState::Stopped, &why.to_string());
            })?;
            self.commit_telling(&telling);
            return Ok(Sent { session: session.clone(), turn: Some(turn), held: None });
        }
        let of = self.again(session, Self::team_start_step(moment), 0, release_claim, true)?;
        let turn = self.store().turn(session).map_err(fail_back)?;
        self.ask(session, &asked, Vec::new(), Some(of), None, None).map_err(fail_back)?;
        self.commit_telling(&telling);
        Ok(Sent { session: session.clone(), turn: Some(turn), held: None })
    }

    /// Host timeline sentence for starting or promoting a team, matched by `host.*` in the app's
    /// locale catalogs (`host.started_team_auto` / `host.started_team_members`).
    fn team_start_moment(start: &TeamStart) -> String {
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

    fn team_start_step(moment: &str) -> Item {
        let detail = StepDetail { kind: Some(StepKind::Plan), ..StepDetail::default() };
        Item::Step { text: moment.to_owned(), moment: true, detail: Some(detail) }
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

    /// Splits a teammate focus string into a valid task title (`<= MAX_TASK_TITLE_CHARS`) and
    /// optional full-text overflow for `details`, so long focuses never fail session creation.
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
        let overflow = Self::clamp_utf8_bytes(focus, icebow_proto::MAX_TASK_DETAILS_BYTES).to_owned();
        (title, Some(overflow))
    }

    /// Builds language-neutral task details (proper-noun agent/model/effort/computer metadata plus
    /// any truncated focus overflow), avoiding hard-coded English field labels.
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
        Some(Self::clamp_utf8_bytes(&combined, icebow_proto::MAX_TASK_DETAILS_BYTES).to_owned())
    }

    /// Formats concise, structured instructions appended to the lead agent's turn prompt when the
    /// user starts a session in Team mode or promotes a solo session into a team.
    fn format_team_start_prompt(seeded: &[(Option<u32>, &TeamStartMember)], promoting: bool) -> String {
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
                (None, true) => {
                    " — decide its task on the board first, then hand it over with `start_session`".to_owned()
                }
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
}
