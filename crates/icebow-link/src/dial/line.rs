//! A line to a host: the blocking byte stream a dial hands back, and the way it came by, through
//! which the far side's ports can be reached.

use std::io::{Read, Write};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{
    conn::{LinkConn, LinkRecv, LinkSend},
    doors::Way,
};

pub struct Line {
    pub read: Box<dyn Read + Send>,
    pub write: Box<dyn Write + Send>,
    pub hang_up: Box<dyn Fn() + Send + Sync>,
    pub way: Option<Way>,
}

struct FromHost {
    heard: tokio::sync::mpsc::Receiver<Vec<u8>>,
    rest: Vec<u8>,
    cursor: usize,
    connection_to_close: Option<LinkConn>,
}

impl Drop for FromHost {
    fn drop(&mut self) {
        if let Some(conn) = &self.connection_to_close {
            conn.close(0, b"bye");
        }
    }
}

impl Read for FromHost {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.cursor >= self.rest.len() {
            let Some(heard) = self.heard.blocking_recv() else { return Ok(0) };
            self.rest = heard;
            self.cursor = 0;
        }
        let avail = &self.rest[self.cursor..];
        let taken = into.len().min(avail.len());
        into[..taken].copy_from_slice(&avail[..taken]);
        self.cursor += taken;
        if self.cursor >= self.rest.len() {
            self.rest.clear();
            self.cursor = 0;
        }
        Ok(taken)
    }
}

struct ToHost(tokio::sync::mpsc::Sender<Vec<u8>>);

impl Write for ToHost {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.blocking_send(bytes.to_vec()).map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub(crate) fn line_from_streams(
    mut send: LinkSend,
    mut recv: LinkRecv,
    dedicated_connection: Option<LinkConn>,
    way_connection: Option<LinkConn>,
    ephemeral_ep_to_close: Option<iroh::Endpoint>,
) -> Line {
    let (heard, from_host) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let (to_host, mut said) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
    let (stop_tx, mut stop_rx) = tokio::sync::watch::channel(false);
    tokio::spawn(async move {
        let mut chunk = vec![0; 8192];
        loop {
            tokio::select! {
                changed = stop_rx.changed() => {
                    if changed.is_err() || *stop_rx.borrow() {
                        break;
                    }
                }
                res = recv.read(&mut chunk) => match res {
                    Ok(read) if read > 0 => {
                        if heard.send(chunk[..read].to_vec()).await.is_err() {
                            break;
                        }
                    }
                    _ => break,
                },
            }
        }
        recv.stop();
        if let Some(ep) = ephemeral_ep_to_close {
            ep.close().await;
        }
    });
    let mut stop_send = stop_tx.subscribe();
    tokio::spawn(async move {
        loop {
            tokio::select! {
                changed = stop_send.changed() => {
                    if changed.is_err() || *stop_send.borrow() {
                        break;
                    }
                }
                next = said.recv() => match next {
                    Some(bytes) => {
                        if send.write_all(&bytes).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                },
            }
        }
        let _ = send.finish().await;
    });
    let way = way_connection.or_else(|| dedicated_connection.clone()).map(Way::direct);
    let for_hangup = dedicated_connection.clone();
    let hang_up = move || {
        let _ = stop_tx.send(true);
        if let Some(conn) = &for_hangup {
            conn.close(0, b"bye");
        }
    };
    Line {
        read: Box::new(FromHost {
            heard: from_host,
            rest: Vec::new(),
            cursor: 0,
            connection_to_close: dedicated_connection,
        }),
        write: Box::new(ToHost(to_host)),
        hang_up: Box::new(hang_up),
        way,
    }
}
