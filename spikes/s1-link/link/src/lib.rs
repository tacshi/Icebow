//! Spike S1: the link between a host and its devices, over iroh.
//!
//! One connection per device. Every stream starts with one small header ([`Open`]) saying what
//! it is, then carries raw bytes: a terminal, one tunnelled TCP connection, or a package.

use std::net::SocketAddr;

use anyhow::{Context, Result, bail};
use iroh::{
    Endpoint, EndpointAddr, RelayMode, SecretKey,
    endpoint::{Connection, RecvStream, SendStream, presets},
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

#[cfg(feature = "host")]
pub mod host;

/// The protocol's name in the connection handshake.
pub const ALPN: &[u8] = b"mayfly/spike-link/0";

/// What the host shows as a QR code when a device is added: where it is, a secret that proves
/// the device saw the code, and the key the host signs surfaces with.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Ticket {
    pub addr: EndpointAddr,
    pub secret: String,
    pub surface_root: String,
}

impl Ticket {
    pub fn encode(&self) -> String {
        data_encoding::BASE64URL_NOPAD
            .encode(&serde_json::to_vec(self).expect("a ticket is plain data"))
    }

    pub fn decode(text: &str) -> Result<Self> {
        let bytes = data_encoding::BASE64URL_NOPAD
            .decode(text.trim().as_bytes())
            .context("not a ticket")?;
        serde_json::from_slice(&bytes).context("not a ticket")
    }
}

/// The first thing on every stream.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Open {
    /// Pairing: the secret from the ticket. The host remembers the device's id from then on.
    Hello { secret: String, name: String },
    /// Attach to the host's terminal at this size.
    Term { cols: u16, rows: u16 },
    /// One TCP connection to a port on the host's loopback.
    Tcp { port: u16 },
    /// A signed surface package, by file name.
    Package { name: String },
}

pub async fn send_open(send: &mut SendStream, open: &Open) -> Result<()> {
    let body = serde_json::to_vec(open)?;
    send.write_u16(u16::try_from(body.len())?).await?;
    send.write_all(&body).await?;
    Ok(())
}

pub async fn recv_open(recv: &mut RecvStream) -> Result<Open> {
    let len = recv.read_u16().await? as usize;
    let mut body = vec![0; len];
    recv.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

/// An endpoint that talks to nobody but the addresses it is given: no relay, no lookup service.
pub async fn endpoint(key: SecretKey, accept: bool) -> Result<Endpoint> {
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .relay_mode(RelayMode::Disabled);
    if accept {
        builder = builder.alpns(vec![ALPN.to_vec()]);
    }
    Ok(builder.bind().await?)
}

/// A device's side of the link.
pub struct Link {
    endpoint: Endpoint,
    conn: Connection,
    /// What the host called itself when it accepted the pairing.
    pub host_name: String,
}

impl Link {
    /// Dials the host in the ticket and pairs with its secret.
    pub async fn connect(ticket: &Ticket, device_name: &str) -> Result<Self> {
        let endpoint = endpoint(SecretKey::generate(), false).await?;
        let conn = endpoint
            .connect(ticket.addr.clone(), ALPN)
            .await
            .context("could not reach the host")?;
        let (mut send, mut recv) = conn.open_bi().await?;
        send_open(
            &mut send,
            &Open::Hello {
                secret: ticket.secret.clone(),
                name: device_name.to_owned(),
            },
        )
        .await?;
        send.finish()?;
        let answer = recv.read_to_end(1024).await?;
        let Some(host_name) = std::str::from_utf8(&answer)?.strip_prefix("ok ") else {
            bail!(
                "the host refused the pairing: {}",
                String::from_utf8_lossy(&answer)
            );
        };
        Ok(Self {
            endpoint,
            conn,
            host_name: host_name.trim().to_owned(),
        })
    }

    /// The host's terminal: what was on it lately, then everything from now on.
    pub async fn open_term(&self, cols: u16, rows: u16) -> Result<(SendStream, RecvStream)> {
        let (mut send, recv) = self.conn.open_bi().await?;
        send_open(&mut send, &Open::Term { cols, rows }).await?;
        Ok((send, recv))
    }

    /// A package the host holds, by name.
    pub async fn fetch_package(&self, name: &str) -> Result<Vec<u8>> {
        let (mut send, mut recv) = self.conn.open_bi().await?;
        send_open(
            &mut send,
            &Open::Package {
                name: name.to_owned(),
            },
        )
        .await?;
        send.finish()?;
        Ok(recv.read_to_end(8 * 1024 * 1024).await?)
    }

    /// Listens on this device's loopback and carries each TCP connection to `port` on the
    /// host's loopback, one stream each. Returns the local address to point a web view at.
    pub async fn serve_tunnel(&self, port: u16) -> Result<SocketAddr> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let local = listener.local_addr()?;
        let conn = self.conn.clone();
        tokio::spawn(async move {
            while let Ok((mut tcp, _)) = listener.accept().await {
                let conn = conn.clone();
                tokio::spawn(async move {
                    let Ok((mut send, recv)) = conn.open_bi().await else {
                        return;
                    };
                    if send_open(&mut send, &Open::Tcp { port }).await.is_err() {
                        return;
                    }
                    let mut stream = tokio::io::join(recv, send);
                    let _ = tokio::io::copy_bidirectional(&mut tcp, &mut stream).await;
                });
            }
        });
        Ok(local)
    }

    /// Whether the connection is still up.
    pub fn closed(&self) -> bool {
        self.conn.close_reason().is_some()
    }

    pub async fn close(self) {
        self.conn.close(0u32.into(), b"bye");
        self.endpoint.close().await;
    }
}
