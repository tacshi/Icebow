//! The host on the link (`docs/protocol.md`, "The link"): which devices it takes, and what it
//! does with one it has taken. A device the host trusts speaks the same control stream the
//! host's own screen does, and may reach a result's port. How the link carries any of it is
//! `tern-link`'s business.

use std::{future::Future, pin::Pin, sync::Arc};

use anyhow::Result;
use tern_link::{Gate, Hears, Listening, Relays, Says};
use tern_proto::DeviceId;

use crate::{host::Host, server};

struct OnLink(Arc<Host>);

impl Gate for OnLink {
    fn trusts(&self, device: &DeviceId) -> bool {
        self.0.trusts(device)
    }

    fn trust(&self, device: &DeviceId, name: &str) -> bool {
        self.0.trust_device(device, name).is_ok()
    }

    fn speak(&self, device: DeviceId, hears: Hears, says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let host = self.0.clone();
        // A device that goes away mid-frame is ordinary; there is nobody left to tell.
        Box::pin(async move { drop(server::serve(host, hears, says, device).await) })
    }

    fn opens(&self, device: &DeviceId, port: u16) -> bool {
        self.0.trusts(device) && self.0.serves(port)
    }
}

/// Starts answering devices, with the key in the host's folder. The host is given what its
/// own screen asks of the link: who it is there, where it can be reached, and pairings for new
/// devices. Dropping what is returned stops it.
pub(crate) async fn listen(host: Arc<Host>, relays: &Relays) -> Result<Listening> {
    let gate = Arc::new(OnLink(host.clone()));
    let listening = tern_link::listen(&host.home().join("host.key"), gate, relays).await?;
    host.linked(listening.linked());
    Ok(listening)
}
