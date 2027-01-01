use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use anyhow::{Context, Result};
use tokio::{
    io::{AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const HEAD: usize = 16 * 1024;
const SLOW: Duration = Duration::from_secs(10);
/// How long one who asked for something may take none of it until it is given up.
const STALLED: Duration = Duration::from_secs(60);
/// How much of a file is read at once.
const PIECE: usize = 64 * 1024;
const MAX_CONNECTIONS: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Told {
    #[cfg_attr(not(test), allow(dead_code))]
    Json(String),
    File(PathBuf),
    /// A picture or a sound, by its media type and its bytes.
    Held(&'static str, Vec<u8>),
}

pub(crate) const GET: &str = "/get";

pub(crate) type Answers = Arc<dyn Fn(&str, &HashMap<String, String>) -> Option<Told> + Send + Sync>;

#[derive(Debug)]
pub(crate) struct Door {
    port: u16,
    key: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Door {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Door {
    pub(crate) fn port(&self) -> u16 {
        self.port
    }

    #[cfg(test)]
    pub(crate) fn address(&self) -> String {
        format!("http://127.0.0.1:{}/open/{}", self.port, self.key)
    }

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

/// The doors that are open, for [`handed`].
static OPEN: Mutex<Vec<Weak<Served>>> = Mutex::new(Vec::new());

pub(crate) fn secret() -> Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the host could not make a secret: {why}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Whether `given` is the secret `kept`, taking as long to tell however much of it is right.
pub(crate) fn same(given: &str, kept: &str) -> bool {
    given.len() == kept.len() && given.bytes().zip(kept.bytes()).fold(0, |differs, (a, b)| differs | (a ^ b)) == 0
}

pub(crate) fn open(page: &'static str, answers: Answers) -> Result<Door> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).context("the host could not open a port")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    let listener = TcpListener::from_std(listener)?;
    let served = Arc::new(Served { port, key: secret()?, pass: secret()?, token: secret()?, page, answers });
    {
        let mut open = OPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        open.retain(|door| door.strong_count() > 0);
        open.push(Arc::downgrade(&served));
    }
    let key = served.key.clone();
    let gate = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    let task = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, _)) => {
                    let Ok(permit) = gate.clone().try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let served = served.clone();
                    tokio::spawn(async move {
                        let _permit = permit;
                        let _ = serve(stream, &served).await;
                    });
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            }
        }
    });
    Ok(Door { port, key, task })
}

/// What the open door that `path` names (`<key>/<name>`, as after [`Door::files`]'s `/get/`) hands
/// over there, for one who comes by a door of the host's own rather than by its port.
pub(crate) async fn handed(path: &str) -> Reply {
    let Some((key, name)) = path.split_once('/') else { return Reply::plain("404 Not Found") };
    let door = {
        let open = OPEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        open.iter().filter_map(Weak::upgrade).find(|door| same(key, &door.key))
    };
    match door {
        Some(door) => door.hand(name, false).await,
        None => Reply::plain("404 Not Found"),
    }
}

impl Served {
    async fn hand(&self, name: &str, head_only: bool) -> Reply {
        let (answers, named) = (self.answers.clone(), HashMap::from([("name".to_owned(), unescaped(name, false))]));
        let found = tokio::task::spawn_blocking(move || answers(GET, &named)).await.ok().flatten();
        let reply = match found {
            Some(Told::File(file)) => Reply::file(file).await,
            // An SVG opened as a page of its own runs nothing.
            Some(Told::Held(kind, body)) => {
                Reply::of(kind, body, vec!["Content-Security-Policy: default-src 'none'; sandbox".to_owned()])
            }
            _ => Reply::plain("404 Not Found"),
        };
        Reply { head_only, ..reply }
    }
}

pub(crate) struct Reply {
    status: &'static str,
    kind: &'static str,
    keeps: &'static str,
    /// Which pages may load it.
    loads: &'static str,
    more: Vec<String>,
    body: Vec<u8>,
    file: Option<(tokio::fs::File, u64)>,
    head_only: bool,
}

impl Reply {
    pub(crate) fn plain(status: &'static str) -> Self {
        Self::saying(status, status)
    }

    /// `says`, for a person to read, with a `status` of its own.
    pub(crate) fn saying(status: &'static str, says: &str) -> Self {
        Self { status, ..Self::of("text/plain; charset=utf-8", says.as_bytes().to_vec(), Vec::new()) }
    }

    /// `body`, of the media type `kind`, with the header lines `more`.
    pub(crate) fn of(kind: &'static str, body: Vec<u8>, more: Vec<String>) -> Self {
        Self {
            status: "200 OK",
            kind,
            keeps: "no-store",
            loads: "same-origin",
            more,
            body,
            file: None,
            head_only: false,
        }
    }

    /// Lets a browser keep it as `Cache-Control` says; it keeps nothing otherwise.
    pub(crate) fn kept(self, keeps: &'static str) -> Self {
        Self { keeps, ..self }
    }

    /// Only what is said of it, for one who asks by `HEAD` what there is and not for it.
    pub(crate) fn told_only(self) -> Self {
        Self { head_only: true, ..self }
    }

    /// Only the part of it that a browser asks for with `Range: {range}`: Safari plays no sound from
    /// one who cannot do that. A range it cannot read, or a file, is answered in full.
    pub(crate) fn part(mut self, range: &str) -> Self {
        let whole = self.body.len();
        let asked = range.trim().strip_prefix("bytes=").and_then(|range| range.split_once('-'));
        let Some((from, to)) = asked.filter(|_| self.status == "200 OK" && self.file.is_none()) else { return self };
        let (from, to) = match (from.trim().parse::<usize>(), to.trim().parse::<usize>()) {
            (Ok(from), Ok(to)) if from <= to => (from, to.saturating_add(1).min(whole)),
            (Ok(from), Err(_)) if to.trim().is_empty() => (from, whole),
            (Err(_), Ok(last)) if from.trim().is_empty() => (whole.saturating_sub(last), whole),
            _ => return self,
        };
        if from >= to {
            let mut none = Self::plain("416 Range Not Satisfiable");
            none.more.push(format!("Content-Range: bytes */{whole}"));
            return none;
        }
        self.body = self.body[from..to].to_vec();
        self.status = "206 Partial Content";
        self.more.push(format!("Content-Range: bytes {from}-{}/{whole}", to - 1));
        self
    }

    /// Lets a page kept apart in a sandbox load it too, which counts as of no site.
    pub(crate) fn for_frames(self) -> Self {
        Self { loads: "cross-origin", ..self }
    }

    async fn file(path: PathBuf) -> Self {
        let open_path = path.clone();
        let opened = tokio::task::spawn_blocking(move || -> Option<(tokio::fs::File, u64)> {
            let mut opts = std::fs::OpenOptions::new();
            opts.read(true);
            #[cfg(any(
                target_os = "macos",
                target_os = "ios",
                target_os = "freebsd",
                target_os = "openbsd",
                target_os = "netbsd"
            ))]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.custom_flags(0x0100); // O_NOFOLLOW on BSD / Darwin
            }
            #[cfg(any(target_os = "linux", target_os = "android"))]
            {
                use std::os::unix::fs::OpenOptionsExt;
                #[cfg(any(target_arch = "aarch64", target_arch = "arm"))]
                opts.custom_flags(0o100000); // O_NOFOLLOW on ARM / AArch64 Linux
                #[cfg(any(target_arch = "x86_64", target_arch = "x86", target_arch = "riscv64"))]
                opts.custom_flags(0o400000); // O_NOFOLLOW on x86 / RISC-V Linux
            }
            if !std::fs::symlink_metadata(&open_path).ok().is_some_and(|m| m.is_file()) {
                return None;
            }
            let std_file = opts.open(&open_path).ok()?;
            let meta = std_file.metadata().ok().filter(std::fs::Metadata::is_file)?;
            Some((tokio::fs::File::from_std(std_file), meta.len()))
        })
        .await
        .ok()
        .flatten();
        let Some(file) = opened else { return Self::plain("404 Not Found") };
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let name: String = name.chars().filter(|c| !c.is_control() && *c != '"' && *c != '\\').collect();
        let ending = path.extension().map(|ending| ending.to_string_lossy().to_lowercase()).unwrap_or_default();
        let inline_kind = match ending.as_str() {
            "png" => Some("image/png"),
            "jpg" | "jpeg" => Some("image/jpeg"),
            "gif" => Some("image/gif"),
            "webp" => Some("image/webp"),
            "heic" => Some("image/heic"),
            "pdf" => Some("application/pdf"),
            _ => None,
        };
        let how = if inline_kind.is_some() { "inline" } else { "attachment" };
        let more = vec![format!("Content-Disposition: {how}; filename=\"{name}\"")];
        Self { file: Some(file), ..Self::of(inline_kind.unwrap_or("application/octet-stream"), Vec::new(), more) }
    }
}

fn unescaped(text: &str, plus_as_space: bool) -> String {
    let bytes = text.as_bytes();
    let (mut plain, mut at) = (Vec::with_capacity(bytes.len()), 0);
    while at < bytes.len() {
        let hex = |byte: u8| (byte as char).to_digit(16);
        match (bytes[at], bytes.get(at + 1).copied().and_then(hex), bytes.get(at + 2).copied().and_then(hex)) {
            (b'%', Some(high), Some(low)) => {
                plain.push((high * 16 + low) as u8);
                at += 3;
            }
            (b'+', ..) if plus_as_space => {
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
        .map(|(name, value)| (unescaped(name, true), unescaped(value, true)))
        .collect()
}

async fn answer(head: &[u8], served: &Served) -> Reply {
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut request = httparse::Request::new(&mut headers);
    let Ok(httparse::Status::Complete(_)) = request.parse(head) else { return Reply::plain("400 Bad Request") };
    let count = |name: &str| request.headers.iter().filter(|header| header.name.eq_ignore_ascii_case(name)).count();
    if count("host") != 1 || count("origin") > 1 {
        return Reply::plain("400 Bad Request");
    }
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
    let is_get_file = path.starts_with(GET) && path.as_bytes().get(GET.len()) == Some(&b'/');
    let is_head = request.method == Some("HEAD") && is_get_file;
    let method_ok = if path.starts_with("/api/do/") {
        request.method == Some("POST")
    } else if is_get_file {
        matches!(request.method, Some("GET" | "HEAD"))
    } else {
        request.method == Some("GET")
    };
    if !method_ok {
        return Reply::plain("405 Method Not Allowed");
    }
    let cookie = format!("icebow-{}", served.port);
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
        return served.hand(name, is_head).await;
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
        let Ok(nonce) = secret() else { return Reply::plain("500 Internal Server Error") };
        let rules = format!(
            "Content-Security-Policy: default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; \
             connect-src 'self'; img-src data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"
        );
        let page = served.page.replace("{{token}}", &served.token).replace("{{nonce}}", &nonce);
        return Reply::of("text/html; charset=utf-8", page.into_bytes(), vec![rules]);
    }
    if path.starts_with("/api/") {
        if !header("x-icebow-token").is_some_and(|token| same(token, &served.token)) {
            return Reply::plain("403 Forbidden");
        }
        let (answers, path, query) = (served.answers.clone(), path.to_owned(), asked(query));
        let found = tokio::task::spawn_blocking(move || answers(&path, &query)).await.ok().flatten();
        return match found {
            Some(Told::Json(json)) => Reply::of("application/json; charset=utf-8", json.into_bytes(), Vec::new()),
            _ => Reply::plain("404 Not Found"),
        };
    }
    Reply::plain("404 Not Found")
}

/// The head of the request that `stream` begins with, unless it is too long or never ends.
pub(crate) async fn head_of(stream: &mut TcpStream) -> Option<Vec<u8>> {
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
    let Ok(Some(head)) = tokio::time::timeout(SLOW, head_of(&mut stream)).await else { return Ok(()) };
    answer(&head, served).await.send(&mut stream).await
}

impl Reply {
    #[cfg(test)]
    pub(crate) fn status(&self) -> &str {
        self.status
    }

    pub(crate) async fn send(self, stream: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<()> {
        let mut reply = self;
        let length = reply.file.as_ref().map_or(reply.body.len() as u64, |(_, length)| *length);
        let mut sent = format!(
            "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {length}\r\nConnection: close\r\nCache-Control: {}\r\n\
         X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nCross-Origin-Resource-Policy: {}\r\n",
            reply.status, reply.kind, reply.keeps, reply.loads,
        );
        for line in &reply.more {
            sent.push_str(line);
            sent.push_str("\r\n");
        }
        sent.push_str("\r\n");
        put(stream, sent.as_bytes()).await?;
        if !reply.head_only {
            match reply.file.as_mut() {
                Some((file, length)) => {
                    let (mut limited, mut piece) = (file.take(*length), vec![0; PIECE]);
                    loop {
                        match limited.read(&mut piece).await? {
                            0 => break,
                            read => put(stream, &piece[..read]).await?,
                        }
                    }
                }
                None => put(stream, &reply.body).await?,
            }
        }
        tokio::time::timeout(STALLED, stream.shutdown()).await?
    }
}

/// Writes `bytes`, however long that takes, as long as some of it is taken now and then.
async fn put(stream: &mut (impl AsyncWrite + Unpin), mut bytes: &[u8]) -> std::io::Result<()> {
    while !bytes.is_empty() {
        match tokio::time::timeout(STALLED, stream.write(bytes)).await?? {
            0 => return Err(std::io::ErrorKind::WriteZero.into()),
            taken => bytes = &bytes[taken..],
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "<script nonce=\"{{nonce}}\">const token = \"{{token}}\";</script>";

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
        let opened =
            get(port, door.address().split_once(&port.to_string()).unwrap().1, std::slice::from_ref(&host)).await;
        assert_eq!(status(&opened), "HTTP/1.1 303 See Other");
        assert!(opened.contains("\r\nLocation: /\r\n"), "{opened}");
        let kept = opened.lines().find_map(|line| line.strip_prefix("Set-Cookie: ")).unwrap();
        assert!(kept.ends_with("; Path=/; HttpOnly; SameSite=Strict"), "{kept}");
        let cookie = ("Cookie", kept.split(';').next().unwrap().to_owned());
        let page = get(port, "/", &[host.clone(), cookie.clone()]).await;
        assert_eq!(status(&page), "HTTP/1.1 200 OK");
        assert!(page.contains("default-src 'none'") && page.contains("connect-src 'self'"), "{page}");
        let token = page.split("const token = \"").nth(1).unwrap().split('"').next().unwrap().to_owned();
        assert_eq!(token.len(), 32);
        let asked = [host.clone(), cookie.clone(), ("X-Icebow-Token", token.clone())];
        let told = get(port, "/api/echo?q=high%20water+at+5", &asked).await;
        assert!(told.ends_with("{\"said\":\"high water at 5\"}"), "{told}");
        assert_eq!(status(&get(port, "/api/nothing", &asked).await), "HTTP/1.1 404 Not Found");
        assert_eq!(status(&get(port, "/api/do/echo", &asked).await), "HTTP/1.1 405 Method Not Allowed");
        assert_eq!(status(&get(port, "/api/echo", &[host.clone(), cookie.clone()]).await), "HTTP/1.1 403 Forbidden");
        assert_eq!(
            status(&get(port, "/api/echo", &[host.clone(), ("X-Icebow-Token", token)]).await),
            "HTTP/1.1 403 Forbidden"
        );
    }

    #[tokio::test]
    async fn anything_that_is_not_the_page_asking_is_turned_away() {
        let door = open(PAGE, Arc::new(|_, _| Some(Told::Json("{}".to_owned())))).unwrap();
        let port = door.port;
        let host = ("Host", format!("127.0.0.1:{port}"));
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
        let other = ("Cookie", format!("icebow-{}=0123456789abcdef0123456789abcdef", port + 1));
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
        let fetched = get(door.port, &path("tide%20tables.csv"), std::slice::from_ref(&host)).await;
        assert_eq!(status(&fetched), "HTTP/1.1 200 OK");
        assert!(fetched.contains("Content-Disposition: attachment; filename=\"tide tables.csv\"\r\n"), "{fetched}");
        assert!(fetched.ends_with("\r\n\r\nday,high\nmon,04:12\n"), "{fetched}");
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
    fn a_part_of_what_is_held_is_given_as_a_browser_asks_for_it() {
        let part = |range: &str| {
            let given = Reply::of("audio/mpeg", b"0123456789".to_vec(), Vec::new()).part(range);
            (given.status, given.more.concat(), String::from_utf8(given.body).unwrap())
        };
        let some = |range: &str, body: &str| {
            ("206 Partial Content", format!("Content-Range: bytes {range}/10"), body.to_owned())
        };
        assert_eq!(part("bytes=0-1"), some("0-1", "01"));
        assert_eq!(part("bytes=4-"), some("4-9", "456789"));
        assert_eq!(part("bytes=8-99"), some("8-9", "89"));
        assert_eq!(part("bytes=-3"), some("7-9", "789"));
        assert_eq!(part("bytes=-99"), some("0-9", "0123456789"));
        for outside in ["bytes=10-", "bytes=-0"] {
            let (status, more, _) = part(outside);
            assert_eq!((status, more.as_str()), ("416 Range Not Satisfiable", "Content-Range: bytes */10"));
        }
        for unread in ["bytes=0-1,4-5", "bytes=5-2", "bytes=a-b", "bytes=-", "lines=0-1"] {
            assert_eq!(part(unread), ("200 OK", String::new(), "0123456789".to_owned()), "{unread}");
        }
        assert_eq!(Reply::plain("404 Not Found").part("bytes=0-1").status, "404 Not Found");
    }

    #[tokio::test]
    async fn pdf_files_are_served_inline_and_support_head() {
        let folder = std::env::temp_dir().join(format!("mf-router-pdf-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let bytes = b"%PDF-1.4\n%%EOF\n";
        std::fs::write(folder.join("Soflover A5.pdf"), bytes).unwrap();
        let from = folder.clone();
        let answers: Answers = Arc::new(move |path, asked| {
            let name = asked.get("name").filter(|name| path == GET && !name.contains('/'))?;
            Some(Told::File(from.join(name)))
        });
        let door = open("", answers).unwrap();
        let host = ("Host", format!("127.0.0.1:{}", door.port));
        let req_path = format!("{}Soflover%20A5.pdf", door.files().split_once(&door.port.to_string()).unwrap().1);
        let fetched = get(door.port, &req_path, std::slice::from_ref(&host)).await;
        assert_eq!(status(&fetched), "HTTP/1.1 200 OK");
        assert!(fetched.contains("Content-Type: application/pdf\r\n"), "{fetched}");
        assert!(fetched.contains("Content-Disposition: inline; filename=\"Soflover A5.pdf\"\r\n"), "{fetched}");
        assert!(fetched.ends_with("\r\n\r\n%PDF-1.4\n%%EOF\n"), "{fetched}");

        let mut stream = TcpStream::connect(("127.0.0.1", door.port)).await.unwrap();
        let head_req = format!("HEAD {req_path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n", door.port);
        stream.write_all(head_req.as_bytes()).await.unwrap();
        let mut head_reply = String::new();
        stream.read_to_string(&mut head_reply).await.unwrap();
        assert_eq!(status(&head_reply), "HTTP/1.1 200 OK");
        assert!(head_reply.contains("Content-Type: application/pdf\r\n"), "{head_reply}");
        assert!(head_reply.contains(&format!("Content-Length: {}\r\n", bytes.len())), "{head_reply}");
        assert!(head_reply.ends_with("\r\n\r\n"), "HEAD must not send body: {head_reply}");

        let _ = std::fs::remove_dir_all(&folder);
    }

    /// How much of what `reply` holds comes to one that takes 64 bytes at a time, `every` so often.
    async fn taken(reply: Reply, every: Duration) -> usize {
        let (mut near, mut far) = tokio::io::duplex(64);
        let sending = async move {
            let _ = reply.send(&mut near).await;
        };
        let taking = async {
            let (mut taken, mut some) = (Vec::new(), [0; 64]);
            loop {
                tokio::time::sleep(every).await;
                match far.read(&mut some).await.unwrap() {
                    0 => break,
                    read => taken.extend_from_slice(&some[..read]),
                }
            }
            taken.windows(4).position(|end| end == b"\r\n\r\n").map_or(0, |head| taken.len() - head - 4)
        };
        tokio::join!(sending, taking).1
    }

    #[tokio::test(start_paused = true)]
    async fn a_long_download_goes_on_for_as_long_as_some_of_it_is_taken() {
        let folder = std::env::temp_dir().join(format!("mf-router-slow-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("long.bin"), vec![7; 4096]).unwrap();
        let file = async || {
            let file = tokio::fs::File::open(folder.join("long.bin")).await.unwrap();
            Reply { file: Some((file, 4096)), ..Reply::of("application/octet-stream", Vec::new(), Vec::new()) }
        };
        let held = || Reply::of("application/octet-stream", vec![7; 4096], Vec::new());

        // Longer than five minutes in all.
        let slowly = Duration::from_secs(20);
        assert_eq!(taken(file().await, slowly).await, 4096);
        assert_eq!(taken(held(), slowly).await, 4096);

        // One that takes no more of it does not hold it for ever.
        for stuck in [file().await, held()] {
            let began = tokio::time::Instant::now();
            let (mut near, far) = tokio::io::duplex(64);
            assert!(stuck.send(&mut near).await.is_err(), "it is given up");
            assert!(began.elapsed() <= Duration::from_secs(120), "{:?}", began.elapsed());
            drop(far);
        }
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
