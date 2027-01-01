//! Unified connection and bidirectional stream types across `iroh` QUIC and `tsnet` mTLS+yamux.

use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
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

/// Resolves the owning PID of the local client connected to `stream` via `GetExtendedTcpTable`.
/// Called while the client is still awaiting the 1-byte handshake acknowledgement so its TCP row
/// is guaranteed to remain `ESTABLISHED` in the kernel table.
#[cfg(windows)]
pub(crate) fn loopback_peer_pid(stream: &tokio::net::TcpStream) -> Option<u32> {
    use std::net::SocketAddr;

    use windows_sys::Win32::{
        Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_CONNECTIONS,
        },
        Networking::WinSock::AF_INET,
    };

    let (SocketAddr::V4(server), SocketAddr::V4(client)) = (stream.local_addr().ok()?, stream.peer_addr().ok()?) else {
        return None;
    };
    let client_ip = u32::from_ne_bytes(client.ip().octets());
    let server_ip = u32::from_ne_bytes(server.ip().octets());
    let client_port_be = u32::from(client.port().to_be());
    let server_port_be = u32::from(server.port().to_be());

    let mut byte_len: u32 = 0;
    let first_rc = unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut byte_len,
            0,
            u32::from(AF_INET),
            TCP_TABLE_OWNER_PID_CONNECTIONS,
            0,
        )
    };
    if first_rc != ERROR_INSUFFICIENT_BUFFER || byte_len == 0 {
        return None;
    }

    let mut buf: Vec<u32> = Vec::new();
    let mut loaded = false;
    for _ in 0..3 {
        let alloc_bytes = (byte_len as usize).saturating_add(4096);
        let words = alloc_bytes.div_ceil(std::mem::size_of::<u32>());
        buf.resize(words, 0);
        byte_len = (words * std::mem::size_of::<u32>()) as u32;
        let rc = unsafe {
            GetExtendedTcpTable(
                buf.as_mut_ptr().cast(),
                &mut byte_len,
                0,
                u32::from(AF_INET),
                TCP_TABLE_OWNER_PID_CONNECTIONS,
                0,
            )
        };
        if rc == NO_ERROR {
            loaded = true;
            break;
        }
        if rc != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
    }
    if !loaded {
        return None;
    }

    let total_bytes = buf.len() * std::mem::size_of::<u32>();
    if total_bytes < std::mem::size_of::<u32>() {
        return None;
    }
    let table_ptr = buf.as_ptr().cast::<MIB_TCPTABLE_OWNER_PID>();
    let count = unsafe { std::ptr::addr_of!((*table_ptr).dwNumEntries).read() } as usize;
    let rows_offset = std::mem::offset_of!(MIB_TCPTABLE_OWNER_PID, table);
    let max_rows = total_bytes.saturating_sub(rows_offset) / std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
    let rows_ptr = unsafe { std::ptr::addr_of!((*table_ptr).table).cast::<MIB_TCPROW_OWNER_PID>() };
    let rows = unsafe { std::slice::from_raw_parts(rows_ptr, count.min(max_rows)) };

    for row in rows {
        if row.dwLocalAddr == client_ip
            && (row.dwLocalPort & 0xFFFF) == client_port_be
            && row.dwRemoteAddr == server_ip
            && (row.dwRemotePort & 0xFFFF) == server_port_be
            && row.dwOwningPid != 0
        {
            return Some(row.dwOwningPid);
        }
    }
    None
}
