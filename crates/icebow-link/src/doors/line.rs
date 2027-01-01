//! A line to a host: the blocking byte stream a dial hands back, and the way it came by, through
//! which the far side's ports can be reached.

use std::{
    io::{self, Read, Write},
    path::Path,
    time::Duration,
};

use icebow_proto::HostId;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::{bridge, entrance::Inside, way::Way};
use crate::conn::{LinkConn, LinkRecv, LinkSend};

/// How long what is said to this computer's own host may take to be taken.
const TAKEN: Duration = Duration::from_secs(10);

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
    /// The connection, where it is this line's alone.
    ends: Option<LinkConn>,
}

impl Drop for FromHost {
    fn drop(&mut self) {
        if let Some(connection) = &self.ends {
            connection.close(0, b"bye");
        }
    }
}

impl Read for FromHost {
    fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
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
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.blocking_send(bytes.to_vec()).map_err(|_| io::ErrorKind::BrokenPipe)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Line {
    /// Over streams of `connection`, which ends with the line when it is `its_own`.
    pub(crate) fn over(connection: LinkConn, mut send: LinkSend, mut recv: LinkRecv, its_own: bool) -> Self {
        let (heard, from_host) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        let (to_host, mut said) = tokio::sync::mpsc::channel::<Vec<u8>>(64);
        // It hangs up by letting go of `stays`, or by telling so.
        let (stays, mut hears_end) = tokio::sync::watch::channel(());
        let mut says_end = stays.subscribe();
        tokio::spawn(async move {
            let mut chunk = vec![0; 8192];
            loop {
                tokio::select! {
                    _ = hears_end.changed() => break,
                    read = recv.read(&mut chunk) => match read {
                        Ok(read) if read > 0 && heard.send(chunk[..read].to_vec()).await.is_ok() => {}
                        _ => break,
                    },
                }
            }
            recv.stop();
        });
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = says_end.changed() => break,
                    next = said.recv() => match next {
                        Some(bytes) if send.write_all(&bytes).await.is_ok() => {}
                        _ => break,
                    },
                }
            }
            let _ = send.finish().await;
        });
        let ends = its_own.then(|| connection.clone());
        let hangs_up = ends.clone();
        Self {
            read: Box::new(FromHost { heard: from_host, rest: Vec::new(), cursor: 0, ends }),
            write: Box::new(ToHost(to_host)),
            hang_up: Box::new(move || {
                let _ = stays.send(());
                if let Some(connection) = &hangs_up {
                    connection.close(0, b"bye");
                }
            }),
            way: Some(Way::direct(connection)),
        }
    }

    /// To `target` through this computer's running `icebowd`, which holds a link to it, when `peer_home` is
    /// `<icebow_home>/hosts/<peer>`.
    pub(crate) fn through_daemon(peer_home: &Path, target: &HostId) -> Option<Self> {
        let way = Way::bridged(peer_home.to_path_buf(), target.clone());
        Self::inside(bridge::open_control(peer_home, target)?, Some(way)).ok()
    }

    /// Over what this computer's own host lets a program in to.
    pub(super) fn inside(stream: Inside, way: Option<Way>) -> io::Result<Self> {
        stream.waits(None, TAKEN)?;
        let (write, end) = (stream.try_clone()?, stream.try_clone()?);
        Ok(Self { read: Box::new(stream), write: Box::new(write), hang_up: Box::new(move || end.leave()), way })
    }
}
