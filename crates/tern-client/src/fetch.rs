use std::{
    io::{BufRead, BufReader, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    time::Duration,
};

const ANSWERS: Duration = Duration::from_secs(20);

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

pub fn asked_by(file: &tern_proto::HandedFile) -> String {
    if file.at.is_empty() { file.name.clone() } else { format!("{}/{}", file.at, file.name) }
}

pub fn address(from: &str, file: &tern_proto::HandedFile) -> String {
    format!("{from}{}", escaped(&asked_by(file)))
}

fn free(folder: &Path, name: &str) -> PathBuf {
    let name = Path::new(name).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let name = if name.is_empty() { "file".to_owned() } else { name };
    let (stem, ending) = match name.rsplit_once('.') {
        Some((stem, ending)) if !stem.is_empty() => (stem.to_owned(), format!(".{ending}")),
        _ => (name.clone(), String::new()),
    };
    (1..)
        .map(|n| if n == 1 { folder.join(&name) } else { folder.join(format!("{stem} ({n}){ending}")) })
        .find(|place| !place.exists())
        .expect("some number is free")
}

pub fn save(from: &str, name: &str, folder: &Path) -> Result<PathBuf, String> {
    let rest = from.strip_prefix("http://").ok_or("That is not where a host serves files.")?;
    let (at, path) = rest.split_once('/').ok_or("That is not where a host serves files.")?;
    let gone = |_| "The host could not be reached for that file.".to_owned();
    let mut stream = TcpStream::connect(at).map_err(gone)?;
    stream.set_read_timeout(Some(ANSWERS)).map_err(gone)?;
    let request = format!("GET /{path}{} HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\n\r\n", escaped(name));
    stream.write_all(request.as_bytes()).map_err(gone)?;
    let mut reply = BufReader::new(stream);
    let mut status = String::new();
    reply.read_line(&mut status).map_err(gone)?;
    if status.split_whitespace().nth(1) != Some("200") {
        return Err("The host no longer has that file.".to_owned());
    }
    let mut line = String::new();
    while reply.read_line(&mut line).map_err(gone)? > 2 {
        line.clear();
    }
    std::fs::create_dir_all(folder).map_err(|why| format!("{} could not be made: {why}.", folder.display()))?;
    let place = free(folder, name);
    let part = place.with_extension(format!(
        "{}part",
        place.extension().map(|ending| format!("{}.", ending.to_string_lossy())).unwrap_or_default()
    ));
    let written = (|| {
        let mut file = std::fs::File::create(&part)?;
        reply.get_ref().set_read_timeout(None)?;
        std::io::copy(&mut reply, &mut file)?;
        file.flush()?;
        std::fs::rename(&part, &place)
    })();
    if let Err(why) = written {
        let _ = std::fs::remove_file(&part);
        return Err(format!("{name} could not be saved: {why}."));
    }
    Ok(place)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_escaped_for_an_address() {
        assert_eq!(escaped("tide tables 2.txt"), "tide%20tables%202.txt");
        assert_eq!(escaped("a/b"), "a%2Fb");
    }

    #[test]
    fn a_second_file_of_one_name_is_saved_beside_the_first() {
        let folder = std::env::temp_dir().join(format!("mf-fetch-free-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(free(&folder, "setup.exe"), folder.join("setup.exe"));
        std::fs::write(folder.join("setup.exe"), "").unwrap();
        assert_eq!(free(&folder, "setup.exe"), folder.join("setup (2).exe"));
        std::fs::write(folder.join("setup (2).exe"), "").unwrap();
        assert_eq!(free(&folder, "setup.exe"), folder.join("setup (3).exe"));
        std::fs::write(folder.join("README"), "").unwrap();
        assert_eq!(free(&folder, "README"), folder.join("README (2)"));
        assert_eq!(free(&folder, "../../etc/passwd"), folder.join("passwd"));
        let _ = std::fs::remove_dir_all(&folder);
    }
}
