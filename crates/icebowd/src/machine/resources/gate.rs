//! The queue of rustc-gate on this computer: which Rust workspace-crate compiles run, and which wait
//! for their turn.
//!
//! rustc-gate is a Cargo `rustc-workspace-wrapper` that lets as many workspace-crate compiles run at
//! a time as the computer's free RAM holds, across every session and worktree: each can take gigabytes.
//! While one of its processes lives it keeps `active/<pid>.lock` locked, and says how it stands in
//! `active/<pid>.status`: `waiting` or `compiling`, since when in Unix seconds, the crate, and the
//! folder Cargo ran it in, separated by tabs. A status whose lock nobody holds was left by a process
//! that died, and goes.

use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Compile {
    compiling: bool,
    since_secs: u64,
    krate: String,
    folder: String,
}

/// Where rustc-gate keeps its locks, as it finds the folder itself.
fn dir() -> PathBuf {
    if let Some(dir) = env::var_os("RUSTC_GATE_DIR") {
        return PathBuf::from(dir);
    }
    env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(env::temp_dir).join("rustc-gate")
}

/// The compiles rustc-gate runs or holds back now: none where it is not used.
pub(super) fn compiles() -> Vec<Compile> {
    compiles_in(&dir().join("active"))
}

fn compiles_in(active: &Path) -> Vec<Compile> {
    let Ok(entries) = fs::read_dir(active) else { return Vec::new() };
    let mut all = Vec::new();
    for status in entries.flatten().map(|entry| entry.path()) {
        if status.extension() != Some(OsStr::new("status")) {
            continue;
        }
        let lock = status.with_extension("lock");
        if !alive(&lock) {
            let _ = fs::remove_file(&status);
            let _ = fs::remove_file(&lock);
            continue;
        }
        if let Some(compile) = fs::read_to_string(&status).ok().as_deref().and_then(parse) {
            all.push(compile);
        }
    }
    all.sort_by(|a, b| b.compiling.cmp(&a.compiling).then(a.since_secs.cmp(&b.since_secs)));
    all
}

/// Whether the process that wrote a status still holds its lock.
fn alive(lock: &Path) -> bool {
    let Ok(file) = File::options().write(true).open(lock) else { return false };
    file.try_lock().is_err()
}

fn parse(text: &str) -> Option<Compile> {
    let mut fields = text.trim_end_matches(['\r', '\n']).splitn(4, '\t');
    let compiling = match fields.next()? {
        "compiling" => true,
        "waiting" => false,
        _ => return None,
    };
    let since_secs = fields.next()?.parse().ok()?;
    let krate = fields.next().filter(|krate| !krate.is_empty())?.to_owned();
    let folder = fields.next().unwrap_or_default().to_owned();
    Some(Compile { compiling, since_secs, krate, folder })
}

/// Where a compile runs, for an agent: the Icebow session whose worktree it is in, or else the
/// folder's name.
fn place(folder: &str) -> &str {
    let parts: Vec<&str> = folder.split(['/', '\\']).filter(|part| !part.is_empty()).collect();
    if let Some(at) = parts.iter().position(|part| *part == "worktrees")
        && let Some(session) = parts.get(at + 1)
    {
        return session;
    }
    parts.last().copied().unwrap_or("an unknown folder")
}

fn for_how_long(since_secs: u64, now_secs: u64) -> String {
    match now_secs.saturating_sub(since_secs) / 60 {
        0 => "under a minute".to_owned(),
        minutes => format!("{minutes} min"),
    }
}

/// The compiles in a line for an agent deciding whether to start a Rust build: `None` when none run.
pub(super) fn told(compiles: &[Compile], now_secs: u64) -> Option<String> {
    let one = |compile: &Compile| {
        format!("{} in {} for {}", compile.krate, place(&compile.folder), for_how_long(compile.since_secs, now_secs))
    };
    let compiling: Vec<String> = compiles.iter().filter(|compile| compile.compiling).map(one).collect();
    let waiting: Vec<String> = compiles.iter().filter(|compile| !compile.compiling).map(one).collect();
    let mut parts = Vec::new();
    if !compiling.is_empty() {
        parts.push(format!("compiling {}", compiling.join(", ")));
    }
    if !waiting.is_empty() {
        parts.push(format!("{} waiting: {}", waiting.len(), waiting.join(", ")));
    }
    if parts.is_empty() {
        return None;
    }
    let mut line = format!("Rust compiles (rustc-gate): {}.", parts.join("; "));
    if !waiting.is_empty() {
        line.push_str(" A Rust build that seems stuck may be queued here: let it wait rather than start another.");
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(compiling: bool, since_secs: u64, krate: &str, folder: &str) -> Compile {
        Compile { compiling, since_secs, krate: krate.to_owned(), folder: folder.to_owned() }
    }

    #[test]
    fn reads_live_compiles_and_clears_ones_left_by_dead_processes() {
        let active = env::temp_dir().join(format!("icebow-gate-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&active);
        fs::create_dir_all(&active).unwrap();

        let held = File::create(active.join("1.lock")).unwrap();
        held.lock().unwrap();
        fs::write(active.join("1.status"), "compiling\t100\ticebowd (test)\t/w/worktrees/w-abc/Icebow\n").unwrap();
        fs::write(active.join("2.lock"), "").unwrap();
        fs::write(active.join("2.status"), "waiting\t90\ticebow\t/w/Icebow\n").unwrap();
        fs::write(active.join("3.status"), "waiting\t95\ticebow\t/w/Icebow\n").unwrap();

        let found = compiles_in(&active);
        assert_eq!(found, vec![compile(true, 100, "icebowd (test)", "/w/worktrees/w-abc/Icebow")]);
        for gone in ["2.status", "2.lock", "3.status"] {
            assert!(!active.join(gone).exists(), "{gone} should be cleared");
        }

        drop(held);
        let _ = fs::remove_dir_all(&active);
    }

    #[test]
    fn parses_only_whole_statuses() {
        assert_eq!(parse("waiting\t5\ticebow\tC:\\x\r\n"), Some(compile(false, 5, "icebow", "C:\\x")));
        assert_eq!(parse("compiling\t5\ticebow"), Some(compile(true, 5, "icebow", "")));
        assert_eq!(parse("linking\t5\ticebow\t/x"), None);
        assert_eq!(parse("waiting\tsoon\ticebow\t/x"), None);
        assert_eq!(parse("waiting\t5\t\t/x"), None);
    }

    #[test]
    fn names_the_session_whose_worktree_compiles() {
        assert_eq!(place(r"C:\Users\Rocky\.icebow\worktrees\w-x94cba\Icebow"), "w-x94cba");
        assert_eq!(place("/Users/rocky/.icebow/worktrees/w-6ax9x4/Icebow/"), "w-6ax9x4");
        assert_eq!(place("/Users/rocky/src/Icebow"), "Icebow");
    }

    #[test]
    fn tells_who_compiles_and_who_waits() {
        assert_eq!(told(&[], 1_000), None);
        let queue = [
            compile(true, 760, "icebowd (test)", "/h/worktrees/w-6ax9x4/Icebow"),
            compile(false, 880, "icebow", "/h/worktrees/w-x2yfvm/Icebow"),
            compile(false, 990, "icebowd", "/h/worktrees/w-17fwfp/Icebow"),
        ];
        assert_eq!(
            told(&queue, 1_000).unwrap(),
            "Rust compiles (rustc-gate): compiling icebowd (test) in w-6ax9x4 for 4 min; 2 waiting: icebow in \
             w-x2yfvm for 2 min, icebowd in w-17fwfp for under a minute. A Rust build that seems stuck may be \
             queued here: let it wait rather than start another."
        );
        assert_eq!(
            told(&queue[..1], 1_000).unwrap(),
            "Rust compiles (rustc-gate): compiling icebowd (test) in w-6ax9x4 for 4 min."
        );
    }
}
