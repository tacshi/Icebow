//! The host on this computer: its sessions, the devices and computers it is paired with, its
//! settings and agents, and what its sessions leave to look at. What a device asks of it comes in
//! through `answers`, which hands it to the part that owns it.

mod activity;
mod answers;
mod apps;
mod asking;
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
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context, Result};
use icebow_proto::{
    DeviceId, Event, Frame, HostActivity, HostSettings, KeeperState, PasswordAsk, Request, RexListSnapshot, Saying,
    Seq, SessionId, Simulator,
};
use serde_json::{Value, json};
use tokio::sync::{Notify, broadcast};

#[cfg(test)]
pub(in crate::host) use self::answers::open_plugins;
use self::{
    activity::Activity,
    answers::open_plugins_with_bridge,
    apps::{Apps, PreviewHub},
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
    answers::wrap_untrusted_plugin_output,
    apps::App,
    asking::{CallerAnswer, Reply},
    plugins::{SpeechAsk, SpeechGiven},
    sessions::{Awaited, MOST_HOPS},
    shared::{Change, Screen, Tallied, Written, schedule_book::words as schedule_words, wait_user_steer},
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
    asking: Arc<screen::Prompts>,
    password_ask: Mutex<Option<PasswordAsk>>,
    /// Has the system's prompts looked for at once.
    prompt_soon: Arc<Notify>,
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
        plugins.attach_program(tool.clone());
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
            asking: Arc::default(),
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
        self.setup.stay_awake();
        self.pushes.watch(self.asking.clone());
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

    /// Asks the person on a card in `session`, which goes once `time` is over or nobody waits for it.
    pub(crate) async fn ask_person(&self, session: &SessionId, request: Request, time: Duration) -> Result<Reply> {
        self.sessions.ask_person(session, request, time).await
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
                let asking_now = host.asking.now().0.is_asking();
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
        if self.asking.note(asking) {
            self.shared.tell(Change::Asking);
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

    pub(crate) fn agent_peer_session(&self, pid: u32) -> Option<SessionId> {
        crate::agent::agent_peer_session(pid)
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

    pub(crate) fn listen(&self) -> broadcast::Receiver<Change> {
        self.shared.listen()
    }

    /// The same changes as [`Self::listen`] gives, for a client to tell of.
    pub(crate) fn told(&self) -> broadcast::Receiver<Arc<(Change, Written)>> {
        self.shared.told()
    }

    /// What clients were told last of the Rex computers, for one that missed it.
    pub(crate) fn rex_list_told(&self) -> Option<Box<RexListSnapshot>> {
        self.rex.list_told()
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
        let (asking, _) = self.asking.now();
        let password = self.password_ask.lock().unwrap_or_else(PoisonError::into_inner).clone();
        Frame::Asking { asking: asking.is_asking(), at_computer: asking.at_computer(), password }
    }

    pub(crate) fn simulators(&self) -> Vec<Simulator> {
        self.simulators.running()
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

    pub(crate) async fn shell_from(&self, cursor: Option<Seq>) -> Result<(Seq, Vec<Event>)> {
        self.shared.shell_from(cursor).await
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

    pub(crate) async fn items_after(&self, session: &SessionId, cursor: Option<Seq>) -> Result<Vec<Timed>> {
        let (shared, session) = (self.shared.clone(), session.clone());
        tokio::task::spawn_blocking(move || shared.store().items_after(&session, cursor)).await?
    }

    pub(crate) fn origin_repositories(&self, session: &SessionId) -> Vec<String> {
        let folders = self.shared.store().origin_folders(session).unwrap_or_default();
        folders
            .into_iter()
            .filter(|p| crate::files::is_repository(p))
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
