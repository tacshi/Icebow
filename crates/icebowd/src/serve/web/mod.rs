//! Icebow in a browser: a page of this host's, for browsers on this computer and for those that a
//! proxy of the person's passes on. The page holds nothing until its browser is let in. Then it
//! speaks to the host as any paired device does, over a WebSocket.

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
    router::{Reply, head_of},
};

mod speak;

use speak::Browser;

/// How long a request may take to come.
const SLOW: Duration = Duration::from_secs(10);
/// How long a piece of the page may take to go.
const SENT: Duration = Duration::from_secs(30);
/// How long until it tries again, when something else had its port.
const AGAIN: Duration = Duration::from_secs(10);
/// How many may be asking for something, or saying who they are, at once.
const MOST_ASKING: usize = 64;
/// How many browsers may be let in at once. Those still asking never take the place of one.
const MOST_IN: usize = 64;

const RULES: &str = "Content-Security-Policy: default-src 'none'; script-src 'self'; style-src 'self'; \
                     connect-src 'self'; img-src 'self' data:; base-uri 'none'; form-action 'none'; \
                     frame-ancestors 'none'";

const HTML: &str = "text/html; charset=utf-8";
const SCRIPT: &str = "text/javascript; charset=utf-8";
const STYLE: &str = "text/css; charset=utf-8";
const JSON: &str = "application/json; charset=utf-8";

/// What the page is made of, by its path.
const PAGE: &[(&str, &str, &[u8])] = &[
    ("/", HTML, include_bytes!("page/index.html")),
    ("/app.css", STYLE, include_bytes!("page/app.css")),
    ("/app.js", SCRIPT, include_bytes!("page/app.js")),
    ("/conversation.js", SCRIPT, include_bytes!("page/conversation.js")),
    ("/host.js", SCRIPT, include_bytes!("page/host.js")),
    ("/make.js", SCRIPT, include_bytes!("page/make.js")),
    ("/markdown.js", SCRIPT, include_bytes!("page/markdown.js")),
    ("/words.js", SCRIPT, include_bytes!("page/words.js")),
    ("/icon.svg", "image/svg+xml", include_bytes!("page/icon.svg")),
    ("/words/en.json", JSON, include_bytes!("page/words/en.json")),
    ("/words/es.json", JSON, include_bytes!("page/words/es.json")),
    ("/words/fr.json", JSON, include_bytes!("page/words/fr.json")),
    ("/words/ja.json", JSON, include_bytes!("page/words/ja.json")),
    ("/words/ko.json", JSON, include_bytes!("page/words/ko.json")),
    ("/words/zh-Hans.json", JSON, include_bytes!("page/words/zh-Hans.json")),
    ("/words/zh-Hant.json", JSON, include_bytes!("page/words/zh-Hant.json")),
];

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
    match asked(&head, door) {
        Asked::Page(reply) => {
            let _ = tokio::time::timeout(SENT, reply.send(stream)).await;
            None
        }
        Asked::Speak { accept } => {
            let upgrade = format!(
                "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            tokio::io::AsyncWriteExt::write_all(&mut stream, upgrade.as_bytes()).await.ok()?;
            Browser::let_in(stream, host, inside).await
        }
    }
}

enum Asked {
    Page(Reply),
    Speak { accept: String },
}

fn asked(head: &[u8], door: &WebDoor) -> Asked {
    let refuse = |status| Asked::Page(Reply::plain(status));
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
    if request.method != Some("GET") {
        return refuse("405 Method Not Allowed");
    }
    let path = request.path.unwrap_or("/").split('?').next().unwrap_or("/");
    if path == "/speak" {
        let upgrades = named("upgrade").0.is_some_and(|to| to.eq_ignore_ascii_case("websocket"));
        return match named("sec-websocket-key").0 {
            // Every browser says where the page that opens a WebSocket is from.
            _ if from.is_none() => refuse("403 Forbidden"),
            Some(key) if upgrades => Asked::Speak { accept: derive_accept_key(key.as_bytes()) },
            _ => refuse("426 Upgrade Required"),
        };
    }
    match PAGE.iter().find(|(at, ..)| *at == path) {
        Some((_, kind, body)) => Asked::Page(Reply::of(kind, body.to_vec(), vec![RULES.to_owned()])),
        None => refuse("404 Not Found"),
    }
}

/// Where a page asked for from `host` is from, when that is a name of this door.
fn origin_of(host: &str, door: &WebDoor) -> Option<String> {
    let port = door.port;
    if [format!("127.0.0.1:{port}"), format!("localhost:{port}")].iter().any(|here| here == host) {
        return Some(format!("http://{host}"));
    }
    let far = door.address.strip_prefix("https://")?;
    (far == host).then(|| door.address.clone())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn door() -> WebDoor {
        WebDoor { port: 4720, address: "https://icebow.example.com".into() }
    }

    fn status(request: &str) -> String {
        match asked(format!("{request}\r\n\r\n").as_bytes(), &door()) {
            Asked::Page(reply) => reply.status().to_owned(),
            Asked::Speak { .. } => "speaks".to_owned(),
        }
    }

    #[test]
    fn only_its_own_names_and_pages_reach_it() {
        assert_eq!(status("GET / HTTP/1.1\r\nHost: 127.0.0.1:4720"), "200 OK");
        assert_eq!(status("GET / HTTP/1.1\r\nHost: localhost:4720"), "200 OK");
        assert_eq!(status("GET / HTTP/1.1\r\nHost: icebow.example.com"), "200 OK");
        assert_eq!(status("GET / HTTP/1.1\r\nHost: evil.example.com:4720"), "421 Misdirected Request");
        assert_eq!(status("GET / HTTP/1.1"), "421 Misdirected Request");
        assert_eq!(status("GET / HTTP/1.1\r\nHost: 127.0.0.1:4720\r\nHost: evil"), "400 Bad Request");
        assert_eq!(status("GET /nothing HTTP/1.1\r\nHost: 127.0.0.1:4720"), "404 Not Found");
        assert_eq!(status("POST / HTTP/1.1\r\nHost: 127.0.0.1:4720"), "405 Method Not Allowed");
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

    #[test]
    fn the_page_says_the_same_in_every_language() {
        let said = |path: &str| {
            let (.., words) = PAGE.iter().find(|(at, ..)| *at == path).unwrap();
            serde_json::from_slice::<std::collections::BTreeMap<String, String>>(words).unwrap()
        };
        let english = said("/words/en.json");
        let holes = |text: &str| {
            text.split('{').skip(1).filter_map(|rest| Some(rest.split_once('}')?.0.to_owned())).collect::<BTreeSet<_>>()
        };
        let all: String = PAGE
            .iter()
            .filter(|(_, kind, _)| [HTML, SCRIPT].contains(kind))
            .map(|(.., body)| std::str::from_utf8(body).unwrap())
            .collect();
        for key in english.keys() {
            assert!(all.contains(&format!("\"{key}\"")), "{key} is said nowhere");
        }
        for (path, ..) in PAGE.iter().filter(|(path, ..)| path.starts_with("/words/")) {
            let theirs = said(path);
            assert_eq!(theirs.keys().collect::<Vec<_>>(), english.keys().collect::<Vec<_>>(), "{path}");
            for (key, text) in &theirs {
                assert_eq!(holes(text), holes(&english[key]), "{path} {key}");
            }
        }
    }
}
