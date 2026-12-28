//! What the link is spoken of with, the same in a program and in a page of a browser.

use icebow_proto::{ProxyMode, ProxySettings};
use serde::{Deserialize, Serialize};

mod code;
mod ticket;

pub use self::{
    code::Code,
    ticket::{Given, NotACode, Ticket},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    Local,
    Tailscale,
    Direct,
    Relay,
}

impl Transport {
    pub const fn label(self) -> &'static str {
        match self {
            Transport::Local => "Same network",
            Transport::Tailscale => "Tailscale",
            Transport::Direct => "Direct",
            Transport::Relay => "Relay",
        }
    }
}

/// Result of testing connectivity and token authentication against a custom relay URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RelayProbe {
    pub url: String,
    pub latency_ms: u64,
}

/// Result of checking whether a loopback TCP port is listening on a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortProbe {
    /// A server accepted a loopback TCP connection on the port.
    Open,
    /// Nothing answered on loopback for the port.
    Closed,
    /// The paired host refuses tunneling to the port (e.g. "Allow localhost previews" is off).
    Denied,
    /// The paired host is disconnected, timed out, or runs an older daemon without `Open::Probe`.
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialError {
    Unpaired,
    Unreachable,
    Device(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairError {
    NoneNearby,
    NotAllowed,
    PassedOver(String),
    Unreachable,
    NothingOffered,
    NotFromHere,
    Wrong { left: u8 },
    Device(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub code: Code,
    pub long: Ticket,
}

/// Detected system/environment proxy configuration.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemProxy {
    pub http: Option<String>,
    pub https: Option<String>,
    pub all: Option<String>,
    pub no_proxy: Option<String>,
}

impl SystemProxy {
    pub fn is_empty(&self) -> bool {
        self.http.is_none() && self.https.is_none() && self.all.is_none()
    }

    /// Best human-readable proxy URL (credentials redacted) for status display.
    pub fn primary_display(&self) -> Option<String> {
        let raw = self.https.as_deref().or(self.http.as_deref()).or(self.all.as_deref())?;
        Some(ProxySettings::redact_url(raw))
    }
}

/// Environment mutations to apply when spawning a network-using child process.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SubprocessProxyEnv {
    pub mode: ProxyMode,
    pub remove: Vec<&'static str>,
    pub set: Vec<(&'static str, String)>,
}

/// Persisted built-in Tailscale configuration stored at `<ICEBOW_HOME>/tsnet/config.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TsnetConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control_url: Option<String>,
}
