//! How a device dials the host it is paired with.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use icebow_proto::HostId;
use iroh::{Endpoint, EndpointAddr, SecretKey};
use tokio::{
    io::AsyncReadExt,
    sync::Notify,
    task::{JoinSet, spawn_blocking},
    time::Instant,
};

use crate::{
    DialError,
    carrier::{ALPN, Open, allows_ip_for_relays, cached_client_endpoint, recover_client_endpoint, runtime, send_open},
    conn::{LinkConn, LinkRecv, LinkSend},
    doors::Line,
    kept::{self, Paired},
    nearby::{self, lan},
    private::identity,
    reach,
    relays::{Relays, relays_of},
    tailscale,
};

/// Cooperative cancellation token for an in-flight [`dial_until`] call (e.g. when the OS switches
/// network routes or the client closes while waiting on stale sockets).
#[derive(Clone, Default)]
pub struct DialCancel {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl DialCancel {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Acquire)
    }

    async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// How long a dial tries one thing before it turns to the next as well.
struct Patience {
    /// For where the host is known to be, and what this computer's daemon holds.
    known: Duration,
    /// For where else it may be on the local network.
    near: Duration,
    /// For all that is tried after `known`.
    rest: Duration,
}

impl Default for Patience {
    fn default() -> Self {
        Self { known: Duration::from_secs(3), near: Duration::from_millis(1500), rest: Duration::from_secs(14) }
    }
}

/// How long the daemon may take on once `Patience::known` is over, as it does through a slow relay.
const DAEMON: Duration = Duration::from_secs(2);

pub fn dial(home: &Path) -> Result<Line, DialError> {
    dial_until(home, &DialCancel::default())
}

/// Dials a paired host just like [`dial`], but aborts promptly with [`DialError::Unreachable`] if
/// `cancel` is triggered while waiting on stale routes.
pub fn dial_until(home: &Path, cancel: &DialCancel) -> Result<Line, DialError> {
    dial_with(home, &Patience::default(), nearby::look_host, cancel)
}

/// Opens a control [`Line`] to the paired computer kept in `peer_home` (`<icebow_home>/hosts/<peer>`)
/// over this computer's running `icebowd`, which holds a link to it.
pub fn dial_via_local_daemon(peer_home: &Path) -> Option<Line> {
    Line::through_daemon(peer_home, &kept::host_of(peer_home)?)
}

fn dial_with(
    home: &Path,
    patience: &Patience,
    look: impl FnOnce(&HostId) -> Option<Vec<String>> + Send + 'static,
    cancel: &DialCancel,
) -> Result<Line, DialError> {
    if cancel.is_cancelled() {
        return Err(DialError::Unreachable);
    }
    runtime().block_on(async {
        let dialing = Dialing::of(home).await?;
        let found = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(DialError::Unreachable),
            found = dialing.find(patience, look) => found,
        };
        match found {
            Some(Found::Daemon(line)) => Ok(line),
            Some(Found::Host(dialed)) => dialing.line(dialed),
            None => {
                dialing.recover().await;
                // The daemon may have got there meanwhile.
                let line = if cancel.is_cancelled() { None } else { dialing.ask_daemon().await.ok().flatten() };
                line.ok_or(DialError::Unreachable)
            }
        }
    })
}

/// A host that answers.
struct Dialed {
    connection: LinkConn,
    send: LinkSend,
    recv: LinkRecv,
    /// Whether it knows this device.
    taken: bool,
    /// Where it was found.
    at: Vec<String>,
}

impl Dialed {
    async fn on(connection: LinkConn, at: Vec<String>) -> anyhow::Result<Self> {
        let (mut send, mut recv) = connection.open_bi().await?;
        send_open(&mut send, &Open::Control {}).await?;
        let taken = recv.read_u8().await? == 1;
        Ok(Self { connection, send, recv, taken, at })
    }
}

enum Found {
    Host(Dialed),
    /// A line through this computer's daemon, which holds a link to it.
    Daemon(Line),
}

type Race = JoinSet<anyhow::Result<Dialed>>;

/// The first in `race` to reach the host, if one does `until` then.
async fn first(race: &mut Race, until: Instant) -> Option<Dialed> {
    let reached = async {
        while let Some(ended) = race.join_next().await {
            if let Ok(Ok(dialed)) = ended {
                return Some(dialed);
            }
        }
        None
    };
    tokio::time::timeout_at(until, reached).await.ok().flatten()
}

/// A dial of the host that a device is paired with.
struct Dialing {
    home: PathBuf,
    paired: Paired,
    key: SecretKey,
    relays: Relays,
    known: EndpointAddr,
    endpoint: Endpoint,
    /// How many of its places on a tailnet it may be at although built-in Tailscale does not get there,
    /// as when the phone has moved to another network since.
    unsure: Arc<AtomicUsize>,
}

impl Dialing {
    async fn of(home: &Path) -> Result<Self, DialError> {
        let paired = kept::paired_host(home).ok_or(DialError::Unpaired)?;
        let key = identity(&home.join("device.key")).map_err(|why| DialError::Device(format!("{why:#}")))?;
        let relays = relays_of(&paired.reach);
        let known = reach::address(&paired.host, &paired.reach).map_err(|_| DialError::Unpaired)?;
        let endpoint = cached_client_endpoint(key.clone(), &relays)
            .await
            .map_err(|why| DialError::Device(format!("it could not open its end of the link: {why:#}")))?;
        Ok(Self { home: home.to_path_buf(), paired, key, relays, known, endpoint, unsure: Arc::default() })
    }

    async fn find(
        &self,
        patience: &Patience,
        look: impl FnOnce(&HostId) -> Option<Vec<String>> + Send + 'static,
    ) -> Option<Found> {
        let mut race = Race::new();
        self.join_known(&mut race);
        let mut daemon = self.ask_daemon();
        let mut asking = true;
        let over = tokio::time::sleep(patience.known);
        tokio::pin!(over);
        while asking || !race.is_empty() {
            tokio::select! {
                biased;
                Some(ended) = race.join_next() => {
                    if let Ok(Ok(dialed)) = ended {
                        return Some(Found::Host(dialed));
                    }
                }
                line = &mut daemon, if asking => {
                    asking = false;
                    if let Ok(Some(line)) = line {
                        return Some(Found::Daemon(line));
                    }
                }
                () = &mut over => break,
            }
        }
        if asking && let Ok(Ok(Some(line))) = tokio::time::timeout(DAEMON, daemon).await {
            return Some(Found::Daemon(line));
        }

        let began = Instant::now();
        self.join_near(&mut race, look);
        let mut dialed = first(&mut race, began + patience.near.min(patience.rest)).await;
        if dialed.is_none() {
            self.join_relays(&mut race);
            dialed = first(&mut race, began + patience.rest).await;
        }
        dialed.map(Found::Host)
    }

    /// This computer's daemon may hold a link to the host, which goes where a dial does not.
    fn ask_daemon(&self) -> tokio::task::JoinHandle<Option<Line>> {
        let (home, host) = (self.home.clone(), self.paired.host.clone());
        spawn_blocking(move || Line::through_daemon(&home, &host))
    }

    fn join(&self, race: &mut Race, to: EndpointAddr, at: Vec<String>) {
        let endpoint = self.endpoint.clone();
        race.spawn(async move { Dialed::on(LinkConn::Quic(endpoint.connect(to, ALPN).await?), at).await });
    }

    /// Where the host was last.
    fn join_known(&self, race: &mut Race) {
        let began = Instant::now();
        let on_tailnet: Vec<_> = if self.relays == Relays::Tailscale {
            let places = self.paired.reach.iter();
            places.filter_map(|place| tailscale::parse_tsnet_entry(place).map(|at| (place.clone(), at))).collect()
        } else {
            Vec::new()
        };
        self.unsure.store(on_tailnet.len(), Ordering::Release);
        for to in reach::candidates(self.known.clone(), &self.paired.reach, !on_tailnet.is_empty()) {
            let endpoint = self.endpoint.clone();
            race.spawn(async move {
                Dialed::on(LinkConn::Quic(endpoint.connect(to.await?, ALPN).await?), Vec::new()).await
            });
        }
        // Each of these starts at once too, and does not wait for what its name leads to.
        for (place, (name, port)) in on_tailnet {
            let (home, key, id, reach) =
                (self.home.clone(), self.key.clone(), self.known.id, self.paired.reach.clone());
            let unsure = Arc::clone(&self.unsure);
            race.spawn(async move {
                let sure = || unsure.fetch_sub(1, Ordering::AcqRel);
                let connection = tailscale::dial_tsnet_target(&home, &key, id, &name, port).await.map_err(|why| {
                    if !why.embedded_nudgeable {
                        sure();
                    }
                    why.error
                })?;
                // It got there, so that a host which then says nothing is not for want of a way.
                let dialed = Dialed::on(LinkConn::from(connection), vec![place]).await.inspect_err(|_| {
                    sure();
                })?;
                lan::head_start(began, &reach).await;
                Ok(dialed)
            });
        }
    }

    /// Where else it may be: on this computer, or on the local network, where `look` finds it.
    fn join_near(&self, race: &mut Race, look: impl FnOnce(&HostId) -> Option<Vec<String>> + Send + 'static) {
        let Paired { host, reach, .. } = &self.paired;
        let is_loopback = |place: &String| place.parse::<SocketAddr>().is_ok_and(|at| at.ip().is_loopback());
        let here: Vec<String> = reach.iter().filter(|place| is_loopback(place)).cloned().collect();
        if !here.is_empty()
            && self.known.ip_addrs().all(|at| !at.ip().is_loopback())
            && let Ok(to) = reach::address(host, &here)
        {
            self.join(race, to, Vec::new());
        }
        let (endpoint, host, known) = (self.endpoint.clone(), host.clone(), reach.clone());
        race.spawn(async move {
            let (host, found) = spawn_blocking(move || (look(&host), host)).await.map(|(found, host)| (host, found))?;
            let fresh: Vec<String> = found.into_iter().flatten().filter(|place| !known.contains(place)).collect();
            anyhow::ensure!(!fresh.is_empty(), "it is nowhere else on the local network");
            let to = reach::address(&host, &fresh)?;
            Dialed::on(LinkConn::Quic(endpoint.connect(to, ALPN).await?), fresh).await
        });
    }

    /// The other public relays, for when it has moved from the one it was on and the lookup that would
    /// tell so does not get through. They go over the same endpoint: a relay serves one for each key.
    fn join_relays(&self, race: &mut Race) {
        if self.relays == Relays::Public {
            for to in reach::on_other_relays(&self.known, &reach::public_relays()) {
                self.join(race, to, Vec::new());
            }
        }
    }

    /// Has the next dial start afresh, now that this one got nowhere.
    async fn recover(&self) {
        recover_client_endpoint(&self.key, &self.relays, &self.endpoint).await;
        if self.unsure.load(Ordering::Acquire) > 0 {
            tailscale::nudge_on_dial_failure().await;
        }
    }

    /// The line that `dialed` makes, if the host knows this device. Keeps what is known of it now.
    fn line(self, dialed: Dialed) -> Result<Line, DialError> {
        let Self { home, paired, key, relays, .. } = self;
        let Dialed { connection, send, recv, taken, at } = dialed;
        let fails = if taken {
            let healed = healed_reach(&paired.reach, &relays, &at, &connection);
            match kept::keep_reached(&home, &paired, &healed) {
                Some(now) if now == paired.host => None,
                // This device was paired with another meanwhile, which is the one to dial.
                Some(_) => Some(DialError::Unreachable),
                None => Some(DialError::Unpaired),
            }
        } else if !paired.may_not_know_us_yet() && kept::forget_host(&home, &paired) {
            Some(DialError::Unpaired)
        } else {
            Some(DialError::Unreachable)
        };
        if let Some(why) = fails {
            connection.close(0, b"bye");
            return Err(why);
        }
        connection.seek_lan(paired.host, move || {
            // It may have told of other places since.
            let (key, relays, reach) = (key.clone(), relays.clone(), kept::reach_of(&home));
            async move { Some((cached_client_endpoint(key, &relays).await.ok()?, reach)) }
        });
        Ok(Line::over(connection, send, recv, true))
    }
}

fn keep_reach_entry_for_relays(entry: &str, relays: &Relays) -> bool {
    if entry.is_empty() {
        return false;
    }
    if tailscale::parse_magic_dns(entry).is_some() || tailscale::parse_tsnet_entry(entry).is_some() {
        return *relays == Relays::Tailscale;
    }
    if let Ok(sock) = entry.parse::<SocketAddr>() {
        return allows_ip_for_relays(sock.ip(), relays);
    }
    true
}

fn healed_reach(before: &[String], relays: &Relays, discovered: &[String], connection: &LinkConn) -> Vec<String> {
    let mut next = Vec::new();
    let mut push_unique = |entry: String| {
        if keep_reach_entry_for_relays(&entry, relays) && !next.contains(&entry) {
            next.push(entry);
        }
    };
    for place in discovered {
        push_unique(place.clone());
    }
    if let LinkConn::Quic(quic) = connection {
        let paths = quic.paths();
        let selected = paths.iter().find(|p| p.is_selected()).or_else(|| paths.iter().next());
        if let Some(iroh::TransportAddr::Ip(sock)) = selected.as_ref().map(|p| p.remote_addr())
            && (!sock.ip().is_loopback() || before.iter().all(|p| p.starts_with("127.0.0.1:")))
        {
            push_unique(sock.to_string());
        }
        if *relays == Relays::Public
            && let Some(iroh::TransportAddr::Relay(url)) = selected.as_ref().map(|p| p.remote_addr())
        {
            push_unique(url.to_string());
        }
    }
    for place in before {
        push_unique(place.clone());
    }
    next
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use super::*;
    use crate::{
        kept::{device_of, keep},
        private::TestHome,
    };

    #[test]
    #[cfg(unix)]
    fn a_device_that_cannot_keep_its_key_says_so_and_not_that_its_host_is_silent() {
        let home = TestHome::new("dial-nokey");
        kept::keep(&home, &HostId("0".repeat(64)), &["127.0.0.1:9".to_owned()]).unwrap();
        std::fs::set_permissions(&*home, std::fs::Permissions::from_mode(0o555)).unwrap();
        let said = dial(&home).err();
        std::fs::set_permissions(&*home, std::fs::Permissions::from_mode(0o755)).unwrap();
        let Some(DialError::Device(why)) = said else { panic!("it said {said:?}") };
        assert!(why.contains("device.key"), "{why}");
    }

    /// A host at the tailnet address `at` that answers each control stream with what `answer` makes of it.
    fn answering<F: Future<Output = u8> + Send>(
        key: &iroh::SecretKey,
        at: &str,
        answer: impl Fn() -> F + Send + 'static,
    ) -> tailscale::test_mock::RouteGuard {
        let front = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        front.set_nonblocking(true).unwrap();
        let route = tailscale::test_mock::register(at, 44330, front.local_addr().unwrap());
        let key = key.clone();
        runtime().spawn(async move {
            let front = tokio::net::TcpListener::from_std(front).unwrap();
            while let Ok((stream, _)) = front.accept().await {
                let conn = tailscale::wire::accept_mtls_yamux(stream, &key).await.unwrap();
                let (mut send, mut recv) = LinkConn::from(conn.clone()).accept_bi().await.unwrap();
                crate::carrier::recv_open(&mut recv).await.unwrap();
                tokio::io::AsyncWriteExt::write_all(&mut send, &[answer().await]).await.unwrap();
                conn.closed().await;
            }
        });
        route
    }

    #[test]
    fn a_dial_under_way_brings_back_no_host_that_was_forgotten_meanwhile() {
        let home = TestHome::new("dial-unpair");
        let key = iroh::SecretKey::generate();
        let host = HostId(key.public().to_string());
        kept::pair_with(&home, &host, &["tsnet:100.99.42.95:44330".to_owned()], "Studio").unwrap();
        let forgets = home.to_path_buf();
        let _route = answering(&key, "100.99.42.95", move || {
            kept::unpair(&forgets);
            std::future::ready(1)
        });
        let said = dial_with(&home, &Patience::default(), |_| None, &DialCancel::default());
        assert!(!kept::paired(&home), "the dial brought the pairing back");
        assert_eq!(said.err(), Some(DialError::Unpaired));
    }

    #[test]
    fn a_host_that_refuses_an_old_pairing_undoes_no_new_one() {
        let home = TestHome::new("dial-again");
        let key = iroh::SecretKey::generate();
        let host = HostId(key.public().to_string());
        let reach = ["tsnet:100.99.42.96:44330".to_owned()];
        keep(&home, &host, &reach).unwrap();
        let (pairs, to, at) = (home.to_path_buf(), host.clone(), reach.clone());
        let _route = answering(&key, "100.99.42.96", move || {
            // Paired afresh just as the host refuses what it was paired as before.
            kept::unpair(&pairs);
            keep(&pairs, &to, &at).unwrap();
            std::future::ready(0)
        });
        let said = dial_with(&home, &Patience::default(), |_| None, &DialCancel::default());
        assert_eq!(kept::host_of(&home), Some(host), "the new pairing is gone");
        assert!(said.is_err());
    }

    #[test]
    fn dial_until_aborts_stalled_dial_promptly_when_cancelled() {
        let client_dir = TestHome::new("cancel-dial");
        let _ = device_of(&client_dir).unwrap();
        let fake_host = HostId(iroh::SecretKey::generate().public().to_string());
        // RFC 5737 TEST-NET-1 blackhole IP forces dial to wait out head_start + fallback_patience.
        keep(&client_dir, &fake_host, &["192.0.2.1:55399".to_owned()]).unwrap();

        let cancel = DialCancel::new();
        let trigger = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            trigger.cancel();
        });

        let started = Instant::now();
        let patience =
            Patience { known: Duration::from_secs(5), near: Duration::from_secs(5), rest: Duration::from_secs(10) };
        let res = dial_with(&client_dir, &patience, |_| None, &cancel);
        let elapsed = started.elapsed();

        assert_eq!(res.err(), Some(DialError::Unreachable));
        assert!(
            elapsed < Duration::from_secs(2),
            "cancelled dial must abort promptly instead of waiting 15s (took {elapsed:?})"
        );
    }

    /// How many of the host's places a dial of `place` that reaches nobody leaves unsure.
    async fn unsure_after(host: &HostId, place: &str) -> usize {
        let home = TestHome::new("dial-unsure");
        device_of(&home).unwrap();
        keep(&home, host, &[place.to_owned()]).unwrap();
        let [known, near, rest] = [800, 100, 200].map(Duration::from_millis);
        let dialing = Dialing::of(&home).await.unwrap();
        assert!(dialing.find(&Patience { known, near, rest }, |_| None).await.is_none());
        dialing.unsure.load(Ordering::Acquire)
    }

    #[test]
    fn built_in_tailscale_is_to_start_afresh_only_where_it_may_be_what_fails() {
        let key = SecretKey::generate();
        let host = HostId(key.public().to_string());
        runtime().block_on(async {
            // It does not run.
            assert_eq!(unsure_after(&host, "tsnet:offline-peer.ts.net:44330").await, 0);

            // It gets there, and the host ends the connection before it answers.
            let front = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let _route = tailscale::test_mock::register("100.99.42.91", 44330, front.local_addr().unwrap());
            let ending = tokio::spawn(async move {
                let (stream, _) = front.accept().await.unwrap();
                tailscale::wire::accept_mtls_yamux(stream, &key).await.unwrap().close(b"shutting down");
            });
            assert_eq!(unsure_after(&host, "tsnet:100.99.42.91:44330").await, 0);
            ending.await.unwrap();

            // Nothing comes back.
            let silent = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let _route = tailscale::test_mock::register("100.99.42.92", 44330, silent.local_addr().unwrap());
            assert_eq!(unsure_after(&host, "tsnet:100.99.42.92:44330").await, 1);
        });
    }
}
