//! Byte streams that come through Tailscale, whichever way that is.

use std::sync::Arc;

use tokio::io::{AsyncRead, AsyncWrite};

/// Trait-object async byte stream returned by sidecar or test dialers.
pub trait AsyncByteStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> AsyncByteStream for T {}
pub type BoxStream = Box<dyn AsyncByteStream>;

/// Callback invoked whenever an authenticated inbound tailnet TCP connection arrives on the
/// embedded `tsnet` listener.
pub(crate) type InboundHandler = Arc<dyn Fn(BoxStream) + Send + Sync>;
