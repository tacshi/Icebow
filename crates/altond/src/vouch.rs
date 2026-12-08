use std::path::Path;

use alton_proto::{Call, DeviceId, HostId};
use anyhow::{Result, anyhow};
use serde_json::Value;

pub(crate) fn computer_screened_by(home: &Path, screen: &DeviceId) -> Option<HostId> {
    alton_link::others(home).into_iter().find_map(|folder| {
        let host = alton_link::host_of(&folder)?;
        if alton_link::screen_of(&folder).as_ref() == Some(screen)
            || (!alton_link::awaiting_vouch(&folder) && host.0 == screen.0)
        {
            Some(host)
        } else {
            None
        }
    })
}

pub(crate) async fn ask(home: &Path, computer: &HostId, name: String, call: Call) -> Result<Value> {
    let there = alton_client::Host::Linked { home: alton_link::other(home, computer), code: None, name };
    tokio::task::spawn_blocking(move || alton_client::ask(&there, call)).await?.map_err(|why| anyhow!(why))
}

pub(crate) async fn deliver(
    home: &Path,
    computer: &HostId,
    name: String,
    call: Call,
) -> Result<alton_client::Delivered> {
    let there = alton_client::Host::Linked { home: alton_link::other(home, computer), code: None, name };
    Ok(tokio::task::spawn_blocking(move || alton_client::deliver(&there, call)).await?)
}
