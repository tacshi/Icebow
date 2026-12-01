//! What a session leaves to look at: the files its agent handed over or was given, and its changes,
//! each behind a door of its own, and opened in the person's editor.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Context, Result, bail};
use gannet_proto::{HandedFile, Opener, SessionId};
use serde_json::{Value, json};

use super::shared::{Change, Screen, Shared};
use crate::{
    attached,
    files::{self, How, Line},
    machine::editors::Editor,
    router::{self, Told},
    store::Store,
};

/// File `path` of `folders` (from the first, as words name it), and the folder it is in; `None`
/// when it is no file there, or leads out of them all.
fn within(folders: &[PathBuf], path: &str) -> Option<(PathBuf, PathBuf)> {
    let file = folders.first()?.join(path).canonicalize().ok().filter(|file| file.is_file())?;
    folders.iter().find_map(|folder| {
        let folder = folder.canonicalize().ok()?;
        file.starts_with(&folder).then(|| (folder, file.clone()))
    })
}

const MOST_OPENED: usize = 12;
const OPEN_IN: &str = "open_in";
const BROWSER: &str = "browser";

const CHANGES: &str = include_str!("../../../../apps-builtin/changes/index.html");

pub(super) struct Results {
    shared: Arc<Shared>,
    editors: Vec<Editor>,
    doors: Mutex<HashMap<(SessionId, Screen), router::Door>>,
    handed: Mutex<HashMap<SessionId, router::Door>>,
}

impl Results {
    pub(super) fn new(shared: Arc<Shared>, editors: Vec<Editor>) -> Arc<Self> {
        Arc::new(Self { shared, editors, doors: Mutex::new(HashMap::new()), handed: Mutex::new(HashMap::new()) })
    }

    fn store(&self) -> MutexGuard<'_, Store> {
        self.shared.store()
    }

    fn tell(&self, change: Change) {
        self.shared.tell(change);
    }

    pub(super) fn serves(&self, port: u16) -> bool {
        let doors = self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let handed = self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        doors.values().chain(handed.values()).any(|door| door.port() == port)
    }

    pub(super) fn outbox(&self, session: &SessionId) -> Result<PathBuf> {
        anyhow::ensure!(attached::valid_session(session), "That is not a session on this host.");
        let outbox = self.shared.home().join("handed").join(&session.0);
        std::fs::create_dir_all(&outbox).with_context(|| format!("could not make {}", outbox.display()))?;
        Ok(outbox)
    }

    pub(super) fn inbox(&self, session: &SessionId) -> Result<PathBuf> {
        anyhow::ensure!(attached::valid_session(session), "That is not a session on this host.");
        let inbox = self.shared.home().join("received").join(&session.0);
        std::fs::create_dir_all(&inbox).with_context(|| format!("could not make {}", inbox.display()))?;
        Ok(inbox)
    }

    pub(super) fn handed_files(&self, session: &SessionId) -> Vec<HandedFile> {
        if !attached::valid_session(session) {
            return Vec::new();
        }
        let Ok(kept) = std::fs::read_dir(self.shared.home().join("handed").join(&session.0)) else { return Vec::new() };
        let file = |entry: std::fs::DirEntry| {
            let kind = entry.file_type().ok()?;
            if !kind.is_file() {
                return None;
            }
            let about = std::fs::symlink_metadata(entry.path()).ok().filter(std::fs::Metadata::is_file)?;
            let name = entry.file_name().to_string_lossy().into_owned();
            Some(HandedFile { name, bytes: about.len(), at: String::new(), place: String::new() })
        };
        let mut files: Vec<HandedFile> = kept.flatten().filter_map(file).collect();
        files.sort_by(|a, b| a.name.cmp(&b.name));
        files
    }

    pub(super) fn close_doors(&self, session: &SessionId) {
        self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).retain(|(of, _), _| of != session);
        self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(session);
    }

    pub(super) fn look_handed(&self, session: &SessionId) {
        let files = self.handed_files(session);
        if let Ok(Some(event)) = self.store().handed(session, &files) {
            self.tell(Change::Shell(event));
        }
    }

    fn files_door(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        anyhow::ensure!(attached::valid_session(session), "That session is no longer on this host.");
        let mut doors = self.handed.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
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
                Some((at, name)) => {
                    if let Some(shown) = attached::shown_file(host.shared.home(), &of, at, name) {
                        return Some(Told::File(shown));
                    }
                    if let Some(owner) = host.store().picture_owner(&of, at, name).ok()? {
                        return attached::shown_file(host.shared.home(), &owner, "shown", name).map(Told::File);
                    }
                    let attached = host.attached_files(&of);
                    attached.iter().any(|file| file.at == at && file.name == name).then_some(())?;
                    attached::kept_file(host.shared.home(), at, name).map(Told::File)
                }
            }
        };
        let door = router::open("", Arc::new(told))?;
        let files = door.files();
        doors.insert(session.clone(), door);
        Ok(files)
    }

    pub(super) fn open_files(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        if !attached::valid_session(session) || self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.")
        }
        if self.handed_files(session).is_empty() {
            bail!("That session has handed over no files.")
        }
        self.files_door(session)
    }

    pub(super) fn attached_files(&self, session: &SessionId) -> Vec<HandedFile> {
        self.store().attached(session).unwrap_or_default()
    }

    pub(super) fn open_attached(self: &Arc<Self>, session: &SessionId) -> Result<String> {
        if !attached::valid_session(session) || self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.")
        }
        if self.attached_files(session).is_empty()
            && !attached::any_shown(self.shared.home(), session)
            && !self.store().has_inherited_pictures(session)?
        {
            bail!("Nothing was attached in that session.")
        }
        self.files_door(session)
    }

    pub(super) fn open_changes(self: &Arc<Self>, session: &SessionId, screen: Screen) -> Result<String> {
        if self.store().kept(session, None)?.is_empty() {
            bail!("That session has changed no files.")
        }
        let mut doors = self.doors.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let shown = (session.clone(), screen);
        if let Some(door) = doors.get(&shown) {
            return Ok(door.address());
        }
        let (host, of) = (Arc::downgrade(self), session.clone());
        let told = move |path: &str, asked: &HashMap<String, String>| {
            host.upgrade()?.told(&of, screen, path, asked).map(Told::Json)
        };
        let door = router::open(CHANGES, Arc::new(told))?;
        let address = door.address();
        doors.insert(shown, door);
        Ok(address)
    }

    pub(super) fn openers(&self, screen: Screen) -> Vec<Opener> {
        if screen == Screen::Elsewhere {
            return Vec::new();
        }
        let browser = Opener { id: BROWSER.to_owned(), name: "Browser".to_owned() };
        let editors = self.editors.iter().map(|editor| Opener { id: editor.id.clone(), name: editor.name.clone() });
        std::iter::once(browser).chain(editors).collect()
    }

    pub(super) fn opener(&self, screen: Screen) -> Option<String> {
        let chosen = self.store().setting(OPEN_IN).ok().flatten()?;
        self.openers(screen).iter().any(|offered| offered.id == chosen).then_some(chosen)
    }

    fn editor(&self, screen: Screen) -> Option<&Editor> {
        if screen == Screen::Elsewhere {
            return None;
        }
        let chosen = self.opener(screen);
        self.editors.iter().find(|editor| Some(&editor.id) == chosen.as_ref()).or(self.editors.first())
    }

    fn landing(repository: &crate::store::Kept, after: &str, file: &str) -> (PathBuf, Option<u32>) {
        let line = files::diff(&repository.path, &repository.before, after, file)
            .ok()
            .and_then(|(shown, _)| files::first_change(&shown));
        (repository.path.join(file), line)
    }

    pub(super) fn open_in(&self, session: &SessionId, opener: &str, screen: Screen) -> Result<()> {
        if !self.openers(screen).iter().any(|offered| offered.id == opener) {
            bail!("This host cannot open things there.")
        }
        self.store().set(OPEN_IN, opener)?;
        let Some(editor) = self.editors.iter().find(|editor| editor.id == opener) else { return Ok(()) };
        let kept = self.store().kept(session, None)?;
        let Some(latest) = kept.first().map(|(turn, _)| *turn) else { bail!("That session has changed no files.") };
        for (_, repository) in kept.into_iter().filter(|(turn, _)| *turn == latest) {
            let Some(after) = repository.after.as_deref() else { continue };
            let changed = files::changed(&repository.path, &repository.before, after)?;
            let still_there = changed.iter().filter(|file| file.how != How::Removed).take(MOST_OPENED);
            let landings: Vec<_> = still_there.map(|file| Self::landing(&repository, after, &file.path)).collect();
            editor.open(&repository.path, &landings)?;
        }
        Ok(())
    }

    /// Opens `path`, a file of `session`'s folders as its words name it (from its first folder), in
    /// the editor this host opens things in. Only a file of those folders, and only in an editor:
    /// what opens it never runs it.
    pub(super) fn open_file(&self, session: &SessionId, path: &str, screen: Screen) -> Result<()> {
        if screen == Screen::Elsewhere {
            bail!("A file opens on the computer its session runs on.")
        }
        let editor = self.editor(screen).context("This computer has no editor Gannet opens files in.")?;
        let folders = self.store().folders(session)?;
        let (folder, file) = within(&folders, path).context("That file is not in the session's folders.")?;
        editor.open(&folder, &[(file, None)])
    }

    fn told(&self, session: &SessionId, screen: Screen, path: &str, asked: &HashMap<String, String>) -> Option<String> {
        match path {
            "/api/turns" => {
                let kept = self.store().kept(session, None).ok()?;
                let mut turns: Vec<(u64, Vec<Value>)> = Vec::new();
                for (turn, repository) in kept {
                    let Some(after) = repository.after.as_deref() else { continue };
                    let Ok(changed) = files::changed(&repository.path, &repository.before, after) else { continue };
                    let files: Vec<Value> = changed
                        .into_iter()
                        .map(|file| {
                            let how = match file.how {
                                How::Added => "added",
                                How::Changed => "changed",
                                How::Removed => "removed",
                            };
                            let (added, removed) = file.lines.unzip();
                            json!({ "path": file.path, "how": how, "added": added, "removed": removed })
                        })
                        .collect();
                    let project = json!({ "at": repository.position, "name": repository.name, "files": files });
                    match turns.last_mut().filter(|(last, _)| *last == turn) {
                        Some((_, projects)) => projects.push(project),
                        None => turns.push((turn, vec![project])),
                    }
                }
                let turns: Vec<Value> = turns
                    .into_iter()
                    .map(|(turn, projects)| {
                        let said = self.store().said(session, turn).unwrap_or_default();
                        json!({ "turn": turn, "said": said, "projects": projects })
                    })
                    .collect();
                let editor = self.editor(screen).map(|editor| json!({ "id": editor.id, "name": editor.name }));
                let title = self.store().said(session, 1).ok()?;
                Some(json!({ "title": title, "turns": turns, "editor": editor }).to_string())
            }
            "/api/do/open" => {
                let (turn, at) = (asked.get("turn")?.parse().ok()?, asked.get("at")?.parse::<u32>().ok()?);
                let kept = self.store().kept(session, Some(turn)).ok()?;
                let (_, repository) = kept.into_iter().find(|(_, kept)| kept.position == at)?;
                let after = repository.after.as_deref()?;
                let changed = files::changed(&repository.path, &repository.before, after).ok()?;
                let file =
                    changed.iter().find(|file| file.how != How::Removed && Some(&file.path) == asked.get("path"))?;
                let editor = self.editor(screen)?;
                editor.open(&repository.path, &[Self::landing(&repository, after, &file.path)]).ok()?;
                Some(json!({ "opened": editor.name }).to_string())
            }
            "/api/diff" => {
                let (turn, at) = (asked.get("turn")?.parse().ok()?, asked.get("at")?.parse::<u32>().ok()?);
                let kept = self.store().kept(session, Some(turn)).ok()?;
                let (_, repository) = kept.into_iter().find(|(_, kept)| kept.position == at)?;
                let (shown, cut) =
                    files::diff(&repository.path, &repository.before, repository.after.as_deref()?, asked.get("path")?)
                        .ok()?;
                let lines = files::lines(&shown).map(|lines| {
                    let shaped = |line: &Line<'_>| match *line {
                        Line::Place(text) => json!(["place", text]),
                        Line::Added(text) => json!(["added", text]),
                        Line::Removed(text) => json!(["removed", text]),
                        Line::Around(text) => json!(["", text]),
                        Line::Note(text) => json!(["note", text]),
                    };
                    lines.iter().map(shaped).collect::<Vec<_>>()
                });
                Some(json!({ "lines": lines, "cut": cut }).to_string())
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_opens_from_the_folders_of_its_session_and_from_nowhere_else() {
        let home = std::env::temp_dir().join(format!("gannet-within-{}", std::process::id()));
        let (first, second) = (home.join("tides"), home.join("charts"));
        for folder in [&first, &second] {
            std::fs::create_dir_all(folder.join("src")).unwrap();
        }
        std::fs::write(first.join("src/moon.rs"), "").unwrap();
        std::fs::write(second.join("src/sun.rs"), "").unwrap();
        std::fs::write(home.join("secret.txt"), "").unwrap();
        let folders = [first.clone(), second.clone()];
        let found = |path: &str| within(&folders, path).map(|(folder, file)| (folder.ends_with("tides"), file));
        let (first_here, moon) = found("src/moon.rs").unwrap();
        assert!(first_here && moon.ends_with("tides/src/moon.rs"));
        let sun = second.join("src/sun.rs").to_string_lossy().into_owned();
        assert_eq!(found(&sun).map(|(first_here, _)| first_here), Some(false));
        assert_eq!(found("../secret.txt"), None);
        assert_eq!(found("src"), None);
        assert_eq!(found("src/gone.rs"), None);
        drop(std::fs::remove_dir_all(&home));
    }
}
