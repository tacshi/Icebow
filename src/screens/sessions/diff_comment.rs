//! Maps a [`DiffView`] line selection (`DiffLineRange`) on a unified git patch back to its exact
//! file path, 1-based line numbers, and selected code excerpt, so inline diff comments drop
//! cleanly into the session's reply quotes.

use gannet_proto::Quote;
use nsh_base::{DiffLineRange, DiffSide};

const MAX_EXCERPT_LINES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq)]
struct MappedLine {
    file: String,
    number: usize,
    text: String,
}

/// Parallel line lookup tables matching `nsh_base::diff_view`'s joined `old` and `new` sides.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct PatchIndex {
    old: Vec<MappedLine>,
    new: Vec<MappedLine>,
}

/// Formatted location and excerpt for a user's selected diff range.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Selection {
    pub label: String,
    pub excerpt: String,
}

impl PatchIndex {
    pub(super) fn parse(patch: &str) -> Self {
        let mut index = Self::default();
        let mut old_path: Option<String> = None;
        let mut new_path: Option<String> = None;
        let mut in_hunk = false;
        let mut old_line = 0_usize;
        let mut new_line = 0_usize;

        for raw in patch.split('\n') {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            if let Some(names) = line.strip_prefix("diff --git ") {
                in_hunk = false;
                if let Some((old, new)) = parse_git_paths(names) {
                    old_path = Some(old);
                    new_path = Some(new);
                } else {
                    old_path = None;
                    new_path = None;
                }
                continue;
            }
            if !in_hunk {
                if let Some(path) = line.strip_prefix("--- ") {
                    let clean = strip_diff_prefix(path, "a/");
                    old_path = (clean != "/dev/null").then(|| clean.to_owned());
                    continue;
                }
                if let Some(path) = line.strip_prefix("+++ ") {
                    let clean = strip_diff_prefix(path, "b/");
                    new_path = (clean != "/dev/null").then(|| clean.to_owned());
                    continue;
                }
            }
            if let Some((old_start, new_start)) = parse_hunk_header(line) {
                in_hunk = true;
                old_line = old_start;
                new_line = new_start;
                continue;
            }
            if !in_hunk {
                continue;
            }
            if line.starts_with("\\ ") {
                continue;
            }
            let file = new_path.as_deref().or(old_path.as_deref()).unwrap_or("").to_owned();
            if let Some(rest) = line.strip_prefix(' ') {
                index.old.push(MappedLine { file: file.clone(), number: old_line, text: rest.to_owned() });
                index.new.push(MappedLine { file, number: new_line, text: rest.to_owned() });
                old_line += 1;
                new_line += 1;
            } else if let Some(rest) = line.strip_prefix('-') {
                let old_file = old_path.as_deref().unwrap_or(&file).to_owned();
                index.old.push(MappedLine { file: old_file, number: old_line, text: rest.to_owned() });
                old_line += 1;
            } else if let Some(rest) = line.strip_prefix('+') {
                index.new.push(MappedLine { file, number: new_line, text: rest.to_owned() });
                new_line += 1;
            }
        }
        index
    }

    pub(super) fn describe(&self, range: DiffLineRange) -> Option<Selection> {
        let side = match range.side {
            DiffSide::Old => &self.old,
            DiffSide::New => &self.new,
        };
        if side.is_empty() {
            return None;
        }
        let start = (range.start as usize).min(side.len() - 1);
        let end = (range.end as usize).min(side.len() - 1);
        let (lo, hi) = (start.min(end), start.max(end));
        let first = &side[lo];
        // Clamp to lines belonging to the first selected file so cross-file drags stay clean.
        let matching: Vec<&MappedLine> = side[lo..=hi].iter().take_while(|line| line.file == first.file).collect();
        let last = matching.last()?;
        let side_tag = if range.side == DiffSide::Old { " (before)" } else { "" };
        let line_ref = if first.number == last.number {
            format!("L{}", first.number)
        } else {
            format!("L{}-L{}", first.number, last.number)
        };
        let label = if first.file.is_empty() {
            format!("{line_ref}{side_tag}")
        } else {
            format!("{}:{line_ref}{side_tag}", first.file)
        };
        let mut excerpt_lines: Vec<&str> = matching.iter().take(MAX_EXCERPT_LINES).map(|l| l.text.as_str()).collect();
        if matching.len() > MAX_EXCERPT_LINES {
            excerpt_lines.push("...");
        }
        Some(Selection { label, excerpt: excerpt_lines.join("\n") })
    }

    pub(super) fn quote(&self, range: DiffLineRange, comment: &str) -> Quote {
        match self.describe(range) {
            Some(sel) => {
                let words =
                    if sel.excerpt.trim().is_empty() { sel.label } else { format!("{}\n{}", sel.label, sel.excerpt) };
                Quote { words, reply: comment.trim().to_owned() }
            }
            None => {
                let line = range.start + 1;
                let words =
                    if range.start == range.end { format!("L{line}") } else { format!("L{line}-L{}", range.end + 1) };
                Quote { words, reply: comment.trim().to_owned() }
            }
        }
    }
}

fn strip_diff_prefix<'a>(raw: &'a str, prefix: &str) -> &'a str {
    let trimmed = raw.split('\t').next().unwrap_or(raw).trim();
    let unquoted = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(trimmed);
    unquoted.strip_prefix(prefix).unwrap_or(unquoted)
}

fn parse_git_paths(names: &str) -> Option<(String, String)> {
    let rest = names.strip_prefix("a/")?;
    let (old, new) = rest.split_once(" b/")?;
    Some((old.to_owned(), new.to_owned()))
}

fn parse_hunk_header(line: &str) -> Option<(usize, usize)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old_part, after_old) = rest.split_once(" +")?;
    let (new_part, _) = after_old.split_once(" @@")?;
    let old_start: usize = old_part.split(',').next()?.parse().ok()?;
    let new_start: usize = new_part.split(',').next()?.parse().ok()?;
    Some((old_start.max(1), new_start.max(1)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -10,3 +10,4 @@ fn alpha() {
 let x = 1;
-let y = 2;
+let y = 3;
+let z = 4;
 return x + y;
diff --git a/src/b.rs b/src/b.rs
--- /dev/null
+++ b/src/b.rs
@@ -0,0 +1,2 @@
+pub fn beta() {}
+pub fn gamma() {}
";

    #[test]
    fn maps_single_lines_ranges_old_side_and_second_file() {
        let index = PatchIndex::parse(SAMPLE);

        let mut single = DiffLineRange::default();
        single.side = DiffSide::New;
        single.start = 1;
        single.end = 1;
        let sel = index.describe(single).unwrap();
        assert_eq!(sel.label, "src/a.rs:L11");
        assert_eq!(sel.excerpt, "let y = 3;");

        let mut multi = DiffLineRange::default();
        multi.side = DiffSide::New;
        multi.start = 1;
        multi.end = 2;
        let quote = index.quote(multi, "Rename z to total");
        assert_eq!(quote.words, "src/a.rs:L11-L12\nlet y = 3;\nlet z = 4;");
        assert_eq!(quote.reply, "Rename z to total");

        let mut old = DiffLineRange::default();
        old.side = DiffSide::Old;
        old.start = 1;
        old.end = 1;
        let sel_old = index.describe(old).unwrap();
        assert_eq!(sel_old.label, "src/a.rs:L11 (before)");
        assert_eq!(sel_old.excerpt, "let y = 2;");

        let mut second_file = DiffLineRange::default();
        second_file.side = DiffSide::New;
        second_file.start = 4;
        second_file.end = 5;
        let sel_b = index.describe(second_file).unwrap();
        assert_eq!(sel_b.label, "src/b.rs:L1-L2");
        assert_eq!(sel_b.excerpt, "pub fn beta() {}\npub fn gamma() {}");
    }
}
