//! What the `tsnet` node says of itself and its tailnet, in the words of `tailscale-bridge`.

use icebow_proto::{EmbeddedTailscaleState, EmbeddedTailscaleStatus};
use serde::Deserialize;

/// There it is "" that is not known.
fn said(text: String) -> Option<String> {
    Some(text).filter(|text| !text.is_empty())
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub(super) struct RawStatus {
    state: String,
    auth_url: String,
    ips: Vec<String>,
    dns_name: String,
    tailnet_name: String,
    hostname: String,
    control_url: String,
    error: String,
}

impl RawStatus {
    pub(super) fn state(&self) -> EmbeddedTailscaleState {
        EmbeddedTailscaleState::parse(&self.state)
    }

    pub(super) fn into_proto(self, enabled: bool) -> EmbeddedTailscaleStatus {
        EmbeddedTailscaleStatus {
            available: true,
            enabled,
            state: self.state(),
            auth_url: said(self.auth_url),
            ips: self.ips,
            dns_name: said(self.dns_name),
            tailnet_name: said(self.tailnet_name),
            hostname: said(self.hostname),
            control_url: said(self.control_url),
            error: said(self.error),
        }
    }
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(super) struct RawPeer {
    hostname: String,
    dns_name: String,
    ips: Vec<String>,
    os: String,
    online: bool,
}

#[cfg(not(any(target_os = "ios", target_os = "android")))]
impl RawPeer {
    pub(super) fn into_proto(self) -> icebow_proto::TailscalePeer {
        icebow_proto::TailscalePeer {
            hostname: self.hostname,
            dns_name: said(self.dns_name),
            ips: self.ips,
            os: said(self.os),
            online: self.online,
        }
    }
}
