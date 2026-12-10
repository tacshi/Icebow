#[cfg(target_os = "ios")]
mod ios;
mod composer;
mod hosts;
mod stage;
mod sync;

use std::{collections::HashMap, path::PathBuf};

use alton_client::Link;
use alton_proto::{Call, HostId, Project, ProjectId, ProxySettings, Quote, SessionId, SessionSummary, SharedConfig};
use nsh_core::prelude::*;

pub(crate) use self::{
    composer::{Along, Offered},
    stage::{OpenedGitHubItem, OpenedPreview},
};
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub(crate) use self::hosts::home_of;
use self::{
    composer::{PASTED, clear_pasted},
    hosts::{KEPT, LOOKS, MeetTracker, Starting, keeps, pick_failover_host_index},
    sync::load_shared_config,
};
use crate::{
    drafts::Drafts,
    host::{Host, Place, Shared, off_thread},
    prefs::{LocalHost, Prefs},
    stage::{Stage, should_park_side},
};

/// The link the quota widgets open (packaging/ios/widgets): Alton shows the Quota sheet.
const QUOTA_LINK: &str = "alton1://quota";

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
fn last_used(project: &Project, sessions: &[SessionSummary]) -> u64 {
    let worked = sessions.iter().filter(|session| session.projects.contains(&project.name));
    worked.map(|session| session.updated_ms).fold(project.added_ms, u64::max)
}

/// Projects with when each was last used, the latest first; those used at once keep their order.
fn most_recent_first<T>(mut all: Vec<(T, Project, u64)>) -> Vec<(T, Project, u64)> {
    all.sort_by_key(|(_, _, used)| std::cmp::Reverse(*used));
    all
}

#[derive(Clone, PartialEq)]

pub(crate) enum Folds {
    Settled,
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

    pub(crate) fn begun(&self) -> u64 {
        begun(&self.session)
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


#[derive(Clone, Copy)]
pub(crate) struct Desk {
    hosts: Signal<Vec<Host>>,
    shown: Signal<PathBuf>,
    pinned_offline: Stored<Option<PathBuf>>,
    shared: Shared,
    drafts: Drafts,
    unfolded: Signal<Vec<Folds>>,
    side: Signal<bool>,
    glancing: Signal<bool>,
    searched: Signal<Option<String>>,
    home: Stored<PathBuf>,
    own: Signal<bool>,
    pairing: Signal<bool>,
    pairing_error: Signal<Option<String>>,
    met: Stored<MeetTracker>,
    synced_peer_reach: Stored<HashMap<HostId, Vec<String>>>,
    starting: Signal<Starting>,
    prefs: Prefs,
    stage: Stage,
    beside: Signal<Option<(Host, SessionId)>>,
    file_host: Signal<Option<Host>>,
    github_item: Signal<Option<OpenedGitHubItem>>,
    plan_host: Signal<Option<Host>>,
    changes_host: Signal<Option<Host>>,
    handed_host: Signal<Option<Host>>,
    opened_preview: Signal<Option<OpenedPreview>>,
    preview_nonce: Stored<u64>,
    role_agent_override: Signal<Option<(String, String)>>,
    asked: Signal<Option<String>>,
    offered: Signal<usize>,
    open_settings: Signal<Option<Option<&'static str>>>,
    open_quota: Signal<bool>,
    shared_config: Signal<SharedConfig>,
    last_pushed_config: Stored<HashMap<PathBuf, SharedConfig>>,
    owner: Owner,
}

impl Desk {
    pub(crate) fn start() -> Self {
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let home = keeps(phone);
        drop(KEPT.set(home.clone()));
        let shared = Shared::new();
        let prefs = Prefs::start(home.clone());
        let own_now = prefs.local_host() == LocalHost::On;
        let initial_hosts = if own_now {
            vec![Host::start(Place::Here(home.clone()), shared)]
        } else {
            let mut paired = Vec::new();
            if alton_link::paired(&home) {
                paired.push(Host::start(Place::Elsewhere { home: home.clone(), code: None }, shared));
            }
            paired.extend(
                alton_link::others(&home)
                    .into_iter()
                    .filter(|folder| alton_link::paired(folder))
                    .map(|folder| Host::start(Place::Elsewhere { home: folder, code: None }, shared)),
            );
            if paired.is_empty() {
                vec![Host::start(Place::Elsewhere { home: home.clone(), code: None }, shared)]
            } else {
                paired
            }
        };
        let shown = initial_hosts[0].place().home().clone();
        let stage = Stage::new(prefs);
        let initial_shared_config = load_shared_config(&home);
        let desk = Self {
            hosts: signal(initial_hosts),
            shown: signal(shown),
            pinned_offline: stored(None),
            shared,
            drafts: shared.drafts(),
            unfolded: signal(Vec::new()),
            side: signal(true),
            glancing: signal(false),
            searched: signal(None),
            home: stored(home.clone()),
            own: signal(own_now),
            pairing: signal(false),
            pairing_error: signal(None),
            met: stored(MeetTracker::default()),
            synced_peer_reach: stored(HashMap::new()),
            starting: signal(Starting::Idle),
            prefs,
            stage,
            beside: signal(None),
            file_host: signal(None),
            github_item: signal(None),
            plan_host: signal(None),
            changes_host: signal(None),
            handed_host: signal(None),
            opened_preview: signal(None),
            preview_nonce: stored(0),
            role_agent_override: signal(None),
            asked: signal(None),
            offered: signal(0),
            open_settings: signal(None),
            open_quota: signal(false),
            shared_config: signal(initial_shared_config),
            last_pushed_config: stored(HashMap::new()),
            owner: Owner::current(),
        };
        effect(move || {
            let to = desk.current().line_of();
            untracked(|| desk.drafts.speak_to(to));
        });
        effect(move || {
            let asked = desk.asked.get();
            desk.offered.set(0);
            if let Some(asked) = asked {
                untracked(|| desk.current().find(&asked));
            }
        });
        let seen_roles = stored(HashMap::<PathBuf, u64>::new());
        effect(move || {
            let hosts = desk.hosts();
            let updates: Vec<_> = hosts.into_iter().map(|h| (h, h.place().home().clone(), h.role_invoked())).collect();
            untracked(|| {
                for (host, home, invoked) in updates {
                    let Some((parent, child, _, tick)) = invoked else { continue };
                    let fresh = seen_roles.with(|map| {
                        let prev = map.get(&home).copied().unwrap_or(0);
                        if tick > prev {
                            map.insert(home, tick);
                            true
                        } else {
                            false
                        }
                    });
                    if fresh {
                        if !host.is_open(&parent) {
                            desk.open_on(&host, &parent);
                        }
                        desk.open_beside(&host, &child);
                    }
                }
            });
        });
        let pasted = home.join(PASTED);
        drop(spawn(async move {
            let _ = off_thread(move || {
                clear_pasted(&pasted);
                let _ = crate::prefs::detected_remote_editors();
            })
            .await;
        }));
        // Cross-device LWW reconciliation for portable user config (roles + instructions).
        effect(move || {
            let hosts = desk.hosts();
            let snapshots: Vec<(Host, PathBuf, bool, Option<SharedConfig>)> =
                hosts.into_iter().map(|h| (h, h.place().home().clone(), h.connected(), h.shared_config())).collect();
            let local_now = desk.shared_config.get();
            untracked(|| {
                let mut merged = local_now.clone();
                let mut changed = false;
                for (_, _, connected, cfg) in &snapshots {
                    if *connected
                        && let Some(cfg) = cfg
                        && merged.merge(cfg)
                    {
                        changed = true;
                    }
                }
                if changed {
                    desk.shared_config.set(merged.clone());
                    desk.persist_shared_config(merged.clone());
                }
                for (host, home, connected, cfg) in snapshots {
                    if !connected {
                        desk.last_pushed_config.with(|map| {
                            map.remove(&home);
                        });
                        continue;
                    }
                    let Some(mut host_cfg) = cfg else { continue };
                    if host_cfg.merge(&merged) {
                        let should_push = desk.last_pushed_config.with(|map| {
                            if map.get(&home) == Some(&merged) {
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
                        desk.last_pushed_config.with(|map| {
                            map.remove(&home);
                        });
                    }
                }
            });
        });
        effect(move || {
            let Some(own) = desk.own() else { return };
            match own.link() {
                Link::NoHost if desk.starting.get_untracked() == Starting::Idle => desk.start_host(),
                Link::Connected if desk.starting.get_untracked() != Starting::Idle => desk.starting.set(Starting::Idle),
                _ => {}
            }
        });
        effect(move || {
            let Some(own) = desk.own() else { return };
            let Some(settings) = own.settings() else { return };
            untracked(|| {
                if desk.prefs.set_proxy(settings.proxy) {
                    for host in desk.hosts.get_untracked() {
                        if host.elsewhere() {
                            host.reconnect();
                        }
                    }
                }
            });
        });
        effect(move || {
            let own = desk.own.get();
            let hosts = desk.hosts();
            let shown = desk.shown.get();
            let connected: Vec<bool> = hosts.iter().map(Host::connected).collect();
            let current_idx = hosts.iter().position(|h| *h.place().home() == shown).unwrap_or(0);
            let current_open = hosts.get(current_idx).is_some_and(|h| h.shown_session().is_some());
            if connected.get(current_idx).copied().unwrap_or(false) {
                desk.pinned_offline.replace(None);
                return;
            }
            let pinned_idx =
                desk.pinned_offline.get().and_then(|pinned| hosts.iter().position(|h| *h.place().home() == pinned));
            if let Some(next_idx) = pick_failover_host_index(own, current_idx, current_open, pinned_idx, &connected)
                && let Some(online) = hosts.get(next_idx).copied()
            {
                untracked(|| desk.show(&online));
            }
        });
        effect(move || {
            // Only a computer this one is paired with makes it one that looks in: the place held
            // for pairing says it has a host while it first tries to reach one.
            let paired = |host: &Host| host.elsewhere() && host.has_host() && alton_link::paired(host.place().home());
            if desk.prefs.local_host() == LocalHost::Ask && desk.hosts.with(|all| all.iter().any(paired)) {
                untracked(|| desk.prefs.set_local_host(false));
            }
        });
        desk.look();
        spawn(async move {
            loop {
                timer(LOOKS).await;
                desk.retry_host_if_due();
                desk.look_async().await;
                desk.meet();
            }
        });
        spawn(async move {
            loop {
                let link = next_url_scheme_open().await;
                if is_quota_link(&link) {
                    desk.request_quota();
                } else {
                    desk.first().opened(link);
                }
            }
        });
        desk
    }


    pub(crate) fn prefs(&self) -> Prefs {
        self.prefs
    }

    pub(crate) fn proxy(&self) -> ProxySettings {
        self.own().and_then(|own| own.settings()).map(|settings| settings.proxy).unwrap_or_else(|| self.prefs.proxy())
    }

    pub(crate) fn set_proxy(&self, settings: ProxySettings) -> Result<(), String> {
        let clean = settings.normalized()?;
        let changed = self.prefs.set_proxy(clean.clone());
        if let Some(own) = self.own()
            && let Ok(encoded) = serde_json::to_string(&clean)
        {
            own.set("proxy", &encoded);
        }
        if changed {
            for host in self.hosts.get_untracked() {
                if host.elsewhere() {
                    host.reconnect();
                }
            }
        }
        Ok(())
    }


    pub(crate) fn first(&self) -> Host {
        self.hosts.with_untracked(|all| all[0])
    }

    pub(crate) fn own(&self) -> Option<Host> {
        self.own
            .get()
            .then(|| self.hosts.with_untracked(|all| all.iter().copied().find(|host| !host.elsewhere())))
            .flatten()
    }

    /// True on a fresh desktop install before the user chooses client-only vs local host.
    pub(crate) fn asking_mode(&self) -> bool {
        self.prefs.local_host() == LocalHost::Ask && !self.hosts.with(|all| all.iter().any(Host::has_host))
    }


    pub(crate) fn devices(&self) -> Vec<alton_proto::Device> {
        let Some(own) = self.own() else { return Vec::new() };
        let computers: Vec<_> = self.hosts.with(|all| all.iter().filter_map(Host::screen).collect());
        own.devices().into_iter().filter(|device| !computers.contains(&device.id)).collect()
    }

    pub(crate) fn hosts(&self) -> Vec<Host> {
        self.hosts.get()
    }

    /// Every name words call the computers here by.
    pub(crate) fn computers(&self) -> Vec<SharedString> {
        self.hosts.get().iter().flat_map(|host| [host.computer_name(), host.called()]).collect()
    }

    /// The computer words call `name`.
    pub(crate) fn host_called(&self, name: &str) -> Option<Host> {
        self.hosts.get().into_iter().find(|host| host.answers_to(name))
    }


    pub(crate) fn several(&self) -> bool {
        self.hosts.with(|all| all.len() > 1)
    }

    pub(crate) fn current(&self) -> Host {
        let shown = self.shown.get();
        self.hosts.with(|all| all.iter().copied().find(|host| *host.place().home() == shown).unwrap_or(all[0]))
    }

    pub(crate) fn show(&self, host: &Host) {
        let before = untracked(|| self.current());
        if before != *host {
            before.stop_looking();
        }
        self.shown.set(host.place().home().clone());
    }

    pub(crate) fn work_on(&self, host: &Host) {
        if untracked(|| !host.connected()) {
            self.pinned_offline.replace(Some(host.place().home().clone()));
        } else {
            self.pinned_offline.replace(None);
        }
        if untracked(|| self.current()) != *host {
            batch(|| {
                host.work_in_no_folder();
                self.show(host);
            });
        }
    }

    /// Readies the Line for a new session in `project` on `host`, closing whatever was open there.
    pub(crate) fn start_in(&self, host: &Host, project: &ProjectId) {
        batch(|| {
            host.close_session();
            host.work_in(project);
            self.show(host);
        });
    }

    /// Every computer's projects, in the order they were added, so that using one moves none.
    pub(crate) fn projects(&self) -> Vec<(Host, Project)> {
        let added = |host: Host| host.projects_added().into_iter().map(move |project| (host, project));
        in_order_added(self.hosts.get().into_iter().flat_map(added).collect())
    }

    /// Every computer's projects, the one worked in last first, with when that was.
    pub(crate) fn recent_projects(&self) -> Vec<(Host, Project, u64)> {
        let used = |host: Host| {
            let sessions = host.sessions();
            let projects = host.projects_added();
            projects.into_iter().map(move |project| (host, last_used(&project, &sessions), project)).collect::<Vec<_>>()
        };
        let all = self.hosts.get().into_iter().flat_map(used).map(|(host, used, project)| (host, project, used));
        most_recent_first(all.collect())
    }


    pub(crate) fn sessions(&self) -> Vec<Listed> {
        let of = |host: Host| host.sessions().into_iter().map(move |session| Listed { host, session });
        let mut all: Vec<Listed> = self.hosts.get().into_iter().flat_map(of).collect();
        all.sort_by_key(|listed| std::cmp::Reverse(listed.session.updated_ms));
        all
    }

    pub(crate) fn has_sessions(&self) -> bool {
        self.hosts.get().iter().any(Host::has_sessions)
    }

    /// The names of the projects on every computer, and of those their sessions work in.
    pub(crate) fn project_names(&self) -> Vec<String> {
        self.hosts.get().iter().flat_map(Host::project_names).collect()
    }

    pub(crate) fn open(&self, home: &std::path::Path, session: &SessionId) {
        if let Some(host) = self.hosts.get_untracked().into_iter().find(|host| host.place().home() == home) {
            self.open_on(&host, session);
        }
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
            if untracked(|| self.current() == *host && host.is_open(session)) {
                return;
            }
            for other in self.hosts.get_untracked() {
                if other != *host {
                    other.close_session();
                }
            }
            if self.beside.with_untracked(|b| b.as_ref().is_some_and(|(h, id)| h == host && id == session)) {
                self.close_beside();
            }
            self.show(host);
            host.open(session);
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
        });
    }

    pub(crate) fn request_settings(&self, section: Option<&'static str>) {
        self.open_settings.set(Some(section));
    }

    pub(crate) fn take_settings_request(&self) -> Option<Option<&'static str>> {
        let requested = self.open_settings.get();
        if requested.is_some() {
            self.open_settings.set(None);
        }
        requested
    }

    fn request_quota(&self) {
        self.open_quota.set(true);
    }

    pub(crate) fn take_quota_request(&self) -> bool {
        if self.open_quota.get() {
            self.open_quota.set(false);
            true
        } else {
            false
        }
    }

    pub(crate) fn draft(&self) -> Signal<String> {
        self.drafts.draft()
    }

    pub(crate) fn quotes(&self) -> Signal<Vec<Quote>> {
        self.drafts.quotes()
    }

    pub(crate) fn quote(&self, quote: Quote) {
        self.drafts.quote(quote);
    }

    pub(crate) fn editing(&self) -> Signal<Option<u64>> {
        self.drafts.editing()
    }

    pub(crate) fn trouble(&self) -> Option<SharedString> {
        self.shared.trouble()
    }

    pub(crate) fn unfolded(&self, group: Folds) -> bool {
        self.unfolded.with(|unfolded| unfolded.contains(&group))
    }

    pub(crate) fn fold(&self, group: Folds) {
        self.unfolded.update(|unfolded| match unfolded.iter().position(|open| *open == group) {
            Some(at) => drop(unfolded.remove(at)),
            None => unfolded.push(group),
        });
    }

    pub(crate) fn side(&self) -> bool {
        self.side.get()
    }

    pub(crate) fn park_side(&self) {
        batch(|| {
            if self.side.get_untracked() {
                self.side.set(false);
                self.stage.set_parked_side(true);
            }
        });
    }

    pub(crate) fn unpark_side(&self) {
        batch(|| {
            if self.stage.parked_side() {
                self.stage.set_parked_side(false);
                self.side.set(true);
            }
        });
    }

    pub(crate) fn toggle_side(&self) {
        let opening = !self.side.get_untracked();
        batch(|| {
            self.stage.set_parked_side(false);
            if opening
                && should_park_side(crate::ui::across_width(), crate::ui::panes(), untracked(|| self.stage.is_docked()))
            {
                self.stage.close();
            }
            self.side.set(opening);
        });
    }

    /// Whether the pane shows the sessions at work as tiles (Glance).
    pub(crate) fn glancing(&self) -> bool {
        self.glancing.get()
    }

    /// Shows the sessions at work as tiles over the pane, or goes back to what it showed.
    pub(crate) fn glance(&self) {
        self.glancing.update(|on| *on = !*on);
    }

    pub(crate) fn end_glance(&self) {
        if self.glancing.get_untracked() {
            self.glancing.set(false);
        }
    }

    pub(crate) fn searching(&self) -> Option<String> {
        self.searched.get()
    }

    pub(crate) fn search(&self) {
        batch(|| {
            self.stage.set_parked_side(false);
            if should_park_side(crate::ui::across_width(), crate::ui::panes(), untracked(|| self.stage.is_docked())) {
                self.stage.close();
            }
            self.side.set(true);
            if self.searched.with_untracked(Option::is_none) {
                self.searched.set(Some(String::new()));
            }
        });
    }

    pub(crate) fn search_for(&self, typed: String) {
        self.searched.set(Some(typed));
    }

    pub(crate) fn end_search(&self) {
        self.searched.set(None);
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

fn is_quota_link(link: &str) -> bool {
    let link = link.trim().trim_end_matches('/');
    let Some(head) = link.get(..QUOTA_LINK.len()) else { return false };
    head.eq_ignore_ascii_case(QUOTA_LINK)
        && link.as_bytes().get(QUOTA_LINK.len()).is_none_or(|b| matches!(b, b'?' | b'/' | b'#'))
}

#[cfg(test)]
mod tests;
