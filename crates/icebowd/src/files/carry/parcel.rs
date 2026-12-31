//! Files that go to another computer as one: a list that says what they are, then the files, each by a
//! name of its own.

use std::{
    collections::BTreeSet,
    fs::File,
    io::{BufReader, BufWriter, ErrorKind, Read, Write},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// How a parcel is laid out. A computer that packs them otherwise says another.
const FORMAT: u32 = 1;
const LIST: &str = "list.json";
/// The folder of the files that could stay behind.
const LOOSE: &str = "files";
/// The most those may hold together: what was handed over can be huge.
const MOST_LOOSE: u64 = 512 * 1024 * 1024;
/// The most one of them may hold.
const MOST_FILE: u64 = 128 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Listed<T> {
    format: u32,
    list: T,
}

/// A parcel being packed.
#[derive(Default)]
pub(crate) struct Parcel {
    files: Vec<(String, PathBuf)>,
    names: BTreeSet<String>,
    loose: u64,
}

impl Parcel {
    /// Has `from` go along as `name`: a file, or a folder with all in it, however deep.
    pub(crate) fn needs(&mut self, name: &str, from: &Path) {
        if from.is_dir() {
            files_in(name, from, &mut |name, from| self.put(name, from));
        } else {
            self.put(name.to_owned(), from.to_path_buf());
        }
    }

    /// Has `from` go along as `name` like [`Self::needs`], but for the files that are too large, which it
    /// names.
    #[must_use]
    pub(crate) fn takes(&mut self, name: &str, from: &Path) -> Vec<String> {
        let mut too_large = Vec::new();
        files_in(&format!("{LOOSE}/{name}"), from, &mut |name, from| {
            let bytes = from.metadata().map_or(0, |about| about.len());
            if self.names.contains(&name) {
                return;
            }
            if bytes > MOST_FILE || self.loose + bytes > MOST_LOOSE {
                too_large.push(from.file_name().unwrap_or_default().to_string_lossy().into_owned());
                return;
            }
            self.loose += bytes;
            self.put(name, from);
        });
        too_large
    }

    fn put(&mut self, name: String, from: PathBuf) {
        if self.names.insert(name.clone()) {
            self.files.push((name, from));
        }
    }

    /// Writes it `to` a file with its `list`, and says how large that is.
    pub(crate) fn write(self, to: &Path, list: &impl Serialize) -> Result<u64> {
        let file = File::create(to).with_context(|| format!("could not make {}", to.display()))?;
        let mut packing = tar::Builder::new(GzEncoder::new(BufWriter::new(file), Compression::fast()));
        let said = serde_json::to_vec(&Listed { format: FORMAT, list })?;
        let mut header = tar::Header::new_gnu();
        header.set_size(said.len() as u64);
        header.set_mode(0o600);
        packing.append_data(&mut header, LIST, said.as_slice())?;
        for (name, from) in self.files {
            let file = match File::open(&from) {
                // One that need not come may be gone since it was found.
                Err(why) if why.kind() == ErrorKind::NotFound && Path::new(&name).starts_with(LOOSE) => continue,
                file => file.with_context(|| format!("could not pack {}", from.display()))?,
            };
            pack(&mut packing, &name, file).with_context(|| format!("could not pack {}", from.display()))?;
        }
        packing.into_inner()?.finish()?.flush()?;
        Ok(std::fs::metadata(to)?.len())
    }
}

/// Adds `file` as `name`, as long as it is now: something may write to it still, and all that comes after
/// would be read from the wrong place.
fn pack(packing: &mut tar::Builder<impl Write>, name: &str, file: File) -> std::io::Result<()> {
    let about = file.metadata()?;
    let mut header = tar::Header::new_gnu();
    header.set_metadata(&about);
    packing.append_data(&mut header, name, file.chain(std::io::repeat(0)).take(about.len()))
}

/// Names each file in `from`, or `from` itself, as it is called under `name`.
fn files_in(name: &str, from: &Path, found: &mut impl FnMut(String, PathBuf)) {
    let Ok(about) = std::fs::symlink_metadata(from) else { return };
    if about.is_file() {
        return found(name.to_owned(), from.to_path_buf());
    }
    if !about.is_dir() {
        return;
    }
    for entry in std::fs::read_dir(from).into_iter().flatten().flatten() {
        if let Ok(own) = entry.file_name().into_string() {
            files_in(&format!("{name}/{own}"), &entry.path(), found);
        }
    }
}

/// Unpacks the parcel `from` into the folder `into`, and gives its list. What the names lead out of
/// that folder, and all but plain files, is refused.
pub(crate) fn open<T: DeserializeOwned>(from: &Path, into: &Path) -> Result<T> {
    let file = File::open(from).context("what came could not be read")?;
    let mut parcel = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
    let mut entries = parcel.entries()?;
    let mut first = entries.next().context("what came is empty")??;
    if first.path()?.as_ref() != Path::new(LIST) {
        bail!("what came does not say what is in it")
    }
    let mut said = Vec::new();
    first.read_to_end(&mut said)?;
    let format = serde_json::from_slice::<serde_json::Value>(&said)?["format"].as_u64();
    if format != Some(FORMAT.into()) {
        bail!("The two computers have different versions of Icebow. Update both, then try again.")
    }
    let listed: Listed<T> = serde_json::from_slice(&said).context("what came could not be read")?;
    for entry in entries {
        let mut entry = entry?;
        let name = entry.path()?.into_owned();
        let plain = name.components().all(|part| matches!(part, Component::Normal(_)));
        if !plain || name.as_os_str().is_empty() || entry.header().entry_type() != tar::EntryType::Regular {
            bail!("what came holds {}, which has no place here", name.display())
        }
        let at = into.join(&name);
        if let Some(folder) = at.parent() {
            std::fs::create_dir_all(folder).with_context(|| format!("could not make {}", folder.display()))?;
        }
        match entry.unpack(&at) {
            // It may have a name this system cannot give one.
            Err(_) if name.starts_with(LOOSE) => {}
            unpacked => {
                unpacked.with_context(|| format!("could not write {}", at.display()))?;
            }
        }
    }
    Ok(listed.list)
}

/// Moves the files that came as `name` with a parcel unpacked in `into` to the folder `to`, beside
/// what is there and in place of what has the same name.
pub(crate) fn settle(into: &Path, name: &str, to: &Path) {
    files_in("", &into.join(LOOSE).join(name), &mut |name, from| {
        let at = to.join(name.trim_start_matches('/'));
        let _ = at.parent().map(std::fs::create_dir_all);
        if std::fs::rename(&from, &at).is_err() {
            let _ = std::fs::copy(&from, &at);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let at = std::env::temp_dir().join(format!("icebow-parcel-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).unwrap();
        at
    }

    #[test]
    fn a_parcel_opens_as_it_was_packed_and_settles_beside_what_is_there() {
        let at = folder("whole");
        std::fs::create_dir_all(at.join("handed/deep")).unwrap();
        std::fs::write(at.join("handed/deep/notes.txt"), "ebb and flow").unwrap();
        std::fs::write(at.join("handed/tide.png"), "new").unwrap();
        std::fs::write(at.join("0.bundle"), "commits").unwrap();
        let mut parcel = Parcel::default();
        parcel.needs("git/0.bundle", &at.join("0.bundle"));
        assert!(parcel.takes("handed", &at.join("handed")).is_empty());
        assert!(parcel.takes("handed", &at.join("nothing")).is_empty());
        std::fs::write(at.join("brief.log"), "gone before it is packed").unwrap();
        assert!(parcel.takes("brief.log", &at.join("brief.log")).is_empty());
        std::fs::remove_file(at.join("brief.log")).unwrap();
        File::create(at.join("huge.log")).unwrap().set_len(MOST_FILE + 1).unwrap();
        assert_eq!(parcel.takes("huge", &at.join("huge.log")), ["huge.log"]);
        assert!(parcel.write(&at.join("parcel"), &"RockyMac").unwrap() > 0);

        let into = at.join("in");
        assert_eq!(open::<String>(&at.join("parcel"), &into).unwrap(), "RockyMac");
        assert_eq!(std::fs::read_to_string(into.join("git/0.bundle")).unwrap(), "commits");
        let to = at.join("to");
        std::fs::create_dir_all(&to).unwrap();
        std::fs::write(to.join("tide.png"), "old").unwrap();
        std::fs::write(to.join("ebb.png"), "own").unwrap();
        settle(&into, "handed", &to);
        assert_eq!(std::fs::read_to_string(to.join("deep/notes.txt")).unwrap(), "ebb and flow");
        assert_eq!(std::fs::read_to_string(to.join("tide.png")).unwrap(), "new", "what came is the later one");
        assert_eq!(std::fs::read_to_string(to.join("ebb.png")).unwrap(), "own");
        let _ = std::fs::remove_dir_all(at);
    }

    #[test]
    fn a_parcel_of_another_version_or_with_a_link_in_it_is_refused() {
        let at = folder("refused");
        let pack = |said: &str, link: bool| {
            let file = File::create(at.join("parcel")).unwrap();
            let mut packing = tar::Builder::new(GzEncoder::new(file, Compression::fast()));
            let mut header = tar::Header::new_gnu();
            header.set_size(said.len() as u64);
            packing.append_data(&mut header, LIST, said.as_bytes()).unwrap();
            if link {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_size(0);
                packing.append_link(&mut header, "files/handed/out", "/etc").unwrap();
            }
            packing.into_inner().unwrap().finish().unwrap();
            open::<String>(&at.join("parcel"), &at.join("in")).unwrap_err().to_string()
        };
        assert!(pack(r#"{"format":2}"#, false).contains("Update both"));
        assert!(pack(r#"{"format":1,"list":"RockyMac"}"#, true).contains("has no place here"));
        assert!(!at.join("in/files/handed/out").exists());
        let _ = std::fs::remove_dir_all(at);
    }
}
