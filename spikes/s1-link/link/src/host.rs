//! The host's side: one shell shared by every device, a tunnel to one loopback port, and the
//! packages it has signed.

use std::{
    collections::{HashSet, VecDeque},
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail};
use iroh::{
    EndpointAddr, EndpointId, SecretKey,
    endpoint::{Connection, RecvStream, SendStream},
    protocol::{AcceptError, ProtocolHandler, Router},
};
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::{net::TcpStream, sync::broadcast};

use crate::{ALPN, Open, Ticket, recv_open};

/// How much of the terminal's past a device gets when it attaches or falls behind.
const REPLAY_BYTES: usize = 64 * 1024;

pub struct HostConfig {
    pub name: String,
    /// The one loopback port devices may tunnel to.
    pub tunnel_port: u16,
    /// Where signed packages are.
    pub packages: PathBuf,
    /// The key packages are signed with, for the ticket.
    pub surface_root: String,
}

/// The shell. Its reader never waits for a device: output goes to a ring and a broadcast, and a
/// device that falls behind is sent the ring again.
struct Shell {
    ring: Mutex<VecDeque<u8>>,
    output: broadcast::Sender<Vec<u8>>,
    input: Mutex<Box<dyn Write + Send>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
}

impl Shell {
    fn start(cwd: &std::path::Path) -> Result<Arc<Self>> {
        let pair = native_pty_system().openpty(PtySize {
            rows: 24,
            cols: 80,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        // No startup files: the spike's shell is the same on every machine.
        let mut command = CommandBuilder::new("/bin/zsh");
        command.arg("-f");
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        command.env("PS1", "spike %1~ %# ");
        pair.slave.spawn_command(command)?;
        let mut reader = pair.master.try_clone_reader()?;
        let (output, _) = broadcast::channel(256);
        let shell = Arc::new(Self {
            ring: Mutex::new(VecDeque::with_capacity(REPLAY_BYTES)),
            output,
            input: Mutex::new(pair.master.take_writer()?),
            master: Mutex::new(pair.master),
        });
        let sink = shell.clone();
        std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = reader.read(&mut chunk) {
                if n == 0 {
                    break;
                }
                let mut ring = sink.ring.lock().unwrap();
                ring.extend(&chunk[..n]);
                let extra = ring.len().saturating_sub(REPLAY_BYTES);
                ring.drain(..extra);
                drop(ring);
                // Nobody listening is fine: the ring keeps it.
                let _ = sink.output.send(chunk[..n].to_vec());
            }
        });
        Ok(shell)
    }

    fn replay(&self) -> Vec<u8> {
        self.ring.lock().unwrap().iter().copied().collect()
    }
}

#[derive(Clone)]
struct Host {
    config: Arc<HostConfig>,
    secret: Arc<String>,
    paired: Arc<Mutex<HashSet<EndpointId>>>,
    shell: Arc<Shell>,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("name", &self.config.name)
            .finish()
    }
}

impl ProtocolHandler for Host {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let device = connection.remote_id();
        println!("link: connection from {}", device.fmt_short());
        loop {
            let (send, recv) = match connection.accept_bi().await {
                Ok(pair) => pair,
                Err(_) => break,
            };
            let host = self.clone();
            tokio::spawn(async move {
                if let Err(why) = host.stream(device, send, recv).await {
                    println!("link: a stream from {} ended: {why:#}", device.fmt_short());
                }
            });
        }
        println!("link: {} went away", device.fmt_short());
        Ok(())
    }
}

impl Host {
    async fn stream(
        &self,
        device: EndpointId,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let open = recv_open(&mut recv).await?;
        if let Open::Hello { secret, name } = &open {
            if secret != self.secret.as_str() {
                send.write_all(b"no: wrong secret").await?;
                send.finish()?;
                bail!("{name} offered a wrong secret");
            }
            self.paired.lock().unwrap().insert(device);
            println!("link: paired with {name} ({})", device.fmt_short());
            send.write_all(format!("ok {}", self.config.name).as_bytes())
                .await?;
            send.finish()?;
            return Ok(());
        }
        if !self.paired.lock().unwrap().contains(&device) {
            bail!("not paired");
        }
        match open {
            Open::Hello { .. } => unreachable!("handled above"),
            Open::Term { cols, rows } => self.term(cols, rows, send, recv).await,
            Open::Tcp { port } => self.tcp(port, send, recv).await,
            Open::Package { name } => self.package(&name, send).await,
        }
    }

    async fn term(
        &self,
        cols: u16,
        rows: u16,
        mut send: SendStream,
        mut recv: RecvStream,
    ) -> Result<()> {
        let shell = self.shell.clone();
        shell.master.lock().unwrap().resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })?;
        // Listen first, then replay: a byte may arrive twice, never be missed.
        let mut live = shell.output.subscribe();
        send.write_all(&shell.replay()).await?;
        println!("link: a terminal attached at {cols}x{rows}");
        let mut typed = [0u8; 1024];
        loop {
            tokio::select! {
                chunk = live.recv() => match chunk {
                    Ok(bytes) => send.write_all(&bytes).await?,
                    // The device was too slow. The shell did not wait for it; give it the screen again.
                    Err(broadcast::error::RecvError::Lagged(missed)) => {
                        println!("link: a terminal fell {missed} chunks behind; replaying");
                        send.write_all(b"\x1bc").await?;
                        send.write_all(&shell.replay()).await?;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
                read = recv.read(&mut typed) => match read? {
                    Some(n) => shell.input.lock().unwrap().write_all(&typed[..n])?,
                    None => break,
                },
            }
        }
        println!("link: a terminal detached");
        Ok(())
    }

    async fn tcp(&self, port: u16, send: SendStream, recv: RecvStream) -> Result<()> {
        if port != self.config.tunnel_port {
            bail!("port {port} is not open to devices");
        }
        let mut tcp = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .context("nothing listens on that port")?;
        println!("link: carrying a TCP connection to loopback port {port}");
        let mut stream = tokio::io::join(recv, send);
        tokio::io::copy_bidirectional(&mut tcp, &mut stream).await?;
        Ok(())
    }

    async fn package(&self, name: &str, mut send: SendStream) -> Result<()> {
        if name.contains(['/', '\\']) || !name.ends_with(".nshpkg") {
            bail!("{name} is not a package name");
        }
        let bytes = tokio::fs::read(self.config.packages.join(name))
            .await
            .with_context(|| format!("no package {name}"))?;
        send.write_all(&bytes).await?;
        send.finish()?;
        println!("link: sent {name} ({} bytes)", bytes.len());
        Ok(())
    }
}

/// Runs the host until the process is stopped. Returns the ticket once it is listening.
pub async fn start(
    config: HostConfig,
    key: SecretKey,
    cwd: &std::path::Path,
) -> Result<(Router, Ticket)> {
    let endpoint = crate::endpoint(key, true).await?;
    let port = endpoint
        .bound_sockets()
        .iter()
        .find(|a| a.is_ipv4())
        .map(SocketAddr::port)
        .context("no socket")?;
    // The same machine reaches it on loopback; a phone on the network needs the host's address,
    // which `LINK_ADDR` adds (the spike does no discovery).
    let mut addr = EndpointAddr::new(endpoint.id())
        .with_ip_addr(SocketAddr::from((Ipv4Addr::LOCALHOST, port)));
    if let Ok(extra) = std::env::var("LINK_ADDR") {
        addr = addr.with_ip_addr(SocketAddr::new(
            extra.parse().context("LINK_ADDR is not an IP address")?,
            port,
        ));
    }
    let secret = data_encoding::BASE64URL_NOPAD.encode(&rand::random::<[u8; 16]>());
    let ticket = Ticket {
        addr,
        secret: secret.clone(),
        surface_root: config.surface_root.clone(),
    };
    let host = Host {
        config: Arc::new(config),
        secret: Arc::new(secret),
        paired: Arc::default(),
        shell: Shell::start(cwd)?,
    };
    let router = Router::builder(endpoint).accept(ALPN, host).spawn();
    Ok((router, ticket))
}
