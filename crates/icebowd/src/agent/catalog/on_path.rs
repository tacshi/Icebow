//! Where the agents' programs are on this computer's `PATH`.

use std::{
    collections::HashMap,
    ffi::OsString,
    path::PathBuf,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use crate::machine::program;

/// How long the answers hold. What the agents offer is asked for at every change of a setting, often
/// several in a row, and looks for the same programs over and over: each through all of the `PATH`.
const HOLDS: Duration = Duration::from_secs(3);

static KNOWN: Mutex<Option<Known>> = Mutex::new(None);

struct Known {
    path: Option<OsString>,
    since: Instant,
    programs: HashMap<String, Option<PathBuf>>,
}

/// The program called `name`, as of the last few seconds.
pub(super) fn on_path(name: &str) -> Option<PathBuf> {
    known_or(name, std::env::var_os("PATH"), || program::on_path(name))
}

/// The program called `name` on `path` if that is known, or the one `look` finds.
fn known_or(name: &str, path: Option<OsString>, look: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    let since = {
        let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
        if known.as_ref().is_some_and(|known| known.path != path || known.since.elapsed() >= HOLDS) {
            *known = None;
        }
        let known = known.get_or_insert_with(|| Known { path, since: Instant::now(), programs: HashMap::new() });
        if let Some(program) = known.programs.get(name) {
            return program.clone();
        }
        known.since
    };
    let program = look();
    // What was found on one `PATH` says nothing of another, nor of this one once all are looked for again.
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = known.as_mut().filter(|known| known.since == since) {
        known.programs.insert(name.to_owned(), program.clone());
    }
    program
}

/// Has each looked for again, as one may have been installed.
pub(super) fn look_again() {
    *KNOWN.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_found_on_one_path_is_not_taken_for_one_of_another() {
        let (old, new) = (Some(OsString::from("old")), Some(OsString::from("new")));
        let found = known_or("tool-of-the-old", old, || {
            // Meanwhile the `PATH` changes, and something is looked for on that.
            known_or("other-tool", new.clone(), || None);
            Some(PathBuf::from("old/tool"))
        });
        assert_eq!(found, Some(PathBuf::from("old/tool")));
        assert_eq!(known_or("tool-of-the-old", new, || None), None);
    }
}
