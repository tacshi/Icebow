mod agent;
mod attached;
mod errand;
mod files;
mod host;
mod http;
mod link;
mod machine;
mod permit;
mod projects;
mod router;
mod server;
mod store;
mod vouch;

use std::{
    fmt,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

/// Writes a timestamped host diagnostic line to stderr (captured in `host.log`).
pub fn log_line(message: fmt::Arguments<'_>) {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    eprintln!("{} altond: {message}", utc_timestamp(secs));
}

#[macro_export]
macro_rules! host_log {
    ($($arg:tt)*) => {
        $crate::log_line(format_args!($($arg)*))
    };
}

fn utc_timestamp(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil_from_days algorithm (proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

use anyhow::Result;

pub use agent::{KnownAgent, Listing, profiles, serve_tools};
pub use host::setup::roles;
use machine::terminals::Terminals;
pub use machine::{
    editors::Editor,
    permissions::here as permissions,
    program::{Program, keep_own_bundle},
    service::{start as keep_running, stop as stop_running},
};

#[derive(Debug, Clone)]
pub struct Config {
    pub home: PathBuf,
    pub pace: Duration,
    pub agent: Option<Vec<String>>,
    pub agents: Vec<KnownAgent>,
    pub editors: Vec<Editor>,
    /// The altond the host starts for an agent's Alton tools and to find what the system allows.
    /// With none, agents have no Alton tools and the host finds what is allowed by itself.
    pub tool: Option<Program>,
    pub link: bool,
    pub relays: Option<alton_link::Relays>,
}

fn relays_of(named: Option<alton_link::Relays>, host: &host::Host) -> alton_link::Relays {
    let chosen = || host.relays().and_then(|chosen| alton_link::Relays::named(&chosen).ok());
    named.or_else(chosen).unwrap_or(alton_link::Relays::Public)
}

fn agent_of_this_run() -> Option<Vec<String>> {
    agent::command_line(&std::env::var("ALTON_AGENT").ok()?)
}

impl Config {
    pub fn of_this_user() -> Self {
        Self {
            home: alton_link::home(),
            pace: Duration::from_millis(900),
            agent: agent_of_this_run(),
            agents: KnownAgent::known(),
            editors: Editor::found(),
            tool: Some(Program::Own),
            link: true,
            relays: std::env::var("ALTON_RELAY").ok().and_then(|named| alton_link::Relays::named(&named).ok()),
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
/// Health ticks between self-probes through the home relay (4 x 30s = every 2 minutes).
const RELAY_PROBE_TICKS: u32 = 4;
/// Consecutive failed self-probes before the link re-listens.
const RELAY_PROBE_FAILURES: u32 = 2;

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
    async fn on_tick(&mut self, linked: &alton_link::Linked) -> bool {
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
        let relayed = matches!(linked.relays(), alton_link::Relays::Public | alton_link::Relays::Own(_));
        if self.running.is_none() && self.ticks >= RELAY_PROBE_TICKS && relayed && linked.has_connected_relay() {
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
    relays: &alton_link::Relays,
    has_connected_relay: bool,
    active_connections: usize,
    unrelayed_checks: &mut u32,
) -> StrandedLinkAction {
    if !matches!(relays, alton_link::Relays::Public | alton_link::Relays::Own(_)) || has_connected_relay {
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
    Tried(Option<alton_link::Listening>),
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
        let _ = self.task.await;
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
    fixed_relays: Option<alton_link::Relays>,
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
                    match link::listen(host.clone(), terminals.clone(), &wanted).await {
                        Ok(listening) => {
                            current = Some(listening);
                            retry_delay = None;
                            unrelayed_checks = 0;
                            host_log!(
                                "link listening with {}",
                                alton_proto::ProxySettings::redact_url(wanted.name())
                            );
                        }
                        Err(why) => {
                            let next_delay = next_link_retry_delay(retry_delay.filter(|d| !d.is_zero()));
                            retry_delay = Some(next_delay);
                            host_log!(
                                "link could not listen with {} (retrying in {}s): {why:#}",
                                alton_proto::ProxySettings::redact_url(wanted.name()),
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
                                previous.close().await;
                            }
                            match link::listen(host.clone(), terminals.clone(), &wanted).await {
                                Ok(listening) => {
                                    current = Some(listening);
                                    retry_delay = None;
                                    host_log!(
                                        "link re-listening with {} after relay loss",
                                        alton_proto::ProxySettings::redact_url(wanted.name())
                                    );
                                }
                                Err(why) => {
                                    retry_delay = Some(LINK_RETRY_INITIAL);
                                    host_log!(
                                        "link could not re-listen with {}: {why:#}",
                                        alton_proto::ProxySettings::redact_url(wanted.name())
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
                    if let Some(previous) = current.take() {
                        previous.close().await;
                    }
                    unrelayed_checks = 0;
                    relay_probe.reset();
                    match link::listen(host.clone(), terminals.clone(), &next).await {
                        Ok(listening) => {
                            current = Some(listening);
                            retry_delay = None;
                            host_log!(
                                "link re-listening with {} (proxy: {})",
                                alton_proto::ProxySettings::redact_url(next.name()),
                                next_proxy.mode.as_str()
                            );
                        }
                        Err(why) => {
                            retry_delay = Some(LINK_RETRY_INITIAL);
                            host_log!(
                                "link could not re-listen with {}: {why:#}",
                                alton_proto::ProxySettings::redact_url(next.name())
                            );
                        }
                    }
                }
            }
        }
        if let Some(listening) = current {
            listening.close().await;
        }
    });
    LinkSupervisor { stop: Some(stop), task }
}

pub async fn serve(config: Config) -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    machine::service::raise_open_file_limit();
    let door = alton_link::open_locally(&config.home, alton_link::Local::of_this_machine())?;
    machine::service::write_pid(&config.home);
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
    host.begin();
    let link =
        config.link.then(|| supervise_link(host.clone(), terminals.clone(), config.relays, InitialLink::Pending));
    let served = tokio::select! {
        served = server::accept(door, host.clone(), terminals) => served,
        stopped = asked_to_stop() => stopped,
    };
    host.shutdown().await;
    if let Some(link) = link {
        link.close().await;
    }
    machine::service::remove_pid(&config.home);
    served
}

pub struct Running {
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

pub fn start(config: Config) -> Result<Running> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let door = alton_link::open_locally(&config.home, alton_link::Local::of_this_machine())?;
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let (ready, is_ready) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let mut runtime = if config.link {
            let mut several = tokio::runtime::Builder::new_multi_thread();
            several.worker_threads(2);
            several
        } else {
            tokio::runtime::Builder::new_current_thread()
        };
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
            host.begin();
            let link = if config.link {
                let fixed_relays = config.relays.clone();
                let initial =
                    match link::listen(host.clone(), terminals.clone(), &relays_of(config.relays, &host)).await {
                        Ok(listening) => Some(listening),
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
                _ = server::accept(door, host.clone(), terminals) => {}
                _ = stopped => {}
            }
            host.shutdown().await;
            if let Some(link) = link {
                link.close().await;
            }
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
        relay_probe_says_relisten, utc_timestamp,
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
    fn utc_timestamp_formats_known_instants() {
        assert_eq!(utc_timestamp(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_timestamp(1_709_251_199), "2024-02-29T23:59:59Z");
        assert_eq!(utc_timestamp(1_709_251_200), "2024-03-01T00:00:00Z");
        assert_eq!(utc_timestamp(1_796_329_978), "2026-12-03T20:32:58Z");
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
            evaluate_link_health(&alton_link::Relays::Public, false, 0, &mut checks),
            StrandedLinkAction::NudgeNetwork
        );
        assert_eq!(checks, 1);
        // Active remote device connected: keep nudging instead of tearing down active connections.
        assert_eq!(
            evaluate_link_health(&alton_link::Relays::Public, false, 1, &mut checks),
            StrandedLinkAction::NudgeNetwork
        );
        // Once idle on the second+ check with zero relays, re-listen to reset dead DNS/relay actors.
        assert_eq!(
            evaluate_link_health(&alton_link::Relays::Public, false, 0, &mut checks),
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
            assert_eq!(evaluate_link_health(&alton_link::Relays::Public, false, 1, &mut checks), expected);
        }
        assert_eq!(checks, 0);
        // Healthy or non-relay modes reset counter and take no action.
        checks = 1;
        assert_eq!(
            evaluate_link_health(&alton_link::Relays::Public, true, 0, &mut checks),
            StrandedLinkAction::Healthy
        );
        assert_eq!(checks, 0);
        assert_eq!(
            evaluate_link_health(&alton_link::Relays::Tailscale, false, 0, &mut checks),
            StrandedLinkAction::Healthy
        );
        assert_eq!(evaluate_link_health(&alton_link::Relays::Off, false, 0, &mut checks), StrandedLinkAction::Healthy);
    }
}
