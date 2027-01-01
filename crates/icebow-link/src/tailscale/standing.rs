//! How built-in Tailscale does, as everyone who shows it is told, and the config that it goes by.

use std::sync::{Mutex, MutexGuard};

use icebow_proto::{EmbeddedTailscaleState, EmbeddedTailscaleStatus};
use tokio::sync::watch;

use super::raw::RawStatus;
use crate::TsnetConfig;

pub(super) struct Standing {
    /// Whether this build, or this computer, has it.
    available: fn() -> bool,
    config: Mutex<TsnetConfig>,
    told: watch::Sender<EmbeddedTailscaleStatus>,
}

impl Standing {
    pub(super) fn new(available: fn() -> bool) -> Self {
        let now = EmbeddedTailscaleStatus { available: available(), ..EmbeddedTailscaleStatus::default() };
        Self { available, config: Mutex::default(), told: watch::Sender::new(now) }
    }

    fn lock(&self) -> MutexGuard<'_, TsnetConfig> {
        self.config.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn config(&self) -> TsnetConfig {
        self.lock().clone()
    }

    pub(super) fn now(&self) -> EmbeddedTailscaleStatus {
        EmbeddedTailscaleStatus { available: (self.available)(), ..self.told.borrow().clone() }
    }

    pub(super) fn watch(&self) -> watch::Receiver<EmbeddedTailscaleStatus> {
        self.told.subscribe()
    }

    /// Takes `config` for the one that it would start by.
    pub(super) fn seed(&self, config: TsnetConfig) {
        *self.lock() = config.clone();
        self.told.send_modify(|now| {
            if now.state == EmbeddedTailscaleState::Off {
                (now.hostname, now.control_url) = (config.hostname, config.control_url);
            }
        });
    }

    /// Takes `config` for the one that it starts by now.
    pub(super) fn starts_by(&self, config: &TsnetConfig) {
        *self.lock() = config.clone();
    }

    pub(super) fn starts_as(&self, hostname: &str) {
        self.tell(EmbeddedTailscaleState::Starting, Some(hostname), None);
    }

    /// `hostname` is what it was to be called, where that is known.
    pub(super) fn failed(&self, hostname: Option<&str>, why: String) {
        self.tell(EmbeddedTailscaleState::Error, hostname, Some(why));
    }

    /// Passes on what the node says.
    pub(super) fn says(&self, raw: RawStatus) {
        let enabled = self.lock().enabled;
        self.told.send_replace(raw.into_proto(enabled));
    }

    /// It is to be off, so that what the node says from now on is no longer of one that is on.
    pub(super) fn disable(&self) {
        self.lock().enabled = false;
    }

    /// It stopped, and would start again by the same config.
    pub(super) fn stopped(&self) {
        self.disable();
        self.tell(EmbeddedTailscaleState::Off, None, None);
    }

    /// It stopped, and is to know nothing of how it was set up.
    pub(super) fn logged_out(&self) {
        *self.lock() = TsnetConfig::default();
        self.tell(EmbeddedTailscaleState::Off, None, None);
    }

    fn tell(&self, state: EmbeddedTailscaleState, hostname: Option<&str>, error: Option<String>) {
        let TsnetConfig { enabled, hostname: wished, control_url } = self.config();
        self.told.send_replace(EmbeddedTailscaleStatus {
            available: (self.available)(),
            enabled,
            state,
            hostname: hostname.map(str::to_owned).or(wished),
            control_url,
            error,
            ..EmbeddedTailscaleStatus::default()
        });
    }
}
