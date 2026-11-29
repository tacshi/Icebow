//! One pairing, every computer (`docs/across-hosts.md`, "One pairing"). A device a host trusts
//! is vouched for at the other computers that host is paired with, so a phone paired with one
//! of a person's computers comes to see them all; and once the host no longer trusts it, they
//! are told so. What a host keeps of this, and when it asks, is the host's; this is how it
//! knows another computer, and reaches it.

use std::path::Path;

use anyhow::{Result, anyhow};
use serde_json::Value;
use tern_proto::{Call, DeviceId, HostId};

/// Which of the computers this host is paired with has `screen` as its own screen here: only
/// that computer's screen vouches for a device, or takes it back.
pub(crate) fn computer_screened_by(home: &Path, screen: &DeviceId) -> Option<HostId> {
    tern_link::others(home)
        .into_iter()
        .find(|folder| tern_link::screen_of(folder).as_ref() == Some(screen))
        .and_then(|folder| tern_link::host_of(&folder))
}

/// Asks `computer`, one this host is paired with, for one thing, as this computer's own screen
/// does there: the host and its screen are one computer to a person. `name` is what this host
/// calls itself.
pub(crate) async fn ask(home: &Path, computer: &HostId, name: String, call: Call) -> Result<Value> {
    let there = tern_client::Host::Linked { home: tern_link::other(home, computer), code: None, name };
    tokio::task::spawn_blocking(move || tern_client::ask(&there, call)).await?.map_err(|why| anyhow!(why))
}
