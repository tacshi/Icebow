//! The connections that come in from the tailnet, as `icebow-tsnet` brings them: each over a connection to
//! a port on loopback, which first says the token that it was given.

use std::{
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Result;
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    time::timeout,
};

use super::{
    control::Ask,
    random_hex_32,
    stream::{BoxStream, InboundHandler},
};

const SAYS_TOKEN: Duration = Duration::from_secs(5);
const LONGEST_HEADER: u64 = 4096;
/// How many may be saying the token at the same time.
const ASKING: usize = 64;

/// Who takes what comes in, if anyone does now.
pub(super) type Taker = Arc<Mutex<Option<InboundHandler>>>;

#[derive(Deserialize)]
struct Header {
    token: String,
}

pub(super) struct Inbound {
    addr: String,
    token: Arc<str>,
}

impl Inbound {
    /// Opens the port, and gives what there is to run for it. It is to be called within a runtime.
    pub(super) fn open(taker: Taker) -> Result<(Self, impl Future<Output = ()> + Send + 'static)> {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let addr = format!("tcp:{}", listener.local_addr()?);
        let listener = TcpListener::from_std(listener)?;
        let token: Arc<str> = random_hex_32()?.into();
        Ok((Self { addr, token: Arc::clone(&token) }, take_all(listener, token, taker)))
    }

    /// Asks for what comes to `port` of the node.
    pub(super) fn listen(&self, port: u16) -> Ask {
        Ask::Listen { port, forward_addr: self.addr.clone(), forward_token: self.token.to_string() }
    }
}

async fn take_all(listener: TcpListener, token: Arc<str>, taker: Taker) {
    let asking = Arc::new(Semaphore::new(ASKING));
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        let Ok(asks) = Arc::clone(&asking).try_acquire_owned() else { continue };
        let (token, taker) = (Arc::clone(&token), Arc::clone(&taker));
        tokio::spawn(async move {
            let brought = brought(stream, &token).await;
            drop(asks);
            let takes = taker.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let (Some(stream), Some(takes)) = (brought, takes) {
                takes(stream);
            }
        });
    }
}

/// What `stream` carries, once it has said `token`.
async fn brought(stream: TcpStream, token: &str) -> Option<BoxStream> {
    let _ = stream.set_nodelay(true);
    // What is read ahead of the header's end stays in the reader, which is why that is what is handed on.
    // It is small, so that what comes later goes past it.
    let mut reader = BufReader::with_capacity(512, stream);
    let mut line = String::new();
    timeout(SAYS_TOKEN, (&mut reader).take(LONGEST_HEADER).read_line(&mut line)).await.ok()?.ok()?;
    let said: Header = serde_json::from_str(line.strip_suffix('\n')?).ok()?;
    crate::constant_time_eq(said.token.as_bytes(), token.as_bytes()).then(|| Box::new(reader) as BoxStream)
}

#[cfg(test)]
mod tests {
    use tokio::{io::AsyncWriteExt, sync::mpsc};

    use super::*;

    #[tokio::test]
    async fn what_comes_right_behind_the_token_is_kept_and_a_stranger_is_not_taken() {
        let (take, mut taken) = mpsc::unbounded_channel();
        let taker: Taker = Arc::new(Mutex::new(Some(Arc::new(move |stream| drop(take.send(stream))))));
        let (inbound, runs) = Inbound::open(taker).unwrap();
        tokio::spawn(runs);
        let at = inbound.addr.strip_prefix("tcp:").unwrap();

        let mut stranger = TcpStream::connect(at).await.unwrap();
        stranger.write_all(b"{\"token\":\"0\"}\ntide").await.unwrap();
        assert_eq!(stranger.read(&mut [0]).await.unwrap_or(0), 0);

        let mut brings = TcpStream::connect(at).await.unwrap();
        let said = format!("{{\"token\":\"{}\",\"remote\":\"100.99.42.90:1\"}}\ntide", inbound.token);
        brings.write_all(said.as_bytes()).await.unwrap();
        let mut stream = taken.recv().await.unwrap();
        let mut heard = [0; 4];
        stream.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"tide");
        stream.write_all(b"back").await.unwrap();
        brings.read_exact(&mut heard).await.unwrap();
        assert_eq!(&heard, b"back");
        assert!(taken.try_recv().is_err());
    }
}
