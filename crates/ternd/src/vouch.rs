use std::path::Path;

use anyhow::{Result, anyhow};
use serde_json::Value;
use tern_proto::{Call, DeviceId, HostId};

pub(crate) fn computer_screened_by(home: &Path, screen: &DeviceId) -> Option<HostId> {
    tern_link::others(home)
        .into_iter()
        .find(|folder| tern_link::screen_of(folder).as_ref() == Some(screen))
        .and_then(|folder| tern_link::host_of(&folder))
}

pub(crate) async fn ask(home: &Path, computer: &HostId, name: String, call: Call) -> Result<Value> {
    let there = tern_client::Host::Linked { home: tern_link::other(home, computer), code: None, name };
    tokio::task::spawn_blocking(move || tern_client::ask(&there, call)).await?.map_err(|why| anyhow!(why))
}
