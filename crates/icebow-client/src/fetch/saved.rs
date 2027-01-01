//! Results of a host as files of this device's, and files of this device's handed to a host: over the
//! port of this device's own that leads there.

use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::Duration,
};

use web_time::Instant;

use super::escaped;

const ANSWERS: Duration = Duration::from_secs(20);
const TRANSFERS: Duration = Duration::from_secs(60);
const MAX_TRANSFER_WALL: Duration = Duration::from_secs(300);
const MAX_HEADER_LINE: usize = 8192;
const MAX_HEADERS: usize = 100;
const MAX_DOWNLOAD: u64 = 4 * 1024 * 1024 * 1024;
const HANDED_PART: usize = 256 * 1024;

fn destinations<'a>(folder: &'a Path, name: &str) -> impl Iterator<Item = PathBuf> + 'a {
    let name = Path::new(name).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let name = if name.is_empty() { "file".to_owned() } else { name };
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => (stem.to_owned(), format!(".{ending}")),
        _ => (name.clone(), String::new()),
    };
    (1..).map(move |n| if n == 1 { folder.join(&name) } else { folder.join(format!("{stem} ({n}){ending}")) })
}

/// A request to a host, at an address this device reaches it by.
struct Request<'a> {
    stream: TcpStream,
    at: &'a str,
    path: &'a str,
}

impl<'a> Request<'a> {
    /// Nothing when a host is not reached at `address`; an error when it does not answer there.
    fn to(address: &'a str) -> Option<io::Result<Self>> {
        let (at, path) = address.strip_prefix("http://")?.split_once('/')?;
        let addr: SocketAddr = at.parse().ok().filter(|addr: &SocketAddr| addr.ip().is_loopback())?;
        if path.bytes().any(|b| b <= b' ' || b == 0x7f) {
            return None;
        }
        let connected = TcpStream::connect_timeout(&addr, ANSWERS).and_then(|stream| {
            stream.set_read_timeout(Some(ANSWERS))?;
            stream.set_write_timeout(Some(ANSWERS))?;
            Ok(Self { stream, at, path })
        });
        Some(connected)
    }

    /// Asks for what is called `name` there, and gives the status and what comes after it.
    fn get(self, name: &str) -> io::Result<(u16, BufReader<TcpStream>)> {
        let Self { mut stream, at, path } = self;
        let request = format!("GET /{path}{name} HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes())?;
        answered(stream)
    }
}

/// The status a host answers with, and what comes after it.
fn answered(stream: TcpStream) -> io::Result<(u16, BufReader<TcpStream>)> {
    let mut reply = BufReader::new(stream);
    let status = read_line_capped(&mut reply)?;
    Ok((status.split_whitespace().nth(1).and_then(|code| code.parse().ok()).unwrap_or_default(), reply))
}

pub fn save(from: &str, name: &str, folder: &Path) -> Result<PathBuf, String> {
    let gone = |_| "The host could not be reached for that file.".to_owned();
    let request = Request::to(from).ok_or("That is not where a host serves files.")?.map_err(gone)?;
    let (status, mut reply) = request.get(&escaped(name)).map_err(gone)?;
    if status != 200 {
        return Err("The host no longer has that file.".to_owned());
    }
    let saved = |why: io::Error| format!("{name} could not be saved: {why}.");
    let length = length_of(&mut reply).map_err(saved)?;
    if length > MAX_DOWNLOAD {
        return Err(format!("{name} is too large to save."));
    }
    reply.get_ref().set_read_timeout(Some(TRANSFERS)).map_err(gone)?;
    keep(reply, length, folder, name).map_err(saved)
}

/// Hands the `bytes` bytes that `from` gives to the host, at the address `to` it takes them at.
/// `heard` is told how many went after each part, and ends it there by saying no.
pub(crate) fn hand(to: &str, from: &mut impl Read, bytes: u64, heard: &dyn Fn(u64) -> bool) -> Result<(), String> {
    const STOPPED: &str = "It was stopped.";
    let gone = |_| "The connection to the host was lost.".to_owned();
    let Request { mut stream, at, path } =
        Request::to(to).ok_or("That is not where a host takes files.")?.map_err(gone)?;
    stream.set_write_timeout(Some(TRANSFERS)).map_err(gone)?;
    stream.set_read_timeout(Some(TRANSFERS)).map_err(gone)?;
    let head = format!("PUT /{path} HTTP/1.1\r\nHost: {at}\r\nContent-Length: {bytes}\r\nConnection: close\r\n\r\n");
    stream.write_all(head.as_bytes()).map_err(gone)?;
    let (mut part, mut sent) = (vec![0_u8; HANDED_PART], 0);
    while sent < bytes {
        let most = usize::try_from(bytes - sent).map_or(HANDED_PART, |left| left.min(HANDED_PART));
        let read = from.read(&mut part[..most]).map_err(|why| format!("It could not be read: {why}."))?;
        if read == 0 {
            return Err("It changed while it was sent.".to_owned());
        }
        // The host answers before it has it all only to say why it takes no more.
        if stream.write_all(&part[..read]).is_err() || answers(&stream) {
            break;
        }
        sent += read as u64;
        if !heard(sent) {
            return Err(STOPPED.to_owned());
        }
    }
    let (status, mut reply) = answered(stream).map_err(gone)?;
    if status == 200 {
        return Ok(());
    }
    let length = length_of(&mut reply).map_err(gone)?.min(MAX_HEADER_LINE as u64);
    let mut why = String::new();
    reply.take(length).read_to_string(&mut why).map_err(gone)?;
    Err(why)
}

/// Whether the host said something already, or hung up.
fn answers(stream: &TcpStream) -> bool {
    let waits = stream.set_nonblocking(true).is_ok() && stream.peek(&mut [0]).is_err();
    stream.set_nonblocking(false).is_err() || !waits
}

/// Fetches up to `max_bytes` from a loopback `http://127.0.0.1:...` URL served by Icebow.
pub fn fetch_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let gone = |_| "The host could not be reached for that picture.".to_owned();
    let request = Request::to(url).ok_or("That picture is not served by an Icebow host.")?.map_err(gone)?;
    let (status, mut reply) = request.get("").map_err(gone)?;
    if status != 200 {
        return Err("The host no longer has that picture.".to_owned());
    }
    let length = length_of(&mut reply).map_err(|why| format!("That picture could not be read: {why}."))?;
    if length > max_bytes as u64 {
        return Err("That picture is too large to copy.".to_owned());
    }
    reply.get_ref().set_read_timeout(Some(TRANSFERS)).map_err(gone)?;
    let mut bytes = Vec::with_capacity((length as usize).min(64 * 1024));
    let mut limited = reply.take(length);
    let mut chunk = [0u8; 16 * 1024];
    let deadline = Instant::now() + MAX_TRANSFER_WALL;
    loop {
        if Instant::now() > deadline {
            return Err("That picture took too long to read.".to_owned());
        }
        let n = limited.read(&mut chunk).map_err(|why| format!("That picture could not be read: {why}."))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
    }
    if bytes.len() as u64 != length {
        return Err("That picture could not be read completely.".to_owned());
    }
    Ok(bytes)
}

fn read_line_capped(reply: &mut impl BufRead) -> io::Result<String> {
    let mut bytes = Vec::new();
    let read = reply.take(MAX_HEADER_LINE as u64 + 1).read_until(b'\n', &mut bytes)?;
    if read > MAX_HEADER_LINE {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "header line too long"));
    }
    String::from_utf8(bytes).map_err(|why| io::Error::new(io::ErrorKind::InvalidData, why))
}

fn length_of(reply: &mut impl BufRead) -> io::Result<u64> {
    let mut length = None;
    for _ in 0..MAX_HEADERS {
        let line = read_line_capped(reply)?;
        if line.is_empty() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "incomplete response headers"));
        }
        if line == "\r\n" || line == "\n" {
            return length.ok_or_else(|| io::Error::other("missing Content-Length"));
        }
        if let Some((header, value)) = line.split_once(':')
            && header.eq_ignore_ascii_case("Content-Length")
        {
            let bytes = value.trim().parse::<u64>().map_err(io::Error::other)?;
            if length.replace(bytes).is_some() {
                return Err(io::Error::other("duplicate Content-Length"));
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "too many response headers"))
}

fn keep(body: impl Read, length: u64, folder: &Path, name: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let mut part = tempfile::NamedTempFile::new_in(folder)?;
    let mut limited = body.take(length);
    let mut copied: u64 = 0;
    let mut chunk = [0u8; 32 * 1024];
    let deadline = Instant::now() + MAX_TRANSFER_WALL;
    loop {
        if Instant::now() > deadline {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "the transfer timed out"));
        }
        let n = limited.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        part.write_all(&chunk[..n])?;
        copied += n as u64;
    }
    if copied != length {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the transfer ended early"));
    }
    part.flush()?;
    for place in destinations(folder, name) {
        match part.persist_noclobber(&place) {
            Ok(_) => return Ok(place),
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => part = e.file,
            Err(e) => return Err(e.error),
        }
    }
    Err(io::Error::other("no available filename"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save_body(mut reply: &[u8], folder: &Path, name: &str) -> io::Result<PathBuf> {
        let length = length_of(&mut reply)?;
        keep(reply, length, folder, name)
    }

    #[test]
    fn saving_preserves_existing_files_and_uses_a_free_destination() {
        let folder = tempfile::tempdir().unwrap();
        let folder = folder.path();
        std::fs::write(folder.join("setup.exe.part"), b"keep").unwrap();
        let save = || save_body(b"Content-Length: 3\r\n\r\nabc", folder, "../../setup.exe").unwrap();
        let (first, second) = std::thread::scope(|scope| {
            let other = scope.spawn(save);
            (save(), other.join().unwrap())
        });
        assert_ne!(first, second);
        assert!(folder.join("setup.exe").is_file() && folder.join("setup (2).exe").is_file());
        for path in [first, second] {
            assert_eq!(std::fs::read(path).unwrap(), b"abc");
        }
        assert_eq!(std::fs::read(folder.join("setup.exe.part")).unwrap(), b"keep");
    }

    /// Hands `bytes` bytes to a host that answers with `says` once it has the head and `takes` more.
    fn handed(bytes: u64, takes: u64, says: &'static str) -> (Result<(), String>, u64) {
        let host = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let to = format!("http://{}/put/key", host.local_addr().unwrap());
        let serves = std::thread::spawn(move || {
            let mut heard = BufReader::new(host.accept().unwrap().0);
            while !read_line_capped(&mut heard).unwrap().trim().is_empty() {}
            assert_eq!(io::copy(&mut heard.by_ref().take(takes), &mut io::sink()).unwrap(), takes);
            heard.get_mut().write_all(says.as_bytes()).unwrap();
            let _ = io::copy(&mut heard, &mut io::sink());
        });
        let sent = std::cell::Cell::new(0);
        let heard = |now| {
            sent.set(now);
            true
        };
        let result = hand(&to, &mut io::repeat(7), bytes, &heard);
        serves.join().unwrap();
        (result, sent.get())
    }

    #[test]
    fn a_file_is_handed_whole_and_a_host_that_takes_no_more_is_heard_at_once() {
        let whole = 5 * HANDED_PART as u64 + 3;
        assert_eq!(handed(whole, whole, "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"), (Ok(()), whole));
        assert_eq!(handed(0, 0, "HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n"), (Ok(()), 0));
        let huge = 1 << 40;
        let full = "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 8\r\n\r\nNo room.";
        let (result, sent) = handed(huge, 1000, full);
        assert_eq!(result, Err("No room.".to_owned()));
        assert!(sent < huge);
    }

    #[test]
    fn a_short_transfer_leaves_no_file() {
        let folder = tempfile::tempdir().unwrap();
        let err = save_body(b"content-length: 8\r\n\r\nabc", folder.path(), "result.bin").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
    }
}
