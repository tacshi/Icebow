//! Where the sessions here ran, and so which of them a search looks in, and which file of a repository a
//! path one of them used is.

use std::collections::HashMap;

use anyhow::Result;
use rusqlite::Connection;

use super::{PastFound, PastSession, Reach, listed};
use crate::projects::home_dir;

/// How many sessions one search names.
const NAMED: usize = 10;
/// How many other projects it tells of.
const ELSEWHERE: usize = 5;
struct Place {
    /// The project's own folder, and the one the session ran in, which may be a worktree of it.
    path: String,
    folder: String,
    name: String,
    /// What the project was called when the session ran in it.
    was: String,
}

/// Where the sessions here ran, and which of them a search looks in.
pub(super) struct Scope<'a> {
    reach: &'a Reach,
    places: HashMap<String, Vec<Place>>,
}

impl<'a> Scope<'a> {
    pub(super) fn of(db: &Connection, reach: &'a Reach) -> Result<Self> {
        Ok(Self { reach, places: places(db)? })
    }

    fn places(&self, session: &str) -> &[Place] {
        self.places.get(session).map_or(&[], Vec::as_slice)
    }

    fn asking(&self) -> &[Place] {
        self.places(&self.reach.asking)
    }

    fn fits(&self, place: &Place) -> bool {
        match self.reach.project.as_deref() {
            Some(named) => {
                let folder = place.path.trim_end_matches(['/', '\\']);
                [place.name.as_str(), &place.was, folder].iter().any(|one| one.eq_ignore_ascii_case(named))
            }
            None => self.asking().iter().any(|own| own.path == place.path),
        }
    }

    /// The project `session` is told of under, if it is not looked in; no answer if it has none.
    pub(super) fn elsewhere(&self, session: &str) -> Option<Option<String>> {
        if self.holds(session) { Some(None) } else { Some(Some(self.places(session).first()?.name.clone())) }
    }

    /// The path in its repository of a file as a step of `session` has it, and the project that is, if it
    /// is not one looked in.
    pub(super) fn locate(&self, session: &str, file: &str) -> Option<(String, Option<String>)> {
        let (place, path) = in_repository(file, self.places(session).iter())?;
        Some((path, (!self.fits(place)).then(|| place.name.clone())))
    }

    /// The path in its repository of the file an agent asks for, which may give it in full.
    pub(super) fn wanted(&self, file: &str) -> Option<String> {
        if !is_absolute(file) && !file.starts_with("~/") {
            return Some(slashed(file).trim_start_matches("./").to_owned());
        }
        let fitting = self.places.values().flatten().filter(|place| self.fits(place));
        let found = in_repository(file, self.asking().iter()).or_else(|| in_repository(file, fitting));
        found.map(|(_, path)| path)
    }

    /// Whether `session` is looked in: one in no project is by another in none.
    pub(super) fn holds(&self, session: &str) -> bool {
        let places = self.places(session);
        let in_none = places.is_empty() && self.reach.project.is_none() && self.asking().is_empty();
        in_none || places.iter().any(|place| self.fits(place))
    }

    /// Whether what happened in `session` at `at_ms` is out of reach wherever it ran.
    pub(super) fn passes_over(&self, session: &str, at_ms: u64) -> bool {
        session == self.reach.asking || at_ms < self.reach.since_ms
    }

    /// Names the latest of `hits`, which has each session once, and counts the rest.
    pub(super) fn sift<T>(&self, db: &Connection, mut hits: Vec<Hit<T>>) -> Result<PastFound<T>> {
        hits.sort_by_key(|hit| std::cmp::Reverse(hit.at_ms));
        let mut found = PastFound { sessions: Vec::new(), more: 0, elsewhere: Vec::new() };
        let mut elsewhere: HashMap<String, usize> = HashMap::new();
        for hit in hits {
            if self.passes_over(&hit.session, hit.at_ms) {
                continue;
            }
            if let Some(project) = hit.elsewhere {
                *elsewhere.entry(project).or_default() += 1;
            } else if found.sessions.len() == NAMED {
                found.more += 1;
            } else if let Some(session) = self.told_of(db, &hit.session, hit.at_ms)? {
                found.sessions.push((session, hit.what));
            }
        }
        found.elsewhere = elsewhere.into_iter().collect();
        found.elsewhere.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        found.elsewhere.truncate(ELSEWHERE);
        Ok(found)
    }

    pub(super) fn told_of(&self, db: &Connection, session: &str, at_ms: u64) -> Result<Option<PastSession>> {
        let projects = names(self.places(session));
        Ok(listed(db, session)?.map(|(_, told, _)| PastSession { projects, at_ms, ..told }))
    }
}

/// Something found in a session.
pub(super) struct Hit<T> {
    pub session: String,
    pub at_ms: u64,
    /// The project it is in, if that is not one looked in.
    pub elsewhere: Option<String>,
    pub what: T,
}

/// The projects each session ran in, a worktree counting as the project it was made from.
fn places(db: &Connection) -> Result<HashMap<String, Vec<Place>>> {
    let mut of = db.prepare(
        "SELECT COALESCE(s.public_id, 'w' || s.id), COALESCE(sp.origin, sp.path), COALESCE(p.name, sp.name), sp.name,
             sp.path
         FROM session_projects sp JOIN sessions s ON s.id = sp.session_id
         LEFT JOIN projects p ON p.path = COALESCE(sp.origin, sp.path)
         ORDER BY sp.session_id, sp.position",
    )?;
    let mut rows = of.query([])?;
    let mut places: HashMap<String, Vec<Place>> = HashMap::new();
    while let Some(row) = rows.next()? {
        let place = Place { path: row.get(1)?, name: row.get(2)?, was: row.get(3)?, folder: row.get(4)? };
        places.entry(row.get(0)?).or_default().push(place);
    }
    Ok(places)
}

/// The names of the projects `session` ran in.
pub(super) fn projects_of(db: &Connection, session: &str) -> Result<Vec<String>> {
    Ok(places(db)?.get(session).map_or_else(Vec::new, |places| names(places)))
}

fn names(places: &[Place]) -> Vec<String> {
    places.iter().map(|place| place.name.clone()).collect()
}

fn is_absolute(path: &str) -> bool {
    path.starts_with('/') || path.as_bytes().get(1) == Some(&b':')
}

fn slashed(path: &str) -> String {
    path.replace('\\', "/").trim_end_matches('/').to_owned()
}

/// Which of `places` the file at `path` is in, and its path there. A session's worktree is removed once
/// merged and its place kept as the project's own folder, so a worktree's path is also known by its
/// shape: `\u{2026}/worktrees/<session>/<repository>/\u{2026}`.
fn in_repository<'a>(path: &str, places: impl Iterator<Item = &'a Place> + Clone) -> Option<(&'a Place, String)> {
    let mut path = slashed(path);
    if let (Some(rest), Some(home)) = (path.strip_prefix("~/"), home_dir()) {
        path = format!("{}/{rest}", slashed(&home.to_string_lossy()));
    }
    if !is_absolute(&path) {
        return Some((places.clone().next()?, path.trim_start_matches("./").to_owned()));
    }
    let under = |root: &str| Some(path.strip_prefix(&slashed(root))?.strip_prefix('/')?.to_owned());
    // The shortest is of the innermost folder.
    let within = places
        .clone()
        .flat_map(|place| [&place.folder, &place.path].map(|root| (place, under(root))))
        .filter_map(|(place, rest)| Some((place, rest?)))
        .min_by_key(|(_, rest)| rest.len());
    if within.is_some() {
        return within;
    }
    let mut parts = path.split('/').skip_while(|part| !matches!(*part, "worktrees" | ".worktrees")).skip(2);
    let repository = parts.next()?;
    let rest = parts.collect::<Vec<_>>().join("/");
    let named = |root: &str| slashed(root).rsplit('/').next() == Some(repository);
    let place = places.clone().find(|place| named(&place.path) || named(&place.folder))?;
    (!rest.is_empty()).then_some((place, rest))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_known_by_its_path_in_the_repository_wherever_it_was_checked_out() {
        let place = |path: &str, folder: &str| Place {
            path: path.into(),
            folder: folder.into(),
            name: String::new(),
            was: String::new(),
        };
        let places = [place("/code/web", "/trees/worktrees/w2/web"), place("/code/web/api", "/code/web/api")];
        let found = |path: &str| in_repository(path, places.iter()).map(|(place, rest)| (place.path.as_str(), rest));
        let web = |rest: &str| Some(("/code/web", rest.to_owned()));
        assert_eq!(found("/code/web/src/a.rs"), web("src/a.rs"));
        assert_eq!(found("/trees/worktrees/w2/web/src/a.rs"), web("src/a.rs"));
        assert_eq!(found("/gone/worktrees/w9/web/src/a.rs"), web("src/a.rs"), "a worktree removed since");
        assert_eq!(found("./src/a.rs"), web("src/a.rs"));
        assert_eq!(found("/code/web/api/b.rs"), Some(("/code/web/api", "b.rs".to_owned())), "the innermost");
        for outside in ["/tmp/a.rs", "/gone/worktrees/w9/other/src/a.rs", "/gone/worktrees/w9/web", "/code/webs/a.rs"] {
            assert_eq!(found(outside), None, "{outside}");
        }
        let windows = [place(r"C:\code\web", r"C:\code\web")];
        let (_, rest) = in_repository(r"C:\code\web\src\a.rs", windows.iter()).unwrap();
        assert_eq!(rest, "src/a.rs");
    }
}
