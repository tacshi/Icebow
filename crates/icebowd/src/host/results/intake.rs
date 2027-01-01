//! Files on their way to this host, each as one stream of bytes: the host is told of a file first, and
//! gives an address on its loopback that takes that file, once. Another computer reaches the address
//! over its link, as it does those that hand over results.

use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use icebow_proto::FileTaking;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Semaphore,
};

use crate::{
    attached::Coming,
    router::{Reply, head_of, secret},
};

const PUT: &str = "/put/";
const HEAD: Duration = Duration::from_secs(10);
/// How long an address waits for its file to begin.
const BEGINS: Duration = Duration::from_secs(60);
/// How long a file may send nothing before it is given up. However large it is, it may take as long
/// as it needs.
const STALLED: Duration = Duration::from_secs(60);
/// How often one who sends a file is told that it still comes. What it sent may be long on its way, so it
/// cannot know by itself.
const TELLS: Duration = Duration::from_secs(10);
const STILL_COMES: &[u8] = b"HTTP/1.1 102 Processing\r\n\r\n";
/// How long one whose file is not taken has to hear of it.
const LETS_PAST: Duration = Duration::from_secs(10);
const PART: usize = 256 * 1024;
const MOST_TOLD_OF: usize = 256;
const MOST_AT_ONCE: usize = 64;

struct Told {
    file: Coming,
    until: Instant,
}

type Waiting = Arc<Mutex<HashMap<String, Told>>>;

/// Takes files. It listens from the first one it is told of.
#[derive(Default)]
pub(super) struct Intake {
    door: Mutex<Option<Door>>,
}

struct Door {
    port: u16,
    waiting: Waiting,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Door {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Intake {
    /// Whether `port` is where files are taken.
    pub(super) fn serves(&self, port: u16) -> bool {
        held(&self.door).as_ref().is_some_and(|door| door.port == port)
    }

    /// Gives the address that takes the file `name`, of `bytes` bytes, to be kept in `home`.
    pub(super) fn expect(&self, home: &Path, name: &str, bytes: u64) -> Result<FileTaking> {
        let file = Coming::new(home, name, bytes)?;
        let mut door = held(&self.door);
        let door = match &mut *door {
            Some(door) => door,
            none => none.insert(Door::open()?),
        };
        let mut waiting = held(&door.waiting);
        waiting.retain(|_, told| told.until > Instant::now());
        if waiting.len() >= MOST_TOLD_OF {
            bail!("This computer is waiting for too many files already. Try again in a minute.")
        }
        let key = secret()?;
        let taking = FileTaking {
            id: file.id().to_owned(),
            path: file.path().to_string_lossy().into_owned(),
            to: format!("http://127.0.0.1:{}{PUT}{key}", door.port),
        };
        waiting.insert(key, Told { file, until: Instant::now() + BEGINS });
        Ok(taking)
    }
}

impl Door {
    fn open() -> Result<Self> {
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).context("the host could not open a port")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let listener = TcpListener::from_std(listener)?;
        let waiting = Waiting::default();
        let told = waiting.clone();
        let gate = Arc::new(Semaphore::new(MOST_AT_ONCE));
        let task = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    Ok((stream, _)) => {
                        // One too many is hung up on.
                        let Ok(permit) = gate.clone().try_acquire_owned() else { continue };
                        let told = told.clone();
                        tokio::spawn(async move {
                            let _permit = permit;
                            let _ = serve(stream, port, &told).await;
                        });
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        });
        Ok(Self { port, waiting, task })
    }
}

fn held<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

async fn serve(mut stream: TcpStream, port: u16, waiting: &Waiting) -> std::io::Result<()> {
    let Ok(Some(head)) = tokio::time::timeout(HEAD, head_of(&mut stream)).await else { return Ok(()) };
    let reply = match asked(&head, port, waiting) {
        Ok((file, begun)) => match keep(&mut stream, begun, &file).await {
            Ok(()) => Reply::plain("200 OK"),
            Err(why) => {
                file.forget();
                Reply::saying("500 Internal Server Error", &format!("It could not be kept: {why}."))
            }
        },
        Err(status) => Reply::plain(status),
    };
    reply.send(&mut stream).await?;
    // What it still sends is let past: with some of it unread, closing would take the reply back.
    let past = async { while stream.read(&mut [0; 16 * 1024]).await.is_ok_and(|read| read > 0) {} };
    let _ = tokio::time::timeout(LETS_PAST, past).await;
    Ok(())
}

/// The file that the request beginning with `head` brings, and the first of its bytes. From then on
/// its address takes no other.
fn asked<'a>(head: &'a [u8], port: u16, waiting: &Waiting) -> Result<(Coming, &'a [u8]), &'static str> {
    let mut headers = [httparse::EMPTY_HEADER; 48];
    let mut request = httparse::Request::new(&mut headers);
    let Ok(httparse::Status::Complete(end)) = request.parse(head) else { return Err("400 Bad Request") };
    let header = |name: &str| {
        let mut found = request.headers.iter().filter(|header| header.name.eq_ignore_ascii_case(name));
        let first = found.next().and_then(|header| std::str::from_utf8(header.value).ok());
        first.filter(|_| found.next().is_none())
    };
    if header("host") != Some(format!("127.0.0.1:{port}").as_str()) {
        return Err("421 Misdirected Request");
    }
    // Only a page sends one, and no page brings files here.
    if request.headers.iter().any(|header| header.name.eq_ignore_ascii_case("origin")) {
        return Err("403 Forbidden");
    }
    if request.method != Some("PUT") {
        return Err("405 Method Not Allowed");
    }
    let key = request.path.and_then(|path| path.strip_prefix(PUT)).ok_or("404 Not Found")?;
    let length = header("content-length").and_then(|length| length.parse::<u64>().ok()).ok_or("411 Length Required")?;
    let mut waiting = held(waiting);
    let told = waiting.get(key).filter(|told| told.until > Instant::now()).ok_or("404 Not Found")?;
    let begun = &head[end..];
    if told.file.bytes() != length || begun.len() as u64 > length {
        return Err("400 Bad Request");
    }
    waiting.remove(key).map(|told| (told.file, begun)).ok_or("404 Not Found")
}

/// Writes `file`, whose first bytes `begun` came already, as the rest of it comes, and tells now and
/// then that it does.
async fn keep(stream: &mut TcpStream, begun: &[u8], file: &Coming) -> std::io::Result<()> {
    let mut into = tokio::fs::File::from_std(file.create()?);
    into.write_all(begun).await?;
    let mut left = file.bytes() - begun.len() as u64;
    let mut part = vec![0; PART];
    let mut told: Option<Instant> = None;
    while left > 0 {
        if told.is_none_or(|told| told.elapsed() >= TELLS) {
            told = Some(Instant::now());
            stream.write_all(STILL_COMES).await?;
        }
        let most = usize::try_from(left).map_or(PART, |left| left.min(PART));
        let read = tokio::time::timeout(STALLED, stream.read(&mut part[..most]))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "nothing more came of it"))??;
        if read == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "it ended early"));
        }
        into.write_all(&part[..read]).await?;
        left -= read as u64;
    }
    into.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(name: &str) -> std::path::PathBuf {
        let home = std::env::temp_dir().join(format!("icebow-intake-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    async fn says(to: &str, head: &[(&str, &str)], body: &[u8]) -> String {
        let (at, path) = to.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut stream = TcpStream::connect(at).await.unwrap();
        let value =
            |name: &str, or: &str| head.iter().find(|(n, _)| *n == name).map_or(or.to_owned(), |h| h.1.to_owned());
        let mut request = format!("{} /{path} HTTP/1.1\r\nHost: {}\r\n", value("method", "PUT"), value("host", at));
        request.push_str(&format!("Content-Length: {}\r\n", value("length", &body.len().to_string())));
        if let Some((_, origin)) = head.iter().find(|(name, _)| *name == "origin") {
            request.push_str(&format!("Origin: {origin}\r\n"));
        }
        request.push_str("\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let _ = stream.write_all(body).await;
        let _ = stream.shutdown().await;
        let mut reply = String::new();
        let _ = stream.read_to_string(&mut reply).await;
        let last = reply.rsplit_once("HTTP/1.1 ").map_or("", |(_, last)| last);
        last.lines().next().unwrap_or_default().to_owned()
    }

    #[tokio::test]
    async fn a_file_is_taken_whole_at_its_address_and_only_once() {
        let (home, intake) = (home("whole"), Intake::default());
        assert!(!intake.serves(0));
        let body: Vec<u8> = (0..3 * PART + 17).map(|n| (n % 251) as u8).collect();
        let taking = intake.expect(&home, "tide tables.bin", body.len() as u64).unwrap();
        let port = taking.to.strip_prefix("http://127.0.0.1:").unwrap().split_once('/').unwrap().0;
        assert!(intake.serves(port.parse().unwrap()));
        assert_eq!(says(&taking.to, &[], &body).await, "200 OK");
        assert_eq!(std::fs::read(&taking.path).unwrap(), body);
        assert_eq!(crate::attached::kept_file(&home, &taking.id, "tide tables.bin").unwrap(), Path::new(&taking.path));
        assert_eq!(says(&taking.to, &[], &body).await, "404 Not Found", "its address took it already");

        let empty = intake.expect(&home, "empty.txt", 0).unwrap();
        assert_eq!(says(&empty.to, &[], b"").await, "200 OK");
        assert_eq!(std::fs::metadata(&empty.path).unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn one_who_sends_is_told_that_the_file_still_comes_and_one_too_many_is_hung_up_on() {
        let (home, intake) = (home("slow"), Intake::default());
        let taking = intake.expect(&home, "a.bin", 10).unwrap();
        let (at, path) = taking.to.strip_prefix("http://").unwrap().split_once('/').unwrap();
        let mut sends = TcpStream::connect(at).await.unwrap();
        let head = format!("PUT /{path} HTTP/1.1\r\nHost: {at}\r\nContent-Length: 10\r\n\r\n");
        sends.write_all(head.as_bytes()).await.unwrap();
        sends.write_all(b"four").await.unwrap();
        let mut heard = vec![0; STILL_COMES.len()];
        sends.read_exact(&mut heard).await.unwrap();
        assert_eq!(heard, STILL_COMES, "before it has the rest");

        let mut others = Vec::new();
        for _ in 1..MOST_AT_ONCE {
            others.push(TcpStream::connect(at).await.unwrap());
        }
        let mut more = TcpStream::connect(at).await.unwrap();
        assert!(!more.read(&mut [0]).await.is_ok_and(|read| read > 0));
        drop(others);
        sends.write_all(b" parts").await.unwrap();
        let mut reply = String::new();
        sends.read_to_string(&mut reply).await.unwrap();
        assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");
        assert_eq!(std::fs::read(&taking.path).unwrap(), b"four parts");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn a_file_that_ends_early_leaves_nothing_behind() {
        let (home, intake) = (home("early"), Intake::default());
        let taking = intake.expect(&home, "a.bin", 10).unwrap();
        assert!(!Path::new(&taking.path).parent().unwrap().exists(), "nothing is made before it begins");
        assert_eq!(says(&taking.to, &[("length", "10")], b"four").await, "500 Internal Server Error");
        assert!(!Path::new(&taking.path).parent().unwrap().exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[tokio::test]
    async fn anything_but_the_file_it_was_told_of_is_turned_away_and_the_file_still_comes() {
        let (home, intake) = (home("other"), Intake::default());
        let taking = intake.expect(&home, "a.txt", 3).unwrap();
        assert_eq!(says(&taking.to, &[("host", "evil.example")], b"abc").await, "421 Misdirected Request");
        assert_eq!(says(&taking.to, &[("origin", "http://evil.example")], b"abc").await, "403 Forbidden");
        assert_eq!(says(&taking.to, &[("method", "POST")], b"abc").await, "405 Method Not Allowed");
        assert_eq!(says(&taking.to, &[], b"abcd").await, "400 Bad Request", "another length");
        let wrong = format!("{}{}", taking.to.rsplit_once('/').unwrap().0, "/0123456789abcdef0123456789abcdef");
        assert_eq!(says(&wrong, &[], b"abc").await, "404 Not Found");
        assert_eq!(says(&taking.to, &[], b"abc").await, "200 OK");
        for name in ["../a.txt", "", "a/b.txt"] {
            assert!(intake.expect(&home, name, 3).is_err(), "{name}");
        }
        assert!(intake.expect(&home, "huge.bin", u64::MAX).unwrap_err().to_string().contains("2 GB"));
        let _ = std::fs::remove_dir_all(&home);
    }
}
