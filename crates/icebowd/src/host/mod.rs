//! The host on this computer: its sessions, the devices and computers it is paired with, its
//! settings and agents, and what its sessions leave to look at. A device's call comes in through
//! `answer`, which hands it to the part that owns it.

mod activity;
mod apps;
mod asking;
mod bridge;
mod devices;
mod git;
mod github;
mod jobs;
pub(crate) mod plugins;
mod results;
mod sessions;
pub(crate) mod setup;
mod shared;
mod waits;

use std::{
    path::Path,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU8, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    AutoMerge, Call, ConsultSidecar, DeviceId, Event, Frame, HostActivity, HostId, HostSettings, KeeperState,
    PasswordAsk, Saying, Seq, SessionId, Simulator,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};

#[cfg(test)]
pub(in crate::host) use self::bridge::open_plugins;
use self::{
    activity::Activity,
    apps::{Apps, PreviewHub},
    bridge::open_plugins_with_bridge,
    devices::{Browsers, Pairing, Pushes, RexBridge, RexSessionDelivery, Simulators},
    git::{
        branches,
        ci_watch::{CiHook, CiWatch, Merge},
    },
    github::GitHub,
    jobs::{Jobs, Schedules, StartRequest},
    plugins::{HostConnectors, PluginManager, fence_untrusted},
    results::Results,
    sessions::Sessions,
    setup::Setup,
    shared::{Settings, Shared},
    waits::{Claims, Unlocks},
};
pub(crate) use self::{
    apps::App,
    asking::CallerAnswer,
    bridge::wrap_untrusted_plugin_output,
    plugins::{SpeechAsk, SpeechGiven},
    sessions::MOST_HOPS,
    shared::{Awaited, Change, Screen, schedule_book::words as schedule_words, wait_user_steer},
};
use crate::{
    agent::{Agents, KnownAgent},
    files::forge::{ForgeConnectors, ForgeRegistry},
    machine::{editors::Editor, program::Program, screen, terminals::Terminals},
    store::Timed,
};
pub use devices::door_at;
pub(crate) use devices::{
    LetIn, RexBlockKey, RexHubEvent, RexJobRequest, RexStreamGuard, RexStreamSubscription, icebow_client_actions,
};
pub use git::credential::run_git_credential;

pub(crate) struct Host {
    shared: Arc<Shared>,
    forges: Arc<ForgeConnectors>,
    forge: Arc<ForgeRegistry>,
    forge_repos: Arc<git::forge::ForgeReposCache>,
    connectors: Arc<HostConnectors>,
    sessions: Arc<Sessions>,
    schedules: Arc<Schedules>,
    plugins: Arc<PluginManager>,
    pairing: Arc<Pairing>,
    browsers: Browsers,
    rex: Arc<RexBridge>,
    setup: Arc<Setup>,
    results: Arc<Results>,
    jobs: Arc<Jobs>,
    ci: Arc<CiWatch>,
    github: Arc<GitHub>,
    git: git::acts::GitActs,
    simulators: Arc<Simulators>,
    claims: Arc<Claims>,
    unlocks: Arc<Unlocks>,
    activity: Arc<Activity>,
    pushes: Arc<Pushes>,
    preview: Arc<PreviewHub>,
    apps: Apps,
    asking: AtomicU8,
    password_ask: Mutex<Option<PasswordAsk>>,
    /// Has the system's prompts looked for at once.
    prompt_soon: Arc<Notify>,
}

fn own_screen(screen: Screen, what: &str) -> Result<()> {
    if screen == Screen::Elsewhere {
        bail!("{what} on the host's own screen.")
    }
    Ok(())
}

impl Host {
    pub(crate) fn open(
        home: &Path,
        pace: Duration,
        given: Option<Vec<String>>,
        agents: Vec<KnownAgent>,
        editors: Vec<Editor>,
        tool: Option<Program>,
        terminals: Arc<Terminals>,
    ) -> Result<Arc<Self>> {
        let shared = Shared::open(home)?;
        let forges = ForgeConnectors::open(home)?;
        let forge = ForgeRegistry::new(forges.clone());
        let forge_repos = Arc::new(git::forge::ForgeReposCache::default());
        let connectors = HostConnectors::open(home)?;
        forges.attach_oauth(connectors.clone());
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let conns = connectors.clone();
            let shared_for_auth = shared.clone();
            rt.spawn(async move {
                if conns.refresh_broker_providers().await {
                    shared_for_auth.tell(Change::Settings);
                }
            });
        }
        let pairing = Pairing::new(shared.clone());
        let rex = RexBridge::new(shared.clone(), pairing.clone(), pairing.tsnet_supervisor());
        {
            let rex_targets = rex.clone();
            pairing.set_extra_tsnet_targets(Arc::new(move || rex_targets.allowed_tsnet_targets()));
        }
        let setup = Setup::new(
            shared.clone(),
            forges.clone(),
            connectors.clone(),
            pairing.clone(),
            given,
            Agents::open(home, agents),
            terminals.clone(),
        );
        setup.attach_rex(rex.clone());
        let results = Results::new(shared.clone(), editors);
        let jobs = Jobs::new(shared.clone());
        let ci = CiWatch::new(shared.clone(), forge.clone());
        let github = GitHub::new(shared.clone(), forge.clone());
        let git = git::acts::GitActs::new(shared.clone(), forge.clone());
        let simulators = Simulators::new(shared.clone());
        let preview = Arc::new(PreviewHub::default());
        let (plugins, plugin_bridge) =
            open_plugins_with_bridge(home, &shared, jobs.clone(), connectors.clone(), preview.clone())?;
        plugins.attach_tsnet(pairing.tsnet_supervisor());
        plugins.attach_forges(forges.clone());
        forge.attach_plugin_bridge(plugins.clone());
        setup.attach_plugins(plugins.clone());
        results.attach_plugins(plugins.clone());
        let activity = Activity::new(shared.clone());
        let sessions = Sessions::open(
            shared.clone(),
            forge.clone(),
            setup.clone(),
            results.clone(),
            ci.clone(),
            plugins.clone(),
            activity.clone(),
            pace,
            tool,
            terminals,
        )?;
        plugin_bridge.attach_sessions(&sessions);
        let weak_sessions = Arc::downgrade(&sessions);
        let weak_setup_rex = Arc::downgrade(&setup);
        rex.attach_session_sender(Arc::new(move |said, origin| {
            let sessions =
                weak_sessions.upgrade().ok_or_else(|| anyhow::anyhow!("Icebow host sessions are not ready."))?;
            let mut said = said.clone();
            if said.session.is_none()
                && let Some(setup) = weak_setup_rex.upgrade()
            {
                let settings = setup.settings();
                let load = setup.active_agent_load();
                said.agent = crate::agent::routing::resolve_rex_start_agent(&settings, &load, said.agent.as_deref())?;
            }
            let sent = sessions.send_from_plugin(&said, origin, None)?;
            Ok(RexSessionDelivery { session: sent.session, turn: sent.turn, held: sent.held })
        }));
        let weak_sessions_consult = Arc::downgrade(&sessions);
        rex.attach_consult_handler(Arc::new(move |req| {
            let sessions = weak_sessions_consult
                .upgrade()
                .ok_or_else(|| anyhow::anyhow!("Icebow host sessions are not ready."))?;
            sessions.consult_sidecar(req, Screen::Elsewhere)
        }));
        let weak_results = Arc::downgrade(&results);
        rex.attach_handed_refresher(Arc::new(move |session| {
            if let Some(results) = weak_results.upgrade() {
                let _ = results.look_handed(session);
            }
            Ok(())
        }));
        let weak_setup = Arc::downgrade(&setup);
        let weak_pairing = Arc::downgrade(&pairing);
        rex.attach_computers_provider(Arc::new(move || {
            let Some(setup) = weak_setup.upgrade() else {
                return json!({ "computer": icebow_link::machine_name(), "agents": [], "paired_computers": [] });
            };
            let settings = setup.settings();
            let enabled: Vec<_> = settings.agents.iter().filter(|a| a.found && !a.disabled).collect();
            let handles = icebow_proto::provider_handles(enabled.iter().map(|a| (a.id.as_str(), a.name.as_str())));
            let agents: Vec<Value> = enabled
                .iter()
                .zip(handles.iter())
                .map(|(offer, h)| {
                    json!({
                        "id": offer.id,
                        "name": offer.name,
                        "handle": h.handle,
                        "default": settings.taking.as_deref().is_some_and(|u| u == offer.name || u == offer.id),
                        "default_model": icebow_proto::OptionKind::Model.chosen_name(&offer.options),
                        "signed_in": offer.signed_in,
                    })
                })
                .collect();
            let paired_computers: Vec<Value> = weak_pairing
                .upgrade()
                .map(|p| {
                    p.computers()
                        .into_iter()
                        .map(|c| {
                            let cached = p.cached_peer_info(&c.id);
                            json!({
                                "name": c.name,
                                "auto_allow": c.unasked,
                                "system": cached.as_ref().map(|i| i.system.as_str()),
                                "capabilities": cached.as_ref().map(|i| &i.machine.capabilities),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let resources = setup.resources();
            json!({
                "computer": if settings.name.is_empty() { icebow_link::machine_name() } else { Some(settings.name) },
                "system": settings.system,
                "capabilities": settings.machine.capabilities,
                "resources": resources,
                "auto_allow_here": settings.unasked,
                "agents": agents,
                "paired_computers": paired_computers,
            })
        }));
        let claims = Claims::new(shared.clone(), sessions.clone(), simulators.clone());
        let unlocks = Unlocks::new(shared.clone(), sessions.clone(), screen::locked);
        let browsers = Browsers::new(shared.clone(), pairing.clone());
        let pushes = Pushes::new(shared.clone(), devices::push_service());
        rex.attach_pushes(&pushes);
        plugin_bridge.attach_pushes(&pushes);
        let prompt_soon = Arc::new(Notify::new());
        rex.attach_prompt_soon(prompt_soon.clone());
        let asking = AtomicU8::new(screen::Asking::No.as_u8());
        let keepers = Arc::downgrade(&plugins);
        let standing =
            move |plugin: &str| keepers.upgrade().map_or(KeeperState::Off, |plugins| plugins.schedule_standing(plugin));
        let schedules = Arc::new(Schedules::new(shared.clone(), sessions.clone(), Box::new(standing)));
        plugin_bridge.attach_schedules(&schedules);
        let schedules_weak = Arc::downgrade(&schedules);
        sessions.on_session_done(move |session, says| {
            schedules_weak.upgrade().is_some_and(|s| s.on_session_done(session, says))
        });
        let host = Arc::new(Self {
            shared,
            schedules,
            forges,
            forge,
            forge_repos,
            connectors,
            sessions,
            plugins,
            browsers,
            pairing,
            rex,
            setup,
            results,
            jobs,
            ci,
            github,
            git,
            simulators,
            claims,
            unlocks,
            activity,
            pushes,
            preview,
            apps: Apps::default(),
            asking,
            password_ask: Mutex::default(),
            prompt_soon,
        });
        let of_host = Arc::downgrade(&host);
        plugin_bridge.attach_speakers(Box::new(move |session, device| {
            let host = of_host.upgrade().context("The host is shutting down.")?;
            host.speaker(session, device)
        }));
        Ok(host)
    }

    /// Starts what the host goes on doing by itself: keeping its agents up to date, telling paired
    /// computers of devices removed here, pushing its news to phones, and watching for the system's
    /// prompts, for changes that landed, for CI and for branches switched in its projects.
    pub(crate) fn begin(self: &Arc<Self>, configured_relays: Option<icebow_link::Relays>) {
        self.setup.keep_agents_up_to_date();
        if self.setup.github() {
            let setup = self.setup.clone();
            let forges = self.forges.clone();
            tokio::spawn(async move {
                setup.note_github(&forges.github_status().await);
            });
        }
        self.plugins.begin();
        self.watch_wake();
        self.pushes.watch();
        self.pairing.disown_later();
        let initial_relays = configured_relays
            .or_else(|| self.setup.relays().and_then(|r| icebow_link::Relays::named(&r).ok()))
            .unwrap_or(icebow_link::Relays::Public);
        self.pairing.begin_tsnet(initial_relays);
        self.rex.begin();
        self.watch_prompts();
        self.sessions.watch_landings();
        self.sessions.watch_waiting();
        self.sessions.watch_kept();
        self.schedules.watch();
        self.sessions.watch_logos();
        let wake_sessions = Arc::downgrade(&self.sessions);
        let settle_sessions = Arc::downgrade(&self.sessions);
        let ci_hook_sessions = Arc::downgrade(&self.sessions);
        let merging_host = Arc::downgrade(self);
        self.ci.watch(
            move |session, prompt| {
                if let Some(sessions) = wake_sessions.upgrade() {
                    let said = Saying { text: prompt, session: Some(session), ..Saying::default() };
                    let _ = sessions.send_automated(&said);
                }
            },
            move |session| {
                if let Some(sessions) = settle_sessions.upgrade() {
                    let _ = sessions.settle_seen(&session);
                }
            },
            move |hook| {
                if let Some(sessions) = ci_hook_sessions.upgrade() {
                    match hook {
                        CiHook::Failed { session, pr, failed, url, head_sha } => {
                            sessions.plugin_ci_failed(&session, pr, &failed, &url, &head_sha);
                        }
                        CiHook::Passed { session, pr, branch, head_sha } => {
                            sessions.plugin_ci_passed(&session, pr, &branch, &head_sha);
                        }
                        CiHook::PrMerged { session, pr, head_sha } => {
                            sessions.plugin_pr_merged(&session, pr, &head_sha);
                        }
                        CiHook::PrClosed { session, pr } => {
                            sessions.plugin_pr_closed(&session, pr);
                        }
                    }
                }
            },
            move |session, merge| {
                let Some(host) = merging_host.upgrade() else { return };
                tokio::spawn(async move {
                    let went = host.merge_pull(&merge, Some(&session)).await;
                    host.ci.auto_merge_ended(&session, merge.number, went);
                    host.sessions.in_front();
                });
            },
        );
        branches::watch(&self.shared, self.forge.clone());
        self.simulators.watch();
        self.claims.watch();
        self.activity.watch();
    }

    pub(crate) fn activity(&self) -> HostActivity {
        self.activity.current()
    }

    pub(crate) fn note_screen(&self, device: Option<&DeviceId>) {
        self.activity.note_screen(device);
    }

    pub(crate) fn preview_ui_connected(&self) {
        self.preview.ui_connected();
    }

    pub(crate) fn preview_ui_disconnected(&self) {
        self.preview.ui_disconnected();
    }

    pub(crate) fn set_preview_open(&self, was_open: &mut bool, open: bool) {
        self.preview.set_preview_open(was_open, open);
    }

    fn watch_wake(self: &Arc<Self>) {
        let (_, initial_recheck) = self.setup.sync_wake_with_deadline();
        let mut recheck_at = initial_recheck.map(|wait| tokio::time::Instant::now() + wait);
        let mut heard = self.shared.listen();
        let host = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                let check = tokio::select! {
                    () = async {
                        match recheck_at {
                            Some(at) => tokio::time::sleep_until(at).await,
                            None => std::future::pending().await,
                        }
                    } => true,
                    res = heard.recv() => match res {
                        Ok(Change::Shell(_) | Change::Busy { .. } | Change::Settings) => true,
                        Ok(_) => false,
                        Err(broadcast::error::RecvError::Lagged(_)) => true,
                        Err(broadcast::error::RecvError::Closed) => return,
                    }
                };
                if !check {
                    continue;
                }
                let Some(host) = host.upgrade() else { return };
                let (changed, next_recheck) = host.setup.sync_wake_with_deadline();
                recheck_at = next_recheck.map(|wait| tokio::time::Instant::now() + wait);
                if changed {
                    host.shared.tell(Change::Settings);
                }
            }
        });
    }

    fn watch_prompts(self: &Arc<Self>) {
        let pace_host = Arc::downgrade(self);
        let host = Arc::downgrade(self);
        screen::watch(
            self.prompt_soon.clone(),
            move || {
                let host = pace_host.upgrade()?;
                let active_remote = host.pairing.linked_ref().is_some_and(|l| l.active_connections() > 0);
                let active_activity = {
                    let act = host.activity.current();
                    act.computer || !act.browser_sessions.is_empty()
                };
                let asking_now = host.asking.load(Ordering::Acquire) != 0;
                if active_remote || active_activity || asking_now {
                    Some(Duration::from_secs(2))
                } else if host.pairing.devices().is_ok_and(|d| !d.is_empty()) {
                    Some(Duration::from_secs(8))
                } else {
                    None
                }
            },
            move |asking, password| {
                let Some(host) = host.upgrade() else { return false };
                host.note_prompt(asking, password);
                true
            },
        );
    }

    fn note_prompt(&self, asking: screen::Asking, password: Option<PasswordAsk>) {
        let before = {
            let mut ask = self.password_ask.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *ask, password.clone())
        };
        if before != password {
            self.shared.tell(Change::PasswordAsk);
        }
        if self.asking.swap(asking.as_u8(), Ordering::AcqRel) != asking.as_u8() {
            self.shared.tell(Change::Asking(asking));
        }
    }

    /// A device answered the system's dialog, which is gone. What the system asks next, if anything,
    /// is looked for at once.
    pub(crate) fn note_prompt_answered(&self) {
        self.note_prompt(screen::Asking::No, None);
        self.prompt_soon.notify_one();
    }

    /// Returns true if `pid` belongs to an active plugin subprocess or its process group.
    pub(crate) fn attach_rex_job_runner(&self, runner: devices::RexJobRunner) {
        self.rex.attach_job_runner(runner);
    }

    pub(crate) fn subscribe_rex_pane_events(&self) -> tokio::sync::broadcast::Receiver<(String, String, String)> {
        self.rex.subscribe_pane_events()
    }

    pub(crate) fn subscribe_rex_resize_events(&self) -> tokio::sync::broadcast::Receiver<(String, String, String)> {
        self.rex.subscribe_resize_events()
    }

    pub(crate) async fn rex_read_snapshot(
        &self,
        host: &str,
        session: &str,
        block: Option<&str>,
        lines: Option<usize>,
    ) -> Result<icebow_proto::RexPaneSnapshot> {
        self.rex.read_snapshot(host, session, block, lines).await
    }

    pub(crate) async fn rex_read_meta_snapshot(
        &self,
        host: &str,
        session: &str,
        block: Option<&str>,
        lines: Option<usize>,
    ) -> Result<icebow_proto::RexPaneSnapshot> {
        self.rex.read_snapshot_with_mode(host, session, block, lines, false).await
    }

    pub(crate) fn rex_write_raw(&self, host: &str, session: &str, block: &str, data: &[u8]) -> Result<()> {
        self.rex.write_raw(host, session, block, data)
    }

    pub(crate) fn rex_resize(
        &self,
        host: &str,
        session: &str,
        block: &str,
        cols: u16,
        rows: u16,
        watcher_id: Option<u64>,
    ) -> Result<()> {
        self.rex.resize_from(host, session, block, cols, rows, watcher_id)
    }

    pub(crate) fn rex_watch_key(&self, host: &str, session: &str, block: Option<&str>) -> RexBlockKey {
        self.rex.watch_key(host, session, block)
    }

    pub(crate) fn rex_subscribe_stream(
        &self,
        key: RexBlockKey,
        live: bool,
        viewport: Option<(u16, u16)>,
        force_refresh: bool,
    ) -> RexStreamSubscription {
        self.rex.stream_hub().subscribe(key, live, viewport, force_refresh)
    }

    pub(crate) fn rex_resubscribe_stream(
        &self,
        key: &RexBlockKey,
        watcher_id: u64,
    ) -> Option<tokio::sync::mpsc::Receiver<RexHubEvent>> {
        self.rex.stream_hub().resubscribe(key, watcher_id)
    }

    pub(crate) async fn rex_read_vt_fallback(
        &self,
        host: &str,
        session: &str,
        block: Option<&str>,
    ) -> Result<(String, String, String, Vec<u8>)> {
        self.rex.read_vt_fallback(host, session, block).await
    }

    pub(crate) fn rex_is_host_paused(&self, host: &str) -> bool {
        self.rex.is_host_paused(host)
    }

    pub(crate) fn is_plugin_peer_pid(&self, pid: u32) -> bool {
        self.plugins.is_plugin_peer_pid(pid)
    }

    pub(crate) fn is_agent_peer_pid(&self, pid: u32) -> bool {
        crate::agent::is_agent_peer_pid(pid)
    }

    /// Looks again for the agents installed on this machine, in the background.
    pub(crate) fn look_for_agents(&self) {
        self.setup.look_for_agents();
    }

    /// Gracefully terminates managed plugin subprocesses on daemon exit.
    pub(crate) async fn shutdown(&self) {
        self.pairing.unlinked();
        self.pairing.shutdown_tsnet().await;
        self.plugins.shutdown().await;
    }

    /// Answers a call from the host's own screen, or from the device `from` elsewhere.
    #[allow(dead_code)]
    pub(crate) async fn answer(&self, call: Call, from: Option<&DeviceId>) -> Result<Value> {
        let screen = if from.is_some() { Screen::Elsewhere } else { Screen::Own };
        self.answer_on(call, from, screen).await
    }

    pub(crate) async fn answer_team_on(
        &self,
        call: Call,
        from: Option<&DeviceId>,
        agent_peer: bool,
        ui_client: bool,
    ) -> Result<Value> {
        self.sessions.answer_team_call(call, self.home(), from, agent_peer, ui_client).await
    }

    pub(crate) async fn past(&self, asking: SessionId, look: icebow_proto::PastLook) -> Result<Value> {
        self.results.past(asking, look).await
    }

    pub(crate) async fn consult_on(
        &self,
        req: ConsultSidecar,
        from: Option<&DeviceId>,
        screen: Screen,
        agent_peer: bool,
    ) -> Result<Value> {
        if let Some(ref parent) = req.session {
            self.reject_if_sidecar(parent, "consult")?;
        }
        let answer = self.sessions.consult_sidecar_async(&req, screen, agent_peer).await?;
        // From a blank message box, the session it is beside is new.
        let beside = answer["sidecar_invoked"]["parent"].as_str().map(|id| SessionId(id.to_owned()));
        if let Some(session) = beside.or(req.session).filter(|_| !agent_peer) {
            self.wrote_from(session, from);
        }
        Ok(answer)
    }

    pub(crate) fn is_own_or_paired_computer(&self, screen: Screen, from: Option<&DeviceId>) -> bool {
        screen == Screen::Own
            || from.is_some_and(|device| crate::vouch::computer_screened_by(self.home(), device).is_some())
    }

    fn require_own_or_paired_computer(&self, screen: Screen, from: Option<&DeviceId>, what: &str) -> Result<()> {
        if !self.is_own_or_paired_computer(screen, from) {
            bail!("{what} only from this computer\u{2019}s own screen or a paired computer.");
        }
        Ok(())
    }

    pub(crate) async fn answer_on(&self, call: Call, from: Option<&DeviceId>, screen: Screen) -> Result<Value> {
        self.answer_on_with_origin(call, from, screen, false).await
    }

    pub(crate) async fn answer_on_with_origin(
        &self,
        call: Call,
        from: Option<&DeviceId>,
        screen: Screen,
        agent_peer: bool,
    ) -> Result<Value> {
        let (sessions, pairing, setup, results) = (&self.sessions, &self.pairing, &self.setup, &self.results);
        let done = |()| Value::Null;
        match call {
            Call::Send(said) => {
                let sent = sessions.take_said(said, screen).await?;
                if let Some(session) = sent["session"].as_str().filter(|_| !agent_peer) {
                    self.wrote_from(SessionId(session.to_owned()), from);
                }
                Ok(sent)
            }
            Call::StartTeam { session, team } => {
                if !agent_peer {
                    self.wrote_from(session.clone(), from);
                }
                let sessions = Arc::clone(sessions);
                let sent = tokio::task::spawn_blocking(move || sessions.start_team(&session, &team, screen)).await??;
                Ok(sent.answer())
            }
            Call::Consult(req) => self.consult_on(req, from, screen, agent_peer).await,
            Call::ResetSidecar { session, agent } => sessions.reset_sidecar(&session, &agent).map(done),
            Call::SetSidecarAccess { session, access, retry } => {
                let sessions = Arc::clone(sessions);
                tokio::task::spawn_blocking(move || sessions.set_sidecar_access(&session, access, retry, screen))
                    .await?
                    .map(done)
            }
            Call::ListSidecars { session } => sessions.list_sidecars_async(&session).await,
            Call::ReadSidecar { session, agent, include_history, child } => {
                sessions.read_sidecar_async(&session, &agent, include_history, child.as_ref()).await
            }
            Call::ReadMain { session, include_history, direct, from_child, from_handle } => {
                sessions
                    .read_main_async(&session, include_history, direct, from_child.as_ref(), from_handle.as_deref())
                    .await
            }
            Call::ReadMainDiff { session, file, project, turn, direct } => {
                sessions.read_main_diff_async(&session, file, project, turn, direct).await
            }
            Call::ReadMainFile { session, path, start_line, end_line, direct } => {
                sessions.read_main_file_async(&session, path, start_line, end_line, direct).await
            }
            Call::BrowseMainFiles { session, path, query, direct } => {
                sessions.browse_main_files_async(&session, path, query, direct).await
            }
            Call::SidecarMirrorBase { parent, child, repos, names } => {
                sessions.sidecar_mirror_base(&parent, child.as_ref(), &repos, &names)
            }
            Call::SyncConfig { config } => {
                setup.sync_config_with_policy(&config, self.is_own_or_paired_computer(screen, from)).map(done)
            }
            Call::Describe { session } => sessions.describe(&session),
            Call::Prefer { session, option, value } => sessions.prefer(&session, &option, &value).map(done),
            Call::SwitchAgent { session, agent, resume, interrupt, chosen } => {
                let switched = if interrupt {
                    sessions.interrupt_with_agent(&session, &agent, resume, &chosen)
                } else {
                    sessions.switch_agent(&session, &agent, resume, &chosen)
                };
                switched.map(done)
            }
            Call::Withdraw { session, held } => sessions.withdraw(&session, &held).map(done),
            Call::Release { session } => {
                if !sessions.release(&session)? {
                    bail!("Nothing is waiting to be sent there, or it is still running.")
                }
                Ok(Value::Null)
            }
            Call::Attach { id, name, at, data } => {
                let sessions = sessions.clone();
                tokio::task::spawn_blocking(move || sessions.attach(id.as_deref(), &name, at, &data.0)).await?
            }
            Call::Settle { session } => sessions.settle_explicit(&session).map(done),
            Call::SettleHelper { session } => sessions.settle_helper(&session).map(done),
            Call::Archive { session, archived } => sessions.archive(&session, archived).map(done),
            Call::ClearArchived { sessions: ids } => {
                sessions.clear_archived(ids).await.map(|(cleared, kept)| json!({ "cleared": cleared, "kept": kept }))
            }
            Call::Pin { session, pinned } => sessions.pin(&session, pinned).map(done),
            Call::SessionProject { session, project, include } => {
                sessions.set_session_project(&session, &project, include).map(done)
            }
            Call::Draft { session, text, origin } => {
                let tag = if !origin.trim().is_empty() {
                    origin.as_str()
                } else {
                    from.map_or("", |device| device.0.as_str())
                };
                sessions.set_draft(&session, &text, tag).map(done)
            }
            Call::Choose { session, request, choice, override_agent, override_chosen } => {
                sessions.choose(&session, &request, &choice, override_agent.as_deref(), &override_chosen).map(done)
            }
            Call::ProbeAgents {} => {
                self.setup.probe_agents_now(None).await;
                Ok(Value::Null)
            }
            Call::Reply { session, request, answers } => sessions.reply(&session, &request, &answers).map(done),
            Call::Stop { session } => sessions.stop(&session).map(done),
            Call::Resume { session } => sessions.resume(&session).map(done),
            Call::RecoverNow { session } => sessions.recover_now(&session).map(done),
            Call::KeepWaiting { session } => sessions.keep_waiting(&session).map(done),
            Call::NudgeQuiet { session } => sessions.nudge_quiet(&session).map(done),
            Call::Compact { session, instructions, mode } => {
                sessions.compact(&session, instructions, mode).map(|turn| json!({ "turn": turn }))
            }
            Call::Fork { session, before } => sessions.fork(&session, before).await,
            Call::Rewind { session, to, then, files } => {
                if !agent_peer {
                    self.wrote_from(session.clone(), from);
                }
                sessions.rewind(&session, to, then, files, screen).await
            }
            Call::GitStatus { session } => {
                Ok(json!({ "session": session, "checkouts": self.git.checkouts(&session).await? }))
            }
            Call::GitAct { session, at, act } => self.git_act(&session, at, act).await,
            Call::Move { session, act } => sessions.move_session(&session, act).await,
            Call::MoveIn { session, act } => {
                let from = from.and_then(|device| crate::vouch::computer_screened_by(self.home(), device));
                let from = from.context("Only a paired computer can move a session here.")?;
                sessions.move_in(&session, act, from).await
            }
            Call::TaskOutput { session, task } => sessions.task_output(&session, &task),
            Call::StopTask { session, task } => sessions.stop_task(&session, &task).map(done),
            Call::WatchBackground {
                session,
                name,
                kind,
                run_id,
                pid,
                workflow,
                branch,
                repo,
                command,
                cwd,
                on_done,
                wake_on_done,
                timeout_seconds,
                stop,
                task,
            } => {
                self.reject_if_read_only_role(&session, "watch_background")?;
                sessions
                    .watch_background(
                        &session,
                        sessions::WatchRequest {
                            name,
                            kind,
                            run_id,
                            pid,
                            workflow,
                            branch,
                            repo,
                            command,
                            cwd,
                            on_done,
                            wake_on_done,
                            timeout_seconds,
                            stop,
                            task,
                        },
                    )
                    .await
            }
            Call::SearchSessions { query } => results.search(query).await,
            Call::Find { session, projects, query } => sessions.find(session.as_ref(), &projects, query).await,
            Call::Patch { session, turn, all_turns, project, file } => {
                results.patched(&session, turn, all_turns, project, file).await
            }
            Call::Draw { session, title, svg } => sessions.draw(&session, &title, &svg),
            Call::CanvasOpen { session, producer, id, title, html, state, focus, display, height } => {
                self.reject_if_read_only_role(&session, "canvas_open")?;
                sessions.canvas_open(&session, &producer, &id, &title, &html, state, focus, display, height)
            }
            Call::CanvasUpdate { session, producer, id, title, html, patches, state } => {
                self.reject_if_read_only_role(&session, "canvas_update")?;
                sessions.canvas_update(&session, &producer, &id, title.as_deref(), html.as_deref(), &patches, state)
            }
            Call::CanvasRead { session, producer, id, include_html } => {
                sessions.canvas_read(&session, &producer, &id, include_html)
            }
            Call::CanvasEvent { session, producer, id, action, payload } => {
                sessions.canvas_event(session.as_ref(), &producer, &id, &action, payload, screen)
            }
            Call::CanvasSetState { session, producer, id, patch } => {
                sessions.canvas_set_state(session.as_ref(), &producer, &id, patch)
            }
            Call::CanvasClose { session, producer, id } => sessions.canvas_close(session.as_ref(), &producer, &id),
            Call::CanvasShareAccounts {} => {
                own_screen(screen, "Canvases are shared")?;
                sessions.canvas_share_accounts().await
            }
            Call::CanvasShare { session, producer, id, theme, account_id } => {
                own_screen(screen, "Canvases are shared")?;
                if let Some(ref s) = session {
                    self.reject_if_read_only_role(s, "canvas_share")?;
                }
                sessions.canvas_share(session.as_ref(), &producer, &id, theme, account_id.as_deref()).await
            }
            Call::PreviewCommand { session, command } => {
                if matches!(
                    command,
                    icebow_proto::PreviewCommand::Open { .. } | icebow_proto::PreviewCommand::Act { .. }
                ) {
                    self.reject_if_read_only_role(&session, "preview")?;
                }
                if let icebow_proto::PreviewCommand::Act {
                    kind: icebow_proto::PreviewActKind::Eval, ref script, ..
                } = command
                {
                    sessions.ensure_preview_eval_approved(&session, script.as_deref().unwrap_or_default()).await?;
                }
                self.preview.execute(&self.shared, session, command).await
            }
            Call::PreviewReply { request_id, ok, result } => {
                let accepted = self.preview.reply(&request_id, ok, result);
                Ok(json!({ "accepted": accepted }))
            }
            Call::PreviewStatus { .. } => Ok(Value::Null),
            Call::ListPlugins {} => Ok(json!({
                "plugins": self.plugins.list(),
                "built_in_plugins": self.plugins.built_in_catalog(),
            })),
            Call::AddPlugin { path } => {
                own_screen(screen, "Plugins are installed")?;
                let summary = self.plugins.add_from_spec(&path).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::InstallBuiltInPlugin { plugin } => {
                let summary = self.plugins.install_built_in(&plugin).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::AddMcpPlugin { id, name, command, env, secret_env, url, auth_provider } => {
                own_screen(screen, "MCP plugins are installed")?;
                let spec =
                    plugins::McpSpec::from_call(&command, &env, &secret_env, url.as_deref(), auth_provider.as_deref())?;
                let summary = self.plugins.add_mcp_plugin(&id, name.as_deref(), spec).await?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::ProposePlugin { session, proposal, wait } => {
                self.reject_if_read_only_role(&session, "propose_plugin")?;
                let told = sessions.propose_plugin(&session, proposal, wait).await?;
                Ok(json!({ "told": told }))
            }
            Call::RemovePlugin { plugin } => {
                let removed = self.plugins.remove(&plugin).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "removed": removed, "plugins": self.plugins.list() }))
            }
            Call::ReloadPlugin { plugin } => {
                let summary = self.plugins.reload(&plugin).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::CheckPluginUpdates { plugin } => {
                let plugins = self.plugins.check_updates(plugin.as_deref()).await?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugins": plugins }))
            }
            Call::PreviewPluginUpdate { plugin } => {
                let preview = self.plugins.preview_update(&plugin).await?;
                Ok(json!({ "preview": preview }))
            }
            Call::ApplyPluginUpdate { plugin, expected_hash } => {
                if !self.plugins.is_built_in_update(&plugin) {
                    own_screen(screen, "Third-party plugin updates are applied")?;
                }
                let summary = self.plugins.apply_update(&plugin, &expected_hash).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginEnabled { plugin, enabled, local_only } => {
                let summary = self.plugins.set_enabled_with_scope(&plugin, enabled, local_only).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::ExportPluginBundle { plugin, expected_hash } => {
                self.require_own_or_paired_computer(screen, from, "Plugin bundles are exported")?;
                let bundle = self.plugins.export_bundle(&plugin, &expected_hash)?;
                Ok(json!({ "bundle": bundle }))
            }
            Call::ImportPluginBundle { bundle } => {
                self.require_own_or_paired_computer(screen, from, "Plugin bundles are imported")?;
                let imported = self.plugins.import_bundle(bundle).await?;
                Ok(json!({ "imported": imported }))
            }
            Call::SharePlugin { plugin } => {
                own_screen(screen, "Local plugins are shared")?;
                let summary = self.plugins.share_plugin(&plugin)?;
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginScheduleHost { plugin, host_id } => {
                self.plugins.set_schedule_host(&plugin, &host_id)?;
                Ok(json!({ "plugins": self.plugins.list() }))
            }
            Call::SetPluginConfig { plugin, key, value } => {
                let summary = self.plugins.set_config(&plugin, &key, value).await?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginToolAutoAllow { plugin, tool, auto_allow } => {
                let summary = self.plugins.set_tool_auto_allow(&plugin, &tool, auto_allow)?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginNotices { plugin, enabled } => {
                let summary = self.plugins.set_notices_enabled(&plugin, enabled)?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginProjectConfig { plugin, project, values, canvas, .. } => {
                if canvas.as_deref().is_some_and(|c| !c.trim().is_empty()) && !self.plugins.is_built_in(&plugin) {
                    bail!("Project config updates from Canvas are only allowed for built-in plugins.");
                }
                let result = self.plugins.set_project_config(&plugin, &project, values).await?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "result": result, "plugins": self.plugins.list() }))
            }
            Call::SetPluginSecret { plugin, key, value } => {
                own_screen(screen, "Plugin secrets are changed")?;
                let summary = self.plugins.set_secret(&plugin, &key, value.as_deref())?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::QueryPluginSource { prefix, query, session } => {
                let items = self.plugins.query_source_autocomplete(&prefix, &query, session.as_ref()).await;
                Ok(json!({ "prefix": prefix, "query": query, "source_items": items }))
            }
            Call::PluginCardAction { session, plugin, card_id, action_id, payload } => {
                self.shared.store().check_card_action(&session, &plugin, &card_id, &action_id, &payload)?;
                let result = self.plugins.card_action(&session, &plugin, &card_id, &action_id, payload).await?;
                Ok(json!({ "result": result }))
            }
            Call::PluginAction { plugin, action, item } => {
                let resolved = self.resolve_action_item(&item).await?;
                let answer = self.plugins.run_action(&plugin, &action, item.target(), resolved, item.session()).await?;
                Ok(serde_json::to_value(answer)?)
            }
            Call::PluginCommand { plugin, command, args, session } => {
                let answer = self.plugins.run_command(plugin.as_deref(), &command, &args, session.as_ref()).await?;
                Ok(serde_json::to_value(answer)?)
            }
            Call::ListConnectors {} => Ok(json!({
                "connectors": self.connectors.list_accounts(),
                "oauth_apps": self.connectors.list_apps(),
            })),
            Call::ConfigureOAuthApp { provider, client_id, client_secret, authorize_url, token_url } => {
                let apps = self.connectors.configure_app(
                    &provider,
                    &client_id,
                    client_secret.as_deref(),
                    authorize_url.as_deref(),
                    token_url.as_deref(),
                )?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "oauth_apps": apps }))
            }
            Call::DiscoverOAuth { issuer } => {
                let (authorize_url, token_url) = plugins::discover_oauth(&issuer).await?;
                Ok(json!({ "authorize_url": authorize_url, "token_url": token_url }))
            }
            Call::ExportConnectorSecrets { forges, oauth_apps, accounts, plugins } => {
                self.require_own_or_paired_computer(screen, from, "Connection secrets are exported")?;
                let bundle = icebow_proto::ConnectorSecretBundle {
                    forges: self.forges.export_secrets(&forges),
                    oauth_apps: self.connectors.export_app_secrets(&oauth_apps),
                    accounts: self.connectors.export_account_secrets(&accounts),
                    plugins: self.plugins.export_secrets(&plugins),
                };
                Ok(json!({ "bundle": bundle }))
            }
            Call::ImportConnectorSecrets { bundle } => {
                self.require_own_or_paired_computer(screen, from, "Connection secrets are imported")?;
                let mut imported = false;
                imported |= self.forges.import_secrets(&bundle.forges)?;
                imported |= self.connectors.import_app_secrets(&bundle.oauth_apps)?;
                imported |= self.connectors.import_account_secrets(&bundle.accounts)?;
                imported |= self.plugins.import_secrets(&bundle.plugins)?;
                if imported {
                    self.plugins.notify_connector_changed(None);
                    self.shared.tell(Change::Settings);
                }
                Ok(json!({ "imported": imported }))
            }
            Call::StartConnectorAuth { provider, scopes, mobile_callback } => {
                let shared = self.shared.clone();
                let plugins = self.plugins.clone();
                let prov = provider.clone();
                let on_done = Arc::new(move || {
                    plugins.notify_connector_changed(Some(&prov));
                    shared.tell(Change::Settings);
                });
                let started = self.connectors.start_auth(&provider, scopes, mobile_callback, Some(on_done)).await?;
                Ok(json!({ "auth": started }))
            }
            Call::AddConnectorKey { provider, key, label } => {
                let label = match label {
                    Some(label) => Some(label),
                    None => plugins::identify_key(&provider, &key).await?,
                };
                let account = self.connectors.add_key(&provider, &key, label.as_deref())?;
                self.plugins.notify_connector_changed(Some(&provider));
                self.shared.tell(Change::Settings);
                Ok(json!({
                    "account": account,
                    "connectors": self.connectors.list_accounts(),
                }))
            }
            Call::FinishConnectorAuth { state, code, label } => {
                let account = self.connectors.finish_auth(&state, &code, label.as_deref()).await?;
                self.plugins.notify_connector_changed(Some(&account.provider));
                self.shared.tell(Change::Settings);
                Ok(json!({
                    "account": account,
                    "connectors": self.connectors.list_accounts(),
                }))
            }
            Call::RemoveConnector { id } => {
                let removed_provider =
                    self.connectors.list_accounts().into_iter().find(|a| a.id == id).map(|a| a.provider);
                let connectors = self.connectors.remove_account(&id)?;
                self.plugins.notify_connector_changed(removed_provider.as_deref());
                self.shared.tell(Change::Settings);
                Ok(json!({ "connectors": connectors }))
            }
            Call::PluginCall { plugin, session, canvas, method, params, .. } => {
                if let Some(ref s) = session {
                    self.reject_if_read_only_role(s, "plugin_call")?;
                }
                if method.trim() == "__icebow.setProjectConfig" {
                    if canvas.as_deref().map(str::trim).unwrap_or_default().is_empty() {
                        bail!("Project config updates via plugin call require a Stage Canvas.");
                    }
                    if !self.plugins.is_built_in(&plugin) {
                        bail!("Project config updates from Canvas are only allowed for built-in plugins.");
                    }
                    let project = params["project"].as_str().map(str::trim).unwrap_or_default();
                    if project.is_empty() {
                        bail!("Project path is required.");
                    }
                    let values: std::collections::BTreeMap<String, Value> = params
                        .get("values")
                        .and_then(Value::as_object)
                        .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                        .unwrap_or_default();
                    let result = self.plugins.set_project_config(&plugin, project, values).await?;
                    self.shared.tell(Change::Settings);
                    return Ok(json!({ "result": result }));
                }
                if plugin == "preview-tunnel"
                    && method.trim() == "open"
                    && params.get("provider").and_then(Value::as_str) != Some("loopback")
                    && !self.allows_tunnels()
                {
                    bail!("Preview tunnels are turned off in this host\u{2019}s settings.");
                }
                let result =
                    self.plugins.call_plugin(&plugin, session.as_ref(), canvas.as_deref(), &method, params).await?;
                Ok(json!({ "result": result }))
            }
            Call::ListPluginTools {} => {
                Ok(json!({ "tools": self.plugins.tools(), "has_skills": self.plugins.has_skills() }))
            }
            Call::ReadPluginSkill { plugin, skill, path } => {
                let content = self.plugins.read_skill(&plugin, &skill, path.as_deref())?;
                Ok(json!({ "content": content }))
            }
            Call::PluginToolCall { session, plugin, tool, arguments } => {
                let mcp_name = icebow_proto::encode_plugin_tool_name(&plugin, &tool)
                    .unwrap_or_else(|| format!("plugin_{plugin}__{tool}"));
                let policy = self.plugins.tool_policy_detail(&mcp_name);
                let is_read_only = policy.as_ref().is_some_and(|spec| spec.read_only);
                if !is_read_only {
                    self.reject_if_read_only_role(&session, &mcp_name)?;
                }
                let is_external_preview_tunnel = plugin == "preview-tunnel"
                    && tool == "open"
                    && arguments.get("provider").and_then(Value::as_str) != Some("loopback");
                if is_external_preview_tunnel && !self.allows_tunnels() {
                    bail!("Preview tunnels are turned off in this host\u{2019}s settings (`allow_tunnels`).");
                }
                let requires_approval = is_external_preview_tunnel
                    || policy.as_ref().is_some_and(|spec| spec.approval == icebow_proto::PluginToolApproval::Always);
                if requires_approval {
                    let pretty_args =
                        serde_json::to_string_pretty(&arguments).unwrap_or_else(|_| arguments.to_string());
                    let summary = policy
                        .as_ref()
                        .map(|s| s.description.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("Plugin `{plugin}` wants to run `{tool}`."));
                    let approved = sessions
                        .request_plugin_approval(plugins::PluginApprovalPrompt {
                            session: session.clone(),
                            title: format!("Approve `{plugin}`: `{tool}`"),
                            summary,
                            details: vec![icebow_proto::RequestDetail {
                                label: "Tool arguments".to_owned(),
                                text: plugins::PluginApprovalPrompt::shown(&pretty_args, plugins::MAX_APPROVAL_TEXT),
                            }],
                            confirm_label: "Allow".to_owned(),
                            cancel_label: "Decline".to_owned(),
                            wait_secs: 180,
                        })
                        .await?;
                    if !approved {
                        bail!("Declined by the person. Plugin tool `{plugin}.{tool}` did not run.");
                    }
                }
                let outcome = self.plugins.call_tool(&session, &plugin, &tool, arguments).await;
                let result = if policy.as_ref().is_some_and(|spec| spec.untrusted_output) {
                    // What went wrong may be told in words from outside as well.
                    let raw =
                        outcome.map_err(|why| anyhow::anyhow!(fence_untrusted(&plugin, &tool, &format!("{why:#}"))))?;
                    wrap_untrusted_plugin_output(&plugin, &tool, raw)
                } else {
                    outcome?
                };
                Ok(json!({ "result": result }))
            }
            Call::StartDevServer { session, command, name, folder, port, ready_pattern, wait } => {
                self.reject_if_read_only_role(&session, "start_dev_server")?;
                sessions.start_dev_server(&session, command, name, folder, port, ready_pattern, wait).await
            }
            Call::StopDevServer { session, target } => {
                self.reject_if_read_only_role(&session, "stop_dev_server")?;
                sessions.stop_dev_server(&session, target.as_deref())
            }
            Call::Busy { session, text, call } => {
                sessions.tool_busy(&session, text, call);
                Ok(Value::Null)
            }
            Call::Kept { since_ms } => Ok(json!({ "kept": sessions.kept(since_ms).await? })),
            Call::BringIn { since_ms, folders, passed } => sessions.bring_in(since_ms, folders, passed).map(done),
            Call::AddProject { path } => sessions.add_project(&path).map(done),
            Call::Folders { path } => Ok(json!({ "listing": sessions.list_folders(path).await? })),
            Call::BrowseFiles { path, session, show_hidden, sort } => {
                Ok(json!({ "files_listing": sessions.browse_files(path, session.as_ref(), show_hidden, sort).await? }))
            }
            Call::Branches { project } => Ok(json!({ "branches": sessions.branches(&project).await? })),
            Call::RemoveProject { project } => sessions.remove_project(&project).map(done),
            Call::ManagedProjectStatus { project } => {
                Ok(json!({ "status": sessions.managed_project_status(&project).await? }))
            }
            Call::RemoveManagedProject { project, force } => {
                sessions.remove_managed_project(&project, force).await.map(done)
            }
            Call::ForgeRepos { host, query, refresh, search_remote, limit } => {
                let repos = self
                    .forge_repos
                    .list(&self.forges, &self.forge, self.shared.home(), &host, &query, refresh, search_remote, limit)
                    .await?;
                Ok(json!({ "repos": repos }))
            }
            Call::RetryPrepare { session } => sessions.retry_prepare(&session).map(done),
            Call::WatchCi { session, watch } => self.ci.answer(&session, watch).map(done),
            Call::OpenPr { session, open } => match self.ci.open_pr(&session, open)? {
                Some((text, offered)) => {
                    let sessions_clone = sessions.clone();
                    let target = session.clone();
                    let sent = tokio::task::spawn_blocking(move || {
                        sessions_clone.send(&Saying { text, session: Some(target), ..Saying::default() }, screen)
                    })
                    .await?;
                    match sent {
                        Ok(sent) => Ok(sent.answer()),
                        Err(why) => {
                            self.ci.restore_pr(&session, &offered);
                            Err(why)
                        }
                    }
                }
                None => Ok(Value::Null),
            },
            Call::GitHubList { project, kind, state, query, author, exclude_github } => {
                let list = self.github.list(project.as_ref(), kind, &state, &query, author, exclude_github).await?;
                Ok(json!({ "list": list }))
            }
            Call::GitHubDetail { project, kind, number } => {
                Ok(json!({ "detail": self.github.detail(&project, kind, number).await? }))
            }
            Call::ForgeQuery { session, query } => {
                let folders = self.shared.store().folders(&session)?;
                let told = git::forge::answer(&self.forges, &self.forge, self.shared.home(), &folders, query).await?;
                Ok(json!({ "forge": told }))
            }
            Call::GitHubLink { session, link } => {
                self.reject_if_read_only_role(&session, "link_github_item")?;
                let linked = self.github.link(&session, link).await?;
                if linked.kind == icebow_proto::GitHubKind::PullRequest {
                    let folder = self
                        .github
                        .session_folder_for(&session, &linked.repo)
                        .ok()
                        .or_else(|| (!linked.repo.is_empty()).then(|| self.shared.home().to_path_buf()));
                    if let Some(folder) = folder {
                        self.plugins.emit_hook(
                            "pr.event",
                            Some(&session),
                            json!({
                                "session": session.0,
                                "kind": "opened",
                                "pr": linked.number,
                                "url": linked.url,
                                "head_sha": linked.head_sha,
                            }),
                        );
                        if linked.state.eq_ignore_ascii_case("open") {
                            self.ci.attach_pr_for_session(
                                &session,
                                linked.number,
                                &linked.url,
                                linked.head_sha.as_deref().unwrap_or_default(),
                                &folder,
                                None,
                            );
                        }
                    }
                }
                Ok(json!({ "link": linked }))
            }
            Call::GitHubUnlink { session, kind, number, repo, forge, forge_host } => {
                self.github.unlink(&session, kind, number, repo.as_deref(), forge, forge_host.as_deref()).map(done)
            }
            Call::GitHubMerge { project, number, expected_head_sha, method, title, session } => {
                let folder = self.github.project_folder(&project)?;
                let merge = Merge { folder, number, head_sha: expected_head_sha, method, title };
                self.merge_pull(&merge, session.as_ref()).await?;
                self.in_front();
                let merged = self.github.after(&project, number, &format!("PR #{number} is merged")).await?;
                Ok(json!({ "acted": merged }))
            }
            Call::GitHubAutoMerge { project, session, number, expected_head_sha, method, title } => {
                let folder = self.github.project_folder(&project)?;
                let agreed = AutoMerge { head_sha: expected_head_sha, method, title };
                self.ci.set_auto_merge(&session, &folder, number, agreed).map(done)
            }
            Call::GitHubCancelAutoMerge { session, number } => self.ci.cancel_auto_merge(&session, number).map(done),
            Call::GitHubDeleteBranch { project, number } => {
                self.github.delete_branch(&project, number).await?;
                let left = self.github.after(&project, number, &format!("PR #{number}'s branch is deleted")).await?;
                Ok(json!({ "acted": left }))
            }
            Call::GitHubRevert { project, number } => {
                let reverting = self.github.revert(&project, number).await?;
                let opened = format!("PR #{reverting} is opened to revert it");
                Ok(json!({ "acted": self.github.after(&project, reverting, &opened).await? }))
            }
            Call::GitHubComment { project, kind, number, body } => {
                let updated = self.github.comment(&project, kind, number, &body).await?;
                Ok(json!({ "acted": updated }))
            }
            Call::GitHubCheckLog { project, commit, check, url, tail_lines } => {
                let log = self.github.check_log(&project, &commit, &check, &url, tail_lines).await?;
                Ok(json!({ "check_log": { "commit": commit, "check": check, "url": url, "log": log } }))
            }
            Call::GitHubPullFiles { project, number, head } => {
                let (repo, files) = self.github.pull_files(&project, number, &head).await?;
                Ok(json!({ "pull_files": { "repo": repo, "number": number, "head": head, "files": files } }))
            }
            Call::GitHubReview { project, number, verdict, body, expected_head_sha, session } => {
                let folder = self.github.project_folder(&project)?;
                let sha = self
                    .github
                    .review_in(&folder, number, verdict, &body, expected_head_sha.as_deref(), session.as_ref())
                    .await?;
                // The review stands even if how the pull request is now is not told.
                let reviewed = self.github.after(&project, number, "The review is submitted").await.ok();
                Ok(json!({ "head_sha": sha, "acted": reviewed }))
            }
            Call::GitHubWatchPr { session, number, auto_wake, watch } => {
                self.reject_if_read_only_role(&session, "watch_pull_request")?;
                self.ci.configure_pr_watch(&session, number, auto_wake, watch).map(done)
            }
            Call::GitHubDismissOffer { session } => self.ci.dismiss_pr_offer(&session).map(done),
            Call::GitHubCiLogs { session, check, tail_lines } => {
                let logs = self.github.ci_logs(&session, check.as_deref(), tail_lines).await?;
                Ok(json!({ "told": logs }))
            }
            Call::GitHubRequestApproval { session, approval, wait } => {
                self.reject_if_read_only_role(&session, "request_github_approval")?;
                let told = self.github.request_approval(&self.sessions, &self.ci, &session, approval, wait).await?;
                Ok(json!({ "told": told }))
            }
            Call::SetForgeConnection { kind, host, token, account } => {
                let connectors = self.forges.set(kind, &host, token.as_deref(), account.as_deref())?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "forge_connections": connectors }))
            }
            Call::VerifyForgeConnection { kind, host, token } => {
                let account = self.forges.verify_connection(kind, &host, token.as_deref()).await?;
                Ok(json!({ "account": account }))
            }
            Call::ProbeForgeCli {} | Call::ForgeCliLogout { .. } => {
                if let Call::ForgeCliLogout { kind } = call {
                    self.forges.cli_logout(kind).await?;
                    self.forge_repos.invalidate();
                }
                let clis = self.forges.probe_cli().await;
                for cli in &clis {
                    self.setup.note_github(cli);
                }
                Ok(json!({ "clis": clis }))
            }
            Call::ImportForgeCli { kind, host } => {
                let (connectors, account) = self.forges.import_cli(kind, &host).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "forge_connections": connectors, "account": account }))
            }
            Call::StartForgeCliLogin { kind } => {
                let (code, url) = self.forges.start_cli_login(kind).await?;
                Ok(json!({ "code": code, "url": url }))
            }
            Call::RemoveForgeConnection { kind, host } => {
                let connectors = self.forges.remove(kind, &host)?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "forge_connections": connectors }))
            }
            Call::InFront {} => {
                self.in_front();
                Ok(Value::Null)
            }
            Call::LookAtSimulator { simulator, width } => {
                Ok(json!({ "simulator_picture": self.simulators.look(&simulator, width).await? }))
            }
            Call::TouchSimulator { simulator, touch } => self.simulators.touch(&simulator, touch).await.map(done),
            Call::ScreenshotSimulator { simulator } => {
                Ok(json!({ "simulator_screenshot": self.simulators.screenshot(&simulator).await? }))
            }
            Call::Attached { session } => {
                let base = results.open_attached(&session)?;
                Ok(json!({ "attached": results.attached_files(&session), "from": base, "by": session }))
            }
            Call::Files { session } => {
                let base = results.open_files(&session)?;
                Ok(json!({ "handed": results.handed_files(&session), "from": base, "by": session }))
            }
            Call::StartJob { command, folder, shell, sync, env, artifacts, timeout_secs } => {
                if let Some(device) = from
                    && crate::vouch::computer_screened_by(self.home(), device).is_none()
                {
                    bail!("Only a paired computer or this host itself can start a background job here.");
                }
                let job = self
                    .jobs
                    .start(StartRequest { command, folder, shell, sync, env, artifacts, timeout_secs })
                    .await?;
                Ok(json!({ "job": job }))
            }
            Call::JobStatus { job, wait } => Ok(json!({ "status": self.jobs.status(&job, wait).await? })),
            Call::StopJob { job } => Ok(json!({ "status": self.jobs.stop(&job).await? })),
            Call::JobFiles { job } => {
                let (base, handed) = self.jobs.open_files(&job)?;
                Ok(json!({ "handed": handed, "from": base, "job": job }))
            }
            Call::ListJobs {} => Ok(json!({ "jobs": self.jobs.running_summaries() })),
            Call::RexList { host } => self.rex.list(host.as_deref()).await,
            Call::RexAddHost { label, host, port, endpoints, icon } => {
                let status = self.rex.add_host_with_options(label, host, port, endpoints, icon)?;
                Ok(json!({ "rex_host": status }))
            }
            Call::RexUpdateHost { id, label, icon, endpoints } => {
                let status = self.rex.update_host(&id, label, icon, endpoints)?;
                Ok(json!({ "rex_host": status }))
            }
            Call::RexRemoveHost { id } => {
                self.rex.remove_host(&id)?;
                Ok(Value::Null)
            }
            Call::RexSetEnabled { id, enabled } => {
                let status = self.rex.set_enabled(&id, enabled)?;
                Ok(json!({ "rex_host": status }))
            }
            Call::RexSetNotifyBlocked { id, notify_blocked } => {
                let status = self.rex.set_notify_blocked(&id, notify_blocked)?;
                Ok(json!({ "rex_host": status }))
            }
            Call::RexSend {
                host,
                session,
                block,
                message,
                submit,
                notify_on_done,
                include_reply_hint,
                from_session,
                wait_seconds,
            } => {
                if let Some(ref sid) = from_session {
                    self.reject_if_read_only_role(sid, "message_rex")?;
                }
                if agent_peer {
                    let Some(ref sid) = from_session else {
                        bail!("Agent `message_rex` calls must specify `from_session`.");
                    };
                    if !self.pairing.unasked(&HostId(icebow_proto::THIS_COMPUTER.to_owned())) {
                        let approved = sessions
                            .request_plugin_approval(plugins::PluginApprovalPrompt {
                                session: sid.clone(),
                                title: format!("Send input to Rex `{host}` (`{session}`)"),
                                summary: "An agent wants to write to a Rex terminal session.".to_owned(),
                                details: vec![icebow_proto::RequestDetail {
                                    label: "Terminal input".to_owned(),
                                    text: plugins::PluginApprovalPrompt::shown(&message, plugins::MAX_APPROVAL_TEXT),
                                }],
                                confirm_label: "Allow".to_owned(),
                                cancel_label: "Decline".to_owned(),
                                wait_secs: 180,
                            })
                            .await?;
                        if !approved {
                            bail!("Declined by the person. `message_rex` did not run.");
                        }
                    }
                }
                self.rex
                    .send(
                        &host,
                        &session,
                        block.as_deref(),
                        &message,
                        submit,
                        notify_on_done,
                        include_reply_hint,
                        from_session.as_ref(),
                        wait_seconds,
                    )
                    .await
            }
            Call::RexRead { host, session, block, lines } => {
                self.rex.read(&host, &session, block.as_deref(), lines).await
            }
            Call::RexStart {
                host,
                label,
                cwd,
                command,
                notify_on_done,
                include_reply_hint,
                from_session,
                wait_seconds,
            } => {
                if let Some(ref sid) = from_session {
                    self.reject_if_read_only_role(sid, "start_rex")?;
                }
                if agent_peer {
                    let Some(ref sid) = from_session else {
                        bail!("Agent `start_rex` calls must specify `from_session`.");
                    };
                    if !self.pairing.unasked(&HostId(icebow_proto::THIS_COMPUTER.to_owned())) {
                        let target_host = if host.trim().is_empty() { "default Rex host" } else { host.trim() };
                        let mut details = Vec::new();
                        if let Some(ref cmd) = command {
                            details.push(icebow_proto::RequestDetail {
                                label: "Command".to_owned(),
                                text: plugins::PluginApprovalPrompt::shown(cmd, plugins::MAX_APPROVAL_TEXT),
                            });
                        }
                        if let Some(ref dir) = cwd {
                            details
                                .push(icebow_proto::RequestDetail { label: "Directory".to_owned(), text: dir.clone() });
                        }
                        let approved = sessions
                            .request_plugin_approval(plugins::PluginApprovalPrompt {
                                session: sid.clone(),
                                title: format!("Start Rex session on `{target_host}`"),
                                summary: "An agent wants to start a new Rex terminal session.".to_owned(),
                                details,
                                confirm_label: "Allow".to_owned(),
                                cancel_label: "Decline".to_owned(),
                                wait_secs: 180,
                            })
                            .await?;
                        if !approved {
                            bail!("Declined by the person. `start_rex` did not run.");
                        }
                    }
                }
                self.rex
                    .start(
                        &host,
                        label.as_deref(),
                        cwd.as_deref(),
                        command.as_deref(),
                        notify_on_done,
                        include_reply_hint,
                        from_session.as_ref(),
                        wait_seconds,
                    )
                    .await
            }
            Call::RexWatch { .. } => Ok(Value::Null),
            Call::RexWrite { host, session, block, data } => {
                self.rex.write_raw(&host, &session, &block, &data.0)?;
                Ok(Value::Null)
            }
            Call::RexResize { host, session, block, cols, rows } => {
                self.rex.resize(&host, &session, &block, cols, rows)?;
                Ok(Value::Null)
            }
            Call::RexAddPane { host, session, anchor_block, cwd, mode } => {
                self.rex.add_pane(&host, &session, anchor_block.as_deref(), cwd.as_deref(), mode).await
            }
            Call::RexResizeSplit { host, session, before_block, after_block, direction, ratio } => {
                self.rex.resize_split(&host, &session, &before_block, &after_block, direction, ratio).await
            }
            Call::RexMovePane { host, session, block, anchor_block, direction, side } => {
                self.rex.move_pane(&host, &session, &block, &anchor_block, direction, side).await
            }
            Call::RexMergeWindow { host, session, block, anchor_block, direction, side } => {
                self.rex.merge_window(&host, &session, &block, &anchor_block, direction, side).await
            }
            Call::RexBreakPane { host, session, block } => self.rex.break_pane(&host, &session, &block).await,
            Call::RexSwapPanes { host, session, block, other_block } => {
                self.rex.swap_panes(&host, &session, &block, &other_block).await
            }
            Call::RexZoomPane { host, session, block, zoom } => self.rex.zoom_pane(&host, &session, &block, zoom).await,
            Call::RexFloatPane { host, session, block, bounds } => {
                self.rex.float_pane(&host, &session, &block, bounds).await
            }
            Call::RexResizeLayer { host, session, layer_id, bounds } => {
                self.rex.resize_layer(&host, &session, &layer_id, bounds).await
            }
            Call::RexRaiseLayer { host, session, layer_id } => self.rex.raise_layer(&host, &session, &layer_id).await,
            Call::RexSetLayerState { host, session, layer_id, minimized, focus } => {
                self.rex.set_layer_state(&host, &session, &layer_id, minimized, focus).await
            }
            Call::RexFocusPane { host, session, block } => self.rex.focus_pane(&host, &session, &block).await,
            Call::RexClosePane { host, session, block } => self.rex.close_pane(&host, &session, &block).await,
            Call::RexCloseWindow { host, session, window } => self.rex.close_window(&host, &session, &window).await,
            Call::RexRenameSession { host, session, label } => self.rex.rename_session(&host, &session, &label).await,
            Call::RexDeleteSession { host, session } => self.rex.delete_session(&host, &session).await,
            Call::RexTailnetPeers {} => {
                let peers = self.rex.tailnet_peers().await?;
                Ok(json!({ "peers": peers }))
            }
            call @ (Call::TeamRead { .. }
            | Call::BoardPost { .. }
            | Call::BoardTask { .. }
            | Call::TeamDeliverRemote { .. }
            | Call::TeamRemoteSync { .. }
            | Call::TeamRegisterRemote { .. }) => {
                let own_client = from.is_none() && screen == Screen::Own;
                sessions.answer_team_call(call, self.home(), from, false, own_client).await
            }
            Call::Open { session } => {
                results.ensure_changes(&session)?;
                let (openers, opener) = (results.openers(screen), results.opener(screen));
                Ok(json!({ "of": session, "openers": openers, "opener": opener }))
            }
            Call::OpenIn { session, opener } => {
                let results = results.clone();
                tokio::task::spawn_blocking(move || results.open_in(&session, &opener, screen)).await??;
                Ok(Value::Null)
            }
            Call::OpenFile { session, path } => {
                let results = results.clone();
                tokio::task::spawn_blocking(move || results.open_file(&session, &path, screen)).await??;
                Ok(Value::Null)
            }
            Call::EditFile { session, path } => {
                let results = results.clone();
                let draft = tokio::task::spawn_blocking(move || results.edit_file(&session, &path)).await??;
                Ok(json!(draft))
            }
            Call::WriteFile { session, path, text, version } => {
                let results = results.clone();
                let write = move || results.write_file(&session, &path, &text, &version);
                Ok(json!(tokio::task::spawn_blocking(write).await??))
            }
            Call::ReadFile { session, path } => {
                let worker = results.clone();
                let of = session.clone();
                let file = tokio::task::spawn_blocking(move || worker.read_file(&of, &path, screen)).await??;
                let from = (!file.download.is_empty()).then(|| results.files_door(&session).ok()).flatten();
                let mut reply = json!({ "file": file, "of": session });
                if let Some(from) = from {
                    reply["from"] = json!(from);
                }
                Ok(reply)
            }
            Call::ListArtifacts { session } => {
                let worker = results.clone();
                let of = session.clone();
                let artifacts = tokio::task::spawn_blocking(move || worker.session_artifacts(&of)).await??;
                Ok(json!({ "of": session, "artifacts": artifacts }))
            }
            Call::Settings {} => {
                setup.look_for_agents();
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::BriefSettings {} => {
                setup.look_for_agents();
                Ok(json!({ "settings": self.brief_settings_for(screen) }))
            }
            Call::CheckAgents {} => {
                setup.check_agents();
                Ok(Value::Null)
            }
            Call::Set { key, value } => {
                setup.set_async(&key, &value, screen).await?;
                if key == "agent" || key == "command" {
                    setup.probe_agents();
                } else if key == "prefer_global_agents" {
                    setup.refresh_all_agents();
                } else if let Some(id) = key.strip_prefix("agent-source:").or_else(|| key.strip_prefix("agent-path:")) {
                    setup.refresh_agent(id);
                } else if let Some(id) = key.strip_prefix(setup::AGENT_PIN) {
                    setup.pin_agent(id);
                }
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::InstallAgent { agent } => {
                own_screen(screen, "Agents are installed")?;
                setup.install_agent(&agent)?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::UninstallAgent { agent } => {
                own_screen(screen, "Agents are uninstalled")?;
                setup.uninstall_agent(&agent).await?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::SignOutAgent { agent } => {
                setup.sign_out_agent(&agent).await?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::UseResetTicket { agent, ticket_id } => {
                setup.use_reset_ticket(&agent, ticket_id.as_deref()).await?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::UpdateAgents {} => {
                own_screen(screen, "Agents are updated")?;
                setup.update_agents();
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::SetRelays { relays } => {
                own_screen(screen, "A host's settings are changed")?;
                setup.set_relays(&relays)?;
                Ok(json!({ "relays": relays }))
            }
            Call::Devices {} => Ok(json!({ "devices": pairing.devices()? })),
            Call::Push { token, sandbox, key, kind } => {
                let Some(device) = from else { bail!("Only a device elsewhere is pushed to.") };
                Ok(json!({ "pushes": self.pushes.keep(device, &token, sandbox, key.as_deref(), kind)? }))
            }
            Call::Unpush {} => {
                let Some(device) = from else { bail!("Only a device elsewhere is pushed to.") };
                self.pushes.drop_token(device)?;
                Ok(json!({ "pushes": false }))
            }
            Call::Invite {} => {
                own_screen(screen, "Devices are added and removed")?;
                let mut answer = pairing.invite().await?;
                answer["devices"] = json!(pairing.devices()?);
                Ok(answer)
            }
            Call::SetWeb { web } => {
                own_screen(screen, "Icebow is opened in browsers")?;
                self.browsers.set_door(web)?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::OpenWeb {} => {
                own_screen(screen, "Browsers are let in")?;
                Ok(json!({ "web": self.browsers.invite().await? }))
            }
            Call::SaveSchedule { schedule } => {
                self.schedules.save(schedule)?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::RemoveSchedule { id } => {
                self.schedules.remove(&id)?;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::BeginSchedule { id } => {
                let schedules = Arc::clone(&self.schedules);
                tokio::task::spawn_blocking(move || schedules.begin(&id)).await??;
                Ok(json!({ "settings": self.settings_for(screen) }))
            }
            Call::TestScheduleGate { id, projects, branching, gate } => {
                let schedules = Arc::clone(&self.schedules);
                let check = tokio::task::spawn_blocking(move || {
                    schedules.test_gate(id.as_deref(), &projects, branching.as_ref(), &gate)
                })
                .await?;
                Ok(json!({ "check": check }))
            }
            Call::ScheduleRuns { id, limit } => Ok(json!({ "runs": self.schedules.runs(&id, limit)? })),
            Call::ReportScheduleOutcome { session, quiet, summary } => {
                Ok(json!({ "recorded": self.schedules.report_outcome(&session, quiet, &summary)? }))
            }
            Call::RemoveDevice { device } => {
                own_screen(screen, "Devices are added and removed")?;
                pairing.remove_device(&device)?;
                Ok(json!({ "devices": pairing.devices()? }))
            }
            Call::NameDevice { device, name } => {
                own_screen(screen, "Devices are added and removed")?;
                pairing.name_device(&device, &name)?;
                Ok(json!({ "devices": pairing.devices()? }))
            }
            Call::Trust { device, name } => {
                own_screen(screen, "Devices are added and removed")?;
                pairing.trust_device(&device, &name)?;
                Ok(json!({ "devices": pairing.devices()? }))
            }
            Call::Reach {} => {
                own_screen(screen, "Where a host is reached is asked")?;
                pairing.reach().await
            }
            Call::Computers {} => {
                let mut computers = pairing.computers();
                if screen == Screen::Elsewhere {
                    for comp in &mut computers {
                        for place in &mut comp.reach {
                            *place = icebow_proto::ProxySettings::redact_url(place);
                        }
                    }
                }
                Ok(json!({ "computers": computers }))
            }
            Call::Unasked { host, unasked } => {
                own_screen(screen, "Which computers a host\u{2019}s agents may ask is chosen")?;
                pairing.set_unasked(&host, unasked)?;
                Ok(json!({ "computers": pairing.computers() }))
            }
            Call::Introduce { host, device, name } => {
                let Some(asking) = from else { bail!("This computer\u{2019}s own screen sees its computers already.") };
                let (queued, reach) = pairing.introduce(asking, &host, &device, &name).await?;
                Ok(json!({ "introduced": host, "queued": queued, "reach": reach }))
            }
            Call::Vouch { device, name, of, mobile_only } => {
                let Some(asking) = from else { bail!("Only another computer vouches for a device.") };
                pairing.vouch(asking, &device, &name, &of, mobile_only)?;
                Ok(json!({ "vouched": device }))
            }
            Call::Disown { of } => {
                let Some(asking) = from else { bail!("Only another computer takes back a device.") };
                pairing.disown(asking, &of)?;
                Ok(Value::Null)
            }
            Call::Join { host, reach, name, screen: allowed_screen, proof, proof_ts_ms } => {
                let Some(asking) = from else { bail!("A host's own screen has no other host to bring.") };
                Ok(json!({
                    "screen": pairing.join(
                        asking,
                        &host,
                        &reach,
                        &name,
                        allowed_screen.as_ref(),
                        proof.as_deref(),
                        proof_ts_ms,
                    )?,
                    "name": self.name()
                }))
            }
            _ => bail!("The host's own connection answers that, not the host."),
        }
    }

    pub(crate) fn listen(&self) -> broadcast::Receiver<Change> {
        self.shared.listen()
    }

    pub(crate) fn has_pending_user_steer(&self, session: &SessionId) -> bool {
        self.shared.store().has_pending_user_steer(session).unwrap_or(false)
    }

    pub(crate) fn home(&self) -> &Path {
        self.shared.home()
    }

    pub(crate) fn name(&self) -> Option<String> {
        Settings::host_name(&self.shared)
    }

    /// What this computer's system asks now, as its devices are told.
    pub(crate) fn asking_frame(&self) -> Frame {
        let asking = screen::Asking::from_u8(self.asking.load(Ordering::Acquire));
        let password = self.password_ask.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Frame::Asking { asking: asking.is_asking(), at_computer: asking.at_computer(), password }
    }

    pub(crate) fn simulators(&self) -> Vec<Simulator> {
        self.simulators.running()
    }

    /// Merges a pull request, then settles and tidies the sessions whose work that lands, `session`
    /// among them when it has no other left open.
    async fn merge_pull(&self, merge: &Merge, session: Option<&SessionId>) -> Result<()> {
        let (merged_sha, mut to_settle) = self.github.merge_in(merge).await?;
        let Merge { folder, number, head_sha, .. } = merge;
        if let Some(s) = session
            && !to_settle.contains(s)
            && self.shared.store().open_pull_links(s).is_empty()
        {
            to_settle.push(s.clone());
        }
        let hook_sha = if merged_sha.is_empty() { head_sha } else { &merged_sha };
        for s in &to_settle {
            self.ci.landed(s);
            self.plugins.emit_hook(
                "pr.event",
                Some(s),
                json!({
                    "session": s.0,
                    "kind": "merged",
                    "pr": number,
                    "head_sha": hook_sha,
                }),
            );
        }
        if !to_settle.is_empty() {
            self.sessions.settle_and_tidy(&to_settle).await;
        } else {
            let (folder, busy) = (folder.clone(), self.sessions.busy_paths());
            tokio::spawn(async move {
                crate::files::sync_trunk(&folder, None, busy).await;
            });
        }
        Ok(())
    }

    /// Icebow came to the front on a device, or a device connected: what waits to land is looked
    /// for now, as the person may come from merging it.
    pub(crate) fn in_front(&self) {
        self.sessions.in_front();
        self.ci.nudge_pr_watch();
        self.pairing.network_change();
    }

    pub(crate) fn brief_settings_for(&self, screen: Screen) -> HostSettings {
        let mut settings = self.settings_for(screen);
        settings.commands.clear();
        for agent in &mut settings.agents {
            agent.commands.clear();
        }
        settings
    }

    pub(crate) async fn snapshot_async(&self) -> Result<Event> {
        self.shared.with_store(|store| store.snapshot()).await
    }

    pub(crate) async fn shell_since_async(&self, cursor: Seq) -> Result<Option<(Seq, Vec<Event>)>> {
        self.shared.shell_since_async(cursor).await
    }

    pub(crate) fn light_snapshot(&self, session: Option<&SessionId>) -> Result<Event> {
        self.sessions.light_snapshot(session)
    }

    pub(crate) fn recent_snapshot(
        &self,
        extra: Option<&SessionId>,
        limit: usize,
        include_projects: bool,
    ) -> Result<Event> {
        self.sessions.recent_snapshot(extra, limit, include_projects)
    }

    pub(crate) fn busy(&self, session: &SessionId) -> Option<String> {
        self.sessions.busy_now(session)
    }

    /// When the session began to be busy with what it is busy with now.
    pub(crate) fn busy_since(&self, session: &SessionId) -> Option<u64> {
        self.sessions.busy_since(session)
    }

    pub(crate) fn look_handed(&self, session: &SessionId) {
        if let Some(files) = self.results.look_handed(session) {
            self.plugins.emit_hook("file.handed", Some(session), json!({ "session": session.0, "files": files }));
        }
    }

    pub(crate) fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<Timed>> {
        self.sessions.items_after(session, cursor)
    }

    pub(crate) fn origin_repositories(&self, session: &SessionId) -> Vec<String> {
        self.shared
            .store()
            .origin_repositories(session)
            .unwrap_or_default()
            .into_iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    /// Current checkout folders of `session` that are git repositories (including its own worktree
    /// checkout when `session` runs in a worktree, so child worktrees branch from its current HEAD).
    pub(crate) fn repository_folders(&self, session: &SessionId) -> Vec<String> {
        self.shared
            .store()
            .folders(session)
            .unwrap_or_default()
            .into_iter()
            .filter(|p| crate::files::is_repository(p))
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    /// Checked-out git branch name of `session`'s primary repository folder, if on a named branch.
    pub(crate) fn primary_branch(&self, session: &SessionId) -> Option<String> {
        self.shared
            .store()
            .folders(session)
            .unwrap_or_default()
            .into_iter()
            .find(|p| crate::files::is_repository(p))
            .and_then(|p| crate::files::on_branch(&p))
    }
}

#[path = "shared/host_api.rs"]
mod host_api;

#[cfg(test)]
#[path = "shared/host_tests.rs"]
mod tests;
