//! How long the client waits: for a host to say hello, for one gone quiet, and before it tries again.
//! A host on this computer answers sooner than one across a network, and a phone in a pocket is in
//! less of a hurry than one in use.

use std::time::Duration;

use super::Host;

const RETRY: Duration = Duration::from_millis(1000);
const RETRY_MAX_FOREGROUND: Duration = Duration::from_secs(30);
const RETRY_BACKGROUND: Duration = Duration::from_secs(10);
const RETRY_MAX_BACKGROUND: Duration = Duration::from_secs(120);
const HELLO_TIMEOUT: Duration = Duration::from_secs(15);
const LOCAL_HELLO_TIMEOUT: Duration = Duration::from_secs(5);
const SUBSCRIBE_IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const LOCAL_SUBSCRIBE_IDLE_TIMEOUT: Duration = Duration::from_secs(12);
const KEEPALIVE_IDLE: Duration = Duration::from_secs(45);
const KEEPALIVE_IDLE_BACKGROUND: Duration = Duration::from_secs(180);
const LOCAL_KEEPALIVE_IDLE: Duration = Duration::from_secs(300);
const KEEPALIVE_RESPONSE: Duration = Duration::from_secs(10);
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) const SLEEP_JUMP_THRESHOLD: Duration = Duration::from_secs(5);
const WATCHDOG_POLL: Duration = Duration::from_millis(100);
/// How long a host has to say something once it is asked whether it is still there, when this
/// device was away.
pub(super) const ANSWERS: Duration = Duration::from_secs(6);

pub(super) fn retry_backoff(consecutive_failures: u32, background: bool) -> Duration {
    let (base, cap) = if background { (RETRY_BACKGROUND, RETRY_MAX_BACKGROUND) } else { (RETRY, RETRY_MAX_FOREGROUND) };
    let shift = consecutive_failures.saturating_sub(1).min(6);
    base.saturating_mul(1u32 << shift).min(cap)
}

pub(super) fn wall_now_ms() -> u64 {
    web_time::SystemTime::now()
        .duration_since(web_time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

/// How long each part of a connection is waited for. A page has no clock to turn, and its host says
/// hello before anything else, so it takes only some of these.
#[derive(Clone, Copy)]
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(super) struct WatchdogConfig {
    pub(super) hello_timeout: Duration,
    pub(super) subscribe_idle_timeout: Duration,
    pub(super) keepalive_idle: Duration,
    pub(super) keepalive_response: Duration,
    pub(super) poll_interval: Duration,
    pub(super) wall_now_ms: fn() -> u64,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            hello_timeout: HELLO_TIMEOUT,
            subscribe_idle_timeout: SUBSCRIBE_IDLE_TIMEOUT,
            keepalive_idle: KEEPALIVE_IDLE,
            keepalive_response: KEEPALIVE_RESPONSE,
            poll_interval: WATCHDOG_POLL,
            wall_now_ms,
        }
    }
}

impl WatchdogConfig {
    /// How long a connection may say nothing until its host is asked whether it is still there: longer
    /// while the app is out of sight, where each asking costs a phone some of its battery.
    pub(super) fn quiet(&self, local: bool, background: bool) -> Duration {
        if !local && background { self.keepalive_idle.max(KEEPALIVE_IDLE_BACKGROUND) } else { self.keepalive_idle }
    }

    pub(super) fn for_host(host: &Host) -> Self {
        match host {
            Host::Here(_) => Self {
                hello_timeout: LOCAL_HELLO_TIMEOUT,
                subscribe_idle_timeout: LOCAL_SUBSCRIBE_IDLE_TIMEOUT,
                keepalive_idle: LOCAL_KEEPALIVE_IDLE,
                ..Self::default()
            },
            Host::Linked { .. } => Self::default(),
        }
    }
}

/// A connection that is not told when its other end is gone, as a page's: once it was quiet for long
/// its host is asked whether it is still there, and one that says nothing to that either is gone.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub(super) struct Watched {
    heard_ms: u64,
    asked: bool,
}

/// What follows a rest.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Rested {
    /// Something came meanwhile: rest for this long again.
    Wait(Duration),
    /// Ask the host, and give it this long.
    Ask(Duration),
    Gone,
}

#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
impl Watched {
    pub(super) fn since(now_ms: u64) -> Self {
        Self { heard_ms: now_ms, asked: false }
    }

    /// Something came from the host.
    pub(super) fn heard(&mut self, now_ms: u64) {
        (self.heard_ms, self.asked) = (now_ms, false);
    }

    /// The host was asked before its time, as when this device woke.
    pub(super) fn asked(&mut self) {
        self.asked = true;
    }

    /// What to do at `now_ms`, when the rest is over, for a host that may be `quiet` and has `answer`
    /// to say something once asked. A clock that was away with a sleeping device says so here.
    pub(super) fn rested(&mut self, now_ms: u64, quiet: Duration, answer: Duration) -> Rested {
        if self.asked {
            return Rested::Gone;
        }
        let silent = Duration::from_millis(now_ms.saturating_sub(self.heard_ms));
        if silent < quiet {
            return Rested::Wait(quiet - silent);
        }
        self.asked = true;
        Rested::Ask(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUIET: Duration = Duration::from_secs(45);
    const ANSWER: Duration = Duration::from_secs(10);

    #[test]
    fn a_host_that_went_quiet_is_asked_and_one_that_says_nothing_is_gone() {
        let mut watched = Watched::since(1_000);
        watched.heard(21_000);
        // The rest began before the last word came: only what is left of it is waited for.
        assert_eq!(watched.rested(46_000, QUIET, ANSWER), Rested::Wait(Duration::from_secs(20)));
        assert_eq!(watched.rested(66_000, QUIET, ANSWER), Rested::Ask(ANSWER));
        assert_eq!(watched.rested(76_000, QUIET, ANSWER), Rested::Gone);
    }

    #[test]
    fn a_host_that_answers_is_watched_anew() {
        let mut watched = Watched::since(0);
        assert_eq!(watched.rested(45_000, QUIET, ANSWER), Rested::Ask(ANSWER));
        watched.heard(46_000);
        assert_eq!(watched.rested(55_000, QUIET, ANSWER), Rested::Wait(Duration::from_secs(36)));
        // Asked as the device woke, it has no longer than any other to say something.
        watched.asked();
        assert_eq!(watched.rested(61_000, QUIET, ANSWER), Rested::Gone);
    }

    #[test]
    fn a_device_that_slept_asks_as_it_wakes_and_a_clock_set_back_waits() {
        let mut watched = Watched::since(10_000);
        assert_eq!(watched.rested(3_600_000, QUIET, ANSWER), Rested::Ask(ANSWER));
        let mut watched = Watched::since(10_000);
        assert_eq!(watched.rested(5_000, QUIET, ANSWER), Rested::Wait(QUIET));
    }

    #[test]
    fn an_app_out_of_sight_asks_a_host_elsewhere_less_often() {
        let config = WatchdogConfig::default();
        assert_eq!(config.quiet(false, false), KEEPALIVE_IDLE);
        assert_eq!(config.quiet(false, true), KEEPALIVE_IDLE_BACKGROUND);
        assert_eq!(
            WatchdogConfig { keepalive_idle: LOCAL_KEEPALIVE_IDLE, ..config }.quiet(true, true),
            LOCAL_KEEPALIVE_IDLE
        );
    }
}
