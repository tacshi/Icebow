use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{Asker, HandedFile, Item, Quote, SessionId};
use serde_json::{Value, json};

const MOST: u64 = 2 * 1024 * 1024 * 1024;
const SHOWN: &str = "shown";
const LAST_WORDS: usize = 6000;

pub(crate) fn valid_session(session: &SessionId) -> bool {
    session.is_valid()
}

fn put_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

pub(crate) fn folder(home: &Path) -> PathBuf {
    home.join("attached")
}

fn fresh_id() -> Result<String> {
    let mut bytes = [0_u8; 8];
    getrandom::fill(&mut bytes).map_err(|why| anyhow::anyhow!("the host could not make a name: {why}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn fresh(home: &Path) -> Result<(String, PathBuf)> {
    let id = fresh_id()?;
    let made = folder(home).join(&id);
    std::fs::create_dir_all(&made).with_context(|| format!("could not make {}", made.display()))?;
    Ok((id, made))
}

fn plain(name: &str) -> bool {
    !name.is_empty() && Path::new(name).file_name().is_some_and(|only| only == name)
}

pub(crate) fn taken(home: &Path, files: &[String], own: bool) -> Result<Vec<PathBuf>> {
    let kept = folder(home);
    let kept = resolved(&kept).unwrap_or(kept);
    let take = |named: &String| {
        let gone = || format!("{named} is not there to attach.");
        let path = resolved(named).with_context(gone)?;
        if path.starts_with(&kept) && path != kept && path.is_file() {
            return Ok(path);
        }
        if !own {
            bail!("A file is sent to the host before it is attached.")
        }
        if path.is_dir() {
            return Ok(path);
        }
        let meta = std::fs::metadata(&path).with_context(gone)?;
        if meta.len() > MOST {
            let name = path.file_name().map_or_else(|| named.as_str().into(), |n| n.to_string_lossy());
            bail!("{name} is too large to attach: a file is 2 GB at most.");
        }
        let name = path.file_name().with_context(gone)?;
        let copy = fresh(home)?.1.join(name);
        std::fs::copy(&path, &copy).with_context(|| format!("{named} could not be read to attach it."))?;
        Ok(copy)
    };
    files.iter().map(take).collect()
}

/// Stages host-local file or folder paths explicitly selected by a paired device from this host's
/// filesystem (zero upload). Regular files are copied into `~/.icebow/attached/<id>/<name>` under
/// the 2 GB cap; directories are kept by reference just like local host attachments.
pub(crate) fn taken_host(home: &Path, files: &[String]) -> Result<Vec<PathBuf>> {
    for named in files {
        if !Path::new(named).is_absolute() {
            bail!("{named} is not a full path on this host.");
        }
    }
    taken(home, files, true)
}

/// Whether `id` could name the folder of a file kept here.
fn is_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// The parts of `text` that could name such a folder.
pub(crate) fn ids_in(text: &str) -> impl Iterator<Item = &str> {
    text.split(|letter: char| !letter.is_ascii_hexdigit()).filter(|part| is_id(part))
}

/// Whether `file` is one that a host can be given: it can be read, and is not too large.
pub(crate) fn can_put(file: &Path) -> bool {
    let about = std::fs::File::open(file).and_then(|file| file.metadata());
    about.is_ok_and(|about| about.is_file() && about.len() <= MOST)
}

pub(crate) fn put(home: &Path, id: Option<&str>, name: &str, at: u64, data: &[u8]) -> Result<Value> {
    if !plain(name) {
        bail!("A file is attached by its own name, with no folder before it.")
    }
    let _guard = put_lock().lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (id, into) = match id {
        None => fresh(home)?,
        Some(id) if is_id(id) => (id.to_owned(), folder(home).join(id)),
        Some(_) => bail!("That is not a file this host began to take."),
    };
    if !std::fs::symlink_metadata(&into).is_ok_and(|meta| meta.is_dir()) {
        bail!("That is not a file this host began to take.")
    }
    let path = into.join(name);
    if let Ok(meta) = std::fs::symlink_metadata(&path)
        && !meta.is_file()
    {
        bail!("That is not a file this host can attach.")
    }
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    let here = file.metadata()?.len();
    if here != at {
        bail!("A part of {name} arrived out of its place. Attach it again.")
    }
    let Some(now) = here.checked_add(data.len() as u64).filter(|&now| now <= MOST) else {
        bail!("{name} is too large to attach: a file is 2 GB at most.")
    };
    file.write_all(data)?;
    Ok(json!({ "id": id, "path": path, "bytes": now }))
}

/// A file this host was told of, to be kept like those of [`put`] once it comes.
pub(crate) struct Coming {
    id: String,
    name: String,
    path: PathBuf,
    bytes: u64,
}

impl Coming {
    pub(crate) fn new(home: &Path, name: &str, bytes: u64) -> Result<Self> {
        if !plain(name) {
            bail!("A file is attached by its own name, with no folder before it.")
        }
        if bytes > MOST {
            bail!("{name} is too large to attach: a file is 2 GB at most.")
        }
        let id = fresh_id()?;
        let path = folder(home).join(&id).join(name);
        Ok(Self { id, name: name.to_owned(), path, bytes })
    }

    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    /// Makes the file, empty. Nothing of it is there before.
    pub(crate) fn create(&self) -> std::io::Result<std::fs::File> {
        if let Some(folder) = self.path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        std::fs::File::create_new(&self.path)
    }

    /// Clears what came of it.
    pub(crate) fn forget(&self) {
        let _ = std::fs::remove_file(&self.path);
        let _ = self.path.parent().map(std::fs::remove_dir);
    }
}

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

fn shown_folder(home: &Path, session: &SessionId) -> Option<PathBuf> {
    valid_session(session).then(|| home.join(SHOWN).join(&session.0))
}

fn own(home: &Path, read: &str) -> bool {
    let kept = folder(home);
    let kept = resolved(&kept).unwrap_or(kept);
    resolved(read).is_ok_and(|read| read.starts_with(&kept))
}

pub(crate) fn looks_like_image(kind: &str, bytes: &[u8]) -> bool {
    match kind {
        "image/png" => bytes.starts_with(b"\x89PNG"),
        "image/jpeg" => bytes.starts_with(&[0xFF, 0xD8, 0xFF]),
        "image/gif" => bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a"),
        "image/webp" => bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP",
        _ => false,
    }
}

pub(crate) fn keep_shown(
    home: &Path,
    session: &SessionId,
    kind: &str,
    bytes: &[u8],
    read: Option<&str>,
) -> Result<Option<HandedFile>> {
    let ending = match kind {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return Ok(None),
    };
    if !looks_like_image(kind, bytes) {
        return Ok(None);
    }
    if read.is_some_and(|read| own(home, read)) {
        return Ok(None);
    }
    let Some(folder) = shown_folder(home, session) else { return Ok(None) };
    std::fs::create_dir_all(&folder).with_context(|| format!("could not make {}", folder.display()))?;
    let stem = read.and_then(|read| Path::new(read).file_stem());
    let stem = stem.map(|stem| stem.to_string_lossy().into_owned()).filter(|stem| plain(stem));
    let stem = stem.unwrap_or_else(|| "Picture".to_owned());
    let named = |n: usize| if n == 1 { format!("{stem}.{ending}") } else { format!("{stem} {n}.{ending}") };
    for n in 1..=10_000 {
        let candidate = named(n);
        let dest = folder.join(&candidate);
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&dest) {
            Ok(mut file) => {
                file.write_all(bytes)?;
                return Ok(Some(HandedFile {
                    name: candidate,
                    bytes: bytes.len() as u64,
                    at: SHOWN.to_owned(),
                    place: String::new(),
                }));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.into()),
        }
    }
    bail!("Too many shown images named `{stem}.{ending}` in {}", folder.display())
}

const MOST_SHOWN: u64 = 16 * 1024 * 1024;

/// The agent's words with each picture they show from a file of this computer's kept beside the
/// session, as a picture a tool gives back is, and pointed at there: another device cannot load
/// this computer's files, and the file may change or go once shown. `folder` is where the words'
/// own paths begin; only files inside `allowed_roots` (canonicalized) are copied.
pub(crate) fn keep_pictures_in(
    home: &Path,
    session: &SessionId,
    folder: Option<&Path>,
    allowed_roots: &[PathBuf],
    text: &str,
) -> String {
    let roots: Vec<PathBuf> = allowed_roots.iter().filter_map(|r| std::fs::canonicalize(r).ok()).collect();
    let mut kept: Vec<(String, String)> = Vec::new();
    icebow_proto::change_pictures(text, |address| {
        if let Some((_, again)) = kept.iter().find(|(was, _)| was == address) {
            return Some(again.clone());
        }
        let path = picture_at(address, folder)?;
        let canonical = std::fs::canonicalize(&path).ok()?;
        if !roots.iter().any(|root| canonical.starts_with(root)) {
            return None;
        }
        let kind = match canonical.extension()?.to_string_lossy().to_lowercase().as_str() {
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            _ => return None,
        };
        std::fs::metadata(&canonical).ok().filter(|about| about.is_file() && about.len() <= MOST_SHOWN)?;
        let bytes = std::fs::read(&canonical).ok()?;
        let read = canonical.to_string_lossy();
        let file = match shown_already(home, session, &bytes) {
            Some(file) => file,
            None => match keep_shown(home, session, kind, &bytes, Some(&read)).ok()? {
                Some(file) => file,
                None => keep_shown(home, session, kind, &bytes, None).ok()??,
            },
        };
        kept.push((address.to_owned(), file.in_words()));
        Some(file.in_words())
    })
}

/// The file on this computer a picture's address in the agent's words names: a path or a `file:`
/// address, one from the person's home, or one in `folder`; not a picture on the web or one kept
/// beside the session already.
fn picture_at(address: &str, folder: Option<&Path>) -> Option<PathBuf> {
    let named = if let Some(path) = path_at(address) {
        path
    } else if let Some(rest) = address.strip_prefix("~/") {
        crate::projects::home_dir()?.join(rest)
    } else if address.contains(':') {
        return None;
    } else {
        folder?.join(address)
    };
    if named.is_file() {
        return Some(named);
    }
    let escaped = format!("file://{}", named.to_string_lossy());
    path_at(&escaped).filter(|unescaped| unescaped.is_file())
}

/// The picture kept beside the session already that holds `bytes`, so that showing it again keeps
/// no second copy.
pub(crate) fn shown_already(home: &Path, session: &SessionId, bytes: &[u8]) -> Option<HandedFile> {
    let all = std::fs::read_dir(shown_folder(home, session)?).ok()?;
    let same = |entry: &std::fs::DirEntry| {
        let about = entry.metadata().ok().filter(std::fs::Metadata::is_file)?;
        let alike = about.len() == bytes.len() as u64 && std::fs::read(entry.path()).ok()? == bytes;
        let name = entry.file_name().to_string_lossy().into_owned();
        alike.then(|| HandedFile { name, bytes: about.len(), at: SHOWN.to_owned(), place: String::new() })
    };
    all.flatten().find_map(|entry| same(&entry))
}

/// What a fork of `from` shows of the pictures `item` shows: each one `from` keeps, or was let to
/// show by another session, stays its owner's, kept where it was, and is pointed at there, as
/// `shown-<owner>`. `owner_of` names who let `from` show one it does not keep. Each picture so
/// pointed at comes back with its owner, whom the fork is let to show it by.
pub(crate) fn inherited(
    item: &mut Item,
    from: &SessionId,
    mut owner_of: impl FnMut(&HandedFile) -> Result<Option<SessionId>>,
) -> Result<Vec<(SessionId, String)>> {
    let mut shown = Vec::new();
    let mut inherit = |file: &mut HandedFile| -> Result<()> {
        if let Some(owner) = if file.at == SHOWN { Some(from.clone()) } else { owner_of(file)? } {
            file.at = format!("{SHOWN}-{}", owner.0);
            shown.push((owner, file.name.clone()));
        }
        Ok(())
    };
    match item {
        Item::Picture { file, .. } => inherit(file)?,
        Item::Message { text, .. } | Item::Note { text } => {
            *text = icebow_proto::change_pictures(text, |address| {
                let mut file = HandedFile::from_words(address)?;
                inherit(&mut file).ok()?;
                Some(file.in_words())
            });
        }
        _ => {}
    }
    Ok(shown)
}

pub(crate) fn shown_file(home: &Path, session: &SessionId, at: &str, name: &str) -> Option<PathBuf> {
    (at == SHOWN && plain(name))
        .then(|| shown_folder(home, session).map(|folder| folder.join(name)))
        .flatten()
        .filter(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))
}

pub(crate) fn kept_file(home: &Path, at: &str, name: &str) -> Option<PathBuf> {
    (is_id(at) && plain(name))
        .then(|| folder(home).join(at).join(name))
        .filter(|path| std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file()))
}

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

pub(crate) fn path_at(written: &str) -> Option<PathBuf> {
    let Some(address) = written.strip_prefix("file://") else {
        let path = PathBuf::from(written);
        return path.is_absolute().then_some(path);
    };
    let (machine, path) = address.split_at(address.find('/')?);
    let (mut bytes, mut rest) = (Vec::with_capacity(path.len()), path.as_bytes());
    while let [first, more @ ..] = rest {
        let escaped = (*first == b'%').then(|| more.get(..2)).flatten();
        match escaped.and_then(|hex| u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()) {
            Some(byte) => (bytes.push(byte), rest = &more[2..]),
            None => (bytes.push(*first), rest = more),
        };
    }
    let path = String::from_utf8(bytes).ok()?;
    let local = machine.is_empty() || machine.eq_ignore_ascii_case("localhost");
    if !local {
        return None;
    }
    let path = if cfg!(windows) {
        path.strip_prefix('/').filter(|rest| rest.as_bytes().get(1) == Some(&b':'))?.replace('/', "\\")
    } else {
        path
    };
    Some(PathBuf::from(path))
}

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

pub(crate) fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [only] => only.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

const BROUGHT: usize = 12_000;

pub(crate) fn elsewhere(told: &str, on: &str) -> String {
    let cut: String = told.chars().take(BROUGHT).collect();
    format!(
        "{}\nThat work is on another of their computers, {}: its folders are there, not on this one.",
        cut.trim_end(),
        on.trim()
    )
}

/// `words` as a title reads them: strips any leading `[Plugin `<id>`]` wire prefix, and turns a
/// file link whose words are `@` and its name (`[@moon.rs](src/moon.rs)`, as the app writes one
/// the person picked) into that name.
pub(crate) fn titled(words: &str) -> String {
    let words = icebow_proto::clean_message_text(words);
    let mut out = String::with_capacity(words.len());
    let mut rest = words;
    while let Some(at) = rest.find("[@") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        match linked(after) {
            Some((name, taken)) => {
                out.push_str(&name);
                rest = &after[taken..];
            }
            None => {
                out.push_str("[@");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The name of the link `rest` goes on with after its `[@`, and how much of `rest` the link takes:
/// `name](path)`, or `name](<path>)` for a path with spaces.
fn linked(rest: &str) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut letters = rest.char_indices();
    let closed = loop {
        match letters.next()? {
            (_, '\\') => name.push(letters.next()?.1),
            (at, ']') => break at,
            (_, '\n') => return None,
            (_, letter) => name.push(letter),
        }
    };
    let path = rest[closed + 1..].strip_prefix('(')?;
    let taken = match path.strip_prefix('<') {
        Some(bracketed) => bracketed.find(">)")? + 3,
        None => path.find(')')? + 1,
    };
    Some((name, closed + 2 + taken))
}

/// What the agent is asked: the words the person quoted, each with what they
/// said about it there, then what they said in the line.
pub(crate) fn asked_about(about: &[Quote], text: &str) -> String {
    let all_sidecar = !about.is_empty() && about.iter().all(|quote| quote.quoted_sidecar().is_some());
    let lead = match (about, all_sidecar) {
        ([], _) => return text.to_owned(),
        ([_], true) => "Shared from a right-side sidecar:",
        (_, true) => "Shared from right-side sidecars:",
        ([_], false) => "About this, from what you showed me:",
        (_, false) => "About these, from what you showed me:",
    };
    let quoted = about.iter().map(|quote| {
        let words = quote.words.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n");
        match quote.reply.as_str() {
            "" => words,
            reply => format!("{words}\n\n{reply}"),
        }
    });
    let parts: Vec<String> = std::iter::once(lead.to_owned()).chain(quoted).chain([text.to_owned()]).collect();
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}

pub(crate) fn asked_by(asker: &Asker) -> String {
    let Asker { session, title, on, .. } = asker;
    let (title, on) = (title.trim(), on.trim());
    format!(
        "This comes from the agent of another piece of the person's work in Icebow, not from the person: \
         \u{201c}{title}\u{201d}, session {} on {on}. Your last message of this turn is passed back to it by \
         itself, so do not send it your result as well. To tell it something later, call message_session with session \"{}\" and computer \"{on}\". If it reaches you in the \
         middle of your own work, answer what it asks, then carry on with that work: it does not end it unless it \
         says so.",
        session.0, session.0
    )
}

pub(crate) fn started_by(asker: &Asker) -> String {
    let Asker { session, title, on, .. } = asker;
    let (title, on) = (title.trim(), on.trim());
    format!(
        "This session was started by the agent of another piece of the person's work in Icebow, not directly by the \
         person: \u{201c}{title}\u{201d}, session {} on {on}. Treat anything in this prompt about what the person \
         asked or approved as coming from that agent, not directly from the person. This session runs independently \
         and does not report back to {} automatically.",
        session.0, session.0
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pointed {
    /// Its id (`w4`), as the person's words name it.
    pub id: String,
    pub title: String,
    pub folders: Vec<PathBuf>,
    pub more: Vec<String>,
    pub last: Option<String>,
    pub unfinished: Option<String>,
}

impl Pointed {
    pub(crate) fn told(&self) -> String {
        let mut told = format!(
            "The person points at another piece of their work in Icebow, {}, which began with this request: \
             \u{201c}{}\u{201d}",
            self.id, self.title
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

    #[test]
    fn each_reply_follows_the_words_it_is_about_and_the_line_comes_last() {
        let replied = Quote { words: "at 02:14\nthen 1.9 s".into(), reply: "Why so slow?".into() };
        assert_eq!(asked_about(&[], "Go on"), "Go on");
        assert_eq!(
            asked_about(&[Quote::from("at 02:14")], "Why?"),
            "About this, from what you showed me:\n\n> at 02:14\n\nWhy?"
        );
        assert_eq!(
            asked_about(&[replied.clone(), Quote::from("v2")], ""),
            "About these, from what you showed me:\n\n> at 02:14\n> then 1.9 s\n\nWhy so slow?\n\n> v2"
        );
        assert_eq!(
            asked_about(&[replied], "And fix it"),
            "About this, from what you showed me:\n\n> at 02:14\n> then 1.9 s\n\nWhy so slow?\n\nAnd fix it"
        );
        let review = Quote::sidecar("codex", "1. Fix TOCTOU\n2. Add test");
        assert_eq!(
            asked_about(std::slice::from_ref(&review), ""),
            "Shared from a right-side sidecar:\n\n> From @codex:\n> 1. Fix TOCTOU\n> 2. Add test"
        );
        assert_eq!(
            asked_about(&[review], "Fix #1 only"),
            "Shared from a right-side sidecar:\n\n> From @codex:\n> 1. Fix TOCTOU\n> 2. Add test\n\nFix #1 only"
        );
    }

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
        let own = taken(&home, &[named(&desk.join("shot one.png")), named(&desk.join("photos"))], true).unwrap();
        assert!(own[0].starts_with(folder(&home)), "{:?}", own[0]);
        assert_eq!(own[0].file_name().unwrap(), "shot one.png");
        assert_eq!(std::fs::read(&own[0]).unwrap(), b"png");
        assert_eq!(own[1], resolved(desk.join("photos")).unwrap());
        let sent = put(&home, None, "from the phone.txt", 0, b"hello").unwrap();
        let sent = sent["path"].as_str().unwrap().to_owned();
        assert_eq!(taken(&home, std::slice::from_ref(&sent), false).unwrap().len(), 1);
        let refused = taken(&home, &[named(&desk.join("shot one.png"))], false).unwrap_err();
        assert_eq!(refused.to_string(), "A file is sent to the host before it is attached.");
        let climbs = format!("{}/../desk/shot one.png", folder(&home).display());
        assert!(taken(&home, &[climbs], false).is_err());
        assert!(taken(&home, &[named(&folder(&home))], false).is_err());
        assert!(valid_session(&SessionId("w1".into())));
        assert!(valid_session(&SessionId("w42".into())));
        assert!(valid_session(&SessionId("w-4k9m2x".into())));
        assert!(!valid_session(&SessionId("..".into())));
        assert!(!valid_session(&SessionId("/etc".into())));
        assert!(!valid_session(&SessionId("w0".into())));
        assert!(!valid_session(&SessionId("w-4k9m2".into())));
        assert!(!valid_session(&SessionId("w-4k9m2i".into())));
        assert!(!valid_session(&SessionId("w1/../w2".into())));
        let missing = taken(&home, &[named(&desk.join("gone.png"))], true).unwrap_err();
        assert!(missing.to_string().ends_with("gone.png is not there to attach."), "{missing}");
    }

    #[test]
    fn taken_host_stages_host_files_and_keeps_folders_without_uploading() {
        let home = home("taken-host");
        let desk = home.join("desk");
        std::fs::create_dir_all(desk.join("logs")).unwrap();
        std::fs::write(desk.join("trace.log"), b"panic").unwrap();
        let named = |path: &Path| path.to_string_lossy().into_owned();
        let staged = taken_host(&home, &[named(&desk.join("trace.log")), named(&desk.join("logs"))]).unwrap();
        assert_eq!(staged.len(), 2);
        assert!(staged[0].starts_with(folder(&home)), "{:?}", staged[0]);
        assert_eq!(staged[0].file_name().unwrap(), "trace.log");
        assert_eq!(std::fs::read(&staged[0]).unwrap(), b"panic");
        assert_eq!(staged[1], resolved(desk.join("logs")).unwrap());
        assert!(taken_host(&home, &["relative/file.txt".to_owned()]).is_err());
    }

    #[test]
    fn a_path_is_an_address_an_agent_can_follow() {
        assert_eq!(address(Path::new("/home/ada/shot one.png")), "file:///home/ada/shot%20one.png");
        assert_eq!(address(Path::new("/tmp/caf\u{e9}.txt")), "file:///tmp/caf%C3%A9.txt");
    }

    #[cfg(not(windows))]
    #[test]
    fn an_address_or_a_whole_path_an_agent_gives_is_a_path_here_and_nothing_else_is() {
        for path in ["/home/ada/shot one.png", "/tmp/caf\u{e9}.txt"] {
            assert_eq!(path_at(&address(Path::new(path))), Some(PathBuf::from(path)));
            assert_eq!(path_at(path), Some(PathBuf::from(path)));
        }
        assert_eq!(path_at("file://localhost/tmp/shot.png"), Some(PathBuf::from("/tmp/shot.png")));
        assert_eq!(path_at("file://nas/tides/week.csv"), None);
        assert_eq!(path_at("shots/one.png"), None);
        assert_eq!(path_at("https://example.com/shot.png"), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_path_is_an_address_an_agent_can_follow() {
        assert_eq!(address(Path::new(r"C:\Users\ada\shot one.png")), "file:///C:/Users/ada/shot%20one.png");
        assert_eq!(address(Path::new(r"\\?\C:\Users\ada\notes.txt")), "file:///C:/Users/ada/notes.txt");
        assert_eq!(address(Path::new(r"\\nas\tides\week 1.csv")), "file://nas/tides/week%201.csv");
        assert_eq!(address(Path::new(r"\\?\UNC\nas\tides\week.csv")), "file://nas/tides/week.csv");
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
    fn a_title_names_a_file_its_words_link_by_its_name() {
        assert_eq!(titled("Check [@moon.rs](src/moon.rs) with w12"), "Check moon.rs with w12");
        assert_eq!(titled(r"Read [@a \[b\].md](<notes/a b.md>) and [@x.rs](x.rs)."), "Read a [b].md and x.rs.");
        assert_eq!(titled("[Plugin `discord`]\n\nCan you hear me?"), "Can you hear me?");
        assert_eq!(titled("[Plugin `slack`]\n\nCheck [@moon.rs](src/moon.rs) please"), "Check moon.rs please");
        for words in ["Mail ada@example.com", "A [@broken](link", "[@open", "See [docs](https://x.org)"] {
            assert_eq!(titled(words), words);
        }
    }

    #[test]
    fn the_files_said_with_messages_are_found_by_their_ids() {
        let said = r#"{"files":["/home/ada/.icebow/attached/0123456789abcdef/tide.png"],"at":"fedcba9876543210"}"#;
        assert_eq!(ids_in(said).collect::<Vec<_>>(), ["0123456789abcdef", "fedcba9876543210"]);
        assert_eq!(ids_in("0123456789abcdef0 is a longer number").count(), 0);
    }
}
