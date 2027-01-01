//! Icebow in a browser: the app itself, for browsers on this computer and for those that a proxy of
//! the person's passes on. It holds nothing until its browser is let in. Then it speaks to the host
//! as any paired device does, over a WebSocket, and gets the results it asks for from here too.

use std::{sync::Arc, time::Duration};

use icebow_proto::WebDoor;
use tokio::{
    net::{TcpListener, TcpStream},
    sync::Semaphore,
    task::JoinSet,
};
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;

use crate::{
    host::Host,
    machine::terminals::Terminals,
    router::{self, Reply, head_of},
};

mod site;
mod speak;

use speak::Browser;

/// How long a request may take to come.
const SLOW: Duration = Duration::from_secs(10);
/// How long what it asked for may take to go, which may be large and its way slow.
const SENT: Duration = Duration::from_secs(300);
/// How long until it tries again, when something else had its port.
const AGAIN: Duration = Duration::from_secs(10);
/// How many may be asking for something, or saying who they are, at once.
const MOST_ASKING: usize = 64;
/// How many browsers may be let in at once. Those still asking never take the place of one.
const MOST_IN: usize = 64;

/// Opens the page where the person wants it, and moves or closes it as they change that.
pub(crate) async fn keep_open(host: Arc<Host>, terminals: Arc<Terminals>) {
    let mut wanted = host.browsers().watch();
    loop {
        let door = wanted.borrow_and_update().clone();
        let open = async {
            let Some(door) = door else { return std::future::pending().await };
            match TcpListener::bind(("127.0.0.1", door.port)).await {
                Ok(listener) => {
                    crate::host_log!("open in browsers at port {}", door.port);
                    host.browsers().opened(Some(door.clone()));
                    serve(listener, door, &host, &terminals).await
                }
                Err(why) => {
                    crate::host_log!("could not open in browsers at port {}: {why}", door.port);
                    tokio::time::sleep(AGAIN).await;
                }
            }
        };
        let changed = tokio::select! {
            changed = wanted.changed() => changed,
            () = open => Ok(()),
        };
        host.browsers().opened(None);
        if changed.is_err() {
            return;
        }
    }
}

/// Answers all who come to `listener`. Letting go of it lets go of them.
async fn serve(listener: TcpListener, door: WebDoor, host: &Arc<Host>, terminals: &Arc<Terminals>) {
    let door = Arc::new(door);
    let (asking, inside) = (Arc::new(Semaphore::new(MOST_ASKING)), Arc::new(Semaphore::new(MOST_IN)));
    let mut here = JoinSet::new();
    loop {
        tokio::select! {
            came = listener.accept() => match came {
                Ok((stream, _)) => {
                    let Ok(asks) = asking.clone().try_acquire_owned() else { continue };
                    let (door, inside) = (door.clone(), inside.clone());
                    let (host, terminals) = (host.clone(), terminals.clone());
                    here.spawn(async move {
                        let Some(browser) = answer(stream, &door, &host, &inside).await else { return };
                        drop(asks);
                        browser.speak(host, terminals).await;
                    });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
            Some(_) = here.join_next() => {}
        }
    }
}

/// Answers a request, and gives the browser that it let in, if it was one that wants to speak.
async fn answer(mut stream: TcpStream, door: &WebDoor, host: &Host, inside: &Arc<Semaphore>) -> Option<Browser> {
    let head = tokio::time::timeout(SLOW, head_of(&mut stream)).await.ok()??;
    let reply = match asked(&head, door) {
        Asked::Refused(status) => Reply::plain(status),
        Asked::Site { path, accepts } => {
            tokio::task::spawn_blocking(move || site::reply(&path, &accepts)).await.ok()?
        }
        Asked::Result { pass, path, range } if host.browsers().passes(&pass) => {
            let whole = router::handed(&path).await;
            match range {
                Some(range) => whole.part(&range),
                None => whole,
            }
        }
        Asked::Result { .. } => Reply::plain("403 Forbidden"),
        Asked::Speak { accept } => {
            let upgrade = format!(
                "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            tokio::io::AsyncWriteExt::write_all(&mut stream, upgrade.as_bytes()).await.ok()?;
            return Browser::let_in(stream, host, inside).await;
        }
    };
    // The head was read as a request, so its first word is its method.
    let reply = if head.starts_with(b"HEAD ") { reply.told_only() } else { reply };
    let _ = tokio::time::timeout(SENT, reply.send(&mut stream)).await;
    None
}

enum Asked {
    Refused(&'static str),
    Site {
        path: String,
        accepts: String,
    },
    /// What a door of [`router`] hands over at `path`, for the browser that has `pass`.
    Result {
        pass: String,
        path: String,
        /// The part of it that is asked for, as the browser says it.
        range: Option<String>,
    },
    Speak {
        accept: String,
    },
}

fn asked(head: &[u8], door: &WebDoor) -> Asked {
    let refuse = Asked::Refused;
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut request = httparse::Request::new(&mut headers);
    let Ok(httparse::Status::Complete(_)) = request.parse(head) else { return refuse("400 Bad Request") };
    let named = |name: &str| {
        let mut values = request.headers.iter().filter(|header| header.name.eq_ignore_ascii_case(name));
        let one = values.next().and_then(|header| std::str::from_utf8(header.value).ok());
        (one, values.next().is_some())
    };
    let ((host, hosts), (from, froms)) = (named("host"), named("origin"));
    if hosts || froms {
        return refuse("400 Bad Request");
    }
    // Another site whose name leads here is turned away, as is a page of one that asks from afar.
    let Some(origin) = host.and_then(|host| origin_of(host, door)) else { return refuse("421 Misdirected Request") };
    if from.is_some_and(|from| from != origin) {
        return refuse("403 Forbidden");
    }
    let path = request.path.unwrap_or("/").split('?').next().unwrap_or("/");
    // What is served may be asked about by `HEAD` too: a WebSocket opens by `GET` alone.
    let may = match request.method {
        Some("GET") => true,
        Some("HEAD") => path != "/speak",
        _ => false,
    };
    if !may {
        return refuse("405 Method Not Allowed");
    }
    if path == "/speak" {
        let upgrades = named("upgrade").0.is_some_and(|to| to.eq_ignore_ascii_case("websocket"));
        return match named("sec-websocket-key").0 {
            // Every browser says where the page that opens a WebSocket is from.
            _ if from.is_none() => refuse("403 Forbidden"),
            Some(key) if upgrades => Asked::Speak { accept: derive_accept_key(key.as_bytes()) },
            _ => refuse("426 Upgrade Required"),
        };
    }
    if let Some(rest) = path.strip_prefix("/results/") {
        return match rest.split_once("/get/") {
            Some((pass, path)) => {
                let range = named("range").0.map(str::to_owned);
                Asked::Result { pass: pass.to_owned(), path: path.to_owned(), range }
            }
            None => refuse("404 Not Found"),
        };
    }
    Asked::Site { path: path.to_owned(), accepts: named("accept-encoding").0.unwrap_or_default().to_owned() }
}

/// Where a page asked for from `host` is from, when that is a name of this door. A name is the same
/// in capitals, and a browser says where a page is from in small letters, without the port every
/// address of its kind has.
fn origin_of(host: &str, door: &WebDoor) -> Option<String> {
    let (host, port) = (host.to_ascii_lowercase(), door.port);
    let here = |name: &str| host == format!("{name}:{port}") || (port == 80 && host == name);
    if here("127.0.0.1") || here("localhost") {
        return Some(format!("http://{host}"));
    }
    let far = door.address.strip_prefix("https://")?;
    far.eq_ignore_ascii_case(&host).then(|| format!("https://{host}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn door() -> WebDoor {
        WebDoor { port: 4720, address: "https://icebow.example.com".into() }
    }

    fn status(request: &str) -> String {
        match asked(format!("{request}\r\n\r\n").as_bytes(), &door()) {
            Asked::Refused(status) => status.to_owned(),
            Asked::Site { path, .. } => format!("site {path}"),
            Asked::Result { pass, path, range } => {
                format!("result {path} by {pass}{}", range.map(|range| format!(", {range}")).unwrap_or_default())
            }
            Asked::Speak { .. } => "speaks".to_owned(),
        }
    }

    #[test]
    fn only_its_own_names_and_pages_reach_it() {
        assert_eq!(status("GET / HTTP/1.1\r\nHost: 127.0.0.1:4720"), "site /");
        assert_eq!(status("GET /?a=b HTTP/1.1\r\nHost: localhost:4720"), "site /");
        assert_eq!(status("GET / HTTP/1.1\r\nHost: icebow.example.com"), "site /");
        assert_eq!(status("GET / HTTP/1.1\r\nHost: evil.example.com:4720"), "421 Misdirected Request");
        assert_eq!(status("GET / HTTP/1.1"), "421 Misdirected Request");
        assert_eq!(status("GET / HTTP/1.1\r\nHost: 127.0.0.1:4720\r\nHost: evil"), "400 Bad Request");
        let result = "GET /results/pass/get/key/a%20b.png HTTP/1.1";
        assert_eq!(status(&format!("{result}\r\nHost: 127.0.0.1:4720")), "result key/a%20b.png by pass");
        assert_eq!(status(&format!("{result}\r\nHost: 127.0.0.1:3000")), "421 Misdirected Request");
        assert_eq!(
            status(&format!("{result}\r\nHost: 127.0.0.1:4720\r\nrange: bytes=0-1")),
            "result key/a%20b.png by pass, bytes=0-1"
        );
        assert_eq!(status("GET /results/pass/open/key HTTP/1.1\r\nHost: 127.0.0.1:4720"), "404 Not Found");
        assert_eq!(status("POST / HTTP/1.1\r\nHost: 127.0.0.1:4720"), "405 Method Not Allowed");
        assert_eq!(status("HEAD /nsh.js HTTP/1.1\r\nHost: 127.0.0.1:4720"), "site /nsh.js");
        assert_eq!(status(&format!("HEAD{}\r\nHost: LocalHost:4720", &result[3..])), "result key/a%20b.png by pass");
        assert_eq!(status("HEAD /speak HTTP/1.1\r\nHost: 127.0.0.1:4720"), "405 Method Not Allowed");
    }

    #[test]
    fn a_name_is_its_own_in_capitals_and_without_the_port_all_such_have() {
        let from = |host: &str, door: &WebDoor| origin_of(host, door);
        let named = WebDoor { port: 4720, address: "https://Icebow.Example.com".into() };
        assert_eq!(from("ICEBOW.example.com", &named).as_deref(), Some("https://icebow.example.com"));
        assert_eq!(from("LOCALHOST:4720", &named).as_deref(), Some("http://localhost:4720"));
        assert_eq!(from("localhost", &named), None);
        let plain = WebDoor { port: 80, address: String::new() };
        assert_eq!(from("localhost", &plain).as_deref(), Some("http://localhost"));
        assert_eq!(from("127.0.0.1:80", &plain).as_deref(), Some("http://127.0.0.1:80"));
        assert_eq!(from("localhost.evil.example.com", &plain), None);
    }

    #[test]
    fn a_websocket_opens_only_from_its_own_page() {
        let asks = |host: &str, from: &str| {
            status(&format!(
                "GET /speak HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nSec-WebSocket-Key: a2V5{from}"
            ))
        };
        assert_eq!(asks("127.0.0.1:4720", "\r\nOrigin: http://127.0.0.1:4720"), "speaks");
        assert_eq!(asks("icebow.example.com", "\r\nOrigin: https://icebow.example.com"), "speaks");
        assert_eq!(asks("127.0.0.1:4720", ""), "403 Forbidden");
        assert_eq!(asks("127.0.0.1:4720", "\r\nOrigin: http://127.0.0.1:3000"), "403 Forbidden");
        assert_eq!(asks("127.0.0.1:4720", "\r\nOrigin: https://evil.example.com"), "403 Forbidden");
        assert_eq!(asks("icebow.example.com", "\r\nOrigin: http://icebow.example.com"), "403 Forbidden");
    }
}
