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
            let _ = runtime().block_on(previous.task);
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
        open.retain(|remote, door| {
            door.task.abort();
            let _ = runtime().block_on(&mut door.task);
            match TcpListener::bind((Ipv4Addr::LOCALHOST, door.local))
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
    loop {
        match listener.accept().await {
            Ok((here, _)) => {
                tokio::spawn(carry(here, remote, local, remap, way.clone()));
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

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        io::{Read, Write},
        net::TcpStream as StdTcpStream,
        pin::Pin,
        sync::Arc,
    };

    use gannet_proto::DeviceId;
    use iroh::SecretKey;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;
    use crate::{
        Gate, Hears, Relays, Says,
        carrier::{self, ALPN},
        listen,
    };

    struct OpenAll;

    impl Gate for OpenAll {
        fn trusts(&self, _device: &DeviceId) -> bool {
            true
        }
        fn trust(&self, _device: &DeviceId, _name: &str) -> bool {
            true
        }
        fn speak(&self, _device: DeviceId, _hears: Hears, _says: Says) -> Pin<Box<dyn Future<Output = ()> + Send>> {
            Box::pin(async {})
        }
        fn opens(&self, _device: &DeviceId, _port: u16) -> bool {
            true
        }
    }

    #[test]
    fn forward_passes_raw_tcp_and_keepalive_when_local_port_differs_from_remote() {
        let folder = std::env::temp_dir().join(format!("mf-doors-forward-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);

        // Bind a server on an ephemeral port; because this port is already bound on 127.0.0.1,
        // `doors.forward(remote)` is forced to choose a different `local != remote`.
        let (remote_port, server_task, listening, device, connection) = runtime().block_on(async {
            let backend = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
            let remote_port = backend.local_addr().unwrap().port();
            let server_task = tokio::spawn(async move {
                let (mut sock, _) = backend.accept().await.unwrap();
                // Expect two back-to-back messages on the same TCP connection (like HTTP/1.1 keep-alive),
                // including a `Host: localhost:` header that `result::head` would reject.
                let mut buf = [0u8; 64];
                let n = sock.read(&mut buf).await.unwrap();
                let first = String::from_utf8_lossy(&buf[..n]).into_owned();
                assert!(first.contains("Host: localhost:"), "unexpected first payload: {first:?}");
                sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\none").await.unwrap();

                let n = sock.read(&mut buf).await.unwrap();
                assert_eq!(&buf[..n], b"second-frame");
                sock.write_all(b"two").await.unwrap();
            });

            let listening = listen(&folder.join("host.key"), Arc::new(OpenAll), &Relays::Off).await.unwrap();
            let reach = listening.linked().reach().await;
            let device = carrier::endpoint(SecretKey::generate(), false, &Relays::Off, None).await.unwrap();
            let host = carrier::address(&listening.linked().host, &reach).unwrap();
            let connection =
                tokio::time::timeout(Duration::from_secs(5), device.connect(host, ALPN)).await.unwrap().unwrap();
            (remote_port, server_task, listening, device, connection)
        });

        let doors = Doors::default();
        doors.go(Way(connection.clone()));
        let local_port = doors.forward(remote_port).unwrap();
        assert_ne!(local_port, remote_port, "remote port is occupied locally, so fallback port must differ");

        let mut client = StdTcpStream::connect((Ipv4Addr::LOCALHOST, local_port)).unwrap();
        client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let req = format!("GET / HTTP/1.1\r\nHost: localhost:{local_port}\r\n\r\n");
        client.write_all(req.as_bytes()).unwrap();
        let mut resp1 = vec![0u8; b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\none".len()];
        client.read_exact(&mut resp1).unwrap();
        assert!(resp1.ends_with(b"one"));

        // Second message on the same keep-alive socket (non-HTTP raw frame) must pass straight through.
        client.write_all(b"second-frame").unwrap();
        let mut resp2 = [0u8; 3];
        client.read_exact(&mut resp2).unwrap();
        assert_eq!(&resp2, b"two");
        drop(client);
        drop(doors);

        runtime().block_on(async {
            server_task.await.unwrap();
            connection.close(0u32.into(), b"done");
            device.close().await;
            listening.close().await;
        });
        let _ = std::fs::remove_dir_all(&folder);
    }
}
