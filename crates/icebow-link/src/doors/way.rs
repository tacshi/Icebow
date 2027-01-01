//! The way to a host: a link of this program's own, or the one that this computer's daemon holds.

use std::path::PathBuf;

use icebow_proto::HostId;
use tokio::{io::AsyncReadExt, sync::watch};

use super::{
    bridge,
    entrance::{Hears, Says},
};
use crate::{
    PortProbe, Transport,
    carrier::{Open, PROBE_CLOSED, PROBE_DENIED, PROBE_OPEN, runtime, send_open},
    conn::LinkConn,
};

#[derive(Clone)]
pub struct Way(Goes);

#[derive(Clone)]
enum Goes {
    Direct(LinkConn),
    Bridged { peer_home: PathBuf, target: HostId, used: watch::Sender<()> },
}

impl Way {
    pub(crate) fn direct(connection: LinkConn) -> Self {
        Self(Goes::Direct(connection))
    }

    pub(crate) fn bridged(peer_home: PathBuf, target: HostId) -> Self {
        Self(Goes::Bridged { peer_home, target, used: watch::Sender::new(()) })
    }

    /// Tells `on_change` how this way goes (over the local network, Tailscale, straight to the host, or
    /// a relay), now and each time that changes, until it ends.
    pub fn watch_transport(&self, mut on_change: impl FnMut(Transport) + Send + 'static) {
        match &self.0 {
            Goes::Direct(connection) => {
                runtime().spawn(connection.clone().watch_transport(on_change));
            }
            Goes::Bridged { peer_home, target, used } => {
                let (peer_home, target, mut unused) = (peer_home.clone(), target.clone(), used.subscribe());
                runtime().spawn(async move {
                    tokio::select! {
                        // Nothing is ever sent: it ends with the last clone of this way.
                        _ = unused.changed() => {}
                        () = bridge::watch_bridged(&peer_home, &target, &mut on_change) => {}
                    }
                });
            }
        }
    }

    pub(super) fn is_live(&self) -> bool {
        match &self.0 {
            Goes::Direct(connection) => connection.close_reason().is_none(),
            Goes::Bridged { .. } => true,
        }
    }

    /// Opens a stream to what listens on loopback `port` of the host.
    pub(super) async fn open(&self, port: u16) -> Option<(Hears, Says)> {
        match &self.0 {
            Goes::Direct(connection) => {
                let (mut send, recv) = connection.open_bi().await.ok()?;
                send_open(&mut send, &Open::Tcp { port }).await.ok()?;
                Some((Box::new(recv), Box::new(send)))
            }
            Goes::Bridged { peer_home, target, .. } => bridge::open_bridged_tcp(peer_home, target, port).await,
        }
    }

    /// What the host says of loopback `port` there, for as long as it takes to say so.
    pub(super) async fn probe(&self, port: u16) -> PortProbe {
        let answer = match &self.0 {
            Goes::Direct(connection) => asks(connection, port).await,
            Goes::Bridged { peer_home, target, .. } => bridge::probe_bridged_port(peer_home, target, port).await,
        };
        match answer {
            Some(PROBE_OPEN) => PortProbe::Open,
            Some(PROBE_CLOSED) => PortProbe::Closed,
            Some(PROBE_DENIED) => PortProbe::Denied,
            _ => PortProbe::Unavailable,
        }
    }
}

async fn asks(connection: &LinkConn, port: u16) -> Option<u8> {
    let (mut send, mut recv) = connection.open_bi().await.ok()?;
    send_open(&mut send, &Open::Probe { port }).await.ok()?;
    let _ = send.finish().await;
    recv.read_u8().await.ok()
}
