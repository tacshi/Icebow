use std::path::Path;

use anyhow::{Result, anyhow};
use gannet_proto::{Call, DeviceId, HostId};
use serde_json::Value;

pub(crate) fn computer_screened_by(home: &Path, screen: &DeviceId) -> Option<HostId> {
    gannet_link::others(home)
        .into_iter()
        .find(|folder| gannet_link::screen_of(folder).as_ref() == Some(screen))
        .and_then(|folder| gannet_link::host_of(&folder))
}

pub(crate) async fn ask(home: &Path, computer: &HostId, name: String, call: Call) -> Result<Value> {
    let there = gannet_client::Host::Linked { home: gannet_link::other(home, computer), code: None, name };
    tokio::task::spawn_blocking(move || gannet_client::ask(&there, call)).await?.map_err(|why| anyhow!(why))
}
