//! The host on the link (`docs/protocol.md`, "The link"): which devices it takes, and what it
//! does with one it has taken. A device the host trusts speaks the same control stream the
//! host's own screen does, and may reach a result's port. How the link carries any of it is
//! `mayfly-link`'s business.

use std::{future::Future, pin::Pin, sync::Arc};

use anyhow::Result;
use mayfly_link::{Gate, Hears, Listening, Relays, Says};
use mayfly_proto::DeviceId;

use crate::{host::Host, server};

struct OnLink(Arc<Host>);

impl Gate for OnLink {
    fn admit(&self, device: &DeviceId, name: &str, secret: Option<&str>) -> bool {
        self.0.admit(device, name, secret).unwrap_or(false)
    }

    fn speak(&self, device: DeviceId, hears: Hears, says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let host = self.0.clone();
        // A device that goes away mid-frame is ordinary; there is nobody left to tell.
        Box::pin(async move { drop(server::serve(host, hears, says, Some(device)).await) })
    }

    fn opens(&self, device: &DeviceId, port: u16) -> bool {
        self.0.trusts(device) && self.0.serves(port)
    }
}

/// Starts answering devices, with the key in the host's folder. The host is told who it is on
/// the link and where it can be reached, which is what its pairing codes say. Dropping what is
/// returned stops it.
pub(crate) async fn listen(host: Arc<Host>, relays: &Relays) -> Result<Listening> {
    let gate = Arc::new(OnLink(host.clone()));
    let listening = mayfly_link::listen(&host.home().join("host.key"), gate, relays).await?;
    host.linked(listening.host.clone(), Box::new(listening.reach()));
    Ok(listening)
}
