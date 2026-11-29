//! What a person sends along with what they say: files, kept where a session's agent may read
//! them, and other sessions they point at, each told to the agent in a few lines
//! (`docs/agent-adapter.md`, "What goes along").

use std::{
    io::Write,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tern_proto::{Asker, HandedFile};

/// The most one attached file may be.
const MOST: u64 = 2 * 1024 * 1024 * 1024;
/// The most of another session's last words its card carries.
const LAST_WORDS: usize = 6000;

/// Where the files that go with what is said are kept, under the host's folder. An agent is
/// told it may read here when the agent's session opens.
pub(crate) fn folder(home: &Path) -> PathBuf {
    home.join("attached")
}

/// A new folder there, under a name nobody could guess, with that name.
fn fresh(home: &Path) -> Result<(String, PathBuf)> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the host could not make a name: {why}"))?;
    let id: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    let made = folder(home).join(&id);
    std::fs::create_dir_all(&made).with_context(|| format!("could not make {}", made.display()))?;
    Ok((id, made))
}

/// Whether `name` is a file's own name and nothing more: no folder before it, and not a way
/// up out of one.
fn plain(name: &str) -> bool {
    !name.is_empty() && Path::new(name).file_name().is_some_and(|only| only == name)
}

/// The files that go with what was said, as the paths a session's agent is given. One a device
/// sent ahead (`put`) is where it was put. From the host's own screen (`own`) a file anywhere
/// on the machine is copied in beside those, so that the agent may read it whatever folder it
/// works in and it stays as it was when it was attached; a folder is given where it is.
/// A device elsewhere can name only what it sent.
pub(crate) fn taken(home: &Path, files: &[String], own: bool) -> Result<Vec<PathBuf>> {
    let kept = folder(home);
    let kept = resolved(&kept).unwrap_or(kept);
    let take = |named: &String| {
        let gone = || format!("{named} is not there to attach.");
        // As the system resolves it: a path that climbs out of a folder is where it ends up.
        let path = resolved(named).with_context(gone)?;
        if path.starts_with(&kept) {
            return Ok(path);
        }
        if !own {
            bail!("A file is sent to the host before it is attached.")
        }
        if path.is_dir() {
            return Ok(path);
        }
        let name = path.file_name().with_context(gone)?;
        let copy = fresh(home)?.1.join(name);
        std::fs::copy(&path, &copy).with_context(|| format!("{named} could not be read to attach it."))?;
        Ok(copy)
    };
    files.iter().map(take).collect()
}

/// One part of a file a device sends ahead (`files.put`). The first part has no `id`: the
/// file gets a folder of its own, and `id` in the answer names it for the parts that follow.
/// `at` is how much of the file the device believes is here, so that a part sent twice is
/// not written twice. The answer says where the file is, and how much of it has arrived.
pub(crate) fn put(home: &Path, id: Option<&str>, name: &str, at: u64, data: &[u8]) -> Result<Value> {
    if !plain(name) {
        bail!("A file is attached by its own name, with no folder before it.")
    }
    let (id, into) = match id {
        None => fresh(home)?,
        Some(id) if id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
            (id.to_owned(), folder(home).join(id))
        }
        Some(_) => bail!("That is not a file this host began to take."),
    };
    if !into.is_dir() {
        bail!("That is not a file this host began to take.")
    }
    let path = into.join(name);
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    let here = file.metadata()?.len();
    if here != at {
        bail!("A part of {name} arrived out of its place. Attach it again.")
    }
    let now = here + data.len() as u64;
    if now > MOST {
        bail!("{name} is too large to attach: a file is 2 GB at most.")
    }
    file.write_all(data)?;
    Ok(json!({ "id": id, "path": path, "bytes": now }))
}

/// What was attached, as a session lists it for the devices that see it. A file the host keeps:
/// its name, how much it is, and the folder it is kept in here. A folder that was attached
/// where it is: its name and where that is, with nothing to fetch.
pub(crate) fn listed_file(home: &Path, file: &Path) -> Option<HandedFile> {
    if file.is_dir() {
        let name = file.file_name()?.to_string_lossy().into_owned();
        return Some(HandedFile { name, bytes: 0, at: String::new(), place: file.to_string_lossy().into_owned() });
    }
    let kept = folder(home);
    let within = file.strip_prefix(&kept).ok().or_else(|| file.strip_prefix(resolved(&kept).ok()?).ok())?;
    let mut parts = within.components();
    let (at, name) = (parts.next()?, parts.next()?);
    let bytes = std::fs::metadata(file).ok().filter(std::fs::Metadata::is_file)?.len();
    parts.next().is_none().then(|| HandedFile {
        name: name.as_os_str().to_string_lossy().into_owned(),
        bytes,
        at: at.as_os_str().to_string_lossy().into_owned(),
        place: String::new(),
    })
}

/// Where an attached file is here, from the folder and the name a device asks for it by:
/// only a folder this host made, and a file's own name in it.
pub(crate) fn kept_file(home: &Path, at: &str, name: &str) -> Option<PathBuf> {
    let made = at.len() == 16 && at.bytes().all(|byte| byte.is_ascii_hexdigit());
    (made && plain(name)).then(|| folder(home).join(at).join(name))
}

/// A path as a `file:` address, for an agent that is given a link to it.
pub(crate) fn address(path: &Path) -> String {
    let (machine, path) = place(&path.to_string_lossy());
    let mut address = format!("file://{machine}");
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b':' | b'-' | b'.' | b'_' | b'~' => {
                address.push(byte as char)
            }
            other => address.push_str(&format!("%{other:02X}")),
        }
    }
    address
}

/// Where a path is, as a `file:` address says it: the machine it is on, if it is another, and
/// the path there from `/`. On Windows `C:\a` is `/C:/a`, and `\\nas\share\a` is `/share/a`
/// on `nas`, with or without the `\\?\` a resolved path begins with.
fn place(written: &str) -> (String, String) {
    if !cfg!(windows) {
        return (String::new(), written.to_owned());
    }
    let written = match written.strip_prefix(r"\\?\UNC\") {
        Some(shared) => format!(r"\\{shared}"),
        None => written.strip_prefix(r"\\?\").unwrap_or(written).to_owned(),
    };
    let written = written.replace('\\', "/");
    if let Some(shared) = written.strip_prefix("//") {
        let (machine, there) = shared.split_once('/').unwrap_or((shared, ""));
        return (machine.to_owned(), format!("/{there}"));
    }
    let path = if written.starts_with('/') { written } else { format!("/{written}") };
    (String::new(), path)
}

/// A path as the system resolves it, as a person would write it: on Windows without the
/// `\\?\` that the system begins a resolved path with, where a path on a drive needs none.
fn resolved(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    let path = std::fs::canonicalize(path)?;
    if cfg!(windows)
        && let Some(plain) = path.to_str().and_then(|written| written.strip_prefix(r"\\?\"))
        && plain.as_bytes().get(1..3) == Some(b":\\")
        && plain.len() < 260
    {
        return Ok(PathBuf::from(plain));
    }
    Ok(path)
}

/// Names in a sentence: "a.png", "a.png and b.pdf", "a.png, b.pdf and c.txt".
pub(crate) fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The most of what another host said of a session that is passed on to an agent.
const BROUGHT: usize = 12_000;

/// What an agent is told of a session on another computer called `on`, from what that
/// computer's host said of it (`told`): the same lines, and that none of it is here.
pub(crate) fn elsewhere(told: &str, on: &str) -> String {
    let cut: String = told.chars().take(BROUGHT).collect();
    format!(
        "{}\nThat work is on another of their computers, {}: its folders are there, not on this one.",
        cut.trim_end(),
        on.trim()
    )
}

/// What an agent is told ahead of what another session's agent asked of it: that the words are
/// that agent's and not the person's, where it is, and how to answer it.
pub(crate) fn asked_by(asker: &Asker) -> String {
    let Asker { session, title, on, .. } = asker;
    let (title, on) = (title.trim(), on.trim());
    format!(
        "This comes from the agent of another piece of the person's work in Tern, not from the person: \
         \u{201c}{title}\u{201d}, session {} on {on}. Your last message of this turn is passed back to it. To tell it \
         something later, call message_session with session \"{}\" and computer \"{on}\".",
        session.0, session.0
    )
}

/// Another session of this host that the person pointed at, as much of it as its agent is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pointed {
    /// The request it began with, as the person wrote it.
    pub title: String,
    /// The folders it ran in.
    pub folders: Vec<PathBuf>,
    /// What the person went on to say in it, in order.
    pub more: Vec<String>,
    /// What its agent said when its last turn ended, in full.
    pub last: Option<String>,
    /// Its one sentence now, if it has not finished: it is running, waiting, or was stopped.
    pub unfinished: Option<String>,
}

impl Pointed {
    /// What the agent of the session that points at it is told, after what the person said.
    pub(crate) fn told(&self) -> String {
        let mut told = format!(
            "The person points at another piece of their work in Tern, which began with this request: \
             \u{201c}{}\u{201d}",
            self.title
        );
        if !self.more.is_empty() {
            let more: Vec<String> = self.more.iter().map(|said| format!("\u{201c}{said}\u{201d}")).collect();
            told.push_str(&format!("\nThey went on to say: {}", more.join("; ")));
        }
        let folders: Vec<String> = self.folders.iter().map(|folder| folder.display().to_string()).collect();
        if !folders.is_empty() {
            told.push_str(&format!("\nIt ran in: {}", folders.join(", ")));
        }
        if let Some(says) = &self.unfinished {
            told.push_str(&format!("\nIt has not finished. It says: {says}"));
        }
        if let Some(last) = &self.last {
            let cut: String = last.chars().take(LAST_WORDS).collect();
            let more = if cut.len() < last.len() { "\n[\u{2026} the rest is left out]" } else { "" };
            told.push_str(&format!("\nIts agent\u{2019}s last words were:\n\n{cut}{more}"));
        }
        told
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("mf-attached-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    #[test]
    fn a_file_arrives_in_parts_in_their_order() {
        let home = home("parts");
        let first = put(&home, None, "notes.txt", 0, b"Tides, ").unwrap();
        let id = first["id"].as_str().unwrap();
        let second = put(&home, Some(id), "notes.txt", 7, b"Whitby.").unwrap();
        assert_eq!(second["bytes"], 14);
        let path = PathBuf::from(second["path"].as_str().unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Tides, Whitby.");
        assert!(path.starts_with(folder(&home)));
        // A part sent twice is not written twice, and nothing is put anywhere else.
        let again = put(&home, Some(id), "notes.txt", 7, b"Whitby.").unwrap_err();
        assert!(again.to_string().contains("out of its place"), "{again}");
        for elsewhere in ["../notes.txt", "a/b.txt", "/etc/hosts", "..", ""] {
            assert!(put(&home, None, elsewhere, 0, b"").is_err(), "{elsewhere}");
        }
        assert!(put(&home, Some("../../somewhere"), "notes.txt", 0, b"").is_err());
        assert!(put(&home, Some("0123456789abcdef"), "notes.txt", 0, b"").is_err());
    }

    #[test]
    fn the_hosts_own_screen_attaches_a_copy_and_a_device_elsewhere_only_what_it_sent() {
        let home = home("taken");
        let desk = home.join("desk");
        std::fs::create_dir_all(desk.join("photos")).unwrap();
        std::fs::write(desk.join("shot one.png"), b"png").unwrap();
        let named = |path: &Path| path.to_string_lossy().into_owned();
        // From its own screen: a copy of a file, under its own name, and a folder where it is.
        let own = taken(&home, &[named(&desk.join("shot one.png")), named(&desk.join("photos"))], true).unwrap();
        assert!(own[0].starts_with(folder(&home)), "{:?}", own[0]);
        assert_eq!(own[0].file_name().unwrap(), "shot one.png");
        assert_eq!(std::fs::read(&own[0]).unwrap(), b"png");
        assert_eq!(own[1], resolved(desk.join("photos")).unwrap());
        // From elsewhere: what was sent ahead, and nothing else on the machine.
        let sent = put(&home, None, "from the phone.txt", 0, b"hello").unwrap();
        let sent = sent["path"].as_str().unwrap().to_owned();
        assert_eq!(taken(&home, std::slice::from_ref(&sent), false).unwrap().len(), 1);
        let refused = taken(&home, &[named(&desk.join("shot one.png"))], false).unwrap_err();
        assert_eq!(refused.to_string(), "A file is sent to the host before it is attached.");
        let climbs = format!("{}/../desk/shot one.png", folder(&home).display());
        assert!(taken(&home, &[climbs], false).is_err());
        let missing = taken(&home, &[named(&desk.join("gone.png"))], true).unwrap_err();
        assert!(missing.to_string().ends_with("gone.png is not there to attach."), "{missing}");
    }

    #[test]
    fn a_path_is_an_address_an_agent_can_follow() {
        assert_eq!(address(Path::new("/home/ada/shot one.png")), "file:///home/ada/shot%20one.png");
        assert_eq!(address(Path::new("/tmp/caf\u{e9}.txt")), "file:///tmp/caf%C3%A9.txt");
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_path_is_an_address_an_agent_can_follow() {
        assert_eq!(address(Path::new(r"C:\Users\ada\shot one.png")), "file:///C:/Users/ada/shot%20one.png");
        assert_eq!(address(Path::new(r"\\?\C:\Users\ada\notes.txt")), "file:///C:/Users/ada/notes.txt");
        assert_eq!(address(Path::new(r"\\nas\tides\week 1.csv")), "file://nas/tides/week%201.csv");
        assert_eq!(address(Path::new(r"\\?\UNC\nas\tides\week.csv")), "file://nas/tides/week.csv");
        // A path the system resolved is said without what it begins one with.
        let here = resolved(std::env::temp_dir()).unwrap();
        assert!(!here.to_string_lossy().starts_with(r"\\?\"), "{}", here.display());
    }

    #[test]
    fn names_read_as_a_sentence_would_list_them() {
        let names = |all: &[&str]| listed(&all.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>());
        assert_eq!(names(&["a.png"]), "a.png");
        assert_eq!(names(&["a.png", "b.pdf"]), "a.png and b.pdf");
        assert_eq!(names(&["a.png", "b.pdf", "c.txt"]), "a.png, b.pdf and c.txt");
    }

    #[test]
    fn a_session_pointed_at_is_told_in_a_few_lines() {
        let pointed = Pointed {
            title: "Build the Windows version".into(),
            folders: vec![PathBuf::from("/code/tide-tables")],
            more: vec!["And sign it".into()],
            last: Some("**Built.** The installer is in dist/.".into()),
            unfinished: None,
        };
        assert_eq!(
            pointed.told(),
            "The person points at another piece of their work in Tern, which began with this request: \
             \u{201c}Build the Windows version\u{201d}\nThey went on to say: \u{201c}And sign it\u{201d}\nIt ran in: \
             /code/tide-tables\nIts agent\u{2019}s last words were:\n\n**Built.** The installer is in dist/."
        );
        let running = Pointed { more: Vec::new(), last: None, unfinished: Some("Compiling".into()), ..pointed };
        assert!(running.told().ends_with("\nIt has not finished. It says: Compiling"));
    }
}
