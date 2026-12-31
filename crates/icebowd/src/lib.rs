mod agent;
mod attached;
mod errand;
mod files;
mod host;
mod http;
mod machine;
mod projects;
pub mod rex_mcp;
mod router;
mod serve;
mod store;
mod vouch;

pub(crate) use machine::time;

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Writes a timestamped host diagnostic line to stderr (captured in `host.log`).
pub fn log_line(message: fmt::Arguments<'_>) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    eprintln!("{} icebowd: {message}", time::utc_timestamp(secs));
}

#[macro_export]
macro_rules! host_log {
    ($($arg:tt)*) => {
        $crate::log_line(format_args!($($arg)*))
    };
}

use anyhow::Result;

pub use agent::{KnownAgent, Listing, profiles, serve_tools};
#[cfg(unix)]
pub use host::plugins::run_plugin_proxy_forward;
pub use host::{door_at, run_git_credential};
use machine::terminals::Terminals;
pub use machine::{
    editors::Editor,
    permissions::here as permissions,
    program::{Program, keep_own_bundle},
    screen::{
        helper_status as screen_service_status, install_helper as screen_service_install,
        run_helper as run_screen_helper, run_service as run_screen_service,
        uninstall_helper as screen_service_uninstall,
    },
    service::{start as keep_running, stop as stop_running},
};

/// Per-host runtime test overrides scoped to an [`icebowd::start`] instance and its worker
/// threads, allowing parallel integration tests to inject mock binaries and directories without
/// mutating process-wide environment variables or statics.
#[non_exhaustive]
#[derive(Debug, Clone, Default)]
pub struct HostOverrides {
    /// Overrides the `gh` executable path (`ICEBOW_GH`).
    pub gh: Option<PathBuf>,
    /// Passes `ICEBOW_FAKE_CI` directly to `gh` child processes.
    pub fake_ci: Option<String>,
    /// Overrides the external agent history search root (`ICEBOW_AGENT_HISTORY`).
    pub agent_history: Option<PathBuf>,
    /// Overrides the ADB server TCP port (`ANDROID_ADB_SERVER_PORT`).
    pub adb_server_port: Option<u16>,
    /// Disables OS plugin subprocess sandboxing (`ICEBOW_PLUGIN_SANDBOX=off`) for this host.
    pub plugin_sandbox_off: bool,
    /// Skips mutating process-wide `icebow_link::set_proxy` when this host loads or saves proxy settings.
    pub isolate_process_proxy: bool,
    /// Allows loopback `http://127.0.0.1` / `localhost` OAuth endpoints for local integration tests.
    pub allow_local_oauth: bool,
    /// Runs Node.js plugins on the computer's own Node.js, without downloading Icebow's.
    pub no_node_download: bool,
}

impl HostOverrides {
    /// Creates an empty override set.
    pub fn new() -> Self {
        Self::default()
    }
}

static HOST_OVERRIDES_BY_HOME: OnceLock<Mutex<HashMap<PathBuf, Arc<HostOverrides>>>> = OnceLock::new();

thread_local! {
    static CURRENT_HOST_OVERRIDES: RefCell<Option<Arc<HostOverrides>>> = const { RefCell::new(None) };
}

fn overrides_map() -> &'static Mutex<HashMap<PathBuf, Arc<HostOverrides>>> {
    HOST_OVERRIDES_BY_HOME.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Registers per-host runtime overrides for a host serving `home`.
pub fn set_host_overrides(home: &Path, overrides: HostOverrides) {
    overrides_map().lock().unwrap_or_else(|e| e.into_inner()).insert(home.to_path_buf(), Arc::new(overrides));
}

/// Clears any registered per-host runtime overrides for `home`.
pub fn clear_host_overrides(home: &Path) {
    overrides_map().lock().unwrap_or_else(|e| e.into_inner()).remove(home);
}

pub(crate) fn current_host_overrides() -> Option<Arc<HostOverrides>> {
    CURRENT_HOST_OVERRIDES.with(|slot| slot.borrow().clone())
}

pub(crate) fn install_host_overrides(overrides: Option<Arc<HostOverrides>>) {
    CURRENT_HOST_OVERRIDES.with(|slot| *slot.borrow_mut() = overrides);
}

#[derive(Debug, Clone)]
pub struct Config {
    pub home: PathBuf,
    pub pace: Duration,
    pub agent: Option<Vec<String>>,
    pub agents: Vec<KnownAgent>,
    pub editors: Vec<Editor>,
    /// The icebowd the host starts for an agent's Icebow tools and to find what the system allows.
    /// With none, agents have no Icebow tools and the host finds what is allowed by itself.
    pub tool: Option<Program>,
    pub link: bool,
    pub relays: Option<icebow_link::Relays>,
}

fn relays_of(named: Option<icebow_link::Relays>, host: &host::Host) -> icebow_link::Relays {
    let chosen = || host.relays().and_then(|chosen| icebow_link::Relays::named(&chosen).ok());
    named.or_else(chosen).unwrap_or(icebow_link::Relays::Public)
}

fn agent_of_this_run() -> Option<Vec<String>> {
    agent::command_line(&std::env::var("ICEBOW_AGENT").ok()?)
}

impl Config {
    pub fn of_this_user() -> Self {
        Self {
            home: icebow_link::home(),
            pace: Duration::from_millis(900),
            agent: agent_of_this_run(),
            agents: KnownAgent::known(),
            editors: Editor::found(),
            tool: Some(Program::Own),
            link: true,
            relays: std::env::var("ICEBOW_RELAY").ok().and_then(|named| icebow_link::Relays::named(&named).ok()),
        }
    }
}

#[cfg(unix)]
async fn asked_to_stop() -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let (mut interrupted, mut ended) = (signal(SignalKind::interrupt())?, signal(SignalKind::terminate())?);
    tokio::select! {
        _ = interrupted.recv() => {}
        _ = ended.recv() => {}
    }
    Ok(())
}

#[cfg(not(unix))]
async fn asked_to_stop() -> Result<()> {
    Ok(tokio::signal::ctrl_c().await?)
}

const LINK_RETRY_INITIAL: Duration = Duration::from_secs(1);
const LINK_RETRY_MAX: Duration = Duration::from_secs(30);
const LINK_HEALTH_INTERVAL: Duration = Duration::from_secs(30);
/// Health ticks between self-probes through the home relay while connections are active (4 x 30s = 2 min).
const RELAY_PROBE_TICKS: u32 = 4;
/// Health ticks between self-probes when no remote clients are connected (20 x 30s = 10 min).
const RELAY_PROBE_IDLE_TICKS: u32 = 20;
/// Consecutive failed self-probes before the link re-listens.
const RELAY_PROBE_FAILURES: u32 = 2;
/// Brief grace window after pushing an upcoming `Frame::Reach` on a reachability mode switch so
/// connected remote devices receive and persist the new address before the old listener closes.
const REACH_HANDOFF_WAIT: Duration = Duration::from_millis(750);
/// Hard cap on tearing down remote link listeners during `SIGTERM`/`SIGINT` shutdown so `icebowd`
/// exits well before launchd's 5s `exit timeout` and build scripts' `SIGKILL` fallback.
const SHUTDOWN_LINK_TIMEOUT: Duration = Duration::from_secs(2);
/// Hard cap on stopping built-in Tailscale and plugin subprocesses during daemon shutdown.
const SHUTDOWN_HOST_TIMEOUT: Duration = Duration::from_secs(2);

/// Counts consecutive failed self-probes; says whether the link should re-listen.
fn relay_probe_says_relisten(reached: Option<bool>, failures: &mut u32) -> bool {
    match reached {
        Some(true) => *failures = 0,
        Some(false) => *failures = failures.saturating_add(1),
        None => {}
    }
    if *failures >= RELAY_PROBE_FAILURES {
        *failures = 0;
        return true;
    }
    false
}

/// Dials this host through its own relay now and then, as a remote computer would, to catch a
/// relay session that still reports connected but no longer receives anything.
#[derive(Default)]
struct RelayProbe {
    running: Option<tokio::task::JoinHandle<Option<bool>>>,
    ticks: u32,
    failures: u32,
}

impl RelayProbe {
    /// Collects a finished probe and starts the next when due. Returns whether to re-listen.
    async fn on_tick(&mut self, linked: &icebow_link::Linked) -> bool {
        if self.running.as_ref().is_some_and(tokio::task::JoinHandle::is_finished)
            && let Some(done) = self.running.take()
        {
            let reached = done.await.ok().flatten();
            if reached == Some(false) {
                host_log!("link could not be reached through its own relay");
            }
            if relay_probe_says_relisten(reached, &mut self.failures) {
                self.reset();
                return true;
            }
        }
        self.ticks = self.ticks.saturating_add(1);
        let relayed = matches!(linked.relays(), icebow_link::Relays::Public | icebow_link::Relays::Own(_));
        let due_ticks = if linked.active_connections() > 0 || self.failures > 0 {
            RELAY_PROBE_TICKS
        } else {
            RELAY_PROBE_IDLE_TICKS
        };
        if self.running.is_none() && self.ticks >= due_ticks && relayed && linked.has_connected_relay() {
            self.ticks = 0;
            let linked = linked.clone();
            self.running = Some(tokio::spawn(async move { linked.reachable_through_relay().await }));
        }
        false
    }

    fn reset(&mut self) {
        if let Some(running) = self.running.take() {
            running.abort();
        }
        self.ticks = 0;
        self.failures = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrandedLinkAction {
    Healthy,
    NudgeNetwork,
    Relisten,
}

fn evaluate_link_health(
    relays: &icebow_link::Relays,
    has_connected_relay: bool,
    active_connections: usize,
    unrelayed_checks: &mut u32,
) -> StrandedLinkAction {
    if !matches!(relays, icebow_link::Relays::Public | icebow_link::Relays::Own(_)) || has_connected_relay {
        *unrelayed_checks = 0;
        return StrandedLinkAction::Healthy;
    }
    *unrelayed_checks = unrelayed_checks.saturating_add(1);
    if (*unrelayed_checks >= 2 && active_connections == 0) || *unrelayed_checks >= 4 {
        *unrelayed_checks = 0;
        StrandedLinkAction::Relisten
    } else {
        StrandedLinkAction::NudgeNetwork
    }
}

#[allow(clippy::large_enum_variant)]
enum InitialLink {
    Pending,
    Tried(Option<icebow_link::Listening>),
}

struct LinkSupervisor {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<()>,
}

impl LinkSupervisor {
    async fn close(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let abort = self.task.abort_handle();
        if tokio::time::timeout(SHUTDOWN_LINK_TIMEOUT, &mut self.task).await.is_err() {
            abort.abort();
        }
    }
}

fn next_link_retry_delay(previous: Option<Duration>) -> Duration {
    match previous {
        None => LINK_RETRY_INITIAL,
        Some(delay) => delay.saturating_mul(2).max(LINK_RETRY_INITIAL).min(LINK_RETRY_MAX),
    }
}

fn supervise_link(
    host: Arc<host::Host>,
    terminals: Arc<Terminals>,
    fixed_relays: Option<icebow_link::Relays>,
    initial: InitialLink,
) -> LinkSupervisor {
    let (stop, mut stopped) = tokio::sync::oneshot::channel();
    let changed = host.relays_changed();
    let task = tokio::spawn(async move {
        let (mut current, mut retry_delay) = match initial {
            InitialLink::Pending => (None, Some(Duration::ZERO)),
            InitialLink::Tried(Some(listening)) => (Some(listening), None),
            InitialLink::Tried(None) => (None, Some(LINK_RETRY_INITIAL)),
        };
        let mut unrelayed_checks = 0u32;
        let mut pending_peer_sync = false;
        let mut relay_probe = RelayProbe { ticks: RELAY_PROBE_TICKS - 1, ..RelayProbe::default() };
        let mut health_tick =
            tokio::time::interval_at(tokio::time::Instant::now() + LINK_HEALTH_INTERVAL, LINK_HEALTH_INTERVAL);
        health_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = &mut stopped => break,
                () = async {
                    match retry_delay {
                        Some(delay) => tokio::time::sleep(delay).await,
                        None => std::future::pending().await,
                    }
                }, if current.is_none() => {
                    let wanted = relays_of(fixed_relays.clone(), &host);
                    match serve::listen(host.clone(), terminals.clone(), &wanted).await {
                        Ok(listening) => {
                            let port_changed = listening.port_changed();
                            let bound_port = listening.port();
                            current = Some(listening);
                            retry_delay = None;
                            unrelayed_checks = 0;
                            if std::mem::take(&mut pending_peer_sync) || port_changed {
                                host.sync_reach_to_peers();
                            }
                            if port_changed && let Some(port) = bound_port {
                                host_log!("link port changed to {port}; syncing updated reach to peers");
                            }
                            host_log!(
                                "link listening with {}",
                                icebow_proto::ProxySettings::redact_url(wanted.name())
                            );
                        }
                        Err(why) => {
                            let next_delay = next_link_retry_delay(retry_delay.filter(|d| !d.is_zero()));
                            retry_delay = Some(next_delay);
                            host_log!(
                                "link could not listen with {} (retrying in {}s): {why:#}",
                                icebow_proto::ProxySettings::redact_url(wanted.name()),
                                next_delay.as_secs()
                            );
                        }
                    }
                }
                _ = health_tick.tick(), if current.is_some() => {
                    host.poll_tailscale();
                    let action = {
                        let Some(listening) = current.as_ref() else { continue };
                        let linked = listening.linked();
                        let action = evaluate_link_health(
                            linked.relays(),
                            linked.has_connected_relay(),
                            linked.active_connections(),
                            &mut unrelayed_checks,
                        );
                        if relay_probe.on_tick(&linked).await && action == StrandedLinkAction::Healthy {
                            StrandedLinkAction::Relisten
                        } else {
                            action
                        }
                    };
                    match action {
                        StrandedLinkAction::Healthy => {}
                        StrandedLinkAction::NudgeNetwork => {
                            if let Some(listening) = current.as_ref() {
                                listening.linked().network_change().await;
                            }
                        }
                        StrandedLinkAction::Relisten => {
                            relay_probe.reset();
                            let wanted = relays_of(fixed_relays.clone(), &host);
                            if let Some(previous) = current.take() {
                                host.unlinked();
                                previous.close().await;
                            }
                            match serve::listen(host.clone(), terminals.clone(), &wanted).await {
                                Ok(listening) => {
                                    let port_changed = listening.port_changed();
                                    let bound_port = listening.port();
                                    current = Some(listening);
                                    retry_delay = None;
                                    if port_changed {
                                        host.sync_reach_to_peers();
                                        if let Some(port) = bound_port {
                                            host_log!("link port changed to {port}; syncing updated reach to peers");
                                        }
                                    }
                                    host_log!(
                                        "link re-listening with {} after relay loss",
                                        icebow_proto::ProxySettings::redact_url(wanted.name())
                                    );
                                }
                                Err(why) => {
                                    retry_delay = Some(LINK_RETRY_INITIAL);
                                    host_log!(
                                        "link could not re-listen with {}: {why:#}",
                                        icebow_proto::ProxySettings::redact_url(wanted.name())
                                    );
                                }
                            }
                        }
                    }
                }
                () = changed.notified() => {
                    let next = relays_of(fixed_relays.clone(), &host);
                    let next_proxy = host.proxy();
                    if current
                        .as_ref()
                        .is_some_and(|listening| *listening.linked().relays() == next && *listening.linked().proxy() == next_proxy)
                    {
                        continue;
                    }
                    let relays_switched =
                        current.as_ref().is_some_and(|listening| *listening.linked().relays() != next);
                    if let Some(previous) = current.take() {
                        if relays_switched {
                            let (ts_ips, ts_dns, tsnet_entries) = if next == icebow_link::Relays::Tailscale {
                                host.tailscale_for_switch().await
                            } else {
                                (Vec::new(), None, Vec::new())
                            };
                            previous.linked().announce_reach_for_with_tsnet(
                                &next,
                                &ts_ips,
                                ts_dns.as_deref(),
                                &tsnet_entries,
                            );
                            if previous.linked().active_connections() > 0 {
                                tokio::time::sleep(REACH_HANDOFF_WAIT).await;
                            }
                            pending_peer_sync = true;
                        }
                        host.unlinked();
                        if next != icebow_link::Relays::Tailscale {
                            host.sync_tsnet_listener(&next);
                        }
                        previous.close().await;
                    }
                    unrelayed_checks = 0;
                    relay_probe.reset();
                    match serve::listen(host.clone(), terminals.clone(), &next).await {
                        Ok(listening) => {
                            let port_changed = listening.port_changed();
                            let bound_port = listening.port();
                            current = Some(listening);
                            retry_delay = None;
                            host.sync_tsnet_listener(&next);
                            if std::mem::take(&mut pending_peer_sync) || port_changed {
                                host.sync_reach_to_peers();
                            }
                            if port_changed && let Some(port) = bound_port {
                                host_log!("link port changed to {port}; syncing updated reach to peers");
                            }
                            host_log!(
                                "link re-listening with {} (proxy: {})",
                                icebow_proto::ProxySettings::redact_url(next.name()),
                                next_proxy.mode.as_str()
                            );
                        }
                        Err(why) => {
                            retry_delay = Some(LINK_RETRY_INITIAL);
                            host_log!(
                                "link could not re-listen with {}: {why:#}",
                                icebow_proto::ProxySettings::redact_url(next.name())
                            );
                        }
                    }
                }
            }
        }
        if let Some(listening) = current {
            host.unlinked();
            listening.close().await;
        }
    });
    LinkSupervisor { stop: Some(stop), task }
}

pub async fn serve(config: Config) -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    machine::service::raise_open_file_limit();
    // Hold `icebowd.lock` for the entire daemon lifetime — from before `Host::open` until after
    // `link.close()`, `host.shutdown()`, and PID cleanup — so a restarting daemon cannot race
    // with teardown or steal `icebowd.pid`, `icebowd.peer.sock`, `tsnet/owner.lock`, or SQLite.
    let local_lock = icebow_link::LocalLock::acquire(&config.home)?;
    let terminals = Arc::new(Terminals::default());
    let host = host::Host::open(
        &config.home,
        config.pace,
        config.agent,
        config.agents,
        config.editors,
        config.tool,
        terminals.clone(),
    )?;
    // Bind `icebowd.sock` / `icebowd.local` only after `Host::open` succeeds so readiness probes
    // never observe a listening socket before the host is ready to serve.
    let door = icebow_link::open_locally_locked(&config.home, icebow_link::Local::of_this_machine(), &local_lock)?;
    let pid_guard = machine::service::PidGuard::write(&config.home);
    host.begin(config.relays.clone());
    let link =
        config.link.then(|| supervise_link(host.clone(), terminals.clone(), config.relays, InitialLink::Pending));
    let served = tokio::select! {
        served = serve::accept(door, host.clone(), terminals.clone()) => served,
        () = serve::keep_open(host.clone(), terminals) => Ok(()),
        stopped = asked_to_stop() => stopped,
    };
    host.unlinked();
    if let Some(link) = link {
        let _ = tokio::time::timeout(SHUTDOWN_LINK_TIMEOUT, link.close()).await;
    }
    let _ = tokio::time::timeout(SHUTDOWN_HOST_TIMEOUT, host.shutdown()).await;
    drop(pid_guard);
    drop(local_lock);
    served
}

pub struct Running {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

pub fn start(config: Config) -> Result<Running> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let overrides = overrides_map().lock().unwrap_or_else(|e| e.into_inner()).get(&config.home).cloned();
    let local_lock = icebow_link::LocalLock::acquire(&config.home)?;
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let (ready, is_ready) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        install_host_overrides(overrides.clone());
        let mut runtime = if config.link {
            let mut several = tokio::runtime::Builder::new_multi_thread();
            several.worker_threads(2);
            several
        } else {
            tokio::runtime::Builder::new_current_thread()
        };
        if let Some(worker_overrides) = overrides.clone() {
            runtime.on_thread_start(move || {
                install_host_overrides(Some(worker_overrides.clone()));
            });
        }
        let runtime = runtime.enable_all().build().expect("a runtime");
        runtime.block_on(async move {
            let (agents, editors) = (config.agents, config.editors);
            let terminals = Arc::new(Terminals::default());
            let (home, tool) = (&config.home, config.tool);
            let opened = host::Host::open(home, config.pace, config.agent, agents, editors, tool, terminals.clone());
            let host = match opened {
                Ok(host) => host,
                Err(why) => {
                    let _ = ready.send(Err(why));
                    return;
                }
            };
            let door = match icebow_link::open_locally_locked(home, icebow_link::Local::of_this_machine(), &local_lock)
            {
                Ok(door) => door,
                Err(why) => {
                    let _ = ready.send(Err(why));
                    return;
                }
            };
            host.begin(config.relays.clone());
            let link = if config.link {
                let fixed_relays = config.relays.clone();
                let wanted_relays = relays_of(config.relays, &host);
                let initial = match serve::listen(host.clone(), terminals.clone(), &wanted_relays).await {
                    Ok(listening) => {
                        host.sync_tsnet_listener(&wanted_relays);
                        if listening.port_changed() {
                            host.sync_reach_to_peers();
                            if let Some(port) = listening.port() {
                                host_log!("link port changed to {port}; syncing updated reach to peers");
                            }
                        }
                        Some(listening)
                    }
                    Err(why) => {
                        host_log!("link could not listen: {why:#}");
                        None
                    }
                };
                Some(supervise_link(host.clone(), terminals.clone(), fixed_relays, InitialLink::Tried(initial)))
            } else {
                None
            };
            let _ = ready.send(Ok(()));
            tokio::select! {
                _ = serve::accept(door, host.clone(), terminals.clone()) => {}
                () = serve::keep_open(host.clone(), terminals) => {}
                _ = stopped => {}
            }
            host.unlinked();
            if let Some(link) = link {
                let _ = tokio::time::timeout(SHUTDOWN_LINK_TIMEOUT, link.close()).await;
            }
            let _ = tokio::time::timeout(SHUTDOWN_HOST_TIMEOUT, host.shutdown()).await;
            drop(local_lock);
        });
    });
    match is_ready.recv() {
        Ok(Ok(())) => Ok(Running { stop: Some(stop), thread: Some(thread) }),
        Ok(Err(why)) => {
            let _ = thread.join();
            Err(why)
        }
        Err(_) => {
            let _ = thread.join();
            anyhow::bail!("The host stopped before it could start.")
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        LINK_RETRY_INITIAL, LINK_RETRY_MAX, StrandedLinkAction, evaluate_link_health, next_link_retry_delay,
        relay_probe_says_relisten,
    };

    #[test]
    fn two_failed_relay_self_probes_in_a_row_relisten_and_unknown_results_change_nothing() {
        let mut failures = 0;
        assert!(!relay_probe_says_relisten(Some(false), &mut failures));
        assert!(!relay_probe_says_relisten(None, &mut failures));
        assert!(relay_probe_says_relisten(Some(false), &mut failures));
        assert_eq!(failures, 0);
        assert!(!relay_probe_says_relisten(Some(false), &mut failures));
        assert!(!relay_probe_says_relisten(Some(true), &mut failures));
        assert!(!relay_probe_says_relisten(Some(false), &mut failures));
    }

    #[test]
    fn link_retry_backoff_doubles_and_caps_at_thirty_seconds() {
        assert_eq!(next_link_retry_delay(None), LINK_RETRY_INITIAL);
        assert_eq!(next_link_retry_delay(Some(Duration::from_secs(1))), Duration::from_secs(2));
        assert_eq!(next_link_retry_delay(Some(Duration::from_secs(16))), LINK_RETRY_MAX);
        assert_eq!(next_link_retry_delay(Some(LINK_RETRY_MAX)), LINK_RETRY_MAX);
    }

    #[test]
    fn stranded_relay_health_nudges_first_then_relistens_only_when_idle() {
        let mut checks = 0;
        assert_eq!(
            evaluate_link_health(&icebow_link::Relays::Public, false, 0, &mut checks),
            StrandedLinkAction::NudgeNetwork
        );
        assert_eq!(checks, 1);
        // Active remote device connected: keep nudging instead of tearing down active connections.
        assert_eq!(
            evaluate_link_health(&icebow_link::Relays::Public, false, 1, &mut checks),
            StrandedLinkAction::NudgeNetwork
        );
        // Once idle on the second+ check with zero relays, re-listen to reset dead DNS/relay actors.
        assert_eq!(
            evaluate_link_health(&icebow_link::Relays::Public, false, 0, &mut checks),
            StrandedLinkAction::Relisten
        );
        assert_eq!(checks, 0);
        // Even with an active LAN device connected, remaining completely off relays for 4 checks
        // forces a re-listen so the host cannot stay permanently unreachable across networks.
        for expected in [
            StrandedLinkAction::NudgeNetwork,
            StrandedLinkAction::NudgeNetwork,
            StrandedLinkAction::NudgeNetwork,
            StrandedLinkAction::Relisten,
        ] {
            assert_eq!(evaluate_link_health(&icebow_link::Relays::Public, false, 1, &mut checks), expected);
        }
        assert_eq!(checks, 0);
        // Healthy or non-relay modes reset counter and take no action.
        checks = 1;
        assert_eq!(
            evaluate_link_health(&icebow_link::Relays::Public, true, 0, &mut checks),
            StrandedLinkAction::Healthy
        );
        assert_eq!(checks, 0);
        assert_eq!(
            evaluate_link_health(&icebow_link::Relays::Tailscale, false, 0, &mut checks),
            StrandedLinkAction::Healthy
        );
        assert_eq!(evaluate_link_health(&icebow_link::Relays::Off, false, 0, &mut checks), StrandedLinkAction::Healthy);
    }
}
