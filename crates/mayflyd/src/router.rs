//! The router: where the host serves a result as a page (`docs/results.md`, "The router"). It
//! knows nothing of Works. It is given a page and something that answers the page's questions,
//! and it keeps other software on the host away from both.
//!
//! - Each result has a port of its own on loopback, so its page is an origin of its own.
//! - The first address carries a key nobody could guess. It is exchanged at once for a cookie
//!   that scripts cannot read and other sites do not send, and the key leaves the address bar.
//! - `Host` must be the address the router gave out, and a request that says it comes from
//!   another origin is refused.
//! - The page's questions also need a token that only the page was given, in a header no
//!   other origin may send.
//! - The page may load nothing from anywhere else, and send nothing anywhere else.
//! - Looking is a `GET`. A question that does something (`/api/do/…`) must be a `POST`.
//! - A file is fetched by the door's key in its address (`/get/<key>/<name>`), since what saves
//!   it is the app and not a page: it has no cookie, and it is told the key by the host.
//!
//! It reads one request a connection and closes: the pages it serves are small and local. A
//! file is sent as it is read, however large.

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context, Result};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

/// The longest head of a request that is read.
const HEAD: usize = 16 * 1024;
/// How long a connection may take to say what it wants.
const SLOW: Duration = Duration::from_secs(10);

/// What the host answers with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Told {
    /// JSON, for a page's question.
    Json(String),
    /// A file on the host, sent whole under its own name.
    File(PathBuf),
}

/// The path a file is asked for under: `name` says which.
pub(crate) const GET: &str = "/get";

/// What is asked of the host: a page's question (a path under `/api/` and what came after the
/// `?`), or a file ([`GET`], with its `name`). `None` is "there is no such thing". It may wait
/// (on git, on the store), so it runs off the daemon's own threads.
pub(crate) type Answers = Arc<dyn Fn(&str, &HashMap<String, String>) -> Option<Told> + Send + Sync>;

/// A result being served.
#[derive(Debug, Clone)]
pub(crate) struct Door {
    port: u16,
    key: String,
}

impl Door {
    /// The port it is served on, on the host's loopback.
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    /// Where a web view starts: the address with the key, good for the cookie.
    pub(crate) fn address(&self) -> String {
        format!("http://127.0.0.1:{}/open/{}", self.port, self.key)
    }

    /// What a file's address begins with: its name follows, escaped as an address needs.
    pub(crate) fn files(&self) -> String {
        format!("http://127.0.0.1:{}{GET}/{}/", self.port, self.key)
    }
}

struct Served {
    port: u16,
    key: String,
    pass: String,
    token: String,
    page: &'static str,
    answers: Answers,
}

/// Thirty-two letters nobody could guess.
fn secret() -> Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the host could not make a secret: {why}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether two secrets are the same, taking as long whether they are or not.
pub(crate) fn same(given: &str, kept: &str) -> bool {
    given.len() == kept.len() && given.bytes().zip(kept.bytes()).fold(0, |differs, (a, b)| differs | (a ^ b)) == 0
}

/// Serves `page` on a port of its own from now on, with `answers` behind its `/api/`. In the
/// page, `{{token}}` becomes what its questions must carry and `{{nonce}}` what marks its own
/// script and style as allowed. Call it inside the daemon's runtime.
pub(crate) fn open(page: &'static str, answers: Answers) -> Result<Door> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).context("the host could not open a port")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let listener = TcpListener::from_std(listener)?;
    let served = Arc::new(Served { port, key: secret()?, pass: secret()?, token: secret()?, page, answers });
    let door = Door { port, key: served.key.clone() };
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let served = served.clone();
            tokio::spawn(async move {
                let _ = serve(stream, &served).await;
            });
        }
    });
    Ok(door)
}

/// What is sent back.
struct Reply {
    status: &'static str,
    kind: &'static str,
    more: Vec<String>,
    body: Vec<u8>,
    /// A file to send in the body's place, and how long it is.
    file: Option<(tokio::fs::File, u64)>,
}

impl Reply {
    fn plain(status: &'static str) -> Self {
        let body = status.as_bytes().to_vec();
        Self { status, kind: "text/plain; charset=utf-8", more: Vec::new(), body, file: None }
    }

    /// A file on the host, for whoever asked: a picture as the kind of picture its name says,
    /// to be shown, and anything else to be saved under its own name.
    async fn file(path: PathBuf) -> Self {
        let opened = async {
            let file = tokio::fs::File::open(&path).await.ok()?;
            let about = file.metadata().await.ok().filter(std::fs::Metadata::is_file)?;
            Some((file, about.len()))
        };
        let Some(file) = opened.await else { return Self::plain("404 Not Found") };
        // A name is said in a header, where a quote or a line's end would say something else.
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let name: String = name.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
        let ending = path.extension().map(|ending| ending.to_string_lossy().to_lowercase()).unwrap_or_default();
        let picture = match ending.as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "gif" => Some("image/gif"),
            "webp" => Some("image/webp"),
            "heic" => Some("image/heic"),
            _ => None,
        };
        let how = if picture.is_some() { "inline" } else { "attachment" };
        Self {
            status: "200 OK",
            kind: picture.unwrap_or("application/octet-stream"),
            more: vec![format!("Content-Disposition: {how}; filename=\"{name}\"")],
            body: Vec::new(),
            file: Some(file),
        }
    }
}

/// `%41` and `+` as what they stand for.
fn unescaped(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut plain, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while at < bytes.len() {
        let hex = |byte: u8| (byte as char).to_digit(16);
        match (bytes[at], bytes.get(at + 1).copied().and_then(hex), bytes.get(at + 2).copied().and_then(hex)) {
            (b'%', Some(high), Some(low)) => {
                plain.push((high * 16 + low) as u8);
                at += 3;
            }
            (b'+', ..) => {
                plain.push(b' ');
                at += 1;
            }
            (byte, ..) => {
                plain.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&plain).into_owned()
}

fn asked(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, value)| (unescaped(name), unescaped(value)))
        .collect()
}

/// One request, checked and answered.
async fn answer(head: &[u8], served: &Served) -> Reply {
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut request = httparse::Request::new(&mut headers);
    let Ok(httparse::Status::Complete(_)) = request.parse(head) else { return Reply::plain("400 Bad Request") };
    let header = |name: &str| {
        request
            .headers
            .iter()
            .find(|header| header.name.eq_ignore_ascii_case(name))
            .and_then(|header| std::str::from_utf8(header.value).ok())
    };
    let here = format!("127.0.0.1:{}", served.port);
    if header("host") != Some(here.as_str()) {
        return Reply::plain("421 Misdirected Request");
    }
    if header("origin").is_some_and(|origin| origin != format!("http://{here}")) {
        return Reply::plain("403 Forbidden");
    }
    let (path, query) = request.path.unwrap_or("/").split_once('?').unwrap_or((request.path.unwrap_or("/"), ""));
    // Looking is a GET. What does something (`/api/do/…`) is a POST, which no link, picture or
    // address bar sends.
    if request.method != Some(if path.starts_with("/api/do/") { "POST" } else { "GET" }) {
        return Reply::plain("405 Method Not Allowed");
    }
    let cookie = format!("mayfly-{}", served.port);
    if let Some(key) = path.strip_prefix("/open/") {
        if !same(key, &served.key) {
            return Reply::plain("404 Not Found");
        }
        let kept = format!("Set-Cookie: {cookie}={}; Path=/; HttpOnly; SameSite=Strict", served.pass);
        return Reply { more: vec![kept, "Location: /".to_owned()], ..Reply::plain("303 See Other") };
    }
    if let Some((key, name)) = path.strip_prefix(GET).and_then(|rest| rest.strip_prefix('/')?.split_once('/')) {
        if !same(key, &served.key) {
            return Reply::plain("404 Not Found");
        }
        let (answers, named) = (served.answers.clone(), HashMap::from([("name".to_owned(), unescaped(name))]));
        let found = tokio::task::spawn_blocking(move || answers(GET, &named)).await.ok().flatten();
        return match found {
            Some(Told::File(file)) => Reply::file(file).await,
            _ => Reply::plain("404 Not Found"),
        };
    }
    let passes = header("cookie").is_some_and(|sent| {
        sent.split(';')
            .filter_map(|one| one.trim().split_once('='))
            .any(|(name, pass)| name == cookie && same(pass, &served.pass))
    });
    if !passes {
        return Reply::plain("403 Forbidden");
    }
    if path == "/" {
        let nonce = secret().unwrap_or_default();
        let rules = format!(
            "Content-Security-Policy: default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; \
             connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        );
        let page = served.page.replace("{{token}}", &served.token).replace("{{nonce}}", &nonce);
        return Reply {
            status: "200 OK",
            kind: "text/html; charset=utf-8",
            more: vec![rules],
            body: page.into_bytes(),
            file: None,
        };
    }
    if path.starts_with("/api/") {
        if !header("x-mayfly-token").is_some_and(|token| same(token, &served.token)) {
            return Reply::plain("403 Forbidden");
        }
        let (answers, path, query) = (served.answers.clone(), path.to_owned(), asked(query));
        let found = tokio::task::spawn_blocking(move || answers(&path, &query)).await.ok().flatten();
        return match found {
            Some(Told::Json(json)) => Reply {
                status: "200 OK",
                kind: "application/json; charset=utf-8",
                more: Vec::new(),
                body: json.into_bytes(),
                file: None,
            },
            _ => Reply::plain("404 Not Found"),
        };
    }
    Reply::plain("404 Not Found")
}

/// The head of a request, as far as its blank line. `None` if it is too long, or cut short.
async fn head_of(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut head = Vec::new();
    let mut chunk = [0_u8; 2048];
    while !head.windows(4).any(|end| end == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 || head.len() + read > HEAD {
            return None;
        }
        head.extend_from_slice(&chunk[..read]);
    }
    Some(head)
}

async fn serve(mut stream: TcpStream, served: &Served) -> std::io::Result<()> {
    // A connection has a while to say what it wants. What is sent back takes as long as it
    // takes: a file may be large, and the way to it slow.
    let Ok(Some(head)) = tokio::time::timeout(SLOW, head_of(&mut stream)).await else { return Ok(()) };
    let mut reply = answer(&head, served).await;
    let length = reply.file.as_ref().map_or(reply.body.len() as u64, |(_, length)| *length);
    let mut sent = format!(
        "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {length}\r\nConnection: close\r\nCache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: same-origin\r\n",
        reply.status, reply.kind,
    );
    for line in &reply.more {
        sent.push_str(line);
        sent.push_str("\r\n");
    }
    sent.push_str("\r\n");
    stream.write_all(sent.as_bytes()).await?;
    match reply.file.as_mut() {
        Some((file, _)) => drop(tokio::io::copy(file, &mut stream).await?),
        None => stream.write_all(&reply.body).await?,
    }
    stream.shutdown().await
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<script nonce=\"{{nonce}}\">const token = \"{{token}}\";</script>";

    /// One request, and all that came back.
    async fn get(port: u16, path: &str, headers: &[(&str, String)]) -> String {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let mut request = format!("GET {path} HTTP/1.1\r\n");
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    }

    fn status(reply: &str) -> &str {
        reply.lines().next().unwrap_or_default()
    }

    #[tokio::test]
    async fn a_page_is_reached_by_its_key_and_then_by_its_cookie_alone() {
        let answers: Answers = Arc::new(|path, asked| {
            let said = || format!("{{\"said\":\"{}\"}}", asked.get("q").cloned().unwrap_or_default());
            (path == "/api/echo").then(|| Told::Json(said()))
        });
        let door = open(PAGE, answers).unwrap();
        let port = door.port;
        let host = ("Host", format!("127.0.0.1:{port}"));
        // The key is exchanged for a cookie scripts cannot read, and leaves the address.
        let opened =
            get(port, door.address().split_once(&port.to_string()).unwrap().1, std::slice::from_ref(&host)).await;
        assert_eq!(status(&opened), "HTTP/1.1 303 See Other");
        assert!(opened.contains("\r\nLocation: /\r\n"), "{opened}");
        let kept = opened.lines().find_map(|line| line.strip_prefix("Set-Cookie: ")).unwrap();
        assert!(kept.ends_with("; Path=/; HttpOnly; SameSite=Strict"), "{kept}");
        let cookie = ("Cookie", kept.split(';').next().unwrap().to_owned());
        // The page, with what only it is told, and leave to load nothing from elsewhere.
        let page = get(port, "/", &[host.clone(), cookie.clone()]).await;
        assert_eq!(status(&page), "HTTP/1.1 200 OK");
        assert!(page.contains("default-src 'none'") && page.contains("connect-src 'self'"), "{page}");
        let token = page.split("const token = \"").nth(1).unwrap().split('"').next().unwrap().to_owned();
        assert_eq!(token.len(), 32);
        // Its questions need the cookie and the token both.
        let asked = [host.clone(), cookie.clone(), ("X-Mayfly-Token", token.clone())];
        let told = get(port, "/api/echo?q=high%20water+at+5", &asked).await;
        assert!(told.ends_with("{\"said\":\"high water at 5\"}"), "{told}");
        assert_eq!(status(&get(port, "/api/nothing", &asked).await), "HTTP/1.1 404 Not Found");
        // What does something is not done for a GET, with everything else in order.
        assert_eq!(status(&get(port, "/api/do/echo", &asked).await), "HTTP/1.1 405 Method Not Allowed");
        assert_eq!(status(&get(port, "/api/echo", &[host.clone(), cookie.clone()]).await), "HTTP/1.1 403 Forbidden");
        assert_eq!(
            status(&get(port, "/api/echo", &[host.clone(), ("X-Mayfly-Token", token)]).await),
            "HTTP/1.1 403 Forbidden"
        );
    }

    #[tokio::test]
    async fn anything_that_is_not_the_page_asking_is_turned_away() {
        let door = open(PAGE, Arc::new(|_, _| Some(Told::Json("{}".to_owned())))).unwrap();
        let port = door.port;
        let host = ("Host", format!("127.0.0.1:{port}"));
        // No cookie, a wrong key, a name that only points here, another origin, another method.
        assert_eq!(status(&get(port, "/", std::slice::from_ref(&host)).await), "HTTP/1.1 403 Forbidden");
        assert_eq!(
            status(&get(port, "/open/0123456789abcdef0123456789abcdef", std::slice::from_ref(&host)).await),
            "HTTP/1.1 404 Not Found"
        );
        let elsewhere = ("Host", format!("evil.example:{port}"));
        assert_eq!(status(&get(port, "/", &[elsewhere]).await), "HTTP/1.1 421 Misdirected Request");
        let from = ("Origin", "http://evil.example".to_owned());
        assert_eq!(
            status(&get(port, &format!("/open/{}", door.key), &[host.clone(), from]).await),
            "HTTP/1.1 403 Forbidden"
        );
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        assert_eq!(status(&reply), "HTTP/1.1 405 Method Not Allowed");
        // A cookie for another result's port opens nothing here.
        let other = ("Cookie", format!("mayfly-{}=0123456789abcdef0123456789abcdef", port + 1));
        assert_eq!(status(&get(port, "/", &[host, other]).await), "HTTP/1.1 403 Forbidden");
    }

    #[tokio::test]
    async fn a_file_is_fetched_by_the_doors_key_and_by_nothing_else() {
        let folder = std::env::temp_dir().join(format!("mf-router-files-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("tide tables.csv"), "day,high\nmon,04:12\n").unwrap();
        let from = folder.clone();
        let answers: Answers = Arc::new(move |path, asked| {
            let name = asked.get("name").filter(|name| path == GET && !name.contains('/'))?;
            Some(Told::File(from.join(name)))
        });
        let door = open("", answers).unwrap();
        let host = ("Host", format!("127.0.0.1:{}", door.port));
        let path = |name: &str| format!("{}{name}", door.files().split_once(&door.port.to_string()).unwrap().1);
        // Its name is escaped in the address, and said plainly in what comes back.
        let fetched = get(door.port, &path("tide%20tables.csv"), std::slice::from_ref(&host)).await;
        assert_eq!(status(&fetched), "HTTP/1.1 200 OK");
        assert!(fetched.contains("Content-Disposition: attachment; filename=\"tide tables.csv\"\r\n"), "{fetched}");
        assert!(fetched.ends_with("\r\n\r\nday,high\nmon,04:12\n"), "{fetched}");
        // No such file, a wrong key, and a name that is a way out of the folder.
        assert_eq!(
            status(&get(door.port, &path("nothing.csv"), std::slice::from_ref(&host)).await),
            "HTTP/1.1 404 Not Found"
        );
        let wrong = format!("{GET}/0123456789abcdef0123456789abcdef/tide%20tables.csv");
        assert_eq!(status(&get(door.port, &wrong, std::slice::from_ref(&host)).await), "HTTP/1.1 404 Not Found");
        assert_eq!(status(&get(door.port, &path("..%2Fsecret"), &[host]).await), "HTTP/1.1 404 Not Found");
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn what_comes_after_the_question_mark_is_read_as_written() {
        let asked = asked("turn=2&path=src%2Ftax%2Fround%20up.ts&odd=%zz&bare");
        assert_eq!(asked.get("turn").map(String::as_str), Some("2"));
        assert_eq!(asked.get("path").map(String::as_str), Some("src/tax/round up.ts"));
        assert_eq!(asked.get("odd").map(String::as_str), Some("%zz"));
        assert_eq!(asked.len(), 3);
    }
}
