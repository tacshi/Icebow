//! What a host's files are to a device: the folders it lists, the files it finds, those a session
//! hands over, is given or shows, and how an agent's words point at a picture kept beside its
//! session, so that every device can load it.

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::SessionId;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderEntry {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub repository: bool,
    #[serde(default)]
    pub project: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowseSort {
    #[default]
    Recent,
    Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub is_dir: bool,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub modified_ms: u64,
    #[serde(default)]
    pub repository: bool,
    #[serde(default)]
    pub project: bool,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// What git says of it since the last commit; a folder is `Changed` when anything inside it is.
    #[serde(default, skip_serializing_if = "FileStatus::is_clean")]
    pub status: FileStatus,
    /// For a picture, an opaque key relative to the listing's `from` door base URL at which the
    /// host serves the picture itself, so a device can show it before choosing it (a thumbnail in
    /// the list, a full look on press); empty for anything else.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub preview: String,
}

/// What git says of a listed file or folder since the last commit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    #[default]
    Clean,
    Changed,
    Added,
}

impl FileStatus {
    pub fn is_clean(&self) -> bool {
        *self == Self::Clean
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FileListing {
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub up: Option<String>,
    #[serde(default)]
    pub entries: Vec<FileEntry>,
    #[serde(default)]
    pub unreadable: Option<String>,
    /// The door base URL (`from`) that entries' `preview` keys are relative to, when the host
    /// serves previews for this listing; empty when it serves none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    /// The session the listing was asked for, so that a device that asked for two at once knows
    /// which this is: a host answers them in the order it finishes. None from an older host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FolderListing {
    #[serde(default)]
    pub at: Option<String>,
    #[serde(default)]
    pub up: Option<String>,
    #[serde(default)]
    pub folders: Vec<FolderEntry>,
    #[serde(default)]
    pub unreadable: Option<String>,
    /// Whether `at` cannot be added as a project (for example a drive root, home folder, or `.git`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub not_project: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Found {
    pub query: String,
    #[serde(default)]
    pub files: Vec<FoundFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FoundFile {
    pub path: String,
    pub name: String,
    #[serde(default)]
    pub under: String,
    #[serde(default)]
    pub rank: u8,
}

/// A file a session handed over, was given, or showed: `at` is where it is kept beside the session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedFile {
    pub name: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub at: String,
    #[serde(default)]
    pub place: String,
}

/// Where a host takes a file it was told of (`files.take`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileTaking {
    /// What the host knows the file by once it has it.
    pub id: String,
    /// Where the host keeps it.
    pub path: String,
    /// The address on the host that takes its bytes, once.
    pub to: String,
}

/// A user-facing artifact belonging to a session (such as an Antigravity `brain/` document like
/// `implementation_plan.md` or `walkthrough.md`, or a file handed over by the session).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactFile {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub modified_ms: u64,
    /// Short source tag for display/disambiguation (e.g. `"artifact"` or `"handed"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
}

/// A text file as it is, to be edited. Its lines end in `\n`, however they do in the file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDraft {
    pub text: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    /// What tells this text of the file from another.
    pub version: String,
}

/// What came of writing a file back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileWritten {
    /// Not when the file was changed since it was read to be edited: then it is left as it is.
    pub written: bool,
    /// The version it is at now.
    pub version: String,
}

/// A file read from the host to display or download in Icebow, such as an agent artifact
/// (`walkthrough.md`), a handed-over media/document file, or a file linked from a session's
/// folders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShownFile {
    pub name: String,
    pub path: String,
    pub text: String,
    #[serde(default)]
    pub markdown: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(default)]
    pub cut: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lines: Option<(u32, u32)>,
    #[serde(default)]
    pub can_open: bool,
    /// File size in bytes on the host.
    #[serde(default)]
    pub bytes: u64,
    /// Whether it is a text file of a folder the session works in, shown whole: one to edit here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_edit: bool,
    /// `true` when the file is binary, non-UTF-8, or too large to render inline, so Icebow shows a
    /// download/open card instead of text content.
    #[serde(default)]
    pub binary: bool,
    /// Opaque key relative to the session's file-door base URL for downloading the full file.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub download: String,
}

/// Where an agent's words point at a picture kept beside its session: this, then the file's place
/// and name, escaped as a URL's path is.
const KEPT: &str = "icebow:";

impl HandedFile {
    /// The address an agent's words give this picture, kept beside its session.
    pub fn in_words(&self) -> String {
        format!("{KEPT}{}", escaped(&format!("{}/{}", self.at, self.name)))
    }

    /// The picture kept beside a session that `address`, from an agent's words, points at.
    pub fn from_words(address: &str) -> Option<Self> {
        let (at, name) = unescaped(address.strip_prefix(KEPT)?)?
            .split_once('/')
            .map(|(at, name)| (at.to_owned(), name.to_owned()))?;
        (is_safe_segment(&at) && is_safe_segment(&name)).then_some(Self { name, bytes: 0, at, place: String::new() })
    }
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment != "."
        && segment != ".."
        && !segment.contains('/')
        && !segment.contains('\\')
        && !segment.contains('\0')
}

/// `text` with each picture its Markdown shows, outside code, pointed where `change` says for the
/// address it was given; one `change` says nothing of keeps its address.
pub fn change_pictures(text: &str, mut change: impl FnMut(&str) -> Option<String>) -> String {
    let mut changed = String::with_capacity(text.len());
    let mut kept = 0;
    for at in addresses(text) {
        if let Some(now) = change(unbracketed(&text[at.clone()])) {
            changed.push_str(&text[kept..at.start]);
            changed.push_str(&now);
            kept = at.end;
        }
    }
    changed.push_str(&text[kept..]);
    changed
}

/// Whether `text` shows a picture kept beside its session.
pub fn shows_kept_pictures(text: &str) -> bool {
    addresses(text).into_iter().any(|at| HandedFile::from_words(unbracketed(&text[at])).is_some())
}

fn unbracketed(address: &str) -> &str {
    address.strip_prefix('<').and_then(|inside| inside.strip_suffix('>')).unwrap_or(address)
}

/// Where in `text` the address of each picture its Markdown shows is, outside fenced code and code
/// spans.
fn addresses(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut inside: Option<Fence> = None;
    let mut start = 0;
    for line in text.split_inclusive('\n') {
        match (&inside, Fence::of(line)) {
            (Some(open), Some(fence)) if fence.closes(open) => inside = None,
            (None, Some(fence)) if fence.opens() => inside = Some(fence),
            (None, _) => found.extend(in_line(line).into_iter().map(|at| start + at.start..start + at.end)),
            (Some(_), _) => {}
        }
        start += line.len();
    }
    found
}

/// A line that could begin or end a block of code.
struct Fence<'a> {
    /// In columns: a tab goes to the next that four divide.
    indent: usize,
    mark: u8,
    length: usize,
    /// What follows the marks: a language, where it opens a block.
    info: &'a str,
}

impl<'a> Fence<'a> {
    fn of(line: &'a str) -> Option<Self> {
        let marks = line.trim_start();
        let mark = marks.bytes().next().filter(|mark| matches!(mark, b'`' | b'~'))?;
        let length = marks.bytes().take_while(|byte| *byte == mark).count();
        let before = line[..line.len() - marks.len()].chars();
        let indent = before.fold(0, |column, space| if space == '\t' { (column / 4 + 1) * 4 } else { column + 1 });
        (length >= 3).then(|| Self { indent, mark, length, info: marks[length..].trim() })
    }

    fn opens(&self) -> bool {
        self.mark == b'~' || !self.info.contains('`')
    }

    fn closes(&self, open: &Self) -> bool {
        self.mark == open.mark && self.length >= open.length && self.info.is_empty() && self.indent < open.indent + 4
    }
}

fn in_line(line: &str) -> Vec<Range<usize>> {
    let bytes = line.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'`' {
            let run = bytes[at..].iter().take_while(|byte| **byte == b'`').count();
            let closing = "`".repeat(run);
            at = match line[at + run..].find(&closing) {
                Some(end) => at + run + end + run,
                None => at + run,
            };
            continue;
        }
        if line[at..].starts_with("![")
            && let Some(close) = line[at + 2..].find("](")
        {
            let from = at + 2 + close + 2;
            if let Some(address) = address_at(line, from) {
                at = address.end;
                found.push(address);
                continue;
            }
        }
        at += line[at..].chars().next().map_or(1, char::len_utf8);
    }
    found
}

/// The address that begins at `from`, just inside a picture's parenthesis, as Markdown reads it:
/// in angle brackets, or up to a space or the closing parenthesis, with parentheses inside it
/// balanced.
fn address_at(line: &str, from: usize) -> Option<Range<usize>> {
    let rest = &line[from..];
    if rest.starts_with('<') {
        let end = rest.find('>')?;
        return Some(from..from + end + 1);
    }
    let mut depth = 0_usize;
    for (at, letter) in rest.char_indices() {
        match letter {
            '(' => depth += 1,
            ')' if depth == 0 => return (at > 0).then_some(from..from + at),
            ')' => depth -= 1,
            letter if letter.is_whitespace() => return (at > 0).then_some(from..from + at),
            _ => {}
        }
    }
    None
}

fn escaped(path: &str) -> String {
    let mut escaped = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => escaped.push(byte as char),
            other => escaped.push_str(&format!("%{other:02X}")),
        }
    }
    escaped
}

fn unescaped(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut plain = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = text.get(at + 1..at + 3)?;
            plain.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            plain.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(plain).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(name: &str) -> HandedFile {
        HandedFile { name: name.into(), bytes: 0, at: "shown".into(), place: String::new() }
    }

    #[test]
    fn a_picture_kept_beside_a_session_is_pointed_at_by_its_place_and_name_whatever_the_name_holds() {
        let chip = kept("github chip (light).png");
        assert_eq!(chip.in_words(), "icebow:shown/github%20chip%20%28light%29.png");
        assert_eq!(HandedFile::from_words(&chip.in_words()), Some(chip));
        let inherited = HandedFile { at: "shown-w24".into(), ..kept("merge.png") };
        assert_eq!(HandedFile::from_words("icebow:shown-w24/merge.png"), Some(inherited));
        assert_eq!(HandedFile::from_words("/Users/ada/merge.png"), None);
        assert_eq!(HandedFile::from_words("icebow:merge.png"), None, "a kept picture has a place");
        assert_eq!(HandedFile::from_words("icebow:shown/a/b.png"), None, "and a name of one part");
    }

    #[test]
    fn each_picture_the_words_show_is_pointed_anew_and_code_and_links_are_left_as_written() {
        let text = "Here it is:\n\n![The chip](/Users/ada/out/chip.png)\n\
            ![Two words](</Users/ada/out/the merge.png> \"Merge\") and [a link](/Users/ada/notes.md)\n\
            `![not this](/a.png)` nor\n```md\n![nor this](/b.png)\n```\n![last](out/(1).png)";
        let mut asked = Vec::new();
        let changed = change_pictures(text, |address| {
            asked.push(address.to_owned());
            Some(format!("icebow:shown/{}", asked.len()))
        });
        assert_eq!(asked, ["/Users/ada/out/chip.png", "/Users/ada/out/the merge.png", "out/(1).png"]);
        assert_eq!(
            changed,
            "Here it is:\n\n![The chip](icebow:shown/1)\n\
             ![Two words](icebow:shown/2 \"Merge\") and [a link](/Users/ada/notes.md)\n\
             `![not this](/a.png)` nor\n```md\n![nor this](/b.png)\n```\n![last](icebow:shown/3)"
        );
        assert_eq!(change_pictures(text, |_| None), text, "nothing said, nothing changed");
    }

    #[test]
    fn a_fence_ends_only_at_a_bare_one_at_least_as_long_of_the_same_kind() {
        let inside = [
            "````md\n```\n![no](/a.png)\n```\n![no](/b.png)\n````\n",
            "```md\n```rust\n![no](/a.png)\n```\n",
            "~~~\n```\n![no](/a.png)\n~~~\n",
            "```\n    ```\n![no](/a.png)\n```\n",
            "```\n\t```\n![no](/a.png)\n```\n",
            "  ```\n  \t  ```\n![no](/a.png)\n```\n",
        ];
        for text in inside {
            assert_eq!(addresses(text), [], "{text:?}");
            let after = format!("{text}![yes](/c.png)");
            let shown: Vec<_> = addresses(&after).into_iter().map(|at| &after[at]).collect();
            assert_eq!(shown, ["/c.png"], "{after:?}");
        }
        for text in
            ["```\n`````  \n![yes](/c.png)", "``` not `a` fence\n![yes](/c.png)", "\t```\n\t  ```\n![yes](/c.png)"]
        {
            let shown: Vec<_> = addresses(text).into_iter().map(|at| &text[at]).collect();
            assert_eq!(shown, ["/c.png"], "{text:?}");
        }
    }

    #[test]
    fn words_show_a_kept_picture_only_when_a_picture_points_at_one() {
        assert!(shows_kept_pictures("Look: ![chip](icebow:shown/chip.png)"));
        assert!(!shows_kept_pictures("Look: ![chip](/Users/ada/chip.png)"));
        assert!(!shows_kept_pictures("`![chip](icebow:shown/chip.png)`"));
        assert!(!shows_kept_pictures("[not a picture](icebow:shown/chip.png)"));
    }

    #[test]
    fn shown_file_deserializes_legacy_and_binary_payloads() {
        let legacy: ShownFile =
            serde_json::from_str(r#"{"name":"notes.md","path":"/a/notes.md","text":"hi","markdown":true}"#).unwrap();
        assert_eq!(legacy.bytes, 0);
        assert!(!legacy.binary);
        assert!(legacy.download.is_empty());

        let binary = ShownFile {
            can_edit: false,
            name: "1796651007-降噪.m4a".into(),
            path: "/Users/shibang/.icebow/handed/w1322/1796651007-降噪.m4a".into(),
            text: String::new(),
            markdown: false,
            language: String::new(),
            cut: false,
            lines: None,
            can_open: false,
            bytes: 48_234_496,
            binary: true,
            download: "linked/0123456789abcdef0123456789abcdef/1796651007-降噪.m4a".into(),
        };
        let wire = serde_json::to_string(&binary).unwrap();
        assert_eq!(serde_json::from_str::<ShownFile>(&wire).unwrap(), binary);
    }
}
