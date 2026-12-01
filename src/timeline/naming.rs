//! How words name what a session's work touches: another session by its id (`w4` for one on the
//! words' own computer, `w7 on The studio PC` for one on another), and a file of the session's
//! folders by a link whose words start with `@` (`[@moon.rs](src/moon.rs)`, as ACP agents are
//! given files). The person's words and an agent's name them alike; the app shows each as a chip
//! (`ui::line::mention`) and tells the agent of the sessions the person names.

use std::ops::Range;

use nsh_core::prelude::SharedString;
use regex::Regex;

/// What a session and a file named are read as: custom nodes of Markdown, nodes of the Line.
pub const SESSION: &str = "session";
pub const FILE: &str = "file";
/// A session's id (`w4`) and the computer it was named with.
pub const ID: &str = "id";
pub const ON: &str = "on";
/// A file's path, as the words give it, and its name.
pub const PATH: &str = "path";
pub const NAME: &str = "name";
/// What joins an id to the name around it: a slash before it, a slash or a web address's dot after.
pub const BEFORE: &str = "before";
pub const AFTER: &str = "after";

/// How words name a session: `w4`, and `w7 on The studio PC` for one on computer The studio PC,
/// one of `computers`. An id joined to the name around it (`gannet/w4`, `w4/src`, `w3.org`) is not
/// a name of a session; the pattern matches it with what joins it, to be read as words.
pub fn pattern(computers: &[SharedString]) -> String {
    let id = format!(r"(?P<{BEFORE}>[/\\])?\bw(?P<{ID}>[1-9][0-9]*)\b(?P<{AFTER}>[/\\]|\.\w)?");
    if computers.is_empty() {
        return id;
    }
    let mut ordered: Vec<&str> = computers.iter().map(SharedString::as_str).collect();
    ordered.sort_by_key(|name| std::cmp::Reverse(name.len()));
    let names: Vec<String> = ordered
        .into_iter()
        .map(|name| {
            let suffix = if name.chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') { r"\b" } else { "" };
            format!("{}{suffix}", escaped(name))
        })
        .collect();
    format!(r"{id}(?: on (?P<{ON}>(?i:{})))?", names.join("|"))
}

/// `name` matched as it is, in a regular expression.
fn escaped(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for letter in name.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(letter) {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

/// Whether `words` may name a session: a `w` that starts a word, a digit after it.
pub fn may_name(words: &str) -> bool {
    let mut before = None;
    let mut letters = words.chars().peekable();
    while let Some(letter) = letters.next() {
        let starts = !before.is_some_and(|before: char| before.is_alphanumeric() || before == '_');
        if letter == 'w' && starts && letters.peek().is_some_and(char::is_ascii_digit) {
            return true;
        }
        before = Some(letter);
    }
    false
}

/// Whether `words` may name a file: a link whose words start with `@`.
pub fn may_link(words: &str) -> bool {
    words.contains("[@")
}

/// A session words name: where its name is in them (its id, and the computer named after it), its
/// id (`w4`), and that computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NameOf {
    pub at: Range<usize>,
    pub id: String,
    pub on: Option<String>,
}

/// The sessions `words` name, as [`pattern`] reads them with `computers`: an id joined to the name
/// around it is left out.
pub fn names_in(words: &str, computers: &[SharedString]) -> Vec<NameOf> {
    if !may_name(words) {
        return Vec::new();
    }
    let Ok(read) = Regex::new(&pattern(computers)) else { return Vec::new() };
    read.captures_iter(words)
        .filter_map(|found| {
            let joined = [BEFORE, AFTER].iter().any(|side| found.name(side).is_some_and(|by| !by.is_empty()));
            let id = found.name(ID).filter(|_| !joined)?;
            Some(NameOf {
                at: found.get(0)?.range(),
                id: format!("w{}", id.as_str()),
                on: found.name(ON).map(|on| on.as_str().to_owned()),
            })
        })
        .collect()
}

/// How words name session `id` on computer `on` (`None`: on their own).
pub fn session_written(id: &str, on: Option<&str>) -> String {
    match on {
        Some(on) => format!("{id} on {on}"),
        None => id.to_owned(),
    }
}

/// How words name file `path` (`src/moon.rs`), called `name` (`moon.rs`): a link whose words are
/// `@` and its name.
pub fn file_written(name: &str, path: &str) -> String {
    let mut words = String::with_capacity(name.len() + 2);
    for letter in name.chars() {
        if matches!(letter, '\\' | '[' | ']') {
            words.push('\\');
        }
        words.push(letter);
    }
    if path.chars().any(|letter| letter.is_whitespace() || "()<>".contains(letter)) {
        let path = path.replace('<', "\\<").replace('>', "\\>");
        return format!("[@{words}](<{path}>)");
    }
    format!("[@{words}]({path})")
}

/// The file a link names, as [`file_written`] writes it: its words `@` and a name, and where it
/// goes a path, not an address of the web or of mail. Its name and its path.
pub fn file_linked(words: &str, goes: &str) -> Option<(String, String)> {
    let name = words.strip_prefix('@').filter(|name| !name.trim().is_empty())?;
    let scheme = goes.split_once(':').map(|(scheme, _)| scheme).filter(|scheme| {
        scheme.len() > 1 && scheme.chars().all(|letter| letter.is_ascii_alphanumeric() || "+.-".contains(letter))
    });
    let path = !goes.trim().is_empty() && !goes.starts_with('#') && scheme.is_none();
    path.then(|| (name.to_owned(), goes.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(words: &str, computers: &[&str]) -> Vec<(String, String, Option<String>)> {
        let computers: Vec<SharedString> = computers.iter().map(|name| SharedString::from(name.to_string())).collect();
        names_in(words, &computers).into_iter().map(|name| (words[name.at].to_owned(), name.id, name.on)).collect()
    }

    #[test]
    fn sessions_are_named_by_id_and_by_computer_but_not_inside_other_names() {
        let words = "w4 and w7 on The studio PC, not gannet/w4, worktrees/w4/src or w3.org.";
        assert_eq!(
            named(words, &["The studio PC"]),
            [
                ("w4".to_owned(), "w4".to_owned(), None),
                ("w7 on The studio PC".to_owned(), "w7".to_owned(), Some("The studio PC".to_owned())),
            ]
        );
        assert_eq!(named("new4 and sw3", &[]), []);
    }

    #[test]
    fn a_session_is_written_as_it_is_named() {
        assert_eq!(session_written("w4", None), "w4");
        assert_eq!(session_written("w7", Some("The studio PC")), "w7 on The studio PC");
    }

    #[test]
    fn a_file_is_written_as_a_link_that_reads_back_as_that_file() {
        assert_eq!(file_written("moon.rs", "src/moon.rs"), "[@moon.rs](src/moon.rs)");
        assert_eq!(file_written("a [b].md", "notes/a b.md"), r"[@a \[b\].md](<notes/a b.md>)");
        assert_eq!(file_linked("@moon.rs", "src/moon.rs"), Some(("moon.rs".to_owned(), "src/moon.rs".to_owned())));
        assert_eq!(file_linked("@moon.rs", r"C:\work\moon.rs").map(|(_, path)| path), Some(r"C:\work\moon.rs".into()));
    }

    #[test]
    fn a_link_to_an_address_or_without_an_at_names_no_file() {
        assert_eq!(file_linked("@docs", "https://example.com/docs"), None);
        assert_eq!(file_linked("@ada", "mailto:ada@example.com"), None);
        assert_eq!(file_linked("@top", "#top"), None);
        assert_eq!(file_linked("moon.rs", "src/moon.rs"), None);
        assert_eq!(file_linked("@", "src/moon.rs"), None);
    }

    #[test]
    fn words_that_may_name_a_session_have_a_w_and_a_digit_starting_a_word() {
        assert!(may_name("w4 is done"));
        assert!(may_name("ask (w12)"));
        assert!(!may_name("new4 and sw3"));
        assert!(!may_name("no session here"));
    }

    #[test]
    fn a_computer_is_named_as_it_is_written() {
        assert_eq!(escaped("Rocky's Mac (2)"), r"Rocky's Mac \(2\)");
        assert!(pattern(&["A.B".into()]).ends_with(r"(?: on (?P<on>(?i:A\.B\b)))?"));
    }
}
