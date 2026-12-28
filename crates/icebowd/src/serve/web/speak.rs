//! A browser's side of a connection: it is let in with its first message, and from then on each
//! message is one frame of the protocol, as the host reads and writes them on any other link.

use std::{sync::Arc, time::Duration};

use futures_util::{SinkExt, StreamExt};
use icebow_proto::{COMPRESSED_FLAG, DeviceId, Event, MAX_FRAME};
use serde::Deserialize;
use serde_json::json;
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore, broadcast::error::RecvError, mpsc},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        protocol::{Role, WebSocketConfig},
    },
};

use crate::{
    host::{Change, Host, LetIn},
    machine::terminals::Terminals,
};

/// How long a browser has to say who it is, and to take the answer.
const WHO: Duration = Duration::from_secs(10);
/// How often it is asked whether it is still there, which keeps proxies from ending it as well.
const THERE: Duration = Duration::from_secs(30);
/// How long nothing may come from it, or a message may wait to go, until it counts as gone.
const GONE: Duration = Duration::from_secs(95);
const HELD: usize = 256 * 1024;

/// How a browser asks to be let in: with the key of an address, with the digits of an invitation, or
/// as one that was before.
#[derive(Deserialize)]
#[serde(untagged)]
enum Who {
    New {
        key: String,
        #[serde(default)]
        name: String,
    },
    Coded {
        code: String,
        #[serde(default)]
        name: String,
    },
    Known {
        secret: String,
    },
}

/// A browser that was let in, and its place among them.
pub(super) struct Browser {
    socket: WebSocketStream<TcpStream>,
    device: DeviceId,
    _place: OwnedSemaphorePermit,
}

impl Browser {
    /// Lets the browser at `stream` in, once it says who it is and while there is a place `inside`.
    pub(super) async fn let_in(stream: TcpStream, host: &Host, inside: &Arc<Semaphore>) -> Option<Self> {
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_FRAME))
            .max_frame_size(Some(MAX_FRAME))
            .write_buffer_size(0);
        let mut socket = WebSocketStream::from_raw_socket(stream, Role::Server, Some(config)).await;
        let who = async {
            loop {
                if let Message::Text(who) = socket.next().await?.ok()? {
                    return Some(who);
                }
            }
        };
        let who = tokio::time::timeout(WHO, who).await.ok()??;
        // Before its key is spent, so that it can try again with it.
        let place = inside.clone().try_acquire_owned().ok()?;
        let let_in = match serde_json::from_str(&who) {
            Ok(Who::New { key, name }) => host.browsers().admit(&key, &name).map_err(|_| None),
            Ok(Who::Coded { code, name }) => host.browsers().admit_by_code(&code, &name).map_err(Some),
            Ok(Who::Known { secret }) => host.browsers().known(&secret).ok_or(None),
            Err(_) => Err(None),
        };
        let answer = match &let_in {
            Ok(LetIn { device, secret }) => json!({
                "in": true,
                "secret": secret,
                "device": device,
                "host": icebow_link::own_host(host.home()),
                "pass": host.browsers().pass(device).ok(),
            }),
            Err(left) => json!({ "in": false, "left": left }),
        };
        let told = tokio::time::timeout(WHO, socket.send(Message::text(answer.to_string()))).await;
        let Ok(LetIn { device, .. }) = let_in else {
            let _ = tokio::time::timeout(WHO, socket.close(None)).await;
            return None;
        };
        told.ok()?.ok()?;
        Some(Self { socket, device, _place: place })
    }

    /// Passes on what it and the host say to each other, until one of them ends it.
    pub(super) async fn speak(self, host: Arc<Host>, terminals: Arc<Terminals>) {
        let Self { socket, device, _place } = self;
        let (ours, theirs) = tokio::io::duplex(HELD);
        let (reads, writes) = tokio::io::split(theirs);
        let (from_host, mut to_host) = tokio::io::split(ours);
        let (mut says, mut hears) = socket.split();
        let (frames, mut waiting) = mpsc::channel(8);
        let up = async {
            while let Ok(Some(Ok(message))) = tokio::time::timeout(GONE, hears.next()).await {
                let Message::Text(text) = message else { continue };
                let length = (text.len() as u32).to_be_bytes();
                if to_host.write_all(&length).await.is_err() || to_host.write_all(text.as_bytes()).await.is_err() {
                    return;
                }
            }
        };
        let down = async {
            let mut asks = tokio::time::interval(THERE);
            loop {
                let message = tokio::select! {
                    frame = waiting.recv() => match frame {
                        Some(text) => Message::text(text),
                        None => return,
                    },
                    _ = asks.tick() => Message::Ping(Default::default()),
                };
                if !matches!(tokio::time::timeout(GONE, says.send(message)).await, Ok(Ok(()))) {
                    return;
                }
            }
        };
        tokio::select! {
            _ = super::super::serve(host.clone(), terminals, Box::new(reads), Box::new(writes), device.clone()) => {}
            () = unframe(from_host, frames) => {}
            () = up => {}
            () = down => {}
            () = removed(&host, &device) => {}
        }
    }
}

/// Takes the frames the host writes apart, and passes each on.
async fn unframe(mut from: impl AsyncRead + Unpin, to: mpsc::Sender<String>) {
    loop {
        let Ok(length) = from.read_u32().await else { return };
        // A browser is not one of those that said it reads compressed frames.
        if length & COMPRESSED_FLAG != 0 || length as usize > MAX_FRAME {
            return;
        }
        let mut frame = vec![0; length as usize];
        if from.read_exact(&mut frame).await.is_err() {
            return;
        }
        let Ok(frame) = String::from_utf8(frame) else { return };
        if to.send(frame).await.is_err() {
            return;
        }
    }
}

/// Ends once the person removes `device`.
async fn removed(host: &Host, device: &DeviceId) {
    let mut changes = host.listen();
    // It may have been removed since it was let in.
    if !host.trusts(device) {
        return;
    }
    loop {
        match changes.recv().await {
            Ok(Change::Shell(Event::Devices { .. })) | Err(RecvError::Lagged(_)) if !host.trusts(device) => return,
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => return,
        }
    }
}
