//! Unified connection and bidirectional stream types across `iroh` QUIC and `tsnet` mTLS+yamux.

use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};

use anyhow::Result;
use icebow_proto::HostId;
use iroh::{Endpoint, EndpointId, TransportAddr};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::{
    Transport,
    carrier::{self, is_local_ip},
    nearby::lan::Beside,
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
    Tsnet(TsnetConn, Beside),
}

impl From<TsnetConn> for LinkConn {
    fn from(conn: TsnetConn) -> Self {
        LinkConn::Tsnet(conn, Beside::default())
    }
}

impl LinkConn {
    pub(crate) fn stable_id(&self) -> ConnId {
        match self {
            LinkConn::Quic(c) => ConnId::Quic(c.stable_id()),
            LinkConn::Tsnet(c, _) => ConnId::Tsnet(c.id()),
        }
    }

    pub(crate) fn remote_id(&self) -> EndpointId {
        match self {
            LinkConn::Quic(c) => c.remote_id(),
            LinkConn::Tsnet(c, _) => c.remote_id(),
        }
    }

    pub(crate) fn close(&self, code: u32, reason: &[u8]) {
        match self {
            LinkConn::Quic(c) => c.close(code.into(), reason),
            LinkConn::Tsnet(c, _) => c.close(reason),
        }
    }

    pub(crate) fn close_reason(&self) -> Option<String> {
        match self {
            LinkConn::Quic(c) => c.close_reason().map(|r| r.to_string()),
            LinkConn::Tsnet(c, _) => c.close_reason(),
        }
    }

    pub(crate) async fn closed(&self) {
        match self {
            LinkConn::Quic(c) => {
                let _ = c.closed().await;
            }
            LinkConn::Tsnet(c, _) => c.closed().await,
        }
    }

    /// Runs `asks`, which has this connection's other end answer within `patience`. When it does not,
    /// and says nothing else either, a connection through Tailscale is ended unless it still gives a
    /// sign of life: TCP alone may take minutes to tell that it leads nowhere. QUIC tells by itself.
    pub(crate) async fn ask<T>(&self, patience: Duration, asks: impl Future<Output = Option<T>>) -> Option<T> {
        let LinkConn::Tsnet(c, _) = self else { return tokio::time::timeout(patience, asks).await.ok()? };
        let heard = c.heard();
        match tokio::time::timeout(patience, asks).await {
            Ok(answer) => answer,
            Err(_) => {
                let c = c.clone();
                tokio::spawn(async move { c.end_if_silent_since(heard).await });
                None
            }
        }
    }

    pub(crate) async fn open_bi(&self) -> Result<(LinkSend, LinkRecv)> {
        match self {
            LinkConn::Quic(c) => {
                let (s, r) = c.open_bi().await?;
                Ok((LinkSend::Quic(s), LinkRecv::Quic(r)))
            }
            LinkConn::Tsnet(c, beside) => {
                if let Some(lan) = beside.lan()
                    && let Ok((s, r)) = lan.open_bi().await
                {
                    return Ok((LinkSend::Quic(s), LinkRecv::Quic(r)));
                }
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
            LinkConn::Tsnet(c, _) => {
                let (s, r) = c.accept_bi().await?;
                Ok((LinkSend::Tsnet(s), LinkRecv::Tsnet(r)))
            }
        }
    }

    /// Tells how what is opened here goes, now and each time that changes, until this connection ends.
    pub(crate) async fn watch_transport(self, tell: impl FnMut(Transport)) {
        match self {
            LinkConn::Quic(c) => carrier::follow(&c, tell).await,
            LinkConn::Tsnet(c, beside) => {
                let ends = c.ends();
                // To hold on to it would keep it from ending once nothing else uses it.
                drop(c);
                beside.watch(ends, tell).await;
            }
        }
    }

    /// Has one to `host` that came through Tailscale go over the local network from when there is a way.
    /// `place` gives what to dial the host from, and its reach.
    pub(crate) fn seek_lan<F, Finding>(&self, host: HostId, place: F)
    where
        F: FnMut() -> Finding + Send + 'static,
        Finding: Future<Output = Option<(Endpoint, Vec<String>)>> + Send,
    {
        if let LinkConn::Tsnet(c, beside) = self {
            beside.seek(c.ends(), host, place);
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
            LinkConn::Tsnet(..) => false,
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
            LinkRecv::Tsnet(_) => {}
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
