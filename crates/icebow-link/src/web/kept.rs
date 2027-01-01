//! What a browser keeps of the host that let it in. It is paired with one at a time, whichever folder it is
//! asked about: the page has no other.

use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

use anyhow::{Context, Result};
use icebow_proto::{DeviceId, HostId};
use serde::{Deserialize, Serialize};
use web_sys::Storage;

/// Where it is in the browser's storage.
const HOST: &str = "icebow.host";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub host: HostId,
    pub device: DeviceId,
    pub secret: String,
    #[serde(default)]
    pub name: Option<String>,
}

impl Kept {
    fn storage() -> Option<Storage> {
        web_sys::window()?.local_storage().ok()?
    }

    fn load() -> Option<Self> {
        serde_json::from_str(&Self::storage()?.get_item(HOST).ok()??).ok()
    }

    fn save(&self) {
        if let (Some(storage), Ok(text)) = (Self::storage(), serde_json::to_string(self)) {
            let _ = storage.set_item(HOST, &text);
        }
    }

    fn forget() {
        if let Some(storage) = Self::storage() {
            let _ = storage.remove_item(HOST);
        }
    }
}

pub fn kept(_: &Path) -> Option<Kept> {
    Kept::load()
}

pub fn keep(_: &Path, kept: &Kept) {
    kept.save()
}

pub fn unpair(_: &Path) {
    Kept::forget()
}

pub fn host_of(_: &Path) -> Option<HostId> {
    Some(Kept::load()?.host)
}

pub fn host_name(_: &Path) -> Option<String> {
    Kept::load()?.name
}

pub fn keep_host_name(_: &Path, name: &str) {
    if let Some(now) = Kept::load() {
        Kept { name: Some(name.trim().to_owned()), ..now }.save();
    }
}

pub fn device_of(_: &Path) -> Result<DeviceId> {
    Ok(Kept::load().context("This browser is not paired.")?.device)
}

/// A page, by the host that it is for, if this browser was paired with one when it was opened.
#[derive(PartialEq, Eq)]
struct Page(Option<HostId>);

impl Page {
    /// As it would be if it were opened now.
    fn now() -> Self {
        Self(Kept::load().map(|kept| kept.host))
    }

    /// As it was opened, which stays the same until it is loaded again. One address may lead to other hosts by
    /// turns, as a port brought over with SSH does, and nothing kept for one of them may reach another.
    fn opened() -> &'static Self {
        static OPENED: OnceLock<Page> = OnceLock::new();
        OPENED.get_or_init(Self::now)
    }

    fn folder(&self, base: &Path) -> PathBuf {
        self.0.as_ref().map_or_else(|| base.to_owned(), |host| base.join("hosts").join(&host.0))
    }
}

/// The folder of the host that the page was opened for.
pub fn home() -> PathBuf {
    Page::opened().folder(Path::new("/icebow"))
}

/// Whether this browser was paired with another host since the page was opened, which then still has in
/// hand what is the first one's.
pub fn opened_for_another() -> bool {
    Page::now() != *Page::opened()
}

pub fn paired(_: &Path) -> bool {
    Page::now() != Page(None)
}

pub fn other(home: &Path, host: &HostId) -> PathBuf {
    Page(Some(host.clone())).folder(home)
}
