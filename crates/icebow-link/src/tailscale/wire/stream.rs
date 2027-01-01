//! The two halves of one stream, and how they end with the connection.

use std::{
    io,
    pin::Pin,
    sync::{Arc, OnceLock},
    task::{Context, Poll},
};

use anyhow::Result;
use tokio::{
    io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf, ReadHalf, WriteHalf},
    sync::{OwnedSemaphorePermit, watch},
};
use tokio_util::{
    compat::{Compat, FuturesAsyncReadCompatExt},
    sync::{CancellationToken, WaitForCancellationFutureOwned},
};

use super::heard::Following;

/// How a connection ended, once it has.
pub(super) struct End {
    why: watch::Sender<Option<String>>,
    here: OnceLock<bool>,
    over: CancellationToken,
}

impl Default for End {
    fn default() -> Self {
        Self { why: watch::Sender::new(None), here: OnceLock::new(), over: CancellationToken::new() }
    }
}

impl End {
    /// Ends it, unless it already ended: `here` is whether this end had it do so.
    pub(super) fn comes(&self, here: bool, why: impl Into<String>) {
        if self.here.set(here).is_ok() {
            self.why.send_replace(Some(why.into()));
            self.over.cancel();
        }
    }

    pub(super) fn why(&self) -> watch::Receiver<Option<String>> {
        self.why.subscribe()
    }

    /// Becomes ready as the connection ends.
    pub(super) fn over(&self) -> WaitForCancellationFutureOwned {
        self.over.clone().cancelled_owned()
    }

    pub(super) fn is_from_here(&self) -> bool {
        self.here.get() == Some(&true)
    }
}

/// A stream just opened, from either end.
pub(super) struct Opened {
    pub(super) stream: yamux::Stream,
    pub(super) following: Following,
}

impl Opened {
    /// `place` is what it holds among the streams opened from here.
    pub(super) fn split(self, end: &Arc<End>, place: Option<OwnedSemaphorePermit>) -> (TsnetSend, TsnetRecv) {
        let place = place.map(Arc::new);
        let (read, write) = tokio::io::split(self.stream.compat());
        let recv = TsnetRecv {
            inner: read,
            following: self.following,
            over: Box::pin(end.over()),
            end: end.clone(),
            _place: place.clone(),
        };
        (TsnetSend { inner: write, _place: place }, recv)
    }
}

pub(crate) struct TsnetSend {
    inner: WriteHalf<Compat<yamux::Stream>>,
    _place: Option<Arc<OwnedSemaphorePermit>>,
}

impl TsnetSend {
    pub(crate) async fn finish(&mut self) -> Result<()> {
        self.inner.shutdown().await?;
        Ok(())
    }
}

impl AsyncWrite for TsnetSend {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// Reads all that arrived, and then ends: well where the other end had finished, and with
/// [`io::ErrorKind::ConnectionReset`] where the connection broke before. Where this end closed the
/// connection it ends well too, soon after that, whether or not all was read.
pub(crate) struct TsnetRecv {
    inner: ReadHalf<Compat<yamux::Stream>>,
    following: Following,
    over: Pin<Box<WaitForCancellationFutureOwned>>,
    end: Arc<End>,
    _place: Option<Arc<OwnedSemaphorePermit>>,
}

impl AsyncRead for TsnetRecv {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let mut read = Pin::new(&mut self.inner).poll_read(cx, buf);
        if read.is_pending() {
            std::task::ready!(self.over.as_mut().poll(cx));
            // More may have come in before it was over. Yamux wakes whoever waits once it lets go of the
            // stream, after the last of it.
            if !self.end.is_from_here() {
                read = Pin::new(&mut self.inner).poll_read(cx, buf);
            }
        }
        match read {
            Poll::Ready(Ok(())) if buf.filled().len() == before && buf.remaining() > 0 => {}
            // Yamux has each read fail from when this end closes the connection, and leaves those that wait
            // waiting until the other end heard.
            Poll::Ready(Err(_)) | Poll::Pending if self.end.is_from_here() => {}
            read => return read,
        }
        if self.following.is_done() || self.end.is_from_here() {
            Poll::Ready(Ok(()))
        } else {
            Poll::Ready(Err(io::Error::new(io::ErrorKind::ConnectionReset, "the connection broke")))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::poll_fn;

    use futures_util::FutureExt;
    use tokio::io::{AsyncReadExt, DuplexStream};
    use tokio_util::compat::TokioAsyncReadCompatExt;

    use super::{super::heard::Heard, *};

    /// Yamux over one end of a wire in memory, which goes on only when a test has it do so.
    struct ByHand(yamux::Connection<Compat<DuplexStream>>);

    impl ByHand {
        fn pair() -> [Self; 2] {
            let (near, far) = tokio::io::duplex(64 * 1024);
            [(near, yamux::Mode::Client), (far, yamux::Mode::Server)]
                .map(|(wire, mode)| Self(yamux::Connection::new(wire.compat(), yamux::Config::default(), mode)))
        }

        /// Sends and takes in all that it can for now, and gives the stream that came with it, if one did.
        fn goes_on(&mut self) -> Option<yamux::Stream> {
            poll_fn(|cx| self.0.poll_next_inbound(cx)).now_or_never().map(|came| came.unwrap().unwrap())
        }
    }

    /// The connection is over from the moment that somebody says so, while yamux still hands out what it
    /// took in until then.
    #[tokio::test]
    async fn a_reader_hears_what_comes_in_just_as_the_connection_ends() {
        let [mut here, mut there] = ByHand::pair();
        let mut says = poll_fn(|cx| there.0.poll_new_outbound(cx)).await.unwrap().compat();
        says.write_all(b"?").await.unwrap();
        there.goes_on();
        let stream = here.goes_on().expect("a stream comes with the first that is said on it");
        let (end, heard) = (Arc::<End>::default(), Arc::<Heard>::default());
        let (_send, mut recv) = Opened { following: heard.follow(stream.id()), stream }.split(&end, None);
        recv.read_exact(&mut [0]).await.unwrap();

        let mut said = [0; 4];
        assert!(recv.read(&mut said).now_or_never().is_none(), "nothing more was said yet");
        end.comes(false, "it broke");
        let early = recv.read(&mut said).now_or_never();
        assert!(early.is_none(), "what is on its way may still come in, and it ended with {early:?}");

        says.write_all(b"tide").await.unwrap();
        there.goes_on();
        here.goes_on();
        recv.read_exact(&mut said).await.unwrap();
        assert_eq!(&said, b"tide");

        let ends = tokio::spawn(async move { recv.read(&mut [0]).await });
        tokio::task::yield_now().await;
        drop(here);
        let ends = tokio::time::timeout(std::time::Duration::from_secs(2), ends).await.expect("it is woken").unwrap();
        assert_eq!(ends.unwrap_err().kind(), io::ErrorKind::ConnectionReset);
    }
}
