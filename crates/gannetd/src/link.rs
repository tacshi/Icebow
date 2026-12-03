use std::{future::Future, pin::Pin, sync::Arc};

use anyhow::Result;
use gannet_link::{Gate, Hears, Listening, Relays, Says};
use gannet_proto::DeviceId;

use crate::{host::Host, machine::terminals::Terminals, server};

struct OnLink(Arc<Host>, Arc<Terminals>);

impl Gate for OnLink {
    fn trusts(&self, device: &DeviceId) -> bool {
        self.0.trusts(device)
    }

    fn trust(&self, device: &DeviceId, name: &str) -> bool {
        self.0.trust_device(device, name).is_ok()
    }

    fn speak(&self, device: DeviceId, hears: Hears, says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        let (host, terminals) = (self.0.clone(), self.1.clone());
        Box::pin(async move { drop(server::serve(host, terminals, hears, says, device).await) })
    }

    fn opens(&self, device: &DeviceId, port: u16) -> bool {
        self.0.trusts(device) && (self.0.serves(port) || (port >= 1024 && self.0.allows_tunnels()))
    }
}

pub(crate) async fn listen(host: Arc<Host>, terminals: Arc<Terminals>, relays: &Relays) -> Result<Listening> {
    let gate = Arc::new(OnLink(host.clone(), terminals));
    let listening = gannet_link::listen(&host.home().join("host.key"), gate, relays).await?;
    host.linked(listening.linked());
    Ok(listening)
}
