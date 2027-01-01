//! Built-in Tailscale on a desktop: the `icebow-tsnet` program that this one starts and looks after.
//!
//! Privileged control (`start`, `listen`, `unlisten`, `set_allowed_targets`, `set_denied_pids`,
//! `logout`, `stop`) runs exclusively over the private stdin/stdout pipe between the owner process
//! and its child `icebow-tsnet`. Only outbound dialing to Icebow tailnet endpoints is exposed on the
//! token-authenticated local dial socket (`<ICEBOW_HOME>/tsnet/dial.sock` or Windows loopback).

use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use icebow_proto::EmbeddedTailscaleStatus;
use tokio::{
    process::{Child, Command},
    sync::watch,
    task::JoinSet,
};

use super::{
    cli::{ICEBOW_TSNET_PORT, default_tsnet_hostname},
    config::{self, ProxyEnvProvider, tsnet_dir},
    control::{Ask, Control},
    dial_socket::{DialFiles, dial_via_sidecar},
    inbound::{Inbound, Taker},
    random_hex_32,
    raw::RawPeer,
    standing::Standing,
    stream::{BoxStream, InboundHandler},
};
use crate::{
    TsnetConfig, kept,
    private::{self, Lock},
};

/// How long it has to end by itself once it is told to.
const ENDS: Duration = Duration::from_secs(3);

/// Locates the bundled `icebow-tsnet` sidecar binary on desktop platforms.
pub fn find_tsnet_binary() -> Option<PathBuf> {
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

/// Whether built-in Tailscale is available: in this build, or beside this program.
pub fn is_tsnet_available() -> bool {
    find_tsnet_binary().is_some()
}

/// A program that runs. It is ended with this.
struct Running {
    control: Control,
    inbound: Inbound,
    /// Whether what comes in is to be listened for, and whether it is.
    to_listen: bool,
    listening: bool,
    /// What there is to run for it here.
    tasks: JoinSet<()>,
    child: Child,
    files: DialFiles,
    _lock: Lock,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.control.close();
        let _ = self.child.start_kill();
        self.files.remove();
    }
}

impl Running {
    async fn listen(&mut self, listen: bool) -> Result<()> {
        self.to_listen = listen;
        if self.listening != listen {
            if listen {
                self.control.ask(&self.inbound.listen(ICEBOW_TSNET_PORT)).await?;
            } else {
                let _ = self.control.ask(&Ask::Unlisten).await;
            }
            self.listening = listen;
        }
        Ok(())
    }

    /// Has it end, and waits for that.
    async fn end(mut self) {
        self.control.close();
        if tokio::time::timeout(ENDS, self.child.wait()).await.is_err() {
            let _ = self.child.kill().await;
        }
        self.tasks.shutdown().await;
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
    standing: Arc<Standing>,
    inbound: Taker,
    /// Held for as long as it takes to start or stop, or to have it listen.
    running: tokio::sync::Mutex<Option<Running>>,
    /// An end to ask the one that runs from, for what need not wait for that.
    control: Mutex<Option<Control>>,
    allowed_targets: Mutex<Vec<String>>,
    denied_pids: Mutex<Vec<u32>>,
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
        Arc::new(Self {
            root_home,
            proxy_env,
            runtime,
            standing: Arc::new(Standing::new(is_tsnet_available)),
            inbound: Taker::default(),
            running: tokio::sync::Mutex::default(),
            control: Mutex::default(),
            allowed_targets: Mutex::default(),
            denied_pids: Mutex::default(),
        })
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

    /// Attaches or replaces the inbound `tsnet` connection handler (called when `Listening` binds)
    /// without restarting `icebow-tsnet`.
    pub(crate) fn attach_inbound(&self, handler: InboundHandler) {
        *self.inbound.lock().unwrap_or_else(|e| e.into_inner()) = Some(handler);
    }

    /// Detaches the inbound handler when `Listening` closes while keeping `icebow-tsnet` alive.
    pub(crate) fn detach_inbound(&self) {
        *self.inbound.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Starts (or reconfigures) `icebow-tsnet` for `cfg`. When `listen` is true, also opens the
    /// inbound tailnet TCP listener on port `ICEBOW_TSNET_PORT` (`44330`).
    pub async fn start(&self, cfg: TsnetConfig, auth_key: Option<String>, listen: bool) -> Result<()> {
        let mut running = self.running.lock().await;
        self.start_afresh(&mut running, find_tsnet_binary(), cfg, auth_key, listen).await
    }

    async fn start_afresh(
        &self,
        running: &mut Option<Running>,
        program: Option<PathBuf>,
        cfg: TsnetConfig,
        auth_key: Option<String>,
        listen: bool,
    ) -> Result<()> {
        self.standing.starts_by(&cfg);
        let started = async {
            let program = program.context("Built-in Tailscale is not installed in this build.")?;
            if let Some(earlier) = running.take() {
                earlier.end().await;
            }
            self.run(&program, cfg, auth_key, listen).await
        };
        match started.await {
            Ok(now) => {
                *running = Some(now);
                Ok(())
            }
            Err(why) => {
                self.standing.failed(None, format!("{why:#}"));
                Err(why)
            }
        }
    }

    async fn run(&self, program: &Path, cfg: TsnetConfig, auth_key: Option<String>, listen: bool) -> Result<Running> {
        private::make_folder(&tsnet_dir(&self.root_home))?;
        let Some(lock) = Lock::take(&tsnet_dir(&self.root_home).join("owner.lock"))? else {
            bail!("another Icebow process already owns built-in Tailscale for {}", self.root_home.display());
        };
        let state_dir = config::make_state_dir(&self.root_home)?;
        let runtime = self.runtime.clone().unwrap_or_else(tokio::runtime::Handle::current);
        let hostname = match cfg.hostname.filter(|name| !name.trim().is_empty()) {
            Some(name) => name,
            // The system may have to be asked for it, which takes a while.
            None => default_tsnet_hostname(runtime.spawn_blocking(kept::machine_name).await?.as_deref()),
        };
        let files = DialFiles::of(&self.root_home);
        let mut tasks = JoinSet::new();

        // Neither of these is to be made outside of the runtime, nor is that to be entered across an `await`.
        let (child, control, inbound) = {
            let _within = runtime.enter();
            let (inbound, takes) = Inbound::open(Arc::clone(&self.inbound))?;
            tasks.spawn(takes);
            let mut child = self.command(program).spawn().with_context(|| format!("spawn {}", program.display()))?;
            let stdin = child.stdin.take().context("icebow-tsnet missing stdin")?;
            let stdout = child.stdout.take().context("icebow-tsnet missing stdout")?;
            let tells = Arc::clone(&self.standing);
            let (control, runs) = Control::over(stdin, stdout, move |raw| tells.says(raw));
            let (standing, name, files) = (Arc::clone(&self.standing), hostname.clone(), files.clone());
            tasks.spawn(async move {
                if runs.await {
                    files.remove();
                    standing.failed(Some(&name), "Built-in Tailscale stopped unexpectedly.".to_owned());
                }
            });
            (child, control, inbound)
        };
        let mut running = Running {
            control,
            inbound,
            to_listen: listen,
            listening: false,
            tasks,
            child,
            files: files.clone(),
            _lock: lock,
        };

        self.standing.starts_as(&hostname);
        let dial_token = random_hex_32()?;
        let started = running.control.ask(&Ask::Start {
            state_dir,
            hostname,
            control_url: cfg.control_url,
            auth_key,
            dial_listen: files.listen_at(),
            dial_token: dial_token.clone(),
            icebow_port: ICEBOW_TSNET_PORT,
        });
        let dial_addr = started.await?.dial_addr;
        if !dial_addr.is_empty() {
            let _ = files.tell(dial_addr, dial_token);
        }

        // From here on, whoever changes one of these tells it so as well.
        *self.control.lock().unwrap_or_else(|e| e.into_inner()) = Some(running.control.clone());
        self.tell(&self.allowed_targets, |_| {}, |allowed_targets| Ask::SetAllowedTargets { allowed_targets }).await;
        self.tell(&self.denied_pids, |_| {}, |denied_pids| Ask::SetDeniedPids { denied_pids }).await;

        running.listen(listen).await?;
        Ok(running)
    }

    fn command(&self, program: &Path) -> Command {
        let mut command = Command::new(program);
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        // Apply Icebow's outbound proxy environment so control-plane & DERP HTTPS traffic honors
        // `ProxyMode::{System, None, Custom}`.
        let (set, remove) = (self.proxy_env)();
        for key in remove {
            command.env_remove(key);
        }
        command.envs(set);
        command
    }

    fn control(&self) -> Option<Control> {
        self.control.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Has `kept` changed by `change`, and tells the one that runs what it is now. It is asked while `kept`
    /// is held, so that of two changes the later one is also the last to be told.
    async fn tell<T: Clone>(&self, kept: &Mutex<Vec<T>>, change: impl FnOnce(&mut Vec<T>), ask: fn(Vec<T>) -> Ask) {
        let told = {
            let mut kept = kept.lock().unwrap_or_else(|e| e.into_inner());
            change(&mut kept);
            self.control().map(|control| control.ask(&ask(kept.clone())))
        };
        if let Some(told) = told {
            let _ = told.await;
        }
    }

    /// Toggles inbound tailnet TCP listening on an already-running `icebow-tsnet` node without
    /// restarting the node.
    pub async fn set_listening(&self, listen: bool) -> Result<()> {
        match &mut *self.running.lock().await {
            Some(running) => running.listen(listen).await,
            None => Ok(()),
        }
    }

    /// Pushes an updated allowlist of non-default peer `host:port` endpoints to `icebow-tsnet`.
    pub async fn set_allowed_targets(&self, targets: Vec<String>) {
        let ask = |allowed_targets| Ask::SetAllowedTargets { allowed_targets };
        self.tell(&self.allowed_targets, |kept| *kept = targets, ask).await;
    }

    /// Pushes plugin PIDs that must be rejected on `dial.sock`.
    pub async fn set_denied_pids(&self, pids: Vec<u32>) {
        self.tell(&self.denied_pids, |kept| *kept = pids, |denied_pids| Ask::SetDeniedPids { denied_pids }).await;
    }

    /// Queries all peers currently visible on the embedded Tailscale tailnet.
    pub async fn peers(&self) -> Result<Vec<icebow_proto::TailscalePeer>> {
        let control = self.control().context("built-in Tailscale is not running")?;
        Ok(control.ask(&Ask::Peers).await?.peers.into_iter().map(RawPeer::into_proto).collect())
    }

    /// Opens a raw TCP stream through the built-in `icebow-tsnet` node to an allowlisted
    /// `host:port` peer on the tailnet (e.g. a Rex server's `:443` HTTPS/WebSocket endpoint).
    pub async fn dial_raw(&self, host: &str, port: u16) -> Result<BoxStream> {
        dial_via_sidecar(&self.root_home, host, port).await
    }

    /// Restarts `icebow-tsnet` with fresh proxy environment variables if currently running.
    pub async fn restart_for_proxy(&self) -> Result<()> {
        let mut running = self.running.lock().await;
        let Some(listen) = running.as_ref().map(|running| running.to_listen) else { return Ok(()) };
        let cfg = self.standing.config();
        if !cfg.enabled {
            return Ok(());
        }
        self.start_afresh(&mut running, find_tsnet_binary(), cfg, None, listen).await
    }

    /// Nudges `icebow-tsnet` on wake / OS network route changes so magicsock rebinds and refreshes
    /// DERP connections synchronously.
    pub async fn network_change(&self) {
        if let Some(control) = self.control() {
            let _ = control.ask(&Ask::NetworkChange).await;
        }
    }

    /// Logs out from the tailnet, wipes persisted `state/`, and stops `icebow-tsnet`.
    pub async fn logout(&self) -> Result<()> {
        let mut running = self.running.lock().await;
        end(running.take(), &Ask::Logout).await;
        config::remove_state(&self.root_home);
        self.standing.logged_out();
        Ok(())
    }

    /// Stops `icebow-tsnet` cleanly while keeping persisted `state/` for future restarts.
    pub async fn stop(&self) {
        let mut running = self.running.lock().await;
        end(running.take(), &Ask::Stop).await;
        self.standing.stopped();
    }
}

/// Ends the one that runs, if one does, once it has done what it is asked.
async fn end(running: Option<Running>, first: &Ask) {
    if let Some(running) = running {
        let _ = running.control.ask(first).await;
        running.end().await;
    }
}

/// Desktop sidecar nudging is driven explicitly via [`TsnetSupervisor::network_change`];
/// dial-failure auto-nudging is mobile-only.
pub(crate) async fn nudge_on_dial_failure() {}

#[cfg(all(test, unix))]
mod tests {
    use std::{os::unix::fs::PermissionsExt, time::Instant};

    use icebow_proto::EmbeddedTailscaleState;

    use super::*;
    use crate::private::TestHome;

    /// Stands in for `icebow-tsnet`: writes down all it is asked, and answers it, but for its peers. It
    /// ends at once when it is told of a changed network.
    const PROGRAM: &str = r#"#!/bin/sh
while read -r line; do
  echo "$line" >> "$0.asked"
  id=${line#*\"id\":}; id=${id%%[,\}]*}
  case $line in
    *'"peers"'*) ;;
    *'"network_change"'*) exit 1 ;;
    *) echo "{\"id\":$id,\"ok\":true,\"dial_addr\":\"unix:$0.sock\"}" ;;
  esac
done
"#;

    struct Started {
        supervisor: Arc<TsnetSupervisor>,
        home: TestHome,
    }

    impl Started {
        async fn new(name: &str) -> Self {
            let home = TestHome::new(name);
            let program = home.join("icebow-tsnet");
            std::fs::write(&program, PROGRAM).unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
            let supervisor = TsnetSupervisor::new(home.to_path_buf());
            let cfg = TsnetConfig { enabled: true, hostname: Some("studio".to_owned()), control_url: None };
            let mut running = supervisor.running.lock().await;
            supervisor.start_afresh(&mut running, Some(program), cfg, None, true).await.unwrap();
            drop(running);
            Self { supervisor, home }
        }

        fn asked(&self) -> Vec<String> {
            let asked = std::fs::read_to_string(self.home.join("icebow-tsnet.asked")).unwrap();
            let asked = asked.lines().map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap());
            asked.map(|asked| asked["op"].as_str().unwrap().to_owned()).collect()
        }
    }

    #[tokio::test]
    async fn nothing_waits_for_what_the_node_has_yet_to_answer() {
        let started = Started::new("sidecar").await;
        let (supervisor, info) = (&started.supervisor, started.home.join("tsnet/dial.info"));
        assert!(info.is_file());
        let asks = Arc::clone(supervisor);
        let peers = tokio::spawn(async move { asks.peers().await });
        while !started.asked().contains(&"peers".to_owned()) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let began = Instant::now();
        supervisor.set_allowed_targets(vec!["100.99.42.90:443".to_owned()]).await;
        supervisor.set_listening(false).await.unwrap();
        supervisor.stop().await;
        assert!(began.elapsed() < Duration::from_secs(2), "it took {:?}", began.elapsed());
        assert!(peers.await.unwrap().is_err());
        assert!(!info.exists());
        let asked = ["start", "set_allowed_targets", "set_denied_pids", "listen", "peers", "set_allowed_targets"];
        assert_eq!(started.asked(), [&asked[..], &["unlisten", "stop"]].concat());
        assert_eq!(supervisor.status().state, EmbeddedTailscaleState::Off);
        assert!(supervisor.peers().await.is_err());
    }

    #[tokio::test]
    async fn a_node_that_ends_by_itself_is_told_of_and_dialed_no_more() {
        let started = Started::new("sidecar-ends").await;
        let mut status = started.supervisor.watch_status();
        started.supervisor.network_change().await;
        let failed = status.wait_for(|now| now.state == EmbeddedTailscaleState::Error).await.unwrap().clone();
        assert_eq!(failed.error.as_deref(), Some("Built-in Tailscale stopped unexpectedly."));
        assert_eq!((failed.enabled, failed.hostname.as_deref()), (true, Some("studio")));
        assert!(!started.home.join("tsnet/dial.info").exists());
        assert!(started.supervisor.dial_raw("100.99.42.90", 443).await.is_err());
    }
}
