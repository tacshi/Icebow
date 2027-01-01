//! The doors a session's files are given at, to whoever holds their address.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Result, bail};
use icebow_proto::{FileListing, HandedFile, SessionId};

use super::{Results, kinds::previewable_picture};
use crate::{
    attached,
    router::{self, Door, Told},
};

/// The most files that one session's door gives beside those kept for it: those of the last few
/// folders looked through for pictures, however many each of them lists.
const MOST_LINKED: usize = 8 * crate::projects::MOST_LISTED;

#[derive(Default)]
pub(super) struct Doors {
    open: Mutex<HashMap<SessionId, Door>>,
    linked: Mutex<HashMap<SessionId, Linked>>,
}

impl Doors {
    fn open(&self) -> MutexGuard<'_, HashMap<SessionId, Door>> {
        self.open.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn linked(&self) -> MutexGuard<'_, HashMap<SessionId, Linked>> {
        self.linked.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The files that a session's door gives from wherever they are, each by a token that nobody can
/// guess. Past [`MOST_LINKED`], those asked for longest ago are forgotten.
#[derive(Default)]
struct Linked {
    files: HashMap<PathBuf, Given>,
    given: u64,
}

struct Given {
    token: String,
    last: u64,
}

impl Linked {
    /// The key that the door gives `file`, called `name`, by. `None` when it can have none.
    fn key(&mut self, file: &Path, name: &str) -> Option<String> {
        if name.is_empty() || name.contains(['/', '\\', '\0']) {
            return None;
        }
        self.given += 1;
        if let Some(known) = self.files.get_mut(file) {
            known.last = self.given;
            return Some(format!("linked/{}/{name}", known.token));
        }
        let token = linked_token()?;
        let key = format!("linked/{token}/{name}");
        if self.files.len() >= MOST_LINKED {
            // A quarter at a time, so that the next ones need not look for the oldest again.
            let mut lasts: Vec<u64> = self.files.values().map(|given| given.last).collect();
            let (_, oldest_kept, _) = lasts.select_nth_unstable(MOST_LINKED / 4);
            let oldest_kept = *oldest_kept;
            self.files.retain(|_, given| given.last >= oldest_kept);
        }
        self.files.insert(file.to_path_buf(), Given { token, last: self.given });
        Some(key)
    }

    fn file(&self, token: &str) -> Option<&Path> {
        self.files.iter().find(|(_, given)| given.token == token).map(|(file, _)| file.as_path())
    }
}

fn linked_token() -> Option<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

impl Results {
    pub(in crate::host) fn serves(&self, port: u16) -> bool {
        self.doors.open().values().any(|door| door.port() == port) || self.intake.serves(port)
    }

    pub(in crate::host) fn close_doors(&self, session: &SessionId) {
        self.doors.open().remove(session);
        self.doors.linked().remove(session);
        self.handed.forget(session);
    }

    /// The key of `file`, called `name`, at `session`'s door; empty when it can have none.
    pub(super) fn register_linked(&self, session: &SessionId, file: &Path, name: &str) -> String {
        self.doors.linked().entry(session.clone()).or_default().key(file, name).unwrap_or_default()
    }

    /// Registers every picture in `listing` behind `session`'s door and fills in each entry's
    /// `preview` key and the listing's `from` base, so a browsing device can show the picture
    /// itself (a thumbnail in the list, a full look on press) before choosing it. Registration is
    /// a token, not a copy: the door serves the file itself when a device asks for it.
    pub(in crate::host) fn previews(self: &Arc<Self>, session: &SessionId, listing: &mut FileListing) {
        let mut any = false;
        {
            let mut linked = self.doors.linked();
            let linked = linked.entry(session.clone()).or_default();
            for entry in listing.entries.iter_mut().filter(|entry| !entry.is_dir && previewable_picture(&entry.name)) {
                if let Some(key) = linked.key(Path::new(&entry.path), &entry.name) {
                    entry.preview = key;
                    any = true;
                }
            }
        }
        if any {
            listing.from = self.files_door(session).unwrap_or_default();
        }
    }

    fn linked_file(&self, session: &SessionId, token: &str, expected_name: &str) -> Option<PathBuf> {
        if token.len() != 32
            || !token.bytes().all(|b| b.is_ascii_hexdigit())
            || expected_name.is_empty()
            || expected_name.contains(['/', '\\', '\0'])
        {
            return None;
        }
        let path = self.doors.linked().get(session)?.file(token)?.to_path_buf();
        let actual_name = path.file_name()?.to_string_lossy();
        if actual_name != expected_name {
            return None;
        }
        std::fs::symlink_metadata(&path).ok().filter(std::fs::Metadata::is_file)?;
        Some(path)
    }

    /// The file kept beside `session` at `at` by `name`: a picture it shows, or one another
    /// session let it show, or a file sent with one of its messages, or with another session's
    /// when a step of this one looked at it.
    pub(in crate::host) fn kept_for(&self, session: &SessionId, at: &str, name: &str) -> Option<PathBuf> {
        if let Some(shown) = attached::shown_file(self.shared.home(), session, at, name) {
            return Some(shown);
        }
        if let Some(owner) = self.store().picture_owner(session, at, name).ok()? {
            return attached::shown_file(self.shared.home(), &owner, "shown", name);
        }
        let named = |file: &HandedFile| file.at == at && file.name == name;
        let known =
            self.attached_files(session).iter().any(named) || self.store().looked_at(session).ok()?.iter().any(named);
        known.then(|| attached::kept_file(self.shared.home(), at, name)).flatten()
    }

    pub(in crate::host) fn files_door(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        anyhow::ensure!(attached::valid_session(session), "That session is no longer on this host.");
        let mut doors = self.doors.open();
        if let Some(door) = doors.get(session) {
            return Ok(door.files());
        }
        let (host, of) = (Arc::downgrade(self), session.clone());
        let told = move |path: &str, asked: &HashMap<String, String>| {
            let host = host.upgrade()?;
            let name = asked.get("name").filter(|_| path == router::GET)?;
            match name.split_once('/') {
                None => {
                    host.handed_files(&of).iter().any(|file| file.name == *name).then_some(())?;
                    let file = host.shared.home().join("handed").join(&of.0).join(name);
                    std::fs::symlink_metadata(&file).ok().filter(std::fs::Metadata::is_file)?;
                    Some(Told::File(file))
                }
                Some(("linked", rest)) => {
                    let (token, expected_name) = rest.split_once('/')?;
                    host.linked_file(&of, token, expected_name).map(Told::File)
                }
                Some((at, name)) => host.kept_for(&of, at, name).map(Told::File),
            }
        };
        let door = router::open("", Arc::new(told))?;
        let files = door.files();
        doors.insert(session.clone(), door);
        Ok(files)
    }

    pub(in crate::host) fn open_files(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        self.ensure_here(session)?;
        if self.handed_files(session).is_empty() {
            bail!("That session has handed over no files.")
        }
        self.files_door(session)
    }

    pub(in crate::host) fn open_attached(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        self.ensure_here(session)?;
        self.files_door(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::shared::Shared;

    /// Every picture of a folder is shown, however many of them there are: a look at a folder
    /// of more pictures than a session's door keeps must not put out the ones it began with.
    #[tokio::test]
    async fn every_picture_of_a_long_listing_can_be_looked_at() {
        let home = std::env::temp_dir().join(format!("icebow-many-pictures-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let results = Results::new(Shared::open(&home).unwrap(), Vec::new());
        let session = SessionId("w-abc234".to_owned());
        let pictures = home.join("pictures");
        std::fs::create_dir(&pictures).unwrap();
        let entries = (0..300).map(|n| {
            let name = format!("{n:03}.png");
            let path = pictures.join(&name);
            std::fs::write(&path, b"a picture").unwrap();
            icebow_proto::FileEntry { name, path: path.to_string_lossy().into_owned(), ..Default::default() }
        });
        let mut listing = FileListing { entries: entries.collect(), ..FileListing::default() };
        results.previews(&session, &mut listing);
        let lost: Vec<&str> = listing
            .entries
            .iter()
            .filter(|entry| {
                let mut key = entry.preview.splitn(3, '/').skip(1);
                let (token, name) = (key.next().unwrap(), key.next().unwrap());
                results.linked_file(&session, token, name).is_none()
            })
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(lost, Vec::<&str>::new(), "these pictures have an address that no longer gives them");
        drop(results);
        let _ = std::fs::remove_dir_all(&home);
    }
}
