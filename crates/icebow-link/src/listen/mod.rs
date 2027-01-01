//! A host that others connect to: where it tells them that it is (`advert`), what takes them in (`door`,
//! and `fronts` for the system's Tailscale), and what it opens to them in turn (`calls`), over the link that
//! either one made (`peers`).

mod advert;
mod calls;
mod door;
mod fronts;
mod gate;
mod health;
mod peers;

use std::{
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Arc,
    time::Duration,
};

use anyhow::Result;
use icebow_proto::{DeviceId, HostId, ProxySettings};
use iroh::{Endpoint, protocol::Router};
use tokio::{
    sync::watch,
    task::JoinHandle,
    time::{Instant, timeout_at},
};

pub use self::gate::Gate;
use self::{advert::Advert, calls::Calls, door::Door, fronts::Fronts, peers::Peers};
use crate::{
    Invitation, Ticket,
    carrier::{self, ALPN},
    doors::{Line, serve_peer_bridge},
    pairing::Offers,
    private::{self, name_of},
    proxy,
    reach::{self, Tailnet},
    relays::{self, Relays},
    tailscale::TsnetSupervisor,
};

const PORT_REBIND_DELAYS: &[Duration] =
    &[Duration::from_millis(50), Duration::from_millis(100), Duration::from_millis(150), Duration::from_millis(200)];
/// How long what a host does on the side has to end once it closes.
const ENDS: Duration = Duration::from_secs(1);

/// A host, for whoever asks something of it while it listens.
#[derive(Clone)]
pub struct Linked {
    pub host: HostId,
    endpoint: Endpoint,
    relays: Relays,
    proxy: ProxySettings,
    advert: Arc<Advert>,
    offers: Arc<Offers>,
    door: Door,
    calls: Arc<Calls>,
}

impl Linked {
    pub fn relays(&self) -> &Relays {
        &self.relays
    }

    pub fn proxy(&self) -> &ProxySettings {
        &self.proxy
    }

    /// Whether the underlying iroh endpoint currently has an active, established connection to at least one relay.
    pub fn has_connected_relay(&self) -> bool {
        carrier::has_connected_relay(&self.endpoint)
    }

    /// Whether a stranger can reach this host through the relay it believes it is homed on. `None` when that
    /// cannot be told.
    pub async fn reachable_through_relay(&self) -> Option<bool> {
        health::reachable_through_relay(&self.endpoint, &self.relays).await
    }

    /// Number of currently connected trusted remote devices on this link.
    pub fn active_connections(&self) -> usize {
        self.door.connected()
    }

    pub fn disconnect(&self, device: &DeviceId) {
        self.door.disconnect(device);
    }

    /// Opens a control [`Line`] to `peer`, multiplexing over an already-established bidirectional
    /// peer connection (outbound or reverse) if available, or dialing via this host's own
    /// identity (`host.key`) so daemon-to-daemon RPCs never collide with the UI's `device.key`.
    pub async fn dial_peer(&self, peer: &HostId, reach: &[String]) -> Option<Line> {
        self.calls.line(peer, reach).await
    }

    /// Ensures a Syncthing-style bidirectional peer connection exists to paired computer `peer`:
    /// once established, both computers can open control lines, TCP streams and port probes in either
    /// direction over that single connection.
    pub async fn ensure_peer_link(&self, peer: &HostId, reach: &[String]) -> bool {
        self.calls.link(peer, reach).await
    }

    /// Updates the host's detected Tailscale IPs and MagicDNS name and pushes a fresh reach list
    /// to any subscribers if the advertised addresses changed. Returns `true` when the advertised
    /// reach list changed.
    pub fn set_tailscale(&self, ips: Vec<IpAddr>, dns: Option<String>) -> bool {
        self.advert.set_tailnet(ips, dns, None)
    }

    /// Updates both system Tailscale (`ips`, `dns`) and built-in `tsnet:` reach entries.
    pub fn set_tailscale_with_tsnet(&self, ips: Vec<IpAddr>, dns: Option<String>, tsnet: Vec<String>) -> bool {
        self.advert.set_tailnet(ips, dns, Some(tsnet))
    }

    /// Computes and broadcasts the upcoming reach list for `next` to all currently watching
    /// connections before this listener closes to rebind under `next`, also including upcoming
    /// built-in `tsnet:` reach entries.
    pub fn announce_reach_for_with_tsnet(
        &self,
        next: &Relays,
        extra_tailnet_ips: &[IpAddr],
        magic_dns: Option<&str>,
        extra_tsnet: &[String],
    ) -> Vec<String> {
        let dns = magic_dns.map(str::to_owned);
        self.advert.announce_for(next, Tailnet { ips: extra_tailnet_ips.to_vec(), dns, tsnet: extra_tsnet.to_vec() })
    }

    /// Subscribes to live updates of this host's reach list whenever its IPs, Tailscale address,
    /// or home relay change.
    pub fn watch_reach(&self) -> watch::Receiver<Vec<String>> {
        self.advert.watch()
    }

    /// Nudges iroh to re-probe network interfaces and relay health (e.g. after wake or network change).
    pub async fn network_change(&self) {
        health::network_changed(&self.endpoint).await;
    }

    pub async fn reach(&self) -> Vec<String> {
        self.advert.reach().await
    }

    pub async fn whereabouts(&self) -> Option<Vec<String>> {
        Some(self.reach().await).filter(|reach| !reach.is_empty())
    }

    pub async fn invite(&self) -> Invitation {
        let reach = relays::invite_reach(&self.reach().await);
        let (code, secret) = self.offers.make(&self.host, &reach::near(&self.endpoint));
        Invitation { code, long: Ticket { host: self.host.clone(), reach, secret } }
    }

    /// Spends the code of the last invitation on who typed it, or tells how many tries are left.
    pub fn take_code(&self, typed: &str) -> Result<(), u8> {
        self.offers.take(typed)
    }

    pub fn tailnet(&self) -> Vec<IpAddr> {
        reach::tailnet(&self.endpoint).iter().map(SocketAddr::ip).collect()
    }
}

pub struct Listening {
    linked: Linked,
    router: Router,
    /// What it does on the side, until it is told to stop, or this is gone.
    stop: watch::Sender<bool>,
    aside: Vec<JoinHandle<()>>,
    tsnet: Option<Arc<TsnetSupervisor>>,
    port_changed: bool,
}

impl Listening {
    pub fn linked(&self) -> Linked {
        self.linked.clone()
    }

    /// Whether binding fell back to a different IPv4 UDP port than the one previously saved in
    /// `host.port`.
    pub fn port_changed(&self) -> bool {
        self.port_changed
    }

    pub fn port(&self) -> Option<u16> {
        carrier::port_of(&self.linked.endpoint)
    }

    pub async fn close(self) {
        let Self { linked, router, stop, aside, tsnet, .. } = self;
        stop.send_replace(true);
        if let Some(tsnet) = tsnet {
            tsnet.detach_inbound();
        }
        linked.offers.end();
        linked.door.close();
        linked.calls.close().await;
        let _ = router.shutdown().await;
        linked.endpoint.close().await;
        let ends = Instant::now() + ENDS;
        for task in aside {
            let _ = timeout_at(ends, task).await;
        }
    }
}

async fn bind_with_preferred_port(
    secret: iroh::SecretKey,
    relays: &Relays,
    preferred: Option<u16>,
    retry_delays: &[Duration],
) -> Result<iroh::Endpoint> {
    if let Some(port) = preferred {
        for attempt in 0..=retry_delays.len() {
            if let Ok(endpoint) = carrier::endpoint(secret.clone(), true, relays, Some(port)).await {
                return Ok(endpoint);
            }
            if let Some(&delay) = retry_delays.get(attempt) {
                tokio::time::sleep(delay).await;
            }
        }
    }
    carrier::endpoint(secret, true, relays, None).await
}

pub async fn listen_with_tsnet(
    key: &Path,
    gate: Arc<dyn Gate>,
    relays: &Relays,
    tsnet: Option<Arc<TsnetSupervisor>>,
) -> Result<Listening> {
    listen(key, gate, relays, tsnet, health::INTERVAL).await
}

async fn listen(
    key: &Path,
    gate: Arc<dyn Gate>,
    relays: &Relays,
    tsnet: Option<Arc<TsnetSupervisor>>,
    health_interval: Duration,
) -> Result<Listening> {
    let kept = key.with_extension("port");
    let before = std::fs::read_to_string(&kept).ok().and_then(|port| port.trim().parse::<u16>().ok());
    let secret = private::identity(key)?;
    let host = HostId(name_of(secret.public()));
    let home = key.parent().map(Path::to_path_buf);
    let proxy = proxy::proxy();
    let endpoint = bind_with_preferred_port(secret.clone(), relays, before, PORT_REBIND_DELAYS).await?;
    let bound = carrier::port_of(&endpoint);
    if let Some(port) = bound.filter(|_| bound != before) {
        let _ = std::fs::write(&kept, port.to_string());
    }

    let advert = Arc::new(Advert::new(endpoint.clone(), relays.clone()));
    let (offers, peers) = (Arc::<Offers>::default(), Peers::default());
    let door = Door::new(secret.clone(), Arc::clone(&gate), Arc::clone(&advert), Arc::clone(&offers), peers.clone());
    let calls = Calls::new(home.clone(), secret, endpoint.clone(), relays.clone(), door.clone(), peers);
    let calls = Arc::new(calls);

    let stop = watch::Sender::new(false);
    let until_stopped = |work: std::pin::Pin<Box<dyn Future<Output = ()> + Send>>| {
        let mut stopped = stop.subscribe();
        tokio::spawn(async move {
            tokio::select! {
                _ = stopped.wait_for(|stop| *stop) => {}
                () = work => {}
            }
        })
    };
    let mut aside = Vec::new();
    if let Some(home) = &home {
        let calls = Arc::clone(&calls);
        let bridge = serve_peer_bridge(
            home,
            move |pid| gate.allows_local_peer_pid(pid),
            move |asked| {
                let calls = Arc::clone(&calls);
                async move { calls.bridge(asked).await }
            },
        );
        aside.extend(bridge.map(|bridge| until_stopped(Box::pin(bridge))));
    }
    let (nearby, this, stopped) = (Arc::clone(&advert), host.clone(), stop.subscribe());
    aside.push(tokio::spawn(async move { nearby.announce_nearby(this, stopped).await }));
    let looks_after = health::look_after(endpoint.clone(), relays.clone(), Arc::clone(&advert), health_interval);
    aside.push(until_stopped(Box::pin(looks_after)));
    if *relays == Relays::Tailscale {
        let fronts = Fronts::open(door.clone(), endpoint.clone(), Arc::clone(&advert)).await;
        aside.push(until_stopped(Box::pin(fronts.keep())));
    }
    if let Some(tsnet) = &tsnet {
        let door = door.clone();
        tsnet.attach_inbound(Arc::new(move |stream| door.take_stream(stream)));
    }
    let router = Router::builder(endpoint.clone()).accept(ALPN, door.clone()).spawn();

    let linked = Linked { host, endpoint, relays: relays.clone(), proxy, advert, offers, door, calls };
    Ok(Listening {
        linked,
        router,
        stop,
        aside,
        tsnet,
        port_changed: before.is_some() && bound.is_some() && bound != before,
    })
}

#[cfg(test)]
mod tests {
    use std::pin::Pin;

    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        sync::mpsc,
    };

    use super::{peers::Made, *};
    use crate::{
        Transport,
        conn::LinkConn,
        doors::{Hears, Says},
        kept,
        nearby::lan::network,
        private::TestHome,
        tailscale::{self, wire::TsnetPair},
    };

    /// One that trusts every device, and opens every port to it.
    struct Open4All;

    impl Gate for Open4All {
        fn trusts(&self, _: &DeviceId) -> bool {
            true
        }

        fn trust(&self, _: &DeviceId, _: &str) -> bool {
            true
        }

        fn speak(&self, _: DeviceId, _hears: Hears, _says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(std::future::pending())
        }

        fn opens(&self, _: &DeviceId, _: u16) -> bool {
            true
        }
    }

    /// Has the tailnet address `at` lead to `to`.
    fn through_tailscale(to: &Listening, at: &str) -> tailscale::test_mock::RouteGuard {
        let front = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        front.set_nonblocking(true).unwrap();
        let route = tailscale::test_mock::register(at, 44330, front.local_addr().unwrap());
        let door = to.linked().door;
        let front = tokio::net::TcpListener::from_std(front).unwrap();
        tokio::spawn(async move {
            while let Ok((stream, _)) = front.accept().await {
                door.take_stream(stream);
            }
        });
        route
    }

    #[tokio::test]
    async fn a_link_through_tailscale_goes_over_the_local_network_and_the_bridge_tells_so() {
        let _stays = network().await;
        let (here, there) = (TestHome::new("lan-a"), TestHome::new("lan-b"));
        let (a, b) = (listening(&here).await, listening(&there).await);

        // Each as Tailscale leads there.
        let _routes = [(&a, "100.99.42.94"), (&b, "100.99.42.93")].map(|(to, at)| through_tailscale(to, at));
        let peer = b.linked().host.clone();
        let reach = ["tsnet:100.99.42.93:44330".to_owned(), format!("127.0.0.1:{}", b.port().unwrap())];
        assert!(a.linked().ensure_peer_link(&peer, &reach).await);
        assert!(matches!(a.linked().calls.peers.live(&peer), Some(LinkConn::Tsnet(..))));

        let peer_home = kept::other(&here, &peer);
        let (tell, mut ways) = mpsc::unbounded_channel();
        let (home, host) = (peer_home.clone(), peer.clone());
        tokio::spawn(async move {
            crate::doors::watch_bridged(&home, &host, &mut |way| tell.send(way).unwrap()).await;
        });
        let mut goes = async |by| {
            let says = async { while ways.recv().await.expect("there is a link") != by {} };
            tokio::time::timeout(Duration::from_secs(5), says).await.expect("it says so soon");
        };
        goes(Transport::Local).await;

        let serves = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = serves.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut stream, _) = serves.accept().await.unwrap();
            stream.write_all(b"tide").await.unwrap();
        });
        let (mut hears, _says) = crate::doors::open_bridged_tcp(&peer_home, &peer, port).await.unwrap();
        let mut heard = [0; 4];
        hears.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"tide");

        // A link that the other one made takes over, and it tells how that goes.
        let own = a.linked().host.clone();
        let made = b
            .linked()
            .calls
            .dial(&own, &["tsnet:100.99.42.94:44330".to_owned()], Duration::from_secs(10))
            .await
            .unwrap();
        let (mut send, mut recv) = made.open_bi().await.unwrap();
        carrier::send_open(&mut send, &carrier::Open::Reverse {}).await.unwrap();
        recv.read_exact(&mut [0]).await.unwrap();
        goes(Transport::Tailscale).await;
        made.close(0, b"bye");
        goes(Transport::Local).await;

        a.close().await;
        b.close().await;
        assert_eq!(ways.recv().await, None, "it ends with the last link");
    }

    /// A host in a folder of its own.
    async fn listening(home: &Path) -> Listening {
        listen_with_tsnet(&home.join("key"), Arc::new(Open4All), &Relays::Off, None).await.unwrap()
    }

    #[tokio::test]
    async fn a_connection_that_arrives_while_the_host_closes_is_turned_away() {
        let home = TestHome::new("late");
        let host = listening(&home).await;
        let linked = host.linked();
        host.close().await;

        // Its handshake was under way as the host closed.
        let pair = TsnetPair::new().await;
        let door = linked.door.clone();
        let arrives = tokio::spawn(async move { door.take_in(pair.host.into()).await });
        tokio::time::timeout(Duration::from_secs(2), pair.device.closed()).await.expect("it is closed at once");
        tokio::time::timeout(Duration::from_secs(2), arrives).await.expect("nobody waits on it").unwrap();
        assert_eq!(linked.active_connections(), 0);
    }

    #[tokio::test]
    async fn a_link_that_answers_nothing_is_let_go_by_who_dials_over_it() {
        let home = TestHome::new("silent");
        let host = listening(&home).await;
        let linked = host.linked();
        let (silent, talks) = (TsnetPair::new().await, TsnetPair::new().await);
        let peers = ["a", "b"].map(|name| HostId(name.repeat(64)));
        let _silent = linked.calls.peers.keep(&peers[0], Made::Here, &silent.device.clone().into());
        let _talks = linked.calls.peers.keep(&peers[1], Made::Here, &talks.device.clone().into());
        // This one is too busy to take another stream, and still says things on the one it has.
        let (mut send, _recv) = talks.device.open_bi().await.unwrap();
        send.write_all(b"?").await.unwrap();
        let (mut says, _hears) = talks.host.accept_bi().await.unwrap();
        tokio::spawn(async move {
            while says.write_all(b"tick").await.is_ok() {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });

        tokio::time::pause();
        silent.silence();
        let (over_silent, over_busy) = tokio::join!(linked.dial_peer(&peers[0], &[]), linked.dial_peer(&peers[1], &[]));
        assert!(over_silent.is_none() && over_busy.is_none());
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(linked.calls.peers.live(&peers[0]).is_none(), "the next dial must not wait on it again");
        assert!(linked.calls.peers.live(&peers[1]).is_some(), "what is open on it must not break");
    }

    #[tokio::test]
    async fn a_link_looks_for_the_local_network_when_the_host_finds_it_moved() {
        let _moves = network().await;
        let home = TestHome::new("moved");
        let relays = Relays::Own("http://127.0.0.1:9".to_owned());
        let host =
            listen(&home.join("key"), Arc::new(Open4All), &relays, None, Duration::from_millis(100)).await.unwrap();
        let pair = TsnetPair::new().await;
        let (look, mut looks) = mpsc::unbounded_channel();
        LinkConn::from(pair.device.clone()).seek_lan(host.linked().host.clone(), move || {
            let _ = look.send(());
            std::future::ready(None)
        });
        for nth in ["first", "second"] {
            let looked = tokio::time::timeout(Duration::from_secs(5), looks.recv()).await;
            assert!(looked.is_ok_and(|looked| looked.is_some()), "it never looked a {nth} time");
        }
        host.close().await;
    }

    /// The endpoint may hear of it from the system before this host looks for itself, or may find it out.
    #[tokio::test]
    async fn a_link_looks_for_the_local_network_when_the_endpoint_finds_it_moved() {
        let _moves = network().await;
        let home = TestHome::new("moved-endpoint");
        let host = listening(&home).await;
        let pair = TsnetPair::new().await;
        let (look, mut looks) = mpsc::unbounded_channel();
        LinkConn::from(pair.device.clone()).seek_lan(host.linked().host.clone(), move || {
            let _ = look.send(());
            std::future::ready(None)
        });
        // It also finds out where it is to begin with.
        while tokio::time::timeout(Duration::from_secs(1), looks.recv()).await.is_ok() {}

        host.linked.endpoint.add_external_addr("100.99.42.95:44330".parse().unwrap()).await;
        let looked = tokio::time::timeout(Duration::from_secs(5), looks.recv()).await;
        assert!(looked.is_ok_and(|looked| looked.is_some()), "it never looked again");
        host.close().await;
    }

    #[tokio::test]
    async fn a_host_that_closed_shakes_hands_with_nobody() {
        let home = TestHome::new("closed");
        let host = listening(&home).await;
        let linked = host.linked();
        host.close().await;
        let (wire, mut far) = tokio::io::duplex(1024);
        linked.door.take_stream(wire);
        let heard = tokio::time::timeout(Duration::from_secs(2), far.read(&mut [0])).await;
        assert_eq!(heard.expect("it is let go of at once").unwrap(), 0);
    }
}
