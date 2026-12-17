//! How words name what a session's work touches: another session by its id (`w4` for one on the
//! words' own computer, `w7 on The studio PC` for one on another), and a file of the session's
//! folders by a link whose words start with `@` (`[@moon.rs](src/moon.rs)`, as ACP agents are
//! given files). The person's words and an agent's name them alike; the app shows each as a chip
//! (`ui::line::mention`) and tells the agent of the sessions the person names.

use std::{cell::RefCell, ops::Range};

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

/// How words name a session: `w-4k9m2x` or legacy `w4`, and `w7 on The studio PC` for one on
/// computer The studio PC, one of `computers`. An id joined to the name around it (`icebow/w4`,
/// `w4/src`, `w3.org`, `w-4k9m2x/src`) is not a name of a session; the pattern matches it with what
/// joins it, to be read as words.
pub fn pattern(computers: &[SharedString]) -> String {
    let id =
        format!(r"(?P<{BEFORE}>[/\\])?\b(?P<{ID}>w(?:-[0-9a-hjkmnp-tv-z]{{6}}|[1-9][0-9]*))\b(?P<{AFTER}>[/\\]|\.\w)?");
    let mut ordered: Vec<&str> = computers.iter().map(SharedString::as_str).filter(|name| !name.is_empty()).collect();
    if ordered.is_empty() {
        return id;
    }
    ordered.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    ordered.dedup();
    let names: Vec<String> = ordered
        .into_iter()
        .map(|name| {
            let suffix = if name.chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') { r"\b" } else { "" };
            format!("{}{suffix}", escaped(name))
        })
        .collect();
    format!(r"{id}(?: on (?P<{ON}>(?i:{})))?", names.join("|"))
}

/// [`pattern`] for `computers`, compiled: kept while the computers stay the same, since the Line
/// reads names on every space typed and the timeline on every message drawn.
fn reader(computers: &[SharedString]) -> Option<Regex> {
    thread_local! {
        static KEPT: RefCell<Option<(String, Regex)>> = const { RefCell::new(None) };
    }
    let wanted = pattern(computers);
    KEPT.with_borrow_mut(|kept| {
        if let Some((made, read)) = kept.as_ref()
            && *made == wanted
        {
            return Some(read.clone());
        }
        let read = Regex::new(&wanted).ok()?;
        *kept = Some((wanted, read.clone()));
        Some(read)
    })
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

/// Whether `words` may name a session: a `w` starting a word, followed by a digit (`w4`) or
/// `-<crockford>` (`w-4k9m2x`).
pub fn may_name(words: &str) -> bool {
    let bytes = words.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b != b'w' {
            continue;
        }
        let starts = i == 0 || {
            let prev = words[..i].chars().next_back().unwrap_or(' ');
            !(prev.is_alphanumeric() || prev == '_')
        };
        if !starts {
            continue;
        }
        match bytes.get(i + 1) {
            Some(next) if next.is_ascii_digit() => return true,
            Some(b'-') if bytes.get(i + 2).is_some_and(|c| icebow_proto::is_session_id_char(*c)) => return true,
            _ => {}
        }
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
    let Some(read) = reader(computers) else { return Vec::new() };
    read.captures_iter(words)
        .filter_map(|found| {
            let joined = [BEFORE, AFTER].iter().any(|side| found.name(side).is_some_and(|by| !by.is_empty()));
            let id = found.name(ID).filter(|_| !joined)?;
            Some(NameOf {
                at: found.get(0)?.range(),
                id: id.as_str().to_owned(),
                on: found.name(ON).map(|on| on.as_str().to_owned()),
            })
        })
        .collect()
}

/// Byte ranges of `words` that are plain prose (outside fenced code blocks, inline code spans, and
/// Markdown inline links `[...](...)`).
fn prose_ranges(words: &str) -> Vec<Range<usize>> {
    let bytes = words.as_bytes();
    let len = bytes.len();
    let mut ranges = Vec::new();
    let mut prose_start: Option<usize> = None;
    let mut i = 0;
    let mut at_line_start = true;
    let mut fence: Option<(u8, usize)> = None;

    let close_prose = |ranges: &mut Vec<Range<usize>>, start: &mut Option<usize>, end: usize| {
        if let Some(s) = start.take()
            && s < end
        {
            ranges.push(s..end);
        }
    };

    while i < len {
        if at_line_start {
            let line_start = i;
            let mut indent = 0;
            while i < len && bytes[i] == b' ' && indent < 3 {
                i += 1;
                indent += 1;
            }
            if let Some((ch, count)) = fence {
                let mut run = 0;
                while i + run < len && bytes[i + run] == ch {
                    run += 1;
                }
                let rest_blank = run >= count
                    && bytes[i + run..]
                        .iter()
                        .take_while(|&&b| b != b'\n')
                        .all(|&b| b == b' ' || b == b'\t' || b == b'\r');
                while i < len && bytes[i] != b'\n' {
                    i += 1;
                }
                if i < len {
                    i += 1;
                }
                if rest_blank {
                    fence = None;
                }
                at_line_start = true;
                continue;
            }
            if i < len && (bytes[i] == b'`' || bytes[i] == b'~') {
                let ch = bytes[i];
                let mut run = 0;
                while i + run < len && bytes[i + run] == ch {
                    run += 1;
                }
                let info_has_backtick =
                    ch == b'`' && bytes[i + run..].iter().take_while(|&&b| b != b'\n').any(|&b| b == b'`');
                if run >= 3 && !info_has_backtick {
                    close_prose(&mut ranges, &mut prose_start, line_start);
                    fence = Some((ch, run));
                    while i < len && bytes[i] != b'\n' {
                        i += 1;
                    }
                    if i < len {
                        i += 1;
                    }
                    at_line_start = true;
                    continue;
                }
            }
            i = line_start;
            at_line_start = false;
        }

        match bytes[i] {
            b'\n' => {
                if prose_start.is_none() {
                    prose_start = Some(i);
                }
                i += 1;
                at_line_start = true;
            }
            b'`' => {
                let mut run = 0;
                while i + run < len && bytes[i + run] == b'`' {
                    run += 1;
                }
                let mut scan = i + run;
                let mut closed = None;
                while scan < len {
                    if bytes[scan] == b'`' {
                        let mut end_run = 0;
                        while scan + end_run < len && bytes[scan + end_run] == b'`' {
                            end_run += 1;
                        }
                        if end_run == run {
                            closed = Some(scan + end_run);
                            break;
                        }
                        scan += end_run;
                    } else {
                        scan += 1;
                    }
                }
                if let Some(end) = closed {
                    close_prose(&mut ranges, &mut prose_start, i);
                    at_line_start = end > 0 && bytes[end - 1] == b'\n';
                    i = end;
                } else {
                    if prose_start.is_none() {
                        prose_start = Some(i);
                    }
                    i += run;
                }
            }
            b'[' => {
                if let Some(end) = inline_link_end(bytes, i) {
                    close_prose(&mut ranges, &mut prose_start, i);
                    at_line_start = false;
                    i = end;
                } else {
                    if prose_start.is_none() {
                        prose_start = Some(i);
                    }
                    i += 1;
                }
            }
            _ => {
                if prose_start.is_none() {
                    prose_start = Some(i);
                }
                i += 1;
            }
        }
    }
    close_prose(&mut ranges, &mut prose_start, len);
    ranges
}

/// If `bytes[start]` starts a Markdown inline link `[label](destination)`, returns the byte index
/// right after the closing `)`.
fn inline_link_end(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    if bytes.get(start) != Some(&b'[') {
        return None;
    }
    let mut i = start + 1;
    let mut depth = 1usize;
    while i < len && depth > 0 {
        match bytes[i] {
            b'\\' if i + 1 < len => i += 2,
            b'\n' => return None,
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    if depth != 0 || bytes.get(i) != Some(&b'(') {
        return None;
    }
    i += 1;
    if bytes.get(i) == Some(&b'<') {
        i += 1;
        while i < len {
            match bytes[i] {
                b'\\' if i + 1 < len => i += 2,
                b'\n' => return None,
                b'>' => {
                    i += 1;
                    break;
                }
                _ => i += 1,
            }
        }
        return (bytes.get(i) == Some(&b')')).then_some(i + 1);
    }
    let mut parens = 1usize;
    while i < len && parens > 0 {
        match bytes[i] {
            b'\\' if i + 1 < len => i += 2,
            b'\n' => return None,
            b'(' => {
                parens += 1;
                i += 1;
            }
            b')' => {
                parens -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    (parens == 0).then_some(i)
}

/// The sessions `words` name in Markdown prose (skipping fenced code blocks, inline code spans,
/// and inline links `[...](...)`).
pub fn prose_names_in(words: &str, computers: &[SharedString]) -> Vec<NameOf> {
    if !may_name(words) {
        return Vec::new();
    }
    let Some(read) = reader(computers) else { return Vec::new() };
    let mut found_all = Vec::new();
    for range in prose_ranges(words) {
        let slice = &words[range.clone()];
        if !may_name(slice) {
            continue;
        }
        for found in read.captures_iter(slice) {
            let joined = [BEFORE, AFTER].iter().any(|side| found.name(side).is_some_and(|by| !by.is_empty()));
            let Some(id) = found.name(ID).filter(|_| !joined) else { continue };
            let Some(whole) = found.get(0) else { continue };
            found_all.push(NameOf {
                at: (range.start + whole.start())..(range.start + whole.end()),
                id: id.as_str().to_owned(),
                on: found.name(ON).map(|on| on.as_str().to_owned()),
            });
        }
    }
    found_all
}

/// Rewrites bare session mentions in Markdown prose when `qualify` returns `Some(computer)` for a
/// mention, turning `w191` into `w191 on ROCKYPC`. Code blocks, inline code, links, and already
/// qualified mentions are left untouched.
pub fn qualify_sessions(
    words: &str,
    computers: &[SharedString],
    qualify: impl Fn(&NameOf) -> Option<String>,
) -> String {
    let names = prose_names_in(words, computers);
    if names.is_empty() {
        return words.to_owned();
    }
    let mut out = String::with_capacity(words.len());
    let mut cursor = 0;
    let mut changed = false;
    for name in &names {
        if name.on.is_some() {
            continue;
        }
        let Some(host) = qualify(name).filter(|host| !host.trim().is_empty()) else {
            continue;
        };
        out.push_str(&words[cursor..name.at.start]);
        out.push_str(&session_written(&name.id, Some(host.trim())));
        cursor = name.at.end;
        changed = true;
    }
    if !changed {
        return words.to_owned();
    }
    out.push_str(&words[cursor..]);
    out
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
    if !valid_source_prefix_str(prefix) || !icebow_proto::valid_source_item_id(id) {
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
        let words = "w4, w-4k9m2x, and w7 on The studio PC, not icebow/w4, worktrees/w-4k9m2x/src or w3.org.";
        assert_eq!(
            named(words, &["The studio PC"]),
            [
                ("w4".to_owned(), "w4".to_owned(), None),
                ("w-4k9m2x".to_owned(), "w-4k9m2x".to_owned(), None),
                ("w7 on The studio PC".to_owned(), "w7".to_owned(), Some("The studio PC".to_owned())),
            ]
        );
        assert_eq!(named("new4 and sw3 and row-4k9m2x and w-4k9m2i", &[]), []);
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
        assert!(may_name("check w-4k9m2x now"));
        assert!(may_name("(w-4k9m2x)"));
        assert!(!may_name("new4 and sw3"));
        assert!(!may_name("row-4k9m2x"));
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

    #[test]
    fn prose_names_skip_code_blocks_inline_code_and_links() {
        let computers: Vec<SharedString> = vec!["ROCKYPC".into(), "RockyMac".into()];
        let text = "Check w191, `w191`, ``w191``, [w191](https://example.com), and [@w191.rs](src/w191.rs).\n```rust\nlet x = w191;\n```\nThen w191 on RockyMac and w192.";
        let found: Vec<(String, Option<String>)> =
            prose_names_in(text, &computers).into_iter().map(|n| (n.id, n.on)).collect();
        assert_eq!(
            found,
            vec![
                ("w191".to_owned(), None),
                ("w191".to_owned(), Some("RockyMac".to_owned())),
                ("w192".to_owned(), None),
            ]
        );
    }

    #[test]
    fn qualify_sessions_rewrites_only_bare_prose_mentions_that_resolve_elsewhere() {
        let computers: Vec<SharedString> = vec!["ROCKYPC".into(), "RockyMac".into()];
        let text = "Something you mentioned is being changed in w191 now (keep `w191`, [w191](https://example.com), w191 on RockyMac, and w1274)";
        let qualified = qualify_sessions(text, &computers, |name| (name.id == "w191").then(|| "ROCKYPC".to_owned()));
        assert_eq!(
            qualified,
            "Something you mentioned is being changed in w191 on ROCKYPC now (keep `w191`, [w191](https://example.com), w191 on RockyMac, and w1274)"
        );
    }
}
