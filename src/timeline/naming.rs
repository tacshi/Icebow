//! How words name what a session's work touches: another session by its id (`w4` for one on the
//! words' own computer, `w7 on The studio PC` for one on another), and a file of the session's
//! folders by a link whose words start with `@` (`[@moon.rs](src/moon.rs)`, as ACP agents are
//! given files). The person's words and an agent's name them alike; the app shows each as a chip
//! (`ui::line::mention`) and tells the agent of the sessions the person names.

use std::ops::Range;

use nsh_core::prelude::SharedString;
use regex::Regex;

/// What a session, a file, and a role named are read as: custom nodes of Markdown, nodes of the Line.
pub const SESSION: &str = "session";
pub const FILE: &str = "file";
pub const ROLE: &str = "role";
pub const SOURCE: &str = "source";
/// A session's id (`w4`) and the computer it was named with.
pub const ID: &str = "id";
pub const ON: &str = "on";
/// A file's path, as the words give it, and its name.
pub const PATH: &str = "path";
pub const NAME: &str = "name";
/// A role's handle (`reviewer`, `brainstormer`).
pub const HANDLE: &str = "handle";
/// A plugin `@prefix:id` context source's prefix (`linear`).
pub const PREFIX: &str = "prefix";
/// What joins an id to the name around it: a slash before it, a slash or a web address's dot after.
pub const BEFORE: &str = "before";
pub const AFTER: &str = "after";

/// How words name a session: `w4`, and `w7 on The studio PC` for one on computer The studio PC,
/// one of `computers`. An id joined to the name around it (`alton/w4`, `w4/src`, `w3.org`) is not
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

/// How words name a role handle (`@reviewer`).
pub fn role_written(handle: &str) -> String {
    format!("@{handle}")
}

fn valid_source_prefix_str(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    bytes.len() >= 2
        && bytes.len() <= 24
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
}

/// How words name a plugin context source item (`[@linear:ENG-412](plugin://linear/ENG-412)`).
pub fn source_written(prefix: &str, id: &str) -> String {
    let raw_words = format!("{prefix}:{id}");
    let mut words = String::with_capacity(raw_words.len() + 2);
    for letter in raw_words.chars() {
        if matches!(letter, '\\' | '[' | ']') {
            words.push('\\');
        }
        words.push(letter);
    }
    let url = format!("plugin://{prefix}/{id}");
    if url.chars().any(|letter| letter.is_whitespace() || "()<>".contains(letter)) {
        let url = url.replace('<', "\\<").replace('>', "\\>");
        return format!("[@{words}](<{url}>)");
    }
    format!("[@{words}]({url})")
}

/// Parses a `[@<prefix>:<id>](plugin://<prefix>/<id>)` link back into `(prefix, id)`.
pub fn source_linked(words: &str, goes: &str) -> Option<(String, String)> {
    let _ = words.strip_prefix('@')?;
    let rest = goes.strip_prefix("plugin://")?;
    let (prefix, id) = rest.split_once('/')?;
    let (prefix, id) = (prefix.trim(), id.trim());
    if !valid_source_prefix_str(prefix) || !alton_proto::valid_source_item_id(id) {
        return None;
    }
    Some((prefix.to_owned(), id.to_owned()))
}

fn is_role_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')
}

/// If `text` begins with `@<handle>` for one of `known` role handles (followed by end-of-string,
/// whitespace, or `:` / `,`), returns `(canonical_handle, remainder_trimmed)`.
pub fn leading_role<'a, 'b>(text: &'a str, known: &[&'b str]) -> Option<(&'b str, &'a str)> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix('@')?;
    let end = rest.bytes().position(|b| !is_role_char(b)).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let token = &rest[..end];
    let after = &rest[end..];
    if let Some(next) = after.chars().next()
        && !next.is_whitespace()
        && !matches!(next, ':' | ',')
    {
        return None;
    }
    let matched = known.iter().copied().find(|k| k.eq_ignore_ascii_case(token))?;
    let body = after.trim_start_matches([':', ',']).trim();
    Some((matched, body))
}

/// Returns deduplicated canonical role handles mentioned anywhere in `text` (outside inline code
/// spans and not inside email addresses like `user@domain.com`).
pub fn inline_roles(text: &str, known: &[&str]) -> Vec<String> {
    if known.is_empty() || !text.contains('@') {
        return Vec::new();
    }
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut in_code = false;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            in_code = !in_code;
            i += 1;
            continue;
        }
        if !in_code && bytes[i] == b'@' {
            let preceded_by_word = i > 0 && is_role_char(bytes[i - 1]);
            if !preceded_by_word {
                let start = i + 1;
                let mut end = start;
                while end < bytes.len() && is_role_char(bytes[end]) {
                    end += 1;
                }
                if end > start {
                    let token = &text[start..end];
                    let followed_by_dot_word =
                        bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(|b| b.is_ascii_alphanumeric());
                    if !followed_by_dot_word
                        && let Some(matched) = known.iter().copied().find(|k| k.eq_ignore_ascii_case(token))
                    {
                        let handle = matched.to_ascii_lowercase();
                        if !found.contains(&handle) {
                            found.push(handle);
                        }
                    }
                    i = end;
                    continue;
                }
            }
        }
        i += 1;
    }
    found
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
        let words = "w4 and w7 on The studio PC, not alton/w4, worktrees/w4/src or w3.org.";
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

    #[test]
    fn parses_leading_and_inline_roles_cleanly() {
        let known = ["reviewer", "brainstormer"];
        assert_eq!(leading_role("@reviewer", &known), Some(("reviewer", "")));
        assert_eq!(leading_role("  @Reviewer check edge cases ", &known), Some(("reviewer", "check edge cases")));
        assert_eq!(
            leading_role("@reviewer: focus on lock ordering", &known),
            Some(("reviewer", "focus on lock ordering"))
        );
        assert_eq!(leading_role("@unknown hi", &known), None);
        assert_eq!(leading_role("Fix @reviewer blockers", &known), None);

        assert_eq!(
            inline_roles("Fix @reviewer blockers using @brainstormer plan", &known),
            vec!["reviewer", "brainstormer"]
        );
        assert_eq!(inline_roles("mail reviewer@example.com or `@reviewer`", &known), Vec::<String>::new());
        assert_eq!(inline_roles("Check @reviewer and @REVIEWER again", &known), vec!["reviewer"]);
    }

    #[test]
    fn plugin_source_links_round_trip_without_matching_file_links() {
        let md = source_written("linear", "ENG-412");
        assert_eq!(md, "[@linear:ENG-412](plugin://linear/ENG-412)");
        assert_eq!(
            source_linked("@linear:ENG-412", "plugin://linear/ENG-412"),
            Some(("linear".to_owned(), "ENG-412".to_owned()))
        );
        assert_eq!(file_linked("@linear:ENG-412", "plugin://linear/ENG-412"), None);
        assert_eq!(source_linked("@linear:a)b", "plugin://linear/a)b"), None);
        assert_eq!(source_linked("@x:ENG-412", "plugin://x/ENG-412"), None);
        assert_eq!(source_written("linear", "a)b"), "[@linear:a)b](<plugin://linear/a)b>)");
    }
}
