//! Maps a [`DiffView`] line selection (`DiffLineRange`) on a unified git patch back to its exact
//! file path, 1-based line numbers, and selected code excerpt, so inline diff comments drop
//! cleanly into the session's reply quotes.

use icebow_proto::Quote;
use nsh_base::{DiffDecoration, DiffFile, DiffLine, DiffLineRange, DiffSide, DiffViewApi, EditorPosition, EditorRange};
use nsh_core::{
    element::{Style, StyleRefinement},
    prelude::{AdaptiveColor, Styled},
};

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

/// Resolved 1-based file and line span for a [`DiffLineRange`], clamped to the first file.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedRange {
    file: String,
    side: DiffSide,
    start_line: u64,
    end_line: u64,
    clamped_end: u32,
}

impl PatchIndex {
    pub(super) fn parse(patch: &str) -> Self {
        let mut index = Self::default();
        let mut old_path: Option<String> = None;
        let mut new_path: Option<String> = None;
        let mut in_hunk = false;
        let mut old_line = 0_usize;
        let mut new_line = 0_usize;

        let mut lines = patch.split('\n').peekable();
        while let Some(raw) = lines.next() {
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
            // Git leaves an unchanged blank line without its space under `diff.suppressBlankEmpty`.
            let blank = (line.is_empty() && lines.peek().is_some()).then_some("");
            if let Some(rest) = line.strip_prefix(' ').or(blank) {
                let old_file = old_path.as_deref().unwrap_or(&file).to_owned();
                index.old.push(MappedLine { file: old_file, number: old_line, text: rest.to_owned() });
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

    fn side(&self, side: DiffSide) -> &[MappedLine] {
        match side {
            DiffSide::Old => &self.old,
            DiffSide::New => &self.new,
        }
    }

    fn resolve(&self, range: DiffLineRange) -> Option<ResolvedRange> {
        let side = self.side(range.side);
        if side.is_empty() {
            return None;
        }
        let start = (range.start as usize).min(side.len() - 1);
        let end = (range.end as usize).min(side.len() - 1);
        let (lo, hi) = (start.min(end), start.max(end));
        let first = &side[lo];
        // Clamp to lines belonging to the first selected file so cross-file drags stay clean.
        let mut last_idx = lo;
        for (offset, line) in side[lo..=hi].iter().enumerate() {
            if line.file != first.file {
                break;
            }
            last_idx = lo + offset;
        }
        let last = &side[last_idx];
        Some(ResolvedRange {
            file: first.file.clone(),
            side: range.side,
            start_line: first.number.min(last.number) as u64,
            end_line: first.number.max(last.number) as u64,
            clamped_end: last_idx as u32,
        })
    }

    fn excerpt(&self, side: DiffSide, start: u32, end: u32) -> String {
        let lines = self.side(side);
        if lines.is_empty() {
            return String::new();
        }
        let lo = (start as usize).min(lines.len() - 1);
        let hi = (end as usize).min(lines.len() - 1);
        let (lo, hi) = (lo.min(hi), lo.max(hi));
        let slice = &lines[lo..=hi];
        let mut excerpt_lines: Vec<&str> = slice.iter().take(MAX_EXCERPT_LINES).map(|l| l.text.as_str()).collect();
        if slice.len() > MAX_EXCERPT_LINES {
            excerpt_lines.push("...");
        }
        excerpt_lines.join("\n")
    }

    fn excerpt_for(&self, resolved: &ResolvedRange, fallback_start: u32, fallback_end: u32) -> String {
        let lines = self.side(resolved.side);
        if lines.is_empty() {
            return String::new();
        }
        let matched: Vec<&str> = lines
            .iter()
            .filter(|l| {
                (resolved.file.is_empty() || l.file == resolved.file)
                    && (resolved.start_line..=resolved.end_line).contains(&(l.number as u64))
            })
            .map(|l| l.text.as_str())
            .collect();
        if !matched.is_empty() {
            let mut excerpt_lines: Vec<&str> = matched.iter().take(MAX_EXCERPT_LINES).copied().collect();
            if matched.len() > MAX_EXCERPT_LINES {
                excerpt_lines.push("...");
            }
            return excerpt_lines.join("\n");
        }
        self.excerpt(resolved.side, fallback_start, fallback_end)
    }

    pub(super) fn describe(&self, range: DiffLineRange, api: Option<&DiffViewApi>) -> Option<Selection> {
        let resolved = api.and_then(|a| resolve_with_api(a, range)).or_else(|| self.resolve(range))?;
        let side_tag = if resolved.side == DiffSide::Old { " (before)" } else { "" };
        let line_ref = if resolved.start_line == resolved.end_line {
            format!("L{}", resolved.start_line)
        } else {
            format!("L{}-L{}", resolved.start_line, resolved.end_line)
        };
        let label = if resolved.file.is_empty() {
            format!("{line_ref}{side_tag}")
        } else {
            format!("{}:{line_ref}{side_tag}", resolved.file)
        };
        let excerpt = self.excerpt_for(&resolved, range.start.min(range.end), resolved.clamped_end);
        Some(Selection { label, excerpt })
    }

    pub(super) fn quote(&self, range: DiffLineRange, comment: &str, api: Option<&DiffViewApi>) -> Quote {
        match self.describe(range, api) {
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

/// Builds native [`DiffDecoration`] highlights for the active inline comment range, clamped to the
/// first selected file when a drag crosses a file boundary.
pub(super) fn comment_decorations(
    range: Option<DiffLineRange>,
    index: &PatchIndex,
    api: Option<&DiffViewApi>,
    bg: AdaptiveColor,
) -> Vec<DiffDecoration> {
    let Some(range) = range else {
        return Vec::new();
    };
    let Some(resolved) = api.and_then(|a| resolve_with_api(a, range)).or_else(|| index.resolve(range)) else {
        return Vec::new();
    };
    decorations_for_resolved(&resolved, bg)
}

fn resolve_with_api(api: &DiffViewApi, range: DiffLineRange) -> Option<ResolvedRange> {
    let files = api.files();
    resolve_from_lines(range, |side, line| api.line_info(side, line), &files)
}

fn resolve_from_lines(
    range: DiffLineRange,
    mut line_info: impl FnMut(DiffSide, u32) -> Option<DiffLine>,
    files: &[DiffFile],
) -> Option<ResolvedRange> {
    let lo = range.start.min(range.end);
    let hi = range.start.max(range.end);
    let first = line_info(range.side, lo)?;
    let mut last = first;
    if lo < hi {
        for idx in (lo + 1)..=hi {
            let Some(info) = line_info(range.side, idx) else {
                break;
            };
            if info.file != first.file {
                break;
            }
            last = info;
        }
    }
    let file = first
        .file
        .and_then(|idx| files.get(idx as usize).or_else(|| files.iter().find(|f| f.index == idx)))
        .map(|f| f.path.to_string())
        .unwrap_or_default();
    Some(ResolvedRange {
        file,
        side: range.side,
        start_line: first.number.min(last.number),
        end_line: first.number.max(last.number),
        clamped_end: last.line,
    })
}

fn decorations_for_resolved(resolved: &ResolvedRange, bg: AdaptiveColor) -> Vec<DiffDecoration> {
    let start_line = u32::try_from(resolved.start_line.saturating_sub(1)).unwrap_or(u32::MAX);
    let end_line = u32::try_from(resolved.end_line.saturating_sub(1)).unwrap_or(u32::MAX);
    let editor_range = EditorRange::new(EditorPosition::new(start_line, 0), EditorPosition::new(end_line, u32::MAX));
    let mut dec =
        DiffDecoration::new(resolved.side, editor_range).line_style(Style::from(StyleRefinement::default().bg(bg)));
    if !resolved.file.is_empty() {
        dec = dec.path(resolved.file.clone());
    }
    vec![dec]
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
    use nsh_core::{color::rgb, element::SharedString};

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

    fn line_range(side: DiffSide, start: u32, end: u32) -> DiffLineRange {
        let mut range = DiffLineRange::default();
        range.side = side;
        range.start = start;
        range.end = end;
        range
    }

    #[test]
    fn maps_single_lines_ranges_old_side_and_second_file() {
        let index = PatchIndex::parse(SAMPLE);

        let sel = index.describe(line_range(DiffSide::New, 1, 1), None).unwrap();
        assert_eq!(sel.label, "src/a.rs:L11");
        assert_eq!(sel.excerpt, "let y = 3;");

        let quote = index.quote(line_range(DiffSide::New, 1, 2), "Rename z to total", None);
        assert_eq!(quote.words, "src/a.rs:L11-L12\nlet y = 3;\nlet z = 4;");
        assert_eq!(quote.reply, "Rename z to total");

        let sel_old = index.describe(line_range(DiffSide::Old, 1, 1), None).unwrap();
        assert_eq!(sel_old.label, "src/a.rs:L11 (before)");
        assert_eq!(sel_old.excerpt, "let y = 2;");

        let sel_b = index.describe(line_range(DiffSide::New, 4, 5), None).unwrap();
        assert_eq!(sel_b.label, "src/b.rs:L1-L2");
        assert_eq!(sel_b.excerpt, "pub fn beta() {}\npub fn gamma() {}");
    }

    #[test]
    fn a_blank_line_without_its_space_still_counts() {
        let bare = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,4 +1,4 @@\n one\n\n-two\n+2\n three\n";
        let index = PatchIndex::parse(bare);
        assert_eq!(index.describe(line_range(DiffSide::New, 2, 2), None).unwrap().label, "a.rs:L3");
        assert_eq!(index.describe(line_range(DiffSide::Old, 3, 3), None).unwrap().excerpt, "three");
        assert_eq!(index, PatchIndex::parse(&bare.replace("\n\n", "\n \n")));
        assert_eq!(index.new.len(), 4, "the end of the text is no line");
    }

    #[test]
    fn comment_decorations_maps_single_multi_old_and_cross_file_ranges() {
        let index = PatchIndex::parse(SAMPLE);
        let bg = AdaptiveColor::new(rgb(0xEEEEF0), rgb(0x2C2C2E));
        let expected_style = Style::from(StyleRefinement::default().bg(bg));

        assert!(comment_decorations(None, &index, None, bg).is_empty());

        let single = comment_decorations(Some(line_range(DiffSide::New, 1, 1)), &index, None, bg);
        assert_eq!(single.len(), 1);
        assert_eq!(single[0].side, DiffSide::New);
        assert_eq!(single[0].path, Some(SharedString::from("src/a.rs")));
        assert_eq!(single[0].range, EditorRange::new(EditorPosition::new(10, 0), EditorPosition::new(10, u32::MAX)));
        assert_eq!(single[0].line_style.as_ref(), Some(&expected_style));

        let multi = comment_decorations(Some(line_range(DiffSide::New, 1, 2)), &index, None, bg);
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0].side, DiffSide::New);
        assert_eq!(multi[0].path, Some(SharedString::from("src/a.rs")));
        assert_eq!(multi[0].range, EditorRange::new(EditorPosition::new(10, 0), EditorPosition::new(11, u32::MAX)));

        let old = comment_decorations(Some(line_range(DiffSide::Old, 1, 1)), &index, None, bg);
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].side, DiffSide::Old);
        assert_eq!(old[0].path, Some(SharedString::from("src/a.rs")));
        assert_eq!(old[0].range, EditorRange::new(EditorPosition::new(10, 0), EditorPosition::new(10, u32::MAX)));

        // Cross-file selection (src/a.rs lines 12-13 into src/b.rs lines 1-2) clamps to src/a.rs.
        let cross = comment_decorations(Some(line_range(DiffSide::New, 2, 5)), &index, None, bg);
        assert_eq!(cross.len(), 1);
        assert_eq!(cross[0].side, DiffSide::New);
        assert_eq!(cross[0].path, Some(SharedString::from("src/a.rs")));
        assert_eq!(cross[0].range, EditorRange::new(EditorPosition::new(11, 0), EditorPosition::new(12, u32::MAX)));
    }

    #[test]
    fn resolve_from_lines_uses_native_diff_line_and_file_metadata_and_clamps_cross_file() {
        let mut file_a = DiffFile::default();
        file_a.index = 0;
        file_a.path = SharedString::from("src/a.rs");
        let mut file_b = DiffFile::default();
        file_b.index = 1;
        file_b.path = SharedString::from("src/b.rs");
        let files = [file_a, file_b];

        let make_line = |side: DiffSide, line: u32, number: u64, file: u32| {
            let mut info = DiffLine::default();
            info.side = side;
            info.line = line;
            info.number = number;
            info.file = Some(file);
            info
        };
        let lookup = |side: DiffSide, line: u32| match (side, line) {
            (DiffSide::New, 2) => Some(make_line(DiffSide::New, 2, 12, 0)),
            (DiffSide::New, 3) => Some(make_line(DiffSide::New, 3, 13, 0)),
            (DiffSide::New, 4) => Some(make_line(DiffSide::New, 4, 1, 1)),
            _ => None,
        };

        let resolved = resolve_from_lines(line_range(DiffSide::New, 2, 4), lookup, &files).unwrap();
        assert_eq!(resolved.file, "src/a.rs");
        assert_eq!(resolved.side, DiffSide::New);
        assert_eq!(resolved.start_line, 12);
        assert_eq!(resolved.end_line, 13);
        assert_eq!(resolved.clamped_end, 3);

        let bg = AdaptiveColor::new(rgb(0xEEEEF0), rgb(0x2C2C2E));
        let decs = decorations_for_resolved(&resolved, bg);
        assert_eq!(decs.len(), 1);
        assert_eq!(decs[0].path, Some(SharedString::from("src/a.rs")));
        assert_eq!(decs[0].range, EditorRange::new(EditorPosition::new(11, 0), EditorPosition::new(12, u32::MAX)));
    }

    #[test]
    fn patch_index_keeps_old_path_consistent_for_context_and_deleted_lines_on_rename() {
        let patch = "\
diff --git a/src/old_name.rs b/src/new_name.rs
--- a/src/old_name.rs
+++ b/src/new_name.rs
@@ -1,3 +1,3 @@
 fn keep_me() {}
-fn removed() {}
+fn added() {}
 fn tail() {}
";
        let index = PatchIndex::parse(patch);
        assert_eq!(index.old.len(), 3);
        assert!(
            index.old.iter().all(|line| line.file == "src/old_name.rs"),
            "every Old-side line in a renamed file must carry old_path, got: {:?}",
            index.old
        );
        let resolved = index.resolve(line_range(DiffSide::Old, 0, 2)).expect("resolve full old range");
        assert_eq!(resolved.file, "src/old_name.rs");
        assert_eq!((resolved.start_line, resolved.end_line), (1, 3));
    }
}
