//! What this host opens to the other computers, over the link to one where there is one.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use icebow_proto::{DeviceId, HostId};
use iroh::{Endpoint, SecretKey};
use tokio::{
    io::AsyncReadExt,
    sync::OwnedMutexGuard,
    task::JoinSet,
    time::{Instant, timeout},
};

use super::{door::Door, peers::Peers};
use crate::{
    carrier::{self, ALPN, Open},
    conn::{LinkConn, LinkRecv, LinkSend},
    doors::{Line, PeerBridgeOpened, PeerBridgeReq},
    kept,
    nearby::lan,
    private::name_of,
    reach,
    relays::{Relays, relays_of},
    tailscale,
};

const OPEN_WAIT: Duration = Duration::from_secs(10);
const LINK_WAIT: Duration = Duration::from_secs(6);
const PROBE_WAIT: Duration = Duration::from_secs(3);

pub(super) struct Calls {
    /// Where what is kept of the other computers is, too.
    home: Option<PathBuf>,
    secret: SecretKey,
    endpoint: Endpoint,
    relays: Relays,
    door: Door,
    pub(super) peers: Peers,
    /// Those for the computers that go by other relays than this host, by the name of these.
    endpoints: tokio::sync::Mutex<HashMap<String, Endpoint>>,
    /// Held while a link to that computer is made.
    under_way: Mutex<HashMap<HostId, Arc<tokio::sync::Mutex<()>>>>,
}

/// Opens a stream of `link` and says what it is for.
async fn open(link: &LinkConn, what: Open) -> Option<(LinkSend, LinkRecv)> {
    let (mut send, recv) = link.open_bi().await.ok()?;
    carrier::send_open(&mut send, &what).await.ok()?;
    Some((send, recv))
}

/// Opens one that the other end first says whether it takes.
async fn open_taken(link: &LinkConn, what: Open) -> Option<(LinkSend, LinkRecv)> {
    let opens = async {
        let (send, mut recv) = open(link, what).await?;
        (recv.read_u8().await.ok()? == 1).then_some((send, recv))
    };
    link.ask(OPEN_WAIT, opens).await
}

impl Calls {
    pub(super) fn new(
        home: Option<PathBuf>,
        secret: SecretKey,
        endpoint: Endpoint,
        relays: Relays,
        door: Door,
        peers: Peers,
    ) -> Self {
        let (endpoints, under_way) = Default::default();
        Self { home, secret, endpoint, relays, door, peers, endpoints, under_way }
    }

    pub(super) async fn close(&self) {
        for (_, endpoint) in self.endpoints.lock().await.drain() {
            endpoint.close().await;
        }
    }

    fn is_this(&self, peer: &HostId) -> bool {
        peer.0 == name_of(self.secret.public())
    }

    /// What a computer that goes by `relays` is dialed from.
    async fn endpoint_for(&self, relays: &Relays) -> Option<Endpoint> {
        if *relays == self.relays || *relays == Relays::Off {
            return Some(self.endpoint.clone());
        }
        let mut endpoints = self.endpoints.lock().await;
        endpoints.retain(|_, endpoint| !endpoint.is_closed());
        if let Some(endpoint) = endpoints.get(relays.name()) {
            return Some(endpoint.clone());
        }
        let endpoint = carrier::endpoint(self.secret.clone(), false, relays, None).await.ok()?;
        endpoints.insert(relays.name().to_owned(), endpoint.clone());
        Some(endpoint)
    }

    /// Connects to `peer` by whichever way gets there first, each within `wait`.
    pub(super) async fn dial(&self, peer: &HostId, reach: &[String], wait: Duration) -> Option<LinkConn> {
        let relays = relays_of(reach);
        let known = reach::address(peer, reach).ok()?;
        let on_tailnet: Vec<(String, u16)> = match relays {
            Relays::Tailscale => reach.iter().filter_map(|at| tailscale::parse_tsnet_entry(at)).collect(),
            _ => Vec::new(),
        };
        let any_on_tailnet = !on_tailnet.is_empty();
        let (began, id) = (Instant::now(), known.id);
        let mut race: JoinSet<Option<LinkConn>> = JoinSet::new();

        // These go at once, without waiting for what the system makes of a name.
        if let Some(home) = &self.home {
            for (at, port) in on_tailnet {
                let (home, secret, reach) = (home.clone(), self.secret.clone(), reach.to_vec());
                race.spawn(async move {
                    let dials = tailscale::dial_tsnet_target(&home, &secret, id, &at, port);
                    let connection = timeout(wait, dials).await.ok()?.ok()?;
                    lan::head_start(began, &reach).await;
                    Some(connection.into())
                });
            }
        }
        if let Some(endpoint) = self.endpoint_for(&relays).await {
            for to in reach::candidates(known, reach, any_on_tailnet) {
                let endpoint = endpoint.clone();
                race.spawn(async move {
                    let to = to.await.ok()?;
                    timeout(wait, endpoint.connect(to, ALPN)).await.ok()?.ok().map(LinkConn::Quic)
                });
            }
        }
        while let Some(done) = race.join_next().await {
            if let Ok(Some(connection)) = done {
                return Some(connection);
            }
        }
        None
    }

    /// Connects to `peer` by a public relay that it did not tell of: it may have moved to another since.
    async fn dial_by_other_relays(&self, peer: &HostId, reach: &[String]) -> Option<LinkConn> {
        if relays_of(reach) != Relays::Public {
            return None;
        }
        let endpoint = self.endpoint_for(&Relays::Public).await?;
        let known = reach::resolve_address(peer, reach).await.ok()?;
        for to in reach::on_other_relays(&known, &reach::public_relays()) {
            if let Ok(Ok(connection)) = timeout(PROBE_WAIT, endpoint.connect(to, ALPN)).await {
                return Some(LinkConn::Quic(connection));
            }
        }
        None
    }

    /// Opens a control [`Line`] to `peer` over the link to it, or else over a connection of its own.
    pub(super) async fn line(&self, peer: &HostId, reach: &[String]) -> Option<Line> {
        if let Some(link) = self.peers.live(peer)
            && let Some((send, recv)) = open_taken(&link, Open::Control {}).await
        {
            return Some(Line::over(link, send, recv, false));
        }
        if self.is_this(peer) {
            return None;
        }
        let connection = self.dial(peer, reach, OPEN_WAIT).await?;
        let Some((send, recv)) = open_taken(&connection, Open::Control {}).await else {
            connection.close(0, b"bye");
            return None;
        };
        Some(Line::over(connection, send, recv, true))
    }

    /// Makes a link to `peer` where there is none, and gives whether there is one now.
    pub(super) async fn link(self: &Arc<Self>, peer: &HostId, reach: &[String]) -> bool {
        let trusts = || self.door.trusts(&DeviceId(peer.0.clone()));
        if self.is_this(peer) || !trusts() {
            return false;
        }
        if self.goes_near(peer, reach) {
            return true;
        }
        let _under_way = self.under_way(peer).await;
        // It may have been made, or that one removed, by whoever was at it before.
        if !trusts() {
            return false;
        }
        if self.goes_near(peer, reach) {
            return true;
        }
        let connection = match self.dial(peer, reach, LINK_WAIT).await {
            Some(connection) => connection,
            None => match self.dial_by_other_relays(peer, reach).await {
                Some(connection) => connection,
                None => return false,
            },
        };
        let Some(asked) = open_taken(&connection, Open::Reverse {}).await else {
            connection.close(0, b"bye");
            return false;
        };
        self.door.hold(connection, asked) && self.goes_near(peer, reach)
    }

    async fn under_way(&self, peer: &HostId) -> OwnedMutexGuard<()> {
        let one = {
            let mut all = self.under_way.lock().unwrap_or_else(|e| e.into_inner());
            all.retain(|_, one| Arc::strong_count(one) > 1);
            Arc::clone(all.entry(peer.clone()).or_default())
        };
        one.lock_owned().await
    }

    /// Has the link to `peer`, if there is one, go over the local network from when there is a way.
    fn goes_near(self: &Arc<Self>, peer: &HostId, reach: &[String]) -> bool {
        let Some(link) = self.peers.live(peer) else { return false };
        let (calls, to, reach) = (Arc::clone(self), peer.clone(), reach.to_vec());
        link.seek_lan(peer.clone(), move || {
            // It may have told of other places since.
            let kept = calls.home.as_ref().map(|home| kept::reach_of(&kept::other(home, &to)));
            let reach = kept.filter(|kept| !kept.is_empty()).unwrap_or_else(|| reach.clone());
            let calls = Arc::clone(&calls);
            async move { Some((calls.endpoint_for(&relays_of(&reach)).await?, reach)) }
        });
        true
    }

    /// Opens what another program of this computer asks for over the bridge, where there is a link.
    pub(super) async fn bridge(&self, asked: PeerBridgeReq) -> Option<PeerBridgeOpened> {
        let stream = |(send, recv)| PeerBridgeOpened::Stream(send, recv);
        match asked {
            PeerBridgeReq::Control { peer } => open_taken(&self.peers.live(&peer)?, Open::Control {}).await.map(stream),
            PeerBridgeReq::Tcp { peer, port } => {
                let link = self.peers.live(&peer)?;
                timeout(OPEN_WAIT, open(&link, Open::Tcp { port })).await.ok()?.map(stream)
            }
            PeerBridgeReq::Way { peer } => self.peers.ways(&peer).map(PeerBridgeOpened::Way),
            PeerBridgeReq::Probe { peer, port } => {
                let link = self.peers.live(&peer)?;
                let (mut send, mut recv) = timeout(PROBE_WAIT, open(&link, Open::Probe { port })).await.ok()??;
                let _ = send.finish().await;
                timeout(PROBE_WAIT, recv.read_u8()).await.ok()?.ok().map(PeerBridgeOpened::Probe)
            }
        }
    }
}
