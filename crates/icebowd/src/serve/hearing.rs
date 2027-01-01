//! What a client sends, which is read also while something is written to it. One that writes all of a
//! request before it reads on would otherwise wait for this host as this host waits for it.

use anyhow::Result;
use icebow_link::Hears;
use icebow_proto::{Call, Frame, Hello, Reader};
use serde_json::Value;
use tokio::{io::AsyncReadExt, sync::mpsc, task::JoinSet};

/// How much is read at once of what a client sends.
const READ_AT_ONCE: usize = 64 * 1024;
/// How many frames are kept until they are taken. Then no more is read, so that a client that asks
/// faster than it is answered has to wait.
const KEPT: usize = 1;

pub(super) enum Incoming {
    Hello(Hello),
    Asked {
        id: u64,
        call: Box<Call>,
    },
    Other,
    /// A request that this host does not know.
    Unknown {
        id: u64,
    },
    Closed,
}

impl Incoming {
    fn of(frame: &[u8]) -> Result<Self> {
        Ok(match serde_json::from_slice(frame) {
            Ok(Frame::Hello(hello)) => Self::Hello(hello),
            Ok(Frame::Req { id, call }) => Self::Asked { id, call: Box::new(call) },
            Ok(_) => Self::Other,
            Err(_) => {
                let frame: Value = serde_json::from_slice(frame)?;
                match (frame["frame"].as_str(), frame["id"].as_u64()) {
                    (Some("req"), Some(id)) => Self::Unknown { id },
                    _ => Self::Other,
                }
            }
        })
    }
}

pub(super) struct Hearing {
    heard: mpsc::Receiver<Result<Incoming>>,
    /// The task that reads, which ends with this.
    _reads: JoinSet<()>,
}

impl Hearing {
    pub(super) fn of(mut read: Hears) -> Self {
        let (hears, heard) = mpsc::channel(KEPT);
        let mut reads = JoinSet::new();
        reads.spawn(async move {
            let (mut reader, mut chunk) = (Reader::default(), vec![0; READ_AT_ONCE]);
            loop {
                let next = next(&mut read, &mut chunk, &mut reader).await;
                let is_last = matches!(next, Ok(Incoming::Closed) | Err(_));
                if hears.send(next).await.is_err() || is_last {
                    return;
                }
            }
        });
        Self { heard, _reads: reads }
    }

    pub(super) async fn next(&mut self) -> Result<Incoming> {
        self.heard.recv().await.unwrap_or(Ok(Incoming::Closed))
    }
}

async fn next(read: &mut Hears, chunk: &mut [u8], reader: &mut Reader) -> Result<Incoming> {
    loop {
        if let Some(frame) = reader.next_raw_frame()? {
            return Incoming::of(&frame);
        }
        let n = read.read(chunk).await?;
        if n == 0 {
            return Ok(Incoming::Closed);
        }
        reader.feed(&chunk[..n]);
    }
}
