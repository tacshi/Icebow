mod cloud;
mod composer;
mod host_update;
mod hosts;
#[cfg(windows)]
pub(crate) use hosts::start_host_at_sign_in;
use icebow_ground::off_thread;
#[cfg(target_os = "ios")]
mod ios;
mod list;
pub(crate) mod plugins;
pub(crate) mod projects;
pub(crate) mod quota;
pub(crate) mod routing;
pub(crate) mod shared;
pub(crate) mod sidecars;
pub(crate) mod sign_in;
mod tsnet;

pub(crate) use list::{moving, order, settling};

use crate::i18n::tr;
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

use icebow_client::Link;
use icebow_proto::{HostId, Project, ProjectId, Quote, SessionId, SessionSummary, SharedConfig};
use nsh_core::prelude::*;
use web_time::Instant;

pub(crate) use self::cloud::{CloudRepo, cloud_repo_subtitle};
pub(crate) use self::composer::{
    AttachKind, AttachTo, ForAnother, Offered, ProviderOffer, SidecarDraft, artifact_asked,
};
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) use self::hosts::home_of;
#[cfg(target_os = "android")]
pub(crate) use self::hosts::home_of_in;
#[cfg(test)]
use self::projects::matching_projects;
#[cfg(test)]
use self::projects::resolve_switched_projects;
pub(crate) use self::projects::{
    MergedProject, SwitchedTarget, matching_target_note, merged_subtitle, needed, other_computers_label, project_key,
};
pub(crate) use self::quota::FleetQuotaAgent;
use self::{
    composer::{PASTED, clear_pasted},
    hosts::{LOOKS, MeetTracker, Starting, keeps, pick_failover_host_index, record_kept_home},
    plugins::DesktopPlugins,
    shared::load_shared_config,
};
pub(crate) use crate::host::{TeamDraft, TeamDraftMember};
use crate::{
    drafts::Drafts,
    host::{Host, Place, Shared},
    keybindings::Keybindings,
    prefs::{LocalHost, Prefs},
    stage::{Stage, should_park_side_in_posture},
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

type SidecarRowActivityMap = HashMap<order::SessionKey, (String, sidecars::SidecarActivityKind, usize)>;
type RowActivityEntry<'a> = (&'a str, &'a str, icebow_proto::SessionState, bool, bool);

fn make_sidecar_activity_memo(hosts: Signal<Vec<Host>>) -> Memo<HashMap<order::SessionKey, order::SidecarActivity>> {
    computed(move || {
        let all_hosts = hosts.get();
        crate::host::with_all_sessions_sidecars(&all_hosts, |slices| {
            let mut host_index: Option<order::HostIndex> = None;
            let mut map: HashMap<order::SessionKey, order::SidecarActivity> = HashMap::new();
            for (host_idx, (host, sessions)) in slices.iter().enumerate() {
                for session in *sessions {
                    if session.archived {
                        continue;
                    }
                    let Some(role) = session.role.as_ref() else {
                        continue;
                    };
                    let waiting = order::needs_you(session);
                    let working = !waiting && order::at_work(session);
                    if !waiting && !working {
                        continue;
                    }
                    let parent_home = match role.parent_host.as_ref() {
                        Some(_) => {
                            let idx = host_index.get_or_insert_with(|| order::HostIndex::new(&all_hosts));
                            let Some(parent_idx) = idx.resolve_sidecar_host(host_idx, role) else {
                                continue;
                            };
                            idx.home_buf(parent_idx)
                        }
                        None => host.with_home(std::path::Path::to_path_buf),
                    };
                    let entry = map.entry((parent_home, role.parent.clone())).or_default();
                    let handle = role.handle.trim().to_owned();
                    if waiting {
                        entry.waiting.push(handle);
                    } else {
                        entry.working.push(handle);
                        entry.working_begun = entry.working_begun.max(begun(session));
                    }
                }
            }
            for entry in map.values_mut() {
                entry.waiting.sort();
                entry.working.sort();
            }
            map
        })
    })
}

fn make_sidecar_row_activity_memo(
    hosts: Signal<Vec<Host>>,
    tracker: Stored<sidecars::SidecarActivityTracker>,
    unread_version: Signal<u64>,
) -> Memo<SidecarRowActivityMap> {
    computed(move || {
        let _ = unread_version.get();
        let all_hosts = hosts.get();
        crate::host::with_all_sessions_sidecars(&all_hosts, |slices| {
            let mut host_index: Option<order::HostIndex> = None;
            let mut grouped: HashMap<order::SessionKey, Vec<RowActivityEntry<'_>>> = HashMap::new();
            for (host_idx, (host, sessions)) in slices.iter().enumerate() {
                let mut host_home: Option<PathBuf> = None;
                for session in *sessions {
                    if session.archived || session.settled {
                        continue;
                    }
                    let Some(role) = session.role.as_ref() else {
                        continue;
                    };
                    let state = session.state;
                    let has_req = session.request.is_some();
                    let is_unread = if state == icebow_proto::SessionState::Waiting
                        || has_req
                        || state == icebow_proto::SessionState::Running
                    {
                        false
                    } else {
                        let home = host_home.get_or_insert_with(|| host.with_home(std::path::Path::to_path_buf));
                        tracker.with(|t| t.is_unread_parts(home.as_path(), &session.id))
                    };
                    if state != icebow_proto::SessionState::Waiting
                        && !has_req
                        && state != icebow_proto::SessionState::Running
                        && !is_unread
                    {
                        continue;
                    }
                    let parent_home = match role.parent_host.as_ref() {
                        Some(_) => {
                            let idx = host_index.get_or_insert_with(|| order::HostIndex::new(&all_hosts));
                            let Some(parent_idx) = idx.resolve_sidecar_host(host_idx, role) else {
                                continue;
                            };
                            idx.home_buf(parent_idx)
                        }
                        None => host_home.get_or_insert_with(|| host.with_home(std::path::Path::to_path_buf)).clone(),
                    };
                    grouped.entry((parent_home, role.parent.clone())).or_default().push((
                        role.handle.as_str(),
                        session.id.0.as_str(),
                        state,
                        has_req,
                        is_unread,
                    ));
                }
            }
            if grouped.is_empty() {
                return HashMap::new();
            }
            let mut out = HashMap::with_capacity(grouped.len());
            for (parent_key, mut items) in grouped {
                items.sort_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
                if let Some(summary) = sidecars::summarize_row_activity(
                    items.iter().map(|&(handle, _, state, has_req, unread)| (handle, state, has_req, unread)),
                ) {
                    out.insert(parent_key, summary);
                }
            }
            out
        })
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Desk {
    hosts: Signal<Vec<Host>>,
    sidecar_activity: Memo<HashMap<order::SessionKey, order::SidecarActivity>>,
    sidecar_row_activities: Memo<SidecarRowActivityMap>,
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
    searching: list::Searching,
    home: Stored<PathBuf>,
    home_override: Stored<Option<PathBuf>>,
    daemon: Stored<crate::LocalDaemon>,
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
    team_next_uid: Stored<u64>,
    team_setup_for: Signal<Option<(PathBuf, SessionId)>>,
    moving: moving::Moving,
    sidecar_panes: Signal<HashMap<order::SessionKey, sidecars::SessionSidecarPane>>,
    sidecar_tracker: Stored<sidecars::SidecarActivityTracker>,
    sidecar_unread_version: Signal<u64>,
    replies: Stored<HashMap<order::SessionKey, crate::drafts::Reply>>,
    seen_closed_sidecar: Stored<u64>,
    asked: Signal<Option<crate::ui::Asked>>,
    offered: Signal<usize>,
    pending_request: Signal<Option<DeskRequest>>,
    pending_rex_pair: Signal<Option<(Host, icebow_proto::RexPairInfo)>>,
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
        let plugins = DesktopPlugins::new(keybindings, &homes[0]);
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
        let sidecar_tracker = stored(sidecars::SidecarActivityTracker::default());
        let sidecar_unread_version = signal(0);
        let sidecar_activity = make_sidecar_activity_memo(hosts);
        let sidecar_row_activities = make_sidecar_row_activity_memo(hosts, sidecar_tracker, sidecar_unread_version);
        let desk = Self {
            hosts,
            sidecar_activity,
            sidecar_row_activities,
            shown,
            pinned_offline: stored(None),
            pinned_machine: signal(None),
            shared,
            drafts: shared.drafts(),
            settled_open: signal(false),
            thread_folds: signal(HashMap::new()),
            side: signal(true),
            glancing,
            searching: list::Searching::new(),
            home: stored(homes[0].clone()),
            home_override: stored(None),
            daemon: stored(crate::LocalDaemon::Disabled),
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
            team_next_uid: stored(1),
            team_setup_for: signal(None),
            moving: moving::Moving::new(),
            sidecar_panes: signal(initial_sidecar_panes),
            sidecar_tracker,
            sidecar_unread_version,
            replies: stored(HashMap::new()),
            seen_closed_sidecar: stored(0),
            asked: signal(None),
            offered: signal(0),
            pending_request: signal(None),
            pending_rex_pair: signal(None),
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
        desk.follow_moves();
        desk.dictates_by_choice();
        desk
    }

    #[cfg(test)]
    pub(crate) fn test_first_run(home: PathBuf) -> Self {
        let shown = signal(home.clone());
        let shared = Shared::new(shown);
        let prefs = Prefs::start(home.clone());
        let keybindings = Keybindings::start(home.clone());
        let plugins = DesktopPlugins::new(keybindings, &home);
        let hosts = vec![Host::start_test(Place::Elsewhere { home: home.clone(), code: None }, shared)];
        let glancing = signal(false);
        let stage = Stage::new(prefs, glancing);
        let initial_sidecar_panes = load_sidecar_panes(prefs);
        let client_tsnet = tsnet::ClientTsnet::start(home.clone(), false);
        let hosts = signal(hosts);
        let sidecar_tracker = stored(sidecars::SidecarActivityTracker::default());
        let sidecar_unread_version = signal(0);
        let sidecar_activity = make_sidecar_activity_memo(hosts);
        let sidecar_row_activities = make_sidecar_row_activity_memo(hosts, sidecar_tracker, sidecar_unread_version);
        Self {
            hosts,
            sidecar_activity,
            sidecar_row_activities,
            shown,
            pinned_offline: stored(None),
            pinned_machine: signal(None),
            shared,
            drafts: shared.drafts(),
            settled_open: signal(false),
            thread_folds: signal(HashMap::new()),
            side: signal(true),
            glancing,
            searching: list::Searching::new(),
            home: stored(home),
            home_override: stored(None),
            daemon: stored(crate::LocalDaemon::Disabled),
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
            team_next_uid: stored(1),
            team_setup_for: signal(None),
            moving: moving::Moving::new(),
            sidecar_panes: signal(initial_sidecar_panes),
            sidecar_tracker,
            sidecar_unread_version,
            replies: stored(HashMap::new()),
            seen_closed_sidecar: stored(0),
            asked: signal(None),
            offered: signal(0),
            pending_request: signal(None),
            pending_rex_pair: signal(None),
            shared_config: signal(SharedConfig::default()),
            last_pushed_config: stored(HashMap::new()),
            secret_sync_attempts: stored(HashMap::new()),
            client_tsnet,
            owner: Owner::current(),
        }
    }

    pub(crate) fn start_with(options: crate::StartOptions) -> Self {
        let crate::StartOptions { home: home_override, daemon, downloads } = options;
        let isolated = home_override.is_some();
        crate::host::provide_downloads_override(downloads);
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let home = home_override.clone().unwrap_or_else(|| keeps(phone));
        record_kept_home(&home, isolated);
        let shown = signal(PathBuf::new());
        let shared = Shared::new(shown);
        let prefs = Prefs::start_with(home.clone(), isolated);
        let keybindings = Keybindings::start(home.clone());
        let plugins = DesktopPlugins::new(keybindings, &home);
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
        let sidecar_tracker = stored(sidecars::SidecarActivityTracker::default());
        let sidecar_unread_version = signal(0);
        let sidecar_activity = make_sidecar_activity_memo(hosts);
        let sidecar_row_activities = make_sidecar_row_activity_memo(hosts, sidecar_tracker, sidecar_unread_version);
        let desk = Self {
            hosts,
            sidecar_activity,
            sidecar_row_activities,
            shown,
            pinned_offline: stored(None),
            pinned_machine: signal(None),
            shared,
            drafts: shared.drafts(),
            settled_open: signal(false),
            thread_folds: signal(HashMap::new()),
            side: signal(true),
            glancing,
            searching: list::Searching::new(),
            home: stored(home.clone()),
            home_override: stored(home_override),
            daemon: stored(daemon),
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
            team_next_uid: stored(1),
            team_setup_for: signal(None),
            moving: moving::Moving::new(),
            sidecar_panes: signal(initial_sidecar_panes),
            sidecar_tracker,
            sidecar_unread_version,
            replies: stored(HashMap::new()),
            seen_closed_sidecar: stored(0),
            asked: signal(None),
            offered: signal(0),
            pending_request: signal(None),
            pending_rex_pair: signal(None),
            shared_config: signal(initial_shared_config),
            last_pushed_config: stored(HashMap::new()),
            secret_sync_attempts: stored(HashMap::new()),
            client_tsnet,
            owner: Owner::current(),
        };
        crate::drafts::keep(desk.drafts, home.clone(), desk.owner);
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
        desk.follow_moves();
        desk.dictates_by_choice();
        desk.watch_drafts();
        desk.watch_shared_config();
        desk.watch_hosts();
        desk.plugins.watch(move || desk.own().or_else(|| Some(desk.current())), move || desk.hosts());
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
                host.with_sessions_sidecars(|_| ());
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
            let viewed_sidecar = if stage_session_visible {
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
                let target = pane.as_ref().filter(|pane| pane.open).and_then(|pane| {
                    let bound_keys = self.ordered_bound_sidecar_keys(current, &parent_id);
                    sidecars::resolve_session_sidecar_to_show(Some(pane), &bound_keys)
                });
                if let Some((sidecar_home, sidecar_id)) = target {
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
    #[cfg(test)]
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
        parent_host.ask(icebow_proto::Call::ResetSidecar { session: parent_id.clone(), agent: agent.to_owned() });
        batch(|| {
            if self.sidecar_tracker.with(|t| t.forget(&child_key)) {
                self.sidecar_unread_version.update(|v| *v = v.wrapping_add(1));
            }
            self.reply_to(child_host, child_id).clear();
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
        self.sidecar_row_activities.with(|map| {
            if map.is_empty() {
                return None;
            }
            let key = (parent_host.with_home(std::path::Path::to_path_buf), parent_id.clone());
            map.get(&key).cloned()
        })
    }

    /// What is being written in the Stage to session `(host, id)`, kept while the Stage shows
    /// something else.
    pub(crate) fn reply_to(&self, host: Host, id: &SessionId) -> crate::drafts::Reply {
        let key = (untracked(|| host.place().home().clone()), id.clone());
        let made = || self.owner.run(crate::drafts::Reply::new);
        self.replies.with(|replies| *replies.entry(key).or_insert_with(made))
    }

    /// Moves what was written in the Stage to session `(host, id)` into its own Line, for when it is
    /// open in Main and no longer in the Stage. It waits while the Line changes an earlier message.
    pub(crate) fn move_reply_to_line(&self, host: Host, id: &SessionId) {
        let reply = self.reply_to(host, id);
        let words = reply.draft().get();
        if (words.is_empty() && !reply.has_attached()) || self.drafts.editing().get().is_some() {
            return;
        }
        untracked(|| {
            let line = (host.place().home().clone(), Some(id.clone()));
            batch(|| self.drafts.put_back(&line, reply.take(words)));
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

    pub(crate) fn with_sidecar_activity<R>(
        &self,
        f: impl FnOnce(&HashMap<order::SessionKey, order::SidecarActivity>) -> R,
    ) -> R {
        self.sidecar_activity.with(f)
    }

    pub(crate) fn sidecar_activity_for(&self, host: Host, session: &SessionId) -> order::SidecarActivity {
        self.sidecar_activity.with(|map| {
            if map.is_empty() {
                return order::SidecarActivity::default();
            }
            let key = (host.with_home(std::path::Path::to_path_buf), session.clone());
            map.get(&key).cloned().unwrap_or_default()
        })
    }

    pub(crate) fn has_active_sidecars(&self, host: Host, session: &SessionId) -> bool {
        self.sidecar_activity.with(|map| {
            if map.is_empty() {
                return false;
            }
            let key = (host.with_home(std::path::Path::to_path_buf), session.clone());
            map.contains_key(&key)
        })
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

    /// The chat with the message box for `session`: itself, or the one whose side chat it is. Fails
    /// with what to say when that one's computer can't be reached.
    pub(crate) fn main_chat_of(&self, host: Host, session: &SessionId) -> Result<(Host, SessionId), SharedString> {
        untracked(|| match host.session(session).and_then(|found| found.role) {
            None => Ok((host, session.clone())),
            Some(role) => match self.resolve_sidecar_parent_host(host, &role) {
                Some(main) => Ok((main, role.parent)),
                None => Err(tr("app.sessions_beside.main_runs_on_another_computer_this_devic")),
            },
        })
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
        self.watch_host_version();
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
            const LOOKS_IDLE: Duration = Duration::from_secs(6);
            const LOOKS_BACKGROUND: Duration = Duration::from_secs(20);
            loop {
                let state = untracked(lifecycle);
                let any_connecting = self.hosts.with_untracked(|all| all.iter().any(|h| !h.connected()));
                let wait = match state {
                    nsh_core::platform::Lifecycle::Background => LOOKS_BACKGROUND,
                    _ if any_connecting => LOOKS,
                    _ => LOOKS_IDLE,
                };
                timer(wait).await;
                if untracked(lifecycle) == nsh_core::platform::Lifecycle::Background {
                    continue;
                }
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
                } else if let Some(pair) = icebow_proto::parse_rex_pair_url(&link) {
                    let target = self.own().unwrap_or_else(|| self.current());
                    if target.has_host() {
                        self.request_rex_pair(target, pair);
                    }
                } else if let Some(sign_in) = sign_in::parse(&link) {
                    if !self.sign_ins.arrive(sign_in) {
                        self.current().say(tr("app.desk.that_sign_in_link_is_no_longer_waited_fo"));
                    }
                } else {
                    self.first().opened(link);
                }
            }
        });
    }

    /// Returns `host`'s Rex server statuses, filtering out entries already tombstoned in the
    /// merged `SharedConfig` when `host` is currently offline (and will catch up on reconnect).
    pub(crate) fn effective_rex_statuses(&self, host: Host) -> Vec<icebow_proto::RexHostStatus> {
        let statuses = host.rex_statuses();
        if statuses.is_empty() || host.connected() {
            return statuses;
        }
        let shared = self.shared_config.get();
        if shared.rex_hosts.is_empty() {
            return statuses;
        }
        let host_shared = host.shared_config();
        let suffix = host.rex_magic_dns_suffix();
        let is_tombstoned = |status: &icebow_proto::RexHostStatus| -> bool {
            let mut keys = Vec::new();
            if let Some(k) = icebow_proto::canonical_rex_sync_key(&status.host, status.port, suffix.as_deref()) {
                keys.push(k);
            }
            for ep in &status.endpoints {
                if let Some(k) = icebow_proto::canonical_rex_sync_key(ep, status.port, suffix.as_deref()) {
                    keys.push(k);
                }
            }
            keys.iter().any(|k| {
                let Some(entry) = shared.rex_hosts.get(k) else { return false };
                if !entry.deleted {
                    return false;
                }
                let local_ts =
                    host_shared.as_ref().and_then(|hs| hs.rex_hosts.get(k)).map_or(1, |e| e.updated_ms.max(1));
                entry.updated_ms >= local_ts
            })
        };
        let mut tombstoned_parents: Vec<(String, String)> = Vec::new();
        let mut kept: Vec<icebow_proto::RexHostStatus> = Vec::with_capacity(statuses.len());
        for status in statuses {
            if status.discovered_from.is_none() && is_tombstoned(&status) {
                tombstoned_parents.push((status.id, status.label));
            } else {
                kept.push(status);
            }
        }
        if !tombstoned_parents.is_empty() {
            kept.retain(|s| {
                s.discovered_from.as_deref().is_none_or(|parent| {
                    !tombstoned_parents
                        .iter()
                        .any(|(pid, plabel)| pid.eq_ignore_ascii_case(parent) || plabel.eq_ignore_ascii_case(parent))
                })
            });
        }
        kept
    }

    pub(crate) fn any_rex_shown(&self) -> bool {
        self.hosts().into_iter().any(|h| !self.effective_rex_statuses(h).is_empty())
    }

    pub(crate) fn stage(&self) -> Stage {
        self.stage
    }

    pub(crate) fn request_rex_pair(&self, target: Host, pair: icebow_proto::RexPairInfo) {
        self.pending_rex_pair.set(Some((target, pair)));
    }

    pub(crate) fn pending_rex_pair(&self) -> Option<(Host, icebow_proto::RexPairInfo)> {
        self.pending_rex_pair.get()
    }

    pub(crate) fn dismiss_rex_pair(&self) {
        self.pending_rex_pair.set(None);
    }

    pub(crate) fn confirm_rex_pair(self) {
        let Some((target, pair)) = self.pending_rex_pair.get_untracked() else {
            return;
        };
        self.pending_rex_pair.set(None);
        target.rex_add_host_confirmed(pair, move || self.request_rex(Some(target)));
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
        self.shown
            .with(|shown| self.hosts.with(|all| all.iter().copied().find(|host| host.home_eq(shown)).unwrap_or(all[0])))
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
        let current = self.current();
        self.merge_projects(self.recent_projects(), |host, project| *host == current && host.works_in(project))
    }

    /// Every computer's repositories whose pull requests and issues it can list, merged as
    /// [`Self::merged_recent_projects`] merges them. The current computer's copy stands for a
    /// repository while that computer is connected, so what starts from it starts there.
    pub(crate) fn browsable_repos(&self) -> Vec<MergedProject> {
        let current = self.current();
        let mut repos = self.recent_projects();
        repos.retain(|(host, project, _)| host.has_host() && project.can_browse_forge(host.github_available()));
        self.merge_projects(repos, |host, _| *host == current && host.connected())
    }

    /// Whether any computer has a repository whose pull requests and issues can be listed.
    pub(crate) fn github_shown(&self) -> bool {
        self.hosts.get().iter().any(Host::github_shown)
    }

    fn merge_projects(
        &self,
        ranked: Vec<(Host, Project, u64)>,
        is_picked: impl Fn(&Host, &ProjectId) -> bool,
    ) -> Vec<MergedProject> {
        let current = self.current();
        let own = self.own();
        let pinned_home = self.pinned_machine.get();
        projects::merge_recent_projects(ranked, |host, project_id| projects::CopyRankMeta {
            host_key: host.key(),
            is_picked: is_picked(host, project_id),
            connected: host.connected(),
            is_pinned: pinned_home.as_deref() == Some(host.place().home().as_path()),
            is_current: *host == current,
            is_own: own.is_some_and(|local| local == *host),
        })
    }

    pub(crate) fn sessions(&self) -> Vec<Listed> {
        let of = |host: Host| host.sessions().into_iter().map(move |session| Listed { host, session });
        let mut all: Vec<Listed> = self.hosts.get().into_iter().flat_map(of).collect();
        moving::list_where_they_go_on(&mut all, |listed| &listed.session);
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
        host.with_home(|home| self.prefs.is_muted_for(home, &session.0))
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
            // show() already closes the other hosts on a cross-host switch.
            if untracked(|| self.current()) == *host {
                if untracked(|| host.is_open(session)) {
                    return;
                }
                for other in self.hosts.get_untracked() {
                    if other != *host {
                        other.close_session();
                    }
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

    /// Opens `session` on `host` and attaches `quote` to its composer draft, both at once: what
    /// follows the open session finds the quote there.
    pub(crate) fn ask_about(&self, host: &Host, session: &SessionId, quote: Quote) {
        batch(|| {
            self.open_on(host, session);
            if let Some((prev_home, prev_session)) =
                untracked(|| self.drafts.speak_to((host.place().home().clone(), Some(session.clone()))))
            {
                self.flush_draft_for(&prev_home, &prev_session);
            }
            self.drafts.quote(quote);
        });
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
            self.open_sidecar_for_parent(
                target.host,
                &target.session.id,
                &waiting_sidecar.host,
                &waiting_sidecar.session.id,
            );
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
        let include_settled = self.settled_open.get_untracked();
        let keys: HashSet<order::SessionKey> = list.iter().map(Listed::key).collect();
        let Some(target) = order::pick_step_session_with_plugins(
            &list,
            current.as_ref(),
            dir,
            include_settled,
            Listed::key,
            |l| &l.session,
            |child_key, asker| {
                let asked_from = order::resolve_asker_parent(child_key, asker, &hosts);
                let moved = || list.iter().find(|listed| listed.session.id == asker.session).map(Listed::key);
                asked_from.filter(|key| keys.contains(key)).or_else(moved)
            },
            |child_key, role| order::resolve_sidecar_parent(child_key, role, &hosts),
            |key, session| order::resolve_bot_plugin_group(key, session, &hosts),
            |root, children| untracked(|| self.is_unfolded(root, children.iter().copied())),
        ) else {
            return false;
        };
        self.open_on(&target.host, &target.session.id);
        true
    }

    pub(crate) fn side(&self) -> bool {
        self.side.get()
    }

    /// Clears any auto-parked state and closes a docked Right Stage or Glance overlay that cannot
    /// share the window width beside the left sidebar.
    fn make_room_for_sidebar(&self) {
        self.stage.set_parked_side(false);
        let (width, split) = (crate::ui::across(), crate::ui::panes());
        if should_park_side_in_posture(width, split, untracked(|| self.stage.is_docked()), crate::ui::fold_posture()) {
            self.stage.close();
        }
        if crate::ui::should_park_side_for_glance(width, split, untracked(|| self.glancing())) {
            self.glancing.set(false);
        }
    }

    /// Shows (`Some(true)`), parks (`Some(false)`), or toggles (`None`) the left session sidebar.
    ///
    /// `Some(false)` auto-parks the sidebar when the Right Stage or Glance needs the width;
    /// `Some(true)` restores it only if it had been auto-parked; `None` is an explicit user toggle
    /// that clears any auto-parked state and closes a docked Right Stage or narrow Glance.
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
                    if opening {
                        self.make_room_for_sidebar();
                    } else {
                        self.stage.set_parked_side(false);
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
        self.searching.listed.get()
    }

    /// Opens or updates session search (`Some(query)`), or closes it (`None`). When opening
    /// search while the sidebar is hidden or search was inactive, reveals the sidebar (closing a
    /// docked Right Stage or narrow Glance if the window cannot fit both).
    pub(crate) fn set_search(&self, query: Option<String>) {
        match query {
            Some(typed) => batch(|| {
                if !self.side.get_untracked() || self.searching.listed.with_untracked(Option::is_none) {
                    self.make_room_for_sidebar();
                    self.side.set(true);
                }
                self.searching.listed.set(Some(typed));
            }),
            None => self.searching.listed.set(None),
        }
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
