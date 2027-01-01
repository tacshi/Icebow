//! A link through Tailscale: mutual TLS 1.3 (`tls`), and yamux over it for as many streams as it
//! takes, over a TCP stream from either `icebow-tsnet` or the system's own Tailscale.

mod heard;
#[cfg(test)]
mod pair;
mod stream;
mod tls;

use std::{
    future::poll_fn,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
    time::Duration,
};

use anyhow::{Result, bail};
use iroh::{EndpointId, SecretKey};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    sync::{Notify, Semaphore, mpsc, oneshot, watch},
    time::{Interval, MissedTickBehavior, sleep, sleep_until},
};
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt};

use heard::{Heard, Listened};
#[cfg(test)]
pub(crate) use pair::TsnetPair;
use stream::{End, Opened};
pub(crate) use stream::{TsnetRecv, TsnetSend};

/// How many streams each end holds open at once of those it opened; the next one waits for its turn.
/// Yamux breaks the connection where there is one too many, and counts a stream until the connection
/// has got around to letting go of it at both ends. So there is room for far more than two times this.
const OPENED_HERE: usize = 240;
const MAX_STREAMS: usize = 1024;
/// The least that yamux takes for so many streams.
const MAX_CONN_RECV_WINDOW: usize = MAX_STREAMS * 256 * 1024;
const CLOSE_GRACE: Duration = Duration::from_secs(2);

/// How often a connection is looked at. Yamux then asks the other end for a sign of life, if it has
/// been more than 10 seconds since the last, which any other end answers at once.
const LOOK_EVERY: Duration = Duration::from_secs(10);
/// How long after the other end said something a look is sure to have it asked for a sign of life.
const ASKED_AFTER: Duration = LOOK_EVERY.saturating_add(Duration::from_millis(250));
/// How long a connection may leave all that is sent unanswered.
const SILENCE: Duration = Duration::from_secs(45);
/// How long the other end has to give a sign of life once asked for one.
const SIGN_OF_LIFE: Duration = Duration::from_secs(3);
const SILENT: &str = "the other end fell silent";

/// Gives who asks a new stream.
type Asks = oneshot::Sender<Opened>;

struct Inner {
    id: u64,
    remote_id: EndpointId,
    asks: mpsc::Sender<Asks>,
    places: Arc<Semaphore>,
    came: tokio::sync::Mutex<mpsc::Receiver<Opened>>,
    /// Has the connection looked at now.
    look: Arc<Notify>,
    heard: Arc<Heard>,
    end: Arc<End>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.end.comes(true, "dropped");
    }
}

#[derive(Clone)]
pub(crate) struct TsnetConn(Arc<Inner>);

impl TsnetConn {
    /// Starts a connection with `remote_id` over `wire`, which is to be theirs alone.
    fn start<S>(wire: S, mode: yamux::Mode, remote_id: EndpointId) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);

        let mut cfg = yamux::Config::default();
        cfg.set_max_num_streams(MAX_STREAMS);
        cfg.set_max_connection_receive_window(Some(MAX_CONN_RECV_WINDOW));
        cfg.set_read_after_close(true);

        let (heard, end, look) = (Arc::<Heard>::default(), Arc::<End>::default(), Arc::<Notify>::default());
        let (asks, asked) = mpsc::channel(64);
        let (comes, came) = mpsc::channel(OPENED_HERE);
        let mut looks = tokio::time::interval(LOOK_EVERY);
        looks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let wire = Listened::new(wire, heard.clone()).compat();
        let driver = Driver {
            yamux: yamux::Connection::new(wire, cfg, mode),
            asked,
            waiting: None,
            comes,
            looks,
            heard: heard.clone(),
        };
        tokio::spawn(driver.run(end.clone(), look.clone()));
        Self(Arc::new(Inner {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            remote_id,
            asks,
            places: Arc::new(Semaphore::new(OPENED_HERE)),
            came: tokio::sync::Mutex::new(came),
            look,
            heard,
            end,
        }))
    }

    pub(crate) fn id(&self) -> u64 {
        self.0.id
    }

    pub(crate) fn remote_id(&self) -> EndpointId {
        self.0.remote_id
    }

    pub(crate) fn close(&self, reason: &[u8]) {
        self.0.end.comes(true, String::from_utf8_lossy(reason));
    }

    pub(crate) fn close_reason(&self) -> Option<String> {
        self.ends().borrow().clone()
    }

    /// Becomes why this connection ended, once it has. It does not keep the connection.
    pub(crate) fn ends(&self) -> watch::Receiver<Option<String>> {
        self.0.end.why()
    }

    pub(crate) async fn closed(&self) {
        self.0.end.over().await;
    }

    /// Opens a stream, once there is a place for it.
    pub(crate) async fn open_bi(&self) -> Result<(TsnetSend, TsnetRecv)> {
        let opens = async {
            let place = self.0.places.clone().acquire_owned().await.ok()?;
            let (gives, given) = oneshot::channel();
            self.0.asks.send(gives).await.ok()?;
            Some(given.await.ok()?.split(&self.0.end, Some(place)))
        };
        tokio::select! {
            biased;
            () = self.closed() => {}
            opened = opens => if let Some(opened) = opened {
                return Ok(opened);
            },
        }
        bail!("tsnet connection closed")
    }

    pub(crate) async fn accept_bi(&self) -> Result<(TsnetSend, TsnetRecv)> {
        match self.0.came.lock().await.recv().await {
            Some(opened) => Ok(opened.split(&self.0.end, None)),
            None => bail!("tsnet connection closed"),
        }
    }

    /// How many times the other end said something so far, on whatever stream.
    pub(crate) fn heard(&self) -> u64 {
        self.0.heard.times()
    }

    /// Ends this connection if the other end gives no sign of life, for when it left something
    /// unanswered, with `heard` as it was before.
    pub(crate) async fn end_if_silent_since(&self, heard: u64) {
        if self.heard() != heard {
            return;
        }
        if let Some(last) = self.0.heard.last() {
            sleep_until(last + ASKED_AFTER).await;
        }
        self.0.look.notify_one();
        sleep(SIGN_OF_LIFE).await;
        if self.heard() == heard {
            self.0.end.comes(false, SILENT);
        }
    }
}

/// What has the connection going, until it ends.
struct Driver<S> {
    yamux: yamux::Connection<Compat<Listened<S>>>,
    asked: mpsc::Receiver<Asks>,
    /// The next to get a stream, as yamux can open none right now.
    waiting: Option<Asks>,
    comes: mpsc::Sender<Opened>,
    looks: Interval,
    heard: Arc<Heard>,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Driver<S> {
    async fn run(mut self, end: Arc<End>, look: Arc<Notify>) {
        let ended = loop {
            tokio::select! {
                biased;
                () = end.over() => break None,
                () = look.notified() => {}
                why = poll_fn(|cx| self.poll(cx)) => break Some(why),
            }
        };
        match ended {
            Some(why) => end.comes(false, why),
            None if end.is_from_here() => {
                let _ = tokio::time::timeout(CLOSE_GRACE, poll_fn(|cx| self.yamux.poll_close(cx))).await;
            }
            // Nobody is there to take leave of.
            None => {}
        }
    }

    /// Becomes why the connection ended.
    fn poll(&mut self, cx: &mut Context<'_>) -> Poll<String> {
        while self.looks.poll_tick(cx).is_ready() {
            if self.heard.silent_for(SILENCE) {
                return Poll::Ready(SILENT.to_owned());
            }
        }
        loop {
            // This also has yamux let go of the streams that are no longer held, so it comes first. It
            // comes last as well, or yamux would not hear of what is sent on a stream just opened.
            while let Poll::Ready(came) = self.yamux.poll_next_inbound(cx) {
                match came {
                    // One more than fit is let go of, which resets it.
                    Some(Ok(stream)) => drop(self.comes.try_send(self.opened(stream))),
                    Some(Err(why)) => return Poll::Ready(format!("yamux error: {why}")),
                    None => return Poll::Ready("peer closed".to_owned()),
                }
            }
            let mut opened_some = false;
            while let Some(gives) = self.next_to_open(cx) {
                match self.yamux.poll_new_outbound(cx) {
                    Poll::Ready(Ok(stream)) => {
                        let _ = gives.send(self.opened(stream));
                        opened_some = true;
                    }
                    Poll::Ready(Err(why)) => return Poll::Ready(format!("yamux error: {why}")),
                    Poll::Pending => {
                        self.waiting = Some(gives);
                        break;
                    }
                }
            }
            if !opened_some {
                return Poll::Pending;
            }
        }
    }

    fn next_to_open(&mut self, cx: &mut Context<'_>) -> Option<Asks> {
        loop {
            let next = match self.waiting.take() {
                Some(next) => next,
                None => match self.asked.poll_recv(cx) {
                    Poll::Ready(next) => next?,
                    Poll::Pending => return None,
                },
            };
            if !next.is_closed() {
                return Some(next);
            }
        }
    }

    fn opened(&self, stream: yamux::Stream) -> Opened {
        Opened { following: self.heard.follow(stream.id()), stream }
    }
}

/// Connects over `stream` to `host`, and to nobody else.
pub(crate) async fn connect_mtls_yamux<S>(stream: S, key: &SecretKey, host: EndpointId) -> Result<TsnetConn>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let tls = tls::connect(stream, key, host).await?;
    Ok(TsnetConn::start(tls, yamux::Mode::Client, host))
}

/// Takes the connection of whoever dials over `stream`, whom it tells apart by the key they hold.
pub(crate) async fn accept_mtls_yamux<S>(stream: S, key: &SecretKey) -> Result<TsnetConn>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (tls, device) = tls::accept(stream, key).await?;
    Ok(TsnetConn::start(tls, yamux::Mode::Server, device))
}

#[cfg(test)]
mod tests {
    use std::io;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    #[tokio::test]
    async fn mtls_yamux_authenticates_both_ed25519_identities_and_multiplexes() {
        let (device, host) = (SecretKey::generate(), SecretKey::generate());
        let pair = TsnetPair::of(&device, &host).await;

        assert_eq!(pair.device.remote_id(), host.public());
        assert_eq!(pair.host.remote_id(), device.public());

        let srv = pair.host.clone();
        let echo_task = tokio::spawn(async move {
            let (mut s, mut r) = srv.accept_bi().await.unwrap();
            let mut buf = Vec::new();
            r.read_to_end(&mut buf).await.unwrap();
            s.write_all(&buf).await.unwrap();
            s.finish().await.unwrap();
        });

        let (mut cs, mut cr) = pair.device.open_bi().await.unwrap();
        cs.write_all(b"hello-yamux-half-close").await.unwrap();
        cs.finish().await.unwrap();

        let mut echoed = Vec::new();
        cr.read_to_end(&mut echoed).await.unwrap();
        assert_eq!(echoed, b"hello-yamux-half-close");
        echo_task.await.unwrap();

        pair.device.close(b"done");
        assert_eq!(pair.device.close_reason().as_deref(), Some("done"));
        tokio::time::timeout(Duration::from_secs(2), pair.host.closed()).await.unwrap();
        assert!(pair.host.close_reason().is_some());
    }

    #[tokio::test]
    async fn local_close_wakes_parked_stream_reader_and_drop_closes_peer() {
        let pair = TsnetPair::new().await;

        let (mut _cs, mut cr) = pair.device.open_bi().await.unwrap();
        let read_task = tokio::spawn(async move {
            let mut buf = [0u8; 16];
            cr.read(&mut buf).await
        });
        tokio::time::sleep(Duration::from_millis(30)).await;
        pair.device.close(b"revoked");
        let n = tokio::time::timeout(Duration::from_secs(2), read_task).await.unwrap().unwrap().unwrap();
        assert_eq!(n, 0, "local close must immediately wake parked TsnetRecv::poll_read with EOF");

        drop(pair.device);
        tokio::time::timeout(Duration::from_secs(2), pair.host.closed()).await.unwrap();
    }

    /// Opens streams until the next one has to wait, and says so much on each that the other end sees it.
    async fn fill(conn: &TsnetConn) -> Vec<(TsnetSend, TsnetRecv)> {
        let mut held = Vec::new();
        while let Ok(opened) = tokio::time::timeout(Duration::from_millis(100), conn.open_bi()).await {
            let (mut send, recv) = opened.expect("one stream too many must not break the connection");
            send.write_all(b"x").await.unwrap();
            held.push((send, recv));
        }
        held
    }

    #[tokio::test]
    async fn one_stream_too_many_waits_and_breaks_nothing() {
        let pair = TsnetPair::new().await;
        let (mut send, mut recv) = pair.device.open_bi().await.unwrap();
        send.write_all(b"control").await.unwrap();
        let (mut control_send, mut control_recv) = pair.host.accept_bi().await.unwrap();
        control_recv.read_exact(&mut [0; 7]).await.unwrap();
        for conn in [pair.host.clone(), pair.device.clone()] {
            tokio::spawn(async move {
                while let Ok((send, mut recv)) = conn.accept_bi().await {
                    tokio::spawn(async move {
                        let _ = tokio::io::copy(&mut recv, &mut tokio::io::sink()).await;
                        drop(send);
                    });
                }
            });
        }

        // Each end opens all it may, lets go of them all at once, and does so again.
        for _ in 0..3 {
            let (here, there) = tokio::join!(fill(&pair.device), fill(&pair.host));
            assert!(here.len() > 150 && there.len() > 150, "only {} and {}", here.len(), there.len());

            let waits = pair.device.clone();
            let mut waits = tokio::spawn(async move { waits.open_bi().await.map(drop) });
            assert!(tokio::time::timeout(Duration::from_millis(50), &mut waits).await.is_err(), "it must wait");
            drop(here);
            tokio::time::timeout(Duration::from_secs(2), waits).await.expect("it gets its turn").unwrap().unwrap();
        }

        control_send.write_all(b"still").await.unwrap();
        let mut heard = [0; 5];
        recv.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"still");
        assert_eq!((pair.device.close_reason(), pair.host.close_reason()), (None, None));
    }

    #[tokio::test]
    async fn one_that_waits_to_open_hears_that_the_connection_closed() {
        let pair = TsnetPair::new().await;
        let _held = fill(&pair.device).await;
        let waits = pair.device.clone();
        let waits = tokio::spawn(async move { waits.open_bi().await.map(drop) });
        tokio::task::yield_now().await;
        pair.device.close(b"bye");
        let waited = tokio::time::timeout(Duration::from_secs(2), waits).await.expect("it ends with the connection");
        assert!(waited.unwrap().is_err());
    }

    /// What `recv` still brings, and how it ends.
    async fn rest(recv: &mut TsnetRecv) -> (Vec<u8>, Option<io::ErrorKind>) {
        let mut heard = Vec::new();
        let ends = tokio::time::timeout(Duration::from_secs(2), recv.read_to_end(&mut heard)).await;
        (heard, ends.expect("it ends").err().map(|why| why.kind()))
    }

    #[tokio::test]
    async fn a_reader_hears_all_that_arrived_and_then_whether_it_was_cut_off() {
        for cut in [true, false] {
            let pair = TsnetPair::new().await;
            let mut ends = Vec::new();
            for _ in 0..2 {
                let (mut send, recv) = pair.device.open_bi().await.unwrap();
                send.write_all(b"?").await.unwrap();
                let (mut host_send, _host_recv) = pair.host.accept_bi().await.unwrap();
                host_send.write_all(b"tide").await.unwrap();
                host_send.flush().await.unwrap();
                ends.push((send, recv, host_send));
            }
            let (_cut_send, mut cut_off, _host_send) = ends.pop().unwrap();
            let (_send, mut finished, mut host_send) = ends.pop().unwrap();
            host_send.finish().await.unwrap();
            let (mut parked_send, mut parked) = pair.device.open_bi().await.unwrap();
            parked_send.write_all(b"?").await.unwrap();
            let parked = tokio::spawn(async move { rest(&mut parked).await });
            tokio::time::sleep(Duration::from_millis(50)).await;

            if cut {
                pair.cut()
            } else {
                pair.host.close(b"bye")
            }
            tokio::time::timeout(Duration::from_secs(4), pair.device.closed()).await.unwrap();

            assert_eq!(rest(&mut finished).await, (b"tide".to_vec(), None), "the host had said all of it");
            let reset = Some(io::ErrorKind::ConnectionReset);
            assert_eq!(rest(&mut cut_off).await, (b"tide".to_vec(), reset), "the host may have had more to say");
            assert_eq!(parked.await.unwrap(), (Vec::new(), reset));
        }
    }

    #[tokio::test]
    async fn closing_here_keeps_nothing_from_who_reads_at_once() {
        let pair = TsnetPair::new().await;
        let (mut send, mut recv) = pair.device.open_bi().await.unwrap();
        send.write_all(b"?").await.unwrap();
        let (mut host_send, _host_recv) = pair.host.accept_bi().await.unwrap();
        host_send.write_all(b"tide").await.unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        pair.device.close(b"bye");
        assert_eq!(rest(&mut recv).await, (b"tide".to_vec(), None));
    }

    #[tokio::test(start_paused = true)]
    async fn a_link_whose_other_end_fell_silent_ends() {
        let pair = TsnetPair::new().await;
        pair.silence();
        let both = async { tokio::join!(pair.device.closed(), pair.host.closed()) };
        tokio::time::timeout(Duration::from_secs(120), both).await.expect("nobody answers any more");
        assert!(pair.device.close_reason().is_some_and(|why| why.contains("silent")));
    }

    #[tokio::test(start_paused = true)]
    async fn an_idle_link_that_is_answered_stays() {
        let pair = TsnetPair::new().await;
        tokio::time::sleep(Duration::from_secs(3600)).await;
        assert_eq!((pair.device.close_reason(), pair.host.close_reason()), (None, None));
    }

    /// Yamux asks for no sign of life until ten seconds after the last, so until then none is missing.
    #[tokio::test(start_paused = true)]
    async fn a_link_is_not_silent_before_it_was_asked_for_a_sign_of_life() {
        let pair = TsnetPair::new().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let judges = pair.device.end_if_silent_since(pair.device.heard());
        let judged = tokio::time::timeout(Duration::from_secs(9), judges).await;
        assert_eq!(pair.device.close_reason(), None);
        assert!(judged.is_err(), "it cannot know yet");
    }

    #[tokio::test]
    #[ignore = "takes 14 seconds, as yamux goes by the real clock"]
    async fn a_link_that_gives_a_sign_of_life_when_asked_stays() {
        let pair = TsnetPair::new().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        pair.device.end_if_silent_since(pair.device.heard()).await;
        assert_eq!(pair.device.close_reason(), None);
    }

    /// All of a stream may come in one frame, which opens it and ends it.
    #[tokio::test]
    async fn a_stream_that_came_whole_in_one_frame_ends_well() {
        let (wire, mut far) = tokio::io::duplex(1024);
        let conn = TsnetConn::start(wire, yamux::Mode::Client, SecretKey::generate().public());
        far.write_all(b"\0\0\0\x05\0\0\0\x02\0\0\0\x04tide").await.unwrap();
        let (_send, mut recv) = conn.accept_bi().await.unwrap();
        assert_eq!(rest(&mut recv).await, (b"tide".to_vec(), None));
    }

    #[tokio::test]
    async fn mtls_rejects_wrong_host_identity_pin() {
        let real_host = SecretKey::generate();
        let wrong_host = SecretKey::generate();
        let device_key = SecretKey::generate();
        let (client_io, server_io) = tokio::io::duplex(64 * 1024);

        let server = tokio::spawn(async move { accept_mtls_yamux(server_io, &real_host).await });
        let client = connect_mtls_yamux(client_io, &device_key, wrong_host.public()).await;
        assert!(client.is_err(), "client must reject mismatched HostId certificate");
        let _ = server.await;
    }

    #[tokio::test]
    async fn yamux_inbound_burst_above_32_streams_never_drops_within_window() {
        let pair = TsnetPair::new().await;

        const BURST: usize = 80;
        let mut client_readers = Vec::with_capacity(BURST);
        for idx in 0..BURST {
            let (mut cs, cr) = pair.device.open_bi().await.unwrap();
            cs.write_all(&(idx as u32).to_be_bytes()).await.unwrap();
            cs.finish().await.unwrap();
            client_readers.push((idx as u32, cr));
        }

        // Let the yamux background driver enqueue all 80 inbound streams before server calls accept_bi().
        tokio::time::sleep(Duration::from_millis(30)).await;

        for _ in 0..BURST {
            let (mut ss, mut sr) = tokio::time::timeout(Duration::from_secs(2), pair.host.accept_bi())
                .await
                .expect("inbound stream must not be dropped")
                .unwrap();
            let mut tag = [0u8; 4];
            sr.read_exact(&mut tag).await.unwrap();
            ss.write_all(&tag).await.unwrap();
            ss.finish().await.unwrap();
        }

        for (expected, mut cr) in client_readers {
            let mut echoed = [0u8; 4];
            tokio::time::timeout(Duration::from_secs(2), cr.read_exact(&mut echoed)).await.unwrap().unwrap();
            assert_eq!(u32::from_be_bytes(echoed), expected);
        }

        pair.device.close(b"done");
    }

    #[tokio::test]
    async fn large_payload_above_two_megabytes_streams_cleanly_over_tsnet_yamux() {
        let pair = TsnetPair::new().await;

        let payload: Vec<u8> = (0..(2 * 1024 * 1024 + 4096)).map(|i| (i % 251) as u8).collect();
        let expected = payload.clone();

        let srv = pair.host.clone();
        let sender = tokio::spawn(async move {
            let (mut s, mut r) = srv.accept_bi().await.unwrap();
            let mut req = [0u8; 4];
            r.read_exact(&mut req).await.unwrap();
            assert_eq!(&req, b"snap");
            s.write_all(&payload).await.unwrap();
            s.finish().await.unwrap();
        });

        let (mut cs, mut cr) = pair.device.open_bi().await.unwrap();
        cs.write_all(b"snap").await.unwrap();
        cs.flush().await.unwrap();
        let mut got = Vec::with_capacity(expected.len());
        tokio::time::timeout(Duration::from_secs(5), cr.read_to_end(&mut got))
            .await
            .expect("2+ MiB snapshot transfer must not stall in yamux")
            .unwrap();
        sender.await.unwrap();
        assert_eq!(got.len(), expected.len());
        assert_eq!(got, expected);

        pair.device.close(b"done");
    }
}
