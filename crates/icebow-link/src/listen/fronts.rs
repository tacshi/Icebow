//! The doors that a host opens at this computer's addresses on the system's Tailscale, so that a computer
//! which has only the built-in one gets there too.

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use iroh::Endpoint;
use tokio::{net::TcpListener, task::JoinSet};

use super::{
    advert::{Advert, TailnetIps},
    door::Door,
};
use crate::{
    reach,
    tailscale::{ICEBOW_TSNET_PORT, on_tailnet, tsnet_entry},
};

/// What stands at each address, and where, which ends with this.
type Open = HashMap<IpAddr, (SocketAddr, JoinSet<()>)>;

pub(super) struct Fronts {
    door: Door,
    endpoint: Endpoint,
    advert: Arc<Advert>,
    told: TailnetIps,
    open: Open,
}

/// The port is another one only where that which the others try first is taken.
async fn bind(ip: IpAddr) -> io::Result<TcpListener> {
    match TcpListener::bind((ip, ICEBOW_TSNET_PORT)).await {
        Err(why) if why.kind() == io::ErrorKind::AddrInUse => TcpListener::bind((ip, 0)).await,
        bound => bound,
    }
}

async fn stand(listener: TcpListener, door: Door) {
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let _ = stream.set_nodelay(true);
        door.take_stream(stream);
    }
}

/// Has a door open at each of `ips` and nowhere else, and gives where they are.
async fn stand_at(ips: &[IpAddr], open: &mut Open, door: &Door) -> Vec<SocketAddr> {
    for (_, mut stands) in open.extract_if(|ip, _| !ips.contains(ip)).map(|(_, gone)| gone).collect::<Vec<_>>() {
        stands.shutdown().await;
    }
    for ip in ips {
        if !open.contains_key(ip)
            && let Ok(listener) = bind(*ip).await
            && let Ok(at) = listener.local_addr()
        {
            let mut stands = JoinSet::new();
            stands.spawn(stand(listener, door.clone()));
            open.insert(*ip, (at, stands));
        }
    }
    let mut all: Vec<SocketAddr> = open.values().map(|(at, _)| *at).collect();
    all.sort();
    all
}

impl Fronts {
    /// Opens one at every address that `endpoint` or `advert` knows now, and has the others told of it.
    pub(super) async fn open(door: Door, endpoint: Endpoint, advert: Arc<Advert>) -> Self {
        let told = advert.tailnet_ips();
        let mut fronts = Self { door, endpoint, advert, told, open: HashMap::new() };
        fronts.follow().await;
        fronts
    }

    /// Keeps them to the addresses as these change.
    pub(super) async fn keep(mut self) {
        while self.follow().await {}
    }

    async fn follow(&mut self) -> bool {
        let Some(told) = self.told.next().await else { return false };
        let known = reach::tailnet(&self.endpoint).into_iter().map(|at| at.ip()).chain(told);
        let mut ips: Vec<IpAddr> = known.map(|ip| ip.to_canonical()).filter(|ip| on_tailnet(*ip)).collect();
        ips.sort();
        ips.dedup();
        let at = stand_at(&ips, &mut self.open, &self.door).await;
        self.advert.set_fronts(at.iter().filter_map(|at| tsnet_entry(&at.ip().to_string(), at.port())).collect());
        true
    }
}

#[cfg(test)]
mod tests {
    use std::{net::Ipv4Addr, pin::Pin};

    use icebow_proto::DeviceId;
    use iroh::SecretKey;
    use tokio::{net::TcpStream, time::timeout};

    use super::{super::door::UNTRUSTED_CONNECTIONS, *};
    use crate::{
        Gate, carrier,
        doors::{Hears, Says},
        relays::Relays,
        tailscale::wire::{TsnetConn, connect_mtls_yamux},
    };

    struct TrustsNone;

    impl Gate for TrustsNone {
        fn trusts(&self, _: &DeviceId) -> bool {
            false
        }

        fn trust(&self, _: &DeviceId, _: &str) -> bool {
            false
        }

        fn speak(&self, _: DeviceId, _: Hears, _: Says) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(std::future::ready(()))
        }

        fn opens(&self, _: &DeviceId, _: u16) -> bool {
            false
        }
    }

    #[tokio::test]
    async fn strangers_are_counted_together_also_once_the_addresses_change() {
        let secret = SecretKey::generate();
        let endpoint = carrier::endpoint(secret.clone(), true, &Relays::Off, None).await.unwrap();
        let advert = Arc::new(Advert::new(endpoint, Relays::Off));
        let door = Door::new(secret.clone(), Arc::new(TrustsNone), advert, Arc::default(), Default::default());
        let mut open = Open::new();
        let here = [IpAddr::from(Ipv4Addr::LOCALHOST)];
        let comes = async |at: &[SocketAddr]| -> TsnetConn {
            let stream = TcpStream::connect(at).await.unwrap();
            connect_mtls_yamux(stream, &SecretKey::generate(), secret.public()).await.unwrap()
        };

        let at = stand_at(&here, &mut open, &door).await;
        let mut strangers = Vec::new();
        for _ in 0..UNTRUSTED_CONNECTIONS {
            strangers.push(comes(&at).await);
        }
        // Each is let in a moment after it is through with the handshake.
        while door.strangers() < UNTRUSTED_CONNECTIONS {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(stand_at(&[], &mut open, &door).await.is_empty());
        let at = stand_at(&here, &mut open, &door).await;
        let one_more = comes(&at).await;
        timeout(Duration::from_secs(3), one_more.closed()).await.expect("there are as many as there may be");
        assert!(strangers.iter().all(|stranger| stranger.close_reason().is_none()));
    }
}
