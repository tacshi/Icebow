//! The files a pull request changes.

use std::path::Path;

use anyhow::{Context, Result, bail};
use icebow_proto::PullFile;
use serde_json::Value;

use super::{acts::pr_head_sha, gh::ask_json, names::repo_slug};

/// Lists the changed files and unified diff patches for pull request `number`.
pub(crate) async fn pull_files(folder: &Path, number: u64, expected_head: &str) -> Result<(String, Vec<PullFile>)> {
    let slug = repo_slug(folder).context("This repository is not on GitHub.")?;
    let endpoint = format!("repos/{slug}/pulls/{number}/files?per_page=100");
    if !expected_head.is_empty() && pr_head_sha(folder, number).await? != expected_head {
        bail!("The pull request changed. Refresh its details to load the new diff.");
    }
    let pages = ask_json(folder, &["api", "--paginate", "--slurp", &endpoint]).await?;
    let files: Vec<_> =
        pages.as_array().context("Missing changed file pages.")?.iter().flat_map(parse_pull_files).collect();
    let pr = ask_json(folder, &["api", &format!("repos/{slug}/pulls/{number}")]).await?;
    if !expected_head.is_empty() && pr["head"]["sha"].as_str() != Some(expected_head) {
        bail!("The pull request changed. Refresh its details to load the new diff.");
    }
    if pr["changed_files"].as_u64() != Some(files.len() as u64) {
        bail!("GitHub returned an incomplete changed-file list. Open the pull request on GitHub.");
    }
    Ok((slug, files))
}

/// Parses GitHub's `/pulls/{number}/files` REST array into [`PullFile`] entries with unified
/// diff headers ready for `diff_view`.
fn parse_pull_files(told: &Value) -> Vec<PullFile> {
    told.as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|f| {
            let path = f["filename"].as_str()?.to_owned();
            let status = f["status"].as_str().unwrap_or("modified").to_lowercase();
            let additions = f["additions"].as_u64().unwrap_or(0) as u32;
            let deletions = f["deletions"].as_u64().unwrap_or(0) as u32;
            let patch = f["patch"]
                .as_str()
                .filter(|p| !p.trim().is_empty())
                .map(|raw| file_patch(&status, f["previous_filename"].as_str().unwrap_or(&path), &path, raw))
                .unwrap_or_default();
            Some(PullFile { path, status, additions, deletions, patch })
        })
        .collect()
}

/// The patch of one file, its `hunks` under the `---`/`+++` headers the diff view reads.
pub(crate) fn file_patch(status: &str, old_path: &str, path: &str, hunks: &str) -> String {
    let (old, new) = match status {
        "added" => ("/dev/null".to_owned(), format!("b/{path}")),
        "removed" => (format!("a/{old_path}"), "/dev/null".to_owned()),
        _ => (format!("a/{old_path}"), format!("b/{path}")),
    };
    format!("--- {old}\n+++ {new}\n{hunks}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parse_pull_files_builds_unified_patches_and_handles_binary_files() {
        let payload = json!([
            {
                "filename": "src/new.rs",
                "status": "added",
                "additions": 2,
                "deletions": 0,
                "patch": "@@ -0,0 +1,2 @@\n+fn a() {}\n+fn b() {}"
            },
            {
                "filename": "src/renamed.rs",
                "previous_filename": "src/old.rs",
                "status": "renamed",
                "additions": 1,
                "deletions": 1,
                "patch": "@@ -1 +1 @@\n-old\n+new"
            },
            {
                "filename": "assets/icon.png",
                "status": "modified",
                "additions": 0,
                "deletions": 0
            }
        ]);
        let files = parse_pull_files(&payload);
        assert_eq!(files.len(), 3);
        assert!(files[0].patch.starts_with("--- /dev/null\n+++ b/src/new.rs\n@@ -0,0 +1,2 @@"));
        assert!(files[1].patch.starts_with("--- a/src/old.rs\n+++ b/src/renamed.rs\n@@ -1 +1 @@"));
        assert!(files[2].patch.is_empty());
    }
}
