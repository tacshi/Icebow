//! Mobile (iOS & Android) in-process FFI backend for built-in Tailscale (`libicebow_tsnet.a` on iOS,
//! `libicebow_tsnet.so` on Android).
//!
//! When `build/tsnet/mobile/<target>/libicebow_tsnet.{a,so}` (or `ICEBOW_TSNET_LIB_DIR`) is present at
//! build time, `build.rs` sets `cfg(icebow_tsnet_ffi)` and links the library into the main mobile
//! app binary (never into iOS app extensions). When absent, this module compiles cleanly with
//! `available: false` and mobile clients continue dialing `tsnet:` via system Tailscale TCP.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Result, bail};
use icebow_proto::{EmbeddedTailscaleState, EmbeddedTailscaleStatus};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::watch,
};

use crate::tailscale::TsnetConfig;

pub trait AsyncByteStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncByteStream for T {}
pub type BoxStream = Box<dyn AsyncByteStream>;

pub(crate) type InboundHandler = Arc<dyn Fn(BoxStream, String) + Send + Sync>;
pub(crate) type ProxyEnvProvider = Arc<dyn Fn() -> (Vec<(&'static str, String)>, Vec<&'static str>) + Send + Sync>;

pub(crate) fn tsnet_dir(root_home: &Path) -> PathBuf {
    root_home.join("tsnet")
}

pub(crate) fn state_dir(root_home: &Path) -> PathBuf {
    tsnet_dir(root_home).join("state")
}

pub fn find_tsnet_binary() -> Option<PathBuf> {
    None
}

/// Whether the embedded mobile `libicebow_tsnet.{a,so}` FFI backend is linked into this binary.
pub const fn is_embedded_linked() -> bool {
    cfg!(icebow_tsnet_ffi)
}

#[cfg(icebow_tsnet_ffi)]
mod sys {
    use std::ffi::{c_char, c_int, c_void};

    pub type StatusCallback = unsafe extern "C" fn(status_json: *const c_char, ctx: *mut c_void);

    unsafe extern "C" {
        pub fn icebow_tsnet_set_status_callback(cb: StatusCallback, ctx: *mut c_void) -> c_int;
        pub fn icebow_tsnet_start(config_json: *const c_char, err_out: *mut *mut c_char) -> c_int;
        pub fn icebow_tsnet_stop() -> c_int;
        pub fn icebow_tsnet_logout(err_out: *mut *mut c_char) -> c_int;
        pub fn icebow_tsnet_status_json() -> *mut c_char;
        pub fn icebow_tsnet_dial_fd(
            addr: *const c_char,
            client_fd: c_int,
            timeout_ms: c_int,
            err_out: *mut *mut c_char,
        ) -> c_int;
        pub fn icebow_tsnet_network_change() -> c_int;
        pub fn icebow_tsnet_free_string(s: *mut c_char);
    }
}

#[cfg(icebow_tsnet_ffi)]
#[derive(Debug, serde::Deserialize)]
struct RawStatus {
    #[serde(default)]
    state: String,
    #[serde(default)]
    auth_url: String,
    #[serde(default)]
    ips: Vec<String>,
    #[serde(default)]
    dns_name: String,
    #[serde(default)]
    tailnet_name: String,
    #[serde(default)]
    hostname: String,
    #[serde(default)]
    control_url: String,
    #[serde(default)]
    error: String,
}

#[cfg(icebow_tsnet_ffi)]
impl RawStatus {
    fn into_proto(self, enabled: bool) -> EmbeddedTailscaleStatus {
        EmbeddedTailscaleStatus {
            available: true,
            enabled,
            state: EmbeddedTailscaleState::parse(&self.state),
            auth_url: (!self.auth_url.is_empty()).then_some(self.auth_url),
            ips: self.ips,
            dns_name: (!self.dns_name.is_empty()).then_some(self.dns_name),
            tailnet_name: (!self.tailnet_name.is_empty()).then_some(self.tailnet_name),
            hostname: (!self.hostname.is_empty()).then_some(self.hostname),
            control_url: (!self.control_url.is_empty()).then_some(self.control_url),
            error: (!self.error.is_empty()).then_some(self.error),
        }
    }
}

#[cfg(icebow_tsnet_ffi)]
struct GlobalStatusSink {
    tx: watch::Sender<EmbeddedTailscaleStatus>,
    enabled: std::sync::atomic::AtomicBool,
}

#[cfg(icebow_tsnet_ffi)]
static GLOBAL_SINKS: std::sync::OnceLock<Mutex<Vec<std::sync::Weak<GlobalStatusSink>>>> = std::sync::OnceLock::new();

#[cfg(icebow_tsnet_ffi)]
static CALLBACK_REGISTERED: std::sync::Once = std::sync::Once::new();

#[cfg(icebow_tsnet_ffi)]
unsafe extern "C" fn status_trampoline(status_json: *const std::ffi::c_char, _ctx: *mut std::ffi::c_void) {
    let _ = std::panic::catch_unwind(|| {
        if status_json.is_null() {
            return;
        }
        let Ok(text) = unsafe { std::ffi::CStr::from_ptr(status_json) }.to_str() else {
            return;
        };
        let Ok(raw) = serde_json::from_str::<RawStatus>(text) else {
            return;
        };
        note_embedded_state(EmbeddedTailscaleState::parse(&raw.state));
        let sinks: Vec<Arc<GlobalStatusSink>> = {
            let mut list =
                GLOBAL_SINKS.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap_or_else(|e| e.into_inner());
            let mut active = Vec::with_capacity(list.len());
            list.retain(|weak| {
                if let Some(strong) = weak.upgrade() {
                    active.push(strong);
                    true
                } else {
                    false
                }
            });
            active
        };
        for sink in sinks {
            let enabled = sink.enabled.load(std::sync::atomic::Ordering::Relaxed);
            let _ = sink.tx.send(
                RawStatus {
                    state: raw.state.clone(),
                    auth_url: raw.auth_url.clone(),
                    ips: raw.ips.clone(),
                    dns_name: raw.dns_name.clone(),
                    tailnet_name: raw.tailnet_name.clone(),
                    hostname: raw.hostname.clone(),
                    control_url: raw.control_url.clone(),
                    error: raw.error.clone(),
                }
                .into_proto(enabled),
            );
        }
    });
}

#[cfg(icebow_tsnet_ffi)]
fn take_c_error(ptr: *mut std::ffi::c_char) -> String {
    if ptr.is_null() {
        return "unknown embedded Tailscale error".to_owned();
    }
    let msg = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
    unsafe { sys::icebow_tsnet_free_string(ptr) };
    msg
}

#[cfg(icebow_tsnet_ffi)]
fn default_mobile_hostname() -> &'static str {
    if cfg!(target_os = "ios") { "icebow-iphone" } else { "icebow-android" }
}

pub struct TsnetSupervisor {
    root_home: PathBuf,
    status_tx: watch::Sender<EmbeddedTailscaleStatus>,
    status_rx: watch::Receiver<EmbeddedTailscaleStatus>,
    last_config: Mutex<TsnetConfig>,
    op_lock: tokio::sync::Mutex<()>,
    #[cfg(icebow_tsnet_ffi)]
    sink: Arc<GlobalStatusSink>,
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
            crate::tailscale::ensure_sigchld_on_altstack(handle);
        }
        let initial = EmbeddedTailscaleStatus { available: is_embedded_linked(), ..EmbeddedTailscaleStatus::default() };
        let (status_tx, status_rx) = watch::channel(initial);
        #[cfg(icebow_tsnet_ffi)]
        let sink = {
            let sink = Arc::new(GlobalStatusSink {
                tx: status_tx.clone(),
                enabled: std::sync::atomic::AtomicBool::new(false),
            });
            GLOBAL_SINKS
                .get_or_init(|| Mutex::new(Vec::new()))
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(Arc::downgrade(&sink));
            CALLBACK_REGISTERED.call_once(|| unsafe {
                sys::icebow_tsnet_set_status_callback(status_trampoline, std::ptr::null_mut());
            });
            sink
        };
        Arc::new(Self {
            root_home,
            status_tx,
            status_rx,
            last_config: Mutex::new(TsnetConfig::default()),
            op_lock: tokio::sync::Mutex::new(()),
            #[cfg(icebow_tsnet_ffi)]
            sink,
        })
    }

    pub fn seed_config(&self, cfg: TsnetConfig) {
        *self.last_config.lock().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
        self.status_tx.send_modify(|st| {
            if st.state == EmbeddedTailscaleState::Off {
                st.hostname = cfg.hostname;
                st.control_url = cfg.control_url;
            }
        });
    }

    pub fn status(&self) -> EmbeddedTailscaleStatus {
        let mut st = self.status_rx.borrow().clone();
        st.available = is_embedded_linked();
        st
    }

    pub fn watch_status(&self) -> watch::Receiver<EmbeddedTailscaleStatus> {
        self.status_rx.clone()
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
        let _guard = self.op_lock.lock().await;
        *self.last_config.lock().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
        #[cfg(not(icebow_tsnet_ffi))]
        {
            let _ = auth_key;
            let err = "Built-in Tailscale is not bundled in this mobile build.".to_owned();
            let _ = self.status_tx.send(EmbeddedTailscaleStatus {
                available: false,
                enabled: cfg.enabled,
                state: EmbeddedTailscaleState::Error,
                hostname: cfg.hostname,
                control_url: cfg.control_url,
                error: Some(err.clone()),
                ..EmbeddedTailscaleStatus::default()
            });
            bail!("{err}");
        }
        #[cfg(icebow_tsnet_ffi)]
        {
            let state = state_dir(&self.root_home);
            std::fs::create_dir_all(&state)?;
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700));
            }
            let hostname = cfg
                .hostname
                .clone()
                .filter(|h| !h.trim().is_empty())
                .unwrap_or_else(|| default_mobile_hostname().to_owned());
            let payload = serde_json::json!({
                "state_dir": state.to_string_lossy(),
                "hostname": hostname,
                "control_url": cfg.control_url.clone().unwrap_or_default(),
                "auth_key": auth_key.unwrap_or_default(),
            });
            let c_json = std::ffi::CString::new(payload.to_string())?;
            self.sink.enabled.store(cfg.enabled, std::sync::atomic::Ordering::Relaxed);
            note_embedded_state(EmbeddedTailscaleState::Starting);
            let _ = self.status_tx.send(EmbeddedTailscaleStatus {
                available: true,
                enabled: cfg.enabled,
                state: EmbeddedTailscaleState::Starting,
                hostname: Some(hostname.clone()),
                control_url: cfg.control_url.clone(),
                ..EmbeddedTailscaleStatus::default()
            });
            let result = tokio::task::spawn_blocking(move || {
                let mut err_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
                let rc = unsafe { sys::icebow_tsnet_start(c_json.as_ptr(), &mut err_ptr) };
                if rc != 0 { Err(anyhow::anyhow!("{}", take_c_error(err_ptr))) } else { Ok(()) }
            })
            .await?;
            if let Err(err) = result {
                note_embedded_state(EmbeddedTailscaleState::Error);
                let _ = self.status_tx.send(EmbeddedTailscaleStatus {
                    available: true,
                    enabled: cfg.enabled,
                    state: EmbeddedTailscaleState::Error,
                    hostname: Some(hostname),
                    control_url: cfg.control_url.clone(),
                    error: Some(err.to_string()),
                    ..EmbeddedTailscaleStatus::default()
                });
                return Err(err);
            }
            self.refresh_status_snapshot();
            Ok(())
        }
    }

    pub async fn stop(&self) {
        let _guard = self.op_lock.lock().await;
        #[cfg(icebow_tsnet_ffi)]
        {
            self.sink.enabled.store(false, std::sync::atomic::Ordering::Relaxed);
            note_embedded_state(EmbeddedTailscaleState::Off);
            let _ = tokio::task::spawn_blocking(|| unsafe { sys::icebow_tsnet_stop() }).await;
        }
        let cfg = {
            let mut slot = self.last_config.lock().unwrap_or_else(|e| e.into_inner());
            slot.enabled = false;
            slot.clone()
        };
        let _ = self.status_tx.send(EmbeddedTailscaleStatus {
            available: is_embedded_linked(),
            enabled: false,
            state: EmbeddedTailscaleState::Off,
            hostname: cfg.hostname,
            control_url: cfg.control_url,
            ..EmbeddedTailscaleStatus::default()
        });
    }

    pub async fn logout(&self) -> Result<()> {
        let _guard = self.op_lock.lock().await;
        #[cfg(icebow_tsnet_ffi)]
        {
            self.sink.enabled.store(false, std::sync::atomic::Ordering::Relaxed);
            note_embedded_state(EmbeddedTailscaleState::Off);
            let _ = tokio::task::spawn_blocking(|| {
                let mut err_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
                let rc = unsafe { sys::icebow_tsnet_logout(&mut err_ptr) };
                if rc != 0 {
                    let _ = take_c_error(err_ptr);
                }
            })
            .await;
        }
        let state = state_dir(&self.root_home);
        if state.exists() {
            let _ = std::fs::remove_dir_all(&state);
        }
        *self.last_config.lock().unwrap_or_else(|e| e.into_inner()) = TsnetConfig::default();
        let _ = self.status_tx.send(EmbeddedTailscaleStatus {
            available: is_embedded_linked(),
            enabled: false,
            state: EmbeddedTailscaleState::Off,
            ..EmbeddedTailscaleStatus::default()
        });
        Ok(())
    }

    pub async fn network_change(&self) {
        let _guard = self.op_lock.lock().await;
        #[cfg(icebow_tsnet_ffi)]
        {
            note_explicit_network_change();
            let _ = tokio::task::spawn_blocking(|| unsafe { sys::icebow_tsnet_network_change() }).await;
            note_explicit_network_change();
            self.refresh_status_snapshot();
        }
    }

    pub async fn restart_for_proxy(&self) -> Result<()> {
        self.network_change().await;
        Ok(())
    }

    #[cfg(icebow_tsnet_ffi)]
    fn refresh_status_snapshot(&self) {
        let ptr = unsafe { sys::icebow_tsnet_status_json() };
        if ptr.is_null() {
            return;
        }
        let text = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
        unsafe { sys::icebow_tsnet_free_string(ptr) };
        if let Ok(raw) = serde_json::from_str::<RawStatus>(&text) {
            note_embedded_state(EmbeddedTailscaleState::parse(&raw.state));
            let enabled = self.sink.enabled.load(std::sync::atomic::Ordering::Relaxed);
            let _ = self.status_tx.send(raw.into_proto(enabled));
        }
    }
}

#[cfg(icebow_tsnet_ffi)]
fn nudge_policy() -> &'static Mutex<crate::tailscale::nudge::DialFailureNudgePolicy> {
    static POLICY: std::sync::OnceLock<Mutex<crate::tailscale::nudge::DialFailureNudgePolicy>> =
        std::sync::OnceLock::new();
    POLICY.get_or_init(|| Mutex::new(crate::tailscale::nudge::DialFailureNudgePolicy::new()))
}

#[cfg(icebow_tsnet_ffi)]
fn note_embedded_state(state: EmbeddedTailscaleState) {
    nudge_policy().lock().unwrap_or_else(|e| e.into_inner()).set_state(state, std::time::Instant::now());
}

#[cfg(icebow_tsnet_ffi)]
fn note_explicit_network_change() {
    nudge_policy().lock().unwrap_or_else(|e| e.into_inner()).on_explicit_network_change(std::time::Instant::now());
}

#[cfg(icebow_tsnet_ffi)]
struct TrackedTsnetStream {
    inner: tokio::net::UnixStream,
}

#[cfg(icebow_tsnet_ffi)]
impl TrackedTsnetStream {
    fn new(inner: tokio::net::UnixStream) -> Self {
        nudge_policy().lock().unwrap_or_else(|e| e.into_inner()).on_stream_open();
        Self { inner }
    }
}

#[cfg(icebow_tsnet_ffi)]
impl Drop for TrackedTsnetStream {
    fn drop(&mut self) {
        nudge_policy().lock().unwrap_or_else(|e| e.into_inner()).on_stream_close(std::time::Instant::now());
    }
}

#[cfg(icebow_tsnet_ffi)]
impl AsyncRead for TrackedTsnetStream {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

#[cfg(icebow_tsnet_ffi)]
impl AsyncWrite for TrackedTsnetStream {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::pin::Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Rate-limited, connection-aware self-heal for mobile in-process `tsnet` when a `tsnet:` dial
/// fails without an intervening OS route-change callback.
///
/// Never rebinds the shared `tsnet` node while any other paired computer has a live embedded
/// `tsnet` stream, while the node is not `Running`, or before the exponential cooldown expires.
pub(crate) async fn nudge_on_dial_failure() {
    #[cfg(icebow_tsnet_ffi)]
    {
        let should_nudge =
            nudge_policy().lock().unwrap_or_else(|e| e.into_inner()).should_nudge(std::time::Instant::now());
        if should_nudge {
            let _ = tokio::task::spawn_blocking(|| unsafe { sys::icebow_tsnet_network_change() }).await;
        }
    }
}

/// Dials a tailnet target through the in-process `libicebow_tsnet.{a,so}` node over a Unix `socketpair`.
pub(crate) async fn dial_via_sidecar(_root_home: &Path, host: &str, port: u16) -> Result<BoxStream> {
    #[cfg(not(icebow_tsnet_ffi))]
    {
        let _ = (host, port);
        bail!("built-in Tailscale FFI library is not linked into this mobile build")
    }
    #[cfg(icebow_tsnet_ffi)]
    {
        use std::os::unix::io::{FromRawFd, IntoRawFd, OwnedFd};

        use crate::tailscale::format_host_port;

        #[cfg(target_os = "android")]
        {
            static IGNORE_SIGPIPE: std::sync::Once = std::sync::Once::new();
            IGNORE_SIGPIPE.call_once(|| unsafe {
                libc::signal(libc::SIGPIPE, libc::SIG_IGN);
            });
        }

        let addr = format_host_port(host, port);
        let c_addr = std::ffi::CString::new(addr)?;

        let mut fds = [-1 as libc::c_int; 2];
        #[cfg(target_os = "android")]
        let sock_type = libc::SOCK_STREAM | libc::SOCK_CLOEXEC;
        #[cfg(not(target_os = "android"))]
        let sock_type = libc::SOCK_STREAM;

        let rc = unsafe { libc::socketpair(libc::AF_UNIX, sock_type, 0, fds.as_mut_ptr()) };
        if rc != 0 {
            bail!("socketpair failed: {}", std::io::Error::last_os_error());
        }
        let (rust_fd, go_fd) = (fds[0], fds[1]);
        unsafe {
            #[cfg(not(target_os = "android"))]
            {
                libc::fcntl(rust_fd, libc::F_SETFD, libc::FD_CLOEXEC);
                libc::fcntl(go_fd, libc::F_SETFD, libc::FD_CLOEXEC);
            }
            #[cfg(target_vendor = "apple")]
            {
                let one: libc::c_int = 1;
                for fd in [rust_fd, go_fd] {
                    libc::setsockopt(
                        fd,
                        libc::SOL_SOCKET,
                        libc::SO_NOSIGPIPE,
                        (&one as *const libc::c_int).cast(),
                        std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                    );
                }
            }
        }

        // SAFETY: both FDs are valid, unshared Unix stream FDs owned exclusively by us.
        // Wrapping immediately guarantees zero FD leaks if this future is cancelled during a race.
        let std_stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(rust_fd) };
        let go_owned = unsafe { OwnedFd::from_raw_fd(go_fd) };

        let dial_res = tokio::task::spawn_blocking(move || {
            let mut err_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
            let raw_go_fd = go_owned.into_raw_fd();
            let res = unsafe { sys::icebow_tsnet_dial_fd(c_addr.as_ptr(), raw_go_fd, 15_000, &mut err_ptr) };
            if res != 0 { Err(anyhow::anyhow!("{}", take_c_error(err_ptr))) } else { Ok(()) }
        })
        .await;

        match dial_res {
            Ok(Ok(())) => {
                std_stream.set_nonblocking(true)?;
                let stream = tokio::net::UnixStream::from_std(std_stream)?;
                Ok(Box::new(TrackedTsnetStream::new(stream)))
            }
            Ok(Err(err)) => Err(err),
            Err(join_err) => Err(join_err.into()),
        }
    }
}
