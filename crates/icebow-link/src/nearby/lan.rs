//! The local network before Tailscale. A dial lets a connection over the local network come first, and
//! one that came through Tailscale all the same gets a connection over the local network beside it as
//! soon as there is a way: what is opened from then on goes over that one, and what was open stays
//! where it is, to its end.

use std::{
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use icebow_proto::HostId;
use iroh::{
    Endpoint,
    endpoint::{Connection, WeakConnectionHandle},
};
use tokio::{
    sync::{Notify, watch},
    time::Instant,
};

use crate::{
    Transport,
    carrier::{self, ALPN, classify_connection, is_local_ip},
    reach,
};

/// How long a dial waits for the local network once it began, with a connection through Tailscale
/// ready.
const HEAD_START: Duration = Duration::from_millis(300);
const DIAL: Duration = Duration::from_secs(3);
const LOOKS_AGAIN: (Duration, Duration) = (Duration::from_secs(15), Duration::from_secs(300));

static MOVED: Notify = Notify::const_new();

/// Has every connection through Tailscale look for a way over the local network now: this device may
/// be on another.
pub(crate) fn look_again() {
    MOVED.notify_waiters();
}

/// The places in `reach` that are on a local network.
fn nearby(reach: &[String]) -> Vec<String> {
    let local = |place: &&String| place.parse::<SocketAddr>().is_ok_and(|at| is_local_ip(at.ip()));
    reach.iter().filter(local).cloned().collect()
}

/// Lets a dial of `reach` that `began` then reach it over the local network first, if it may be there.
pub(crate) async fn head_start(began: Instant, reach: &[String]) {
    if !nearby(reach).is_empty() {
        tokio::time::sleep_until(began + HEAD_START).await;
    }
}

/// Connects to `host` where its reach has it on the local network, and nowhere else. `place` gives what
/// to dial from, and the reach.
async fn connect(host: &HostId, place: impl Future<Output = Option<(Endpoint, Vec<String>)>>) -> Option<Connection> {
    let (endpoint, reach) = place.await?;
    let to = reach::address(host, &nearby(&reach)).ok().filter(|to| !to.addrs.is_empty())?;
    tokio::time::timeout(DIAL, endpoint.connect(to, ALPN)).await.ok()?.ok()
}

/// What is kept beside a connection through Tailscale: one over the local network, while there is one.
#[derive(Clone)]
pub(crate) struct Beside {
    lan: watch::Sender<Option<Connection>>,
    sought: Arc<AtomicBool>,
}

/// Becomes why the connection through Tailscale ended, once it has.
type Ends = watch::Receiver<Option<String>>;

impl Default for Beside {
    fn default() -> Self {
        Self { lan: watch::Sender::new(None), sought: Arc::default() }
    }
}

impl Beside {
    /// The connection over the local network, while it goes there.
    pub(crate) fn lan(&self) -> Option<Connection> {
        let near =
            |lan: &Connection| lan.close_reason().is_none() && classify_connection(lan) == Some(Transport::Local);
        self.lan.borrow().clone().filter(near)
    }

    /// Keeps a connection to `host` over the local network until the one it is beside `ends`. `place`
    /// gives what to dial it from and its reach, each time it is looked for. Only the first to ask for
    /// it is heard.
    pub(crate) fn seek<F, Finding>(&self, ends: Ends, host: HostId, mut place: F)
    where
        F: FnMut() -> Finding + Send + 'static,
        Finding: Future<Output = Option<(Endpoint, Vec<String>)>> + Send,
    {
        if self.sought.swap(true, Ordering::AcqRel) {
            return;
        }
        let beside = self.lan.clone();
        tokio::spawn(async move {
            // Also those from before this device moved, for as long as something is still open on them.
            let mut made: Vec<WeakConnectionHandle> = Vec::new();
            let looks = async {
                let mut pause = LOOKS_AGAIN.0;
                loop {
                    let moved = MOVED.notified();
                    tokio::pin!(moved);
                    moved.as_mut().enable();
                    if let Some(lan) = connect(&host, place()).await {
                        made.retain(|made| made.upgrade().is_some());
                        made.push(lan.weak_handle());
                        beside.send_replace(Some(lan.clone()));
                        let elsewhere = tokio::select! {
                            _ = lan.closed() => false,
                            () = &mut moved => true,
                        };
                        // Once this device moved, it may lead nowhere. What is open on it stays there.
                        beside.send_replace(None);
                        pause = LOOKS_AGAIN.0;
                        if elsewhere {
                            continue;
                        }
                    }
                    tokio::select! {
                        () = tokio::time::sleep(pause) => pause = (pause * 2).min(LOOKS_AGAIN.1),
                        () = &mut moved => pause = LOOKS_AGAIN.0,
                    }
                }
            };
            tokio::select! {
                () = ended(ends) => {}
                () = looks => {}
            }
            for lan in made.iter().filter_map(WeakConnectionHandle::upgrade) {
                lan.close(0u32.into(), b"bye");
            }
        });
    }

    /// Tells how what is opened goes, now and each time that changes, until the connection it is beside
    /// `ends`.
    pub(crate) async fn watch(self, ends: Ends, mut tell: impl FnMut(Transport)) {
        let mut beside = self.lan.subscribe();
        let mut last = None;
        let mut tell = |way| {
            if last.replace(way) != Some(way) {
                tell(way);
            }
        };
        let goes = async {
            loop {
                let lan = beside.borrow_and_update().clone();
                if let Some(lan) = lan {
                    // Anywhere else, what is opened goes through Tailscale.
                    let near = |way| if way == Transport::Local { way } else { Transport::Tailscale };
                    tokio::select! {
                        () = carrier::follow(&lan, |way| tell(near(way))) => {}
                        _ = beside.changed() => continue,
                    }
                }
                tell(Transport::Tailscale);
                if beside.changed().await.is_err() {
                    return;
                }
            }
        };
        tokio::select! {
            biased;
            () = ended(ends) => {}
            () = goes => {}
        }
    }
}

async fn ended(mut ends: Ends) {
    let _ = ends.wait_for(Option::is_some).await;
}

/// Has the tests take turns that have links look for the local network again, or that count on none
/// doing so: it concerns every link of the process.
#[cfg(test)]
pub(crate) async fn network() -> tokio::sync::MutexGuard<'static, ()> {
    static TURNS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    TURNS.lock().await
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use iroh::SecretKey;
    use tokio::sync::mpsc;

    use super::*;
    use crate::{
        conn::{LinkConn, LinkSend},
        relays::Relays,
        tailscale::wire::TsnetPair,
    };

    const SOON: Duration = Duration::from_secs(5);

    async fn told(ways: &mut mpsc::UnboundedReceiver<Transport>) -> Option<Transport> {
        tokio::time::timeout(SOON, ways.recv()).await.expect("it tells soon")
    }

    #[tokio::test]
    async fn what_is_opened_goes_over_the_local_network_for_as_long_as_there_is_a_way() {
        let _stays = network().await;
        let (here, there) = (SecretKey::generate(), SecretKey::generate());
        let pair = TsnetPair::of(&here, &there).await;
        let conn = LinkConn::from(pair.device.clone());
        let (tell, mut ways) = mpsc::unbounded_channel();
        tokio::spawn(conn.clone().watch_transport(move |way| tell.send(way).unwrap()));
        assert_eq!(told(&mut ways).await, Some(Transport::Tailscale));
        assert!(matches!(conn.open_bi().await.unwrap().0, LinkSend::Tsnet(_)));

        let host = carrier::endpoint(there.clone(), true, &Relays::Off, None).await.unwrap();
        let (came, mut comes) = mpsc::unbounded_channel();
        let listening = host.clone();
        tokio::spawn(async move {
            while let Some(incoming) = listening.accept().await {
                came.send(incoming.await.unwrap()).unwrap();
            }
        });
        let reach = [
            "tsnet:100.99.42.90:44330".to_owned(),
            SocketAddr::from((Ipv4Addr::LOCALHOST, carrier::port_of(&host).unwrap())).to_string(),
        ];
        let (device, id) = (carrier::endpoint(here, false, &Relays::Off, None).await.unwrap(), there.public());
        let dials = device.clone();
        conn.seek_lan(HostId(id.to_string()), move || std::future::ready(Some((dials.clone(), reach.to_vec()))));
        let first = comes.recv().await.unwrap();
        assert_eq!(told(&mut ways).await, Some(Transport::Local));
        let (mut open, _) = conn.open_bi().await.unwrap();
        assert!(matches!(open, LinkSend::Quic(_)));

        // On another network it looks again, and what was open stays where it is.
        look_again();
        assert_eq!(told(&mut ways).await, Some(Transport::Tailscale));
        assert_eq!(told(&mut ways).await, Some(Transport::Local));
        let second = comes.recv().await.unwrap();
        tokio::io::AsyncWriteExt::write_all(&mut open, b"still").await.unwrap();
        let mut heard = [0; 5];
        first.accept_bi().await.unwrap().1.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"still");

        second.close(0u32.into(), b"gone");
        assert_eq!(told(&mut ways).await, Some(Transport::Tailscale));
        assert!(matches!(conn.open_bi().await.unwrap().0, LinkSend::Tsnet(_)));

        look_again();
        assert_eq!(told(&mut ways).await, Some(Transport::Local));
        let third = comes.recv().await.unwrap();
        conn.close(0, b"bye");
        assert_eq!(told(&mut ways).await, None, "it tells nothing more");
        let both = async { tokio::join!(first.closed(), third.closed()) };
        tokio::time::timeout(SOON, both).await.expect("all beside it end with it, also where something is open");
        drop(device);
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_that_moves_while_it_looks_looks_again_at_once() {
        let _moves = network().await;
        let (look, mut looks) = mpsc::unbounded_channel();
        let (_over, ends) = watch::channel(None);
        let mut moves = true;
        Beside::default().seek(ends, HostId("a".repeat(64)), move || {
            look.send(()).unwrap();
            let moves = std::mem::take(&mut moves);
            async move {
                if moves {
                    look_again();
                }
                None
            }
        });
        for _ in 0..2 {
            tokio::time::timeout(Duration::from_secs(1), looks.recv()).await.expect("it looks at once").unwrap();
        }
    }

    #[tokio::test]
    async fn nothing_is_told_of_a_link_that_ended() {
        for _ in 0..32 {
            let (_over, ends) = watch::channel(Some("closed".to_owned()));
            let mut ways = Vec::new();
            Beside::default().watch(ends, |way| ways.push(way)).await;
            assert_eq!(ways, [], "it goes nowhere any more");
        }
    }

    #[tokio::test]
    async fn a_dial_waits_for_the_local_network_only_where_the_host_may_be_on_it() {
        let began = Instant::now();
        head_start(began, &["tsnet:host.ts.net:44330".to_owned(), "100.99.42.90:44330".to_owned()]).await;
        head_start(began, &["203.0.113.9:44330".to_owned()]).await;
        assert!(began.elapsed() < HEAD_START);
        let near = ["tsnet:host.ts.net:44330".to_owned(), "192.168.1.20:44330".to_owned()];
        head_start(began, &near).await;
        assert!(began.elapsed() >= HEAD_START);
        let again = Instant::now();
        head_start(began, &near).await;
        assert!(again.elapsed() < HEAD_START, "it began long enough ago");
    }
}
