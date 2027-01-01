mod coalesce;
mod teams;

#[cfg(not(test))]
use coalesce::read_file_path_matches;
#[cfg(test)]
pub(super) use coalesce::read_file_path_matches;
pub(super) use coalesce::{coalesce_updates, is_coalescable_streaming_update};
pub(super) use teams::Teams;

use crate::i18n::{tr, tr_args_string};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock, mpsc},
};

use icebow_client::By;
use icebow_proto::{
    HapticEvent, HapticEventKind, HapticPlayRequest, HapticTarget, HapticTriggerRequest, PluginHapticCommand,
};
use nsh_core::{Haptic, HapticImpact, HapticNotification};

/// Spacing between rhythmic impact pulses when approximating a `continuous` haptic event on
/// mobile/desktop UI haptic engines (`nsh_core::haptic`).
const CONTINUOUS_DEVICE_PULSE_MS: u32 = 70;
const MAX_CONTINUOUS_DEVICE_PULSES: usize = 64;

fn device_haptic_gens() -> &'static Mutex<HashMap<(String, String), u64>> {
    static GENS: OnceLock<Mutex<HashMap<(String, String), u64>>> = OnceLock::new();
    GENS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bump_device_haptic_gen(host_key: &str, plugin: &str) -> u64 {
    let mut map = device_haptic_gens().lock().unwrap_or_else(|p| p.into_inner());
    let entry = map.entry((host_key.to_owned(), plugin.to_owned())).or_insert(0);
    *entry = entry.wrapping_add(1);
    *entry
}

fn cancel_host_device_haptics(host_key: &str) {
    let mut map = device_haptic_gens().lock().unwrap_or_else(|p| p.into_inner());
    for ((h, _), gen_val) in map.iter_mut() {
        if h == host_key {
            *gen_val = gen_val.wrapping_add(1);
        }
    }
}

enum ClientControllerOp {
    Play { host_key: String, plugin: String, req: HapticPlayRequest },
    SetTrigger { host_key: String, plugin: String, req: HapticTriggerRequest },
    Stop { host_key: String, plugin: String, target: HapticTarget },
    DisconnectHost { host_key: String },
}

/// Ordered off-UI-thread worker for desktop game controller haptics so CoreHaptics / IOKit
/// calls never block or stutter the NSH UI thread. Lazily spawned on first controller haptic.
fn enqueue_client_controller_op(op: ClientControllerOp) {
    static TX: OnceLock<Option<mpsc::Sender<ClientControllerOp>>> = OnceLock::new();
    let tx = TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<ClientControllerOp>();
        let spawned = std::thread::Builder::new().name("icebow-client-haptics".into()).spawn(move || {
            let dispatcher = icebow_haptics::ControllerDispatcher::default();
            let mut host_plugins: HashMap<String, Vec<String>> = HashMap::new();
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    ClientControllerOp::Play { host_key, plugin, req } => {
                        let owner = format!("{host_key}:{plugin}");
                        if dispatcher.play(&owner, &req) {
                            let list = host_plugins.entry(host_key).or_default();
                            if !list.contains(&owner) {
                                list.push(owner);
                            }
                        }
                    }
                    ClientControllerOp::SetTrigger { host_key, plugin, req } => {
                        let owner = format!("{host_key}:{plugin}");
                        if dispatcher.set_trigger(&owner, &req) {
                            let list = host_plugins.entry(host_key).or_default();
                            if !list.contains(&owner) {
                                list.push(owner);
                            }
                        }
                    }
                    ClientControllerOp::Stop { host_key, plugin, target } => {
                        let owner = format!("{host_key}:{plugin}");
                        let _ = dispatcher.stop(&owner, target);
                    }
                    ClientControllerOp::DisconnectHost { host_key } => {
                        if let Some(owners) = host_plugins.remove(&host_key) {
                            let _ = dispatcher.stop_owners(&owners);
                        }
                    }
                }
            }
        });
        spawned.ok().map(|_| tx)
    });
    if let Some(sender) = tx {
        let _ = sender.send(op);
    }
}

use super::pending::{
    has_settled_pending_send_for, has_settled_pending_sends, promote_pending_attachments,
    reconcile_pending_follow_up_messages_with_sessions, reconcile_pending_follow_up_messages_with_steps,
    reconcile_pending_roles_with_steps, reconcile_pending_send_for, reconcile_pending_sends,
    reconcile_pending_sidecar_messages_with_steps, resolve_started,
};
use super::*;

pub(super) fn should_clear_saying_on_steps(prev_len: usize, steps: &[Step]) -> bool {
    steps.len() < prev_len
        || steps[prev_len..]
            .iter()
            .any(|step| matches!(step.by, By::Person | By::Answer | By::AgentSaid | By::Compacted))
}

fn device_haptic_for_event(ev: &HapticEvent) -> Haptic {
    match ev.kind {
        HapticEventKind::Selection => Haptic::Selection,
        HapticEventKind::Success => Haptic::Notification(HapticNotification::Success),
        HapticEventKind::Warning => Haptic::Notification(HapticNotification::Warning),
        HapticEventKind::Error => Haptic::Notification(HapticNotification::Error),
        HapticEventKind::Transient | HapticEventKind::Continuous | HapticEventKind::Unknown => {
            let intensity = ev
                .intensity
                .or_else(|| match (ev.low_frequency, ev.high_frequency) {
                    (Some(l), Some(r)) => Some(l.max(r)),
                    (Some(l), None) => Some(l),
                    (None, Some(r)) => Some(r),
                    (None, None) => None,
                })
                .unwrap_or(0.65);
            let sharpness = ev.sharpness.unwrap_or(0.50);
            if intensity < 0.38 {
                if sharpness < 0.35 { Haptic::Impact(HapticImpact::Soft) } else { Haptic::Impact(HapticImpact::Light) }
            } else if intensity < 0.75 {
                Haptic::Impact(HapticImpact::Medium)
            } else if sharpness >= 0.70 {
                Haptic::Impact(HapticImpact::Rigid)
            } else {
                Haptic::Impact(HapticImpact::Heavy)
            }
        }
    }
}

fn play_device_haptic_timeline(host_key: String, plugin: String, req: &HapticPlayRequest) {
    let events = req.resolved_events();
    if events.is_empty() {
        return;
    }
    let generation = bump_device_haptic_gen(&host_key, &plugin);
    let mut cues: Vec<(u32, Haptic)> = Vec::new();
    for ev in &events {
        let cue = device_haptic_for_event(ev);
        if ev.kind == HapticEventKind::Continuous && ev.duration_ms > CONTINUOUS_DEVICE_PULSE_MS {
            let mut offset = 0_u32;
            let mut count = 0_usize;
            while offset < ev.duration_ms && count < MAX_CONTINUOUS_DEVICE_PULSES {
                cues.push((ev.at_ms.saturating_add(offset), cue));
                offset = offset.saturating_add(CONTINUOUS_DEVICE_PULSE_MS);
                count += 1;
            }
        } else {
            cues.push((ev.at_ms, cue));
        }
    }
    cues.sort_by_key(|(at_ms, _)| *at_ms);

    let mut delayed: Vec<(u32, Haptic)> = Vec::new();
    for (at_ms, cue) in cues {
        if at_ms == 0 {
            haptic(cue);
        } else {
            delayed.push((at_ms, cue));
        }
    }
    if !delayed.is_empty() {
        drop(spawn(async move {
            let mut elapsed_ms = 0_u32;
            for (at_ms, cue) in delayed {
                let wait_ms = at_ms.saturating_sub(elapsed_ms);
                if wait_ms > 0 {
                    timer(Duration::from_millis(u64::from(wait_ms))).await;
                }
                let current = device_haptic_gens()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&(host_key.clone(), plugin.clone()))
                    .copied()
                    .unwrap_or(0);
                if current != generation {
                    return;
                }
                elapsed_ms = at_ms;
                haptic(cue);
            }
        }));
    }
}

impl Host {
    #[cfg(test)]
    pub(crate) fn hear_for_test(&self, update: Update) {
        self.hear(update);
    }

    /// Hears `list` as the answer to what was last asked to be listed.
    #[cfg(test)]
    pub(crate) fn hear_list_for_test(&self, list: GitHubList) {
        let asked = self.github.with_untracked(|g| g.list_request.clone()).expect("a list was asked for");
        self.hear(Update::GitHubList { asked: Box::new(asked), list: Ok(Box::new(list)) });
    }

    #[cfg(test)]
    pub(crate) fn fail_latest_send_for_test(&self, why: &str) -> bool {
        let said = self.outgoing.with(|all| all.keys().next().copied());
        let Some(said) = said else { return false };
        self.hear(Update::Unsent { said, why: why.to_owned() });
        true
    }

    pub(super) fn hear(&self, update: Update) {
        match update {
            Update::Link(link) => self.hear_link(link),
            Update::Transport(transport) => self.transport.set(transport),
            Update::Host(name) => {
                self.host_name.set(Some(name.into()));
                self.bump_timelines();
                self.mark_cache_dirty();
            }
            Update::Home(home) => self.home.set(Some(home)),
            Update::ShowsScreen(shows) => self.shows_screen.set(shows),
            Update::ScreenControl(control) => self.screen_control.set(control),
            Update::ChoosesBranches(chooses) => self.chooses_branches.set(chooses),
            Update::SupportsBoard(yes) => self.supports_board.set(yes),
            Update::SupportsTeamTasks(yes) => self.supports_team_tasks.set(yes),
            Update::SupportsTeamStart(yes) => self.supports_team_start.set(yes),
            Update::MovesSessions(yes) => self.moves_sessions.set(yes),
            Update::SupportsManagedRepos(yes) => self.supports_managed_repos.set(yes),
            Update::ClockAhead(ms) => {
                self.clock_ahead_ms.set(ms as f64);
                self.now_ms.set(self.clock().now_ms());
            }
            Update::SupportsAutoMerge(yes) => self.supports_auto_merge.set(yes),
            Update::RewindsFiles(yes) => self.rewinds_files.set(yes),
            Update::SwitchesMidTurn(yes) => self.switches_mid_turn.set(yes),
            Update::ActsOnGit(yes) => self.git.hear_can(yes),
            Update::SearchesSessions(yes) => self.words.hear_can(yes),
            Update::SessionMatches { query, matches } => self.hear_where_it_was_said(&query, matches),
            Update::Checkouts { session, checkouts } => self.hear_checkouts(session, checkouts),
            Update::GitActed { session, done } => self.hear_git_acted(session, done),
            Update::ForgeRepos { search_remote, response } => self.hear_forge_repos(search_remote, *response),
            Update::ForgeReposFailed { search_remote, why } => {
                self.forge_repos.update(|state| {
                    if search_remote {
                        state.searching_remote = false;
                    } else {
                        state.loading = false;
                    }
                    state.error = Some(why.into());
                });
            }
            Update::ManagedProjectStatus { project, status } => {
                self.managed_errors.update(|m| {
                    m.remove(&project);
                });
                self.managed_statuses.update(|m| {
                    m.insert(project, status);
                });
            }
            Update::ManagedProjectFailed { project, why } => {
                self.managed_errors.update(|m| {
                    m.insert(project, why.into());
                });
            }
            Update::Team(team) => self.teams.update(|teams| teams.hear(*team)),
            Update::BoardPost { root, post } => self.teams.update(|teams| teams.hear_post(&root, post)),
            Update::TeamReadFailed { root, why } => self.hear_team_read_failed(root, why),
            Update::Sessions(sessions) => self.hear_sessions(sessions),
            Update::SessionUpdated(summary) => self.hear_session_updated(*summary),
            Update::SessionGone(id) => self.hear_session_gone(id),
            Update::Projects(projects) => self.heard_projects(projects),
            Update::Steps { session, steps } => self.hear_steps(session, steps),
            Update::StepDelta { session, delta } => self.hear_step_delta(session, delta),
            Update::Message { session, .. } => {
                if let Some(sig) = self.fleeting.with(|all| all.get(&session).copied())
                    && sig.with_untracked(|f| f.saying.is_some() || f.busy.is_some())
                {
                    sig.set(Fleeting::default());
                    self.bump_timeline_rev(&session);
                }
                if self.open.with_untracked(|open| open.as_ref() == Some(&session)) {
                    self.load_artifacts(&session);
                }
            }
            Update::Printed(printed) => self.hear_printed(printed),
            Update::Saying { session, text } => self.hear_saying(session, text),
            Update::Busy { session, text, since_ms } => self.hear_busy(session, text, since_ms),
            Update::Started(session) => self.hear_started(session),
            Update::Sent { .. } | Update::Delivery { .. } => {}
            Update::Taken(said) => self.hear_taken(said),
            Update::Unsent { said, why } => self.hear_unsent(said, why),
            Update::Folders(listing) => self.listing.set(Some(listing)),
            Update::BrowsedFiles(listing) => self.hear_browsed(listing),
            Update::Kept(kept) => self.kept.set(Some(kept)),
            Update::Branches(branches) => self.branches.set(Some(branches)),
            Update::GitHubList { asked, list } => self.hear_github_list(&asked, list),
            Update::GitHubDetail(detail) => self.hear_github_detail(*detail),
            Update::GitHubActed { on, done } => self.hear_forge_acted(on, done),
            Update::GitHubCheckLog { commit, check, url, log } => self.hear_github_check_log(commit, check, url, log),
            Update::GitHubPullFiles { repo, number, head, files } => {
                self.hear_github_pull_files(repo, number, head, files)
            }
            Update::Found(found) => {
                if self.found_query.with(|q| q.as_deref() == Some(found.query.as_str())) {
                    self.found.set(Some(found));
                }
            }
            Update::Patched(patched) => self.patched.set(Some(*patched)),
            Update::Opened { session, openers, opener } => self.hear_opened(session, openers, opener),
            Update::Devices(devices) => self.hear_devices(devices),
            Update::Invited(offered) => self.offered(offered),
            Update::Relays(_) | Update::WebAddress(_) => {}
            Update::Pushes(pushes) => self.pushes.set(pushes),
            Update::Settings(settings) => self.hear_settings(*settings),
            Update::Permissions(stand) => self.hear_permissions(stand),
            Update::Picture(picture) => self.hear_picture(*picture),
            Update::PictureUnchanged { clipboard_seq } => self.hear_picture_unchanged(clipboard_seq),
            Update::PictureRefused(why) => self.hear_picture_refused(why),
            Update::RemoteClipboard(content) => self.hear_remote_clipboard(content),
            Update::Asking { asking, at_computer, password } => {
                self.asking.set(Some(asking));
                self.asking_at_computer.set(asking && at_computer);
                self.password_ask.set(password);
            }
            Update::Activity(activity) => self.activity.set(activity),
            Update::Terminals(shells) => {
                let stopped_ports = self.stopped_tunneled_dev_server_ports(&shells);
                self.shells.hear(Update::Terminals(shells));
                if !stopped_ports.is_empty() {
                    self.check_stopped_dev_server_tunnels(stopped_ports);
                }
            }
            Update::TerminalOpened { .. }
            | Update::TerminalFailed { .. }
            | Update::Output { .. }
            | Update::Copied { .. } => self.shells.hear(update),
            Update::Simulators(_) | Update::SimulatorPicture(_) | Update::HasSimulatorTools(_) => {
                self.simulators.hear(update)
            }
            Update::Canvas(canvas) => self.hear_canvas(*canvas),
            Update::CanvasRemoved { scope, producer, id } => self.hear_canvas_removed(scope, producer, id),
            Update::PreviewCommand { request_id, session, command } => {
                self.hear_preview_command(request_id, session, command)
            }
            Update::App { request, act } => self.app_asks.update(|all| all.push((request, act))),
            Update::PluginAnswered { scope, plugin, canvas, call_id, result } => {
                self.hear_plugin_answered(scope, plugin, canvas, call_id, result)
            }
            Update::Plugins(plugins) => {
                self.settings.update(|cur| {
                    if let Some(st) = cur {
                        st.plugins = plugins;
                    }
                });
            }
            Update::PluginUpdatePreview(preview) => {
                self.plugin_update_preview.set(Some(*preview));
            }
            Update::PluginSourceItems { prefix, query, items } => {
                self.source_items.set(Some((prefix, query, items)));
            }
            Update::PluginHaptic(command) => self.hear_plugin_haptic(command),
            Update::PluginNotice(command) => self.notices.update(|pending| pending.push(command)),
            Update::PluginAudio(command) => self.sounds.update(|asked| asked.commands.push(command)),
            Update::Speech { dictation, news } => self.dictated.with(|now| {
                if let Some((of, tell)) = now
                    && *of == dictation
                {
                    let _ = tell.send(news);
                }
            }),
            Update::SidecarInvoked { parent, child, host, handle, .. } => {
                self.hear_role_invoked(parent, child, host, handle)
            }
            Update::RexTailnetPeers(peers) => {
                self.rex_peers.set(peers);
                self.rex_peers_loading.set(false);
            }
            Update::RexList(list) => self.hear_rex_list(*list),
            Update::RexRead(pane) | Update::RexPane(pane) => self.hear_rex_read(*pane),
            Update::RexOutput { host_id, session_id, block_id, data, fresh, nonce } => {
                self.hear_rex_output(host_id, session_id, block_id, data, fresh, nonce);
            }
            Update::RexError { host_id, session_id, block_id, error } => {
                self.hear_rex_error(host_id, session_id, block_id, error);
            }
            Update::RexSent(sent) => self.hear_rex_sent(*sent),
            Update::RexStarted(started) => self.hear_rex_started(*started),
            Update::RexPaneAdded(added) => self.hear_rex_pane_added(*added),
            Update::RexAddPaneFailed { host, session, why } => self.hear_rex_add_pane_failed(&host, &session, why),
            Update::RexPaneClosed { .. } | Update::RexSessionRenamed { .. } | Update::RexSessionDeleted { .. } => {
                self.rex_refresh_list(None)
            }
            Update::Reach { .. }
            | Update::Joined { .. }
            | Update::RunsJobs(_)
            | Update::JobStarted(_)
            | Update::JobStatus(_)
            | Update::JobFiles { .. } => {}
            Update::Computers(computers) => self.computers.set(computers),
            Update::Files { session, from, files } => self.hear_session_files(session, from, files),
            Update::FileRead { session, requested, file, from } => self.hear_file_read(session, requested, *file, from),
            Update::Artifacts { session, artifacts } => self.hear_artifacts(session, artifacts),
            Update::Attached { session, from, files } => self.hear_attached(session, from, files),
            Update::AnswerRefused { session, request, why } => self.hear_answer_refused(session, request, why),
            Update::Refused(why) => self.hear_refused(why),
        }
    }

    fn hear_plugin_haptic(&self, command: PluginHapticCommand) {
        let host_key = self.place().home().display().to_string();
        match command {
            PluginHapticCommand::Play { plugin, request, controller_handled_on_host } => {
                if request.target.includes_device() {
                    play_device_haptic_timeline(host_key.clone(), plugin.clone(), &request);
                }
                // On a local connection, avoid double-firing when `icebowd` already drove the
                // machine's controller; on a remote host connection (`self.elsewhere`), always
                // drive this client's own connected controller.
                let drive_controller = self.elsewhere || !controller_handled_on_host;
                if drive_controller
                    && request.target.includes_controller()
                    && crate::keybindings::hardware_input_enabled()
                {
                    enqueue_client_controller_op(ClientControllerOp::Play { host_key, plugin, req: request });
                }
            }
            PluginHapticCommand::SetTrigger { plugin, request, controller_handled_on_host } => {
                let drive_controller = self.elsewhere || !controller_handled_on_host;
                if drive_controller && crate::keybindings::hardware_input_enabled() {
                    enqueue_client_controller_op(ClientControllerOp::SetTrigger { host_key, plugin, req: request });
                }
            }
            PluginHapticCommand::Stop { plugin, target, controller_handled_on_host } => {
                if target.includes_device() {
                    bump_device_haptic_gen(&host_key, &plugin);
                }
                let drive_controller = self.elsewhere || !controller_handled_on_host;
                if drive_controller && target.includes_controller() && crate::keybindings::hardware_input_enabled() {
                    enqueue_client_controller_op(ClientControllerOp::Stop { host_key, plugin, target });
                }
            }
        }
    }

    fn hear_forge_repos(&self, search_remote: bool, response: icebow_proto::ForgeReposResponse) {
        self.forge_repos.update(|state| {
            let incoming: Vec<icebow_proto::ForgeRepo> =
                response.hosts.into_iter().flat_map(|group| group.repos).collect();
            if search_remote {
                for repo in incoming {
                    let key = canonical_remote_key(&repo.host, &repo.full_name);
                    if let Some(existing) =
                        state.repos.iter_mut().find(|r| canonical_remote_key(&r.host, &r.full_name) == key)
                    {
                        *existing = repo;
                    } else {
                        state.repos.push(repo);
                    }
                }
                state.searching_remote = false;
            } else {
                state.repos = incoming;
                state.loading = false;
                state.loaded = true;
                state.stale = response.stale;
                state.updated_ms = response.updated_ms;
            }
            state.repos.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then_with(|| a.full_name.cmp(&b.full_name)));
            state.error = if state.repos.is_empty() && !response.failed.is_empty() {
                Some(response.failed.join("; ").into())
            } else {
                None
            };
        });
    }

    fn hear_link(&self, link: Link) {
        let prev_connected = self.link.with_untracked(|prev| *prev == Link::Connected);
        let back = link == Link::Connected;
        if back {
            self.shells.connected();
            self.simulators.connected();
            self.teams.update(Teams::connected);
            self.look_settings();
            self.flush_drafts_after_snapshot.replace(true);
        }
        let known = link != Link::Connecting;
        let let_go = link == Link::Unpaired;
        let retrying = matches!(link, Link::Connecting | Link::Unreachable | Link::Lost(_));
        if !back {
            self.transport.set(None);
            self.reset_tunnel_watch_streaks();
            self.reset_transient_on_disconnect();
        }
        self.link.set(link.clone());
        self.shells.link_changed(&link);
        if back || let_go || !retrying {
            self.clear_offline_grace();
        } else if prev_connected {
            self.arm_offline_grace();
        }
        if let_go {
            self.forget();
            icebow_link::ask_leave_to_look();
        }
        self.trying.set(false);
        if known && let Some(code) = self.arrived.get_untracked() {
            self.arrived.set(None);
            self.opened(code);
        }
        if back {
            self.resubscribe_on_reconnect();
        }
    }

    fn reset_transient_on_disconnect(&self) {
        let host_key = self.place().home().display().to_string();
        cancel_host_device_haptics(&host_key);
        if crate::keybindings::hardware_input_enabled() {
            enqueue_client_controller_op(ClientControllerOp::DisconnectHost { host_key });
        }
        self.forge_repos.update(|state| {
            state.loading = false;
            state.searching_remote = false;
        });
        // Whatever the computer's system was asking may be answered before the link is back.
        self.asking.set(None);
        self.asking_at_computer.set(false);
        self.password_ask.set(None);
        self.git.let_go();
        self.activity.set(HostActivity::default());
        // The host has given up on these, and can stop none of them any more.
        self.sounds.set(AskedSounds::afresh());
        self.dictated.replace(None);
        self.hush(|_| true);
        self.answering.let_go();
        self.pending_artifact_open.replace(None);
        self.pending_picture_file.replace(None);
        self.read_file_target.replace(None);
        self.browse_queue.with(VecDeque::clear);
        self.tree.update(FileTree::clear_inflight);
        if self.github.with_untracked(GitHubCache::waits_for_an_answer) {
            self.github.update(GitHubCache::reset_on_disconnect);
            self.after_acts.with(HashMap::clear);
        }
        if self.rex.with_untracked(|r| {
            r.list_loading || r.pane_loading || r.pane_live || r.sending || r.starting || r.adding_pane
        }) {
            self.rex.update(RexCache::reset_on_disconnect);
        }
    }

    fn resubscribe_on_reconnect(&self) {
        if let Some(shown) = self.shown.get_untracked() {
            let all_turns = self
                .patched
                .with_untracked(|p| p.as_ref().filter(|p| p.session == shown.session).is_some_and(|p| p.all_turns));
            self.ask(Call::Patch { session: shown.session.clone(), turn: None, all_turns, project: None, file: None });
            self.ask(Call::Open { session: shown.session });
        }
        if let Some(opened) = self.opened_file.get_untracked()
            && opened.loaded.is_none()
            && self.ask(Call::ReadFile { session: opened.session.clone(), path: opened.path.clone() })
        {
            self.read_file_target.replace(Some((opened.session, opened.path)));
        }
        if let Some(files) = self.files.get_untracked() {
            self.ask(files.asks());
        }
        if self.looking.with_untracked(Option::is_some) {
            self.looking.update(|looking| looking.iter_mut().for_each(Looking::lost));
            self.look();
        }
        let (gh_list, gh_detail) = if self.github.with_untracked(|g| g.list_interrupted || g.detail_interrupted) {
            let mut pair = (None, None);
            self.github.update(|g| pair = g.take_reconnect_calls());
            pair
        } else {
            (None, None)
        };
        if let Some(call) = gh_list
            && !self.ask(call)
        {
            self.github.update(|g| g.list_loading = false);
        }
        if let Some(call) = gh_detail
            && !self.ask(call)
        {
            self.github.update(|g| g.detail_loading = false);
        }
        self.ask(Call::Settings {});
        self.ask(Call::Computers {});
        // Warm forge CLI sign-in here too (the link is Connected by now): Connectors then opens
        // already populated instead of probing behind the tab switch.
        self.refresh_forge_clis();
        if self.rex_shown()
            || self.rex_list.with_untracked(Option::is_some)
            || self.rex.with_untracked(|r| r.list_error.is_some())
        {
            self.rex_refresh_list(None);
        }
        if let Some(session) = self.open.get_untracked() {
            // Re-promote the currently open session so it is always re-watched even if evicted from
            // `watched` or previously dropped by a transient watch error.
            self.follow(&session);
            if self.sent_along.with_untracked(|all| all.contains_key(&session)) {
                self.ask(Call::Attached { session: session.clone() });
            }
            self.load_artifacts(&session);
        }
    }

    fn count_ended_sessions(sessions: &[SessionSummary]) -> usize {
        sessions.iter().filter(|s| matches!(s.state, SessionState::Done | SessionState::Stopped)).count()
    }

    fn is_session_known(sessions: &[SessionSummary], id: &SessionId) -> bool {
        sessions.iter().any(|s| s.id == *id)
    }

    fn prune_session_caches(&self, sessions: &[SessionSummary], same_ids: bool) {
        let any_fleeting =
            self.fleeting.with(|all| all.values().any(|sig| sig.with_untracked(|told| *told != Fleeting::default())));
        if any_fleeting {
            let running: std::collections::HashSet<&SessionId> =
                sessions.iter().filter(|s| s.state == SessionState::Running).map(|s| &s.id).collect();
            self.hush(|id| !running.contains(id));
        }
        if same_ids {
            return;
        }
        let open_now = self.open.get_untracked();
        let known: std::collections::HashSet<&SessionId> = sessions.iter().map(|s| &s.id).collect();
        let any_signal_gone = self
            .session_by_id
            .with(|all| all.keys().any(|id| !known.contains(id) && open_now.as_ref() != Some(id)))
            || self.steps.with(|all| all.keys().any(|id| !known.contains(id) && open_now.as_ref() != Some(id)))
            || self.fleeting.with(|all| all.keys().any(|id| !known.contains(id) && open_now.as_ref() != Some(id)))
            || self.timeline_rev.with(|all| all.keys().any(|id| !known.contains(id) && open_now.as_ref() != Some(id)));
        if any_signal_gone {
            self.drop_session_signals(|id| known.contains(id) || open_now.as_ref() == Some(id));
        }
        let removed_along: Vec<SessionId> =
            self.sent_along.with_untracked(|all| all.keys().filter(|id| !known.contains(*id)).cloned().collect());
        if !removed_along.is_empty() {
            self.sent_along.update(|all| all.retain(|id, _| known.contains(id)));
            for id in removed_along {
                self.bump_timeline_rev(&id);
            }
        }
        if self.saved.with_untracked(|all| all.keys().any(|(id, _, _)| !known.contains(id))) {
            self.saved.update(|all| all.retain(|(id, _, _), _| known.contains(id)));
        }
        if self.saved_linked.with_untracked(|all| all.keys().any(|(id, _)| !known.contains(id))) {
            self.saved_linked.update(|all| all.retain(|(id, _), _| known.contains(id)));
        }
        if self.artifacts.with_untracked(|all| all.keys().any(|id| !known.contains(id))) {
            self.artifacts.update(|all| all.retain(|id, _| known.contains(id)));
        }
        self.file_edits.retain(|id| known.contains(id) || open_now.as_ref() == Some(id));
        let starting_id = self.starting.with_untracked(|s| s.as_ref().map(|p| p.summary.id.clone()));
        let keep_pending = |id: &SessionId| {
            (starting_id.is_some() && id.0 == STARTING_ID) || starting_id.as_ref() == Some(id) || known.contains(id)
        };
        if self.pending_first_attachments.with_untracked(|all| all.keys().any(|id| !keep_pending(id))) {
            self.pending_first_attachments.update(|all| all.retain(|id, _| keep_pending(id)));
        }
        if self.pending_roles.with_untracked(|all| all.keys().any(|id| !known.contains(id))) {
            self.pending_roles.update(|all| all.retain(|id, _| known.contains(id)));
        }
        if self.pending_follow_up_messages.with_untracked(|all| all.keys().any(|id| !known.contains(id))) {
            self.pending_follow_up_messages.update(|all| all.retain(|id, _| known.contains(id)));
        }
        if self.pending_sidecar_messages.with_untracked(|all| all.keys().any(|id| !known.contains(id))) {
            self.pending_sidecar_messages.update(|all| all.retain(|id, _| known.contains(id)));
        }
        let starting_active = starting_id.is_some();
        self.unfolded.with(|all| {
            all.retain(|id, _| (starting_active && id.0 == STARTING_ID) || known.contains(id));
        });
        self.cards.retain(|id| known.contains(id));
    }

    fn hear_sessions(&self, sessions: Vec<SessionSummary>) {
        // Single pass over `prev` and `sessions`: skip identical snapshots immediately, and when
        // session IDs stayed in identical order (the common streaming case), collect only the
        // indices whose summary actually changed so `sync_session_signals` and `prune_session_caches`
        // avoid rebuilding full HashMaps/HashSets.
        let changed_in_place: Option<Vec<usize>> = if self.sessions_heard.get_untracked() {
            self.sessions.with_untracked(|prev| {
                if prev.len() != sessions.len() {
                    return None;
                }
                let mut changed = Vec::new();
                for (idx, (a, b)) in prev.iter().zip(sessions.iter()).enumerate() {
                    if a.id != b.id {
                        return None;
                    }
                    if a != b {
                        changed.push(idx);
                    }
                }
                Some(changed)
            })
        } else {
            None
        };
        if let Some(changed) = &changed_in_place
            && changed.is_empty()
        {
            if self.connected() && self.flush_drafts_after_snapshot.replace(false) {
                self.flush_dirty_drafts();
            }
            return;
        }
        let same_ids = changed_in_place.is_some();
        // Relative timestamps in the UI are minute-level and `spawn_clock_loop` ticks every 20s.
        // Avoid notifying every session row on rapid sub-second session bursts.
        const NOW_MS_MIN_STEP: f64 = 5_000.0;
        let now = self.clock().now_ms();
        if self.now_ms.with_untracked(|&prev| (now - prev).abs() >= NOW_MS_MIN_STEP) {
            self.now_ms.set(now);
        }
        let more = Self::count_ended_sessions(&sessions)
            > self.sessions.with_untracked(|prev| Self::count_ended_sessions(prev));
        let refresh_artifacts = self.open.get_untracked().filter(|open_id| {
            let sig = |s: &SessionSummary| (s.state, s.turns, s.request.is_some());
            let prev = self.sessions.with_untracked(|all| all.iter().find(|s| s.id == *open_id).map(sig));
            let next = sessions.iter().find(|s| s.id == *open_id).map(sig);
            next.is_some() && prev != next
        });
        let close_cleared_archived = !same_ids
            && self.open.get_untracked().is_some_and(|open_id| {
                self.sessions.with_untracked(|prev| prev.iter().any(|s| s.id == open_id && s.archived))
                    && !sessions.iter().any(|s| s.id == open_id)
            });
        self.prune_session_caches(&sessions, same_ids);
        let started_known = self.starting.with_untracked(|starting| {
            starting
                .as_ref()
                .and_then(|pending| pending.session.as_ref())
                .is_some_and(|id| Self::is_session_known(&sessions, id))
        });
        batch(|| {
            if close_cleared_archived {
                self.open.set(None);
            }
            if started_known {
                self.starting.set(None);
            }
            if self.pending_sends.with_untracked(|pending| has_settled_pending_sends(pending, &sessions)) {
                self.pending_sends.update(|pending| reconcile_pending_sends(pending, &sessions));
            }
            if self.pending_follow_up_messages.with_untracked(|all| !all.is_empty()) {
                let mut reconciled = Vec::new();
                self.pending_follow_up_messages.update(|all| {
                    reconciled = reconcile_pending_follow_up_messages_with_sessions(all, &sessions);
                });
                for id in reconciled {
                    self.bump_timeline_rev(&id);
                }
            }
            self.answering.keep_asked(&sessions);
            self.drafts.apply_remote(self.place().home(), &sessions);
            let (structure_changed, sidecars_changed) = match &changed_in_place {
                Some(changed) => self.sessions.with_untracked(|prev| {
                    let structure = changed
                        .iter()
                        .any(|&idx| !sessions::is_streaming_only_summary_change(&prev[idx], &sessions[idx]));
                    let sidecars =
                        changed.iter().any(|&idx| sessions::is_sidecar_relevant_change(&prev[idx], &sessions[idx]));
                    (structure, sidecars)
                }),
                None => (true, true),
            };
            if let Some(changed) = &changed_in_place {
                self.sync_changed_session_signals(&sessions, changed);
            } else {
                self.sync_session_signals(&sessions);
            }
            self.sessions.set(sessions);
            if structure_changed {
                self.sessions_structure_rev.update(|v| *v = v.wrapping_add(1));
            }
            if sidecars_changed {
                self.sidecars_rev.update(|v| *v = v.wrapping_add(1));
            }
            self.sessions_heard.set(true);
        });
        self.mark_cache_dirty();
        if self.connected() && self.flush_drafts_after_snapshot.replace(false) {
            self.flush_dirty_drafts();
        }
        if let Some(open_id) = refresh_artifacts {
            self.load_artifacts(&open_id);
        }
        if more {
            self.ask(Call::Settings {});
        }
    }

    fn hear_session_updated(&self, summary: SessionSummary) {
        let existing_idx = self.sessions.with_untracked(|prev| prev.iter().position(|s| s.id == summary.id));
        if let Some(idx) = existing_idx {
            let same = self.sessions.with_untracked(|prev| prev[idx] == summary);
            if same {
                if self.connected() && self.flush_drafts_after_snapshot.replace(false) {
                    self.flush_dirty_drafts();
                }
                return;
            }
            const NOW_MS_MIN_STEP: f64 = 5_000.0;
            let now = self.clock().now_ms();
            if self.now_ms.with_untracked(|&prev| (now - prev).abs() >= NOW_MS_MIN_STEP) {
                self.now_ms.set(now);
            }
            let (structure_changed, sidecars_changed, ended_more, stopped_running, request_changed, refresh_artifacts) =
                self.sessions.with_untracked(|prev| {
                    let old = &prev[idx];
                    let structure = !sessions::is_streaming_only_summary_change(old, &summary);
                    let sidecars = sessions::is_sidecar_relevant_change(old, &summary);
                    let was_ended = matches!(old.state, SessionState::Done | SessionState::Stopped);
                    let now_ended = matches!(summary.state, SessionState::Done | SessionState::Stopped);
                    let stopped = old.state == SessionState::Running && summary.state != SessionState::Running;
                    let req_changed = old.request != summary.request || old.state != summary.state;
                    let refresh = self.open.with_untracked(|o| o.as_ref() == Some(&summary.id))
                        && (old.state, old.turns, old.request.is_some())
                            != (summary.state, summary.turns, summary.request.is_some());
                    (structure, sidecars, now_ended && !was_ended, stopped, req_changed, refresh)
                });
            if stopped_running {
                self.hush(|id| *id == summary.id);
            }
            let started_known = self.starting.with_untracked(|starting| {
                starting.as_ref().and_then(|pending| pending.session.as_ref()) == Some(&summary.id)
            });
            let id = summary.id.clone();
            batch(|| {
                if started_known {
                    self.starting.set(None);
                }
                let one = std::slice::from_ref(&summary);
                if self.pending_sends.with_untracked(|pending| has_settled_pending_send_for(pending, &summary)) {
                    self.pending_sends.update(|pending| reconcile_pending_send_for(pending, &summary));
                }
                if self.pending_follow_up_messages.with_untracked(|all| all.contains_key(&id)) {
                    let mut reconciled = Vec::new();
                    self.pending_follow_up_messages.update(|all| {
                        reconciled = reconcile_pending_follow_up_messages_with_sessions(all, one);
                    });
                    for rid in reconciled {
                        self.bump_timeline_rev(&rid);
                    }
                }
                if summary.draft.as_ref().is_some_and(|d| d.rev > 0) {
                    self.drafts.apply_remote_one(self.place().home(), &summary);
                }
                let sig = self.session_by_id.with(|all| all.get(&id).copied());
                let timeline_changed = sig.is_some_and(|sig| {
                    sig.with_untracked(|prev| sessions::session_timeline_inputs_changed(prev.as_ref(), Some(&summary)))
                });
                self.sessions.update(|all| {
                    if idx < all.len() && all[idx].id == id {
                        all[idx] = summary.clone();
                    }
                });
                if request_changed {
                    self.sessions.with_untracked(|all| self.answering.keep_asked(all));
                }
                if let Some(sig) = sig {
                    sig.set(Some(summary));
                    if timeline_changed {
                        self.bump_timeline_rev(&id);
                    }
                }
                if structure_changed {
                    self.sessions_structure_rev.update(|v| *v = v.wrapping_add(1));
                }
                if sidecars_changed {
                    self.sidecars_rev.update(|v| *v = v.wrapping_add(1));
                }
                self.sessions_heard.set(true);
            });
            self.mark_cache_dirty();
            if self.connected() && self.flush_drafts_after_snapshot.replace(false) {
                self.flush_dirty_drafts();
            }
            if refresh_artifacts {
                self.load_artifacts(&id);
            }
            if ended_more {
                self.ask(Call::Settings {});
            }
            return;
        }
        // Brand-new session: insert at the top and reuse `hear_sessions` for full structural sync.
        let mut next = self.sessions.get_untracked();
        next.insert(0, summary);
        self.hear_sessions(next);
    }

    fn hear_session_gone(&self, id: SessionId) {
        let mut next = self.sessions.get_untracked();
        let before = next.len();
        next.retain(|s| s.id != id);
        if next.len() != before {
            self.hear_sessions(next);
        }
    }

    fn hear_step_delta(&self, session: SessionId, delta: StepDelta) {
        let steps_sig = self.steps_signal(&session);
        let (clear_saying, changed) = steps_sig.with_untracked(|prev| match &delta {
            StepDelta::Push(step) => {
                let clear = matches!(step.by, By::Person | By::Answer | By::AgentSaid | By::Compacted);
                (clear, true)
            }
            StepDelta::Replace { index, step } => {
                let prev_len = prev.as_deref().map_or(0, Vec::len);
                let same =
                    prev.as_deref().and_then(|list| list.get(*index)).is_some_and(|existing| existing == step.as_ref());
                // Only clear live `saying` if this replacement appends beyond `prev_len`; in-place
                // metadata updates (such as `Item::Point` on an existing `By::Person` step) must
                // preserve active streaming prose just like `should_clear_saying_on_steps`.
                let clear = !same
                    && *index >= prev_len
                    && matches!(step.by, By::Person | By::Answer | By::AgentSaid | By::Compacted);
                (clear, !same)
            }
            StepDelta::Rewind { before_seq } => {
                let drops = prev.as_deref().is_some_and(|list| list.iter().any(|s| s.seq >= *before_seq));
                (drops, drops)
            }
        });
        if !changed {
            return;
        }
        batch(|| {
            if clear_saying
                && let Some(fleeting_sig) = self.fleeting.with(|all| all.get(&session).copied())
                && fleeting_sig.with_untracked(|now| now.saying.is_some())
            {
                fleeting_sig.update(|now| now.saying = None);
            }
            steps_sig.update(|slot| {
                let arc = slot.get_or_insert_with(|| Arc::new(Vec::new()));
                let list = Arc::make_mut(arc);
                match delta {
                    StepDelta::Push(step) => list.push(*step),
                    StepDelta::Replace { index, step } => {
                        if index < list.len() {
                            list[index] = *step;
                        } else {
                            list.push(*step);
                        }
                    }
                    StepDelta::Rewind { before_seq } => list.retain(|s| s.seq < before_seq),
                }
            });
            let has_pending = self.pending_roles.with_untracked(|all| all.contains_key(&session))
                || self.pending_sidecar_messages.with_untracked(|all| all.contains_key(&session))
                || self.pending_follow_up_messages.with_untracked(|all| all.contains_key(&session));
            if has_pending {
                steps_sig.with_untracked(|slot| {
                    let Some(steps) = slot.as_deref() else { return };
                    if self.pending_roles.with_untracked(|all| all.contains_key(&session)) {
                        self.pending_roles.update(|all| {
                            if let Some(entries) = all.get_mut(&session) {
                                reconcile_pending_roles_with_steps(entries, steps);
                                if entries.is_empty() {
                                    all.remove(&session);
                                }
                            }
                        });
                    }
                    if self.pending_sidecar_messages.with_untracked(|all| all.contains_key(&session)) {
                        self.pending_sidecar_messages.update(|all| {
                            if let Some(entries) = all.get_mut(&session) {
                                reconcile_pending_sidecar_messages_with_steps(entries, steps);
                                if entries.is_empty() {
                                    all.remove(&session);
                                }
                            }
                        });
                    }
                    if self.pending_follow_up_messages.with_untracked(|all| all.contains_key(&session)) {
                        self.pending_follow_up_messages.update(|all| {
                            if let Some(entries) = all.get_mut(&session) {
                                reconcile_pending_follow_up_messages_with_steps(entries, steps);
                                if entries.is_empty() {
                                    all.remove(&session);
                                }
                            }
                        });
                    }
                });
            }
            self.bump_timeline_rev(&session);
        });
        self.mark_cache_dirty();
    }

    fn hear_steps(&self, session: SessionId, steps: Vec<Step>) {
        let steps_sig = self.steps_signal(&session);
        if steps_sig.with_untracked(|prev| prev.as_deref().is_some_and(|cur| *cur == steps)) {
            return;
        }
        batch(|| {
            let clear_saying = steps_sig.with_untracked(|prev| {
                let prev_len = prev.as_deref().map_or(0, Vec::len);
                should_clear_saying_on_steps(prev_len, &steps)
            });
            if clear_saying
                && let Some(fleeting_sig) = self.fleeting.with(|all| all.get(&session).copied())
                && fleeting_sig.with_untracked(|now| now.saying.is_some())
            {
                fleeting_sig.update(|now| now.saying = None);
            }
            if self.pending_roles.with_untracked(|all| all.contains_key(&session)) {
                self.pending_roles.update(|all| {
                    if let Some(entries) = all.get_mut(&session) {
                        reconcile_pending_roles_with_steps(entries, &steps);
                        if entries.is_empty() {
                            all.remove(&session);
                        }
                    }
                });
            }
            if self.pending_sidecar_messages.with_untracked(|all| all.contains_key(&session)) {
                self.pending_sidecar_messages.update(|all| {
                    if let Some(entries) = all.get_mut(&session) {
                        reconcile_pending_sidecar_messages_with_steps(entries, &steps);
                        if entries.is_empty() {
                            all.remove(&session);
                        }
                    }
                });
            }
            if self.pending_follow_up_messages.with_untracked(|all| all.contains_key(&session)) {
                self.pending_follow_up_messages.update(|all| {
                    if let Some(entries) = all.get_mut(&session) {
                        reconcile_pending_follow_up_messages_with_steps(entries, &steps);
                        if entries.is_empty() {
                            all.remove(&session);
                        }
                    }
                });
            }
            steps_sig.set(Some(Arc::new(steps)));
            self.bump_timeline_rev(&session);
        });
        self.mark_cache_dirty();
    }

    fn hear_printed(&self, printed: Printed) {
        let shown = |open: &Option<Background>| {
            open.as_ref().is_some_and(|open| {
                open.session == printed.session && open.task.as_deref() == Some(printed.task.as_str())
            })
        };
        if self.background.with_untracked(shown) {
            self.background.update(|open| {
                if let Some(open) = open {
                    open.printed = Some(printed);
                }
            });
        }
    }

    fn hear_saying(&self, session: SessionId, text: String) {
        let next = (!text.is_empty()).then_some(text);
        let sig = self.fleeting_signal(&session);
        if sig.with_untracked(|now| now.saying != next) {
            batch(|| {
                sig.update(|now| now.saying = next);
                self.bump_timeline_rev(&session);
            });
        }
    }

    fn hear_busy(&self, session: SessionId, text: Option<String>, since_ms: Option<u64>) {
        match text {
            Some(text) => {
                let sig = self.fleeting_signal(&session);
                if sig.with_untracked(|now| now.busy.as_deref() != Some(text.as_str()) || now.busy_since_ms != since_ms)
                {
                    batch(|| {
                        sig.update(|now| (now.busy, now.busy_since_ms) = (Some(text), since_ms));
                        self.bump_timeline_rev(&session);
                    });
                }
            }
            None => {
                if let Some(sig) = self.fleeting.with(|all| all.get(&session).copied())
                    && sig.with_untracked(|now| now.busy.is_some())
                {
                    batch(|| {
                        sig.update(|now| (now.busy, now.busy_since_ms) = (None, None));
                        self.bump_timeline_rev(&session);
                    });
                }
            }
        }
    }

    fn take_quiet_send(&self, session: &SessionId) -> bool {
        self.quiet_sends.with(|all| all.iter().position(|id| id == session).map(|at| all.remove(at)).is_some())
    }

    fn hear_started(&self, session: SessionId) {
        if self.take_quiet_send(&session) {
            return;
        }
        batch(|| {
            let known = self.sessions.with_untracked(|all| Self::is_session_known(all, &session));
            let mut follow = true;
            let mut promoted_seq = None;
            if self.starting.with_untracked(Option::is_some) {
                self.starting.update(|starting| {
                    (follow, promoted_seq) = resolve_started(starting, &session, known);
                });
            }
            let has_attached = self.sent_along.with_untracked(|all| all.contains_key(&session));
            let mut promoted_attachments = false;
            if self.pending_first_attachments.with_untracked(|all| all.contains_key(&SessionId(STARTING_ID.to_owned())))
            {
                self.pending_first_attachments.update(|all| {
                    promoted_attachments = promote_pending_attachments(all, &session, has_attached);
                });
            }
            if promoted_attachments {
                self.bump_timeline_rev(&session);
            }
            if let Some(seq) = promoted_seq {
                self.unfolded.with(|all| {
                    if let Some(folds) = all.remove(&SessionId(STARTING_ID.to_owned())) {
                        all.entry(session.clone()).or_insert(folds);
                    }
                });
                self.started_view.set(Some((session.clone(), seq)));
            }
            if follow && self.is_shown_host_untracked() {
                self.open_as(Some(session));
                self.drafts.fork_opened();
            }
        });
    }

    fn hear_taken(&self, said: Said) {
        if let Some(outgoing) = self.outgoing.with(|all| all.remove(&said)) {
            device_files::handed_over(outgoing.said.attached.iter().filter_map(|item| match item {
                DraftAttachment::Local(file) => Some(file.as_path()),
                DraftAttachment::Remote(_) => None,
            }));
            if let Some(seq) = outgoing.pending_role {
                if let Some(parent) = outgoing.line.1 {
                    self.mark_pending_role_taken(parent, seq);
                }
            } else if let Some((sidecar_host, sidecar_id, seq)) = outgoing.pending_sidecar_message {
                sidecar_host.mark_pending_sidecar_message_taken(sidecar_id, seq);
            } else if let Some(session) = outgoing.line.1
                && let Some(seq) = outgoing.pending_follow_up_message
            {
                self.mark_pending_follow_up_message_taken(session, seq);
            }
        }
    }

    fn hear_unsent(&self, said: Said, why: String) {
        if let Some(outgoing) = self.outgoing.with(|all| all.remove(&said)) {
            self.put_back(outgoing, why);
        }
    }

    fn hear_github_list(&self, asked: &Call, list: Result<Box<GitHubList>, String>) {
        match list {
            Ok(list) => self.github.update(|g| g.listed(asked, *list)),
            Err(why) if self.github.with_untracked(|g| g.list_request.as_ref() == Some(asked)) => {
                self.hear_refused(why)
            }
            // Nothing shown waits for it any more.
            Err(_) => {}
        }
    }

    fn hear_github_detail(&self, detail: GitHubDetail) {
        self.github.update(|g| g.told(detail));
    }

    fn insert_bounded<K: Eq + std::hash::Hash, V>(map: &mut HashMap<K, V>, cap: usize, key: K, val: V) {
        if map.len() >= cap && !map.contains_key(&key) {
            map.clear();
        }
        map.insert(key, val);
    }

    fn hear_github_check_log(&self, commit: String, check: String, url: String, log: String) {
        self.github.update(|g| {
            let key = (commit, check, url);
            g.check_log_errors.remove(&key);
            if g.check_log_loading.as_ref() == Some(&key) {
                g.check_log_loading = None;
            }
            Self::insert_bounded(&mut g.check_logs, 16, key, log);
        });
    }

    fn hear_github_pull_files(&self, repo: String, number: u64, head: String, files: Vec<icebow_proto::PullFile>) {
        self.github.update(|g| {
            let key = (repo, number, head);
            g.pull_files_errors.remove(&key);
            if g.pull_files_loading.as_ref() == Some(&key) {
                g.pull_files_loading = None;
            }
            Self::insert_bounded(&mut g.pull_files, 16, key, files);
        });
    }

    fn hear_opened(&self, session: SessionId, openers: Vec<Opener>, opener: Option<String>) {
        let heard = Shown { session, loaded: true, openers, opener };
        let news = |shown: &Option<Shown>| {
            shown.as_ref().is_some_and(|shown| shown.session == heard.session && *shown != heard)
        };
        if self.shown.with_untracked(news) {
            self.shown.set(Some(heard));
        }
    }

    fn device_ids(devices: &[icebow_proto::Device]) -> Vec<DeviceId> {
        devices.iter().map(|device| device.id.clone()).collect()
    }

    pub(super) fn should_refresh_computers_on_devices(
        elsewhere: bool,
        prev: &[icebow_proto::Device],
        next: &[icebow_proto::Device],
    ) -> bool {
        // Remote clients must re-query `Call::Computers` on every `Event::Devices` because
        // `Pairing::join` emits `Event::Devices` with the same `device_ids` right after `Open::Pair`
        // (when the newly paired computer's `hosts/<id>/host.json` did not exist yet), and peer
        // presence transitions (`here: false -> true`) also indicate freshly reachable computers.
        elsewhere || Self::device_ids(prev) != Self::device_ids(next)
    }

    fn hear_devices(&self, devices: Vec<icebow_proto::Device>) {
        if devices.len() > self.devices.with_untracked(Vec::len) {
            self.invited.set(None);
        }
        if self.devices.with_untracked(|prev| Self::should_refresh_computers_on_devices(self.elsewhere, prev, &devices))
        {
            self.ask(Call::Computers {});
        }
        self.devices.set(devices);
    }

    fn hear_settings(&self, settings: HostSettings) {
        self.checking_agents.set(false);
        self.heard_updating(&settings);
        let prev_rex: Option<Vec<(String, icebow_proto::RexHostState, usize, usize)>> =
            self.settings.with_untracked(|cur| {
                cur.as_ref().map(|st| {
                    st.rex_hosts.iter().map(|h| (h.id.clone(), h.state, h.session_count, h.blocked_count)).collect()
                })
            });
        let prev_rex_identities: Vec<(String, String, String)> = self.settings.with_untracked(|cur| {
            cur.as_ref()
                .map(|st| st.rex_hosts.iter().map(|h| (h.id.clone(), h.label.clone(), h.host.clone())).collect())
                .unwrap_or_default()
        });
        let mut paused_or_removed_rex_hosts: Vec<String> = Vec::new();
        for h in &settings.rex_hosts {
            if !h.enabled {
                paused_or_removed_rex_hosts.push(h.id.clone());
                paused_or_removed_rex_hosts.push(h.label.clone());
                paused_or_removed_rex_hosts.push(h.host.clone());
            }
        }
        for (pid, plabel, phost) in prev_rex_identities {
            if !settings.rex_hosts.iter().any(|h| h.id == pid) {
                paused_or_removed_rex_hosts.push(pid);
                paused_or_removed_rex_hosts.push(plabel);
                paused_or_removed_rex_hosts.push(phost);
            }
        }
        let next_rex_enabled: Vec<(String, bool)> =
            settings.rex_hosts.iter().map(|h| (h.id.clone(), h.enabled)).collect();
        let next_rex: Vec<(String, icebow_proto::RexHostState, usize, usize)> =
            settings.rex_hosts.iter().map(|h| (h.id.clone(), h.state, h.session_count, h.blocked_count)).collect();
        let has_connected_rex =
            settings.rex_hosts.iter().any(|h| h.enabled && h.state == icebow_proto::RexHostState::Connected);
        let prev_forges = self.settings.with_untracked(|cur| {
            cur.as_ref().map(|st| {
                (
                    st.github_disabled,
                    st.forge_connections
                        .iter()
                        .map(|c| (c.kind, c.host.clone(), c.configured, c.account.clone()))
                        .collect::<Vec<_>>(),
                )
            })
        });
        let next_forges = (
            settings.github_disabled,
            settings
                .forge_connections
                .iter()
                .map(|c| (c.kind, c.host.clone(), c.configured, c.account.clone()))
                .collect::<Vec<_>>(),
        );
        let prev_taking = self.settings.with_untracked(|cur| cur.as_ref().and_then(|st| st.taking.clone()));
        let selected_stale = self.agent.get_untracked().is_some_and(|chosen| {
            !settings.agents.is_empty()
                && !settings.agents.iter().any(|agent| agent.id == chosen && agent.found && !agent.disabled)
        });
        if selected_stale {
            self.agent.set(None);
            self.drafts.clear_preferred_for(self.place().home());
        } else if self.agent.get_untracked().is_none() && prev_taking.is_some() && prev_taking != settings.taking {
            self.drafts.clear_preferred_for(self.place().home());
        }
        let allow_tunnels = settings.allow_tunnels;
        let new_session_options = self.new_session_options_of(&settings);
        self.drafts.clear_preferred_matching(self.place().home(), &new_session_options);
        self.settings.set(Some(settings));
        self.rex_clear_errors_for_hosts(&paused_or_removed_rex_hosts);
        if next_rex_enabled.is_empty() {
            if self.rex_list.with_untracked(Option::is_some) {
                self.rex_list.set(None);
            }
        } else {
            let needs_prune = self.rex_list.with_untracked(|cur| {
                cur.as_ref().is_some_and(|list| {
                    list.hosts.iter().any(|h| match next_rex_enabled.iter().find(|(id, _)| id == &h.id) {
                        None => true,
                        Some((_, false)) => h.enabled || h.state != icebow_proto::RexHostState::Disconnected,
                        Some((_, true)) => false,
                    })
                })
            });
            if needs_prune {
                self.rex_list.update(|cur| {
                    if let Some(list) = cur.as_mut() {
                        list.hosts.retain(|h| next_rex_enabled.iter().any(|(id, _)| id == &h.id));
                        for h in &mut list.hosts {
                            if next_rex_enabled.iter().any(|(id, enabled)| id == &h.id && !*enabled) {
                                h.enabled = false;
                                h.state = icebow_proto::RexHostState::Disconnected;
                            }
                        }
                    }
                });
            }
        }
        if prev_forges.as_ref() != Some(&next_forges) {
            self.invalidate_forge_repos();
        }
        if self.elsewhere && !allow_tunnels {
            let released = self.tunnels.get_untracked();
            if !released.is_empty() {
                self.stop_all_forwards();
                self.announce_released_tunnels(&released, tunnels::TunnelReleaseReason::TunnelsDisabled);
            }
        }
        let needs_rex_list = has_connected_rex
            && (prev_rex.as_ref() != Some(&next_rex) || self.rex_list.with_untracked(Option::is_none));
        if needs_rex_list && !self.rex.with_untracked(|r| r.list_loading) {
            self.rex_refresh_list(None);
        }
    }

    fn hear_permissions(&self, stand: Permissions) {
        if self.permissions.with_untracked(|now| now.as_ref() != Some(&stand)) {
            self.permissions.set(Some(stand));
        }
    }

    fn hear_picture(&self, picture: icebow_proto::Picture) {
        if self.looking.with_untracked(Option::is_some) {
            let mut clip_changed = false;
            let now = unix_ms();
            let mut delay = Duration::from_millis(200);
            self.looking.update(|looking| {
                if let Some(looking) = looking.as_mut() {
                    clip_changed = looking.shown(picture.clone());
                    delay = looking.next_delay(now, false);
                }
            });
            if clip_changed && self.clipboard_sync.enabled.get_untracked() {
                self.pull_remote_clipboard(false);
            }
            self.look_in(delay);
        }
    }

    fn hear_picture_unchanged(&self, clipboard_seq: Option<u64>) {
        if self.looking.with_untracked(Option::is_some) {
            let mut clip_changed = false;
            let now = unix_ms();
            let mut delay = Duration::from_millis(320);
            self.looking.update(|looking| {
                if let Some(looking) = looking.as_mut() {
                    clip_changed = looking.unchanged(clipboard_seq);
                    delay = looking.next_delay(now, true);
                }
            });
            if clip_changed && self.clipboard_sync.enabled.get_untracked() {
                self.pull_remote_clipboard(false);
            }
            self.look_in(delay);
        }
    }

    fn hear_picture_refused(&self, why: String) {
        if self.looking.with_untracked(Option::is_some) {
            let msg = SharedString::from(why);
            self.looking.update(|looking| looking.iter_mut().for_each(|looking| looking.refuse(msg.clone())));
        }
    }

    fn hear_remote_clipboard(&self, content: icebow_proto::ClipboardContent) {
        let notify = self.clipboard_sync.pending_notify.replace(false);
        let Some(text) = content.text.filter(|t| !t.is_empty()) else {
            if notify {
                self.flash_clipboard_status(tr("app.host_hear.remote_clipboard_is_empty"));
            }
            return;
        };
        let is_echo = self.clipboard_sync.last_pushed.with(|last| last.as_deref() == Some(text.as_str()));
        if is_echo && !notify {
            return;
        }
        drop(set_clipboard_text(text));
        if notify {
            self.flash_clipboard_status(tr_args_string(
                "app.host_hear.copied_from_name",
                &[("name", &self.computer_name())],
            ));
        } else {
            self.flash_clipboard_status(tr("app.host_hear.synced_clipboard"));
        }
    }

    pub(super) fn upsert_canvas(list: &mut Vec<Canvas>, incoming: &Canvas) -> (bool, bool) {
        if let Some(existing) = list
            .iter_mut()
            .find(|c| c.scope == incoming.scope && c.producer == incoming.producer && c.id == incoming.id)
        {
            let became_auto = existing.focus == CanvasFocus::Passive && incoming.focus == CanvasFocus::Auto;
            *existing = incoming.clone();
            (false, became_auto)
        } else {
            list.push(incoming.clone());
            (true, false)
        }
    }

    fn hear_canvas(&self, incoming: Canvas) {
        let key = CanvasKey::new(incoming.scope.clone(), incoming.producer.clone(), incoming.id.clone());
        let focus = incoming.focus;
        let mut is_new = false;
        let mut became_auto = false;
        batch(|| {
            self.canvases.update(|list| {
                (is_new, became_auto) = Self::upsert_canvas(list, &incoming);
            });
            if (is_new || became_auto) && focus == CanvasFocus::Auto {
                self.queue_canvas_open(key, false);
            } else if focus == CanvasFocus::Passive {
                self.remove_pending_canvas(&key);
            }
        });
    }

    fn hear_canvas_removed(&self, scope: CanvasScope, producer: String, id: String) {
        let key = CanvasKey::new(scope.clone(), producer.clone(), id.clone());
        batch(|| {
            self.canvases.update(|list| {
                list.retain(|c| !(c.scope == scope && c.producer == producer && c.id == id));
            });
            self.remove_pending_canvas(&key);
        });
    }

    fn hear_plugin_answered(
        &self,
        scope: CanvasScope,
        plugin: String,
        canvas: String,
        call_id: String,
        result: Result<serde_json::Value, String>,
    ) {
        let seq = self.plugin_answer_seq.with(|s| {
            *s = s.wrapping_add(1).max(1);
            *s
        });
        self.plugin_answers.update(|list| {
            if list.len() >= 64 {
                list.drain(..list.len() - 63);
            }
            list.push(PluginAnswerEntry { seq, scope, plugin, canvas, call_id, result });
        });
    }

    fn hear_role_invoked(&self, parent: SessionId, child: SessionId, host: Option<HostId>, role: String) {
        let next = self.role_invoked.with_untracked(|cur| cur.as_ref().map_or(1, |(_, _, _, _, t)| t + 1));
        self.role_invoked.set(Some((parent, child, host, role, next)));
    }

    fn hear_session_files(&self, session: SessionId, from: String, files: Vec<HandedFile>) {
        self.heard_files(Files { session, from: Some(from), files, attached: false });
    }

    fn hear_file_read(&self, session: SessionId, requested: Option<String>, file: ShownFile, from: Option<String>) {
        let host_home = self.home.with_untracked(|h| h.as_ref().map(|s| s.to_string()));
        let matches_target = |target_path: &str| {
            if let Some(req) = requested.as_deref() {
                req == target_path
            } else {
                read_file_path_matches(target_path, &file, host_home.as_deref())
            }
        };
        let matched = self.read_file_target.with(|slot| {
            if slot.as_ref().is_some_and(|(s, p)| *s == session && matches_target(p)) {
                slot.take().is_some()
            } else {
                false
            }
        });
        if !matched {
            return;
        }
        let pending_picture = self.pending_picture_file.with(|slot| {
            if slot.as_ref().is_some_and(|(of, p)| *of == session && matches_target(p)) { slot.take() } else { None }
        });
        if pending_picture.is_some() {
            let name = SharedString::from(file.name.clone());
            let path = file.path.clone();
            let candidate = OpenedFile { session: session.clone(), path, name: name.clone(), loaded: Some(file), from };
            let within_limit = candidate.loaded.as_ref().is_some_and(|loaded| loaded.bytes <= MAX_AUTO_IMAGE_PREVIEW);
            if within_limit && let Some(url) = super::image_preview_url(&candidate) {
                self.show_pictures(vec![(name, SharedString::from(url))], 0, Some(session));
                return;
            }
            if candidate.from.is_none()
                && candidate.loaded.as_ref().is_some_and(|loaded| icebow_proto::shows_kept_pictures(&loaded.text))
                && self.sent_along.with_untracked(|all| !all.contains_key(&session))
            {
                self.ask(Call::Attached { session });
            }
            self.opened_file.set(Some(candidate));
            return;
        }
        let matches = self.opened_file.with_untracked(|open| {
            open.as_ref().is_some_and(|open| open.session == session && matches_target(&open.path))
        });
        if matches {
            if from.is_none()
                && icebow_proto::shows_kept_pictures(&file.text)
                && self.sent_along.with_untracked(|all| !all.contains_key(&session))
            {
                self.ask(Call::Attached { session: session.clone() });
            }
            let name = SharedString::from(file.name.clone());
            let path = file.path.clone();
            self.opened_file.set(Some(OpenedFile { session, path, name, loaded: Some(file), from }));
        }
    }

    fn hear_artifacts(&self, session: SessionId, artifacts: Vec<ArtifactFile>) {
        self.artifacts.update(|all| {
            all.insert(session.clone(), artifacts.clone());
        });
        let pending = self
            .pending_artifact_open
            .with(|slot| if slot.as_ref().is_some_and(|(of, _)| *of == session) { slot.take() } else { None });
        if let Some((_, query)) = pending {
            if artifacts.is_empty() {
                self.say(tr("app.host_hear.no_artifacts_in_this_session_yet"));
            } else if let Some(chosen) = pick_artifact(&artifacts, query.as_deref()) {
                self.read_file(&session, &chosen.path);
            } else if let Some(q) = query {
                self.say(tr_args_string("app.host_hear.no_artifact_matching_query", &[("query", &q)]));
            }
        }
    }

    fn hear_attached(&self, session: SessionId, from: String, files: Vec<HandedFile>) {
        let along = timeline::Attached { from: from.clone(), files: files.clone() };
        batch(|| {
            self.sent_along.update(|all| drop(all.insert(session.clone(), along)));
            if self.pending_first_attachments.with_untracked(|all| all.contains_key(&session)) {
                self.pending_first_attachments.update(|all| drop(all.remove(&session)));
            }
            self.bump_timeline_rev(&session);
        });
        self.heard_files(Files { session, from: Some(from), files, attached: true });
    }

    fn fail_github_loading(&self, why: &str) {
        self.github.update(|g| {
            if g.list_loading {
                g.list_error = Some(why.to_owned());
            }
            if g.detail_loading {
                g.detail_error = Some(why.to_owned());
            }
            g.list_loading = false;
            g.detail_loading = false;
            g.list_interrupted = false;
            g.detail_interrupted = false;
            if let Some(key) = g.check_log_loading.take() {
                g.check_log_errors.insert(key, why.to_owned());
            }
            if let Some(key) = g.pull_files_loading.take() {
                g.pull_files_errors.insert(key, why.to_owned());
            }
        });
    }

    fn clear_unloaded_views(&self, why: &str) -> bool {
        let mut cleared = false;
        if self.looking.with_untracked(|looking| looking.as_ref().is_some_and(|l| l.waiting() && l.size().is_none())) {
            let msg = SharedString::from(why.to_owned());
            self.looking.update(|looking| looking.iter_mut().for_each(|looking| looking.refuse(msg.clone())));
            cleared = true;
        }
        if self.shown.with_untracked(|shown| shown.as_ref().is_some_and(|shown| !shown.loaded)) {
            self.shown.set(None);
            cleared = true;
        }
        if self.pending_artifact_open.replace(None).is_some() {
            cleared = true;
        }
        if self.files.with_untracked(|files| files.as_ref().is_some_and(|files| files.from.is_none())) {
            self.files.set(None);
            cleared = true;
        }
        if self.pending_picture_file.replace(None).is_some() {
            self.read_file_target.replace(None);
            cleared = true;
        }
        if self.opened_file.with_untracked(|open| open.as_ref().is_some_and(|open| open.loaded.is_none())) {
            self.read_file_target.replace(None);
            self.opened_file.set(None);
            cleared = true;
        }
        if self.browse_queue.with(|q| q.pop_front().is_some()) {
            cleared = true;
        }
        self.tree.update(FileTree::clear_inflight);
        cleared
    }

    fn hear_preview_command(&self, request_id: String, session: SessionId, command: icebow_proto::PreviewCommand) {
        let next_seq = self.preview_command_seq.with(|seq| {
            *seq = seq.saturating_add(1);
            *seq
        });
        self.preview_commands.update(|all| {
            all.push(IncomingPreviewCommand { seq: next_seq, request_id, session, command });
            if all.len() > 32 {
                let drop_count = all.len() - 32;
                all.drain(0..drop_count);
            }
        });
    }

    fn hear_rex_list(&self, mut list: icebow_proto::RexListSnapshot) {
        self.apply_pending_rex_ops(&mut list);
        let live_blocks: Vec<(&str, &str, &str, &str)> = list
            .hosts
            .iter()
            .flat_map(|h| {
                h.sessions.iter().flat_map(move |s| {
                    s.blocks
                        .iter()
                        .map(move |b| (h.id.as_str(), h.label.as_str(), s.session_id.as_str(), b.block_id.as_str()))
                })
            })
            .collect();
        let matches_live_or_target = |key: &(String, String, String), target: Option<&(String, String, String)>| {
            target.is_some_and(|(th, ts, tb)| {
                (*th == key.0 || th.eq_ignore_ascii_case(&key.0)) && *ts == key.1 && *tb == key.2
            }) || live_blocks.iter().any(|(hid, hlabel, sid, bid)| {
                (*hid == key.0 || hid.eq_ignore_ascii_case(&key.0) || hlabel.eq_ignore_ascii_case(&key.0))
                    && *sid == key.1
                    && *bid == key.2
            })
        };
        if self.rex_list.with_untracked(|cur| cur.as_ref() != Some(&list)) {
            self.rex_list.set(Some(list.clone()));
        }
        let needs_rex_update = self.rex.with_untracked(|r| {
            let target = r.pane_target.as_ref();
            r.list_loading
                || r.list_error.is_some()
                || r.panes.keys().any(|k| !matches_live_or_target(k, target))
                || r.pane_errors.keys().any(|k| !matches_live_or_target(k, target))
                || r.pane_exited_keys.iter().any(|k| !matches_live_or_target(k, target))
        });
        if needs_rex_update {
            self.rex.update(|r| {
                r.list_loading = false;
                r.list_error = None;
                let target = r.pane_target.clone();
                let t_ref = target.as_ref();
                r.panes.retain(|k, _| matches_live_or_target(k, t_ref));
                r.pane_errors.retain(|k, _| matches_live_or_target(k, t_ref));
                r.pane_exited_keys.retain(|k| matches_live_or_target(k, t_ref));
            });
        }
    }

    fn hear_rex_read(&self, pane: icebow_proto::RexPaneSnapshot) {
        // Keep the cached list's block metadata in sync with live pane updates so badges in
        // the Rex panel, Glance, and Command Palette reflect status recovery immediately,
        // without notifying `rex_list` subscribers when only terminal output changed.
        let metadata_changed = self.rex_list.with_untracked(|list| {
            list.as_ref()
                .and_then(|l| l.hosts.iter().find(|h| h.id == pane.host_id || h.label.eq_ignore_ascii_case(&pane.host)))
                .and_then(|h| h.sessions.iter().find(|s| s.session_id == pane.session_id))
                .and_then(|s| s.blocks.iter().find(|b| b.block_id == pane.block_id))
                .is_some_and(|blk| {
                    blk.title != pane.title
                        || blk.pwd != pane.pwd
                        || blk.program_state != pane.program_state
                        || blk.program_kind != pane.program_kind
                        || blk.program_detail != pane.program_detail
                        || blk.process != pane.process
                        || blk.process_ancestors != pane.process_ancestors
                })
        });
        if metadata_changed {
            self.rex_list.update(|list| {
                if let Some(list) = list.as_mut()
                    && let Some(host) =
                        list.hosts.iter_mut().find(|h| h.id == pane.host_id || h.label.eq_ignore_ascii_case(&pane.host))
                    && let Some(sess) = host.sessions.iter_mut().find(|s| s.session_id == pane.session_id)
                    && let Some(blk) = sess.blocks.iter_mut().find(|b| b.block_id == pane.block_id)
                {
                    blk.title = pane.title.clone();
                    blk.pwd = pane.pwd.clone();
                    blk.program_state = pane.program_state.clone();
                    blk.program_kind = pane.program_kind.clone();
                    blk.program_detail = pane.program_detail.clone();
                    blk.process = pane.process.clone();
                    blk.process_ancestors = pane.process_ancestors.clone();
                }
            });
        }
        self.rex.update(|r| {
            let key = (pane.host_id.clone(), pane.session_id.clone(), pane.block_id.clone());
            r.pane_errors.remove(&key);
            r.pane_exited_keys.remove(&key);
            r.panes.insert(key, pane.clone());
            let matches = r.pane_target.as_ref().is_none_or(|(host, sess, blk)| {
                (*host == pane.host_id || host.eq_ignore_ascii_case(&pane.host))
                    && *sess == pane.session_id
                    && *blk == pane.block_id
            });
            if matches {
                r.pane = Some(pane);
                r.pane_loading = false;
                r.pane_error = None;
            }
        });
    }

    fn hear_rex_output(
        &self,
        host_id: String,
        session_id: String,
        block_id: String,
        data: Vec<u8>,
        fresh: bool,
        nonce: Option<u64>,
    ) {
        let signals = self.rex_feed_signals();
        let delta = self.rex_feed.with(|feed| feed.take(&host_id, &session_id, &block_id, data, fresh, nonce));
        delta.apply(signals);
        let key = (host_id, session_id, block_id);
        let clear_primary = self.rex.with_untracked(|r| {
            r.pane_errors.contains_key(&key)
                || r.pane_target.as_ref().is_some_and(|(h, s, b)| {
                    (*h == key.0 || h.eq_ignore_ascii_case(&key.0)) && *s == key.1 && *b == key.2
                }) && (r.pane_loading || r.pane_error.is_some())
        });
        if clear_primary {
            self.rex.update(|r| {
                r.pane_errors.remove(&key);
                if r.pane_target.as_ref().is_some_and(|(h, s, b)| {
                    (*h == key.0 || h.eq_ignore_ascii_case(&key.0)) && *s == key.1 && *b == key.2
                }) {
                    r.pane_loading = false;
                    r.pane_error = None;
                }
            });
        }
    }

    fn hear_rex_error(&self, host_id: String, session_id: String, block_id: String, error: String) {
        if self.rex_host_disabled_untracked(&host_id) {
            self.rex_clear_host_errors(&host_id);
            return;
        }
        self.rex.update(|r| {
            let gone = r.pane_live && super::rex::pane_gone(&error, &session_id, &block_id);
            if !block_id.is_empty() {
                let key = (host_id.clone(), session_id.clone(), block_id.clone());
                if gone {
                    r.pane_exited_keys.insert(key.clone());
                    r.pane_errors.remove(&key);
                } else {
                    r.pane_errors.insert(key, error.clone());
                }
            }
            let matches = r.pane_target.as_ref().is_none_or(|(host, sess, blk)| {
                (*host == host_id || host.eq_ignore_ascii_case(&host_id))
                    && *sess == session_id
                    && (block_id.is_empty() || *blk == block_id)
            });
            if matches {
                r.pane_loading = false;
                r.pane_exited = gone;
                r.pane_error = (!gone).then_some(error);
            }
        });
    }

    fn hear_rex_started(&self, started: icebow_proto::RexStartOutcome) {
        self.rex.update(|r| {
            r.starting = false;
            r.start_error = None;
            r.start_seq = r.start_seq.saturating_add(1);
            r.last_started = Some(started);
        });
        self.rex_refresh_list(None);
    }

    fn hear_rex_pane_added(&self, mut added: icebow_proto::RexStartOutcome) {
        self.apply_added_rex_pane(&mut added);
        self.rex.update(|r| {
            r.adding_pane = false;
            r.added_seq = r.added_seq.saturating_add(1);
            r.last_added = Some(added);
        });
        self.rex_refresh_list(None);
    }

    fn hear_rex_add_pane_failed(&self, host: &str, session: &str, why: String) {
        self.rex_pending_ops.with(|pending| pending.remove_add_intents_for(host, session));
        self.rex.update(|r| {
            r.adding_pane = false;
            r.pane_error = Some(why.clone());
        });
        self.say(why);
    }

    fn hear_rex_sent(&self, sent: icebow_proto::RexSendOutcome) {
        let host_key = if sent.host_id.is_empty() { sent.host.clone() } else { sent.host_id.clone() };
        let session_id = sent.session_id.clone();
        let block_id = sent.block_id.clone();
        let live = self.rex.with_untracked(|r| r.pane_live);
        self.rex.update(|r| {
            r.sending = false;
            r.last_sent = Some(sent);
        });
        // When live watch is already active, the host pushes updates immediately on write/events;
        // otherwise trigger a short follow-up read + list refresh so the UI stays current.
        let host = *self;
        self.task(async move {
            if !live {
                timer(Duration::from_millis(350)).await;
                if !host.ended.get_untracked() {
                    host.rex_read_pane(host_key, session_id, block_id, Some(120));
                }
            }
            timer(Duration::from_millis(500)).await;
            if !host.ended.get_untracked() {
                host.rex_refresh_list(None);
            }
        });
    }

    fn fail_rex_loading(&self, why: &str) -> bool {
        let was_loading = self.rex.with_untracked(|r| r.list_loading || r.pane_loading || r.sending || r.starting);
        if was_loading {
            self.rex.update(|r| {
                if r.list_loading {
                    r.list_error = Some(why.to_owned());
                }
                if r.pane_loading {
                    r.pane_error = Some(why.to_owned());
                }
                if r.starting {
                    r.start_error = Some(why.to_owned());
                }
                r.list_loading = false;
                r.pane_loading = false;
                r.sending = false;
                r.starting = false;
            });
        }
        was_loading
    }

    pub(crate) fn board_post(&self, session: &SessionId, body: String) {
        if !self.ask(Call::BoardPost { session: session.clone(), body, from_user: true, author_session: None }) {
            self.say(tr("common.host_did_not_hear"));
        }
    }

    /// Adds a task to the team led by `root`, or changes one. Says whether the host could be asked.
    pub(crate) fn change_task(&self, root: &SessionId, edit: TeamTaskEdit) -> bool {
        let call = Call::BoardTask { session: root.clone(), edit, from_user: true, author_session: None };
        let asked = untracked(|| self.connected()) && self.ask(call);
        if !asked {
            self.say(tr("common.host_did_not_hear"));
        }
        asked
    }

    fn hear_team_read_failed(&self, root: SessionId, why: String) {
        let mut wait = None;
        self.teams.update(|teams| wait = teams.fail(&root));
        let Some(wait) = wait else { return self.say(why) };
        let host = *self;
        self.task(async move {
            timer(wait).await;
            if !host.ended.get_untracked() {
                host.teams.update(|teams| teams.retry(&root));
            }
        });
    }

    fn hear_refused(&self, why: String) {
        let was_trying = self.trying.get_untracked();
        let was_adding = self.adding.get_untracked().is_some();
        let was_gh_loading = self.github.with_untracked(|g| {
            g.list_loading || g.detail_loading || g.check_log_loading.is_some() || g.pull_files_loading.is_some()
        });
        self.trying.set(false);
        self.adding.set(None);
        if was_gh_loading {
            self.fail_github_loading(&why);
        }
        let was_rex_loading = self.fail_rex_loading(&why);
        let was_forking = self.drafts.clear_fork_hold();
        let was_view_loading = self.clear_unloaded_views(&why);
        if !(was_trying || was_adding || was_gh_loading || was_rex_loading || was_forking || was_view_loading) {
            self.simulators.refused(&why);
        }
        self.say(why);
    }
}
