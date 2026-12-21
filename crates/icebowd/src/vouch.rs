use std::{path::Path, time::Duration};

use anyhow::{Result, anyhow};
use icebow_proto::{Call, DeviceId, HostId};
use serde_json::Value;

pub(crate) fn computer_screened_by(home: &Path, screen: &DeviceId) -> Option<HostId> {
    icebow_link::others(home).into_iter().find_map(|folder| {
        let host = icebow_link::host_of(&folder)?;
        if icebow_link::screen_of(&folder).as_ref() == Some(screen)
            || (!icebow_link::awaiting_vouch(&folder) && host.0 == screen.0)
        {
            Some(host)
        } else {
            None
        }
    })
}

pub(crate) async fn ask(home: &Path, computer: &HostId, name: String, call: Call) -> Result<Value> {
    let there = icebow_client::Host::Linked { home: icebow_link::other(home, computer), code: None, name };
    tokio::task::spawn_blocking(move || icebow_client::ask(&there, call)).await?.map_err(|why| anyhow!(why))
}

pub(crate) async fn ask_timeout(
    home: &Path,
    computer: &HostId,
    name: String,
    call: Call,
    timeout: Duration,
) -> Result<Value> {
    let there = icebow_client::Host::Linked { home: icebow_link::other(home, computer), code: None, name };
    tokio::task::spawn_blocking(move || icebow_client::ask_timeout(&there, call, timeout))
        .await?
        .map_err(|why| anyhow!(why))
}

pub(crate) async fn deliver(
    home: &Path,
    computer: &HostId,
    name: String,
    call: Call,
) -> Result<icebow_client::Delivered> {
    let there = icebow_client::Host::Linked { home: icebow_link::other(home, computer), code: None, name };
    Ok(tokio::task::spawn_blocking(move || icebow_client::deliver(&there, call)).await?)
}
