//! Local host daemon lifecycle, peer computer discovery, pairing, reachability sync, and
//! opening remote files in local editors.

use crate::i18n::{tr, tr_args_string, tr_string};
use icebow_ground::{IN_BROWSER, off_thread};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};

use icebow_client::Link;
use icebow_proto::{Call, Computer, HostId, SessionId};
use nsh_core::prelude::*;
use web_time::Instant;

use super::Desk;
use crate::host::{Host, Place, device_name};

pub(super) fn keeps(phone: bool) -> PathBuf {
    match data_dir() {
        Some(own) if phone && !IN_BROWSER && std::env::var_os("ICEBOW_HOME").is_none() => own,
        _ => icebow_link::home(),
    }
}

/// Where this device keeps its hosts, once a desk has started: what runs outside NSH's engine, as
/// a notice's answer does, cannot ask NSH for its data folder.
static KEPT: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);

pub(super) fn record_kept_home(home: &Path, isolated: bool) {
    let mut guard = KEPT.write().unwrap_or_else(|e| e.into_inner());
    if !isolated || guard.is_none() {
        *guard = Some(home.to_path_buf());
    }
}

/// The folder under `base` this device keeps the host `id` in.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn home_of_in(base: &Path, id: &HostId) -> Option<PathBuf> {
    let kept = std::iter::once(base.to_path_buf()).chain(icebow_link::others(base));
    kept.into_iter().find(|folder| icebow_link::host_of(folder).as_ref() == Some(id))
}

/// The folder this device keeps the host `id` in, once a desk has started.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub(crate) fn home_of(id: &HostId) -> Option<PathBuf> {
    let home = KEPT.read().unwrap_or_else(|e| e.into_inner()).clone()?;
    home_of_in(&home, id)
}

pub(super) fn dev_daemon_candidates(
    manifest_dir: &Path,
    cargo_target_dir: Option<&Path>,
    own_exe: Option<&Path>,
    name: &str,
) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut push = |candidate: PathBuf| {
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    };
    if let Some(target) = cargo_target_dir {
        push(target.join("debug").join(name));
        push(target.join("release").join(name));
    }
    push(manifest_dir.join("target").join("debug").join(name));
    push(manifest_dir.join("target").join("release").join(name));
    for arch in ["x64", "arm64", "x86_64", "aarch64"] {
        push(manifest_dir.join("build").join(format!("Icebow-{arch}-debug")).join(name));
    }
    if let Some(exe) = own_exe {
        for ancestor in exe.ancestors().skip(1).take(4) {
            push(ancestor.join(name));
            push(ancestor.join("debug").join(name));
            push(ancestor.join("release").join(name));
        }
    }
    out
}

fn daemon() -> Option<PathBuf> {
    let name = if cfg!(windows) { "icebowd.exe" } else { "icebowd" };
    let there = |program: PathBuf| Some(program).filter(|program| program.is_file());
    if let Some(named) = std::env::var_os("ICEBOW_DAEMON") {
        return there(PathBuf::from(named));
    }
    let own = icebow_link::own_program();
    let beside = own.as_ref().and_then(|app| there(app.parent()?.join(name)));
    let on_path = || std::env::split_paths(&std::env::var_os("PATH")?).find_map(|folder| there(folder.join(name)));
    let built = || {
        if !cfg!(debug_assertions) {
            return None;
        }
        let target_dir = std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from);
        dev_daemon_candidates(Path::new(env!("CARGO_MANIFEST_DIR")), target_dir.as_deref(), own.as_deref(), name)
            .into_iter()
            .find_map(there)
    };
    beside.or_else(on_path).or_else(built)
}

fn daemon_program(daemon_mode: &crate::LocalDaemon) -> Option<PathBuf> {
    match daemon_mode {
        crate::LocalDaemon::Discover => daemon(),
        crate::LocalDaemon::Disabled => None,
        crate::LocalDaemon::Program(path) => Some(path.clone()).filter(|program| program.is_file()),
    }
}

fn keep_host_running(home_override: Option<PathBuf>, daemon_mode: crate::LocalDaemon) -> Result<(), String> {
    let Some(program) = daemon_program(&daemon_mode) else {
        return Err(tr_string("app.desk_hosts.icebow_could_not_find_its_host_installin"));
    };
    let mut start = std::process::Command::new(&program);
    start.arg("start").stdin(std::process::Stdio::null());
    if let Some(home) = home_override {
        start.env("ICEBOW_HOME", home);
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut start, CREATE_NO_WINDOW);
    let told = start
        .output()
        .map_err(|why| tr_args_string("app.desk_hosts.its_program_could_not_be_run_why", &[("why", &why)]))?;
    if told.status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(&told.stderr);
    let why = said.trim().trim_start_matches("icebowd: ");
    Err(if why.is_empty() { tr_string("app.desk_hosts.it_stopped_as_soon_as_it_started") } else { why.to_owned() })
}

/// What Windows starts Icebow for as the person signs in (`icebowd start` names it so): only this
/// computer's host. It ends here, before the app has a window, as the module that calls this is
/// registered before anything else is made.
#[cfg(windows)]
pub(crate) fn start_host_at_sign_in() {
    if std::env::args_os().nth(1).is_none_or(|asked| asked != "--start-host") {
        return;
    }
    let started = keep_host_running(None, crate::LocalDaemon::Discover);
    std::process::exit(i32::from(started.is_err()));
}

pub(super) fn stop_host_running(home_override: Option<PathBuf>, daemon_mode: crate::LocalDaemon) {
    let Some(program) = daemon_program(&daemon_mode) else { return };
    let mut stop = std::process::Command::new(&program);
    stop.arg("stop").stdin(std::process::Stdio::null());
    if let Some(home) = home_override {
        stop.env("ICEBOW_HOME", home);
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut stop, CREATE_NO_WINDOW);
    let _ = stop.output();
}

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const HOST_ANSWERS: Duration = Duration::from_secs(30);
const HOST_RETRY_INITIAL: Duration = Duration::from_secs(2);
const HOST_RETRY_MAX: Duration = Duration::from_secs(30);

pub(super) fn host_retry_delay(attempts: u32) -> Duration {
    let factor = 1u32.checked_shl(attempts.min(4)).unwrap_or(16);
    HOST_RETRY_INITIAL.saturating_mul(factor).min(HOST_RETRY_MAX)
}

static NEXT_START_ATTEMPT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Starting {
    Idle,
    Asked { attempt_id: u64, attempts: u32 },
    Failed { why: String, retry_at: Instant, attempts: u32 },
}

impl Starting {
    /// Being stopped, to be started again.
    pub(super) fn replacing() -> Self {
        Starting::Asked {
            attempt_id: NEXT_START_ATTEMPT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            attempts: 0,
        }
    }
}

pub(super) const LOOKS: Duration = Duration::from_secs(2);
const MEET_RETRY_INITIAL: Duration = Duration::from_secs(10);
const MEET_RETRY_MAX: Duration = Duration::from_secs(300);
const COMPUTERS_REFRESH_IDLE: Duration = Duration::from_secs(60);
const COMPUTERS_REFRESH_OFFLINE: Duration = Duration::from_secs(15);

/// Picks the index of an online paired computer to fail over to when a client-only/mobile device's
/// current computer is offline and has no session open (unless the user explicitly selected it).
pub(super) fn pick_failover_host_index(
    own: bool,
    current_idx: usize,
    current_has_open_session: bool,
    pinned_offline_idx: Option<usize>,
    connected: &[bool],
) -> Option<usize> {
    if own || current_has_open_session || connected.get(current_idx).copied().unwrap_or(false) {
        return None;
    }
    if pinned_offline_idx == Some(current_idx) {
        return None;
    }
    connected.iter().position(|&online| online).filter(|&idx| idx != current_idx)
}

impl Desk {
    pub(crate) fn start_host(&self) {
        if matches!(self.starting.get_untracked(), Starting::Asked { .. }) {
            return;
        }
        self.start_host_attempt(0);
    }

    pub(super) fn retry_host_if_due(&self) {
        if !self.own().is_some_and(|own| own.link() == Link::NoHost) {
            return;
        }
        let due_attempts = self.starting.with_untracked(|starting| match starting {
            Starting::Failed { retry_at, attempts, .. } if Instant::now() >= *retry_at => Some(*attempts),
            _ => None,
        });
        if let Some(attempts) = due_attempts {
            self.start_host_attempt(attempts);
        }
    }

    pub(super) fn start_host_attempt(&self, attempts: u32) {
        let Some(own) = self.own() else { return };
        let attempt_id = NEXT_START_ATTEMPT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let asked = Starting::Asked { attempt_id, attempts };
        let starting = self.starting;
        let own_sig = self.own;
        let own_host_sig = self.own_host;
        let home_override = self.home_override.get();
        let daemon_mode = self.daemon.get();
        starting.set(asked.clone());
        let asks = async move {
            let cut_short = || Err(tr_string("app.desk_hosts.starting_it_was_cut_short"));
            let started =
                off_thread(move || keep_host_running(home_override, daemon_mode)).await.unwrap_or_else(cut_short);
            let still_current = || {
                own_sig.get_untracked()
                    && own_host_sig.get_untracked() == Some(own)
                    && starting.get_untracked() == asked
            };
            if let Err(why) = started {
                if still_current() && !own.connected() {
                    starting.set(Starting::Failed {
                        why,
                        retry_at: Instant::now() + host_retry_delay(attempts),
                        attempts: attempts.saturating_add(1),
                    });
                    own.shells().promote_local_fallback();
                }
                return;
            }
            if still_current() && !own.connected() {
                own.reconnect();
            }
            timer(HOST_ANSWERS).await;
            if still_current() && !own.connected() {
                starting.set(Starting::Failed {
                    why: tr_string("app.desk_hosts.it_was_started_and_has_not_answered"),
                    retry_at: Instant::now() + host_retry_delay(attempts),
                    attempts: attempts.saturating_add(1),
                });
                own.shells().promote_local_fallback();
            }
        };
        self.owner.run(|| drop(spawn(asks)));
    }

    pub(crate) fn start_failed(&self) -> Option<String> {
        self.starting.with(|starting| match starting {
            Starting::Failed { why, .. } => Some(why.clone()),
            Starting::Idle | Starting::Asked { .. } => None,
        })
    }

    /// Turns this computer's local `icebowd` host on or off at runtime.
    pub(crate) fn set_local_host(&self, on: bool) {
        self.prefs.set_local_host(on);
        let was = self.own.get_untracked();
        if on == was {
            return;
        }
        let home = self.home.get();
        if on {
            self.own.set(true);
            self.starting.set(Starting::Idle);
            let tsnet = self.client_tsnet;
            let desk = *self;
            self.owner.run(|| {
                drop(spawn(async move {
                    // Release client-owned `icebow-tsnet` off the UI thread before local `icebowd`
                    // claims `<ICEBOW_HOME>/tsnet/owner.lock`.
                    tsnet.release_for_local_host().await;
                    if !desk.own.get_untracked() || desk.own_host.get_untracked().is_some() {
                        return;
                    }
                    let current_empty = untracked(|| !desk.current().has_host());
                    let local = desk.owner.run(|| Host::start(Place::Here(home.clone()), desk.shared));
                    let mut dropped = Vec::new();
                    batch(|| {
                        desk.hosts.update(|all| {
                            all.retain(|host| {
                                let placeholder = host.elsewhere() && !host.has_host();
                                if placeholder {
                                    dropped.push(*host);
                                }
                                !placeholder
                            });
                            if !all.iter().any(|host| !host.elsewhere()) {
                                all.insert(0, local);
                            }
                        });
                        desk.own_host.set(Some(local));
                        if current_empty {
                            desk.shown.set(home);
                        }
                    });
                    for host in dropped {
                        host.end();
                    }
                }))
            });
        } else {
            let mut removed = Vec::new();
            batch(|| {
                self.hosts.update(|all| {
                    all.retain(|host| {
                        if !host.elsewhere() {
                            removed.push(*host);
                            false
                        } else {
                            true
                        }
                    });
                    if all.is_empty() {
                        all.push(
                            self.owner
                                .run(|| Host::start(Place::Elsewhere { home: home.clone(), code: None }, self.shared)),
                        );
                    }
                });
                self.own_host.set(None);
                self.own.set(false);
                self.starting.set(Starting::Idle);
                let next = self.hosts.with_untracked(|all| all[0].place().home().clone());
                if self.shown.get_untracked() == home {
                    self.shown.set(next);
                }
            });
            for host in removed {
                host.end();
            }
            let tsnet = self.client_tsnet;
            let own_sig = self.own;
            let home_override = self.home_override.get();
            let daemon_mode = self.daemon.get();
            self.owner.run(|| {
                drop(spawn(async move {
                    off_thread(move || stop_host_running(home_override, daemon_mode)).await;
                    if !own_sig.get_untracked() {
                        tsnet.resume_after_local_host_stopped();
                    }
                }))
            });
        }
    }

    fn has(&self, folder: &PathBuf) -> bool {
        self.hosts.with_untracked(|all| all.iter().any(|host| host.place().home() == folder))
    }

    pub(super) fn look(&self) {
        let paired_folders: Vec<PathBuf> = self
            .home
            .with(|home| icebow_link::others(home))
            .into_iter()
            .filter(|folder| icebow_link::paired(folder))
            .collect();
        self.apply_looked(paired_folders);
    }

    pub(super) async fn look_async(&self) {
        let home = self.home.get();
        let Some(paired_folders) = off_thread(move || {
            icebow_link::others(&home).into_iter().filter(|folder| icebow_link::paired(folder)).collect::<Vec<_>>()
        })
        .await
        else {
            return;
        };
        self.apply_looked(paired_folders);
    }

    fn apply_looked(&self, paired_folders: Vec<PathBuf>) {
        let mut added_first = None;
        for folder in paired_folders {
            if !self.has(&folder) {
                let shared = self.shared;
                let host =
                    self.owner.run(|| Host::start(Place::Elsewhere { home: folder.clone(), code: None }, shared));
                self.hosts.update(|all| all.push(host));
                if added_first.is_none() {
                    added_first = Some(folder);
                }
            }
        }
        if let Some(first_added) = added_first {
            let mut dropped = Vec::new();
            self.hosts.update(|all| {
                if all.len() > 1 {
                    all.retain(|host| {
                        let placeholder = host.elsewhere() && !host.has_host();
                        if placeholder {
                            dropped.push(*host);
                        }
                        !placeholder
                    });
                }
            });
            for host in dropped {
                host.end();
            }
            if untracked(|| !self.current().has_host()) {
                self.shown.set(first_added);
            }
        }
        let let_go: Vec<Host> = self
            .hosts
            .with_untracked(|all| all.iter().skip(1).copied().filter(|host| host.paired() == Some(false)).collect());
        for host in let_go {
            let name = host.host_name_kept().unwrap_or_else(|| tr("app.desk_hosts.a_computer"));
            self.remove(&host);
            self.current()
                .say(tr_args_string("app.desk_hosts.name_no_longer_shares_its_sessions_with", &[("name", &name)]));
        }
        if !self.own.get_untracked() {
            self.client_tsnet.sync_allowed_targets();
        }
    }

    /// Re-queries `Call::Computers` on every connected host and clears introduction retry backoff
    /// so newly paired or previously failed transitive peers are picked up immediately.
    pub(crate) fn refresh_computers(&self) {
        self.met.with(MeetTracker::reset_retries);
        for host in self.hosts.get_untracked() {
            if host.connected() {
                host.ask(Call::Computers {});
            }
        }
    }

    pub(super) fn meet(&self) {
        let now = Instant::now();
        let hosts = self.hosts.get_untracked();
        let own = self.own.get_untracked();
        let peer_slots: Vec<PeerReachSlot> = hosts
            .iter()
            .filter(|h| matches!(h.place(), Place::Elsewhere { .. }))
            .filter_map(|h| {
                let folder = h.place().home().clone();
                let connected = h.connected();
                let awaiting_vouch = !connected && icebow_link::awaiting_vouch(&folder);
                Some(PeerReachSlot { folder, host: h.host_id()?, connected, awaiting_vouch })
            })
            .collect();
        let any_peer_offline = peer_slots.iter().any(|peer| !peer.connected);
        let mut seen: Vec<HostId> = hosts.iter().filter_map(Host::host_id).collect();
        seen.extend(self.home.with(|home| icebow_link::own_host(home)));
        let mut scheduled_this_tick: HashSet<HostId> = HashSet::new();
        let mut reach_updates = Vec::new();
        for host in hosts {
            if !matches!(host.place(), Place::Elsewhere { .. }) {
                continue;
            }
            let connected = host.connected();
            let host_folder = host.place().home().clone();
            self.met.with(|met| met.on_host_connectivity(&host_folder, connected));
            if !connected {
                continue;
            }
            if self.met.with(|met| met.due_computers_refresh(&host_folder, any_peer_offline, now)) {
                host.ask(Call::Computers {});
            }
            let computers = host.computers();
            self.synced_peer_reach.with(|last_synced| {
                reach_updates.extend(stale_peer_reach_updates(&peer_slots, &computers, last_synced));
            });
            for computer in computers {
                let revouch_pending = !own
                    && peer_slots.iter().any(|peer| peer.host == computer.id && !peer.connected && peer.awaiting_vouch);
                if (seen.contains(&computer.id) && !revouch_pending) || scheduled_this_tick.contains(&computer.id) {
                    continue;
                }
                let first = self.met.with(|met| met.try_begin(&computer.id, now));
                let Some(first) = first else { continue };
                scheduled_this_tick.insert(computer.id.clone());
                self.introduce(host, computer, first && !revouch_pending);
            }
        }
        if !reach_updates.is_empty() {
            let hosts_to_nudge: Vec<Host> = reach_updates
                .iter()
                .filter_map(|(folder, _, _)| {
                    self.hosts.with_untracked(|all| all.iter().copied().find(|h| h.place().home() == folder))
                })
                .collect();
            self.owner.run(|| {
                drop(spawn(async move {
                    let _ = off_thread(move || {
                        for (folder, id, reach) in reach_updates {
                            icebow_link::keep_reach(&folder, &id, &reach);
                        }
                    })
                    .await;
                    for host in hosts_to_nudge {
                        if !host.connected() {
                            host.reconnect();
                        }
                    }
                }));
            });
        }
    }

    fn introduce(&self, via: Host, computer: Computer, first: bool) {
        let (desk, home, own, asker, called) =
            (*self, self.home.get(), self.own.get_untracked(), via.asker(), device_name());
        let vouches = via.host_name_kept().unwrap_or_else(|| tr("app.desk_hosts.the_computer_this_device_sees"));
        let target_id = computer.id.clone();
        let meets = async move {
            let name = computer.name.clone();
            let met = off_thread(move || icebow_client::introduce_via(&home, &asker, &computer, &called, own)).await;
            let (succeeded, pending) = match &met {
                Some(Ok(joined)) => (true, joined.pending),
                _ => (false, false),
            };
            desk.met.with(|tracker| tracker.finish(&target_id, succeeded, pending, Instant::now()));
            match met {
                Some(Ok(joined)) => {
                    desk.look_async().await;
                    if !joined.pending && first {
                        desk.current()
                            .say(tr_args_string("app.desk_hosts.this_device_now_sees_name_too", &[("name", &name)]));
                    }
                }
                Some(Err(why)) if first => desk.current().say(tr_args_string(
                    "app.desk_hosts.vouches_could_not_add_name_to_this_devic",
                    &[("vouches", &vouches), ("name", &name), ("why", &why)],
                )),
                _ => {}
            }
        };
        self.owner.run(|| drop(spawn(meets)));
    }

    fn remove(&self, host: &Host) {
        let folder = host.place().home().clone();
        if *self.first().place().home() == folder {
            return;
        }
        self.stage.forget_host(host);
        if self.pinned_machine.with_untracked(|p| p.as_ref() == Some(&folder)) {
            self.pinned_machine.set(None);
        }
        self.pinned_offline.with(|p| {
            if p.as_ref() == Some(&folder) {
                *p = None;
            }
        });
        if let Some(id) = host.host_id() {
            self.met.with(|met| met.forget(&id));
        }
        if let (Some(own), Some(screen)) = (self.own(), host.screen()) {
            own.command(Call::RemoveDevice { device: screen });
        }
        host.end();
        self.hosts.update(|all| all.retain(|kept| *kept.place().home() != folder));
        if self.home.with(|home| folder.starts_with(home.join("hosts"))) {
            let _ = std::fs::remove_dir_all(&folder);
        }
        if self.shown.get_untracked() == folder {
            self.shown.set(self.first().place().home().clone());
        }
    }

    pub(crate) fn forget(&self, host: &Host) {
        let folder = host.place().home().clone();
        self.stage.forget_host(host);
        if self.pinned_machine.with_untracked(|p| p.as_ref() == Some(&folder)) {
            self.pinned_machine.set(None);
        }
        self.pinned_offline.with(|p| {
            if p.as_ref() == Some(&folder) {
                *p = None;
            }
        });
        if *host == self.first() {
            host.unpair();
            if let Some(other) = self.hosts.get_untracked().into_iter().skip(1).find(|kept| kept.has_host()) {
                self.show(&other);
            }
        } else {
            self.remove(host);
        }
    }

    pub(crate) fn add(&self, code: &str, joined: impl FnOnce() + 'static) {
        let first = self.first();
        let own = self.own.get_untracked();
        if !own && !first.has_host() {
            self.show(&first);
            return first.try_code(code);
        }
        if self.pairing.get_untracked() {
            return;
        }
        let (desk, code, home, hosts, called) = (*self, code.trim().to_owned(), self.home.get(), own, device_name());
        self.pairing_error.set(None);
        self.pairing.set(true);
        let pairs = async move {
            let answer = off_thread(move || icebow_client::join(&home, &code, &called, hosts)).await;
            desk.pairing.set(false);
            match answer {
                Some(Ok(paired)) => {
                    desk.look();
                    if !hosts && !untracked(|| desk.current().connected()) {
                        desk.pinned_offline.replace(None);
                        desk.shown.set(paired.folder.clone());
                    }
                    let name = paired.name.unwrap_or_else(|| tr_string("app.desk_hosts.the_other_computer"));
                    let says = if hosts {
                        tr_args_string("app.desk_hosts.name_and_this_computer_now_see_each_othe", &[("name", &name)])
                    } else {
                        tr_args_string("app.desk_hosts.this_device_now_sees_name", &[("name", &name)])
                    };
                    desk.current().say(says);
                    joined();
                }
                Some(Err(why)) => {
                    desk.pairing_error.set(Some(why.clone()));
                    desk.current().say(why);
                }
                None => {
                    let why = tr_string("app.desk_hosts.that_computer_could_not_be_added");
                    desk.pairing_error.set(Some(why.clone()));
                    desk.current().say(why);
                }
            }
        };
        self.owner.run(|| drop(spawn(pairs)));
    }

    pub(crate) fn pairing(&self) -> bool {
        self.pairing.get() || (!self.own.get() && !self.first().has_host() && self.first().trying())
    }

    pub(crate) fn pairing_error(&self) -> Option<String> {
        self.pairing_error.get()
    }

    pub(crate) fn clear_pairing_error(&self) {
        if self.pairing_error.with_untracked(Option::is_some) {
            self.pairing_error.set(None);
        }
    }

    /// Opens a file on a paired remote `host` using the desktop's configured local IDE over SSH,
    /// falling back to a temporary local copy (when `fallback_text` is provided) or Icebow's
    /// in-app file viewer.
    pub(crate) fn open_remote_path(
        &self,
        host: Host,
        session: &SessionId,
        raw_path: &str,
        line: Option<u32>,
        fallback_text: Option<&str>,
    ) {
        if !host.elsewhere() || !is_desktop() {
            host.open_file(session, raw_path);
            return;
        }
        if IN_BROWSER {
            return self.stage.open_file_in_stage(host, session, raw_path);
        }
        let (path, parsed_line) = split_remote_target(raw_path);
        let line = line.or(parsed_line);
        let ssh = host.host_id().and_then(|id| self.prefs.ssh_host(&id.0));
        if let Some(ssh) = ssh
            && let Some(uri) = self.prefs.remote_editor_ssh_uri(&ssh, path, line)
        {
            drop(open_url(&uri));
            return;
        }
        if let Some(text) = fallback_text {
            let cache_root = self.home.with(|home| home.join("remote-cache"));
            let computer = host.computer_name().to_string();
            let path = path.to_owned();
            let text = text.to_owned();
            self.owner.run(|| {
                drop(spawn(async move {
                    match off_thread(move || write_local_copy(&cache_root, &computer, &path, &text)).await {
                        Some(Ok(local)) if crate::host::is_safe_os_open(&local) => drop(open_path(local)),
                        Some(Ok(_)) => {}
                        Some(Err(why)) => {
                            host.say(tr_args_string("app.desk_hosts.could_not_save_local_copy_why", &[("why", &why)]))
                        }
                        None => {}
                    }
                }));
            });
            return;
        }
        self.stage.open_file_in_stage(host, session, raw_path);
    }
}

fn split_remote_target(raw: &str) -> (&str, Option<u32>) {
    let trimmed = raw.trim();
    let trimmed = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    let (path, frag) = match trimmed.split_once('#') {
        Some((path, frag)) => (path, Some(frag)),
        None => (trimmed, None),
    };
    let line = frag.and_then(|frag| {
        let rest = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l'))?;
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u32>().ok().filter(|&n| n > 0)
    });
    (path, line)
}

fn write_local_copy(
    cache_root: &Path,
    computer: &str,
    remote_path: &str,
    text: &str,
) -> Result<PathBuf, std::io::Error> {
    let host_dir: String =
        computer.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).collect();
    let host_dir = if host_dir.is_empty() { "remote".to_owned() } else { host_dir };
    let name = remote_path.rsplit(['/', '\\']).find(|part| !part.is_empty()).unwrap_or("file.txt");
    let safe_name: String =
        name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect();
    let safe_name = if matches!(safe_name.as_str(), "" | "." | "..") { "file.txt".to_owned() } else { safe_name };
    let safe_name =
        if crate::host::is_safe_os_open(Path::new(&safe_name)) { safe_name } else { format!("{safe_name}.txt") };
    let dir = cache_root.join(host_dir);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(cache_root, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let target = dir.join(safe_name);
    std::fs::write(&target, text)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600));
    }
    Ok(target)
}

#[derive(Debug, Default)]
pub(super) struct MeetTracker {
    in_flight: HashSet<HostId>,
    attempts: HashMap<HostId, (Instant, u32)>,
    computers_asked: HashMap<PathBuf, Instant>,
    was_connected: HashMap<PathBuf, bool>,
}

pub(super) fn meet_retry_delay(failures: u32) -> Duration {
    if failures == 0 {
        return Duration::ZERO;
    }
    let shift = failures.saturating_sub(1).min(5);
    MEET_RETRY_INITIAL.saturating_mul(1u32 << shift).min(MEET_RETRY_MAX)
}

impl MeetTracker {
    pub(super) fn on_host_connectivity(&mut self, folder: &PathBuf, connected: bool) {
        let was = self.was_connected.insert(folder.clone(), connected).unwrap_or(false);
        if connected && !was {
            self.attempts.clear();
            self.computers_asked.remove(folder);
        }
    }

    pub(super) fn due_computers_refresh(&mut self, folder: &PathBuf, any_peer_offline: bool, now: Instant) -> bool {
        let interval = if any_peer_offline { COMPUTERS_REFRESH_OFFLINE } else { COMPUTERS_REFRESH_IDLE };
        match self.computers_asked.get_mut(folder) {
            Some(last) if now.saturating_duration_since(*last) >= interval => {
                *last = now;
                true
            }
            Some(_) => false,
            None => {
                self.computers_asked.insert(folder.clone(), now);
                false
            }
        }
    }

    /// Reserves an introduction attempt for `id`, returning `Some(is_first_attempt)` if eligible.
    pub(super) fn try_begin(&mut self, id: &HostId, now: Instant) -> Option<bool> {
        if self.in_flight.contains(id) {
            return None;
        }
        if let Some(&(at, failures)) = self.attempts.get(id)
            && now.saturating_duration_since(at) < meet_retry_delay(failures)
        {
            return None;
        }
        let first = !self.attempts.contains_key(id);
        self.in_flight.insert(id.clone());
        Some(first)
    }

    pub(super) fn finish(&mut self, id: &HostId, succeeded: bool, pending: bool, now: Instant) {
        self.in_flight.remove(id);
        if succeeded && !pending {
            self.attempts.remove(id);
        } else if succeeded && pending {
            // Re-vouch gently while the peer remains offline and `awaiting_vouch == true`.
            self.attempts.insert(id.clone(), (now, 2));
        } else {
            let next_failures = self.attempts.get(id).map_or(1, |&(_, prev)| prev.saturating_add(1));
            self.attempts.insert(id.clone(), (now, next_failures));
        }
    }

    fn forget(&mut self, id: &HostId) {
        self.in_flight.remove(id);
        self.attempts.remove(id);
    }

    fn reset_retries(&mut self) {
        self.attempts.clear();
        self.computers_asked.clear();
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PeerReachSlot {
    pub(super) folder: PathBuf,
    pub(super) host: HostId,
    pub(super) connected: bool,
    pub(super) awaiting_vouch: bool,
}

pub(super) fn stale_peer_reach_updates(
    peers: &[PeerReachSlot],
    computers: &[Computer],
    last_synced: &mut HashMap<HostId, Vec<String>>,
) -> Vec<(PathBuf, HostId, Vec<String>)> {
    let mut updates = Vec::new();
    for computer in computers {
        if computer.reach.is_empty() {
            continue;
        }
        let Some(peer) = peers.iter().find(|peer| peer.host == computer.id) else {
            continue;
        };
        if peer.connected {
            last_synced.remove(&computer.id);
            continue;
        }
        if last_synced.get(&computer.id) == Some(&computer.reach) {
            continue;
        }
        last_synced.insert(computer.id.clone(), computer.reach.clone());
        updates.push((peer.folder.clone(), computer.id.clone(), computer.reach.clone()));
    }
    updates
}
