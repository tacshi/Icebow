//! The socket at which `icebow-tsnet` dials the tailnet for any program of this user that knows its token.
//! Where it is and the token are kept in `<ICEBOW_HOME>/tsnet/dial.info`.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpStream,
    time::timeout,
};

use super::{cli::format_host_port, config::tsnet_dir, stream::BoxStream};
use crate::private;

const CONNECTS: Duration = Duration::from_secs(3);
const DIALS: Duration = Duration::from_secs(15);
const LONGEST_ANSWER: u64 = 4096;
/// The longest path that a socket may have on every Unix.
#[cfg(unix)]
const LONGEST_PATH: usize = 96;

#[derive(Serialize, Deserialize)]
struct DialInfo {
    addr: String,
    token: String,
    pid: u32,
}

#[derive(Deserialize)]
struct DialResp {
    ok: bool,
    #[serde(default)]
    error: String,
}

/// The files of the socket.
#[derive(Clone)]
pub(super) struct DialFiles {
    info: PathBuf,
    socket: PathBuf,
}

impl DialFiles {
    pub(super) fn of(root_home: &Path) -> Self {
        let folder = tsnet_dir(root_home);
        Self { info: folder.join("dial.info"), socket: folder.join("dial.sock") }
    }

    /// Where `icebow-tsnet` is to open the socket.
    pub(super) fn listen_at(&self) -> String {
        #[cfg(unix)]
        if self.socket.as_os_str().len() < LONGEST_PATH {
            return format!("unix:{}", self.socket.display());
        }
        "tcp:127.0.0.1:0".to_owned()
    }

    /// Tells the other programs that it is at `addr`, and its `token`.
    pub(super) fn tell(&self, addr: String, token: String) -> Result<()> {
        let info = DialInfo { addr, token, pid: std::process::id() };
        private::write(&self.info, &serde_json::to_vec(&info)?)
    }

    pub(super) fn remove(&self) {
        let _ = std::fs::remove_file(&self.info);
        let _ = std::fs::remove_file(&self.socket);
    }
}

/// Dials a tailnet target through the local `icebow-tsnet` sidecar for `root_home` (whether owned
/// by `icebowd` or by the desktop app in `LocalHost::Off` mode).
pub(super) async fn dial_via_sidecar(root_home: &Path, host: &str, port: u16) -> Result<BoxStream> {
    let raw = std::fs::read(tsnet_dir(root_home).join("dial.info")).context("built-in Tailscale is not running")?;
    let info: DialInfo = serde_json::from_slice(&raw).context("corrupt dial.info")?;
    let stream =
        timeout(CONNECTS, connect(&info.addr)).await.context("built-in Tailscale dial socket connect timed out")??;
    // It is small, so that what comes after the answer goes past it. What is read ahead of it stays there.
    let mut reader = BufReader::with_capacity(512, stream);

    let mut asks = serde_json::json!({ "token": info.token, "addr": format_host_port(host, port) }).to_string();
    asks.push('\n');
    timeout(DIALS, reader.write_all(asks.as_bytes())).await.context("dial.sock write timed out")??;
    timeout(DIALS, reader.flush()).await.context("dial.sock flush timed out")??;

    let mut line = String::new();
    timeout(DIALS, (&mut reader).take(LONGEST_ANSWER).read_line(&mut line))
        .await
        .context("dial.sock response timed out")??;
    ensure!(line.ends_with('\n'), "dial.sock closed unexpectedly");
    let answer: DialResp = serde_json::from_str(&line).context("invalid dial.sock response")?;
    if !answer.ok {
        bail!("icebow-tsnet dial failed: {}", answer.error);
    }
    Ok(Box::new(reader))
}

async fn connect(at: &str) -> Result<BoxStream> {
    #[cfg(unix)]
    if let Some(path) = at.strip_prefix("unix:") {
        let stream = tokio::net::UnixStream::connect(path).await.with_context(|| format!("connect {path}"))?;
        return Ok(Box::new(stream));
    }
    let addr = at.strip_prefix("tcp:").unwrap_or(at);
    let stream = TcpStream::connect(addr).await.with_context(|| format!("connect {addr}"))?;
    let _ = stream.set_nodelay(true);
    Ok(Box::new(stream))
}
