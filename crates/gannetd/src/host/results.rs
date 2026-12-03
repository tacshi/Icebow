//! What a session leaves to look at: the files its agent handed over or was given, and its changes,
//! each behind a door of its own, and opened in the person's editor.

use std::{
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Context, Result, bail};
use gannet_proto::{HandedFile, Opener, SessionId, ShownFile};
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
#[cfg(test)]
fn within(folders: &[PathBuf], path: &str) -> Option<(PathBuf, PathBuf)> {
    let file = folders.first()?.join(path).canonicalize().ok().filter(|file| file.is_file())?;
    folders.iter().find_map(|folder| {
        let folder = folder.canonicalize().ok()?;
        file.starts_with(&folder).then(|| (folder, file.clone()))
    })
}

const MAX_READ_FILE: usize = 400 * 1024;
const MOST_SHOWN_IMAGE: u64 = 16 * 1024 * 1024;

/// Splits an optional `#L10` or `#L10-L20` fragment from a linked file address.
fn split_fragment(raw: &str) -> (&str, Option<(u32, u32)>) {
    let (before, frag) = match raw.split_once('#') {
        Some((before, frag)) => (before, Some(frag)),
        None => (raw, None),
    };
    let before = before.split_once('?').map_or(before, |(path, _)| path);
    let lines = frag.and_then(parse_line_fragment);
    (before, lines)
}

fn parse_line_fragment(frag: &str) -> Option<(u32, u32)> {
    let rest = frag.strip_prefix('L').or_else(|| frag.strip_prefix('l'))?;
    match rest.split_once('-') {
        Some((start, end)) => {
            let start = start.parse::<u32>().ok().filter(|&n| n > 0)?;
            let end = end.strip_prefix('L').or_else(|| end.strip_prefix('l')).unwrap_or(end);
            let end = end.parse::<u32>().ok().filter(|&n| n > 0)?;
            Some((start.min(end), start.max(end)))
        }
        None => {
            let line = rest.parse::<u32>().ok().filter(|&n| n > 0)?;
            Some((line, line))
        }
    }
}

/// Directories outside a session's project folders that agents legitimately write user-facing
/// artifacts into (such as Antigravity's `brain/` walkthroughs and plans, Claude's plans, and
/// this session's handed/received folders).
fn extra_readable_roots(gannet_home: &Path, user_home: Option<&Path>, session: &SessionId) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(home) = user_home {
        roots.push(home.join(".gemini").join("antigravity-cli").join("brain"));
        roots.push(home.join(".gemini").join("antigravity").join("brain"));
        roots.push(home.join(".claude").join("plans"));
    }
    if attached::valid_session(session) {
        roots.push(gannet_home.join("handed").join(&session.0));
        roots.push(gannet_home.join("received").join(&session.0));
    }
    roots
}

struct ReadableFile {
    folder: PathBuf,
    file: PathBuf,
    lines: Option<(u32, u32)>,
}

/// Resolves a linked file path (a `file://` URL, `~/` path, absolute path, or path relative to the
/// session's first folder) if and only if it is an existing file inside `folders` or `extra_roots`.
fn resolve_readable(
    folders: &[PathBuf],
    extra_roots: &[PathBuf],
    user_home: Option<&Path>,
    raw_path: &str,
) -> Option<ReadableFile> {
    let (clean, lines) = split_fragment(raw_path.trim());
    if clean.is_empty() {
        return None;
    }
    let candidate = if let Some(path) = attached::path_at(clean) {
        path
    } else if let Some(rest) = clean.strip_prefix("~/") {
        user_home?.join(rest)
    } else if clean.contains("://") {
        return None;
    } else {
        folders.first()?.join(clean)
    };
    let file = candidate.canonicalize().ok().filter(|file| file.is_file())?;
    if let Some((folder, file)) = folders.iter().find_map(|folder| {
        let folder = folder.canonicalize().ok()?;
        file.starts_with(&folder).then(|| (folder, file.clone()))
    }) {
        return Some(ReadableFile { folder, file, lines });
    }
    let allowed = extra_roots.iter().any(|root| root.canonicalize().is_ok_and(|root| file.starts_with(&root)));
    if !allowed {
        return None;
    }
    let folder = file.parent().map(Path::to_path_buf).unwrap_or_else(|| file.clone());
    Some(ReadableFile { folder, file, lines })
}

fn clean_display_path(path: &Path) -> String {
    let written = path.to_string_lossy();
    if cfg!(windows)
        && let Some(plain) = written.strip_prefix(r"\\?\")
        && plain.as_bytes().get(1..3) == Some(b":\\")
    {
        return plain.to_owned();
    }
    written.into_owned()
}

fn image_mime_for(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_string_lossy().to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

fn is_markdown_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx"))
}

fn language_for(path: &Path) -> &'static str {
    match path.extension().and_then(|ext| ext.to_str()).unwrap_or_default().to_ascii_lowercase().as_str() {
        "rs" => "rust",
        "ts" => "ts",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" => "js",
        "jsx" => "jsx",
        "py" => "python",
        "go" => "go",
        "json" | "jsonc" => "json",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "sh" | "bash" | "zsh" => "bash",
        "ps1" => "powershell",
        "html" | "htm" => "html",
        "css" => "css",
        "scss" => "scss",
        "sql" => "sql",
        "swift" => "swift",
        "kt" | "kts" => "kotlin",
        "dart" => "dart",
        "c" | "h" => "c",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" => "cpp",
        "java" => "java",
        "rb" => "ruby",
        "xml" | "svg" | "plist" => "xml",
        "diff" | "patch" => "diff",
        "ini" | "cfg" | "conf" => "ini",
        _ => "",
    }
}

fn read_utf8_capped(path: &Path, max_bytes: usize) -> Result<(String, bool)> {
    let file = std::fs::File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    let mut bytes = Vec::new();
    file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    let cut = bytes.len() > max_bytes;
    if cut {
        bytes.truncate(max_bytes);
    }
    let sample = &bytes[..bytes.len().min(8192)];
    if sample.contains(&0) {
        bail!("Binary files cannot be displayed here.");
    }
    if cut {
        while !bytes.is_empty() && std::str::from_utf8(&bytes).is_err() {
            bytes.pop();
        }
        if let Some(newline) = bytes.iter().rposition(|&b| b == b'\n')
            && bytes.len() - newline <= 1024
        {
            bytes.truncate(newline + 1);
        }
    }
    let text = String::from_utf8(bytes)
        .map_err(|_| anyhow::anyhow!("That file is not plain text and cannot be displayed here."))?;
    Ok((text, cut))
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

    /// The file kept beside `session` at `at` by `name`: a picture it shows, or one another
    /// session let it show, or a file sent with one of its messages.
    pub(super) fn kept_for(&self, session: &SessionId, at: &str, name: &str) -> Option<PathBuf> {
        if let Some(shown) = attached::shown_file(self.shared.home(), session, at, name) {
            return Some(shown);
        }
        if let Some(owner) = self.store().picture_owner(session, at, name).ok()? {
            return attached::shown_file(self.shared.home(), &owner, "shown", name);
        }
        let attached = self.attached_files(session);
        attached.iter().any(|file| file.at == at && file.name == name).then_some(())?;
        attached::kept_file(self.shared.home(), at, name)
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
                Some((at, name)) => host.kept_for(&of, at, name).map(Told::File),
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

    /// Opens `path`, a file of `session`'s folders or agent artifact folders, in the editor this
    /// host opens things in. Only allowed files, and only in an editor: what opens it never runs it.
    pub(super) fn open_file(&self, session: &SessionId, path: &str, screen: Screen) -> Result<()> {
        if screen == Screen::Elsewhere {
            bail!("A file opens on the computer its session runs on.")
        }
        let editor = self.editor(screen).context("This computer has no editor Gannet opens files in.")?;
        let folders = self.store().folders(session)?;
        let user_home = crate::projects::home_dir();
        let extra = extra_readable_roots(self.shared.home(), user_home.as_deref(), session);
        let ReadableFile { folder, file, lines } = resolve_readable(&folders, &extra, user_home.as_deref(), path)
            .context("That file cannot be opened from this session.")?;
        editor.open(&folder, &[(file, lines.map(|(start, _)| start))])
    }

    /// Reads `path`, a linked file of `session`'s folders or agent artifact folders (such as
    /// Antigravity's `walkthrough.md`), so any device can display it inside Gannet.
    pub(super) fn read_file(&self, session: &SessionId, path: &str, screen: Screen) -> Result<ShownFile> {
        if !attached::valid_session(session) || self.store().summary(session)?.is_none() {
            bail!("That session is no longer on this host.")
        }
        let folders = self.store().folders(session)?;
        let user_home = crate::projects::home_dir();
        let extra = extra_readable_roots(self.shared.home(), user_home.as_deref(), session);
        let ReadableFile { file, lines, .. } = resolve_readable(&folders, &extra, user_home.as_deref(), path)
            .context("That file is not available to display from this session.")?;
        let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| "File".into());
        let display_path = clean_display_path(&file);
        let can_open = self.editor(screen).is_some();
        if let Some(mime) = image_mime_for(&file) {
            let meta = std::fs::metadata(&file)?;
            if meta.len() > MOST_SHOWN_IMAGE {
                bail!("That image is too large to display here.");
            }
            let bytes = std::fs::read(&file)?;
            let read = file.to_string_lossy();
            let kept = attached::keep_shown(self.shared.home(), session, mime, &bytes, Some(&read))?
                .or(attached::keep_shown(self.shared.home(), session, mime, &bytes, None)?)
                .context("That image could not be prepared to display.")?;
            return Ok(ShownFile {
                name: name.clone(),
                path: display_path,
                text: format!("![{name}]({})", kept.in_words()),
                markdown: true,
                language: String::new(),
                cut: false,
                lines: None,
                can_open,
            });
        }
        let (text, cut) = read_utf8_capped(&file, MAX_READ_FILE)?;
        let markdown = is_markdown_file(&file);
        let text =
            if markdown { attached::keep_pictures_in(self.shared.home(), session, file.parent(), &text) } else { text };
        let language = if markdown { String::new() } else { language_for(&file).to_owned() };
        Ok(ShownFile { name, path: display_path, text, markdown, language, cut, lines, can_open })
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

    #[test]
    fn linked_file_addresses_parse_line_fragments_and_respect_allowed_roots() {
        assert_eq!(split_fragment("file:///a/walkthrough.md"), ("file:///a/walkthrough.md", None));
        assert_eq!(split_fragment("file:///a/host.rs#L10"), ("file:///a/host.rs", Some((10, 10))));
        assert_eq!(split_fragment("file:///a/host.rs#L10-L25"), ("file:///a/host.rs", Some((10, 25))));
        assert_eq!(split_fragment("file:///a/host.rs#L25-10"), ("file:///a/host.rs", Some((10, 25))));

        let tmp = std::env::temp_dir().join(format!("gannet-readable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let project = tmp.join("project");
        let user_home = tmp.join("user");
        let gannet_home = tmp.join("gannet");
        let brain = user_home.join(".gemini/antigravity-cli/brain/conv-1");
        let ssh = user_home.join(".ssh");
        for dir in [&project, &brain, &ssh, &gannet_home] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let walkthrough = brain.join("walkthrough.md");
        let code = project.join("main.rs");
        let secret = ssh.join("id_rsa");
        std::fs::write(&walkthrough, "# Walkthrough\nAll done.").unwrap();
        std::fs::write(&code, "fn main() {}\n").unwrap();
        std::fs::write(&secret, "PRIVATE KEY").unwrap();

        let session = SessionId("w61".into());
        let extra = extra_readable_roots(&gannet_home, Some(&user_home), &session);
        let folders = [project.clone()];

        let url = format!("{}#L1-L2", attached::address(&walkthrough));
        let found = resolve_readable(&folders, &extra, Some(&user_home), &url).unwrap();
        assert_eq!(found.file, walkthrough.canonicalize().unwrap());
        assert_eq!(found.lines, Some((1, 2)));

        let code_url = attached::address(&code);
        let found = resolve_readable(&folders, &extra, Some(&user_home), &code_url).unwrap();
        assert_eq!(found.folder, project.canonicalize().unwrap());
        assert_eq!(found.file, code.canonicalize().unwrap());

        let secret_url = attached::address(&secret);
        assert!(
            resolve_readable(&folders, &extra, Some(&user_home), &secret_url).is_none(),
            "files outside project and artifact roots must be rejected"
        );

        let (text, cut) = read_utf8_capped(&walkthrough, 1024).unwrap();
        assert_eq!(text, "# Walkthrough\nAll done.");
        assert!(!cut);
        let (short, cut) = read_utf8_capped(&walkthrough, 10).unwrap();
        assert_eq!(short, "# Walkthro");
        assert!(cut);

        let bin = project.join("blob.bin");
        std::fs::write(&bin, [0_u8, 1, 2, 3]).unwrap();
        assert!(read_utf8_capped(&bin, 1024).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
