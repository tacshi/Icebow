use std::{
    collections::HashMap,
    io,
    net::{Ipv4Addr, TcpListener},
    sync::Mutex,
    time::Duration,
};

use iroh::endpoint::Connection;
use tokio::{net::TcpStream, sync::watch, task::JoinHandle};

use crate::carrier::{Open, runtime, send_open};

const WAITS: Duration = Duration::from_secs(30);

pub struct Way(pub(crate) Connection);

struct Door {
    local: u16,
    remap: bool,
    task: JoinHandle<()>,
}

pub struct Doors {
    way: watch::Sender<Option<Connection>>,
    open: Mutex<HashMap<u16, Door>>,
}

impl Default for Doors {
    fn default() -> Self {
        Self { way: watch::Sender::new(None), open: Mutex::new(HashMap::new()) }
    }
}

impl Doors {
    pub fn go(&self, way: Way) {
        self.way.send_replace(Some(way.0));
    }

    /// Opens a local loopback listener for a host result server, remapping HTTP `Host`/`Origin`
    /// headers when `remote` is occupied locally and an ephemeral local port is used instead.
    pub fn to(&self, remote: u16) -> io::Result<u16> {
        self.open_door(remote, true)
    }

    /// Opens a raw TCP loopback tunnel to `remote` on the paired host (for dev servers, WebSockets,
    /// HTTP/1.1 keep-alive, etc.) without applying result-server HTTP header rewriting.
    pub fn forward(&self, remote: u16) -> io::Result<u16> {
        self.open_door(remote, false)
    }

    fn open_door(&self, remote: u16, remap: bool) -> io::Result<u16> {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(door) = open.get(&remote)
            && !door.task.is_finished()
            && door.remap == remap
        {
            return Ok(door.local);
        }
        if let Some(previous) = open.remove(&remote) {
            previous.task.abort();
            if tokio::runtime::Handle::try_current().is_err() {
                let _ = runtime().block_on(previous.task);
            }
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, remote)).or_else(|err| {
            if err.kind() == io::ErrorKind::AddrInUse { TcpListener::bind((Ipv4Addr::LOCALHOST, 0)) } else { Err(err) }
        })?;
        let door = self.door(listener, remote, remap)?;
        let local = door.local;
        open.insert(remote, door);
        Ok(local)
    }

    pub fn close(&self, remote: u16) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(door) = open.remove(&remote) {
            door.task.abort();
        }
    }

    pub fn reopen(&self) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        let can_block = tokio::runtime::Handle::try_current().is_err();
        open.retain(|remote, door| {
            door.task.abort();
            if can_block {
                let _ = runtime().block_on(&mut door.task);
            }
            match TcpListener::bind((Ipv4Addr::LOCALHOST, door.local))
                .or_else(|err| {
                    if err.kind() == io::ErrorKind::AddrInUse {
                        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                    } else {
                        Err(err)
                    }
                })
                .and_then(|again| self.door(again, *remote, door.remap))
            {
                Ok(again) => {
                    *door = again;
                    true
                }
                Err(_) => false,
            }
        });
    }

    fn door(&self, listener: TcpListener, remote: u16, remap: bool) -> io::Result<Door> {
        let local = listener.local_addr()?.port();
        listener.set_nonblocking(true)?;
        let _runtime = runtime().enter();
        let listener = tokio::net::TcpListener::from_std(listener)?;
        let task = runtime().spawn(serve(listener, remote, local, remap, self.way.subscribe()));
        Ok(Door { local, remap, task })
    }
}

impl Drop for Doors {
    fn drop(&mut self) {
        let open = self.open.get_mut().unwrap_or_else(|e| e.into_inner());
        open.values().for_each(|door| door.task.abort());
    }
}

async fn serve(
    listener: tokio::net::TcpListener,
    remote: u16,
    local: u16,
    remap: bool,
    way: watch::Receiver<Option<Connection>>,
) {
    let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(128));
    loop {
        match listener.accept().await {
            Ok((here, _)) => {
                let Ok(permit) = limit.clone().try_acquire_owned() else {
                    continue;
                };
                let way = way.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    carry(here, remote, local, remap, way).await;
                });
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

async fn carry(
    mut here: TcpStream,
    remote: u16,
    local: u16,
    remap: bool,
    mut way: watch::Receiver<Option<Connection>>,
) {
    let live = |way: &Option<Connection>| way.as_ref().is_some_and(|line| line.close_reason().is_none());
    let found = tokio::time::timeout(WAITS, way.wait_for(live)).await;
    let Ok(Ok(Some(connection))) = found.map(|found| found.map(|way| way.clone())) else { return };
    let Ok((mut send, recv)) = connection.open_bi().await else { return };
    if send_open(&mut send, &Open::Tcp { port: remote }).await.is_err() {
        return;
    }
    if remap && local != remote {
        let head = tokio::time::timeout(Duration::from_secs(10), crate::result::head(&mut here, local, remote)).await;
        let Ok(Ok(head)) = head else { return };
        if send.write_all(&head).await.is_err() {
            return;
        }
    }
    let mut there = tokio::io::join(recv, send);
    let _ = tokio::io::copy_bidirectional(&mut here, &mut there).await;
}
