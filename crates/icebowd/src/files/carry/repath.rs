//! The places a session's words name, as they are on another computer: a folder that is somewhere
//! else there, and paths written the way its system writes them.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Where one folder is on each of two computers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Pair {
    /// The folder as words name it there.
    from: String,
    /// The folder as the same words name it here.
    to: String,
    /// What parts a path in such words, there and here.
    parts: (Cow<'static, str>, Cow<'static, str>),
}

/// The folders of a session on the computer it came from, and where each is on this one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Repath {
    pairs: Vec<Pair>,
}

/// Whether `path` is written as Windows writes one, from its drive on.
fn on_windows(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/')
}

/// Whether `letter` can go on a file's name, as in words around it.
fn of_a_name(letter: char) -> bool {
    letter.is_alphanumeric() || matches!(letter, '-' | '_' | '~' | '+' | '@' | '%')
}

/// Whether `letter` ends a path in running words.
fn ends_a_path(letter: char) -> bool {
    letter.is_whitespace()
        || letter.is_control()
        || matches!(letter, '"' | '\'' | '`' | '<' | '>' | '|' | '*' | '?' | '(' | ')' | '[' | ']' | '{' | '}')
        || matches!(letter, ',' | ';' | ':' | '#' | '$' | '&')
}

impl Repath {
    /// Has what is in the folder `from` there named as in `to` here.
    pub(crate) fn folder(mut self, from: &str, to: &str) -> Self {
        let from = from.trim_end_matches(['/', '\\']);
        let to = to.trim_end_matches(['/', '\\']);
        if from.len() < 2 || to.is_empty() || from == to {
            return self;
        }
        let (slashes, native) = (to.replace('\\', "/"), if on_windows(to) { "\\" } else { "/" });
        let written = |sep: &str| if on_windows(to) { to.replace(['/', '\\'], sep) } else { to.to_owned() };
        let mut pair = |from: String, to: String, (there, here): (&'static str, &'static str)| {
            self.pairs.push(Pair { from, to, parts: (there.into(), here.into()) });
        };
        if on_windows(from) {
            let backed = from.replace('/', "\\");
            let bash = |path: &str| format!("/{}{}", path[..1].to_ascii_lowercase(), &path[2..]);
            for drive in [from[..1].to_ascii_uppercase(), from[..1].to_ascii_lowercase()] {
                let rest = &backed[1..];
                pair(format!("{drive}{rest}"), written(native), ("\\", native));
                // As text that is itself quoted writes it.
                let quoted = if native == "\\" { "\\\\" } else { "/" };
                pair(format!("{drive}{}", rest.replace('\\', "\\\\")), written(quoted), ("\\\\", quoted));
                pair(format!("{drive}{}", rest.replace('\\', "/")), slashes.clone(), ("/", "/"));
            }
            let to = if on_windows(to) { bash(&slashes) } else { slashes.clone() };
            pair(bash(&backed.replace('\\', "/")), to, ("/", "/"));
        } else {
            pair(from.to_owned(), written(native), ("/", native));
        }
        self
    }

    /// `text`, as the file called `name` holds it, with each folder it names as it is here.
    pub(crate) fn file(&self, name: &str, text: &str) -> String {
        match name.rsplit_once('.') {
            Some((_, "jsonl")) => text.split('\n').map(|line| self.line(line)).collect::<Vec<_>>().join("\n"),
            Some((_, "json")) => self.line(text),
            _ => self.text(text),
        }
    }

    /// `text` with each folder it names as it is here.
    fn text(&self, text: &str) -> String {
        let find = |pair: &Pair, from: usize| text[from..].find(&pair.from).map(|at| from + at);
        let mut next: Vec<Option<usize>> = self.pairs.iter().map(|pair| find(pair, 0)).collect();
        let (mut out, mut done) = (String::with_capacity(text.len()), 0);
        loop {
            for (pair, at) in self.pairs.iter().zip(&mut next) {
                if at.is_some_and(|at| at < done) {
                    *at = find(pair, done);
                }
            }
            // The first named, and of those that begin there the folder furthest in.
            let first = next.iter().enumerate().filter_map(|(n, at)| Some((n, (*at)?)));
            let Some((n, at)) = first.min_by_key(|(n, at)| (*at, usize::MAX - self.pairs[*n].from.len())) else {
                break;
            };
            let pair = &self.pairs[n];
            let end = at + pair.from.len();
            let begins = !text[..at].chars().next_back().is_some_and(|before| of_a_name(before) || before == '.');
            let mut after = text[end..].chars();
            let ends = match after.next() {
                Some('.') => !after.next().is_some_and(of_a_name),
                Some(next) => !of_a_name(next),
                None => true,
            };
            if !begins || !ends {
                let on = text[at..].chars().next().map_or(1, char::len_utf8);
                out.push_str(&text[done..at + on]);
                done = at + on;
                continue;
            }
            out.push_str(&text[done..at]);
            let (there, mut here) = (&*pair.parts.0, &*pair.parts.1);
            if out.ends_with("file:///") && !on_windows(&pair.to) {
                out.pop();
            }
            if out.ends_with("file://") && on_windows(&pair.to) {
                out.push('/');
                here = "/";
                out.push_str(&pair.to.replace('\\', "/"));
            } else {
                out.push_str(&pair.to);
            }
            // The rest of the path, parted as it is here.
            let mut rest = &text[end..];
            while let Some(letter) = rest.chars().next() {
                if let Some(on) = rest.strip_prefix(there) {
                    out.push_str(here);
                    rest = on;
                } else if ends_a_path(letter) || letter == '\\' {
                    break;
                } else {
                    out.push(letter);
                    rest = &rest[letter.len_utf8()..];
                }
            }
            done = text.len() - rest.len();
        }
        out.push_str(&text[done..]);
        out
    }

    /// Changes all the words of `value`, the names of its parts too, and says whether any changed.
    fn value(&self, value: &mut Value) -> bool {
        match value {
            Value::String(text) => {
                let named = self.text(text);
                let changed = named != *text;
                *text = named;
                changed
            }
            Value::Array(all) => all.iter_mut().fold(false, |changed, one| self.value(one) | changed),
            Value::Object(parts) => {
                let mut changed = parts.values_mut().fold(false, |changed, one| self.value(one) | changed);
                if parts.keys().any(|name| self.text(name) != *name) {
                    *parts = std::mem::take(parts).into_iter().map(|(name, one)| (self.text(&name), one)).collect();
                    changed = true;
                }
                changed
            }
            _ => false,
        }
    }

    /// `text`, JSON on one line, with its words changed; as it is when nothing in it changes.
    pub(crate) fn line(&self, text: &str) -> String {
        let Ok(mut read) = serde_json::from_str::<Value>(text) else { return self.text(text) };
        if self.value(&mut read) { read.to_string() } else { text.to_owned() }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const MAC: &str = "/Users/ada/.icebow/worktrees/w1/tides";
    const WINDOWS: &str = "D:\\ice\\worktrees\\w1\\tides";

    #[test]
    fn a_folder_is_named_as_it_is_here_and_what_is_in_it_as_this_system_writes_it() {
        let there = Repath::default().folder(MAC, WINDOWS);
        let said = |text: &str| there.text(text);
        assert_eq!(
            said(&format!("Read {MAC}/src/main.rs:12.")),
            "Read D:\\ice\\worktrees\\w1\\tides\\src\\main.rs:12."
        );
        assert_eq!(said(&format!("cd {MAC} && ls")), "cd D:\\ice\\worktrees\\w1\\tides && ls");
        assert_eq!(said(&format!("[a]({MAC}/a b.txt)")), "[a](D:\\ice\\worktrees\\w1\\tides\\a b.txt)");
        assert_eq!(said(&format!("file://{MAC}/a.png")), "file:///D:/ice/worktrees/w1/tides/a.png");

        let back = Repath::default().folder(WINDOWS, MAC);
        for named in [
            "D:\\ice\\worktrees\\w1\\tides\\src\\a.rs",
            "d:\\ice\\worktrees\\w1\\tides\\src\\a.rs",
            "D:/ice/worktrees/w1/tides/src/a.rs",
            "/d/ice/worktrees/w1/tides/src/a.rs",
            "D:\\\\ice\\\\worktrees\\\\w1\\\\tides\\\\src\\\\a.rs",
        ] {
            assert_eq!(back.text(named), format!("{MAC}/src/a.rs"), "{named}");
        }
        assert_eq!(back.text("file:///D:/ice/worktrees/w1/tides/a.png"), format!("file://{MAC}/a.png"));
        assert_eq!(back.text("\\\\ice and \\n stay"), "\\\\ice and \\n stay");
    }

    #[test]
    fn a_folder_whose_name_only_begins_the_same_is_another() {
        let there = Repath::default().folder("/code/tides", "/work/tides");
        for other in ["/code/tides-old/a", "/code/tides.bak/a", "/code/tidesmen", "x/code/tides", "/my/code/tides2"] {
            assert_eq!(there.text(other), other);
        }
        assert_eq!(there.text("It is in /code/tides. Look."), "It is in /work/tides. Look.");
        assert_eq!(there.text("/code/tides"), "/work/tides");
    }

    #[test]
    fn each_folder_is_named_once_the_one_furthest_in_first() {
        let there = Repath::default()
            .folder("/Users/ada/.icebow", "/home/ada/.icebow")
            .folder("/Users/ada/.icebow/worktrees/w1/tides", "/Users/ada/.icebow/elsewhere");
        assert_eq!(
            there.text("/Users/ada/.icebow/worktrees/w1/tides/a and /Users/ada/.icebow/handed/w1"),
            "/Users/ada/.icebow/elsewhere/a and /home/ada/.icebow/handed/w1"
        );
        assert_eq!(Repath::default().folder(MAC, MAC), Repath::default());
    }

    #[test]
    fn a_line_of_json_changes_in_its_words_and_names_alone() {
        let there = Repath::default().folder("/code/tides", WINDOWS);
        let line = json!({ "cwd": "/code/tides", "n": 1.5, "files": { "/code/tides/a": ["/code/tides/b\n"] } });
        let changed: Value = serde_json::from_str(&there.line(&line.to_string())).unwrap();
        let (a, b) = (format!("{WINDOWS}\\a"), format!("{WINDOWS}\\b\n"));
        assert_eq!(changed, json!({ "cwd": WINDOWS, "n": 1.5, "files": { a: [b] } }));
        assert_eq!(there.line("{ \"kept\":  1 }"), "{ \"kept\":  1 }");
        assert_eq!(there.line("not json, /code/tides/a"), format!("not json, {WINDOWS}\\a"));
    }

    #[test]
    fn a_file_changes_by_what_it_holds_and_keeps_its_lines() {
        let there = Repath::default().folder("/code/tides", WINDOWS);
        let line = json!({ "cwd": WINDOWS }).to_string();
        let lines = "{\"cwd\":\"/code/tides\"}\n{\"cwd\":\"/code/tides\"}\n";
        assert_eq!(there.file("s-1.jsonl", lines), format!("{line}\n{line}\n"));
        assert_eq!(there.file("s-1.jsonl", lines.trim_end()), format!("{line}\n{line}"));
        assert_eq!(there.file("1.json", "{\"cwd\":\"/code/tides\"}"), line);
        assert_eq!(there.file("t.txt", "in /code/tides\n"), format!("in {WINDOWS}\n"));
    }
}
