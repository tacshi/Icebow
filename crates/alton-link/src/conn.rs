//! Unified connection and bidirectional stream types across `iroh` QUIC and `tsnet` mTLS+yamux.

use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};

use anyhow::Result;
use iroh::{EndpointId, TransportAddr};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::{
    carrier::{Transport, classify_connection, is_local_ip},
    tailscale::wire::{TsnetConn, TsnetRecv, TsnetSend},
};

/// Collision-free connection identifier across `iroh` QUIC and `tsnet` connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ConnId {
    Quic(usize),
    Tsnet(u64),
}

#[derive(Clone)]
pub(crate) enum LinkConn {
    Quic(iroh::endpoint::Connection),
    Tsnet(TsnetConn),
}

impl LinkConn {
    pub(crate) fn stable_id(&self) -> ConnId {
        match self {
            LinkConn::Quic(c) => ConnId::Quic(c.stable_id()),
            LinkConn::Tsnet(c) => ConnId::Tsnet(c.id()),
        }
    }

    pub(crate) fn remote_id(&self) -> EndpointId {
        match self {
            LinkConn::Quic(c) => c.remote_id(),
            LinkConn::Tsnet(c) => c.remote_id(),
        }
    }

    pub(crate) fn close(&self, code: u32, reason: &[u8]) {
        match self {
            LinkConn::Quic(c) => c.close(code.into(), reason),
            LinkConn::Tsnet(c) => c.close(reason),
        }
    }

    pub(crate) fn close_reason(&self) -> Option<String> {
        match self {
            LinkConn::Quic(c) => c.close_reason().map(|r| r.to_string()),
            LinkConn::Tsnet(c) => c.close_reason(),
        }
    }

    pub(crate) async fn closed(&self) {
        match self {
            LinkConn::Quic(c) => {
                let _ = c.closed().await;
            }
            LinkConn::Tsnet(c) => c.closed().await,
        }
    }

    pub(crate) async fn open_bi(&self) -> Result<(LinkSend, LinkRecv)> {
        match self {
            LinkConn::Quic(c) => {
                let (s, r) = c.open_bi().await?;
                Ok((LinkSend::Quic(s), LinkRecv::Quic(r)))
            }
            LinkConn::Tsnet(c) => {
                let (s, r) = c.open_bi().await?;
                Ok((LinkSend::Tsnet(s), LinkRecv::Tsnet(r)))
            }
        }
    }

    pub(crate) async fn accept_bi(&self) -> Result<(LinkSend, LinkRecv)> {
        match self {
            LinkConn::Quic(c) => {
                let (s, r) = c.accept_bi().await?;
                Ok((LinkSend::Quic(s), LinkRecv::Quic(r)))
            }
            LinkConn::Tsnet(c) => {
                let (s, r) = c.accept_bi().await?;
                Ok((LinkSend::Tsnet(s), LinkRecv::Tsnet(r)))
            }
        }
    }

    pub(crate) fn transport(&self) -> Option<Transport> {
        match self {
            LinkConn::Quic(c) => classify_connection(c),
            LinkConn::Tsnet(_) => Some(Transport::Tailscale),
        }
    }

    /// Whether this connection arrived over the local LAN (eligible for 8-digit near pairing codes).
    /// Always `false` for `tsnet` so remote tailnet peers cannot attempt 8-digit LAN pairing.
    pub(crate) fn is_near_lan(&self) -> bool {
        match self {
            LinkConn::Quic(c) => {
                let paths = c.paths();
                let path = paths.iter().find(|p| p.is_selected()).or_else(|| paths.iter().next());
                path.is_some_and(|p| {
                    matches!(p.remote_addr(), TransportAddr::Ip(at) if !crate::tailscale::on_tailnet(at.ip()) && is_local_ip(at.ip()))
                })
            }
            LinkConn::Tsnet(_) => false,
        }
    }
}

pub(crate) enum LinkSend {
    Quic(iroh::endpoint::SendStream),
    Tsnet(TsnetSend),
}

impl LinkSend {
    pub(crate) async fn finish(&mut self) -> Result<()> {
        match self {
            LinkSend::Quic(s) => {
                s.finish()?;
                Ok(())
            }
            LinkSend::Tsnet(s) => s.finish().await,
        }
    }
}

impl AsyncWrite for LinkSend {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        match &mut *self {
            LinkSend::Quic(s) => <iroh::endpoint::SendStream as AsyncWrite>::poll_write(Pin::new(s), cx, buf),
            LinkSend::Tsnet(s) => Pin::new(s).poll_write(cx, buf),
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            LinkSend::Quic(s) => <iroh::endpoint::SendStream as AsyncWrite>::poll_flush(Pin::new(s), cx),
            LinkSend::Tsnet(s) => Pin::new(s).poll_flush(cx),
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            LinkSend::Quic(s) => <iroh::endpoint::SendStream as AsyncWrite>::poll_shutdown(Pin::new(s), cx),
            LinkSend::Tsnet(s) => Pin::new(s).poll_shutdown(cx),
        }
    }
}

pub(crate) enum LinkRecv {
    Quic(iroh::endpoint::RecvStream),
    Tsnet(TsnetRecv),
}

impl LinkRecv {
    pub(crate) fn stop(&mut self) {
        match self {
            LinkRecv::Quic(r) => {
                let _ = r.stop(0u32.into());
            }
            LinkRecv::Tsnet(r) => r.stop(),
        }
    }
}

impl AsyncRead for LinkRecv {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        match &mut *self {
            LinkRecv::Quic(r) => Pin::new(r).poll_read(cx, buf),
            LinkRecv::Tsnet(r) => Pin::new(r).poll_read(cx, buf),
        }
    }
}
