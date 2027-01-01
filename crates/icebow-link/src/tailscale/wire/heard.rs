//! What comes from the other end, read off the yamux frames on their way in. Yamux itself tells
//! neither that the other end fell silent, nor, once a connection is over, whether a stream had been
//! finished before or was cut off.

use std::{
    collections::HashMap,
    io,
    pin::Pin,
    sync::{Arc, Mutex, MutexGuard},
    task::{Context, Poll, ready},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    time::Instant,
};

/// What one connection has heard.
#[derive(Default)]
pub(super) struct Heard(Mutex<Said>);

#[derive(Default)]
struct Said {
    times: u64,
    last: Option<Instant>,
    /// When the first of what was sent since it last said something went out.
    asked: Option<Instant>,
    /// The streams in use, and whether the other end is done with each.
    streams: HashMap<u32, bool>,
}

impl Heard {
    fn said(&self) -> MutexGuard<'_, Said> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// How many times it said something. That this grew is a sign of life.
    pub(super) fn times(&self) -> u64 {
        self.said().times
    }

    /// When it last said something, if it has.
    pub(super) fn last(&self) -> Option<Instant> {
        self.said().last
    }

    /// Whether something that was sent `limit` ago has had no answer, nor anything sent since.
    pub(super) fn silent_for(&self, limit: Duration) -> bool {
        self.said().asked.is_some_and(|at| at.elapsed() >= limit)
    }

    /// Keeps whether the other end is done with the stream `id`, a new one, for as long as what this
    /// gives is held.
    pub(super) fn follow(self: &Arc<Self>, id: yamux::StreamId) -> Following {
        // Of one that the other end opened, it is known since that came in.
        self.said().streams.entry(id.val()).or_default();
        Following { heard: self.clone(), id: id.val() }
    }
}

pub(super) struct Following {
    heard: Arc<Heard>,
    id: u32,
}

impl Following {
    /// Whether the other end has said all it will on this stream.
    pub(super) fn is_done(&self) -> bool {
        self.heard.said().streams.get(&self.id).copied().unwrap_or_default()
    }
}

impl Drop for Following {
    fn drop(&mut self) {
        self.heard.said().streams.remove(&self.id);
    }
}

/// The wire below yamux, which notes in [`Heard`] what goes by.
pub(super) struct Listened<S> {
    wire: S,
    heard: Arc<Heard>,
    frames: Frames,
}

impl<S> Listened<S> {
    pub(super) fn new(wire: S, heard: Arc<Heard>) -> Self {
        Self { wire, heard, frames: Frames::default() }
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for Listened<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        ready!(Pin::new(&mut self.wire).poll_read(cx, buf))?;
        let came = &buf.filled()[before..];
        if !came.is_empty() {
            let Self { heard, frames, .. } = &mut *self;
            let mut said = heard.said();
            said.times += 1;
            said.last = Some(Instant::now());
            said.asked = None;
            frames.take(came, |id, flags| {
                // Yamux makes no stream of one that is let go of as it opens.
                if flags & SYN != 0 && flags & RST == 0 {
                    said.streams.insert(id, false);
                }
                if flags & (FIN | RST) != 0
                    && let Some(done) = said.streams.get_mut(&id)
                {
                    *done = true;
                }
            });
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Listened<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let sent = ready!(Pin::new(&mut self.wire).poll_write(cx, buf))?;
        if sent > 0 {
            self.heard.said().asked.get_or_insert_with(Instant::now);
        }
        Poll::Ready(Ok(sent))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.wire).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.wire).poll_shutdown(cx)
    }
}

const HEADER: usize = 12;
/// The kind of frame that a body of the length in its header follows.
const DATA: u8 = 0;
/// The other kind that is about a stream, and not about the connection.
const WINDOW: u8 = 1;
/// The flag of the first frame of a stream.
const SYN: u16 = 1;
/// Flags of a frame with which its sender is done with the stream: all said (FIN), or let go of (RST).
const FIN: u16 = 4;
const RST: u16 = 8;

/// Where in the yamux frames the bytes so far have come.
#[derive(Default)]
struct Frames {
    header: [u8; HEADER],
    got: usize,
    body: usize,
}

impl Frames {
    /// Takes the next bytes, and tells `about` the stream and the flags of each frame that is about one.
    fn take(&mut self, mut bytes: &[u8], mut about: impl FnMut(u32, u16)) {
        while !bytes.is_empty() {
            let skip = self.body.min(bytes.len());
            self.body -= skip;
            bytes = &bytes[skip..];
            let of_header = (HEADER - self.got).min(bytes.len());
            self.header[self.got..][..of_header].copy_from_slice(&bytes[..of_header]);
            self.got += of_header;
            bytes = &bytes[of_header..];
            if self.got == HEADER {
                self.got = 0;
                let [_version, kind, f0, f1, s0, s1, s2, s3, length @ ..] = self.header;
                if kind == DATA {
                    self.body = u32::from_be_bytes(length) as usize;
                }
                if matches!(kind, DATA | WINDOW) {
                    about(u32::from_be_bytes([s0, s1, s2, s3]), u16::from_be_bytes([f0, f1]));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(kind: u8, flags: u16, stream: u32, length: u32) -> Vec<u8> {
        let mut frame = vec![0, kind];
        frame.extend(flags.to_be_bytes());
        frame.extend(stream.to_be_bytes());
        frame.extend(length.to_be_bytes());
        frame
    }

    #[test]
    fn what_frames_say_of_streams_is_found_however_the_bytes_are_cut_up() {
        let mut bytes = frame(DATA, SYN, 1, 30);
        bytes.extend([0xff; 30]);
        bytes.extend(frame(WINDOW, SYN, 3, 4096)); // A window of 4096, and no body.
        bytes.extend(frame(DATA, FIN, 3, 0));
        bytes.extend(frame(2, SYN, 0, 77)); // A ping, with its number where a length goes.
        bytes.extend(frame(DATA, FIN, 1, 2));
        bytes.extend([0xff; 2]);
        bytes.extend(frame(DATA, RST, 5, 0));
        for size in [1, 5, 12, 13, bytes.len()] {
            let (mut frames, mut said) = (Frames::default(), Vec::new());
            for some in bytes.chunks(size) {
                frames.take(some, |id, flags| said.push((id, flags)));
            }
            assert_eq!(said, [(1, SYN), (3, SYN), (3, FIN), (1, FIN), (5, RST)], "in pieces of {size}");
        }
    }

    /// The streams that are kept of once `bytes` came in, and whether the other end is done with each.
    async fn after(bytes: Vec<u8>) -> Vec<(u32, bool)> {
        let heard = Arc::<Heard>::default();
        let mut wire = Listened::new(bytes.as_slice(), heard.clone());
        tokio::io::copy(&mut wire, &mut tokio::io::sink()).await.unwrap();
        let mut streams: Vec<_> = heard.said().streams.iter().map(|(id, done)| (*id, *done)).collect();
        streams.sort_unstable();
        streams
    }

    #[tokio::test]
    async fn a_stream_is_kept_of_from_its_first_frame_and_one_that_never_was_is_not() {
        assert_eq!(after(frame(DATA, SYN, 2, 0)).await, [(2, false)]);
        assert_eq!(after([frame(WINDOW, SYN, 2, 0), frame(DATA, FIN, 2, 0)].concat()).await, [(2, true)]);
        assert_eq!(after(frame(DATA, SYN | FIN, 2, 0)).await, [(2, true)]);
        assert_eq!(after(frame(DATA, SYN | RST, 2, 0)).await, []);
        assert_eq!(after(frame(DATA, FIN, 2, 0)).await, []);
        assert_eq!(after(frame(2, SYN | FIN, 0, 77)).await, [], "a ping is about no stream");
    }
}
