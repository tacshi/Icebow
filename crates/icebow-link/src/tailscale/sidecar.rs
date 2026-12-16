//! Desktop `icebow-tsnet` sidecar supervisor and authenticated dial client.
//!
//! Privileged control (`start`, `listen`, `unlisten`, `set_allowed_targets`, `set_denied_pids`,
//! `logout`, `stop`) runs exclusively over the private stdin/stdout pipe between the owner process
//! and its child `icebow-tsnet`. Only outbound dialing to Icebow tailnet endpoints is exposed on the
//! token-authenticated local dial socket (`<ICEBOW_HOME>/tsnet/dial.sock` or Windows loopback).

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::{EmbeddedTailscaleState, EmbeddedTailscaleStatus};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    process::{Child, ChildStdin, Command},
    sync::{Semaphore, oneshot, watch},
};

use crate::tailscale::{
    ICEBOW_TSNET_PORT, TsnetConfig, default_tsnet_hostname, format_host_port, random_hex_32, write_private_file,
};

pub(crate) type ProxyEnvProvider = Arc<dyn Fn() -> (Vec<(&'static str, String)>, Vec<&'static str>) + Send + Sync>;

const CONTROL_TIMEOUT: Duration = Duration::from_secs(15);
const DIAL_CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
const DIAL_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const FORWARD_HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_FORWARD_HEADER_BYTES: u64 = 4096;
const MAX_FORWARD_INFLIGHT: usize = 64;
const MAX_UNIX_SOCK_LEN: usize = 96;

/// Trait-object async byte stream returned by sidecar or test dialers.
pub trait AsyncByteStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncByteStream for T {}
pub type BoxStream = Box<dyn AsyncByteStream>;

/// Callback invoked whenever an authenticated inbound tailnet TCP connection arrives on the
/// embedded `tsnet` listener.
pub(crate) type InboundHandler = Arc<dyn Fn(BoxStream, String) + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DialInfo {
    addr: String,
    token: String,
    pid: u32,
}

#[derive(Debug, Serialize)]
struct ControlReq<'a> {
    id: u64,
    op: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    state_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    control_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dial_listen: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dial_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    icebow_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forward_addr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forward_token: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    allowed_targets: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    denied_pids: Option<Vec<u32>>,
}

#[derive(Debug, Deserialize)]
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

#[derive(Debug, Deserialize)]
struct RawPeer {
    #[serde(default)]
    hostname: String,
    #[serde(default)]
    dns_name: String,
    #[serde(default)]
    ips: Vec<String>,
    #[serde(default)]
    os: String,
    #[serde(default)]
    online: bool,
}

impl RawPeer {
    fn into_proto(self) -> icebow_proto::TailscalePeer {
        icebow_proto::TailscalePeer {
            hostname: self.hostname,
            dns_name: (!self.dns_name.is_empty()).then_some(self.dns_name),
            ips: self.ips,
            os: (!self.os.is_empty()).then_some(self.os),
            online: self.online,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ControlResp {
    #[serde(default)]
    id: u64,
    #[serde(default)]
    event: String,
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: String,
    #[serde(default)]
    dial_addr: String,
    #[serde(default)]
    status: Option<RawStatus>,
    #[serde(default)]
    peers: Vec<RawPeer>,
}

#[derive(Debug, Deserialize)]
struct ForwardHeader {
    token: String,
    #[serde(default)]
    remote_addr: String,
}

#[derive(Debug, Deserialize)]
struct DialResp {
    ok: bool,
    #[serde(default)]
    error: String,
}

pub(crate) fn tsnet_dir(root_home: &Path) -> PathBuf {
    root_home.join("tsnet")
}

pub(crate) fn state_dir(root_home: &Path) -> PathBuf {
    tsnet_dir(root_home).join("state")
}

pub(crate) fn dial_info_path(root_home: &Path) -> PathBuf {
    tsnet_dir(root_home).join("dial.info")
}

pub(crate) fn owner_lock_path(root_home: &Path) -> PathBuf {
    tsnet_dir(root_home).join("owner.lock")
}

#[cfg(unix)]
pub(crate) fn dial_sock_path(root_home: &Path) -> PathBuf {
    tsnet_dir(root_home).join("dial.sock")
}

/// Locates the bundled `icebow-tsnet` sidecar binary on desktop platforms.
pub fn find_tsnet_binary() -> Option<PathBuf> {
    if cfg!(any(target_os = "ios", target_os = "android")) {
        return None;
    }
    if let Some(explicit) = std::env::var_os("ICEBOW_TSNET_BIN") {
        let path = PathBuf::from(explicit);
        if path.is_file() {
            return Some(path);
        }
    }
    let bin_name = if cfg!(windows) { "icebow-tsnet.exe" } else { "icebow-tsnet" };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return Some(sibling);
        }
        // Development cargo layout: target/{debug,release}/icebowd -> repo_root/build/tsnet/icebow-tsnet
        if let Some(repo) = dir.parent().and_then(Path::parent) {
            let built = repo.join("build").join("tsnet").join(bin_name);
            if built.is_file() {
                return Some(built);
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let built = cwd.join("build").join("tsnet").join(bin_name);
        if built.is_file() {
            return Some(built);
        }
    }
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths).map(|dir| dir.join(bin_name)).find(|candidate| candidate.is_file())
}

struct OwnerLock {
    _file: std::fs::File,
}

impl OwnerLock {
    fn acquire(root_home: &Path) -> Result<Self> {
        use std::io::Write;
        let dir = tsnet_dir(root_home);
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let path = owner_lock_path(root_home);

        #[cfg(unix)]
        let mut file = {
            use std::os::unix::{fs::OpenOptionsExt, io::AsRawFd};
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(&path)?;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.raw_os_error() == Some(libc::EAGAIN) {
                    bail!("another Icebow process already owns built-in Tailscale for {}", root_home.display());
                }
                return Err(err).context("flock owner.lock");
            }
            file
        };

        #[cfg(windows)]
        let mut file = {
            use std::os::windows::fs::OpenOptionsExt;
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&path)
            {
                Ok(f) => f,
                Err(err) if err.raw_os_error() == Some(32) || err.raw_os_error() == Some(33) => {
                    bail!("another Icebow process already owns built-in Tailscale for {}", root_home.display());
                }
                Err(err) => return Err(err).context("lock owner.lock"),
            }
        };

        #[cfg(not(any(unix, windows)))]
        let mut file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(&path)?;

        let _ = file.set_len(0);
        let _ = writeln!(file, "{}", std::process::id());
        let _ = file.flush();
        Ok(Self { _file: file })
    }
}

struct RunningChild {
    root_home: PathBuf,
    _lock: OwnerLock,
    child: Child,
    stdin: Option<Arc<tokio::sync::Mutex<ChildStdin>>>,
    pending: Arc<Mutex<HashMap<u64, oneshot::Sender<ControlResp>>>>,
    next_id: AtomicU64,
    stopping: Arc<AtomicBool>,
    reader_task: tokio::task::JoinHandle<()>,
    forward_task: Option<tokio::task::JoinHandle<()>>,
    forward_addr: String,
    forward_token: String,
    listening: bool,
}

impl Drop for RunningChild {
    fn drop(&mut self) {
        self.stopping.store(true, Ordering::Release);
        if let Some(task) = self.forward_task.take() {
            task.abort();
        }
        self.reader_task.abort();
        self.stdin.take();
        let _ = self.child.start_kill();
        let _ = std::fs::remove_file(dial_info_path(&self.root_home));
        #[cfg(unix)]
        let _ = std::fs::remove_file(dial_sock_path(&self.root_home));
    }
}

impl RunningChild {
    async fn request(&self, mut req: ControlReq<'_>) -> Result<ControlResp> {
        let Some(stdin_arc) = self.stdin.as_ref() else {
            bail!("icebow-tsnet stdin closed");
        };
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        req.id = id;
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).insert(id, tx);
        let mut line = serde_json::to_vec(&req)?;
        line.push(b'\n');
        {
            let mut stdin = stdin_arc.lock().await;
            if let Err(err) = stdin.write_all(&line).await {
                self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                return Err(err).context("write to icebow-tsnet stdin");
            }
            let _ = stdin.flush().await;
        }
        let resp = tokio::time::timeout(CONTROL_TIMEOUT, rx)
            .await
            .context("timed out waiting for icebow-tsnet")?
            .context("icebow-tsnet exited while handling command")?;
        if !resp.ok {
            bail!("icebow-tsnet {} failed: {}", req.op, resp.error);
        }
        Ok(resp)
    }
}

/// Long-lived supervisor for a single `icebow-tsnet` process scoped to `root_home`.
///
/// Decoupled from `icebow_link::Listening` so relay/proxy relistens in `icebowd` re-attach their
/// inbound handler without tearing down the tailnet node.
pub struct TsnetSupervisor {
    root_home: PathBuf,
    proxy_env: ProxyEnvProvider,
    runtime: Option<tokio::runtime::Handle>,
    inbound: Arc<Mutex<Option<InboundHandler>>>,
    running: tokio::sync::Mutex<Option<RunningChild>>,
    last_config: Mutex<TsnetConfig>,
    status_tx: watch::Sender<EmbeddedTailscaleStatus>,
    status_rx: watch::Receiver<EmbeddedTailscaleStatus>,
    allowed_targets: Mutex<Vec<String>>,
    denied_pids: Mutex<Vec<u32>>,
    want_listen: Mutex<bool>,
}

impl TsnetSupervisor {
    pub fn new(root_home: PathBuf) -> Arc<Self> {
        Self::new_with_runtime(root_home, Arc::new(|| (Vec::new(), Vec::new())), None)
    }

    pub(crate) fn new_with_runtime(
        root_home: PathBuf,
        proxy_env: ProxyEnvProvider,
        runtime: Option<tokio::runtime::Handle>,
    ) -> Arc<Self> {
        let available = find_tsnet_binary().is_some();
        let initial = EmbeddedTailscaleStatus { available, ..EmbeddedTailscaleStatus::default() };
        let (status_tx, status_rx) = watch::channel(initial);
        Arc::new(Self {
            root_home,
            proxy_env,
            runtime,
            inbound: Arc::new(Mutex::new(None)),
            running: tokio::sync::Mutex::new(None),
            last_config: Mutex::new(TsnetConfig::default()),
            status_tx,
            status_rx,
            allowed_targets: Mutex::new(Vec::new()),
            denied_pids: Mutex::new(Vec::new()),
            want_listen: Mutex::new(false),
        })
    }

    fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.runtime.clone().unwrap_or_else(tokio::runtime::Handle::current)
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
        st.available = find_tsnet_binary().is_some();
        st
    }

    pub fn watch_status(&self) -> watch::Receiver<EmbeddedTailscaleStatus> {
        self.status_rx.clone()
    }

    /// Attaches or replaces the inbound `tsnet` connection handler (called when `Listening` binds)
    /// without restarting `icebow-tsnet`.
    pub(crate) fn attach_inbound(&self, handler: InboundHandler) {
        *self.inbound.lock().unwrap_or_else(|e| e.into_inner()) = Some(handler);
    }

    /// Detaches the inbound handler when `Listening` closes while keeping `icebow-tsnet` alive.
    pub(crate) fn detach_inbound(&self) {
        *self.inbound.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[cfg(test)]
    pub(crate) fn inject_test_inbound(&self, stream: BoxStream, remote_addr: String) {
        if let Some(handler) = self.inbound.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            handler(stream, remote_addr);
        }
    }

    /// Starts (or reconfigures) `icebow-tsnet` for `cfg`. When `listen` is true, also opens the
    /// inbound tailnet TCP listener on port `ICEBOW_TSNET_PORT` (`44330`).
    pub async fn start(&self, cfg: TsnetConfig, auth_key: Option<String>, listen: bool) -> Result<()> {
        let mut slot = self.running.lock().await;
        self.start_locked(&mut slot, cfg, auth_key, listen).await
    }

    async fn start_locked(
        &self,
        slot: &mut Option<RunningChild>,
        cfg: TsnetConfig,
        auth_key: Option<String>,
        listen: bool,
    ) -> Result<()> {
        let res = self.start_inner(slot, cfg.clone(), auth_key, listen).await;
        if let Err(ref err) = res {
            let _ = self.status_tx.send(EmbeddedTailscaleStatus {
                available: find_tsnet_binary().is_some(),
                enabled: cfg.enabled,
                state: EmbeddedTailscaleState::Error,
                hostname: cfg.hostname,
                control_url: cfg.control_url,
                error: Some(format!("{err:#}")),
                ..EmbeddedTailscaleStatus::default()
            });
        }
        res
    }

    async fn start_inner(
        &self,
        slot: &mut Option<RunningChild>,
        cfg: TsnetConfig,
        auth_key: Option<String>,
        listen: bool,
    ) -> Result<()> {
        let Some(bin) = find_tsnet_binary() else {
            bail!("Built-in Tailscale is not installed in this build.");
        };

        *self.last_config.lock().unwrap_or_else(|e| e.into_inner()) = cfg.clone();
        *self.want_listen.lock().unwrap_or_else(|e| e.into_inner()) = listen;

        if let Some(existing) = slot.take() {
            self.teardown_child(existing).await;
        }

        let lock = OwnerLock::acquire(&self.root_home)?;
        let state = state_dir(&self.root_home);
        std::fs::create_dir_all(&state)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o700));
        }

        let hostname = cfg
            .hostname
            .clone()
            .filter(|h| !h.trim().is_empty())
            .unwrap_or_else(|| default_tsnet_hostname(detected_machine_name().as_deref()));

        let handle = self.runtime_handle();

        // Bind Rust's local accept listener on `handle`'s reactor without holding `EnterGuard`
        // across `.await` points (keeping `start()` `Send`).
        let forward_listener = {
            let std_ln = std::net::TcpListener::bind(("127.0.0.1", 0))?;
            std_ln.set_nonblocking(true)?;
            let _rt_guard = handle.enter();
            TcpListener::from_std(std_ln)?
        };
        let forward_addr = format!("tcp:{}", forward_listener.local_addr()?);
        let forward_token = random_hex_32()?;
        let inbound = self.inbound.clone();
        let expected_fwd_token = forward_token.clone();
        let forward_limit = Arc::new(Semaphore::new(MAX_FORWARD_INFLIGHT));
        let forward_task = handle.spawn(async move {
            loop {
                let Ok((stream, _)) = forward_listener.accept().await else {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let Ok(permit) = forward_limit.clone().try_acquire_owned() else {
                    drop(stream);
                    continue;
                };
                let inbound = inbound.clone();
                let expected = expected_fwd_token.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    handle_forwarded_inbound(stream, &expected, inbound).await;
                });
            }
        });

        let mut cmd = Command::new(&bin);
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        // Apply Icebow's outbound proxy environment so control-plane & DERP HTTPS traffic honors
        // `ProxyMode::{System, None, Custom}`.
        let (env_set, env_remove) = (self.proxy_env)();
        for key in env_remove {
            cmd.env_remove(key);
        }
        for (key, value) in env_set {
            cmd.env(key, value);
        }

        let mut child = {
            let _rt_guard = handle.enter();
            cmd.spawn().with_context(|| format!("spawn {}", bin.display()))?
        };
        let stdin = child.stdin.take().context("icebow-tsnet missing stdin")?;
        let stdout = child.stdout.take().context("icebow-tsnet missing stdout")?;

        let pending: Arc<Mutex<HashMap<u64, oneshot::Sender<ControlResp>>>> = Arc::new(Mutex::new(HashMap::new()));
        let pending_reader = pending.clone();
        let status_tx = self.status_tx.clone();
        let enabled_flag = cfg.enabled;
        let stopping = Arc::new(AtomicBool::new(false));
        let stopping_reader = stopping.clone();
        let crash_root = self.root_home.clone();
        let crash_hostname = Some(hostname.clone());
        let crash_control_url = cfg.control_url.clone();
        let reader_task = handle.spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(resp) = serde_json::from_str::<ControlResp>(&line) else {
                    continue;
                };
                if resp.event == "status" {
                    if let Some(raw) = resp.status {
                        let _ = status_tx.send(raw.into_proto(enabled_flag));
                    }
                    continue;
                }
                if resp.id != 0
                    && let Some(tx) = pending_reader.lock().unwrap_or_else(|e| e.into_inner()).remove(&resp.id)
                {
                    let _ = tx.send(resp);
                }
            }
            // Process exited: fail any pending requests.
            let drained: Vec<_> = pending_reader.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
            for (_, tx) in drained {
                let _ = tx.send(ControlResp {
                    id: 0,
                    event: String::new(),
                    ok: false,
                    error: "icebow-tsnet exited".to_owned(),
                    dial_addr: String::new(),
                    status: None,
                    peers: Vec::new(),
                });
            }
            if !stopping_reader.load(Ordering::Acquire) {
                let _ = std::fs::remove_file(dial_info_path(&crash_root));
                #[cfg(unix)]
                let _ = std::fs::remove_file(dial_sock_path(&crash_root));
                let _ = status_tx.send(EmbeddedTailscaleStatus {
                    available: find_tsnet_binary().is_some(),
                    enabled: enabled_flag,
                    state: EmbeddedTailscaleState::Error,
                    hostname: crash_hostname,
                    control_url: crash_control_url,
                    error: Some("Built-in Tailscale stopped unexpectedly.".to_owned()),
                    ..EmbeddedTailscaleStatus::default()
                });
            }
        });

        let dial_token = random_hex_32()?;
        let dial_listen = preferred_dial_listen(&self.root_home);

        let mut running = RunningChild {
            root_home: self.root_home.clone(),
            _lock: lock,
            child,
            stdin: Some(Arc::new(tokio::sync::Mutex::new(stdin))),
            pending,
            next_id: AtomicU64::new(1),
            stopping,
            reader_task,
            forward_task: Some(forward_task),
            forward_addr: forward_addr.clone(),
            forward_token: forward_token.clone(),
            listening: false,
        };

        let _ = self.status_tx.send(EmbeddedTailscaleStatus {
            available: true,
            enabled: cfg.enabled,
            state: EmbeddedTailscaleState::Starting,
            hostname: Some(hostname.clone()),
            control_url: cfg.control_url.clone(),
            ..EmbeddedTailscaleStatus::default()
        });

        let start_resp = running
            .request(ControlReq {
                id: 0,
                op: "start",
                state_dir: Some(state.to_string_lossy().into_owned()),
                hostname: Some(hostname),
                control_url: cfg.control_url.clone(),
                auth_key,
                dial_listen: Some(dial_listen),
                dial_token: Some(dial_token.clone()),
                icebow_port: Some(ICEBOW_TSNET_PORT),
                port: None,
                forward_addr: None,
                forward_token: None,
                allowed_targets: None,
                denied_pids: None,
            })
            .await?;

        if !start_resp.dial_addr.is_empty() {
            let info = DialInfo { addr: start_resp.dial_addr, token: dial_token, pid: std::process::id() };
            let _ = write_private_file(&dial_info_path(&self.root_home), &serde_json::to_vec(&info)?);
        }

        let allowed = self.allowed_targets.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !allowed.is_empty() {
            let _ = running
                .request(ControlReq {
                    id: 0,
                    op: "set_allowed_targets",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: None,
                    forward_addr: None,
                    forward_token: None,
                    allowed_targets: Some(allowed),
                    denied_pids: None,
                })
                .await;
        }
        let denied = self.denied_pids.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !denied.is_empty() {
            let _ = running
                .request(ControlReq {
                    id: 0,
                    op: "set_denied_pids",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: None,
                    forward_addr: None,
                    forward_token: None,
                    allowed_targets: None,
                    denied_pids: Some(denied),
                })
                .await;
        }

        if listen {
            running
                .request(ControlReq {
                    id: 0,
                    op: "listen",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: Some(ICEBOW_TSNET_PORT),
                    forward_addr: Some(forward_addr),
                    forward_token: Some(forward_token),
                    allowed_targets: None,
                    denied_pids: None,
                })
                .await?;
            running.listening = true;
        }

        *slot = Some(running);
        Ok(())
    }

    /// Toggles inbound tailnet TCP listening on an already-running `icebow-tsnet` node without
    /// restarting the node.
    pub async fn set_listening(&self, listen: bool) -> Result<()> {
        *self.want_listen.lock().unwrap_or_else(|e| e.into_inner()) = listen;
        let mut slot = self.running.lock().await;
        let Some(running) = slot.as_mut() else {
            return Ok(());
        };
        if running.listening == listen {
            return Ok(());
        }
        if listen {
            running
                .request(ControlReq {
                    id: 0,
                    op: "listen",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: Some(ICEBOW_TSNET_PORT),
                    forward_addr: Some(running.forward_addr.clone()),
                    forward_token: Some(running.forward_token.clone()),
                    allowed_targets: None,
                    denied_pids: None,
                })
                .await?;
        } else {
            let _ = running
                .request(ControlReq {
                    id: 0,
                    op: "unlisten",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: None,
                    forward_addr: None,
                    forward_token: None,
                    allowed_targets: None,
                    denied_pids: None,
                })
                .await;
        }
        running.listening = listen;
        Ok(())
    }

    /// Pushes an updated allowlist of non-default peer `host:port` endpoints to `icebow-tsnet`.
    pub async fn set_allowed_targets(&self, targets: Vec<String>) {
        *self.allowed_targets.lock().unwrap_or_else(|e| e.into_inner()) = targets.clone();
        let slot = self.running.lock().await;
        if let Some(running) = slot.as_ref() {
            let _ = running
                .request(ControlReq {
                    id: 0,
                    op: "set_allowed_targets",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: None,
                    forward_addr: None,
                    forward_token: None,
                    allowed_targets: Some(targets),
                    denied_pids: None,
                })
                .await;
        }
    }

    /// Queries all peers currently visible on the embedded Tailscale tailnet.
    pub async fn peers(&self) -> Result<Vec<icebow_proto::TailscalePeer>> {
        let slot = self.running.lock().await;
        let Some(running) = slot.as_ref() else {
            bail!("built-in Tailscale is not running");
        };
        let resp = running
            .request(ControlReq {
                id: 0,
                op: "peers",
                state_dir: None,
                hostname: None,
                control_url: None,
                auth_key: None,
                dial_listen: None,
                dial_token: None,
                icebow_port: None,
                port: None,
                forward_addr: None,
                forward_token: None,
                allowed_targets: None,
                denied_pids: None,
            })
            .await?;
        Ok(resp.peers.into_iter().map(RawPeer::into_proto).collect())
    }

    /// Opens a raw TCP stream through the built-in `icebow-tsnet` node to an allowlisted
    /// `host:port` peer on the tailnet (e.g. a Rex server's `:443` HTTPS/WebSocket endpoint).
    pub async fn dial_raw(&self, host: &str, port: u16) -> Result<BoxStream> {
        dial_via_sidecar(&self.root_home, host, port).await
    }

    /// Pushes plugin PIDs that must be rejected on `dial.sock`.
    pub async fn set_denied_pids(&self, pids: Vec<u32>) {
        *self.denied_pids.lock().unwrap_or_else(|e| e.into_inner()) = pids.clone();
        let slot = self.running.lock().await;
        if let Some(running) = slot.as_ref() {
            let _ = running
                .request(ControlReq {
                    id: 0,
                    op: "set_denied_pids",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: None,
                    forward_addr: None,
                    forward_token: None,
                    allowed_targets: None,
                    denied_pids: Some(pids),
                })
                .await;
        }
    }

    /// Restarts `icebow-tsnet` with fresh proxy environment variables if currently running.
    pub async fn restart_for_proxy(&self) -> Result<()> {
        let mut slot = self.running.lock().await;
        if slot.is_none() {
            return Ok(());
        }
        let cfg = self.last_config.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !cfg.enabled {
            return Ok(());
        }
        let listen = *self.want_listen.lock().unwrap_or_else(|e| e.into_inner());
        self.start_locked(&mut slot, cfg, None, listen).await
    }

    /// Nudges `icebow-tsnet` on wake / OS network route changes so magicsock rebinds and refreshes
    /// DERP connections synchronously.
    pub async fn network_change(&self) {
        let slot = self.running.lock().await;
        if let Some(running) = slot.as_ref() {
            let _ = running
                .request(ControlReq {
                    id: 0,
                    op: "network_change",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: None,
                    forward_addr: None,
                    forward_token: None,
                    allowed_targets: None,
                    denied_pids: None,
                })
                .await;
        }
    }

    /// Logs out from the tailnet, wipes persisted `state/`, and stops `icebow-tsnet`.
    pub async fn logout(&self) -> Result<()> {
        let mut slot = self.running.lock().await;
        if let Some(running) = slot.take() {
            let _ = running
                .request(ControlReq {
                    id: 0,
                    op: "logout",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: None,
                    forward_addr: None,
                    forward_token: None,
                    allowed_targets: None,
                    denied_pids: None,
                })
                .await;
            self.teardown_child(running).await;
        }
        let state = state_dir(&self.root_home);
        if state.exists() {
            let _ = std::fs::remove_dir_all(&state);
        }
        *self.last_config.lock().unwrap_or_else(|e| e.into_inner()) = TsnetConfig::default();
        let _ = self.status_tx.send(EmbeddedTailscaleStatus {
            available: find_tsnet_binary().is_some(),
            enabled: false,
            state: EmbeddedTailscaleState::Off,
            ..EmbeddedTailscaleStatus::default()
        });
        Ok(())
    }

    /// Stops `icebow-tsnet` cleanly while keeping persisted `state/` for future restarts.
    pub async fn stop(&self) {
        let mut slot = self.running.lock().await;
        if let Some(running) = slot.take() {
            let _ = running
                .request(ControlReq {
                    id: 0,
                    op: "stop",
                    state_dir: None,
                    hostname: None,
                    control_url: None,
                    auth_key: None,
                    dial_listen: None,
                    dial_token: None,
                    icebow_port: None,
                    port: None,
                    forward_addr: None,
                    forward_token: None,
                    allowed_targets: None,
                    denied_pids: None,
                })
                .await;
            self.teardown_child(running).await;
        }
        let cfg = {
            let mut last = self.last_config.lock().unwrap_or_else(|e| e.into_inner());
            last.enabled = false;
            last.clone()
        };
        let _ = self.status_tx.send(EmbeddedTailscaleStatus {
            available: find_tsnet_binary().is_some(),
            enabled: false,
            state: EmbeddedTailscaleState::Off,
            hostname: cfg.hostname,
            control_url: cfg.control_url,
            ..EmbeddedTailscaleStatus::default()
        });
    }

    async fn teardown_child(&self, mut running: RunningChild) {
        running.stopping.store(true, Ordering::Release);
        if let Some(task) = running.forward_task.take() {
            task.abort();
        }
        running.stdin.take();
        let waited = tokio::time::timeout(Duration::from_secs(3), running.child.wait()).await;
        if waited.is_err() {
            let _ = running.child.kill().await;
            let _ = running.child.wait().await;
        }
        running.reader_task.abort();
        let _ = std::fs::remove_file(dial_info_path(&self.root_home));
        #[cfg(unix)]
        let _ = std::fs::remove_file(dial_sock_path(&self.root_home));
    }
}

/// Desktop sidecar nudging is driven explicitly via [`TsnetSupervisor::network_change`];
/// dial-failure auto-nudging is mobile-only.
pub(crate) async fn nudge_on_dial_failure() {}

fn detected_machine_name() -> Option<String> {
    if let Ok(name) = std::env::var("COMPUTERNAME")
        && !name.trim().is_empty()
    {
        return Some(name);
    }
    if cfg!(target_os = "macos")
        && let Ok(out) = std::process::Command::new("scutil").args(["--get", "ComputerName"]).output()
        && out.status.success()
        && let Ok(name) = String::from_utf8(out.stdout)
        && !name.trim().is_empty()
    {
        return Some(name.trim().to_owned());
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().split('.').next().unwrap_or_default().to_owned())
        .filter(|s| !s.is_empty())
}

fn preferred_dial_listen(root_home: &Path) -> String {
    #[cfg(unix)]
    {
        let sock = dial_sock_path(root_home);
        if sock.as_os_str().len() < MAX_UNIX_SOCK_LEN {
            return format!("unix:{}", sock.display());
        }
    }
    let _ = root_home;
    "tcp:127.0.0.1:0".to_owned()
}

async fn handle_forwarded_inbound(
    stream: TcpStream,
    expected_token: &str,
    inbound: Arc<Mutex<Option<InboundHandler>>>,
) {
    let _ = stream.set_nodelay(true);
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let Ok(Ok(n)) =
        tokio::time::timeout(FORWARD_HEADER_TIMEOUT, (&mut reader).take(MAX_FORWARD_HEADER_BYTES).read_line(&mut line))
            .await
    else {
        return;
    };
    if n == 0 || !line.ends_with('\n') {
        return;
    }
    let Ok(hdr) = serde_json::from_str::<ForwardHeader>(&line) else {
        return;
    };
    if !constant_time_eq(hdr.token.as_bytes(), expected_token.as_bytes()) {
        return;
    }
    let handler = inbound.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(handler) = handler {
        // Reassemble any buffered bytes so TLS ClientHello bytes are never lost.
        let buffered = reader.buffer().to_vec();
        let stream = reader.into_inner();
        let boxed: BoxStream =
            if buffered.is_empty() { Box::new(stream) } else { Box::new(PrefixedStream::new(buffered, stream)) };
        handler(boxed, hdr.remote_addr);
    }
}

/// Dials a tailnet target through the local `icebow-tsnet` sidecar for `root_home` (whether owned
/// by `icebowd` or by the desktop app in `LocalHost::Off` mode).
pub(crate) async fn dial_via_sidecar(root_home: &Path, host: &str, port: u16) -> Result<BoxStream> {
    let raw = std::fs::read(dial_info_path(root_home)).context("built-in Tailscale is not running")?;
    let info: DialInfo = serde_json::from_slice(&raw).context("corrupt dial.info")?;
    let stream: BoxStream = tokio::time::timeout(DIAL_CONNECT_TIMEOUT, connect_dial_endpoint(&info.addr))
        .await
        .context("built-in Tailscale dial socket connect timed out")??;
    let req = serde_json::json!({
        "token": info.token,
        "addr": format_host_port(host, port),
    });
    let mut req_bytes = serde_json::to_vec(&req)?;
    req_bytes.push(b'\n');

    let mut reader = BufReader::new(stream);
    tokio::time::timeout(DIAL_HANDSHAKE_TIMEOUT, reader.get_mut().write_all(&req_bytes))
        .await
        .context("dial.sock write timed out")??;
    tokio::time::timeout(DIAL_HANDSHAKE_TIMEOUT, reader.get_mut().flush())
        .await
        .context("dial.sock flush timed out")??;

    let mut resp_line = String::new();
    let n = tokio::time::timeout(
        DIAL_HANDSHAKE_TIMEOUT,
        (&mut reader).take(MAX_FORWARD_HEADER_BYTES).read_line(&mut resp_line),
    )
    .await
    .context("dial.sock response timed out")??;
    if n == 0 || !resp_line.ends_with('\n') {
        bail!("dial.sock closed unexpectedly");
    }
    let resp: DialResp = serde_json::from_str(&resp_line).context("invalid dial.sock response")?;
    if !resp.ok {
        bail!("icebow-tsnet dial failed: {}", resp.error);
    }

    let buffered = reader.buffer().to_vec();
    let inner = reader.into_inner();
    if buffered.is_empty() { Ok(inner) } else { Ok(Box::new(PrefixedStream::new(buffered, inner))) }
}

async fn connect_dial_endpoint(spec: &str) -> Result<BoxStream> {
    #[cfg(unix)]
    if let Some(path) = spec.strip_prefix("unix:") {
        let stream = tokio::net::UnixStream::connect(path).await.with_context(|| format!("connect {path}"))?;
        return Ok(Box::new(stream));
    }
    let addr = spec.strip_prefix("tcp:").unwrap_or(spec);
    let stream = TcpStream::connect(addr).await.with_context(|| format!("connect {addr}"))?;
    let _ = stream.set_nodelay(true);
    Ok(Box::new(stream))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

struct PrefixedStream<S> {
    prefix: Vec<u8>,
    cursor: usize,
    inner: S,
}

impl<S> PrefixedStream<S> {
    fn new(prefix: Vec<u8>, inner: S) -> Self {
        Self { prefix, cursor: 0, inner }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for PrefixedStream<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        if self.cursor < self.prefix.len() {
            let avail = &self.prefix[self.cursor..];
            let take = avail.len().min(buf.remaining());
            buf.put_slice(&avail[..take]);
            self.cursor += take;
            return std::task::Poll::Ready(Ok(()));
        }
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PrefixedStream<S> {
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
