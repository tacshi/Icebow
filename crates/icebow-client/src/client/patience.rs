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
pub(super) const KEEPALIVE_IDLE_BACKGROUND: Duration = Duration::from_secs(180);
const LOCAL_KEEPALIVE_IDLE: Duration = Duration::from_secs(300);
const KEEPALIVE_RESPONSE: Duration = Duration::from_secs(10);
pub(super) const SLEEP_JUMP_THRESHOLD: Duration = Duration::from_secs(5);
const WATCHDOG_POLL: Duration = Duration::from_millis(100);

pub(super) fn retry_backoff(consecutive_failures: u32, background: bool) -> Duration {
    let (base, cap) = if background { (RETRY_BACKGROUND, RETRY_MAX_BACKGROUND) } else { (RETRY, RETRY_MAX_FOREGROUND) };
    let shift = consecutive_failures.saturating_sub(1).min(6);
    base.saturating_mul(1u32 << shift).min(cap)
}

pub(super) fn wall_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u64::MAX as u128) as u64)
}

#[derive(Clone, Copy)]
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
