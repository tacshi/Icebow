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
        Box::pin(async move { drop(server::serve(host, hears, says, device).await) })
    }

    fn opens(&self, device: &DeviceId, port: u16) -> bool {
        self.0.trusts(device) && self.0.serves(port)
    }
}

pub(crate) async fn listen(host: Arc<Host>, relays: &Relays) -> Result<Listening> {
    let gate = Arc::new(OnLink(host.clone()));
    let listening = tern_link::listen(&host.home().join("host.key"), gate, relays).await?;
    host.linked(listening.linked());
    Ok(listening)
}
