//! Built-in Tailscale on iOS and Android: a node within this program (`node`), one for the whole of it.
//! Where it is not in this build, phones go on dialing `tsnet:` addresses through the system's Tailscale.

use std::{
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{Arc, LazyLock, Mutex, MutexGuard, Weak},
    task::{self, Poll},
    time::Instant,
};

use anyhow::{Result, bail};
use icebow_proto::{EmbeddedTailscaleState, EmbeddedTailscaleStatus};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::UnixStream,
    sync::watch,
    task::spawn_blocking,
};

use super::{
    cli::format_host_port,
    config::{self, ProxyEnvProvider},
    node,
    nudge::DialFailureNudgePolicy,
    raw::RawStatus,
    standing::Standing,
    stream::{BoxStream, InboundHandler},
};
use crate::TsnetConfig;

const HOSTNAME: &str = if cfg!(target_os = "ios") { "icebow-iphone" } else { "icebow-android" };

/// Everyone who is to hear what the node says.
static TOLD: Mutex<Vec<Weak<Standing>>> = Mutex::new(Vec::new());

pub fn find_tsnet_binary() -> Option<PathBuf> {
    None
}

/// Whether built-in Tailscale is available, which is to say in this build.
pub fn is_tsnet_available() -> bool {
    node::LINKED
}

fn heard(status: &[u8]) {
    let Ok(raw) = serde_json::from_slice::<RawStatus>(status) else { return };
    nudges().set_state(raw.state(), Instant::now());
    let told: Vec<Arc<Standing>> = {
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        told.retain(|standing| standing.strong_count() > 0);
        told.iter().filter_map(Weak::upgrade).collect()
    };
    for standing in told {
        standing.says(raw.clone());
    }
}

pub struct TsnetSupervisor {
    root_home: PathBuf,
    standing: Arc<Standing>,
    /// Held for as long as it takes to start or stop.
    changes: tokio::sync::Mutex<()>,
}

impl TsnetSupervisor {
    pub fn new(root_home: PathBuf) -> Arc<Self> {
        Self::new_with_runtime(root_home, Arc::new(|| (Vec::new(), Vec::new())), None)
    }

    pub(crate) fn new_with_runtime(
        root_home: PathBuf,
        _proxy_env: ProxyEnvProvider,
        runtime: Option<tokio::runtime::Handle>,
    ) -> Arc<Self> {
        if let Some(handle) = runtime.as_ref() {
            super::ensure_sigchld_on_altstack(handle);
        }
        let standing = Arc::new(Standing::new(is_tsnet_available));
        TOLD.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(&standing));
        node::watch(heard);
        Arc::new(Self { root_home, standing, changes: tokio::sync::Mutex::new(()) })
    }

    pub fn seed_config(&self, cfg: TsnetConfig) {
        self.standing.seed(cfg);
    }

    pub fn status(&self) -> EmbeddedTailscaleStatus {
        self.standing.now()
    }

    pub fn watch_status(&self) -> watch::Receiver<EmbeddedTailscaleStatus> {
        self.standing.watch()
    }

    pub(crate) fn attach_inbound(&self, _handler: InboundHandler) {}
    pub(crate) fn detach_inbound(&self) {}

    pub async fn set_allowed_targets(&self, _targets: Vec<String>) {}

    pub async fn peers(&self) -> Result<Vec<icebow_proto::TailscalePeer>> {
        bail!("tailnet peer listing is not supported on mobile builds")
    }

    pub async fn dial_raw(&self, host: &str, port: u16) -> Result<BoxStream> {
        dial_via_sidecar(&self.root_home, host, port).await
    }

    pub async fn start(&self, cfg: TsnetConfig, auth_key: Option<String>, _listen: bool) -> Result<()> {
        let _changes = self.changes.lock().await;
        self.standing.starts_by(&cfg);
        let hostname = cfg.hostname.filter(|name| !name.trim().is_empty());
        let hostname = hostname.unwrap_or_else(|| HOSTNAME.to_owned());
        let started = self.run(&hostname, cfg.control_url, auth_key).await;
        if let Err(why) = &started {
            nudges().set_state(EmbeddedTailscaleState::Error, Instant::now());
            self.standing.failed(Some(&hostname), why.to_string());
        }
        started
    }

    async fn run(&self, hostname: &str, control_url: Option<String>, auth_key: Option<String>) -> Result<()> {
        let config = serde_json::json!({
            "state_dir": config::make_state_dir(&self.root_home)?,
            "hostname": hostname,
            "control_url": control_url.unwrap_or_default(),
            "auth_key": auth_key.unwrap_or_default(),
        });
        nudges().set_state(EmbeddedTailscaleState::Starting, Instant::now());
        self.standing.starts_as(hostname);
        spawn_blocking(move || node::start(&config.to_string())).await?
    }

    pub async fn stop(&self) {
        let _changes = self.changes.lock().await;
        self.turned_off();
        let _ = spawn_blocking(node::stop).await;
        self.standing.stopped();
    }

    pub async fn logout(&self) -> Result<()> {
        let _changes = self.changes.lock().await;
        self.turned_off();
        let _ = spawn_blocking(node::logout).await;
        config::remove_state(&self.root_home);
        self.standing.logged_out();
        Ok(())
    }

    fn turned_off(&self) {
        self.standing.disable();
        nudges().set_state(EmbeddedTailscaleState::Off, Instant::now());
    }

    pub async fn network_change(&self) {
        let _changes = self.changes.lock().await;
        nudges().on_explicit_network_change(Instant::now());
        let _ = spawn_blocking(node::network_change).await;
        nudges().on_explicit_network_change(Instant::now());
    }

    pub async fn restart_for_proxy(&self) -> Result<()> {
        self.network_change().await;
        Ok(())
    }
}

fn nudges() -> MutexGuard<'static, DialFailureNudgePolicy> {
    static NUDGES: LazyLock<Mutex<DialFailureNudgePolicy>> = LazyLock::new(Mutex::default);
    NUDGES.lock().unwrap_or_else(|e| e.into_inner())
}

/// Rate-limited, connection-aware self-heal for mobile in-process `tsnet` when a `tsnet:` dial
/// fails without an intervening OS route-change callback.
///
/// Never rebinds the shared `tsnet` node while any other paired computer has a live embedded
/// `tsnet` stream, while the node is not `Running`, or before the exponential cooldown expires.
pub(crate) async fn nudge_on_dial_failure() {
    let now = nudges().should_nudge(Instant::now());
    if now {
        let _ = spawn_blocking(node::network_change).await;
    }
}

/// Dials a tailnet target through the node, which carries all between there and the other end of a pair of
/// Unix sockets.
pub(super) async fn dial_via_sidecar(_root_home: &Path, host: &str, port: u16) -> Result<BoxStream> {
    let (here, there) = std::os::unix::net::UnixStream::pair()?;
    without_sigpipe(&[&here, &there])?;
    let addr = format_host_port(host, port);
    spawn_blocking(move || node::dial(&addr, there.into())).await??;
    here.set_nonblocking(true)?;
    Ok(Box::new(Carried::over(UnixStream::from_std(here)?)))
}

/// An app is ended by the signal that a write to a closed socket sends, unless that is turned off.
#[cfg(target_vendor = "apple")]
fn without_sigpipe(sockets: &[&std::os::unix::net::UnixStream]) -> io::Result<()> {
    use std::os::fd::AsRawFd;

    let on: libc::c_int = 1;
    for socket in sockets {
        // SAFETY: the socket is open, and `on` is there for as long as the call.
        let set = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&raw const on).cast(),
                size_of_val(&on) as libc::socklen_t,
            )
        };
        if set != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// An app is ended by the signal that a write to a closed socket sends, unless that is turned off.
#[cfg(target_os = "android")]
fn without_sigpipe(_sockets: &[&std::os::unix::net::UnixStream]) -> io::Result<()> {
    static IGNORED: std::sync::Once = std::sync::Once::new();
    // SAFETY: nothing here has the signal handled otherwise.
    IGNORED.call_once(|| unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    });
    Ok(())
}

/// A connection through the node, which is not nudged while there is one.
struct Carried(UnixStream);

impl Carried {
    fn over(stream: UnixStream) -> Self {
        nudges().on_stream_open();
        Self(stream)
    }
}

impl Drop for Carried {
    fn drop(&mut self) {
        nudges().on_stream_close(Instant::now());
    }
}

impl AsyncRead for Carried {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for Carried {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut task::Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}
