//! A relay of one's own for Mayfly's link (`docs/protocol.md`, "The link"): one program for a
//! server one runs, so that a phone on another network reaches a host with nobody else's
//! servers in between.
//!
//! The relay itself is iroh's. This adds what makes it one's own: it serves only who brings
//! its token, which it makes the first time it starts; it keeps that token and its
//! certificates in one folder; and it says the one line a host has to be told.

mod token;

use std::{
    net::{Ipv6Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
};

use anyhow::{Context, Result};
use iroh_relay::{
    defaults::DEFAULT_RELAY_QUIC_PORT,
    server::{AcmeConfig, CertConfig, QuicConfig, RelayConfig, Server, ServerConfig, TlsConfig},
};

/// A relay to run.
#[derive(Debug, Clone)]
pub struct Relay {
    /// Where it keeps its token and its certificates.
    pub home: PathBuf,
    /// How it is reached.
    pub listens: Listens,
}

/// How a relay is reached.
#[derive(Debug, Clone)]
pub enum Listens {
    /// At a name on the internet, with a certificate it gets for itself from Let's Encrypt
    /// and renews: HTTPS on 443, HTTP on 80, and on UDP 7842 the service by which a host and a
    /// device learn their own addresses, which is what lets them leave the relay for a direct
    /// path. `contact` is an email address Let's Encrypt may write to about the certificate.
    Named { domain: String, contact: Option<String> },
    /// Plain HTTP at an address: behind a proxy that ends TLS, or to try it on one machine.
    /// No address service, so more of what passes stays on the relay.
    Plain(SocketAddr),
}

impl Relay {
    /// The folder a relay keeps its things in: `MAYFLY_RELAY_HOME`, or `~/.mayfly-relay`.
    pub fn home() -> PathBuf {
        if let Some(home) = std::env::var_os("MAYFLY_RELAY_HOME") {
            return PathBuf::from(home);
        }
        let user = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        user.join(".mayfly-relay")
    }

    /// Starts the relay inside the caller's runtime. With it comes its address as a host is
    /// told it, token included.
    async fn spawn(&self) -> Result<(Server, String)> {
        let token = token::kept(&self.home)?;
        let mut config = ServerConfig::default();
        let mut relay = match &self.listens {
            Listens::Plain(address) => RelayConfig::new(*address),
            Listens::Named { domain, contact } => {
                let provider = Arc::new(rustls::crypto::ring::default_provider());
                let tls = rustls::ServerConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .context("no TLS version to serve with")?
                    .with_no_client_auth();
                let mut acme = AcmeConfig::letsencrypt(true)
                    .domains(vec![domain.clone()])
                    .cache_path(self.home.join("certificates"));
                if let Some(contact) = contact {
                    acme = acme.contact(vec![format!("mailto:{contact}")]);
                }
                let certificate = CertConfig::LetsEncrypt { acme_config: acme, server_config_builder: tls };
                let mut relay = RelayConfig::new((Ipv6Addr::UNSPECIFIED, 80));
                relay.tls = Some(TlsConfig::new((Ipv6Addr::UNSPECIFIED, 443), certificate));
                config.quic = Some(QuicConfig::new((Ipv6Addr::UNSPECIFIED, DEFAULT_RELAY_QUIC_PORT)));
                relay
            }
        };
        relay.access = Arc::new(token::Asked::of(token.clone()));
        config.relay = Some(relay);
        let server = Server::spawn(config).await.context("the relay could not start")?;
        let address = match &self.listens {
            Listens::Named { domain, .. } => format!("https://{token}@{domain}"),
            // The address it took, which is the one asked for unless that left the port open.
            Listens::Plain(asked) => format!("http://{token}@{}", server.http_addr().unwrap_or(*asked)),
        };
        Ok((server, address))
    }
}

/// Serves until the process is asked to stop (an interrupt, or the ending a service manager
/// asks for), or the relay cannot go on. `started` is told the relay's address once it serves.
#[cfg(unix)]
pub async fn serve(relay: Relay, started: impl FnOnce(&str)) -> Result<()> {
    use tokio::signal::unix::{SignalKind, signal};
    let (mut server, address) = relay.spawn().await?;
    started(&address);
    let (mut interrupted, mut ended) = (signal(SignalKind::interrupt())?, signal(SignalKind::terminate())?);
    tokio::select! {
        _ = server.join() => {}
        _ = interrupted.recv() => {}
        _ = ended.recv() => {}
    }
    server.shutdown().await.context("the relay did not stop cleanly")
}

/// Serves until the process ends.
#[cfg(not(unix))]
pub async fn serve(relay: Relay, started: impl FnOnce(&str)) -> Result<()> {
    let (mut server, address) = relay.spawn().await?;
    started(&address);
    let _ = server.join().await;
    server.shutdown().await.context("the relay did not stop cleanly")
}

/// A relay running on a thread of its own, for as long as this is kept: what tests and tools
/// use in place of the program.
pub struct Running {
    address: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Running {
    /// The relay's address as a host is told it, token included.
    pub fn address(&self) -> &str {
        &self.address
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Starts a relay inside this process. It serves by the time this returns.
pub fn start(relay: Relay) -> Result<Running> {
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let (ready, is_ready) = std::sync::mpsc::channel();
    let thread = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build();
        let Ok(runtime) = runtime else {
            let _ = ready.send(Err(anyhow::anyhow!("no runtime for the relay")));
            return;
        };
        runtime.block_on(async move {
            let server = match relay.spawn().await {
                Ok((server, address)) => {
                    let _ = ready.send(Ok(address));
                    server
                }
                Err(why) => {
                    let _ = ready.send(Err(why));
                    return;
                }
            };
            let _ = stopped.await;
            let _ = server.shutdown().await;
        });
    });
    let address = is_ready.recv().context("the relay's thread ended before it served")??;
    Ok(Running { address, stop: Some(stop), thread: Some(thread) })
}
