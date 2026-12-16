//! `rex.data.terminal.v1` binary data-channel client for live Rex terminal streaming.
//!
//! Protocol summary (from Rex server spec):
//! 1. Acquire a single-use 16-byte ticket (22 base64url chars, no padding) via `data.connect`
//!    on the control WebSocket after attaching to the session with `session.attach`.
//! 2. Open a WebSocket to `/api/data` negotiating subprotocol `rex.data.terminal.v1`.
//! 3. Send a 17-byte binary HELLO (`[0x01][16-byte ticket]`), or a 25-byte RESUME
//!    (`[0x02][16-byte reconnect_token][u64 LE bytes_received]`).
//! 4. Receive either a 32-byte WELCOME (`[0x81][16-byte token][3 zero bytes][u32 LE ttl_ms][u64 LE nonce]`)
//!    or a 2-byte REJECT (`[0x82][reason]`).
//! 5. Every subsequent binary message is raw stream bytes: first a Ghostty terminal snapshot
//!    (`GHOSTSNP...`), followed immediately by live PTY bytes interleaved with Rex APC sequences
//!    (`ESC _ rex1;<nonce>;<json> ESC \`).

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::header::{HeaderValue, SEC_WEBSOCKET_PROTOCOL},
        protocol::WebSocketConfig,
    },
};

use super::client::wrap_tls;

/// Trait object wrapper allowing `RexTerminalStream` to run over `tsnet`+TLS, direct TCP/TLS, or Unix sockets.
pub(crate) trait RexAsyncStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> RexAsyncStream for T {}
pub(crate) type BoxedRexStream = Box<dyn RexAsyncStream>;

pub(super) const REX_TERMINAL_SUBPROTOCOL: &str = "rex.data.terminal.v1";

const HANDSHAKE_HELLO: u8 = 0x01;
const HANDSHAKE_RESUME: u8 = 0x02;
const HANDSHAKE_WELCOME: u8 = 0x81;
const HANDSHAKE_REJECT: u8 = 0x82;
const WELCOME_LEN: usize = 32;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// Parsed 32-byte server `WELCOME` frame from `/api/data`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct DataWelcome {
    pub reconnect_token: [u8; 16],
    pub resume_ttl_ms: u32,
    pub channel_nonce: u64,
}

/// Decodes Rex's 22-character unpadded base64url ticket into its 16 raw bytes.
pub(super) fn decode_ticket(ticket: &str) -> Result<[u8; 16]> {
    let bytes = decode_base64url_nopad(ticket.trim())?;
    if bytes.len() != 16 {
        bail!("Rex data ticket decoded to {} bytes (expected 16)", bytes.len());
    }
    let mut out = [0u8; 16];
    out.copy_from_slice(&bytes);
    Ok(out)
}

fn decode_base64url_nopad(input: &str) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' | b'+' => 62,
            b'_' | b'/' => 63,
            _ => bail!("invalid base64url character 0x{b:02x} in Rex ticket"),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

pub(super) fn encode_hello(ticket: [u8; 16]) -> [u8; 17] {
    let mut frame = [0u8; 17];
    frame[0] = HANDSHAKE_HELLO;
    frame[1..17].copy_from_slice(&ticket);
    frame
}

pub(super) fn encode_resume(reconnect_token: [u8; 16], bytes_received: u64) -> [u8; 25] {
    let mut frame = [0u8; 25];
    frame[0] = HANDSHAKE_RESUME;
    frame[1..17].copy_from_slice(&reconnect_token);
    frame[17..25].copy_from_slice(&bytes_received.to_le_bytes());
    frame
}

pub(super) fn decode_server_handshake(frame: &[u8]) -> Result<DataWelcome> {
    match frame.first().copied() {
        Some(HANDSHAKE_WELCOME) => {
            if frame.len() != WELCOME_LEN {
                bail!("malformed Rex data WELCOME (len {})", frame.len());
            }
            let mut reconnect_token = [0u8; 16];
            reconnect_token.copy_from_slice(&frame[1..17]);
            let resume_ttl_ms = u32::from_le_bytes(frame[20..24].try_into().unwrap());
            let channel_nonce = u64::from_le_bytes(frame[24..32].try_into().unwrap());
            Ok(DataWelcome { reconnect_token, resume_ttl_ms, channel_nonce })
        }
        Some(HANDSHAKE_REJECT) => {
            let reason = frame.get(1).copied().unwrap_or(0);
            let desc = match reason {
                0x01 => "ticket or token invalid/expired",
                0x02 => "duplicate data connection for block",
                0x03 => "stream unavailable or block closed",
                0x04 => "server connection limit reached",
                0x05 => "malformed handshake or resume offset",
                0x06 => "server internal failure",
                0x07 => "subprotocol mismatch",
                _ => "unknown reject reason",
            };
            bail!("Rex data handshake rejected (0x{reason:02x}: {desc})")
        }
        other => bail!("unexpected Rex data handshake byte {other:?} (len {})", frame.len()),
    }
}

/// Active `rex.data.terminal.v1` WebSocket data stream.
pub(crate) struct RexTerminalStream<S> {
    ws: WebSocketStream<S>,
    welcome: DataWelcome,
    bytes_received: u64,
}

impl<S> RexTerminalStream<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    pub(super) async fn connect_stream(stream: S, uri: &str, handshake: Vec<u8>, initial_bytes: u64) -> Result<Self> {
        let mut req = uri.into_client_request().context("build Rex data WebSocket request")?;
        req.headers_mut().insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static(REX_TERMINAL_SUBPROTOCOL));

        let mut ws_cfg = WebSocketConfig::default();
        ws_cfg.max_message_size = Some(16 * 1024 * 1024);
        ws_cfg.max_frame_size = Some(4 * 1024 * 1024);

        let (mut ws, resp) = client_async_with_config(req, stream, Some(ws_cfg))
            .await
            .with_context(|| format!("Rex data WebSocket handshake to {uri} failed"))?;

        let negotiated = resp.headers().get(SEC_WEBSOCKET_PROTOCOL).and_then(|v| v.to_str().ok()).unwrap_or_default();
        if negotiated != REX_TERMINAL_SUBPROTOCOL {
            bail!("Rex server did not negotiate {REX_TERMINAL_SUBPROTOCOL} (got `{negotiated}`)");
        }

        ws.send(Message::Binary(handshake.into())).await.context("send Rex data handshake")?;

        let welcome = tokio::time::timeout(HANDSHAKE_TIMEOUT, async {
            while let Some(frame) = ws.next().await {
                match frame.context("read Rex data WELCOME")? {
                    Message::Binary(payload) => return decode_server_handshake(&payload),
                    Message::Ping(p) => {
                        let _ = ws.send(Message::Pong(p)).await;
                    }
                    Message::Close(f) => {
                        let reason = f.map(|c| format!("{} {}", c.code, c.reason)).unwrap_or_default();
                        bail!("Rex data stream closed during handshake ({reason})");
                    }
                    _ => {}
                }
            }
            bail!("Rex data stream closed before WELCOME")
        })
        .await
        .map_err(|_| anyhow!("timed out waiting for Rex data WELCOME"))??;

        Ok(Self { ws, welcome, bytes_received: initial_bytes })
    }

    pub(crate) fn channel_nonce(&self) -> u64 {
        self.welcome.channel_nonce
    }

    pub(crate) fn reconnect_token(&self) -> [u8; 16] {
        self.welcome.reconnect_token
    }

    pub(crate) fn bytes_received(&self) -> u64 {
        self.bytes_received
    }

    /// Reads the next binary data chunk from the terminal stream, answering WebSocket pings
    /// automatically. Returns `Ok(None)` when the server closes the stream cleanly.
    pub(crate) async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        while let Some(frame) = self.ws.next().await {
            match frame.context("read Rex terminal data frame")? {
                Message::Binary(bytes) => {
                    let vec = bytes.to_vec();
                    self.bytes_received = self.bytes_received.saturating_add(vec.len() as u64);
                    return Ok(Some(vec));
                }
                Message::Ping(payload) => {
                    let _ = self.ws.send(Message::Pong(payload)).await;
                }
                Message::Pong(_) => {}
                Message::Close(_) => return Ok(None),
                Message::Text(_) | Message::Frame(_) => {}
            }
        }
        Ok(None)
    }
}

pub(super) async fn connect_tls_boxed<S>(
    stream: S,
    host: &str,
    port: u16,
    ticket: [u8; 16],
) -> Result<RexTerminalStream<BoxedRexStream>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let tls_stream: BoxedRexStream = Box::new(wrap_tls(stream, host).await?);
    let uri = if port == 443 { format!("wss://{host}/api/data") } else { format!("wss://{host}:{port}/api/data") };
    RexTerminalStream::connect_stream(tls_stream, &uri, encode_hello(ticket).to_vec(), 0).await
}

pub(super) async fn resume_tls_boxed<S>(
    stream: S,
    host: &str,
    port: u16,
    reconnect_token: [u8; 16],
    bytes_received: u64,
) -> Result<RexTerminalStream<BoxedRexStream>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let tls_stream: BoxedRexStream = Box::new(wrap_tls(stream, host).await?);
    let uri = if port == 443 { format!("wss://{host}/api/data") } else { format!("wss://{host}:{port}/api/data") };
    RexTerminalStream::connect_stream(
        tls_stream,
        &uri,
        encode_resume(reconnect_token, bytes_received).to_vec(),
        bytes_received,
    )
    .await
}

pub(super) async fn connect_plain_boxed<S>(
    stream: S,
    host: &str,
    port: u16,
    ticket: [u8; 16],
) -> Result<RexTerminalStream<BoxedRexStream>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let boxed: BoxedRexStream = Box::new(stream);
    let uri = if port == 80 { format!("ws://{host}/api/data") } else { format!("ws://{host}:{port}/api/data") };
    RexTerminalStream::connect_stream(boxed, &uri, encode_hello(ticket).to_vec(), 0).await
}

pub(super) async fn resume_plain_boxed<S>(
    stream: S,
    host: &str,
    port: u16,
    reconnect_token: [u8; 16],
    bytes_received: u64,
) -> Result<RexTerminalStream<BoxedRexStream>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let boxed: BoxedRexStream = Box::new(stream);
    let uri = if port == 80 { format!("ws://{host}/api/data") } else { format!("ws://{host}:{port}/api/data") };
    RexTerminalStream::connect_stream(
        boxed,
        &uri,
        encode_resume(reconnect_token, bytes_received).to_vec(),
        bytes_received,
    )
    .await
}

#[cfg(test)]
pub(super) async fn connect_plain<S>(stream: S, host: &str, port: u16, ticket: [u8; 16]) -> Result<RexTerminalStream<S>>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let uri = format!("ws://{host}:{port}/api/data");
    RexTerminalStream::connect_stream(stream, &uri, encode_hello(ticket).to_vec(), 0).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_hello_resume_and_decodes_welcome_and_reject() {
        let ticket = [1u8; 16];
        let hello = encode_hello(ticket);
        assert_eq!(hello[0], 0x01);
        assert_eq!(&hello[1..17], &ticket);

        let token = [0xab; 16];
        let resume = encode_resume(token, 123_456);
        assert_eq!(resume[0], 0x02);
        assert_eq!(&resume[1..17], &token);
        assert_eq!(u64::from_le_bytes(resume[17..25].try_into().unwrap()), 123_456);

        let mut welcome_bytes = [0u8; 32];
        welcome_bytes[0] = 0x81;
        welcome_bytes[1..17].copy_from_slice(&token);
        welcome_bytes[20..24].copy_from_slice(&30_000u32.to_le_bytes());
        welcome_bytes[24..32].copy_from_slice(&987_654_321u64.to_le_bytes());
        let welcome = decode_server_handshake(&welcome_bytes).unwrap();
        assert_eq!(welcome.reconnect_token, token);
        assert_eq!(welcome.resume_ttl_ms, 30_000);
        assert_eq!(welcome.channel_nonce, 987_654_321);

        let err = decode_server_handshake(&[0x82, 0x07]).unwrap_err();
        assert!(err.to_string().contains("subprotocol mismatch"));
    }

    #[test]
    fn decodes_unpadded_base64url_16_byte_ticket() {
        // 16 bytes of 0x00..=0x0f in base64url without padding:
        let decoded = decode_ticket("AAECAwQFBgcICQoLDA0ODw").unwrap();
        assert_eq!(decoded, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
        assert!(decode_ticket("short").is_err());
    }
}
