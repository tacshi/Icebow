//! Sessions brought in from the agents' own apps: those the person picks when they first set
//! Icebow up, which rest settled as past work, and, while they ask for it, each new one they have
//! in those apps once it goes quiet there, which rests done as news. One its app goes on with
//! later gets what was said there too, until Icebow takes it up: from then on it is Icebow's.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Result, bail};
use icebow_proto::{Bringing, BrowseSort, FileListing, FolderListing, Item, KeptBy, KeptFolder, ProjectId, SessionId};

use super::Sessions;
use crate::{
    agent::{DirectivePiece, split_directives},
    host::shared::{Change, Settings},
    machine::history::{self, App, Past, Said},
    projects,
    store::{Brought, Grown},
};

/// How long a session must have gone unwritten in its app before it is brought: one written to
/// more lately may still be going on there.
const QUIET: Duration = Duration::from_secs(120);
/// How often the apps are looked at for new sessions, while the person asks for them.
const LOOK_EVERY: Duration = Duration::from_secs(60);
/// When the apps were last looked at for new sessions.
const LOOKED: &str = "history-looked";
/// A session that is a copy of one here, by its id in its app: when it was written to as that was
/// found out.
const COPY: &str = "history-copy:";
/// A folder the person chose not to bring sessions from.
const PASSED: &str = "history-passed:";
const LOOKING: Duration = Duration::from_secs(3);
/// How long a listing waits for git to say what changed in it before it goes out unmarked.
const MARKING: Duration = Duration::from_secs(4);
/// What a folder that took too long to list says. On a Mac the usual cause is the system asking
/// whether Icebow may look there; elsewhere there is no such question to answer.
const TOO_SLOW: &str = if cfg!(target_os = "macos") {
    "This Mac may be asking, on its own screen, whether Icebow may look in this folder. Answer it there, then \
     refresh."
} else {
    "This folder took too long to list. Refresh to try again."
};

/// Whether `path` sits inside `home` without passing through any hidden dot-folder (like
/// `~/.claude` or `~/.codex/worktrees/…`). Paths outside `home` (displayed starting with `/`)
/// and `home` itself return `false`.
fn is_under_home_visible(path: &Path, home: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(home) else {
        return false;
    };
    let mut saw_any = false;
    for component in rel.components() {
        match component {
            std::path::Component::Normal(name) => {
                if name.to_string_lossy().starts_with('.') {
                    return false;
                }
                saw_any = true;
            }
            _ => return false,
        }
    }
    saw_any
}

/// Whether `folder` (canonicalized as `canonical`) should be added to Icebow's projects list
/// when bringing in past sessions. Only user-created project folders inside the home directory
/// — not root/system paths (shown starting with `/`) or hidden tool folders like `~/.xxx` —
/// become projects; sessions from other folders are still imported without adding a repo.
fn should_make_project(folder: &Path, canonical: &Path, home: &Path) -> bool {
    if folder.starts_with(home) {
        return is_under_home_visible(folder, home);
    }
    let canon_home = home.canonicalize().map(projects::plain).unwrap_or_else(|_| home.to_path_buf());
    is_under_home_visible(canonical, &canon_home)
}

/// The home folder the agents' own apps keep their sessions under: the person's, or
/// `ICEBOW_AGENT_HISTORY` when given.
fn apps_home() -> Option<PathBuf> {
    if let Some(explicit) = crate::current_host_overrides().and_then(|o| o.agent_history.clone()) {
        return Some(explicit);
    }
    std::env::var_os("ICEBOW_AGENT_HISTORY")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(projects::home_dir)
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |now| now.as_millis() as u64)
}

fn quiet(past: &Past, now_ms: u64) -> bool {
    now_ms.saturating_sub(past.touched_ms) >= QUIET.as_millis() as u64
}

/// Whether `past` was found to be a copy, and nothing was written to it since.
fn still_a_copy(past: &Past, copies: &HashMap<String, u64>) -> bool {
    copies.get(&past.id).is_some_and(|written| past.touched_ms <= *written)
}

/// Expands inline Codex directives (`::browser-complete`, `::code-comment`, `::automation-update`,
/// `:codex-file-citation`, `<proposed_plan>`) in imported Codex messages into structured timeline items.
fn shape_history(app: App, said: Vec<Said>) -> Vec<(u64, Item)> {
    if app != App::Codex {
        return said.into_iter().map(|one| (one.at_ms, one.item)).collect();
    }
    let mut out = Vec::with_capacity(said.len());
    for one in said {
        let Item::Message { text, turn } = one.item else {
            out.push((one.at_ms, one.item));
            continue;
        };
        let mut buf = String::new();
        for piece in split_directives(&text) {
            match piece {
                DirectivePiece::Text(chunk) => buf.push_str(&chunk),
                DirectivePiece::Step(step) => {
                    let before = std::mem::take(&mut buf);
                    let before = before.trim();
                    if !before.is_empty() {
                        out.push((one.at_ms, Item::Note { text: before.to_owned() }));
                    }
                    out.push((one.at_ms, Item::Step { text: step.text, moment: false, detail: Some(step.detail) }));
                }
                DirectivePiece::Proposal(plan) => {
                    let before = std::mem::take(&mut buf);
                    let before = before.trim();
                    if !before.is_empty() {
                        out.push((one.at_ms, Item::Note { text: before.to_owned() }));
                    }
                    out.push((one.at_ms, Item::Proposal { text: plan }));
                }
            }
        }
        let tail = buf.trim();
        if !tail.is_empty() {
            out.push((one.at_ms, Item::Message { text: tail.to_owned(), turn }));
        }
    }
    out
}

/// What the last reply in `said` says first, to show under a session's title.
fn opening_line(said: &[(u64, Item)]) -> String {
    let last = said.iter().rev().find_map(|(_, item)| match item {
        Item::Message { text, .. } => Some(text.as_str()),
        _ => None,
    });
    let line = last.and_then(|text| text.lines().map(str::trim).find(|line| !line.is_empty())).unwrap_or_default();
    line.chars().take(160).collect()
}

/// How many turns `said` holds: the person's words begin each.
fn turns_in(said: &[(u64, Item)]) -> i64 {
    said.iter().filter(|(_, item)| matches!(item, Item::Said { .. })).count() as i64
}

/// The folders the sessions in `found` worked in, the newest first, each with how many each
/// agent's app kept there.
fn folders(found: &[Past]) -> Vec<KeptFolder> {
    let mut kept: Vec<KeptFolder> = Vec::new();
    for past in found {
        let folder = past.project().to_string_lossy().into_owned();
        let at = match kept.iter().position(|known| known.folder == folder) {
            Some(at) => at,
            None => {
                kept.push(KeptFolder { folder, ..KeptFolder::default() });
                kept.len() - 1
            }
        };
        let known = &mut kept[at];
        known.newest_ms = known.newest_ms.max(past.touched_ms);
        match known.agents.iter_mut().find(|by| by.agent == past.app.agent()) {
            Some(by) => by.sessions += 1,
            None => known.agents.push(KeptBy {
                agent: past.app.agent().to_owned(),
                name: past.app.name().to_owned(),
                sessions: 1,
            }),
        }
    }
    for known in &mut kept {
        known.agents.sort_by_key(|by| std::cmp::Reverse(by.sessions));
    }
    kept.sort_by_key(|known| std::cmp::Reverse(known.newest_ms));
    kept
}

impl Sessions {
    /// The sessions the agents' apps kept since `since_ms`, quiet now, that are not here yet.
    fn unbrought(&self, since_ms: u64) -> Result<Vec<Past>> {
        let Some(home) = apps_home() else { return Ok(Vec::new()) };
        let known = self.store().agent_sessions()?;
        let copies = self.copies()?;
        let now = now_ms();
        let found = history::kept_since(&home, since_ms, self.shared.home());
        let new = |past: &Past| !known.contains_key(&past.id) && !still_a_copy(past, &copies) && quiet(past, now);
        Ok(found.into_iter().filter(new).collect())
    }

    /// The copies found so far, by id, and when each was last written to as it was found.
    fn copies(&self) -> Result<HashMap<String, u64>> {
        let kept = Settings::read(&self.shared, |s| s.under(COPY))?;
        Ok(kept
            .into_iter()
            .filter_map(|(key, at)| Some((key.strip_prefix(COPY)?.to_owned(), at.parse().ok()?)))
            .collect())
    }

    /// Whether a session here opens with all of `said`, as when an app or the person copied a
    /// session's file and each copy got an id of its own. When it began only tells which sessions
    /// to compare: every word and its time must match, as one left out by mistake would be lost.
    fn is_here(&self, begun_ms: u64, said: &[(u64, Item)]) -> Result<bool> {
        let store = self.store();
        for session in store.begun_at(begun_ms)? {
            let here = store.items_after(&session, None)?;
            let same = here.iter().zip(said).all(|(here, (at, item))| here.at == *at && here.item == *item);
            if same && here.len() >= said.len() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(in crate::host) async fn kept(self: &Arc<Self>, since_ms: u64) -> Result<Vec<KeptFolder>> {
        let sessions = self.clone();
        let found = tokio::task::spawn_blocking(move || sessions.unbrought(since_ms)).await??;
        Ok(folders(&found))
    }

    /// Brings in, as past work and newest first, the sessions kept since `since_ms` in `chosen`,
    /// and keeps `passed` from being brought in from later. It goes on after this answers, and
    /// tells every device how far it has come.
    pub(in crate::host) fn bring_in(
        self: &Arc<Self>,
        since_ms: u64,
        chosen: Vec<String>,
        passed: Vec<String>,
    ) -> Result<()> {
        Settings::write(&self.shared, |s| {
            for folder in &passed {
                s.set(&format!("{PASSED}{folder}"), "true")?;
            }
            for folder in &chosen {
                s.unset(&format!("{PASSED}{folder}"))?;
            }
            s.set(LOOKED, &now_ms().to_string())
        })?;
        if !self.setup.start_bringing() {
            bail!("Sessions are being brought in already.")
        }
        let sessions = self.clone();
        tokio::task::spawn_blocking(move || {
            let chosen: HashSet<PathBuf> = chosen.into_iter().map(PathBuf::from).collect();
            let found = sessions.unbrought(since_ms).unwrap_or_default();
            let found: Vec<Past> = found.into_iter().filter(|past| chosen.contains(&past.project())).collect();
            for folder in &chosen {
                sessions.make_project(folder);
            }
            let of = found.len() as u32;
            for (done, past) in found.iter().enumerate() {
                sessions.setup.bringing(Some(Bringing { done: done as u32, of }));
                if let Err(why) = sessions.bring(past, true) {
                    eprintln!("icebowd: could not bring in {} from {}: {why:#}", past.id, past.app.name());
                }
            }
            sessions.setup.bringing(None);
        });
        Ok(())
    }

    /// Makes `folder` one of the host's projects, unless it is one, is gone, or is outside the
    /// user's own non-hidden folders under home (e.g. `/tmp/...` or `~/.xxx/...`).
    fn make_project(&self, folder: &Path) {
        let Some(home) = apps_home() else { return };
        let Ok(found) = projects::look_project(&folder.to_string_lossy()) else { return };
        if !should_make_project(folder, &found.path, &home) {
            return;
        }
        let mut store = self.store();
        let Ok(known) = store.projects() else { return };
        if known.iter().any(|project| Path::new(&project.path) == found.path) {
            return;
        }
        let taken: Vec<String> = known.into_iter().map(|project| project.name).collect();
        let name = projects::name(&found.path, &taken);
        if let Ok(Some(added)) = store.add_project(&name, &found) {
            drop(store);
            self.tell(Change::Shell(added));
        }
    }

    /// Brings one past session in, settled as past work or done as news, unless it is here already
    /// under another id.
    fn bring(&self, past: &Past, settled: bool) -> Result<()> {
        let said = shape_history(past.app, past.read()?);
        let turns = turns_in(&said);
        if turns == 0 {
            return Ok(());
        }
        if self.is_here(past.begun_ms, &said)? {
            let written = past.touched_ms.to_string();
            return Settings::write(&self.shared, |s| s.set(&format!("{COPY}{}", past.id), &written));
        }
        let says = opening_line(&said);
        let choice = past.app.agent();
        let agent = self.setup.taking_by(choice).map_or_else(|| past.app.name().to_owned(), |(name, _)| name);
        let folder = if past.folder.is_dir() { past.folder.clone() } else { past.project() };
        let path = folder.to_string_lossy().into_owned();
        let mut store = self.store();
        let known = store.projects()?;
        let name = match known.iter().find(|project| project.path == path) {
            Some(project) => project.name.clone(),
            None => projects::name(&folder, &known.into_iter().map(|project| project.name).collect::<Vec<_>>()),
        };
        let event = store.bring_in(&Brought {
            title: &past.title,
            agent: &agent,
            choice,
            agent_session: &past.id,
            project: (&name, &path),
            said: &said,
            turns,
            says: &says,
            begun_ms: past.begun_ms,
            touched_ms: past.touched_ms,
            settled,
        })?;
        drop(store);
        self.tell(Change::Shell(event));
        Ok(())
    }

    /// Brings what a session's app said in it since it was brought in.
    fn bring_more(&self, past: &Past, grown: &Grown) -> Result<()> {
        let said = shape_history(past.app, past.read()?);
        let more: Vec<(u64, Item)> = said.into_iter().skip(grown.said).collect();
        if more.is_empty() {
            return Ok(());
        }
        let told = (turns_in(&more), opening_line(&more));
        let Some((put, event)) = self.store().bring_more(&grown.session, &more, (told.0, &told.1), past.touched_ms)?
        else {
            return Ok(());
        };
        for timed in put {
            self.tell(Change::Item { session: grown.session.clone(), timed });
        }
        self.tell(Change::Shell(event));
        Ok(())
    }

    /// Once a minute while the person asks for it, brings in each session they had in the
    /// agents' own apps that has gone quiet there since the last look, and what was said since in
    /// each brought in before.
    pub(in crate::host) fn watch_kept(self: &Arc<Self>) {
        let sessions = Arc::downgrade(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(LOOK_EVERY).await;
                let Some(sessions) = sessions.upgrade() else { return };
                if !sessions.setup.bring_in_new() || sessions.setup.is_bringing() {
                    continue;
                }
                let looked = tokio::task::spawn_blocking(move || sessions.look_again()).await;
                if let Ok(Err(why)) = looked {
                    eprintln!("icebowd: could not look for new sessions in the agents' apps: {why:#}");
                }
            }
        });
    }

    fn look_again(&self) -> Result<()> {
        let Some(home) = apps_home() else { return Ok(()) };
        let now = now_ms();
        let (last, passed) = Settings::read(&self.shared, |s| {
            let last: u64 = s.get(LOOKED)?.and_then(|at| at.parse().ok()).unwrap_or(now);
            let passed: HashSet<String> = s
                .under(PASSED)?
                .into_iter()
                .filter_map(|(key, _)| key.strip_prefix(PASSED).map(str::to_owned))
                .collect();
            Ok((last, passed))
        })?;
        let since = last.saturating_sub((QUIET + LOOK_EVERY).as_millis() as u64);
        let known = self.store().agent_sessions()?;
        let copies = self.copies()?;
        for past in history::kept_since(&home, since, self.shared.home()) {
            if !quiet(&past, now) || passed.contains(&*past.project().to_string_lossy()) {
                continue;
            }
            let done = match known.get(&past.id) {
                None if still_a_copy(&past, &copies) => Ok(()),
                None => self.bring(&past, false),
                Some(Some(grown)) if past.touched_ms > grown.touched_ms => self.bring_more(&past, grown),
                Some(_) => Ok(()),
            };
            if let Err(why) = done {
                eprintln!("icebowd: could not bring in {} from {}: {why:#}", past.id, past.app.name());
            }
        }
        Settings::write(&self.shared, |s| s.set(LOOKED, &now.to_string()))
    }

    pub(in crate::host) async fn list_folders(&self, path: Option<String>) -> Result<FolderListing> {
        let projects: Vec<String> = self.store().projects()?.into_iter().map(|project| project.path).collect();
        let asked = path.clone();
        let looked = tokio::task::spawn_blocking(move || match asked {
            Some(path) => projects::listed(&path, &projects),
            None => Ok(projects::places(&projects)),
        });
        match tokio::time::timeout(LOOKING, looked).await {
            Ok(looked) => looked?,
            Err(_) => Ok(FolderListing { at: path, unreadable: Some(TOO_SLOW.to_owned()), ..FolderListing::default() }),
        }
    }

    pub(in crate::host) async fn browse_files(
        &self,
        path: Option<String>,
        session: Option<&SessionId>,
        show_hidden: bool,
        sort: BrowseSort,
    ) -> Result<FileListing> {
        let listing = self.look_through(path, session, show_hidden, sort).await?;
        Ok(FileListing { session: session.cloned(), ..listing })
    }

    async fn look_through(
        &self,
        path: Option<String>,
        session: Option<&SessionId>,
        show_hidden: bool,
        sort: BrowseSort,
    ) -> Result<FileListing> {
        let projects: Vec<String> = self.store().projects()?.into_iter().map(|project| project.path).collect();
        let session_folders = match session {
            Some(session) => self.store().folders(session).unwrap_or_default(),
            None => Vec::new(),
        };
        let asked = path.clone();
        let looked = tokio::task::spawn_blocking(move || match asked {
            Some(path) => projects::browse_files(&path, &projects, show_hidden, sort),
            None => Ok(projects::file_places(&session_folders, &projects)),
        });
        // Git is asked while the folder is listed, so a listing waits for the slower of the two
        // rather than both.
        let changed = path.clone().map(|path| tokio::task::spawn_blocking(move || projects::changed_within(&path)));
        let mut listing = match tokio::time::timeout(LOOKING, looked).await {
            Ok(looked) => looked??,
            Err(_) => {
                return Ok(FileListing { at: path, unreadable: Some(TOO_SLOW.to_owned()), ..FileListing::default() });
            }
        };
        if let Some(session) = session {
            self.results.previews(session, &mut listing);
        }
        let Some(changed) = changed else { return Ok(listing) };
        if listing.unreadable.is_some() {
            return Ok(listing);
        }
        if let Ok(Ok(changed)) = tokio::time::timeout(MARKING, changed).await {
            projects::mark_changed(&mut listing, &changed);
        }
        Ok(listing)
    }

    pub(in crate::host) fn remove_project(&self, project: &ProjectId) -> Result<()> {
        if let Some(found) = self.store().projects()?.into_iter().find(|p| p.id == *project)
            && found.managed
        {
            bail!("{} is a managed repository. Remove it from Managed repos in Settings.", found.name);
        }
        let Some(removed) = self.store().remove_project(project)? else { bail!("That project is not on this host.") };
        self.tell(Change::Shell(removed));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_non_hidden_folders_under_home_become_projects() {
        let home = Path::new("/Users/alice");
        assert!(should_make_project(
            Path::new("/Users/alice/Code/icebow"),
            Path::new("/Users/alice/Code/icebow"),
            home
        ));
        assert!(should_make_project(
            Path::new("/Users/alice/Code/my.app"),
            Path::new("/Users/alice/Code/my.app"),
            home
        ));
        // Home directory itself is not a project.
        assert!(!should_make_project(home, home, home));
        // Paths outside home (displayed starting with `/`) are ignored as repos.
        assert!(!should_make_project(Path::new("/"), Path::new("/"), home));
        assert!(!should_make_project(Path::new("/tmp/scratch"), Path::new("/private/tmp/scratch"), home));
        assert!(!should_make_project(Path::new("/var/folders/abc"), Path::new("/private/var/folders/abc"), home));
        assert!(!should_make_project(Path::new("/Users/bob/Code/app"), Path::new("/Users/bob/Code/app"), home));
        // Hidden folders under home (`~/.xxx` or nested `.xxx`) are ignored as repos.
        assert!(!should_make_project(Path::new("/Users/alice/.claude"), Path::new("/Users/alice/.claude"), home));
        assert!(!should_make_project(
            Path::new("/Users/alice/.codex/worktrees/1234/icebow"),
            Path::new("/Users/alice/.codex/worktrees/1234/icebow"),
            home
        ));
        assert!(!should_make_project(
            Path::new("/Users/alice/.icebow/worktrees/w1/repo"),
            Path::new("/Users/alice/.icebow/worktrees/w1/repo"),
            home
        ));
        assert!(!should_make_project(
            Path::new("/Users/alice/Code/app/.worktrees/feat"),
            Path::new("/Users/alice/Code/app/.worktrees/feat"),
            home
        ));
        // Symlink inside visible home folder pointing outside home still counts as user folder.
        assert!(should_make_project(
            Path::new("/Users/alice/work/icebow"),
            Path::new("/Volumes/SSD/work/icebow"),
            home
        ));
        // Symlink inside hidden dot-folder pointing into visible home folder is still ignored.
        assert!(!should_make_project(
            Path::new("/Users/alice/.codex/link"),
            Path::new("/Users/alice/Code/icebow"),
            home
        ));
    }

    #[test]
    fn imported_codex_history_shapes_directives_without_losing_text() {
        let raw = vec![
            Said {
                at_ms: 1,
                item: Item::Said {
                    delivery: None,
                    text: "Check the layout".to_owned(),
                    about: Vec::new(),
                    from: None,
                    files: Vec::new(),
                },
            },
            Said {
                at_ms: 2,
                item: Item::Message {
                    turn: 1,
                    text: "Checked screenshot. ::browser-complete{title=\"Checked available workspace access\"}::code-comment{title=\"Fix overlap\" path=\"src/ui.rs\" line=\"12\"}::automation-update{title=\"Synced digest\"}<proposed_plan>\n# Plan\n1. Patch :codex-file-citation{path=\"src/ui.rs\" line=\"12\"}\n</proposed_plan>See :codex-file-citation{path=\"src/ui.rs\" line=\"12\"}."
                        .to_owned(),
                },
            },
        ];
        let items: Vec<String> = shape_history(App::Codex, raw)
            .into_iter()
            .map(|(_, item)| match item {
                Item::Said { text, .. } => format!("person: {text}"),
                Item::Note { text } => format!("note: {text}"),
                Item::Step { text, detail, .. } => {
                    let kind = detail.and_then(|d| d.kind);
                    format!("step({kind:?}): {text}")
                }
                Item::Proposal { text } => format!("proposal: {text}"),
                Item::Message { text, .. } => format!("agent: {text}"),
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            items,
            [
                "person: Check the layout",
                "note: Checked screenshot.",
                "step(Some(Web)): Checked available workspace access",
                "step(Some(Comment)): Fix overlap",
                "step(Some(Automation)): Synced digest",
                "proposal: # Plan\n1. Patch [@ui.rs:12](src/ui.rs#L12)",
                "agent: See [@ui.rs:12](src/ui.rs#L12).",
            ]
        );
    }
}
