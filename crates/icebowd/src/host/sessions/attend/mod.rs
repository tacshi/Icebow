//! Running a live agent for a session: forwarding turns and steers, monitoring quiet turns and
//! periodic diff snapshots, and applying each update (`Did`) the agent reports.

mod brief;
mod owed;
mod seats;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use icebow_proto::{Item, SessionId, SessionState, StepStatus, Task, TaskState};
use tokio::sync::mpsc;

pub(super) use self::owed::told_first;
use super::{Busy, Sessions, recover};
use crate::{
    agent::{self, Ask, Did, Start},
    attached, files,
    host::{
        asking::{Answer, Ended},
        git::pr_links::TurnPrTracker,
        results,
        shared::Change,
    },
};

pub(super) use seats::Seats;

/// How often, at most, a working agent's projects are compared again to show what it changed: each
/// look records the whole working tree, too slow in a large one to take at every step.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

impl Sessions {
    pub(super) async fn attend(
        self: &Arc<Self>,
        session: &SessionId,
        id: u64,
        command: Option<Vec<String>>,
        start: Start,
        mut asked: mpsc::UnboundedReceiver<Ask>,
    ) {
        let browser = start.browser.clone();
        let (to_agent, asks) = mpsc::unbounded_channel();
        let mut to_agent = Some(to_agent);
        let (reports, mut reported) = mpsc::unbounded_channel();
        let report = move |turn: u64, did: Did| drop(reports.send((turn, did)));
        let agent = agent::run(command, self.pace, start, asks, report);
        tokio::pin!(agent);
        let (mut there, mut open) = (true, true);
        // The turn whose agent moved on since its files were last looked at: they are looked at
        // again a while after, so what it changed shows while it works, not only once it ends.
        let mut stepped: Option<u64> = None;
        let mut active_origin: Option<String> = None;
        let mut active_origin_meta: Option<serde_json::Value> = None;
        let mut out_task: Option<tokio::task::JoinHandle<()>> = None;
        let mut pr_tracker = TurnPrTracker::default();
        let mut looks = tokio::time::interval(LOOK_AGAIN);
        looks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // A turn that goes quiet asks the person whether to keep waiting, check in, restart, or
        // stop: Icebow neither prompts the agent nor kills live work by itself.
        let (stall_after, mut watch) = (self.stall_after(), recover::Watch::default());
        let mut warning_shown = false;
        let mut checks = tokio::time::interval(recover::STALL_CHECK);
        checks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                () = &mut agent, if there => there = false,
                _ = checks.tick(), if stall_after.is_some() && watch.is_active() => {
                    let (can_nudge, snooze_until, pending_quiet_action) = {
                        let mut live_map = self.live();
                        if let Some(live) = live_map.get_mut(session).filter(|l| l.id == id) {
                            live.last_progress = Instant::now();
                            (
                                live.steers,
                                live.quiet.snooze_until.take(),
                                live.quiet.pending_check_in.is_some() || live.quiet.pending_steer.is_some(),
                            )
                        } else {
                            (false, None, false)
                        }
                    };
                    if let Some(until) = snooze_until {
                        watch.snooze_until(until);
                        warning_shown = false;
                    }
                    if pending_quiet_action {
                        warning_shown = false;
                        continue;
                    }
                    let has_fg_tool = watch.has_foreground_tool();
                    let has_pending_steer = watch.has_pending_steer();
                    if self.turn_waits_or_works(session, id, has_fg_tool, has_pending_steer) {
                        watch.touch();
                        if warning_shown {
                            self.keep_stall_warning(session, None);
                            warning_shown = false;
                        }
                    } else {
                        let now = Instant::now();
                        match watch.evaluate(now, can_nudge) {
                            recover::WatchState::Active => {
                                if warning_shown {
                                    self.keep_stall_warning(session, None);
                                    warning_shown = false;
                                }
                            }
                            recover::WatchState::Warn(warning) => {
                                self.keep_stall_warning(session, Some(&warning));
                                warning_shown = true;
                            }
                        }
                    }
                }
                _ = looks.tick(), if stepped.is_some() => {
                    if let Some(turn) = stepped.take()
                        && self.live().get(session).is_some_and(|live| live.id == id && live.turn == turn)
                    {
                        self.keep_after(session, turn, false).await;
                    }
                }
                ask = asked.recv(), if there && open => match ask {
                    Some(Ask::Turn { turn, of, text, files, chosen, origin_plugin, origin_meta }) => {
                        watch.began(turn);
                        if let Some(live) = self.live().get_mut(session).filter(|l| l.id == id) {
                            live.quiet = recover::QuietControl::default();
                        }
                        let continues = turn > 1 && of.is_none();
                        pr_tracker.began(continues);
                        if warning_shown {
                            self.keep_stall_warning(session, None);
                            warning_shown = false;
                        }
                        self.touch_live_progress(session, id);
                        active_origin = origin_plugin;
                        active_origin_meta = origin_meta.map(|meta| *meta);
                        self.keep_before(session, turn, of, continues).await;
                        let text = self
                            .plugin_before_turn(
                                session,
                                turn,
                                text,
                                active_origin.as_deref(),
                                active_origin_meta.as_ref(),
                            )
                            .await;
                        self.touch_live_progress(session, id);
                        if let Some(to) = &to_agent {
                            let _ = to.send(Ask::Turn {
                                turn,
                                of,
                                text,
                                files,
                                chosen,
                                origin_plugin: active_origin.clone(),
                                origin_meta: active_origin_meta.clone().map(Box::new),
                            });
                        }
                    }
                    Some(Ask::Compact { turn, compaction_id, instructions, mode, chosen }) => {
                        let instructions = self.plugin_before_compact(session, mode, instructions).await;
                        if let Some(to) = &to_agent {
                            let _ = to.send(Ask::Compact { turn, compaction_id, instructions, mode, chosen });
                        }
                    }
                    Some(Ask::Steer { turn, text, files }) => {
                        let (check_in_at, steer_at) = self
                            .live()
                            .get_mut(session)
                            .filter(|live| live.id == id)
                            .map(|live| (live.quiet.pending_check_in.take(), live.quiet.pending_steer.take()))
                            .unwrap_or((None, None));
                        if let Some(at) = check_in_at {
                            watch.mark_check_in(at);
                            warning_shown = false;
                        } else {
                            match steer_at {
                                Some((at, at_ms)) => watch.steered_at(at, at_ms),
                                None => watch.steered(),
                            }
                            if warning_shown {
                                self.keep_stall_warning(session, None);
                                warning_shown = false;
                            }
                        }
                        if let Some(to) = &to_agent {
                            let _ = to.send(Ask::Steer { turn, text, files });
                        }
                    }
                    Some(other) => {
                        if let Some(to) = &to_agent {
                            let _ = to.send(other);
                        }
                    }
                    None => (open, to_agent) = (false, None),
                },
                report = reported.recv() => match report {
                    Some((turn, did)) => {
                        let asked_any = matches!(
                            did,
                            Did::Asked(_)
                                | Did::Allowed(_)
                                | Did::AllowPluginTool { .. }
                                | Did::AllowedWhilePlanning
                                | Did::ApprovedPreviewEval
                                | Did::Rewound { .. }
                                | Did::Used(_)
                                | Did::Steers(_)
                        );
                        let current =
                            self.live().get(session).is_some_and(|live| live.id == id && (live.turn == turn || asked_any));
                        if !current {
                            continue;
                        }
                        watch.heard(&did);
                        if matches!(did, Did::Heartbeat) {
                            if warning_shown {
                                self.keep_stall_warning(session, None);
                                warning_shown = false;
                            }
                            continue;
                        }
                        let metadata_only = matches!(
                            did,
                            Did::Steers(_)
                                | Did::Offers(_)
                                | Did::Commands(_)
                                | Did::AgentSession(_)
                                | Did::BeforeWaits(_)
                                | Did::ToldProjects { .. }
                                | Did::Named(_)
                                | Did::Forks(_)
                                | Did::Replayed(_)
                                | Did::Next(_)
                                | Did::Allowed(_)
                                | Did::AllowPluginTool { .. }
                                | Did::AllowedWhilePlanning
                                | Did::ApprovedPreviewEval
                                | Did::Used(_)
                        );
                        if warning_shown && !metadata_only {
                            self.keep_stall_warning(session, None);
                            warning_shown = false;
                        }
                        let ended = matches!(did, Did::Finished(_) | Did::Stopped | Did::Out { .. } | Did::Failed { .. });
                        let finished = matches!(did, Did::Finished(_));
                        match &did {
                            Did::Finished(text) | Did::Said(text) => {
                                pr_tracker.note_mentioned(self.forge.pulls_in(text));
                            }
                            Did::Step { detail: Some(detail), .. } => {
                                let cwd = detail.cwd.as_deref().and_then(|c| pr_tracker.note_cwd(c));
                                if scans_step_for_prs(detail)
                                    && let Some(output) = detail.output.as_deref()
                                {
                                    let pulls = self.forge.pulls_in(output);
                                    if detail.command.as_deref().is_some_and(files::is_pr_create_command) {
                                        let strict_age = pulls.len() > 1;
                                        for pull in pr_tracker.take_new_created(pulls.clone()) {
                                            self.ci.link_created_pr(
                                                session,
                                                pull,
                                                cwd.clone(),
                                                pr_tracker.started_ms(),
                                                strict_age,
                                            );
                                        }
                                    }
                                    pr_tracker.note_mentioned(pulls);
                                }
                            }
                            _ => {}
                        }
                        let pushes = if ended {
                            stepped = None;
                            self.keep_after(session, turn, true).await
                        } else if matches!(did, Did::CompactionDone { .. }) {
                            stepped = None;
                            Vec::new()
                        } else {
                            if did.is_work() {
                                stepped = Some(turn);
                            }
                            Vec::new()
                        };
                        // A true self-woken (`OnItsOwn`) turn begins after the previous turn has
                        // already ended (`active_origin` cleared), so clear the persisted session
                        // origin too so self-woken `session.asked` hooks never inherit a prior
                        // plugin channel's routing metadata.
                        if matches!(did, Did::Woke(_)) && active_origin.is_none() {
                            self.plugins.set_session_turn_origin(session, None, None, None);
                        }
                        // A file handed over is offered as it lands, while the turn goes on, not
                        // only once it ends: looked for as the agent moves on, not as it writes.
                        if !matches!(did, Did::Saying(_))
                            && let Some(files) = self.results.look_handed(session)
                        {
                            self.plugin_file_handed(
                                session,
                                files,
                                active_origin.as_deref(),
                                active_origin_meta.as_ref(),
                            );
                        }
                        if let Some(task) = self.did(session, id, turn, did) {
                            out_task = Some(task);
                        }
                        if ended {
                            if let Some(browser) = &browser {
                                browser.close().await;
                                self.activity.refresh_now();
                            }
                            let (mentioned_prs, step_cwds, turn_started_ms) = pr_tracker.take_turn_end();
                            self.ci.turn_ended(session, pushes, mentioned_prs, step_cwds, turn_started_ms);
                            self.landings.turn_ended();
                            self.plugin_turn_ended(
                                session,
                                turn,
                                finished,
                                active_origin.as_deref(),
                                active_origin_meta.as_ref(),
                            );
                            active_origin = None;
                            active_origin_meta = None;
                        }
                    }
                    None => break,
                },
            }
        }
        if let Some(task) = out_task {
            let _ = task.await;
        }
    }

    pub(super) fn did(
        self: &Arc<Self>,
        session: &SessionId,
        agent: u64,
        turn: u64,
        did: Did,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let asked = matches!(
            did,
            Did::Asked(_)
                | Did::Allowed(_)
                | Did::AllowPluginTool { .. }
                | Did::AllowedWhilePlanning
                | Did::ApprovedPreviewEval
                | Did::Rewound { .. }
                | Did::Used(_)
                | Did::Steers(_)
        );
        if !self.live().get(session).is_some_and(|live| live.id == agent && (live.turn == turn || asked)) {
            return None;
        }
        if matches!(
            did,
            Did::Finished(_) | Did::CompactionDone { .. } | Did::Stopped | Did::Out { .. } | Did::Failed { .. }
        ) {
            self.busy(session, |busy| *busy = Busy::default());
        }
        let outcome = match did {
            Did::Step { text, detail, update } => {
                let is_in_place_update = update && detail.as_ref().is_some_and(|d| !d.id.is_empty());
                let says = (!update).then_some(text.as_str());
                let item = Item::Step { text: text.clone(), moment: false, detail };
                if is_in_place_update { self.record_any(session, item) } else { self.record(session, item, says) }
            }
            Did::Moment(text) => self.record(session, Item::Step { text, moment: true, detail: None }, None),
            Did::Said(text) => {
                let text = self.pictures_kept(session, &text);
                let says = Some(agent::opening(&text)).filter(|says| !says.is_empty());
                self.record(session, Item::Note { text }, says.as_deref())
            }
            Did::Picture(picture) => self.put_picture(session, picture),
            Did::Todos(items) => self.record(session, Item::Todos { items }, None),
            Did::Proposal(text) => self.record(session, Item::Proposal { text }, None),
            Did::Planned { request, option } => self.put_plan(session, request, option),
            Did::AgentSession(id) => self.store().keep_agent_session(session, &id),
            Did::BeforeWaits(waits) => self.store().keep_before_waits(session, waits),
            Did::ToldProjects { folders, afresh } => self.store().keep_told_projects(session, &folders, afresh),
            Did::Allowed(allowed) => self.store().keep_allowed(session, &allowed),
            Did::AllowPluginTool { plugin, tool } => {
                let res = self.plugins.set_tool_auto_allow(&plugin, &tool, true).map(|_| ());
                if res.is_ok() {
                    self.tell(Change::Settings);
                }
                res
            }
            Did::AllowedWhilePlanning => self.allow_asked_while_planning(session),
            Did::ApprovedPreviewEval => {
                let mut map = self.approved_preview_evals.lock().unwrap_or_else(|e| e.into_inner());
                *map.entry(session.clone()).or_insert(0) += 1;
                Ok(())
            }
            Did::Named(name) => self.store().name_by_agent(session, &name).map(|named| {
                if let Some(event) = named {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Offers(options) => {
                self.speaking(session).map_or(Ok(()), |agent| self.setup.keep_options(&agent, &options))
            }
            Did::Switched { option, value } => self.store().prefer(session, &option, Some(&value)).map(|kept| {
                if let Some(event) = kept {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Commands(commands) => {
                self.speaking(session).map_or(Ok(()), |agent| self.setup.keep_commands(&agent, &commands))
            }
            Did::Used(report) => self.handle_usage(session, &report),
            Did::Compaction(event) => self.handle_compaction(session, event),
            Did::CompactionDone { handoff } => self.handle_compaction_done(session, handoff),
            Did::Finished(message) => {
                let message = self.pictures_kept(session, &message);
                let says = agent::opening(&message);
                let says = if says.is_empty() { "Done." } else { &says };
                if let Err(why) = self.record(session, Item::Message { text: message.clone(), turn }, None) {
                    crate::host_log!("finished message for {} was not kept: {why:#}", session.0);
                }
                if let Some(name) = self.speaking(session) {
                    self.go_on_with_after(&name, session);
                }
                self.clear_failover_tried(session);
                self.clear_user_consult_grants(session);
                self.trust_quota(session);
                let choice = self.setup.choice_for(session);
                self.setup.refresh_agent_quota(&choice);
                let quiet_archive = self.on_schedule_done(session, says);
                let ended = if quiet_archive {
                    self.asking.end_quiet(session, says)
                } else {
                    self.asking.end(session, SessionState::Done, says)
                };
                let mut archived_now = false;
                let done = ended.and_then(|ended| match ended {
                    Ended::Asks => Ok(()),
                    Ended::Now | Ended::Before => {
                        archived_now = quiet_archive;
                        self.release(session).map(drop)
                    }
                });
                if archived_now {
                    let _ = self.archive(session, true);
                }
                done
            }
            Did::Asked(request) => self.asking.put(session, request.clone(), Answer::Agent).map(|asked| {
                if asked {
                    self.plugins.emit_session_asked(session, &request);
                } else {
                    self.decline(session, &request);
                }
            }),
            Did::Saying(text) => {
                self.tell(Change::Saying { session: session.clone(), text });
                Ok(())
            }
            Did::Busy(text) => {
                self.busy(session, |busy| busy.tell(text));
                Ok(())
            }
            Did::Heartbeat => Ok(()),
            Did::Next(next) => self.store().predict(session, next.as_deref()).map(|predicted| {
                if let Some(event) = predicted {
                    self.tell(Change::Shell(event));
                }
            }),
            Did::Steers(steers) => {
                if let Some(live) = self.live().get_mut(session) {
                    live.steers = steers;
                }
                if steers && let Err(why) = self.steer_held(session) {
                    crate::host_log!("could not steer held messages for {}: {why:#}", session.0);
                }
                Ok(())
            }
            Did::Tasks(listed) => {
                let outputs: HashMap<_, _> =
                    listed.iter().map(|known| (known.task.id.clone(), known.output.clone())).collect();
                let tasks: Vec<Task> = listed.into_iter().map(|known| known.task).collect();
                let mut stopped = Vec::new();
                if let Some(live) = self.live().get_mut(session) {
                    live.user_stops.retain(|id| {
                        let Some(task) = tasks.iter().find(|task| task.id == *id) else { return false };
                        if task.state == TaskState::Stopped {
                            stopped.push(task.clone());
                        }
                        agent::live(task.state)
                    });
                    live.outputs = outputs;
                    live.agent_tasks = tasks;
                }
                self.sync_tasks(session)
                    .and_then(|()| stopped.iter().try_for_each(|task| self.notify_task_stop(session, task)))
            }
            Did::Woke(why) => {
                let _ = self.store().settle_title(session);
                let says = if why.trim().is_empty() { "Going on" } else { why.trim() };
                self.asking.woke(session, &agent::opening(says))
            }
            Did::Ran(shown) => self.folders(session).map(|mut folders| {
                self.terminals.agent_ran(session, &folders.swap_remove(0), &shown);
            }),
            Did::Point { of, point } => self.mark(session, of, &point),
            Did::Replayed(said) => self.replayed(session, &said),
            Did::Forks(forks) => self
                .store()
                .keep_forks(session, forks)
                .map(|kept| kept.into_iter().for_each(|event| self.tell(Change::Shell(event)))),
            Did::Rewound { operation, outcome } => {
                if let Some((to, done)) = self.rewinds.answered(session, operation) {
                    let recorded = outcome.and_then(|()| {
                        let (timed, event) = self.store().rewind(session, to).map_err(|e| e.to_string())?;
                        self.tell(Change::Item { session: session.clone(), timed });
                        self.tell(Change::Shell(event));
                        self.plugin_rewound(session, to);
                        Ok(())
                    });
                    // Whoever asked ends the rewind, once the files are back too; no one is left to
                    // when they gave up waiting.
                    if done.send(recorded).is_err() {
                        self.rewinds.over(session, operation);
                    }
                }
                Ok(())
            }
            Did::Stopped => Ok(()),
            Did::Out { out, said } => return Some(self.out(session, out, said)),
            Did::Failed { why, retryable } => self.end_by_itself(session, &why, retryable).map(drop),
        };
        if let Err(why) = outcome {
            crate::host_log!("an agent update for {} was not kept: {why:#}", session.0);
        }
        None
    }

    /// Keeps the picture a tool call gave beside the session, as it was then, and records it for
    /// the step that looked at it.
    fn put_picture(&self, session: &SessionId, picture: agent::Picture) -> anyhow::Result<()> {
        let read = picture.read.as_deref();
        if picture.confined
            && let Some(Ok(canon)) = read.map(std::fs::canonicalize)
            && !self
                .session_picture_roots(session)
                .into_iter()
                .filter_map(|root| std::fs::canonicalize(root).ok())
                .any(|root| canon.starts_with(root))
        {
            return Ok(());
        }
        let home = self.shared.home();
        let file = match attached::keep_shown(home, session, &picture.kind, &picture.bytes, read)? {
            Some(file) => Some(file),
            // What the person attached is not copied again: its step points at it where it is.
            None => read
                .filter(|_| picture.of.is_some())
                .and_then(|read| attached::listed_file(home, std::path::Path::new(read))),
        };
        file.map_or(Ok(()), |file| self.record(session, Item::Picture { file, step: picture.of }, None))
    }

    fn session_picture_roots(&self, session: &SessionId) -> Vec<PathBuf> {
        let mut roots = self.folders(session).unwrap_or_default();
        let read_only = self
            .store()
            .summary(session)
            .ok()
            .flatten()
            .and_then(|s| s.role)
            .is_some_and(|r| r.access == icebow_proto::SidecarAccess::ReadOnly);
        if !read_only {
            let (attached_files, agent_session, items) = {
                let store = self.store();
                (
                    store.attached(session).unwrap_or_default(),
                    store.agent_session(session).ok().flatten(),
                    store.items_after(session, None).unwrap_or_default(),
                )
            };
            let user_home = crate::projects::home_dir();
            let viewed = results::session_viewed_images(&items, &roots);
            roots.extend(results::extra_readable_roots_scoped(
                self.shared.home(),
                user_home.as_deref(),
                session,
                agent_session.as_deref(),
            ));
            roots.extend(results::session_attached_roots(self.shared.home(), &attached_files));
            roots.extend(viewed);
        }
        roots
    }

    /// The agent's words with the pictures they show from this computer's files kept beside the
    /// session, so that each device shows them.
    pub(super) fn pictures_kept(&self, session: &SessionId, text: &str) -> String {
        if !text.contains("![") {
            return text.to_owned();
        }
        let folders = self.folders(session).unwrap_or_default();
        let roots = self.session_picture_roots(session);
        attached::keep_pictures_in(self.shared.home(), session, folders.first().map(PathBuf::as_path), &roots, text)
    }
}

/// Whether a finished step's output should be scanned for PR links. Icebow's own MCP tools (such
/// as read-only `forge` listings) are excluded so browsing PRs never triggers lookups or links
/// someone else's PR; agents link explicitly via `link_github_item`.
fn scans_step_for_prs(detail: &icebow_proto::StepDetail) -> bool {
    detail.status == StepStatus::Done
        && detail.exit_code.is_none_or(|code| code == 0)
        && detail.tool.as_deref().and_then(|t| t.server.as_deref()) != Some("icebow")
}

#[cfg(test)]
mod tests {
    use icebow_proto::{StepDetail, StepStatus, StepTool};

    use super::scans_step_for_prs;

    #[test]
    fn icebow_own_tool_outputs_are_excluded_from_pr_link_scanning() {
        let forge_pulls = StepDetail {
            id: "f1".into(),
            status: StepStatus::Done,
            tool: Some(Box::new(StepTool {
                server: Some("icebow".into()),
                name: "forge".into(),
                input: Some("{\"action\":\"pulls\"}".into()),
            })),
            output: Some("- #763 Fix drawer https://github.com/tacshi/Icebow/pull/763".into()),
            ..StepDetail::default()
        };
        assert!(!scans_step_for_prs(&forge_pulls));

        let shell_pr_create = StepDetail {
            id: "c1".into(),
            status: StepStatus::Done,
            command: Some("gh pr create --fill".into()),
            output: Some("https://github.com/tacshi/Icebow/pull/764".into()),
            exit_code: Some(0),
            ..StepDetail::default()
        };
        assert!(scans_step_for_prs(&shell_pr_create));

        let external_mcp = StepDetail {
            id: "e1".into(),
            status: StepStatus::Done,
            tool: Some(Box::new(StepTool {
                server: Some("codex_apps".into()),
                name: "github.create_pull_request".into(),
                input: None,
            })),
            output: Some("https://github.com/tacshi/Icebow/pull/765".into()),
            ..StepDetail::default()
        };
        assert!(scans_step_for_prs(&external_mcp));
    }
}
