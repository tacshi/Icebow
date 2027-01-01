//! What differs between two snapshots, file by file and line by line.

use std::{collections::HashMap, path::Path};

use anyhow::Result;

use crate::files::git::{git, out};

/// The most of a diff that is shown.
const MOST: usize = 400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum How {
    Added,
    Changed,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Changed {
    pub path: String,
    pub how: How,
    pub lines: Option<(u32, u32)>,
}

/// All that differs between two snapshots.
#[derive(Default)]
pub(crate) struct Compared {
    /// By path.
    pub files: Vec<Changed>,
    /// The diff of them all, and whether it is cut short.
    pub patch: String,
    pub cut: bool,
    /// The line of each file, by its path, that its first change is at.
    pub starts: HashMap<String, u32>,
}

/// The files that differ between two snapshots, by path, each with how many lines came and went.
pub(crate) fn changed(folder: &Path, before: &str, after: &str) -> Result<Vec<Changed>> {
    if before == after {
        return Ok(Vec::new());
    }
    let told = out(git(folder).args(PLAIN_DIFF).args(["--no-renames", "--raw", "--numstat", before, after]))?;
    Ok(listed(&told).0)
}

/// The files that differ between two snapshots and how, which Git tells in one go.
pub(crate) fn compared(folder: &Path, before: &str, after: &str) -> Result<Compared> {
    if before == after {
        return Ok(Compared::default());
    }
    let asked = ["--no-renames", "--raw", "--numstat", "--patch", "--unified=3", before, after];
    let told = out(git(folder).args(PLAIN_DIFF).args(asked))?;
    let (files, patch) = listed(&told);
    let starts = starts(&String::from_utf8_lossy(patch));
    let (patch, cut) = capped(patch);
    Ok(Compared { files, patch, cut, starts })
}

/// The files that `told` begins with, from a `git diff --raw --numstat`, and what comes after
/// them.
fn listed(told: &[u8]) -> (Vec<Changed>, &[u8]) {
    let (mut files, mut lines) = (Vec::new(), HashMap::new());
    let mut rest = told;
    while !rest.is_empty() {
        let end = rest.iter().position(|byte| *byte == b'\n').unwrap_or(rest.len());
        let line = String::from_utf8_lossy(&rest[..end]);
        rest = rest.get(end + 1..).unwrap_or_default();
        if line.is_empty() {
            break;
        }
        if line.starts_with(':') {
            let Some((about, path)) = line.split_once('\t') else { continue };
            let how = match about.rsplit(' ').next() {
                Some("A") => How::Added,
                Some("D") => How::Removed,
                _ => How::Changed,
            };
            files.push(Changed { path: unquoted(path), how, lines: None });
        } else if let [added, removed, path] = line.splitn(3, '\t').collect::<Vec<_>>()[..] {
            lines.insert(unquoted(path), added.parse().ok().zip(removed.parse().ok()));
        }
    }
    for file in &mut files {
        file.lines = lines.remove(&file.path).flatten();
    }
    (files, rest)
}

/// A path as Git writes it: between quotes, and its odd bytes escaped as C does, when it has any.
fn unquoted(path: &str) -> String {
    let Some(inside) = path.strip_prefix('"').and_then(|path| path.strip_suffix('"')) else { return path.to_owned() };
    let mut bytes = inside.bytes();
    let mut plain = Vec::with_capacity(inside.len());
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            plain.push(byte);
            continue;
        }
        plain.push(match bytes.next() {
            Some(b'a') => 0x07,
            Some(b'b') => 0x08,
            Some(b't') => b'\t',
            Some(b'n') => b'\n',
            Some(b'v') => 0x0b,
            Some(b'f') => 0x0c,
            Some(b'r') => b'\r',
            Some(first @ b'0'..=b'7') => {
                let rest = bytes.by_ref().take(2);
                rest.fold(first - b'0', |so_far, next| so_far.wrapping_mul(8).wrapping_add(next.wrapping_sub(b'0')))
            }
            Some(as_it_is) => as_it_is,
            None => break,
        });
    }
    String::from_utf8_lossy(&plain).into_owned()
}

/// The line that the first change of each file in `patch` is at, by the file's path.
fn starts(patch: &str) -> HashMap<String, u32> {
    // Within a file's diff every line begins with a sign, so only a file's own begins with this.
    const FILE: &str = "diff --git ";
    let mut starts = HashMap::new();
    for one in patch.strip_prefix(FILE).unwrap_or_default().split(&format!("\n{FILE}")) {
        let named = one.lines().take_while(|line| !line.starts_with("@@")).find_map(|line| line.strip_prefix("+++ "));
        let path = named.map(|path| unquoted(path.trim_end_matches('\t')));
        if let Some((path, line)) = path.as_deref().and_then(|path| path.strip_prefix("b/")).zip(first_change(one)) {
            starts.entry(path.to_owned()).or_insert(line);
        }
    }
    starts
}

/// How many files differ between two snapshots.
pub(crate) fn how_many_changed(folder: &Path, before: &str, after: &str) -> Result<u32> {
    if before == after {
        return Ok(0);
    }
    let named = out(git(folder).args(["diff-tree", "-r", "--no-renames", "--name-only", "-z", before, after]))?;
    Ok(named.iter().filter(|byte| **byte == 0).count() as u32)
}

/// What differs in the one file at `path`, and whether it is cut short.
pub(crate) fn diff(folder: &Path, before: &str, after: &str, path: &str) -> Result<(String, bool)> {
    let asked = ["--no-renames", "--unified=3", before, after, "--", path];
    Ok(capped(&out(git(folder).args(PLAIN_DIFF).args(asked))?))
}

/// Asks Git for a diff to be read line by line, whatever the person's own diff settings are: no
/// colours, no programs of theirs run, an unchanged blank line keeps the space it starts with, and
/// the two sides are called a and b.
pub(crate) const PLAIN_DIFF: [&str; 8] = [
    "-c",
    "diff.suppressBlankEmpty=false",
    "diff",
    "--no-color",
    "--no-ext-diff",
    "--no-textconv",
    "--src-prefix=a/",
    "--dst-prefix=b/",
];

/// As much of a diff as is shown, in whole lines, and whether there is more.
fn capped(shown: &[u8]) -> (String, bool) {
    let cut = shown.len() > MOST;
    let kept = if cut {
        shown[..MOST].iter().rposition(|byte| *byte == b'\n').map_or(MOST, |end| end + 1)
    } else {
        shown.len()
    };
    (String::from_utf8_lossy(&shown[..kept]).into_owned(), cut)
}

fn first_change(diff: &str) -> Option<u32> {
    let mut lines = diff.lines();
    let place = loop {
        let line = lines.next()?;
        if line.starts_with("@@") {
            break line;
        }
        if line.starts_with("Binary files ") {
            return None;
        }
    };
    let start: u32 = place.split('+').nth(1)?.split([',', ' ']).next()?.parse().ok()?;
    let same = lines.take_while(|line| line.is_empty() || line.starts_with(' ')).count() as u32;
    Some((start + same).max(1))
}

#[cfg(test)]
mod tests {
    use super::{super::record, *};
    use crate::files::tests::repository;

    #[test]
    fn two_snapshots_are_compared_file_by_file() {
        let (home, repo) = repository("compared");
        let before = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/1/before").unwrap();
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:10\nwed,05:51\n").unwrap();
        std::fs::write(repo.join("notes.txt"), "spring tide\n").unwrap();
        std::fs::write(repo.join("chart.png"), [0_u8, 159, 146, 150, 0, 1]).unwrap();
        std::fs::remove_file(repo.join("README.md")).unwrap();
        let after = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/1/after").unwrap();

        let files = changed(&repo, &before, &after).unwrap();
        let file = |path: &str, how, lines| Changed { path: path.into(), how, lines };
        assert_eq!(
            files,
            [
                file("README.md", How::Removed, Some((0, 1))),
                file("chart.png", How::Added, None),
                file("notes.txt", How::Added, Some((1, 0))),
                file("tides.csv", How::Changed, Some((2, 1))),
            ]
        );
        let (shown, cut) = diff(&repo, &before, &after, "tides.csv").unwrap();
        assert!(!cut);
        assert!(shown.contains("@@ -1,3 +1,4 @@"), "{shown}");
        assert!(shown.contains("-tue,05:03\n+tue,05:10\n+wed,05:51\n"), "{shown}");
        out(git(&repo).args(["config", "diff.suppressBlankEmpty", "true"])).unwrap();
        std::fs::write(repo.join("notes.txt"), "a\n\nb\n").unwrap();
        let blank = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/3/before").unwrap();
        std::fs::write(repo.join("notes.txt"), "a\n\nc\n").unwrap();
        let past = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/3/after").unwrap();
        assert!(diff(&repo, &blank, &past, "notes.txt").unwrap().0.contains("\n a\n \n-b\n+c\n"));
        std::fs::write(repo.join("notes.txt"), "spring tide\n").unwrap();
        let same = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/2/before").unwrap();
        assert_eq!(changed(&repo, &after, &same).unwrap(), []);
        let _ = std::fs::remove_dir_all(home);
    }

    /// The files, the patch and where each file's first change is come from one Git process, and
    /// say what Git says of each file alone, whatever a file is called.
    #[test]
    fn two_snapshots_are_compared_in_one_go() {
        let (home, repo) = repository("compared-at-once");
        out(git(&repo).args(["config", "diff.noprefix", "true"])).unwrap();
        let before = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/1/before").unwrap();
        std::fs::write(repo.join("tides.csv"), "day,high\nmon,04:12\ntue,05:10\nwed,05:51\n").unwrap();
        std::fs::create_dir(repo.join("été")).unwrap();
        std::fs::write(repo.join("été/high water.txt"), "diff --git a/x b/x\n+++ b/x\n").unwrap();
        std::fs::write(repo.join("chart.png"), [0_u8, 159, 146, 150, 0, 1]).unwrap();
        std::fs::remove_file(repo.join("README.md")).unwrap();
        let after = record(&home.join("tmp"), &repo, "refs/icebow/turns/w1/1/after").unwrap();

        let all = compared(&repo, &before, &after).unwrap();
        let file = |path: &str, how, lines| Changed { path: path.into(), how, lines };
        assert_eq!(
            all.files,
            [
                file("README.md", How::Removed, Some((0, 1))),
                file("chart.png", How::Added, None),
                file("tides.csv", How::Changed, Some((2, 1))),
                file("été/high water.txt", How::Added, Some((2, 0))),
            ]
        );
        assert_eq!(all.files, changed(&repo, &before, &after).unwrap());
        let alone = all.files.iter().map(|file| diff(&repo, &before, &after, &file.path).unwrap().0);
        assert_eq!(all.patch, alone.collect::<String>());
        assert!(!all.cut);
        let starts = HashMap::from([("tides.csv".to_owned(), 3), ("été/high water.txt".to_owned(), 1)]);
        assert_eq!(all.starts, starts);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_path_that_git_quotes_is_read_as_it_is() {
        assert_eq!(unquoted("notes.txt"), "notes.txt");
        assert_eq!(unquoted(r#""\303\251t\303\251 \"two\"\\\tthree""#), "été \"two\"\\\tthree");
    }

    #[test]
    fn first_change_finds_the_first_changed_line_in_a_diff() {
        let diff = "diff --git a/tides.csv b/tides.csv\nindex 1a2b..3c4d 100644\n--- a/tides.csv\n+++ b/tides.csv\n\
                    @@ -1,3 +1,3 @@\n day,high\n-tue,05:03\n+tue,05:10\n\n\\ No newline at end of file\n";
        let picture =
            "diff --git a/chart.png b/chart.png\nnew file mode 100644\nBinary files /dev/null and b/chart.png differ\n";
        assert_eq!(first_change(diff), Some(2));
        assert_eq!(first_change("--- a/x\n+++ b/x\n@@ -0,0 +1,2 @@\n+one\n+two\n"), Some(1));
        assert_eq!(first_change(picture), None);
        assert_eq!(first_change(""), None);
    }
}
