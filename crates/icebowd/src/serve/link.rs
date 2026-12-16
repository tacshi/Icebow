use std::{future::Future, pin::Pin, sync::Arc};

use anyhow::Result;
use icebow_link::{Gate, Hears, Listening, Relays, Says};
use icebow_proto::DeviceId;

use crate::{host::Host, machine::terminals::Terminals};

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
        Box::pin(async move { drop(super::serve(host, terminals, hears, says, device).await) })
    }

    fn opens(&self, device: &DeviceId, port: u16) -> bool {
        self.0.trusts(device) && (self.0.serves(port) || (port >= 1024 && self.0.allows_tunnels()))
    }

    fn peer_present(&self, device: &DeviceId, came: bool) {
        self.0.present(device, came);
    }

    fn allows_local_peer_pid(&self, pid: u32) -> bool {
        !self.0.is_plugin_peer_pid(pid) && !self.0.is_agent_peer_pid(pid)
    }
}

pub(crate) async fn listen(host: Arc<Host>, terminals: Arc<Terminals>, relays: &Relays) -> Result<Listening> {
    let gate = Arc::new(OnLink(host.clone(), terminals));
    let listening =
        icebow_link::listen_with_tsnet(&host.home().join("host.key"), gate, relays, Some(host.tsnet())).await?;
    host.linked(listening.linked());
    Ok(listening)
}
