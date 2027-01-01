//! What only a program of its own can do, as the rest of Icebow asks for it: each thing has the same answer
//! here, which is that there is nothing of it in a browser.

use std::{
    fmt,
    io::{self, Read, Write},
    net::IpAddr,
    path::{Path, PathBuf},
    pin::pin,
    result,
    sync::Arc,
    task::{Context, Poll, Waker},
};

use anyhow::Result;
use icebow_proto::{DeviceId, EmbeddedTailscaleStatus, HostId, ProxySettings, TailscaleLoginRequest, TailscaleStatus};
use tokio::sync::watch;

use crate::terms::{DialError, Given, PairError, PortProbe, RelayProbe, SystemProxy, TsnetConfig};

struct Browser;

impl Browser {
    fn lacks<T: NotHere>() -> T {
        T::answer()
    }

    /// Runs what never has to wait, which is all there is of the link here.
    fn runs<F: Future>(future: F) -> F::Output {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(done) => done,
            Poll::Pending => unreachable!("nothing of the link waits in a browser"),
        }
    }
}

/// How each type says that there is nothing.
trait NotHere {
    fn answer() -> Self;
}

macro_rules! answers_by_default {
    ($($kind:ty),*) => {
        $(impl NotHere for $kind {
            fn answer() -> Self {
                Self::default()
            }
        })*
    };
}

answers_by_default!((), bool, EmbeddedTailscaleStatus, SystemProxy, TailscaleStatus, TsnetConfig);

impl<T> NotHere for Option<T> {
    fn answer() -> Self {
        None
    }
}

/// A page speaks only to the host it came from, so there are never others, nor other ways to it.
impl<T> NotHere for Vec<T> {
    fn answer() -> Self {
        Self::new()
    }
}

impl NotHere for PortProbe {
    fn answer() -> Self {
        Self::Unavailable
    }
}

impl NotHere for Arc<TsnetSupervisor> {
    fn answer() -> Self {
        Self::default()
    }
}

/// Nothing ever sets it.
impl<T: NotHere> NotHere for watch::Receiver<T> {
    fn answer() -> Self {
        watch::channel(T::answer()).1
    }
}

impl<T, E: From<Refused>> NotHere for result::Result<T, E> {
    fn answer() -> Self {
        Err(Refused.into())
    }
}

#[derive(Debug)]
struct Refused;

impl fmt::Display for Refused {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str("A browser cannot do that. Use the Icebow app.")
    }
}

impl std::error::Error for Refused {}

impl From<Refused> for String {
    fn from(why: Refused) -> Self {
        why.to_string()
    }
}

impl From<Refused> for io::Error {
    fn from(why: Refused) -> Self {
        Self::new(io::ErrorKind::Unsupported, why)
    }
}

impl From<Refused> for DialError {
    fn from(_: Refused) -> Self {
        Self::Unreachable
    }
}

impl From<Refused> for PairError {
    fn from(_: Refused) -> Self {
        Self::NoneNearby
    }
}

pub fn awaiting_vouch(_: &Path) -> bool {
    Browser::lacks()
}

pub fn own_host(_: &Path) -> Option<HostId> {
    Browser::lacks()
}

pub fn reach_of(_: &Path) -> Vec<String> {
    Browser::lacks()
}

pub fn keep_reach(_: &Path, _: &HostId, _: &[String]) {
    Browser::lacks()
}

pub fn pair_with(_: &Path, _: &HostId, _: &[String], _: &str) -> Result<DeviceId> {
    Browser::lacks()
}

pub fn keep_pending_vouch(_: &Path, _: &HostId, _: &[String], _: &str) -> Result<DeviceId> {
    Browser::lacks()
}

pub fn keep_screen(_: &Path, _: &DeviceId) {
    Browser::lacks()
}

pub fn screen_of(_: &Path) -> Option<DeviceId> {
    Browser::lacks()
}

pub fn others(_: &Path) -> Vec<PathBuf> {
    Browser::lacks()
}

pub fn machine_name() -> Option<String> {
    Browser::lacks()
}

pub fn own_program() -> Option<PathBuf> {
    Browser::lacks()
}

pub fn ask_leave_to_look() {
    Browser::lacks()
}

pub struct Way(());

pub struct Line {
    pub read: Box<dyn Read + Send>,
    pub write: Box<dyn Write + Send>,
    pub hang_up: Box<dyn Fn() + Send + Sync>,
    pub way: Option<Way>,
}

#[derive(Debug, Clone, Default)]
pub struct DialCancel;

impl DialCancel {
    pub fn cancel(&self) {
        Browser::lacks()
    }
}

pub fn dial(_: &Path) -> result::Result<Line, DialError> {
    Browser::lacks()
}

pub fn dial_via_local_daemon(_: &Path) -> Option<Line> {
    Browser::lacks()
}

pub fn reach_locally(_: &Path) -> io::Result<Line> {
    Browser::lacks()
}

pub fn probe_local(_: u16) -> PortProbe {
    Browser::lacks()
}

/// A page has no ports of its own to open.
#[derive(Default)]
pub struct Doors;

impl Doors {
    pub fn go(&self, _: Way) {
        Browser::lacks()
    }

    pub fn forward(&self, _: u16) -> io::Result<u16> {
        Browser::lacks()
    }

    pub fn probe(&self, _: u16) -> PortProbe {
        Browser::lacks()
    }

    pub fn probe_many(&self, _: &[u16]) -> Vec<(u16, PortProbe)> {
        Browser::lacks()
    }

    pub fn close(&self, _: u16) {
        Browser::lacks()
    }
}

pub fn pair(
    _: &Given,
    _: &str,
    _: impl Fn(&HostId) -> result::Result<PathBuf, String>,
) -> result::Result<PathBuf, PairError> {
    Browser::lacks()
}

pub fn sign_host_join_proof(
    _: &Path,
    _: &HostId,
    _: &DeviceId,
    _: &HostId,
    _: &[String],
    _: &str,
) -> Result<(String, u64)> {
    Browser::lacks()
}

pub fn probe_relay(_: &str) -> result::Result<RelayProbe, String> {
    Browser::lacks()
}

/// The browser goes through its own proxy.
pub fn detect_system_proxy() -> SystemProxy {
    Browser::lacks()
}

pub fn invalidate_system_proxy_cache() {
    Browser::lacks()
}

pub fn set_proxy(_: ProxySettings) -> bool {
    Browser::lacks()
}

pub async fn network_changed() {
    Browser::lacks()
}

pub fn block_on_link<F: Future>(future: F) -> F::Output {
    Browser::runs(future)
}

pub fn spawn_on_link<F: Future<Output = ()> + Send + 'static>(_: F) {
    Browser::lacks()
}

/// Tailscale is the computer's own business in a browser.
#[derive(Default)]
pub struct TsnetSupervisor;

impl TsnetSupervisor {
    pub fn seed_config(&self, _: TsnetConfig) {
        Browser::lacks()
    }

    pub fn status(&self) -> EmbeddedTailscaleStatus {
        Browser::lacks()
    }

    pub fn watch_status(&self) -> watch::Receiver<EmbeddedTailscaleStatus> {
        Browser::lacks()
    }

    pub async fn start(&self, _: TsnetConfig, _: Option<String>, _: bool) -> Result<()> {
        Browser::lacks()
    }

    pub async fn set_allowed_targets(&self, _: Vec<String>) {
        Browser::lacks()
    }

    pub async fn restart_for_proxy(&self) -> Result<()> {
        Browser::lacks()
    }

    pub async fn network_change(&self) {
        Browser::lacks()
    }

    pub async fn logout(&self) -> Result<()> {
        Browser::lacks()
    }

    pub async fn stop(&self) {
        Browser::lacks()
    }
}

pub fn new_tsnet_supervisor(_: PathBuf) -> Arc<TsnetSupervisor> {
    Browser::lacks()
}

pub fn is_tsnet_available() -> bool {
    Browser::lacks()
}

pub fn detect_tailscale(_: &[IpAddr]) -> TailscaleStatus {
    Browser::lacks()
}

pub fn load_tsnet_config(_: &Path) -> TsnetConfig {
    Browser::lacks()
}

pub fn save_tsnet_config(_: &Path, _: &TsnetConfig) -> Result<()> {
    Browser::lacks()
}

pub fn clear_tsnet_config_on_logout(_: &Path) -> Result<()> {
    Browser::lacks()
}

pub fn apply_tsnet_login_config(_: &Path, _: &TailscaleLoginRequest) -> Result<(TsnetConfig, Option<String>)> {
    Browser::lacks()
}
