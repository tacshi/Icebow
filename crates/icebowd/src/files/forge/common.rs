//! What every REST forge adapter shares: remote and URL parsing, head-commit guards, what is left of
//! a merged branch, unified diffs, and timestamps.

use std::future::Future;

use anyhow::{Result, bail};
use icebow_proto::{ForgeAuthor, ForgeRepo, PullFile};

use crate::files::github::{ListQuery, MergedBranch, file_patch, same_commit, short_sha};

/// How many pages of a paginated list are read at most.
pub(super) const MAX_PAGES: u32 = 10;

/// The first `limit` items `wanted` of a paginated list. `read` reads a page, counted from 1: its
/// items, and whether another may follow.
pub(super) async fn first_matching<T, F: Future<Output = Result<(Vec<T>, bool)>>>(
    limit: usize,
    wanted: impl Fn(&T) -> bool,
    read: impl Fn(u32) -> F,
) -> Result<Vec<T>> {
    let mut found = Vec::new();
    for page in 1..=MAX_PAGES {
        let (items, more) = read(page).await?;
        found.extend(items.into_iter().filter(&wanted));
        if found.len() >= limit || !more {
            break;
        }
    }
    found.truncate(limit);
    Ok(found)
}

/// Who is signed in to `host`, as `ask` tells, when only what they opened is wanted; else no one.
pub(super) async fn me_for(asked: &ListQuery<'_>, host: &str, ask: impl Future<Output = String>) -> Result<String> {
    if asked.author != Some(&ForgeAuthor::Me) {
        return Ok(String::new());
    }
    let me = ask.await;
    if me.is_empty() {
        bail!("Could not tell who is signed in to {host}.");
    }
    Ok(me)
}

/// Whether `query` is in the name of `repo`, for a forge that does not search its own.
pub(super) fn repo_named(repo: &ForgeRepo, query: &str) -> bool {
    repo.full_name.to_lowercase().contains(&query.trim().to_lowercase())
}

/// Splits an HTTPS or SSH git remote URL into `(lowercase_host, clean_repo_path)`.
pub(super) fn split_git_remote(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim();
    if trimmed.contains('?') || trimmed.contains('#') {
        return None;
    }
    let (authority, path, web) =
        if let Some(rest) = trimmed.strip_prefix("https://").or_else(|| trimmed.strip_prefix("http://")) {
            let (authority, path) = rest.split_once('/')?;
            (authority, path, true)
        } else if let Some(rest) = trimmed.strip_prefix("ssh://") {
            let (authority, path) = rest.split_once('/')?;
            (authority, path, false)
        } else {
            // SCP-style SSH URL: `git@gitlab.com:group/sub/repo.git`
            let (authority, path) = trimmed.split_once(':').filter(|(left, _)| !left.contains('/'))?;
            (authority, path, false)
        };
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    // An SSH port says nothing about the web host; an HTTPS one is part of it.
    let host = if web { host_port } else { host_port.split(':').next().unwrap_or(host_port) };
    if host.is_empty() || host.contains("..") {
        return None;
    }
    Some((host.to_ascii_lowercase(), clean_repo_path(path)?))
}

pub(super) fn clean_repo_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let segs: Vec<&str> = trimmed.split('/').collect();
    if segs.len() < 2 || segs.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return None;
    }
    Some(segs.join("/"))
}

pub(super) fn encode_path_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

/// The web URLs in `text`, without the markup or punctuation around them.
pub(crate) fn urls_in(text: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(pos) = rest.find("http://").into_iter().chain(rest.find("https://")).min() {
        let slice = &rest[pos..];
        let end = slice
            .find(|c: char| c.is_whitespace() || matches!(c, ')' | ']' | '>' | '"' | '\'' | '`' | '*'))
            .unwrap_or(slice.len());
        found.push(slice[..end].trim_end_matches(['.', ',', ';', ':', '!']));
        rest = &slice[end.max(1)..];
    }
    found
}

pub(super) fn parse_iso_ms(raw: Option<&str>) -> u64 {
    raw.and_then(crate::time::parse_rfc3339_ms).unwrap_or(0)
}

/// Refuses to act on `item` unless its `live` head commit is the one the person saw. Either side may
/// be abbreviated, as Bitbucket abbreviates the commits it lists.
pub(super) fn ensure_head(item: &str, live: &str, expected: &str) -> Result<()> {
    let expected = expected.trim();
    if expected.is_empty() {
        bail!("Acting on {item} requires expected_head_sha.");
    }
    if same_commit(live, expected) {
        return Ok(());
    }
    bail!(
        "{item} moved to {} (expected {}). Refresh to review the new commits first.",
        short_sha(live),
        short_sha(expected)
    )
}

/// What a forge says of the branch a merged pull request came from.
pub(super) enum BranchTip {
    Gone,
    At {
        sha: String,
        protected: bool,
    },
    /// It could not be asked, so the branch counts as there and is left alone.
    Unknown,
}

/// The branch `name`, merged at `head`. It can be deleted there only while it still points at what
/// was merged: one pushed to since, or made anew under the same name, holds other work.
pub(super) fn merged_branch(name: String, head: String, fork: bool, tip: BranchTip) -> MergedBranch {
    let (there, deletable) = match tip {
        _ if fork => (false, false),
        BranchTip::Gone => (false, false),
        BranchTip::Unknown => (true, false),
        BranchTip::At { sha, protected } => {
            (true, !protected && !head.is_empty() && !sha.is_empty() && same_commit(&sha, &head))
        }
    };
    let deletable_there = deletable.then(|| name.clone());
    MergedBranch { name, head, there, deletable_there, fork }
}

/// Lines added and removed by the hunks of one file's patch.
pub(super) fn count_changes(patch: &str) -> (u32, u32) {
    let hunks = patch.lines().skip_while(|line| !line.starts_with("@@"));
    hunks.fold((0, 0), |(added, removed), line| match line.as_bytes().first() {
        Some(b'+') => (added + 1, removed),
        Some(b'-') => (added, removed + 1),
        _ => (added, removed),
    })
}

/// Splits `git diff` output into its files.
pub(super) fn split_unified_diff(diff: &str) -> Vec<PullFile> {
    let mut files: Vec<(String, PullFile)> = Vec::new();
    let mut in_hunks = false;
    for line in diff.lines() {
        // A line of a hunk starts with a space, `+`, `-` or `\`, so this is always a new file.
        if let Some(paths) = line.strip_prefix("diff --git ") {
            in_hunks = false;
            let path = unchanged_path(paths);
            let file = PullFile {
                path: path.clone(),
                status: "modified".to_owned(),
                additions: 0,
                deletions: 0,
                patch: String::new(),
            };
            files.push((path, file));
            continue;
        }
        let Some((old_path, file)) = files.last_mut() else { continue };
        if line.starts_with("@@") {
            in_hunks = true;
        }
        if in_hunks {
            match line.as_bytes().first() {
                Some(b'+') => file.additions += 1,
                Some(b'-') => file.deletions += 1,
                _ => {}
            }
            if !file.patch.is_empty() {
                file.patch.push('\n');
            }
            file.patch.push_str(line);
        } else if line.starts_with("new file mode") {
            "added".clone_into(&mut file.status);
        } else if line.starts_with("deleted file mode") {
            "removed".clone_into(&mut file.status);
        } else if let Some(from) = line.strip_prefix("rename from ") {
            *old_path = unquote(from);
        } else if let Some(to) = line.strip_prefix("rename to ") {
            "renamed".clone_into(&mut file.status);
            file.path = unquote(to);
        } else if let Some(path) = line.strip_prefix("--- ").and_then(side_path) {
            old_path.clone_from(&path);
            file.path = path;
        } else if let Some(path) = line.strip_prefix("+++ ").and_then(side_path) {
            file.path = path;
        }
    }
    let headed = files.into_iter().map(|(old_path, mut file)| {
        if !file.patch.is_empty() {
            file.patch = file_patch(&file.status, &old_path, &file.path, &file.patch);
        }
        file
    });
    headed.collect()
}

/// The path in a `--- a/…` or `+++ b/…` header; none for `/dev/null`.
fn side_path(raw: &str) -> Option<String> {
    let path = unquote(raw.trim_end_matches('\t'));
    path.strip_prefix("a/").or_else(|| path.strip_prefix("b/")).map(str::to_owned)
}

/// The path in `a/<path> b/<path>`, for a file whose headers name none (binary, or only its mode).
fn unchanged_path(paths: &str) -> String {
    let half = paths.len().saturating_sub(1) / 2;
    let same = paths.get(..half).zip(paths.get(half + 1..)).and_then(|(a, b)| side_path(a).zip(side_path(b)));
    same.filter(|(a, b)| a == b).map(|(a, _)| a).unwrap_or_default()
}

/// Undoes git's C-style quoting of a path with unusual bytes (`"b/caf\303\251.rs"`).
fn unquote(raw: &str) -> String {
    let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else { return raw.to_owned() };
    let mut out = Vec::with_capacity(inner.len());
    let mut bytes = inner.bytes().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        match bytes.next() {
            Some(b'n') => out.push(b'\n'),
            Some(b't') => out.push(b'\t'),
            Some(b'r') => out.push(b'\r'),
            Some(digit @ b'0'..=b'7') => {
                let mut value = u32::from(digit - b'0');
                for _ in 0..2 {
                    let Some(next) = bytes.next_if(|b| matches!(b, b'0'..=b'7')) else { break };
                    value = value * 8 + u32::from(next - b'0');
                }
                out.push(value as u8);
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remotes_split_their_authority_before_anything_in_the_path() {
        let split = |url: &str| split_git_remote(url).unwrap();
        assert_eq!(split("https://ada:tok@Git.Corp:8443/org/app.git"), ("git.corp:8443".into(), "org/app".into()));
        assert_eq!(split("ssh://git@git.corp:2222/org/app.git"), ("git.corp".into(), "org/app".into()));
        assert_eq!(split("git@gitlab.com:org/sub/app.git"), ("gitlab.com".into(), "org/sub/app".into()));
        // An `@` in the path must not turn what follows it into the host a token is sent to.
        assert_eq!(split("https://evil.example/x@gitlab.com/org/app").0, "evil.example");
        assert_eq!(split_git_remote("/srv/git/app.git"), None);
    }

    #[test]
    fn a_merged_branch_is_deletable_only_while_it_points_at_what_merged() {
        let left = |tip| merged_branch("feat".into(), "abc1234def56".into(), false, tip);
        let at = |sha: &str, protected| BranchTip::At { sha: sha.into(), protected };

        assert_eq!(left(at("abc1234def567890", false)).deletable_there.as_deref(), Some("feat"));
        let pushed_since = left(at("999999999999", false));
        assert!(pushed_since.there && pushed_since.deletable_there.is_none());
        assert!(left(at("abc1234def56", true)).deletable_there.is_none());
        let unknown = left(BranchTip::Unknown);
        assert!(unknown.there && unknown.deletable_there.is_none(), "a failed look is not a deleted branch");
        assert!(!left(BranchTip::Gone).there);
    }

    #[test]
    fn head_guards_take_abbreviated_commits_and_refuse_moved_or_missing_ones() {
        let full = "babe5678babe5678babe5678babe5678babe5678";
        assert!(ensure_head("PR #1", full, &full[..12]).is_ok());
        assert!(ensure_head("PR #1", &full[..12], full).is_ok());
        assert!(ensure_head("PR #1", full, "0000000000").is_err());
        assert!(ensure_head("PR #1", full, "").is_err());
    }

    #[test]
    fn unified_diffs_split_into_files_whatever_their_lines_look_like() {
        let diff = "diff --git a/src/a b.rs b/src/a b.rs\nindex 1..2 100644\n--- a/src/a b.rs\t\n+++ b/src/a b.rs\t\n\
                    @@ -1,2 +1,2 @@\n--- a comment\n+++ b/not/a/header\n context\n\
                    diff --git a/gone.rs b/gone.rs\ndeleted file mode 100644\n--- a/gone.rs\n+++ /dev/null\n@@ -1 +0,0 @@\n-x\n\
                    diff --git a/old.rs b/new.rs\nsimilarity index 100%\nrename from old.rs\nrename to new.rs\n\
                    diff --git a/logo.png b/logo.png\nnew file mode 100644\nBinary files /dev/null and b/logo.png differ\n\
                    diff --git \"a/caf\\303\\251.rs\" \"b/caf\\303\\251.rs\"\n--- \"a/caf\\303\\251.rs\"\n+++ \"b/caf\\303\\251.rs\"\n@@ -0,0 +1 @@\n+y\n";
        let files = split_unified_diff(diff);
        let told: Vec<_> =
            files.iter().map(|f| (f.path.as_str(), f.status.as_str(), f.additions, f.deletions)).collect();
        assert_eq!(
            told,
            vec![
                ("src/a b.rs", "modified", 1, 1),
                ("gone.rs", "removed", 0, 1),
                ("new.rs", "renamed", 0, 0),
                ("logo.png", "added", 0, 0),
                ("café.rs", "modified", 1, 0),
            ]
        );
        assert!(files[0].patch.starts_with("--- a/src/a b.rs\n+++ b/src/a b.rs\n@@ -1,2 +1,2 @@\n--- a comment"));
        assert!(files[1].patch.starts_with("--- a/gone.rs\n+++ /dev/null\n@@"));
        assert_eq!(count_changes(&files[0].patch), (1, 1));
    }

    #[test]
    fn urls_are_found_inside_markup_and_punctuation() {
        let text = "See [#4](https://github.com/ada/icebow/pull/4), `https://codeberg.org/ada/icebow/pulls/7`.";
        assert_eq!(
            urls_in(text),
            vec!["https://github.com/ada/icebow/pull/4", "https://codeberg.org/ada/icebow/pulls/7"]
        );
    }
}
