//! A link through Tailscale for tests.

use iroh::SecretKey;
use tokio::{io::DuplexStream, sync::watch};

use super::{TsnetConn, accept_mtls_yamux, connect_mtls_yamux};

#[derive(Clone, Copy, PartialEq)]
enum Wire {
    Carries,
    /// Takes what is sent, and brings nothing.
    Silent,
    /// Gone without a word.
    Cut,
}

/// The two ends of a link through Tailscale, over a wire in memory.
pub(crate) struct TsnetPair {
    pub(crate) device: TsnetConn,
    pub(crate) host: TsnetConn,
    wire: watch::Sender<Wire>,
}

impl TsnetPair {
    pub(crate) async fn new() -> Self {
        Self::of(&SecretKey::generate(), &SecretKey::generate()).await
    }

    pub(crate) async fn of(device: &SecretKey, host: &SecretKey) -> Self {
        let (device_io, near) = tokio::io::duplex(64 * 1024);
        let (far, host_io) = tokio::io::duplex(64 * 1024);
        let (wire, fate) = watch::channel(Wire::Carries);
        tokio::spawn(carry(near, far, fate));
        let (device, host) =
            tokio::try_join!(connect_mtls_yamux(device_io, device, host.public()), accept_mtls_yamux(host_io, host),)
                .unwrap();
        Self { device, host, wire }
    }

    pub(crate) fn silence(&self) {
        self.wire.send_replace(Wire::Silent);
    }

    pub(crate) fn cut(&self) {
        self.wire.send_replace(Wire::Cut);
    }
}

async fn carry(mut near: DuplexStream, mut far: DuplexStream, mut fate: watch::Receiver<Wire>) {
    let ill_fated = async {
        if fate.wait_for(|wire| *wire != Wire::Carries).await.is_err() {
            std::future::pending::<()>().await;
        }
    };
    tokio::select! {
        biased;
        () = ill_fated => {}
        _ = tokio::io::copy_bidirectional(&mut near, &mut far) => return,
    }
    if *fate.borrow() == Wire::Silent {
        let _ = fate.wait_for(|wire| *wire == Wire::Cut).await;
    }
}
