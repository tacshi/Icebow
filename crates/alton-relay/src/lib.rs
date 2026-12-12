mod preflight;
mod token;

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket},
    path::PathBuf,
    sync::Arc,
};

use anyhow::{Context, Result};
use iroh_relay::{
    defaults::DEFAULT_RELAY_QUIC_PORT,
    server::{AcmeConfig, CertConfig, QuicConfig, RelayConfig, Server, ServerConfig, TlsConfig},
};

#[derive(Debug, Clone)]
pub struct Relay {
    pub home: PathBuf,
    pub listens: Listens,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listens {
    Named { domain: String, contact: Option<String> },
    Plain(SocketAddr),
}

impl Relay {
    pub fn home() -> PathBuf {
        home_in(std::env::var_os("ALTON_RELAY_HOME"), std::env::var_os("HOME"), std::env::var_os("USERPROFILE"))
    }

    pub fn address(&self) -> Result<String> {
        let token = token::resolved(&self.home)?;
        Ok(match &self.listens {
            Listens::Named { domain, .. } => format!("https://{token}@{domain}"),
            Listens::Plain(asked) => format!("http://{token}@{asked}"),
        })
    }

    async fn spawn(&self) -> Result<(Server, String)> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let token = token::resolved(&self.home)?;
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
                let force_v4 = cfg!(any(windows, target_os = "openbsd"))
                    || std::env::var_os("ALTON_RELAY_BIND_IPV4").is_some_and(|v| v == "1" || v == "true");
                let bind_ip: IpAddr = if force_v4 || UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).is_err() {
                    IpAddr::V4(Ipv4Addr::UNSPECIFIED)
                } else {
                    IpAddr::V6(Ipv6Addr::UNSPECIFIED)
                };
                preflight::check_named_ports(bind_ip, DEFAULT_RELAY_QUIC_PORT)?;
                for warning in preflight::check_domain_dns(domain).await {
                    eprintln!("alton-relay: warning: {warning}");
                }
                let mut relay = RelayConfig::new((bind_ip, 80));
                relay.tls = Some(TlsConfig::new((bind_ip, 443), certificate));
                config.quic = Some(QuicConfig::new((bind_ip, DEFAULT_RELAY_QUIC_PORT)));
                relay
            }
        };
        relay.access = Arc::new(token::Asked::of(token.clone()));
        config.relay = Some(relay);
        let server = Server::spawn(config).await.context("the relay could not start")?;
        let address = match &self.listens {
            Listens::Named { domain, .. } => format!("https://{token}@{domain}"),
            Listens::Plain(asked) => format!("http://{token}@{}", server.http_addr().unwrap_or(*asked)),
        };
        Ok((server, address))
    }
}

/// Where a relay keeps its token and certificates. Windows names the person's folder `USERPROFILE`
/// and seldom sets `HOME`; falling back to the working folder would make a new token, locking every
/// host out, whenever the relay is started from somewhere else.
fn home_in(
    named: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
    profile: Option<std::ffi::OsString>,
) -> PathBuf {
    if let Some(named) = named {
        return PathBuf::from(named);
    }
    let user = home.filter(|h| !h.is_empty()).or(profile.filter(|p| !p.is_empty()));
    user.map(PathBuf::from).unwrap_or_else(|| PathBuf::from(".")).join(".alton-relay")
}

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

#[cfg(not(unix))]
pub async fn serve(relay: Relay, started: impl FnOnce(&str)) -> Result<()> {
    let (mut server, address) = relay.spawn().await?;
    started(&address);
    tokio::select! {
        _ = server.join() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
    server.shutdown().await.context("the relay did not stop cleanly")
}

pub struct Running {
    address: String,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Running {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relay_keeps_its_things_in_the_persons_own_folder_on_every_platform() {
        let some = |s: &str| Some(std::ffi::OsString::from(s));
        assert_eq!(home_in(some("/srv/relay"), some("/home/ada"), None), PathBuf::from("/srv/relay"));
        assert_eq!(home_in(None, some("/home/ada"), some("C:/Users/Ada")), PathBuf::from("/home/ada/.alton-relay"));
        assert_eq!(home_in(None, None, some("C:/Users/Ada")), PathBuf::from("C:/Users/Ada/.alton-relay"));
        assert_eq!(home_in(None, some(""), some("C:/Users/Ada")), PathBuf::from("C:/Users/Ada/.alton-relay"));
    }
}
