use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const ANSWERS: Duration = Duration::from_secs(20);
const TRANSFERS: Duration = Duration::from_secs(60);
const MAX_TRANSFER_WALL: Duration = Duration::from_secs(300);
const MAX_HEADER_LINE: usize = 8192;
const MAX_HEADERS: usize = 100;
const MAX_DOWNLOAD: u64 = 4 * 1024 * 1024 * 1024;

fn escaped(name: &str) -> String {
    let mut escaped = String::with_capacity(name.len());
    for byte in name.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => escaped.push(byte as char),
            _ => escaped.push_str(&format!("%{byte:02X}")),
        }
    }
    escaped
}

pub fn asked_by(file: &icebow_proto::HandedFile) -> String {
    if file.at.is_empty() { file.name.clone() } else { format!("{}/{}", file.at, file.name) }
}

pub fn address(from: &str, file: &icebow_proto::HandedFile) -> String {
    format!("{from}{}", escaped(&asked_by(file)))
}

/// Builds a loopback URL for a linked/handed file under `from`, preserving `/` segment
/// separators so embedded viewers (such as PDF WebViews) see the real filename and extension.
pub fn file_url(from: &str, name: &str) -> Option<String> {
    let rest = from.strip_prefix("http://")?;
    let (at, path) = rest.split_once('/')?;
    let addr: SocketAddr = at.parse().ok()?;
    if !addr.ip().is_loopback() || path.bytes().any(|b| b <= b' ' || b == 0x7f) || name.is_empty() {
        return None;
    }
    let encoded: String = name.split('/').map(escaped).collect::<Vec<_>>().join("/");
    Some(format!("{from}{encoded}"))
}

fn destinations<'a>(folder: &'a Path, name: &str) -> impl Iterator<Item = PathBuf> + 'a {
    let name = Path::new(name).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let name = if name.is_empty() { "file".to_owned() } else { name };
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => (stem.to_owned(), format!(".{ending}")),
        _ => (name.clone(), String::new()),
    };
    (1..).map(move |n| if n == 1 { folder.join(&name) } else { folder.join(format!("{stem} ({n}){ending}")) })
}

pub fn save(from: &str, name: &str, folder: &Path) -> Result<PathBuf, String> {
    let rest = from.strip_prefix("http://").ok_or("That is not where a host serves files.")?;
    let (at, path) = rest.split_once('/').ok_or("That is not where a host serves files.")?;
    let addr: SocketAddr = at.parse().map_err(|_| "That is not where a host serves files.".to_owned())?;
    if !addr.ip().is_loopback() || path.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err("That is not where a host serves files.".to_owned());
    }
    let gone = |_| "The host could not be reached for that file.".to_owned();
    let mut stream = TcpStream::connect_timeout(&addr, ANSWERS).map_err(gone)?;
    stream.set_read_timeout(Some(ANSWERS)).map_err(gone)?;
    stream.set_write_timeout(Some(ANSWERS)).map_err(gone)?;
    let request = format!("GET /{path}{} HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\n\r\n", escaped(name));
    stream.write_all(request.as_bytes()).map_err(gone)?;
    let mut reply = BufReader::new(stream);
    let status = read_line_capped(&mut reply).map_err(gone)?;
    if status.split_whitespace().nth(1) != Some("200") {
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

/// Fetches up to `max_bytes` from a loopback `http://127.0.0.1:...` URL served by Icebow.
pub fn fetch_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let rest = url.strip_prefix("http://").ok_or("That picture is not served by an Icebow host.")?;
    let (at, path) = rest.split_once('/').ok_or("That picture is not served by an Icebow host.")?;
    let addr: SocketAddr = at.parse().map_err(|_| "That picture is not served by an Icebow host.".to_owned())?;
    if !addr.ip().is_loopback() || path.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err("That picture is not served by an Icebow host.".to_owned());
    }
    let gone = |_| "The host could not be reached for that picture.".to_owned();
    let mut stream = TcpStream::connect_timeout(&addr, ANSWERS).map_err(gone)?;
    stream.set_read_timeout(Some(ANSWERS)).map_err(gone)?;
    stream.set_write_timeout(Some(ANSWERS)).map_err(gone)?;
    let request = format!("GET /{path} HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).map_err(gone)?;
    let mut reply = BufReader::new(stream);
    let status = read_line_capped(&mut reply).map_err(gone)?;
    if status.split_whitespace().nth(1) != Some("200") {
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
    fn a_name_is_escaped_for_an_address() {
        assert_eq!(escaped("tide tables 2.txt"), "tide%20tables%202.txt");
        assert_eq!(escaped("a/b"), "a%2Fb");
    }

    #[test]
    fn file_url_preserves_path_segments_and_requires_loopback() {
        assert_eq!(
            file_url("http://127.0.0.1:43210/get/abcdef/", "linked/0123/Soflover A5.pdf").as_deref(),
            Some("http://127.0.0.1:43210/get/abcdef/linked/0123/Soflover%20A5.pdf")
        );
        assert_eq!(file_url("http://192.168.1.2:43210/get/abcdef/", "linked/0123/a.pdf"), None);
        assert_eq!(file_url("https://127.0.0.1:43210/get/abcdef/", "linked/0123/a.pdf"), None);
        assert_eq!(file_url("http://127.0.0.1:43210/get/abcdef/", ""), None);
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

    #[test]
    fn a_short_transfer_leaves_no_file() {
        let folder = tempfile::tempdir().unwrap();
        let err = save_body(b"content-length: 8\r\n\r\nabc", folder.path(), "result.bin").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0);
    }
}
