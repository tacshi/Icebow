//! Sessions the person had with an agent in that agent's own app, as the app keeps them on this
//! computer: Claude Code's terminal and desktop app, and Codex's. Each is found cheaply (where it
//! worked, what it was about, when) to be offered for bringing into Gannet, and read in full only
//! once brought in, into the person's words and the agent's replies. The same agent takes it up
//! again in Gannet by its own id for it.
//!
//! Sessions other programs started through these agents (Gannet itself among them) are not the
//! person's own conversations in those apps, so they are passed over.

mod claude;
mod codex;

use std::{
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use anyhow::Result;
use gannet_proto::Item;
use serde_json::Value;

/// The longest a title found in a session is kept.
const TITLE: usize = 80;
/// How much of a session's file is read to find what it is about, before giving up on a title.
const GLANCE: usize = 512 * 1024;
/// How much is read in all to find the person's first words, for a file that opens with a lot.
const SEARCH: usize = 8 * 1024 * 1024;

/// Which app kept a session, and so which of Gannet's agents takes it up again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum App {
    Claude,
    Codex,
}

impl App {
    /// The id of the agent Gannet runs to go on with a session this app kept.
    pub(crate) fn agent(self) -> &'static str {
        match self {
            App::Claude => "claude-agent-acp",
            App::Codex => "codex-acp",
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            App::Claude => "Claude Code",
            App::Codex => "Codex",
        }
    }
}

/// A session an agent's own app kept on this computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Past {
    pub app: App,
    /// The agent's own id for it, which it picks the session up again by.
    pub id: String,
    pub folder: PathBuf,
    pub title: String,
    pub begun_ms: u64,
    /// When its app last wrote to it.
    pub touched_ms: u64,
    file: PathBuf,
}

/// One thing said in a past session, when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Said {
    pub at_ms: u64,
    pub item: Item,
}

/// The sessions the apps under `home` kept that were written to since `since_ms`, newest first,
/// leaving out any that worked under `passed` (Gannet's own folders).
pub(crate) fn kept_since(home: &Path, since_ms: u64, passed: &Path) -> Vec<Past> {
    let mut found: Vec<Past> = claude::found(home, since_ms).into_iter().chain(codex::found(home, since_ms)).collect();
    found.retain(|past| !past.folder.starts_with(passed) && !past.folder.as_os_str().is_empty());
    found.sort_by_key(|past| std::cmp::Reverse(past.touched_ms));
    found
}

impl Past {
    /// The project it worked on: its folder, or the repository a worktree Claude Code made for it
    /// belongs to.
    pub(crate) fn project(&self) -> PathBuf {
        let parts: Vec<_> = self.folder.components().collect();
        let made =
            parts.windows(2).position(|pair| pair[0].as_os_str() == ".claude" && pair[1].as_os_str() == "worktrees");
        match made {
            Some(at) => parts[..at].iter().collect(),
            None => self.folder.clone(),
        }
    }

    /// What was said in it, in order: the person's words, and the agent's replies.
    pub(crate) fn read(&self) -> Result<Vec<Said>> {
        let said = match self.app {
            App::Claude => claude::read(&self.file)?,
            App::Codex => codex::read(&self.file)?,
        };
        Ok(numbered(said))
    }
}

/// Gives each reply the turn it belongs to: the person's words begin each turn.
fn numbered(said: Vec<Said>) -> Vec<Said> {
    let mut turn = 0;
    let mut out: Vec<Said> = Vec::with_capacity(said.len());
    for mut one in said {
        match &mut one.item {
            Item::Said { text, .. } => {
                let again =
                    out.last().is_some_and(|last| matches!(&last.item, Item::Said { text: was, .. } if was == text));
                if again {
                    continue;
                }
                turn += 1;
            }
            Item::Message { turn: of, .. } => *of = turn.max(1),
            _ => {}
        }
        out.push(one);
    }
    out
}

fn person(at_ms: u64, text: String) -> Said {
    Said { at_ms, item: Item::Said { delivery: None, text, about: Vec::new(), from: None, files: Vec::new() } }
}

fn reply(at_ms: u64, text: String) -> Said {
    Said { at_ms, item: Item::Message { text, turn: 0 } }
}

/// A title from the person's first words: their first line, cut at a word.
fn titled(words: &str) -> String {
    let tag = |line: &str| line.starts_with('<') && line.ends_with('>');
    let line = words.lines().map(str::trim).find(|line| !line.is_empty() && !tag(line)).unwrap_or_default();
    if line.chars().count() <= TITLE {
        return line.to_owned();
    }
    let cut: String = line.chars().take(TITLE).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(kept, _)| kept);
    format!("{}\u{2026}", cut.trim_end())
}

/// When a file was last written, in ms since the epoch.
fn touched(file: &Path) -> Option<u64> {
    let modified = fs::metadata(file).ok()?.modified().ok()?;
    Some(modified.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64)
}

/// The files directly in `folder` with `extension`, written since `since_ms`.
fn files_since(folder: &Path, extension: &str, since_ms: u64) -> Vec<(PathBuf, u64)> {
    let Ok(listing) = fs::read_dir(folder) else { return Vec::new() };
    listing
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == extension))
        .filter_map(|path| touched(&path).filter(|at| *at >= since_ms).map(|at| (path, at)))
        .collect()
}

/// Each JSON line of `file`, until `heard` says it has heard enough or `budget` bytes are read.
fn lines(file: &Path, budget: usize, mut heard: impl FnMut(&Value, usize) -> bool) {
    let Ok(opened) = fs::File::open(file) else { return };
    let mut read = 0;
    for line in BufReader::new(opened).split(b'\n') {
        let Ok(line) = line else { return };
        read += line.len() + 1;
        if let Ok(value) = serde_json::from_slice::<Value>(&line)
            && heard(&value, read)
        {
            return;
        }
        if read > budget {
            return;
        }
    }
}

/// Each JSON line of `file` that mentions `marker`, in full: the lines worth parsing to read a
/// session, which spares parsing the many that carry tool output and requests.
fn every(file: &Path, markers: &[&str]) -> Result<Vec<Value>> {
    let opened = fs::File::open(file)?;
    let mut found = Vec::new();
    for line in BufReader::new(opened).split(b'\n') {
        let line = line?;
        let marked = markers.iter().any(|marker| line.windows(marker.len()).any(|at| at == marker.as_bytes()));
        if marked && let Ok(value) = serde_json::from_slice::<Value>(&line) {
            found.push(value);
        }
    }
    Ok(found)
}

fn stamp(value: &Value) -> u64 {
    value["timestamp"].as_str().and_then(crate::agent::parse_rfc3339_ms).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_the_first_line_cut_at_a_word() {
        assert_eq!(titled("\n  Fix the flaky test\nin auth"), "Fix the flaky test");
        assert_eq!(titled("<pasted_content id=\"8e\">\nerror: no such file\n</pasted_content>"), "error: no such file");
        let long = "word ".repeat(40);
        let title = titled(&long);
        assert!(title.ends_with('\u{2026}'));
        assert!(title.chars().count() <= TITLE + 1);
        assert!(!title.contains("  "));
    }

    #[test]
    fn a_worktree_claude_code_made_belongs_to_its_repository() {
        let past = |folder: &str| Past {
            app: App::Claude,
            id: String::new(),
            folder: folder.into(),
            title: String::new(),
            begun_ms: 0,
            touched_ms: 0,
            file: PathBuf::new(),
        };
        assert_eq!(past("/code/app/.claude/worktrees/brave-tesla").project(), Path::new("/code/app"));
        assert_eq!(past("/code/app").project(), Path::new("/code/app"));
    }

    #[test]
    fn replies_take_the_turn_of_the_words_before_them_and_a_repeat_is_kept_once() {
        let said = numbered(vec![
            person(1, "one".into()),
            reply(2, "a".into()),
            person(3, "two".into()),
            person(4, "two".into()),
            reply(5, "b".into()),
            reply(6, "c".into()),
        ]);
        let turns: Vec<_> = said
            .iter()
            .map(|one| match &one.item {
                Item::Said { text, .. } => format!("said {text}"),
                Item::Message { turn, .. } => format!("reply {turn}"),
                _ => String::new(),
            })
            .collect();
        assert_eq!(turns, ["said one", "reply 1", "said two", "reply 2", "reply 2"]);
    }
}
