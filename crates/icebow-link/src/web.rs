//! What a page in a browser has of the link: the one host it came from, kept in the browser's
//! storage, and plain answers for what only a program of its own can do. The page's WebSocket is
//! opened by the client, as a browser never blocks to read one.

use std::{
    future::Future,
    io::{Error, ErrorKind, Read, Result as IoResult, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    task::{Context, Poll, Waker},
};

use anyhow::{Result, bail};
use icebow_proto::{
    DeviceId, EmbeddedTailscaleStatus, HostId, ProxySettings, SessionId, TailscaleLoginRequest, TailscalePeer,
    TailscaleStatus,
};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::terms::{
    DialError, Given, PairError, PortProbe, RelayProbe, SubprocessProxyEnv, SystemProxy, Transport, TsnetConfig,
};

const NOT_HERE: &str = "A browser cannot do that. Use the Icebow app.";

/// What this browser keeps of the host that let it in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub host: HostId,
    pub device: DeviceId,
    pub secret: String,
    #[serde(default)]
    pub name: Option<String>,
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

/// Where the one host this browser is paired with is kept: the page has no other, whichever folder it is
/// asked about.
const HOST: &str = "icebow.host";

pub fn kept(_: &Path) -> Option<Kept> {
    serde_json::from_str(&storage()?.get_item(HOST).ok()??).ok()
}

pub fn keep(_: &Path, kept: &Kept) {
    if let (Some(storage), Ok(text)) = (storage(), serde_json::to_string(kept)) {
        let _ = storage.set_item(HOST, &text);
    }
}

pub fn paired(home: &Path) -> bool {
    kept(home).is_some()
}

pub fn unpair(_: &Path) {
    if let Some(storage) = storage() {
        let _ = storage.remove_item(HOST);
    }
}

pub fn host_of(home: &Path) -> Option<HostId> {
    Some(kept(home)?.host)
}

pub fn host_name(home: &Path) -> Option<String> {
    kept(home)?.name
}

pub fn keep_host_name(home: &Path, name: &str) {
    if let Some(now) = kept(home) {
        keep(home, &Kept { name: Some(name.trim().to_owned()), ..now });
    }
}

pub fn device_of(home: &Path) -> Result<DeviceId> {
    kept(home).map(|kept| kept.device).ok_or_else(|| anyhow::anyhow!("This browser is not paired."))
}

pub fn awaiting_vouch(_: &Path) -> bool {
    false
}

pub fn own_host(_: &Path) -> Option<HostId> {
    None
}

pub fn reach_of(_: &Path) -> Vec<String> {
    Vec::new()
}

pub fn keep_reach(_: &Path, _: &HostId, _: &[String]) {}

pub fn pair_with(_: &Path, _: &HostId, _: &[String], _: &str) -> Result<DeviceId> {
    bail!(NOT_HERE)
}

pub fn keep_pending_vouch(_: &Path, _: &HostId, _: &[String], _: &str) -> Result<DeviceId> {
    bail!(NOT_HERE)
}

pub fn keep_screen(_: &Path, _: &DeviceId) {}

pub fn screen_of(_: &Path) -> Option<DeviceId> {
    None
}

/// The folder of the host that the page was opened for, the same until it is loaded again. One address
/// may lead to other hosts by turns, as a port brought over with SSH does, and nothing kept for one of
/// them may reach another.
pub fn home() -> PathBuf {
    static OPENED_FOR: OnceLock<PathBuf> = OnceLock::new();
    OPENED_FOR.get_or_init(home_now).clone()
}

/// The folder of the host that this browser is paired with now.
fn home_now() -> PathBuf {
    let base = PathBuf::from("/icebow");
    match host_of(&base) {
        Some(host) => other(&base, &host),
        None => base,
    }
}

/// Whether this browser was paired with another host since the page was opened, which then still has in
/// hand what is the first one's.
pub fn opened_for_another() -> bool {
    home_now() != home()
}

pub fn other(home: &Path, host: &HostId) -> PathBuf {
    home.join("hosts").join(&host.0)
}

/// A page speaks only to the host it came from, so there are never others.
pub fn others(_: &Path) -> Vec<PathBuf> {
    Vec::new()
}

pub fn machine_name() -> Option<String> {
    None
}

pub fn own_program() -> Option<PathBuf> {
    None
}

pub fn ask_leave_to_look() {}

pub struct Way(());

impl Way {
    pub fn transport(&self) -> Option<Transport> {
        None
    }

    pub fn watch_transport(&self, _: impl FnMut(Transport) + Send + 'static) {}
}

pub struct Line {
    pub read: Box<dyn Read + Send>,
    pub write: Box<dyn Write + Send>,
    pub hang_up: Box<dyn Fn() + Send + Sync>,
    pub way: Option<Way>,
}

#[derive(Debug, Clone, Default)]
pub struct DialCancel;

impl DialCancel {
    pub fn new() -> Self {
        Self
    }

    pub fn cancel(&self) {}

    pub fn is_cancelled(&self) -> bool {
        false
    }
}

pub fn dial(_: &Path) -> Result<Line, DialError> {
    Err(DialError::Unreachable)
}

pub fn dial_until(_: &Path, _: &DialCancel) -> Result<Line, DialError> {
    Err(DialError::Unreachable)
}

pub fn dial_via_local_daemon(_: &Path) -> Option<Line> {
    None
}

pub fn reach_locally(_: &Path) -> IoResult<Line> {
    Err(ErrorKind::Unsupported.into())
}

pub fn probe_local(_: u16) -> PortProbe {
    PortProbe::Unavailable
}

/// A page has no ports of its own to open.
#[derive(Default)]
pub struct Doors(());

impl Doors {
    pub fn go(&self, _: Way) {}

    pub fn to(&self, _: u16) -> IoResult<u16> {
        Err(Error::new(ErrorKind::Unsupported, NOT_HERE))
    }

    pub fn forward(&self, remote: u16) -> IoResult<u16> {
        self.to(remote)
    }

    pub fn probe(&self, _: u16) -> PortProbe {
        PortProbe::Unavailable
    }

    pub fn probe_many(&self, ports: &[u16]) -> Vec<(u16, PortProbe)> {
        ports.iter().map(|port| (*port, PortProbe::Unavailable)).collect()
    }

    pub fn close(&self, _: u16) {}

    pub fn reopen(&self) {}
}

pub fn pair(
    _: &Given,
    _: &str,
    _: impl Fn(&HostId) -> std::result::Result<PathBuf, String>,
) -> std::result::Result<PathBuf, PairError> {
    Err(PairError::NoneNearby)
}

pub fn push_host_key(_: &str, _: &HostId) -> Option<String> {
    None
}

pub fn verify_push_action(_: &str, _: &HostId, _: &SessionId, _: &str, _: &str, _: &str, _: &str) -> bool {
    false
}

pub fn sign_host_join_proof(
    _: &Path,
    _: &HostId,
    _: &DeviceId,
    _: &HostId,
    _: &[String],
    _: &str,
) -> Result<(String, u64)> {
    bail!(NOT_HERE)
}

pub fn probe_relay(_: &str) -> std::result::Result<RelayProbe, String> {
    Err(NOT_HERE.to_owned())
}

/// The browser goes through its own proxy.
pub fn detect_system_proxy() -> SystemProxy {
    SystemProxy::default()
}

pub fn invalidate_system_proxy_cache() {}

pub fn active_subprocess_env() -> SubprocessProxyEnv {
    SubprocessProxyEnv::default()
}

pub fn set_proxy(_: ProxySettings) -> bool {
    false
}

pub async fn network_changed() {}

/// Runs what never has to wait, which is all there is of the link in a browser.
pub fn block_on_link<F: Future>(future: F) -> F::Output {
    match std::pin::pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(done) => done,
        Poll::Pending => unreachable!("nothing of the link waits in a browser"),
    }
}

pub fn spawn_on_link<F: Future<Output = ()> + Send + 'static>(_: F) {}

/// Tailscale is the computer's own business in a browser.
pub struct TsnetSupervisor(());

impl TsnetSupervisor {
    pub fn seed_config(&self, _: TsnetConfig) {}

    pub fn status(&self) -> EmbeddedTailscaleStatus {
        EmbeddedTailscaleStatus::default()
    }

    pub fn watch_status(&self) -> watch::Receiver<EmbeddedTailscaleStatus> {
        watch::channel(self.status()).1
    }

    pub async fn start(&self, _: TsnetConfig, _: Option<String>, _: bool) -> Result<()> {
        bail!(NOT_HERE)
    }

    pub async fn set_allowed_targets(&self, _: Vec<String>) {}

    pub async fn peers(&self) -> Result<Vec<TailscalePeer>> {
        Ok(Vec::new())
    }

    pub async fn restart_for_proxy(&self) -> Result<()> {
        Ok(())
    }

    pub async fn network_change(&self) {}

    pub async fn logout(&self) -> Result<()> {
        Ok(())
    }

    pub async fn stop(&self) {}
}

pub fn new_tsnet_supervisor(_: PathBuf) -> Arc<TsnetSupervisor> {
    Arc::new(TsnetSupervisor(()))
}

pub fn is_tsnet_available() -> bool {
    false
}

pub fn detect_tailscale(_: &[IpAddr]) -> TailscaleStatus {
    TailscaleStatus::default()
}

pub fn load_tsnet_config(_: &Path) -> TsnetConfig {
    TsnetConfig::default()
}

pub fn save_tsnet_config(_: &Path, _: &TsnetConfig) -> Result<()> {
    bail!(NOT_HERE)
}

pub fn clear_tsnet_config_on_logout(_: &Path) -> Result<()> {
    Ok(())
}

pub fn apply_tsnet_login_config(_: &Path, _: &TailscaleLoginRequest) -> Result<(TsnetConfig, Option<String>)> {
    bail!(NOT_HERE)
}

pub fn validate_tsnet_control_url(_: &str) -> Result<Option<String>> {
    bail!(NOT_HERE)
}

pub fn validate_tsnet_hostname(_: &str) -> Result<Option<String>> {
    bail!(NOT_HERE)
}
