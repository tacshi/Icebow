mod composer;
mod hosts;
#[cfg(target_os = "ios")]
mod ios;
mod kept_draft;
pub(crate) mod order;
pub(crate) mod plugins;
pub(crate) mod projects;
pub(crate) mod quota;
pub(crate) mod routing;
pub(crate) mod sidecars;
pub(crate) mod sign_in;
mod tsnet;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use icebow_client::Link;
use icebow_proto::{
    AGENT_AUTO, AGENT_CUSTOM, Call, ConnectorSecretBundle, HostId, HostSettings, PluginBundle, PluginSecretRef,
    Project, ProjectId, Quote, SessionId, SessionSummary, SharedConfig, SyncedPluginSource,
};
use nsh_core::prelude::*;

pub(crate) use self::composer::{Along, AttachKind, Offered, ProviderOffer, SidecarDraft, artifact_asked};
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use self::hosts::home_of;
#[cfg(target_os = "android")]
pub(crate) use self::hosts::home_of_in;
#[cfg(test)]
use self::projects::matching_projects;
#[cfg(test)]
use self::projects::resolve_switched_projects;
pub(crate) use self::projects::{
    MergedProject, SwitchedTarget, matching_target_note, merged_subtitle, other_computers_label,
};
pub(crate) use self::quota::FleetQuotaAgent;
pub(crate) use self::routing::FleetAgent;
use self::{
    composer::{PASTED, clear_pasted},
    hosts::{KEPT, LOOKS, MeetTracker, Starting, keeps, pick_failover_host_index},
    plugins::DesktopPlugins,
    projects::resolve_switched_target,
};
use crate::{
    drafts::Drafts,
    host::{Host, Place, Shared, off_thread},
    keybindings::Keybindings,
    prefs::{LocalHost, Prefs},
    stage::{Stage, should_park_side},
};

/// A non-archived `@provider` sidecar bound to a parent session, along with the host running it.
#[derive(Clone, PartialEq)]
pub(crate) struct BoundSidecar {
    pub host: Host,
    pub session: SessionSummary,
    pub sidecar: icebow_proto::SessionSidecar,
}

/// The link the quota widgets open (packaging/ios/widgets): Icebow shows the Quota sheet.
const QUOTA_LINK: &str = "icebow1://quota";
const SHARED_CONFIG_FILE: &str = "shared_config.json";

fn load_shared_config(home: &Path) -> SharedConfig {
    std::fs::read_to_string(home.join(SHARED_CONFIG_FILE))
        .ok()
        .and_then(|text| serde_json::from_str::<SharedConfig>(&text).ok())
        .unwrap_or_default()
}

fn save_shared_config(home: &Path, config: &SharedConfig) {
    let _ = std::fs::create_dir_all(home);
    if let Ok(body) = serde_json::to_string_pretty(config) {
        let tmp = home.join(format!("{SHARED_CONFIG_FILE}.tmp"));
        if std::fs::write(&tmp, format!("{body}\n")).is_ok() {
            let _ = std::fs::rename(&tmp, home.join(SHARED_CONFIG_FILE));
        }
    }
}

fn initial_hosts(home: &Path, own_now: bool, shared: Shared) -> Vec<Host> {
    if own_now {
        return vec![Host::start(Place::Here(home.to_path_buf()), shared)];
    }
    let mut paired = Vec::new();
    if icebow_link::paired(home) {
        paired.push(Host::start(Place::Elsewhere { home: home.to_path_buf(), code: None }, shared));
    }
    paired.extend(
        icebow_link::others(home)
            .into_iter()
            .filter(|folder| icebow_link::paired(folder))
            .map(|folder| Host::start(Place::Elsewhere { home: folder, code: None }, shared)),
    );
    if paired.is_empty() {
        vec![Host::start(Place::Elsewhere { home: home.to_path_buf(), code: None }, shared)]
    } else {
        paired
    }
}

fn search_words(typed: &str) -> Vec<String> {
    typed.split_whitespace().map(str::to_lowercase).collect()
}

fn found_in(title: &str, about: &str, words: &[String]) -> Option<u8> {
    let (title, about) = (title.to_lowercase(), about.to_lowercase());
    let titled = words.iter().all(|word| title.contains(word));
    let found = titled || words.iter().all(|word| title.contains(word) || about.contains(word));
    found.then_some(if titled { 0 } else { 1 })
}

fn about(session: &SessionSummary) -> String {
    format!("{}\n{}\n{}", session.id.0, session.projects.join("\n"), session.says)
}

/// Priority bucket for session mentions: working (including waiting or running background tasks)
fn in_order_added<T>(mut all: Vec<(T, Project)>) -> Vec<(T, Project)> {
    all.sort_by_key(|(_, project)| project.added_ms);
    all
}

/// When `project` was last worked in: the latest a session in it changed, or else when it was
/// added, so that a folder just added counts as just used.
#[cfg(test)]
fn last_used(project: &Project, sessions: &[SessionSummary]) -> u64 {
    let worked = sessions.iter().filter(|session| session.projects.contains(&project.name));
    worked.map(|session| session.updated_ms).fold(project.added_ms, u64::max)
}

/// Projects with when each was last used, the latest first; those used at once keep their order.
fn most_recent_first<T>(mut all: Vec<(T, Project, u64)>) -> Vec<(T, Project, u64)> {
    all.sort_by_key(|(_, _, used)| std::cmp::Reverse(*used));
    all
}

/// One-shot navigation request queued for the top-level sessions shell.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum DeskRequest {
    Settings(Option<&'static str>),
    Quota,
    Rex(Option<Box<Host>>),
}

#[derive(Clone, PartialEq)]
pub(crate) struct Listed {
    pub host: Host,
    pub session: SessionSummary,
}

impl Listed {
    pub(crate) fn key(&self) -> (PathBuf, SessionId) {
        (self.host.place().home().clone(), self.session.id.clone())
    }
}

/// When a session began, which nothing it does later moves; from a host that does not say, when
/// its present turn began.
pub(crate) fn begun(session: &SessionSummary) -> u64 {
    if session.created_ms > 0 { session.created_ms } else { session.since_ms }
}

fn session_pref_key(host: &Host, session: &SessionId) -> String {
    format!("{}\t{}", host.place().home().display(), session.0)
}

fn make_sidecar_activity_memo(hosts: Signal<Vec<Host>>) -> Memo<HashMap<order::SessionKey, order::SidecarActivity>> {
    computed(move || {
        let all_hosts = hosts.get();
        let mut active_sidecars: Vec<Listed> = Vec::new();
        for &host in &all_hosts {
            host.with_sessions(|sessions| {
                for session in sessions {
                    if !session.archived && session.role.is_some() {
                        active_sidecars.push(Listed { host, session: session.clone() });
                    }
                }
            });
        }
        let pairs: Vec<(order::SessionKey, &SessionSummary)> =
            active_sidecars.iter().map(|item| (item.key(), &item.session)).collect();
        order::collect_sidecar_activity(&pairs, |child_key, role| {
            order::resolve_sidecar_parent(child_key, role, &all_hosts)
        })
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Desk {
    hosts: Signal<Vec<Host>>,
    sidecar_activity: Memo<HashMap<order::SessionKey, order::SidecarActivity>>,
    shown: Signal<PathBuf>,
    pinned_offline: Stored<Option<PathBuf>>,
    /// Explicit computer pin in `No project` mode; `None` means auto-route across paired hosts.
    pinned_machine: Signal<Option<PathBuf>>,
    shared: Shared,
    drafts: Drafts,
    settled_open: Signal<bool>,
    thread_folds: Signal<HashMap<order::SessionKey, bool>>,
    side: Signal<bool>,
    glancing: Signal<bool>,
    searched: Signal<Option<String>>,
    home: Stored<PathBuf>,
    own: Signal<bool>,
    own_host: Signal<Option<Host>>,
    pairing: Signal<bool>,
    pairing_error: Signal<Option<String>>,
    met: Stored<MeetTracker>,
    synced_peer_reach: Stored<HashMap<HostId, Vec<String>>>,
    starting: Signal<Starting>,
    prefs: Prefs,
    keybindings: Keybindings,
    plugins: DesktopPlugins,
    stage: Stage,
    sign_ins: sign_in::SignIns,
    sidecar_drafts: Signal<HashMap<(PathBuf, Option<SessionId>), SidecarDraft>>,
    sidecar_panes: Signal<HashMap<order::SessionKey, sidecars::SessionSidecarPane>>,
    sidecar_tracker: Stored<sidecars::SidecarActivityTracker>,
    sidecar_unread_version: Signal<u64>,
    sidecar_reply_drafts: Stored<HashMap<order::SessionKey, String>>,
    seen_closed_sidecar: Stored<u64>,
    asked: Signal<Option<crate::ui::Asked>>,
    offered: Signal<usize>,
    pending_request: Signal<Option<DeskRequest>>,
    shared_config: Signal<SharedConfig>,
    last_pushed_config: Stored<HashMap<PathBuf, SharedConfig>>,
    /// Tracks recent/in-flight `(target_home, kind:id, secret_version)` secret relays so we don't
    /// issue duplicate `ExportConnectorSecrets` / `ImportConnectorSecrets` calls while waiting
    /// for `Change::Settings` or a transient failure to settle.
    secret_sync_attempts: Stored<HashMap<(PathBuf, String, u64), Instant>>,
    client_tsnet: tsnet::ClientTsnet,
    owner: Owner,
}

impl Desk {
    #[cfg(test)]
    pub(crate) fn test_with_homes(homes: &[PathBuf]) -> Self {
        assert!(!homes.is_empty());
        let shown = signal(homes[0].clone());
        let shared = Shared::new(shown);
        let prefs = Prefs::start(homes[0].clone());
        let keybindings = Keybindings::start(homes[0].clone());
        let plugins = DesktopPlugins::new(keybindings);
        let hosts: Vec<Host> = homes
            .iter()
            .enumerate()
            .map(|(i, home)| {
                let place = if i == 0 {
                    Place::Here(home.clone())
                } else {
                    Place::Elsewhere { home: home.clone(), code: None }
                };
                Host::start_test(place, shared)
            })
            .collect();
        let own_host = hosts.iter().copied().find(|host| !host.elsewhere());
        let glancing = signal(false);
        let stage = Stage::new(prefs, glancing);
        let initial_sidecar_panes = load_sidecar_panes(prefs);
        let client_tsnet = tsnet::ClientTsnet::start(homes[0].clone(), true);
        let hosts = signal(hosts);
        let sidecar_activity = make_sidecar_activity_memo(hosts);
        let desk = Self {
            hosts,
            sidecar_activity,
            shown,
            pinned_offline: stored(None),
            pinned_machine: signal(None),
            shared,
            drafts: shared.drafts(),
            settled_open: signal(false),
            thread_folds: signal(HashMap::new()),
            side: signal(true),
            glancing,
            searched: signal(None),
            home: stored(homes[0].clone()),
            own: signal(true),
            own_host: signal(own_host),
            pairing: signal(false),
            pairing_error: signal(None),
            met: stored(MeetTracker::default()),
            synced_peer_reach: stored(HashMap::new()),
            starting: signal(Starting::Idle),
            prefs,
            keybindings,
            plugins,
            stage,
            sign_ins: sign_in::SignIns::new(),
            sidecar_drafts: signal(HashMap::new()),
            sidecar_panes: signal(initial_sidecar_panes),
            sidecar_tracker: stored(sidecars::SidecarActivityTracker::default()),
            sidecar_unread_version: signal(0),
            sidecar_reply_drafts: stored(HashMap::new()),
            seen_closed_sidecar: stored(0),
            asked: signal(None),
            offered: signal(0),
            pending_request: signal(None),
            shared_config: signal(SharedConfig::default()),
            last_pushed_config: stored(HashMap::new()),
            secret_sync_attempts: stored(HashMap::new()),
            client_tsnet,
            owner: Owner::current(),
        };
        effect(move || {
            let to = desk.current().line_of();
            if let Some((prev_home, prev_session)) = untracked(|| desk.drafts.speak_to(to)) {
                untracked(|| desk.flush_draft_for(&prev_home, &prev_session));
            }
        });
        desk.watch_role_invocations();
        desk.watch_sidecars();
        desk
    }

    #[cfg(test)]
    pub(crate) fn test_first_run(home: PathBuf) -> Self {
        let shown = signal(home.clone());
        let shared = Shared::new(shown);
        let prefs = Prefs::start(home.clone());
        let keybindings = Keybindings::start(home.clone());
        let plugins = DesktopPlugins::new(keybindings);
        let hosts = vec![Host::start_test(Place::Elsewhere { home: home.clone(), code: None }, shared)];
        let glancing = signal(false);
        let stage = Stage::new(prefs, glancing);
        let initial_sidecar_panes = load_sidecar_panes(prefs);
        let client_tsnet = tsnet::ClientTsnet::start(home.clone(), false);
        let hosts = signal(hosts);
        let sidecar_activity = make_sidecar_activity_memo(hosts);
        Self {
            hosts,
            sidecar_activity,
            shown,
            pinned_offline: stored(None),
            pinned_machine: signal(None),
            shared,
            drafts: shared.drafts(),
            settled_open: signal(false),
            thread_folds: signal(HashMap::new()),
            side: signal(true),
            glancing,
            searched: signal(None),
            home: stored(home),
            own: signal(false),
            own_host: signal(None),
            pairing: signal(false),
            pairing_error: signal(None),
            met: stored(MeetTracker::default()),
            synced_peer_reach: stored(HashMap::new()),
            starting: signal(Starting::Idle),
            prefs,
            keybindings,
            plugins,
            stage,
            sign_ins: sign_in::SignIns::new(),
            sidecar_drafts: signal(HashMap::new()),
            sidecar_panes: signal(initial_sidecar_panes),
            sidecar_tracker: stored(sidecars::SidecarActivityTracker::default()),
            sidecar_unread_version: signal(0),
            sidecar_reply_drafts: stored(HashMap::new()),
            seen_closed_sidecar: stored(0),
            asked: signal(None),
            offered: signal(0),
            pending_request: signal(None),
            shared_config: signal(SharedConfig::default()),
            last_pushed_config: stored(HashMap::new()),
            secret_sync_attempts: stored(HashMap::new()),
            client_tsnet,
            owner: Owner::current(),
        }
    }

    pub(crate) fn start() -> Self {
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let home = keeps(phone);
        drop(KEPT.set(home.clone()));
        let shown = signal(PathBuf::new());
        let shared = Shared::new(shown);
        let prefs = Prefs::start(home.clone());
        let keybindings = Keybindings::start(home.clone());
        let plugins = DesktopPlugins::new(keybindings);
        let own_now = prefs.local_host() == LocalHost::On;
        let hosts = initial_hosts(&home, own_now, shared);
        let own_host = hosts.iter().copied().find(|host| !host.elsewhere());
        shown.set(hosts[0].place().home().clone());
        let glancing = signal(false);
        let stage = Stage::new(prefs, glancing);
        let initial_sidecar_panes = load_sidecar_panes(prefs);
        let initial_shared_config = load_shared_config(&home);
        let client_tsnet = tsnet::ClientTsnet::start(home.clone(), own_now);
        let hosts = signal(hosts);
        let sidecar_activity = make_sidecar_activity_memo(hosts);
        let desk = Self {
            hosts,
            sidecar_activity,
            shown,
            pinned_offline: stored(None),
            pinned_machine: signal(None),
            shared,
            drafts: shared.drafts(),
            settled_open: signal(false),
            thread_folds: signal(HashMap::new()),
            side: signal(true),
            glancing,
            searched: signal(None),
            home: stored(home.clone()),
            own: signal(own_now),
            own_host: signal(own_host),
            pairing: signal(false),
            pairing_error: signal(None),
            met: stored(MeetTracker::default()),
            synced_peer_reach: stored(HashMap::new()),
            starting: signal(Starting::Idle),
            prefs,
            keybindings,
            plugins,
            stage,
            sign_ins: sign_in::SignIns::new(),
            sidecar_drafts: signal(HashMap::new()),
            sidecar_panes: signal(initial_sidecar_panes),
            sidecar_tracker: stored(sidecars::SidecarActivityTracker::default()),
            sidecar_unread_version: signal(0),
            sidecar_reply_drafts: stored(HashMap::new()),
            seen_closed_sidecar: stored(0),
            asked: signal(None),
            offered: signal(0),
            pending_request: signal(None),
            shared_config: signal(initial_shared_config),
            last_pushed_config: stored(HashMap::new()),
            secret_sync_attempts: stored(HashMap::new()),
            client_tsnet,
            owner: Owner::current(),
        };
        kept_draft::keep(desk.drafts, home.clone(), desk.owner);
        effect(move || {
            let to = desk.current().line_of();
            if let Some((prev_home, prev_session)) = untracked(|| desk.drafts.speak_to(to)) {
                untracked(|| desk.flush_draft_for(&prev_home, &prev_session));
            }
        });
        effect(move || {
            let asked = desk.asked.get();
            desk.offered.set(0);
            if let Some(crate::ui::Asked::Mention(asked)) = asked {
                untracked(|| desk.current().find(&asked));
            }
        });
        let was_tsnet_running = stored(false);
        effect(move || {
            let is_running = desk.client_tsnet.status().is_running();
            let became_running = is_running && !was_tsnet_running.with(|prev| *prev);
            was_tsnet_running.replace(is_running);
            if became_running {
                for host in untracked(|| desk.hosts()) {
                    if host.elsewhere() && !untracked(|| host.connected()) {
                        host.reconnect();
                    }
                }
            }
        });
        effect(move || {
            let epoch = desk.client_tsnet.network_epoch();
            if epoch > 0 {
                for host in untracked(|| desk.hosts()) {
                    if host.elsewhere() {
                        if !untracked(|| host.connected()) {
                            host.arm_offline_grace();
                        }
                        host.reconnect();
                    }
                }
            }
        });
        desk.watch_role_invocations();
        desk.watch_sidecars();
        desk.watch_drafts();
        desk.watch_shared_config();
        desk.watch_hosts();
        desk.plugins.watch(move || desk.own().or_else(|| Some(desk.current())));
        desk.look();
        desk.spawn_background_loops(home);
        desk
    }

    pub(crate) fn client_tsnet_status(self) -> icebow_proto::EmbeddedTailscaleStatus {
        self.client_tsnet.status()
    }

    pub(crate) fn client_tsnet_set_enabled(self, on: bool) {
        self.client_tsnet.set_enabled(on);
    }

    pub(crate) fn client_tsnet_login(self, req: icebow_proto::TailscaleLoginRequest) -> Result<(), String> {
        self.client_tsnet.login(req)
    }

    pub(crate) fn client_tsnet_logout(self) {
        self.client_tsnet.logout();
    }

    pub(crate) fn client_tsnet_on_proxy_changed(self) {
        if !self.own.get_untracked() {
            self.client_tsnet.on_proxy_changed();
        }
    }

    fn watch_role_invocations(self) {
        let seen_roles = stored(HashMap::<PathBuf, u64>::new());
        effect(move || {
            let hosts = self.hosts();
            let updates: Vec<_> = hosts.into_iter().map(|h| (h, h.place().home().clone(), h.role_invoked())).collect();
            untracked(|| {
                for (host, home, invoked) in updates {
                    let Some((parent, child, remote_host, _, tick)) = invoked else { continue };
                    let fresh = seen_roles.with(|map| {
                        let prev = map.get(&home).copied().unwrap_or(0);
                        if tick > prev {
                            map.insert(home.clone(), tick);
                            true
                        } else {
                            false
                        }
                    });
                    if fresh {
                        let sidecar_host = match remote_host.as_ref() {
                            Some(id) => self.host_by_id(id).filter(|h| h.connected()),
                            None => Some(host),
                        };
                        let Some(sidecar_host) = sidecar_host else { continue };
                        let parent_key = (home.clone(), parent.clone());
                        let sidecar_key = (sidecar_host.place().home().clone(), child.clone());
                        self.set_sidecar_pane_state(
                            parent_key.clone(),
                            sidecars::SessionSidecarPane { open: true, focused: Some(sidecar_key) },
                        );
                        let current = self.current();
                        let active_key = current.open_session().map(|s| (current.place().home().clone(), s.id));
                        let parent_is_draft = host.session(&parent).is_none_or(|s| s.turns == 0);
                        if sidecars::should_auto_focus_invoked_sidecar(
                            active_key.as_ref(),
                            &parent_key,
                            parent_is_draft,
                        ) {
                            if !self.is_open(&host, &parent) {
                                self.open_on(&host, &parent);
                            }
                            self.open_sidecar_for_parent(host, &parent, &sidecar_host, &child);
                        }
                    }
                }
            });
        });
    }

    /// Unified reactive coordinator for per-session sidecar following, explicit close tracking,
    /// background working/unread activity tracking, and archived-session cleanup.
    fn watch_sidecars(self) {
        effect(move || {
            let hosts = self.hosts();
            let current = self.current();
            let _ = current.line_of();
            for host in &hosts {
                host.with_sessions(|_| ());
            }
            let _ = self.sidecar_panes.get();
            let _ = self.stage.closed_sidecar();
            let _ = self.stage.beside();
            let _ = self.stage.beside_parent();
            let _ = self.stage.is_surface_open(&crate::stage::SurfaceId::session());
            let _ = self.stage.is_surface_visible(&crate::stage::SurfaceId::session());
            let _ = self.glancing();
            self.reconcile_sidecars();
        });
    }

    /// Synchronously reconciles explicit sidecar close events, background unread tracking,
    /// archived-parent cleanup, and strict per-session sidecar following in Right Stage.
    ///
    /// Called both reactively from [`Self::watch_sidecars`] and synchronously inside session
    /// navigation methods (`open_on`, `go_home`, `work_on`, `chat_on`, `start_in`,
    /// `close_active_sidecar`) so switching sessions never flashes a foreign sidecar for a frame.
    fn reconcile_sidecars(&self) {
        untracked(|| {
            let hosts = self.hosts();
            let current = self.current();
            let (current_home, active_session) = current.line_of();
            let closed_event = self.stage.closed_sidecar();
            let stage_beside = self.stage.beside();
            let stage_beside_parent = self.stage.beside_parent();
            let stage_session_open = self.stage.is_surface_open(&crate::stage::SurfaceId::session());
            let stage_session_visible = self.stage.is_surface_visible(&crate::stage::SurfaceId::session());
            let glancing = self.glancing();

            // 1. Apply any explicit user close FIRST so step 4 never reopens a just-closed
            //    sidecar.
            if let Some((parent_home, parent_id, seq)) = closed_event {
                let fresh = self.seen_closed_sidecar.with(|prev| {
                    if seq > *prev {
                        *prev = seq;
                        true
                    } else {
                        false
                    }
                });
                if fresh {
                    self.record_sidecar_closed(parent_home, parent_id);
                }
            }

            // 2. Reconcile background working/unread state across all bound sidecars.
            let mut synced_hosts = Vec::new();
            let mut snapshots = Vec::new();
            for host in &hosts {
                let host_home = host.place().home().clone();
                host.with_sessions(|sessions| {
                    if !sessions.is_empty() {
                        synced_hosts.push(host_home.clone());
                    }
                    for session in sessions {
                        if session.role.is_some() {
                            snapshots.push(sidecars::SidecarSnapshot {
                                key: (host_home.clone(), session.id.clone()),
                                state: session.state,
                                turns: session.turns,
                                updated_ms: session.updated_ms,
                                settled: session.settled,
                                archived: session.archived,
                            });
                        }
                    }
                });
            }
            let viewed_sidecar = if !glancing && stage_session_visible {
                stage_beside.as_ref().and_then(|(h, id)| {
                    h.session(id).is_some_and(|s| s.role.is_some()).then(|| (h.place().home().clone(), id.clone()))
                })
            } else {
                None
            };
            let unread_changed =
                self.sidecar_tracker.with(|t| t.reconcile(&synced_hosts, &snapshots, viewed_sidecar.as_ref()));
            if unread_changed {
                self.sidecar_unread_version.update(|v| *v = v.wrapping_add(1));
            }

            // 3. Prune persisted sidecar pane state for parents that were archived or deleted.
            let mut prune_keys: Vec<order::SessionKey> = Vec::new();
            self.sidecar_panes.with_untracked(|panes| {
                for (parent_home, parent_id) in panes.keys() {
                    if let Some(host) = hosts.iter().find(|h| h.place().home() == parent_home)
                        && host.has_sessions()
                        && host.session(parent_id).is_none_or(|s| s.archived)
                    {
                        prune_keys.push((parent_home.clone(), parent_id.clone()));
                    }
                }
            });
            if !prune_keys.is_empty() {
                self.sidecar_panes.update(|panes| {
                    for key in &prune_keys {
                        panes.remove(key);
                    }
                });
                let pref_keys: Vec<(PathBuf, String)> =
                    prune_keys.iter().map(|(h, id)| (h.clone(), id.0.clone())).collect();
                self.prefs.prune_sidecar_panes(&pref_keys);
            }

            // 4. Enforce strict per-session sidecar following in Right Stage.
            let beside_is_sidecar = stage_beside_parent.is_some()
                || stage_beside.as_ref().is_some_and(|(h, id)| h.session(id).is_some_and(|s| s.role.is_some()));

            if let Some(parent_id) = active_session {
                let active_key = (current_home, parent_id.clone());
                let pane = self.sidecar_panes.with_untracked(|panes| panes.get(&active_key).cloned());
                let bound_keys = self.ordered_bound_sidecar_keys(current, &parent_id);
                if let Some((sidecar_home, sidecar_id)) =
                    sidecars::resolve_session_sidecar_to_show(pane.as_ref(), &bound_keys)
                {
                    let already_showing = stage_session_open
                        && stage_beside_parent.as_ref() == Some(&active_key)
                        && stage_beside
                            .as_ref()
                            .is_some_and(|(h, id)| h.place().home() == &sidecar_home && id == &sidecar_id);
                    if !already_showing
                        && let Some(sidecar_host) = hosts.iter().find(|h| h.place().home() == &sidecar_home).copied()
                    {
                        self.stage.open_beside_for_parent(current, &sidecar_host, &sidecar_id, active_key);
                        if !glancing {
                            self.mark_sidecar_viewed(&(sidecar_home, sidecar_id));
                        }
                    }
                } else if beside_is_sidecar {
                    self.stage.suspend_beside();
                }
            } else if beside_is_sidecar {
                self.stage.suspend_beside();
            }
        });
    }

    fn ordered_bound_sidecar_keys(&self, parent_host: Host, parent_id: &SessionId) -> Vec<order::SessionKey> {
        let mut entries = self.sidecars_for(parent_host, parent_id);
        entries.sort_by_key(|entry| entry.session.settled);
        entries.into_iter().map(|entry| (entry.host.place().home().clone(), entry.session.id)).collect()
    }

    fn set_sidecar_pane_state(&self, parent_key: order::SessionKey, next: sidecars::SessionSidecarPane) {
        let changed = self.sidecar_panes.with_untracked(|panes| panes.get(&parent_key) != Some(&next));
        if !changed {
            return;
        }
        let saved = next.to_saved();
        self.sidecar_panes.update(|panes| {
            panes.insert(parent_key.clone(), next);
        });
        self.prefs.set_sidecar_pane(parent_key.0, parent_key.1.0, Some(saved));
    }

    fn record_sidecar_closed(&self, parent_home: PathBuf, parent_id: SessionId) {
        let parent_key = (parent_home, parent_id);
        let focused = self.sidecar_panes.with_untracked(|panes| panes.get(&parent_key).and_then(|p| p.focused.clone()));
        self.set_sidecar_pane_state(parent_key, sidecars::SessionSidecarPane { open: false, focused });
    }

    fn mark_sidecar_viewed(&self, key: &order::SessionKey) {
        if self.sidecar_tracker.with(|t| t.mark_viewed(key)) {
            self.sidecar_unread_version.update(|v| *v = v.wrapping_add(1));
        }
    }

    /// Opens bound sidecar `(sidecar_host, sidecar_id)` in Right Stage under its owning parent
    /// session, recording open + focused state for that parent and clearing any unread badge.
    pub(crate) fn open_sidecar(&self, sidecar_host: &Host, sidecar_id: &SessionId) {
        let parent = untracked(|| {
            let summary = sidecar_host.session(sidecar_id)?;
            let role = summary.role.as_ref()?;
            let parent_host = self.resolve_sidecar_parent_host(*sidecar_host, role)?;
            Some((parent_host, role.parent.clone()))
        });
        if let Some((parent_host, parent_id)) = parent {
            batch(|| {
                if !untracked(|| self.is_open(&parent_host, &parent_id)) {
                    self.open_on(&parent_host, &parent_id);
                }
                self.open_sidecar_for_parent(parent_host, &parent_id, sidecar_host, sidecar_id);
            });
        } else {
            self.stage.open_beside(self.current(), sidecar_host, sidecar_id);
        }
    }

    /// Opens bound sidecar `(sidecar_host, sidecar_id)` for `(parent_host, parent_id)` in Right
    /// Stage, persisting open + focused state and clearing unread immediately.
    pub(crate) fn open_sidecar_for_parent(
        &self,
        parent_host: Host,
        parent_id: &SessionId,
        sidecar_host: &Host,
        sidecar_id: &SessionId,
    ) {
        let parent_key = (parent_host.place().home().clone(), parent_id.clone());
        let sidecar_key = (sidecar_host.place().home().clone(), sidecar_id.clone());
        batch(|| {
            self.set_sidecar_pane_state(
                parent_key.clone(),
                sidecars::SessionSidecarPane { open: true, focused: Some(sidecar_key.clone()) },
            );
            self.mark_sidecar_viewed(&sidecar_key);
            self.stage.open_beside_for_parent(self.current(), sidecar_host, sidecar_id, parent_key);
        });
    }

    /// Explicitly closes the currently shown sidecar in Right Stage, persisting collapsed state
    /// for its owning parent session while remembering which sidecar was focused.
    pub(crate) fn close_active_sidecar(&self) {
        batch(|| {
            self.stage.close_beside();
            self.reconcile_sidecars();
        });
    }

    /// Resets `(parent_host, parent_id)`'s bound sidecar for `agent`, strictly scoped to that
    /// parent session and sidecar (clearing its open/focused pane state, unread state, and unsent
    /// reply draft without affecting any other session).
    pub(crate) fn reset_sidecar(
        &self,
        parent_host: Host,
        parent_id: &SessionId,
        agent: &str,
        child_host: Host,
        child_id: &SessionId,
    ) {
        let parent_key = (parent_host.place().home().clone(), parent_id.clone());
        let child_key = (child_host.place().home().clone(), child_id.clone());
        parent_host.ask(Call::ResetSidecar { session: parent_id.clone(), agent: agent.to_owned() });
        batch(|| {
            if self.sidecar_tracker.with(|t| t.forget(&child_key)) {
                self.sidecar_unread_version.update(|v| *v = v.wrapping_add(1));
            }
            self.sidecar_reply_drafts.with(|drafts| {
                drafts.remove(&child_key);
            });
            let next_focused = self.sidecar_panes.with_untracked(|panes| {
                panes.get(&parent_key).and_then(|p| p.focused.clone()).filter(|f| f != &child_key)
            });
            self.set_sidecar_pane_state(
                parent_key,
                sidecars::SessionSidecarPane { open: false, focused: next_focused },
            );
            if untracked(|| self.stage.beside()).is_some_and(|(h, id)| h == child_host && id == *child_id) {
                self.stage.suspend_beside();
            }
        });
    }

    /// The last focused bound sidecar `(host_home, session_id)` remembered for `(parent_host, parent_id)`.
    pub(crate) fn focused_sidecar_for(&self, parent_host: Host, parent_id: &SessionId) -> Option<order::SessionKey> {
        let key = (parent_host.place().home().clone(), parent_id.clone());
        self.sidecar_panes.with(|panes| panes.get(&key).and_then(|p| p.focused.clone()))
    }

    /// Whether bound sidecar `(sidecar_host, sidecar_id)` has an unread reply completed in the
    /// background while collapsed or while viewing another session.
    pub(crate) fn is_sidecar_unread(&self, sidecar_host: &Host, sidecar_id: &SessionId) -> bool {
        let _ = self.sidecar_unread_version.get();
        let key = (sidecar_host.place().home().clone(), sidecar_id.clone());
        self.sidecar_tracker.with(|t| t.is_unread(&key))
    }

    /// Subtle background sidecar activity summary for `(parent_host, parent_id)`'s row in the
    /// session list: `Some((handle, kind, count))` when any active bound sidecar needs attention,
    /// is working, or has an unread reply.
    pub(crate) fn sidecar_row_activity(
        &self,
        parent_host: Host,
        parent_id: &SessionId,
    ) -> Option<(String, sidecars::SidecarActivityKind, usize)> {
        let _ = self.sidecar_unread_version.get();
        let bound = self.sidecars_for(parent_host, parent_id);
        let items: Vec<(String, icebow_proto::SessionState, bool, bool)> = bound
            .into_iter()
            .filter(|entry| !entry.session.archived && !entry.session.settled)
            .map(|entry| {
                let key = (entry.host.place().home().clone(), entry.session.id.clone());
                let unread = self.sidecar_tracker.with(|t| t.is_unread(&key));
                (entry.sidecar.handle, entry.session.state, entry.session.request.is_some(), unread)
            })
            .collect();
        sidecars::summarize_row_activity(
            items.iter().map(|(h, state, req, unread)| (h.as_str(), *state, *req, *unread)),
        )
    }

    /// Returns the unsent follow-up reply draft scoped to sidecar `(host, id)`.
    pub(crate) fn sidecar_reply_draft(&self, host: Host, id: &SessionId) -> String {
        let key = (host.place().home().clone(), id.clone());
        self.sidecar_reply_drafts.with(|drafts| drafts.get(&key).cloned().unwrap_or_default())
    }

    /// Stores (or clears when empty) the unsent follow-up reply draft scoped to sidecar `(host, id)`.
    pub(crate) fn set_sidecar_reply_draft(&self, host: Host, id: &SessionId, text: String) {
        let key = (host.place().home().clone(), id.clone());
        self.sidecar_reply_drafts.with(|drafts| {
            if text.is_empty() {
                drafts.remove(&key);
            } else {
                drafts.insert(key, text);
            }
        });
    }

    /// Debounced cross-device sync for unsent existing-session composer drafts.
    fn watch_drafts(self) {
        const DRAFT_SYNC_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(500);
        let sync_seq = stored(0_u64);
        effect(move || {
            self.drafts.draft().with(|_| ());
            let Some((home, session)) = untracked(|| self.drafts.note_local_edit()) else {
                return;
            };
            let seq = sync_seq.with(|s| {
                *s = s.wrapping_add(1);
                *s
            });
            self.owner.run(|| {
                drop(spawn(async move {
                    timer(DRAFT_SYNC_DEBOUNCE).await;
                    if sync_seq.get() != seq {
                        return;
                    }
                    self.flush_draft_for(&home, &session);
                }));
            });
        });
    }

    pub(crate) fn flush_draft_for(&self, home: &Path, session: &SessionId) {
        if let Some(host) = self.hosts.with_untracked(|all| all.iter().find(|h| h.place().home() == home).copied()) {
            host.flush_draft_for(session);
        }
    }

    pub(crate) fn flush_current_draft(&self) {
        if let Some((home, session)) = self.drafts.shown_session() {
            self.flush_draft_for(&home, &session);
        }
    }

    pub(crate) fn sidecar_activity_map(&self) -> HashMap<order::SessionKey, order::SidecarActivity> {
        self.sidecar_activity.get()
    }

    pub(crate) fn sidecar_activity_for(&self, host: Host, session: &SessionId) -> order::SidecarActivity {
        let key = (host.place().home().clone(), session.clone());
        self.sidecar_activity.with(|map| map.get(&key).cloned().unwrap_or_default())
    }

    pub(crate) fn has_active_sidecars(&self, host: Host, session: &SessionId) -> bool {
        let key = (host.place().home().clone(), session.clone());
        self.sidecar_activity.with(|map| map.contains_key(&key))
    }

    /// Resolves the host owning `sidecar.parent` (which differs from `child_host` when a parent
    /// session consults a sidecar provider on another paired computer).
    pub(crate) fn resolve_sidecar_parent_host(
        &self,
        child_host: Host,
        sidecar: &icebow_proto::SessionSidecar,
    ) -> Option<Host> {
        match sidecar.parent_host.as_ref() {
            Some(id) => self.host_by_id(id),
            None => Some(child_host),
        }
    }

    /// All non-archived bound sidecars belonging to `(parent_host, parent_id)` across all hosts,
    /// sorted deterministically by `@handle` then session id.
    pub(crate) fn sidecars_for(&self, parent_host: Host, parent_id: &SessionId) -> Vec<BoundSidecar> {
        let mut list = Vec::new();
        for sib_host in self.hosts() {
            sib_host.with_sessions(|sessions| {
                for session in sessions {
                    if session.archived {
                        continue;
                    }
                    let Some(sidecar) = session.role.as_ref() else {
                        continue;
                    };
                    if sidecar.parent != *parent_id {
                        continue;
                    }
                    let Some(resolved_parent) = self.resolve_sidecar_parent_host(sib_host, sidecar) else {
                        continue;
                    };
                    if resolved_parent != parent_host {
                        continue;
                    }
                    list.push(BoundSidecar { host: sib_host, session: session.clone(), sidecar: sidecar.clone() });
                }
            });
        }
        list.sort_by(|a, b| a.sidecar.handle.cmp(&b.sidecar.handle).then_with(|| a.session.id.0.cmp(&b.session.id.0)));
        list
    }

    /// Active (non-archived, non-settled) bound sidecar for `(parent_host, parent_id)` matching
    /// `agent_id` or `handle` (and `target_host` when specified).
    pub(crate) fn active_sidecar_for(
        &self,
        parent_host: Host,
        parent_id: &SessionId,
        agent_id: &str,
        handle: &str,
        target_host: Option<&HostId>,
    ) -> Option<BoundSidecar> {
        self.sidecars_for(parent_host, parent_id).into_iter().find(|entry| {
            if entry.session.archived || entry.session.settled {
                return false;
            }
            let provider_matches = (!agent_id.is_empty() && entry.sidecar.agent_id.eq_ignore_ascii_case(agent_id))
                || (!handle.is_empty() && entry.sidecar.handle.eq_ignore_ascii_case(handle));
            if !provider_matches {
                return false;
            }
            match target_host {
                Some(target_id) => entry.host.stable_host_id().as_ref() == Some(target_id),
                None => entry.host == parent_host,
            }
        })
    }

    /// Active (non-archived, non-settled) bound sidecar for `(parent_host, parent_id)` matching
    /// `agent_id` across local and paired hosts.
    pub(crate) fn active_sidecar_for_agent(
        &self,
        parent_host: Host,
        parent_id: &SessionId,
        agent_id: &str,
    ) -> Option<BoundSidecar> {
        if agent_id.is_empty() {
            return None;
        }
        self.sidecars_for(parent_host, parent_id).into_iter().find(|entry| {
            !entry.session.archived && !entry.session.settled && entry.sidecar.agent_id.eq_ignore_ascii_case(agent_id)
        })
    }

    /// Cross-device LWW reconciliation for portable user config (instructions and connection
    /// metadata), plus strictly in-memory Keychain secret relay over encrypted `icebow/2`.
    fn watch_shared_config(self) {
        effect(move || {
            let hosts = self.hosts();
            let snapshots: Vec<(Host, PathBuf, bool, Option<HostSettings>)> = hosts
                .into_iter()
                .map(|h| {
                    let connected = h.connected();
                    let home = h.place().home().clone();
                    let settings = if connected { h.settings() } else { None };
                    (h, home, connected, settings)
                })
                .collect();
            let local_now = self.shared_config.get();
            untracked(|| {
                let mut merged = local_now.clone();
                let mut changed = false;
                for (_, _, connected, settings) in &snapshots {
                    if *connected
                        && let Some(cfg) = settings.as_ref().and_then(|s| s.shared_config.as_ref())
                        && merged.merge(cfg)
                    {
                        changed = true;
                    }
                }
                if changed {
                    self.shared_config.set(merged.clone());
                    self.persist_shared_config(merged.clone());
                }
                for (host, home, connected, settings) in &snapshots {
                    if !*connected {
                        self.last_pushed_config.with(|map| {
                            map.remove(home);
                        });
                        self.secret_sync_attempts.with(|map| {
                            map.retain(|(h, _, _), _| h != home);
                        });
                        continue;
                    }
                    let Some(mut host_cfg) = settings.as_ref().and_then(|s| s.shared_config.clone()) else { continue };
                    if host_cfg.merge(&merged) {
                        let should_push = self.last_pushed_config.with(|map| {
                            if map.get(home) == Some(&merged) {
                                false
                            } else {
                                map.insert(home.clone(), merged.clone());
                                true
                            }
                        });
                        if should_push {
                            host.ask(Call::SyncConfig { config: merged.clone() });
                        }
                    } else {
                        self.last_pushed_config.with(|map| {
                            map.remove(home);
                        });
                    }
                }

                self.relay_missing_connector_secrets(&merged, &snapshots);
                self.relay_missing_plugin_bundles(&merged, &snapshots);
            });
        });
    }

    /// Relays missing forge/OAuth secrets between connected paired hosts strictly in memory over
    /// encrypted `icebow/2`. Secrets are never persisted to `shared_config.json` or logged.
    fn relay_missing_connector_secrets(
        self,
        merged: &SharedConfig,
        snapshots: &[(Host, PathBuf, bool, Option<HostSettings>)],
    ) {
        if merged.forges.is_empty()
            && merged.oauth_apps.is_empty()
            && merged.connectors.is_empty()
            && merged.plugins.is_empty()
        {
            return;
        }
        let online: Vec<(&Host, &PathBuf, &HostSettings)> = snapshots
            .iter()
            .filter_map(|(h, home, connected, settings)| {
                (*connected).then_some(settings.as_ref()).flatten().map(|s| (h, home, s))
            })
            .collect();
        if online.len() < 2 {
            return;
        }

        const RETRY_COOLDOWN: Duration = Duration::from_secs(30);
        let now = Instant::now();
        let claim = |target_home: &PathBuf, key: String, version: u64| -> bool {
            self.secret_sync_attempts.with(|map| {
                let entry_key = (target_home.clone(), key, version);
                if let Some(prev) = map.get(&entry_key)
                    && now.duration_since(*prev) < RETRY_COOLDOWN
                {
                    return false;
                }
                map.insert(entry_key, now);
                true
            })
        };

        #[derive(Default)]
        struct Batch {
            forges: Vec<String>,
            oauth_apps: Vec<String>,
            accounts: Vec<String>,
            plugins: Vec<PluginSecretRef>,
        }
        let mut batches: HashMap<(PathBuf, PathBuf), (Host, Host, Batch)> = HashMap::new();
        fn enqueue<'a>(
            batches: &'a mut HashMap<(PathBuf, PathBuf), (Host, Host, Batch)>,
            src_host: Host,
            src_home: &Path,
            dst_host: Host,
            dst_home: &Path,
        ) -> &'a mut Batch {
            &mut batches
                .entry((src_home.to_path_buf(), dst_home.to_path_buf()))
                .or_insert_with(|| (src_host, dst_host, Batch::default()))
                .2
        }

        for (host_key, meta) in &merged.forges {
            if meta.deleted || !meta.has_secret || meta.secret_version == 0 {
                continue;
            }
            let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                s.forge_connections.iter().any(|f| {
                    f.host == *host_key
                        && f.kind == meta.kind
                        && f.configured
                        && f.secret_version >= meta.secret_version
                })
            }) else {
                continue;
            };
            for (dst_h, dst_home, dst_s) in &online {
                if dst_home == src_home {
                    continue;
                }
                // Wait until `SyncConfig` metadata has landed on `dst` so `ImportConnectorSecrets` accepts it.
                let Some(local) = dst_s.forge_connections.iter().find(|f| f.host == *host_key && f.kind == meta.kind)
                else {
                    continue;
                };
                if local.secret_version < meta.secret_version
                    && claim(dst_home, format!("forge:{host_key}"), meta.secret_version)
                {
                    enqueue(&mut batches, **src_h, src_home, **dst_h, dst_home).forges.push(host_key.clone());
                }
            }
        }

        for (provider, meta) in &merged.oauth_apps {
            if meta.deleted || !meta.has_secret || meta.secret_version == 0 {
                continue;
            }
            let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                s.oauth_apps
                    .iter()
                    .any(|a| a.provider == *provider && a.has_client_secret && a.secret_version >= meta.secret_version)
            }) else {
                continue;
            };
            for (dst_h, dst_home, dst_s) in &online {
                if dst_home == src_home {
                    continue;
                }
                let Some(local) = dst_s.oauth_apps.iter().find(|a| a.provider == *provider) else { continue };
                if local.secret_version < meta.secret_version
                    && claim(dst_home, format!("app:{provider}"), meta.secret_version)
                {
                    enqueue(&mut batches, **src_h, src_home, **dst_h, dst_home).oauth_apps.push(provider.clone());
                }
            }
        }

        for (account_id, meta) in &merged.connectors {
            if meta.deleted || meta.secret_version == 0 {
                continue;
            }
            let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                s.connectors.iter().any(|c| c.id == *account_id && c.secret_version >= meta.secret_version)
            }) else {
                continue;
            };
            for (dst_h, dst_home, dst_s) in &online {
                if dst_home == src_home {
                    continue;
                }
                let Some(local) = dst_s.connectors.iter().find(|c| c.id == *account_id) else { continue };
                if local.secret_version < meta.secret_version
                    && claim(dst_home, format!("acc:{account_id}"), meta.secret_version)
                {
                    enqueue(&mut batches, **src_h, src_home, **dst_h, dst_home).accounts.push(account_id.clone());
                }
            }
        }

        for (plugin_id, meta) in &merged.plugins {
            if meta.deleted || meta.secrets.is_empty() {
                continue;
            }
            for (key, sm) in &meta.secrets {
                if !sm.configured || sm.secret_version == 0 {
                    continue;
                }
                let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                    s.plugins.iter().any(|p| {
                        p.id == *plugin_id
                            && p.secrets
                                .iter()
                                .any(|sec| sec.key == *key && sec.configured && sec.secret_version >= sm.secret_version)
                    })
                }) else {
                    continue;
                };
                for (dst_h, dst_home, dst_s) in &online {
                    if dst_home == src_home {
                        continue;
                    }
                    // Wait until the plugin is installed on `dst` so `ImportConnectorSecrets` accepts it.
                    let Some(local_plugin) = dst_s.plugins.iter().find(|p| p.id == *plugin_id) else {
                        continue;
                    };
                    let Some(local_sec) = local_plugin.secrets.iter().find(|sec| sec.key == *key) else {
                        continue;
                    };
                    if local_sec.secret_version < sm.secret_version
                        && claim(dst_home, format!("plugin:{plugin_id}:{key}"), sm.secret_version)
                    {
                        enqueue(&mut batches, **src_h, src_home, **dst_h, dst_home)
                            .plugins
                            .push(PluginSecretRef { plugin: plugin_id.clone(), key: key.clone() });
                    }
                }
            }
        }

        for (_, (src_host, dst_host, batch)) in batches {
            let src_asker = src_host.asker();
            let dst_asker = dst_host.asker();
            spawn(async move {
                let _ = off_thread(move || {
                    let raw = src_asker.ask(
                        Call::ExportConnectorSecrets {
                            forges: batch.forges,
                            oauth_apps: batch.oauth_apps,
                            accounts: batch.accounts,
                            plugins: batch.plugins,
                        },
                        Duration::from_secs(15),
                    )?;
                    let bundle_val = raw.get("bundle").cloned().unwrap_or(raw);
                    let bundle: ConnectorSecretBundle =
                        serde_json::from_value(bundle_val).map_err(|e| format!("bad secret bundle: {e}"))?;
                    if !bundle.is_empty() {
                        let _ = dst_asker.ask(Call::ImportConnectorSecrets { bundle }, Duration::from_secs(15))?;
                    }
                    Ok::<(), String>(())
                })
                .await;
            });
        }
    }

    /// Relays missing custom/shared plugin bundles (`SyncedPluginSource::Bundle`) between connected
    /// paired hosts over encrypted `icebow/2`. File bytes are never written to `shared_config.json`.
    fn relay_missing_plugin_bundles(
        self,
        merged: &SharedConfig,
        snapshots: &[(Host, PathBuf, bool, Option<HostSettings>)],
    ) {
        if merged.plugins.is_empty() {
            return;
        }
        let online: Vec<(&Host, &PathBuf, &HostSettings)> = snapshots
            .iter()
            .filter_map(|(h, home, connected, settings)| {
                (*connected).then_some(settings.as_ref()).flatten().map(|s| (h, home, s))
            })
            .collect();
        if online.len() < 2 {
            return;
        }

        const RETRY_COOLDOWN: Duration = Duration::from_secs(30);
        let now = Instant::now();
        let claim = |target_home: &PathBuf, plugin_id: &str, hash: &str| -> bool {
            self.secret_sync_attempts.with(|map| {
                let entry_key = (target_home.clone(), format!("bundle:{plugin_id}:{hash}"), 0);
                if let Some(prev) = map.get(&entry_key)
                    && now.duration_since(*prev) < RETRY_COOLDOWN
                {
                    return false;
                }
                map.insert(entry_key, now);
                true
            })
        };

        for (plugin_id, meta) in &merged.plugins {
            if meta.deleted || meta.installed_hash.is_empty() {
                continue;
            }
            if !matches!(meta.source, Some(SyncedPluginSource::Bundle { .. })) {
                continue;
            }
            let Some((src_h, src_home, _)) = online.iter().find(|(_, _, s)| {
                s.plugins.iter().any(|p| {
                    p.id == *plugin_id
                        && !p.installed_hash.is_empty()
                        && p.installed_hash.eq_ignore_ascii_case(&meta.installed_hash)
                })
            }) else {
                continue;
            };
            for (dst_h, dst_home, dst_s) in &online {
                if dst_home == src_home || !dst_s.supports_plugins {
                    continue;
                }
                // Wait until `SyncConfig` metadata has landed on `dst` so `ImportPluginBundle` accepts it.
                let Some(dst_meta) = dst_s.shared_config.as_ref().and_then(|c| c.plugins.get(plugin_id)) else {
                    continue;
                };
                if dst_meta.deleted || !dst_meta.installed_hash.eq_ignore_ascii_case(&meta.installed_hash) {
                    continue;
                }
                if matches!(
                    dst_s.plugin_sync_states.get(plugin_id),
                    Some(
                        icebow_proto::PluginSyncState::UnsupportedPlatform
                            | icebow_proto::PluginSyncState::HashMismatch
                            | icebow_proto::PluginSyncState::IdConflict
                    )
                ) {
                    continue;
                }
                let already_have = dst_s
                    .plugins
                    .iter()
                    .any(|p| p.id == *plugin_id && p.installed_hash.eq_ignore_ascii_case(&meta.installed_hash));
                if already_have || !claim(dst_home, plugin_id, &meta.installed_hash) {
                    continue;
                }
                let src_asker = src_h.asker();
                let dst_asker = dst_h.asker();
                let pid = plugin_id.clone();
                let expected_hash = meta.installed_hash.clone();
                spawn(async move {
                    let _ = off_thread(move || {
                        let raw = src_asker
                            .ask(Call::ExportPluginBundle { plugin: pid, expected_hash }, Duration::from_secs(20))?;
                        let bundle_val = raw.get("bundle").cloned().unwrap_or(raw);
                        let bundle: PluginBundle =
                            serde_json::from_value(bundle_val).map_err(|e| format!("bad plugin bundle: {e}"))?;
                        if !bundle.files.is_empty() {
                            let _ = dst_asker.ask(Call::ImportPluginBundle { bundle }, Duration::from_secs(30))?;
                        }
                        Ok::<(), String>(())
                    })
                    .await;
                });
            }
        }
    }

    pub(super) fn watch_local_host_link(self, on_no_host: impl Fn() + Copy + 'static) {
        effect(move || {
            let Some(own) = self.own() else { return };
            match own.link() {
                Link::NoHost if self.starting.get_untracked() == Starting::Idle => on_no_host(),
                Link::Connected if self.starting.get_untracked() != Starting::Idle => self.starting.set(Starting::Idle),
                _ => {}
            }
        });
    }

    fn watch_hosts(self) {
        self.watch_local_host_link(move || self.start_host());
        effect(move || {
            let Some(own) = self.own() else { return };
            let Some(settings) = own.settings() else { return };
            untracked(|| {
                if self.prefs.set_proxy(settings.proxy) {
                    for host in self.hosts.get_untracked() {
                        if host.elsewhere() {
                            host.reconnect();
                        }
                    }
                }
            });
        });
        effect(move || {
            let own = self.own.get();
            let hosts = self.hosts();
            let shown = self.shown.get();
            let connected: Vec<bool> = hosts.iter().map(Host::connected).collect();
            let current_idx = hosts.iter().position(|h| *h.place().home() == shown).unwrap_or(0);
            let current_open = hosts.get(current_idx).is_some_and(|h| h.shown_session().is_some());
            if connected.get(current_idx).copied().unwrap_or(false) {
                self.pinned_offline.replace(None);
                return;
            }
            let pinned_idx =
                self.pinned_offline.get().and_then(|pinned| hosts.iter().position(|h| *h.place().home() == pinned));
            if let Some(next_idx) = pick_failover_host_index(own, current_idx, current_open, pinned_idx, &connected)
                && let Some(online) = hosts.get(next_idx).copied()
            {
                untracked(|| self.show(&online));
            }
        });
        effect(move || {
            // Only a computer this one is paired with makes it one that looks in: the place held
            // for pairing says it has a host while it first tries to reach one.
            let paired = |host: &Host| host.elsewhere() && host.has_host() && icebow_link::paired(host.place().home());
            if self.prefs.local_host() == LocalHost::Ask && self.hosts.with(|all| all.iter().any(paired)) {
                untracked(|| self.prefs.set_local_host(false));
            }
        });
    }

    fn spawn_background_loops(self, home: PathBuf) {
        let pasted = home.join(PASTED);
        drop(spawn(async move {
            let _ = off_thread(move || {
                clear_pasted(&pasted);
                let _ = crate::prefs::detected_remote_editors();
            })
            .await;
        }));
        spawn(async move {
            loop {
                timer(LOOKS).await;
                self.retry_host_if_due();
                self.look_async().await;
                self.meet();
            }
        });
        spawn(async move {
            loop {
                let link = next_url_scheme_open().await;
                if is_quota_link(&link) {
                    self.request_quota();
                } else if let Some(sign_in) = sign_in::parse(&link) {
                    if !self.sign_ins.arrive(sign_in) {
                        self.current().say(
                            "That sign-in link is no longer waited for. Start again from Settings \u{2192} Connectors.",
                        );
                    }
                } else {
                    self.first().opened(link);
                }
            }
        });
    }

    fn persist_shared_config(&self, config: SharedConfig) {
        let home = self.home.with(|home| home.clone());
        self.owner.run(|| drop(spawn(async move { off_thread(move || save_shared_config(&home, &config)).await })));
    }

    pub(crate) fn shared_config(&self) -> SharedConfig {
        self.shared_config.get()
    }

    pub(crate) fn update_shared_config(&self, edit: impl FnOnce(&mut SharedConfig)) {
        let mut next = self.shared_config.get_untracked();
        edit(&mut next);
        self.shared_config.set(next.clone());
        self.persist_shared_config(next);
    }

    pub(crate) fn stage(&self) -> Stage {
        self.stage
    }

    /// The browser sign-ins waiting for their `icebow1://oauth/callback` link.
    pub(crate) fn sign_ins(&self) -> sign_in::SignIns {
        self.sign_ins
    }

    /// Shows `host` and toggles a host-scoped plugin canvas in the Right Stage.
    pub(crate) fn open_dock_item(&self, host: &Host, plugin: &str, canvas: &str) {
        self.show(host);
        self.stage.toggle(crate::stage::SurfaceId::canvas_scoped(&icebow_proto::CanvasScope::Host, plugin, canvas));
    }

    pub(crate) fn drafts(&self) -> Drafts {
        self.drafts
    }

    pub(crate) fn prefs(&self) -> Prefs {
        self.prefs
    }

    pub(super) fn first(&self) -> Host {
        self.hosts.with_untracked(|all| all[0])
    }

    pub(crate) fn own(&self) -> Option<Host> {
        self.own_host.get()
    }

    /// Whether local host mode is enabled (including during the brief async handoff while
    /// client-owned `icebow-tsnet` is stopping before the local `Host` is mounted).
    pub(crate) fn local_host_on(&self) -> bool {
        self.own.get()
    }

    /// True while local host mode has been turned on and the local `Host` is waiting on the
    /// off-thread `icebow-tsnet` release before mounting.
    pub(crate) fn starting_local_host(&self) -> bool {
        self.own.get() && self.own_host.get().is_none()
    }

    pub(crate) fn devices(&self) -> Vec<icebow_proto::Device> {
        let Some(own) = self.own() else { return Vec::new() };
        let computers: Vec<_> = self.hosts.with(|all| all.iter().filter_map(Host::screen).collect());
        own.devices().into_iter().filter(|device| !computers.contains(&device.id)).collect()
    }

    pub(crate) fn hosts(&self) -> Vec<Host> {
        self.hosts.get()
    }

    /// Every name words call the computers here by.
    pub(super) fn computers(&self) -> Vec<SharedString> {
        self.hosts.get().iter().flat_map(|host| [host.computer_name(), host.called()]).collect()
    }

    /// The computer words call `name`.
    pub(super) fn host_called(&self, name: &str) -> Option<Host> {
        self.hosts.get().into_iter().find(|host| host.answers_to(name))
    }

    pub(crate) fn several(&self) -> bool {
        self.hosts.with(|all| all.len() > 1)
    }

    pub(crate) fn current(&self) -> Host {
        let shown = self.shown.get();
        self.hosts.with(|all| all.iter().copied().find(|host| *host.place().home() == shown).unwrap_or(all[0]))
    }

    /// Whether `session` on `host` is the session currently open in the main pane.
    pub(crate) fn is_open(&self, host: &Host, session: &SessionId) -> bool {
        self.current() == *host && host.is_open(session)
    }

    pub(crate) fn show(&self, host: &Host) {
        let before = untracked(|| self.current());
        if before != *host {
            batch(|| {
                before.stop_looking();
                for other in self.hosts.get_untracked() {
                    if other != *host {
                        other.close_session();
                    }
                }
                self.shown.set(host.place().home().clone());
            });
        } else {
            self.shown.set(host.place().home().clone());
        }
    }

    /// Synchronizes `drafts` to the currently active host/session immediately so synchronous
    /// follow-up mutations (such as `choose_agent` or `prefer`) target the newly selected host
    /// rather than waiting for the reactive `effect` flush.
    pub(crate) fn sync_draft_target(&self) {
        let to = untracked(|| self.current().line_of());
        if let Some((prev_home, prev_session)) = untracked(|| self.drafts.speak_to(to)) {
            self.flush_draft_for(&prev_home, &prev_session);
        }
    }

    /// Switches the active computer to `host` for composing a new session, preserving matching
    /// projects on `host`, else keeping `host`'s last active or most recent project selection
    /// rather than jumping to `No project` (unless `before` was explicitly in `No project`).
    pub(crate) fn work_on(&self, host: &Host) {
        if untracked(|| !host.connected()) {
            self.pinned_offline.replace(Some(host.place().home().clone()));
        } else {
            self.pinned_offline.replace(None);
        }
        let before = untracked(|| self.current());
        if before != *host {
            let next = untracked(|| {
                let chosen = before.chosen_projects();
                let cloud = before.chosen_cloud_repo();
                let explicit_none = chosen.is_empty() && cloud.is_none() && before.chose_none_explicit();
                let target: Vec<Project> = host.projects_by_recent().into_iter().map(|(project, _)| project).collect();
                let existing = host.chosen_ids();
                resolve_switched_target(
                    explicit_none,
                    &chosen,
                    cloud.as_ref(),
                    &existing,
                    &target,
                    host.supports_managed_repos(),
                    |forge_host| host.has_forge_host(forge_host),
                )
            });
            batch(|| {
                host.close_session();
                match next {
                    SwitchedTarget::NoFolder => host.work_in_no_folder(),
                    SwitchedTarget::Projects(projects) => host.work_in_projects(projects),
                    SwitchedTarget::CloudRepo(remote) => host.pick_cloud_repo(remote),
                }
                self.show(host);
                self.reconcile_sidecars();
            });
            self.sync_draft_target();
        }
    }

    /// Readies the Line for a folderless ("No project") session on `host`, closing whatever was open
    /// there even when `host` is already the current computer.
    pub(crate) fn chat_on(&self, host: &Host) {
        if untracked(|| !host.connected()) {
            self.pinned_offline.replace(Some(host.place().home().clone()));
        } else {
            self.pinned_offline.replace(None);
        }
        batch(|| {
            host.close_session();
            host.work_in_no_folder();
            self.show(host);
            self.reconcile_sidecars();
        });
        self.sync_draft_target();
    }

    /// Readies the Line for a new session in `project` on `host`, closing whatever was open there.
    pub(crate) fn start_in(&self, host: &Host, project: &ProjectId) {
        self.pinned_machine.set(None);
        batch(|| {
            host.close_session();
            host.work_in(project);
            self.show(host);
            self.reconcile_sidecars();
        });
        self.sync_draft_target();
    }

    /// Readies the Line for a new session on a connected-forge cloud repository on `host`.
    pub(crate) fn start_in_cloud_repo(&self, host: &Host, remote: icebow_proto::ForgeRemote) {
        self.pinned_machine.set(None);
        batch(|| {
            host.close_session();
            host.pick_cloud_repo(remote);
            self.show(host);
        });
    }

    /// Host home directory of the first host-local attachment in the composer, if any.
    pub(crate) fn remote_attachment_host(&self) -> Option<PathBuf> {
        self.drafts.attached().into_iter().find_map(|item| match item {
            crate::drafts::DraftAttachment::Remote(remote) => Some(remote.host),
            crate::drafts::DraftAttachment::Local(_) => None,
        })
    }

    /// The host home currently pinning routing, or `None` when `No project` auto-routing is active.
    pub(crate) fn effective_pinned_home(&self) -> Option<PathBuf> {
        let current = self.current();
        if current.open_session().is_some() || !current.chose_none() {
            return Some(current.place().home().clone());
        }
        if let Some(home) = self.remote_attachment_host() {
            return Some(home);
        }
        self.pinned_machine.get()
    }

    /// Whether the composer is currently in `No project` fleet auto-routing mode.
    pub(crate) fn is_auto_routing(&self) -> bool {
        let current = self.current();
        if current.open_session().is_some() || !current.chose_none() || self.effective_pinned_home().is_some() {
            return false;
        }
        self.hosts().into_iter().filter(|h| h.has_host() || *h == current).count() > 1
    }

    /// Synced concrete default agent id (`None` when automatic or unset).
    pub(crate) fn synced_default_agent(&self) -> Option<String> {
        let text = self.shared_config.get().agents.default_agent.text;
        let trimmed = text.trim();
        (!trimmed.is_empty() && !trimmed.eq_ignore_ascii_case(AGENT_AUTO) && trimmed != AGENT_CUSTOM)
            .then(|| trimmed.to_owned())
    }

    fn routing_candidates(&self) -> (Vec<Host>, Vec<routing::CandidateHost>) {
        let current = self.current();
        let own_home = self.own().map(|h| h.place().home().clone());
        let shared_order = self.shared_config.get().agents.failover_order;
        let hosts: Vec<Host> = self.hosts().into_iter().filter(|h| h.has_host() || *h == current).collect();
        let candidates = hosts
            .iter()
            .map(|h| {
                let settings = h.settings();
                let failover_order = if shared_order.updated_ms > 0 {
                    shared_order.items.clone()
                } else {
                    settings.as_ref().map(|s| s.failover_order.clone()).unwrap_or_default()
                };
                routing::CandidateHost {
                    home: h.place().home().clone(),
                    name: h.computer_name(),
                    is_own: own_home.as_ref() == Some(h.place().home()),
                    connected: h.connected(),
                    agents: settings.map(|s| s.agents).unwrap_or_default(),
                    sessions: h.sessions(),
                    failover_order,
                }
            })
            .collect();
        (hosts, candidates)
    }

    /// Resolves the best host for `requested_agent` under the current pin/auto-routing state.
    pub(crate) fn routed_host_for(&self, requested_agent: Option<&str>) -> Option<Host> {
        let current = self.current();
        let pinned = self.effective_pinned_home();
        let (hosts, candidates) = self.routing_candidates();
        routing::pick_host_for_agent(&candidates, requested_agent, pinned.as_deref(), Some(current.place().home()))
            .and_then(|idx| hosts.get(idx).copied())
    }

    /// Merged enabled providers across all connected computers (used for `No project` auto-routing).
    pub(crate) fn fleet_agents(&self) -> Vec<FleetAgent> {
        let current = self.current();
        let (_, candidates) = self.routing_candidates();
        routing::merge_fleet_agents(&candidates, Some(current.place().home()))
    }

    /// Deduplicated provider offers and quotas across all connected computers (falling back to
    /// cached peers when every computer is offline). Reads only host connection/settings signals
    /// so streaming session updates never recompute quota views.
    pub(crate) fn fleet_quota_agents(&self) -> Vec<FleetQuotaAgent> {
        let current = self.current();
        let own_home = self.own().map(|h| h.place().home().clone());
        let hosts: Vec<quota::QuotaHost> = self
            .hosts()
            .into_iter()
            .filter(|h| h.has_host() || *h == current)
            .map(|h| quota::QuotaHost {
                name: h.computer_name(),
                is_current: h == current,
                is_own: own_home.as_ref() == Some(h.place().home()),
                connected: h.connected(),
                agents: h.settings().map(|s| s.agents).unwrap_or_default(),
            })
            .collect();
        quota::merge_fleet_quota_agents(&hosts)
    }

    /// One `AgentOffer` per provider for presence surfaces (tray, iOS widgets), which key them by
    /// provider: the current computer's account where there are several.
    pub(crate) fn fleet_quota_offers(&self) -> Vec<icebow_proto::AgentOffer> {
        let mut offers: Vec<icebow_proto::AgentOffer> = Vec::new();
        for entry in self.fleet_quota_agents() {
            match offers.iter_mut().find(|offer| offer.id == entry.offer.id) {
                Some(offer) if entry.on_current_host => *offer = entry.offer,
                Some(_) => {}
                None => offers.push(entry.offer),
            }
        }
        offers
    }

    /// True while any connected computer (or `current` when all are offline) is refreshing agents.
    pub(crate) fn checking_fleet_agents(&self) -> bool {
        let current = self.current();
        let hosts: Vec<Host> = self.hosts().into_iter().filter(|h| h.has_host() || *h == current).collect();
        let any_connected = hosts.iter().any(Host::connected);
        hosts.into_iter().filter(|h| !any_connected || h.connected()).any(|h| h.checking_agents())
    }

    /// Refreshes agents and quotas on every connected computer (or `current` when all are offline).
    pub(crate) fn check_fleet_agents(&self) {
        let current = self.current();
        let hosts: Vec<Host> = self.hosts().into_iter().filter(|h| h.has_host() || *h == current).collect();
        let any_connected = hosts.iter().any(Host::connected);
        for host in hosts.into_iter().filter(|h| !any_connected || h.connected()) {
            host.check_agents();
        }
    }

    /// Merged enabled providers across connected computers that have a matching checkout of the
    /// currently chosen project(s) for a new session.
    pub(crate) fn merged_project_fleet_agents(&self) -> Vec<FleetAgent> {
        let current = self.current();
        let chosen = current.chosen_projects();
        if chosen.is_empty() {
            return self.fleet_agents();
        }
        let (hosts, candidates) = self.routing_candidates();
        let eligible: Vec<routing::CandidateHost> = hosts
            .into_iter()
            .zip(candidates)
            .filter(|(host, _)| {
                if *host == current {
                    return true;
                }
                if !host.connected() {
                    return false;
                }
                let target: Vec<Project> = host.projects().into_iter().map(|(p, _)| p).collect();
                !projects::matching_projects(&chosen, &target).is_empty()
            })
            .map(|(_, candidate)| candidate)
            .collect();
        routing::merge_project_agents(&eligible, current.place().home())
    }

    /// Enters `No project` mode with automatic fleet routing (unless a remote attachment pins a host).
    pub(crate) fn chat_auto(&self) {
        self.pinned_machine.set(None);
        let target = untracked(|| {
            if let Some(remote_home) = self.remote_attachment_host()
                && let Some(host) = self.hosts().into_iter().find(|h| h.place().home() == &remote_home)
            {
                return host;
            }
            let current = self.current();
            let requested = current.next_agent().or_else(|| self.synced_default_agent());
            let (hosts, candidates) = self.routing_candidates();
            routing::pick_host_for_agent(&candidates, requested.as_deref(), None, Some(current.place().home()))
                .and_then(|idx| hosts.get(idx).copied())
                .unwrap_or(current)
        });
        self.chat_on(&target);
    }

    /// Explicitly switches the composer to `host` and pins it while in `No project` mode.
    pub(crate) fn pin_machine(&self, host: &Host) {
        batch(|| {
            self.work_on(host);
            if untracked(|| self.current().chose_none() && self.current().open_session().is_none()) {
                self.pinned_machine.set(Some(host.place().home().clone()));
            } else {
                self.pinned_machine.set(None);
            }
        });
    }

    /// Every computer's projects, in the order they were added, so that using one moves none.
    pub(crate) fn projects(&self) -> Vec<(Host, Project)> {
        let added = |host: Host| host.projects_added().into_iter().map(move |project| (host, project));
        in_order_added(self.hosts.get().into_iter().flat_map(added).collect())
    }

    /// Every computer's projects, the one worked in last first, with when that was.
    pub(crate) fn recent_projects(&self) -> Vec<(Host, Project, u64)> {
        let used = |host: Host| host.projects_by_recent().into_iter().map(move |(project, used)| (host, project, used));
        most_recent_first(self.hosts.get().into_iter().flat_map(used).collect())
    }

    /// Every computer's recent projects, merged across distinct computers when they share a
    /// canonical git remote. Local folders without a recognized remote and secondary checkouts on
    /// the same computer stay separate.
    pub(crate) fn merged_recent_projects(&self) -> Vec<MergedProject> {
        let ranked = self.recent_projects();
        let current = self.current();
        let own = self.own();
        let pinned_home = self.pinned_machine.get();
        projects::merge_recent_projects(ranked, |host, project_id| projects::CopyRankMeta {
            host_key: host.key(),
            is_picked: *host == current && host.works_in(project_id),
            connected: host.connected(),
            is_pinned: pinned_home.as_deref() == Some(host.place().home().as_path()),
            is_current: *host == current,
            is_own: own.is_some_and(|local| local == *host),
        })
    }

    pub(crate) fn sessions(&self) -> Vec<Listed> {
        let of = |host: Host| host.sessions().into_iter().map(move |session| Listed { host, session });
        let mut all: Vec<Listed> = self.hosts.get().into_iter().flat_map(of).collect();
        all.sort_by_key(|listed| std::cmp::Reverse(listed.session.updated_ms));
        all
    }

    /// Non-sidecar sessions across all hosts, skipping sidecar clones before sorting.
    pub(crate) fn inbox_sessions(&self) -> Vec<Listed> {
        let mut all: Vec<Listed> = Vec::new();
        for host in self.hosts.get() {
            host.with_sessions(|sessions| {
                for session in sessions {
                    if session.role.is_none() {
                        all.push(Listed { host, session: session.clone() });
                    }
                }
            });
        }
        all.sort_by_key(|listed| std::cmp::Reverse(listed.session.updated_ms));
        all
    }

    pub(crate) fn has_sessions(&self) -> bool {
        self.hosts.get().iter().any(Host::has_sessions)
    }

    pub(crate) fn open(&self, home: &std::path::Path, session: &SessionId) {
        if let Some(host) = self.hosts.get_untracked().into_iter().find(|host| host.place().home() == home) {
            self.open_on(&host, session);
        }
    }

    pub(crate) fn host_by_id(&self, id: &HostId) -> Option<Host> {
        self.hosts().into_iter().find(|host| host.stable_host_id().as_ref() == Some(id))
    }

    pub(crate) fn is_muted(&self, host: &Host, session: &SessionId) -> bool {
        self.prefs.is_muted(&session_pref_key(host, session))
    }

    pub(crate) fn toggle_mute(&self, host: &Host, session: &SessionId) {
        self.prefs.toggle_mute(&session_pref_key(host, session));
    }

    /// Opens `session` on `host`, ending Glance if it is showing, and keeping `session` open if it
    /// is already shown.
    pub(crate) fn open_on(&self, host: &Host, session: &SessionId) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            if untracked(|| self.is_open(host, session)) {
                return;
            }
            for other in self.hosts.get_untracked() {
                if other != *host {
                    other.close_session();
                }
            }
            if untracked(|| self.stage.beside()).is_some_and(|(h, id)| h == *host && id == *session) {
                self.stage.close_beside();
            }
            self.show(host);
            host.open(session);
            self.reconcile_sidecars();
        });
    }

    /// Opens `session` on `host` and attaches `quote` to its composer draft.
    pub(crate) fn ask_about(&self, host: &Host, session: &SessionId, quote: Quote) {
        self.open_on(host, session);
        if let Some((prev_home, prev_session)) =
            untracked(|| self.drafts.speak_to((host.place().home().clone(), Some(session.clone()))))
        {
            self.flush_draft_for(&prev_home, &prev_session);
        }
        self.drafts.quote(quote);
    }

    pub(crate) fn go_home(&self) {
        batch(|| {
            if self.glancing.get_untracked() {
                self.glancing.set(false);
            }
            for host in self.hosts.get_untracked() {
                host.close_session();
            }
            self.reconcile_sidecars();
        });
    }

    pub(crate) fn request_settings(&self, section: Option<&'static str>) {
        self.pending_request.set(Some(DeskRequest::Settings(section)));
    }

    fn request_quota(&self) {
        self.pending_request.set(Some(DeskRequest::Quota));
    }

    pub(crate) fn request_rex(&self, host: Option<Host>) {
        self.pending_request.set(Some(DeskRequest::Rex(host.map(Box::new))));
    }

    pub(crate) fn take_request(&self) -> Option<DeskRequest> {
        let requested = self.pending_request.get();
        if requested.is_some() {
            self.pending_request.set(None);
        }
        requested
    }

    pub(crate) fn trouble(&self) -> Option<SharedString> {
        self.shared.trouble()
    }

    pub(crate) fn settled_open(&self) -> Signal<bool> {
        self.settled_open
    }

    pub(crate) fn thread_folds(&self) -> Signal<HashMap<order::SessionKey, bool>> {
        self.thread_folds
    }

    pub(crate) fn keybindings(&self) -> Keybindings {
        self.keybindings
    }

    pub(crate) fn plugins(&self) -> DesktopPlugins {
        self.plugins
    }

    /// Jumps to the next session across all hosts that needs the user's attention (cycling after
    /// the currently open session if it is already waiting), including parent sessions whose bound
    /// sidecar is waiting on the user.
    pub(crate) fn open_next_waiting(&self) -> bool {
        let current = untracked(|| {
            let host = self.current();
            host.open_session().map(|s| (host.place().home().clone(), s.id))
        });
        let sidecars = untracked(|| self.sidecar_activity_map());
        let waiting: Vec<Listed> = untracked(|| self.sessions())
            .into_iter()
            .filter(|listed| {
                if listed.session.role.is_some() || listed.session.archived {
                    return false;
                }
                let self_waiting =
                    !listed.session.settled && (order::needs_you(&listed.session) || listed.session.request.is_some());
                let sidecar_waiting = sidecars.get(&listed.key()).is_some_and(order::SidecarActivity::has_waiting);
                self_waiting || sidecar_waiting
            })
            .collect();
        if waiting.is_empty() {
            return false;
        }
        let target = match current.as_ref().and_then(|cur| waiting.iter().position(|l| l.key() == *cur)) {
            Some(pos) => &waiting[(pos + 1) % waiting.len()],
            None => &waiting[0],
        };
        self.open_on(&target.host, &target.session.id);
        if !order::needs_you(&target.session)
            && target.session.request.is_none()
            && let Some(waiting_sidecar) = untracked(|| self.sidecars_for(target.host, &target.session.id))
                .into_iter()
                .find(|entry| order::needs_you(&entry.session))
        {
            self.stage.open_beside(target.host, &waiting_sidecar.host, &waiting_sidecar.session.id);
        }
        true
    }

    /// Steps to the next (`dir = 1`, moving down) or previous (`dir = -1`, moving up) session in
    /// the exact top-to-bottom order shown in the sidebar (matching active search results when
    /// searching, or `Needs you -> Pinned -> Working (by begun) -> Done`, plus `Settled` when
    /// expanded or when no active sessions exist, with expanded thread children inline).
    pub(crate) fn step_session(&self, dir: isize) -> bool {
        let current = untracked(|| {
            let host = self.current();
            host.open_session().map(|s| (host.place().home().clone(), s.id))
        });
        if let Some(found) = untracked(|| self.found()) {
            let refs: Vec<&Listed> = found.iter().collect();
            let Some(target) = order::pick_from_ordered(&refs, current.as_ref(), dir, Listed::key) else {
                return false;
            };
            self.open_on(&target.host, &target.session.id);
            return true;
        }
        let list = untracked(|| self.sessions());
        let hosts = untracked(|| self.hosts());
        let sidecars = untracked(|| self.sidecar_activity_map());
        let include_settled = self.settled_open.get_untracked();
        let folds = self.thread_folds.get_untracked();
        let beside = untracked(|| self.stage.beside().map(|(h, id)| (h.place().home().clone(), id)));
        let Some(target) = order::pick_step_session(
            &list,
            current.as_ref(),
            dir,
            include_settled,
            Listed::key,
            |l| &l.session,
            |child_key, asker| order::resolve_asker_parent(child_key, asker, &hosts),
            |child_key, role| order::resolve_sidecar_parent(child_key, role, &hosts),
            |root_key, children| {
                if children.is_empty() {
                    return false;
                }
                folds.get(root_key).copied().unwrap_or_else(|| {
                    children.iter().any(|c| {
                        let ck = c.key();
                        order::needs_you(&c.session)
                            || order::at_work(&c.session)
                            || sidecars.get(&ck).is_some_and(order::SidecarActivity::is_active)
                            || current.as_ref() == Some(&ck)
                            || beside.as_ref() == Some(&ck)
                    })
                })
            },
        ) else {
            return false;
        };
        self.open_on(&target.host, &target.session.id);
        true
    }

    pub(crate) fn side(&self) -> bool {
        self.side.get()
    }

    /// Shows (`Some(true)`), parks (`Some(false)`), or toggles (`None`) the left session sidebar.
    ///
    /// `Some(false)` auto-parks the sidebar when the Right Stage needs the width; `Some(true)`
    /// restores it only if it had been auto-parked; `None` is an explicit user toggle that clears
    /// any auto-parked state and closes a docked Right Stage when narrow.
    pub(crate) fn set_side(&self, shown: Option<bool>) {
        match shown {
            Some(false) => batch(|| {
                if self.side.get_untracked() {
                    self.side.set(false);
                    self.stage.set_parked_side(true);
                }
            }),
            Some(true) => batch(|| {
                if self.stage.parked_side() {
                    self.stage.set_parked_side(false);
                    self.side.set(true);
                }
            }),
            None => {
                let opening = !self.side.get_untracked();
                batch(|| {
                    self.stage.set_parked_side(false);
                    if opening
                        && should_park_side(
                            crate::ui::across_width(),
                            crate::ui::panes(),
                            untracked(|| self.stage.is_docked()),
                        )
                    {
                        self.stage.close();
                    }
                    self.side.set(opening);
                });
            }
        }
    }

    /// Whether the pane shows the sessions at work as tiles (Glance).
    pub(crate) fn glancing(&self) -> bool {
        self.glancing.get()
    }

    /// Shows or hides Glance (sessions at work as tiles over the pane).
    pub(crate) fn set_glancing(&self, on: bool) {
        if self.glancing.get_untracked() != on {
            self.glancing.set(on);
        }
    }

    pub(crate) fn searching(&self) -> Option<String> {
        self.searched.get()
    }

    /// Opens or updates session search (`Some(query)`), or closes it (`None`). When opening
    /// search while the sidebar is hidden or search was inactive, reveals the sidebar (closing a
    /// docked Right Stage if the window is narrow).
    pub(crate) fn set_search(&self, query: Option<String>) {
        match query {
            Some(typed) => batch(|| {
                if !self.side.get_untracked() || self.searched.with_untracked(Option::is_none) {
                    self.stage.set_parked_side(false);
                    if should_park_side(
                        crate::ui::across_width(),
                        crate::ui::panes(),
                        untracked(|| self.stage.is_docked()),
                    ) {
                        self.stage.close();
                    }
                    self.side.set(true);
                }
                self.searched.set(Some(typed));
            }),
            None => self.searched.set(None),
        }
    }

    pub(crate) fn found(&self) -> Option<Vec<Listed>> {
        let words = self.searched.with(|typed| typed.as_deref().map(search_words))?;
        if words.is_empty() {
            return None;
        }
        let mut found: Vec<(u8, Listed)> = self
            .sessions()
            .into_iter()
            .filter_map(|listed| Some((found_in(&listed.session.title, &about(&listed.session), &words)?, listed)))
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        Some(found.into_iter().map(|(_, listed)| listed).collect())
    }
}

fn load_sidecar_panes(prefs: Prefs) -> HashMap<order::SessionKey, sidecars::SessionSidecarPane> {
    prefs
        .sidecar_panes()
        .into_iter()
        .map(|((home, id), saved)| ((home, SessionId(id)), sidecars::SessionSidecarPane::from_saved(saved)))
        .collect()
}

fn is_quota_link(link: &str) -> bool {
    let link = link.trim().trim_end_matches('/');
    let Some(head) = link.get(..QUOTA_LINK.len()) else { return false };
    head.eq_ignore_ascii_case(QUOTA_LINK)
        && link.as_bytes().get(QUOTA_LINK.len()).is_none_or(|b| matches!(b, b'?' | b'/' | b'#'))
}

#[cfg(test)]
mod tests;
