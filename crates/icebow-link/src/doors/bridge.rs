//! The peer bridge: a local-only door the host's `icebowd` opens so this computer's other Icebow
//! clients can reach a paired computer over the link the daemon already holds to it, when that
//! computer cannot be dialed directly. A request names the peer and what to open there: its control
//! line, a TCP port, a probe of one, or how the link to it goes.

use std::{
    io::{Read, Write},
    path::Path,
    sync::Arc,
};

use icebow_proto::HostId;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{Semaphore, mpsc},
    time::timeout,
};

use super::entrance::{Entrance, Hears, Inside, Local, SAYS, Says};
use crate::{
    Transport,
    conn::{LinkRecv, LinkSend},
    kept,
};

/// How many it serves at the same time.
const SERVED: usize = 64;
/// The most bytes that a request takes.
const REQUEST: u16 = 320;

fn entrance(home: &Path) -> Entrance {
    Entrance { socket: home.join("icebowd.peer.sock"), loopback: home.join("icebowd.peer") }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PeerBridgeReq {
    Control { peer: HostId },
    Tcp { peer: HostId, port: u16 },
    Probe { peer: HostId, port: u16 },
    Way { peer: HostId },
}

impl PeerBridgeReq {
    fn parse(raw: &str) -> Self {
        if let Some(rest) = raw.strip_prefix("tcp:")
            && let Some((p, host)) = rest.split_once(':')
            && let Ok(port) = p.parse::<u16>()
            && !host.is_empty()
        {
            return Self::Tcp { peer: HostId(host.to_owned()), port };
        }
        if let Some(rest) = raw.strip_prefix("probe:")
            && let Some((p, host)) = rest.split_once(':')
            && let Ok(port) = p.parse::<u16>()
            && !host.is_empty()
        {
            return Self::Probe { peer: HostId(host.to_owned()), port };
        }
        if let Some(host) = raw.strip_prefix("way:") {
            return Self::Way { peer: HostId(host.to_owned()) };
        }
        Self::Control { peer: HostId(raw.to_owned()) }
    }

    /// How it is sent: how long it is, and what [`Self::parse`] reads.
    fn sent(&self) -> Option<Vec<u8>> {
        let text = match self {
            Self::Control { peer } => peer.0.clone(),
            Self::Tcp { peer, port } => format!("tcp:{port}:{}", peer.0),
            Self::Probe { peer, port } => format!("probe:{port}:{}", peer.0),
            Self::Way { peer } => format!("way:{}", peer.0),
        };
        let length = u16::try_from(text.len()).ok()?;
        Some([&length.to_be_bytes(), text.as_bytes()].concat())
    }

    async fn heard(hears: &mut Hears) -> Option<Self> {
        let length = timeout(SAYS, hears.read_u16()).await.ok()?.ok()?;
        if length == 0 || length > REQUEST {
            return None;
        }
        let mut text = vec![0; usize::from(length)];
        timeout(SAYS, hears.read_exact(&mut text)).await.ok()?.ok()?;
        Some(Self::parse(&String::from_utf8(text).ok()?))
    }
}

pub(crate) enum PeerBridgeOpened {
    Stream(LinkSend, LinkRecv),
    Probe(u8),
    /// Says how the link goes, for as long as it is heard.
    Way(mpsc::UnboundedReceiver<Transport>),
}

/// How a link may go, each told over the bridge by its place here.
const WAYS: [Transport; 4] = [Transport::Local, Transport::Tailscale, Transport::Direct, Transport::Relay];

/// Opens the bridge in `home` to the programs whose process `allows_pid` admits, and gives what there is to
/// run for it, which it is open as long as. One that dials `<home>/hosts/<peer>` can then go over the
/// connection that this daemon holds to the peer, when the peer's relay or firewall lets nobody in.
pub(crate) fn serve_peer_bridge<F, Opening>(
    home: &Path,
    allows_pid: impl Fn(u32) -> bool + Send + Sync + 'static,
    open_peer: F,
) -> Option<impl Future<Output = ()> + Send + 'static>
where
    F: Fn(PeerBridgeReq) -> Opening + Send + Sync + 'static,
    Opening: Future<Output = Option<PeerBridgeOpened>> + Send + 'static,
{
    let opened = entrance(home).open(Local::of_this_machine()).ok()?;
    let (open_peer, serving) = (Arc::new(open_peer), Arc::new(Semaphore::new(SERVED)));
    let answers = opened.answer(
        move |process| process.is_none_or(&allows_pid),
        move |hears, says, _| {
            let Ok(serves) = Arc::clone(&serving).try_acquire_owned() else { return };
            let open_peer = Arc::clone(&open_peer);
            tokio::spawn(async move {
                let _serves = serves;
                serve(hears, says, &*open_peer).await;
            });
        },
    );
    Some(async move {
        let _ = answers.await;
    })
}

async fn serve<Opening>(mut hears: Hears, mut says: Says, open_peer: &(impl Fn(PeerBridgeReq) -> Opening + Sync))
where
    Opening: Future<Output = Option<PeerBridgeOpened>> + Send,
{
    let Some(asked) = PeerBridgeReq::heard(&mut hears).await else { return };
    let opened = open_peer(asked).await;
    if says.write_all(&[u8::from(opened.is_some())]).await.is_err() {
        return;
    }
    match opened {
        Some(PeerBridgeOpened::Stream(mut send, mut recv)) => {
            let mut there = tokio::io::join(&mut recv, &mut send);
            let _ = tokio::io::copy_bidirectional(&mut tokio::io::join(hears, says), &mut there).await;
            let _ = send.finish().await;
        }
        Some(PeerBridgeOpened::Probe(code)) => {
            let _ = says.write_all(&[code]).await;
            let _ = says.flush().await;
        }
        Some(PeerBridgeOpened::Way(mut told)) => {
            let tells = async {
                while let Some(now) = told.recv().await {
                    let place = WAYS.iter().position(|way| *way == now).and_then(|place| u8::try_from(place).ok());
                    if let Some(place) = place
                        && says.write_all(&[place]).await.is_err()
                    {
                        break;
                    }
                }
            };
            tokio::select! {
                () = tells => {}
                // The client hung up: it says nothing more.
                _ = hears.read_u8() => {}
            }
        }
        None => {}
    }
}

/// Asks the daemon of this computer for what the kept one of `peer_home` (`<icebow_home>/hosts/<peer>`)
/// is to open. None when no daemon answers, or it has no link to that one.
async fn ask(peer_home: &Path, asked: &PeerBridgeReq) -> Option<(Hears, Says)> {
    let (mut hears, mut says) = entrance(kept::root_of(peer_home)?).enter_async().await.ok()?;
    timeout(SAYS, says.write_all(&asked.sent()?)).await.ok()?.ok()?;
    let opened = timeout(SAYS, hears.read_u8()).await.ok()?.ok()?;
    (opened == 1).then_some((hears, says))
}

pub(crate) async fn open_bridged_tcp(peer_home: &Path, target: &HostId, port: u16) -> Option<(Hears, Says)> {
    ask(peer_home, &PeerBridgeReq::Tcp { peer: target.clone(), port }).await
}

/// Asks the far host, through the bridge, whether a server listens on `port` there. Its answer is
/// one of the link's probe codes (`PROBE_OPEN`, …), or none when the bridge or the host is silent.
pub(super) async fn probe_bridged_port(peer_home: &Path, target: &HostId, port: u16) -> Option<u8> {
    let (mut hears, _says) = ask(peer_home, &PeerBridgeReq::Probe { peer: target.clone(), port }).await?;
    timeout(SAYS, hears.read_u8()).await.ok()?.ok()
}

/// Tells `on_change` how what is opened to `target` through this computer's `icebowd` goes, now and
/// each time that changes, until `icebowd` holds no link to it.
pub(crate) async fn watch_bridged(peer_home: &Path, target: &HostId, on_change: &mut (impl FnMut(Transport) + Send)) {
    // Letting go of `_says` would hang up.
    let Some((mut hears, _says)) = ask(peer_home, &PeerBridgeReq::Way { peer: target.clone() }).await else { return };
    while let Ok(place) = hears.read_u8().await {
        if let Some(way) = WAYS.get(usize::from(place)) {
            on_change(*way);
        }
    }
}

/// Opens what a control line to `target` goes over.
pub(super) fn open_control(peer_home: &Path, target: &HostId) -> Option<Inside> {
    let mut inside = entrance(kept::root_of(peer_home)?).enter(SAYS).ok()?;
    inside.write_all(&PeerBridgeReq::Control { peer: target.clone() }.sent()?).ok()?;
    let mut opened = [0];
    inside.read_exact(&mut opened).ok()?;
    (opened == [1]).then_some(inside)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::private::TestHome;

    #[tokio::test]
    async fn peer_bridge_enforces_allows_pid_and_allows_authorized_caller() {
        let home = TestHome::new("bridge");
        let target = HostId("peer-a".into());
        let peer_home = kept::other(&home, &target);
        std::fs::create_dir_all(&peer_home).unwrap();

        let this = std::process::id();
        for (allows_this, answer) in [(false, None), (true, Some(9))] {
            let allows = move |process| (process == this) == allows_this;
            let bridge = serve_peer_bridge(&home, allows, |_| async { Some(PeerBridgeOpened::Probe(9)) });
            let asks = probe_bridged_port(&peer_home, &target, 8080);
            tokio::select! {
                answered = asks => assert_eq!(answered, answer, "allowed: {allows_this}"),
                () = bridge.expect("it opens") => panic!("the bridge ended"),
            }
        }
    }
}
