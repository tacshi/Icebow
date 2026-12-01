use std::process::Command;

use serde_json::{Value, json};

/// What `git` says in the folder `gh` runs in.
fn git(args: &[&str]) -> String {
    let told = Command::new("git").args(args).output().map(|done| done.stdout).unwrap_or_default();
    String::from_utf8_lossy(&told).trim().to_owned()
}

fn common_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]))
}

/// The pull request of `branch`: the one the scripted agent opened, or a test left, as `OPEN` or
/// `MERGED` in `fake-pr` in the repository's git folder, with the branch's commit at its head.
fn pull_request(branch: &str) -> Value {
    let Ok(state) = std::fs::read_to_string(common_dir().join("fake-pr")) else { return json!([]) };
    let head = git(&["rev-parse", branch]);
    let url = "https://github.com/ada/storefront/pull/7";
    json!([{ "number": 7, "state": state.trim(), "headRefOid": head, "url": url }])
}

/// The open pull requests: one from the branch a test named in `fake-open-pr` in the repository's git
/// folder, or none.
fn open_pulls() -> Value {
    let dir = common_dir();
    let Ok(branch) = std::fs::read_to_string(dir.join("fake-open-pr")) else {
        return json!([]);
    };
    let branch = branch.trim();
    let head = git(&["rev-parse", branch]);
    let head = if head.is_empty() { "abc1234567890".to_owned() } else { head };
    let state =
        std::fs::read_to_string(dir.join("fake-pr")).map(|s| s.trim().to_owned()).unwrap_or_else(|_| "OPEN".to_owned());
    json!([{
        "number": 12,
        "title": "Fix the Tuesday times",
        "url": "https://github.com/ada/storefront/pull/12",
        "state": state,
        "author": { "login": "ada" },
        "body": "Updates Tuesday tide calculation.",
        "isDraft": false,
        "isCrossRepository": false,
        "headRefName": branch,
        "baseRefName": "main",
        "headRefOid": head,
        "mergeable": "MERGEABLE",
        "reviewDecision": "APPROVED",
        "statusCheckRollup": [{ "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "https://github.com/ada/storefront/actions/runs/77" }],
        "comments": [],
        "updatedAt": "2026-12-01T10:00:00Z",
        "labels": [{ "name": "bug" }],
        "additions": 14,
        "deletions": 3,
        "changedFiles": 2
    }])
}

fn fake_issues() -> Value {
    json!([{
        "number": 18,
        "title": "Support dark theme",
        "url": "https://github.com/ada/storefront/issues/18",
        "state": "OPEN",
        "author": { "login": "bob" },
        "body": "Please add dark theme tokens.",
        "comments": [{ "id": "ic1", "author": { "login": "ada" }, "body": "On it!", "updatedAt": "2026-12-01T11:00:00Z" }],
        "updatedAt": "2026-12-01T11:00:00Z",
        "labels": [{ "name": "enhancement" }]
    }])
}

fn fake_graphql() -> Value {
    let dir = common_dir();
    if let Ok(raw) = std::fs::read_to_string(dir.join("fake-graphql.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        return val;
    }
    let head = git(&["rev-parse", "HEAD"]);
    let state =
        std::fs::read_to_string(dir.join("fake-pr")).map(|s| s.trim().to_owned()).unwrap_or_else(|_| "OPEN".to_owned());
    let check = json!({
        "__typename": "CheckRun",
        "name": "test",
        "status": "COMPLETED",
        "conclusion": "SUCCESS",
        "detailsUrl": "https://github.com/ada/storefront/actions/runs/77",
        "isRequired": true
    });
    let commits = json!({ "nodes": [{ "commit": { "statusCheckRollup": { "contexts": { "nodes": [check] } } } }] });
    let pr = json!({
        "number": 12,
        "title": "Fix the Tuesday times",
        "url": "https://github.com/ada/storefront/pull/12",
        "state": state,
        "body": "Updates Tuesday tide calculation.",
        "isDraft": false,
        "isCrossRepository": false,
        "headRefName": "tide-fix",
        "baseRefName": "main",
        "headRefOid": head,
        "mergeable": "MERGEABLE",
        "reviewDecision": "APPROVED",
        "additions": 14,
        "deletions": 3,
        "changedFiles": 2,
        "updatedAt": "2026-12-01T10:00:00Z",
        "author": { "login": "ada" },
        "labels": { "nodes": [{ "name": "bug" }] },
        "commits": commits,
        "reviewThreads": { "nodes": [] },
        "comments": { "nodes": [] }
    });
    json!({
        "data": {
            "viewer": { "login": "ada" },
            "repository": {
                "mergeCommitAllowed": true,
                "squashMergeAllowed": true,
                "rebaseMergeAllowed": false,
                "pullRequest": pr
            }
        }
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ends = std::env::var("GANNET_FAKE_CI").unwrap_or_else(|_| "success".to_owned());
    let asked: Vec<&str> = args.iter().map(String::as_str).collect();
    match asked.as_slice() {
        ["run", "view", "77", "--log-failed"] => {
            println!("line 1\nerror: test_tuesday_times failed\nline 3");
            return;
        }
        ["pr", "merge", num, ..] => {
            let dir = common_dir();
            let _ = std::fs::write(dir.join("fake-pr"), "MERGED");
            let _ = std::fs::write(dir.join("fake-merged"), format!("{num} {}", args.join(" ")));
            println!("Merged PR #{num}");
            return;
        }
        ["pr", "review", num, ..] => {
            let dir = common_dir();
            let _ = std::fs::write(dir.join("fake-reviewed"), format!("{num} {}", args.join(" ")));
            println!("Reviewed PR #{num}");
            return;
        }
        _ => {}
    }
    let told = match asked.as_slice() {
        ["api", "rate_limit"] => {
            let rem = if std::env::var("GANNET_FAKE_QUOTA").as_deref() == Ok("low") { 100 } else { 4900 };
            json!({ "resources": { "core": { "remaining": rem, "reset": 9_999_999_999_u64 }, "graphql": { "remaining": rem, "reset": 9_999_999_999_u64 } } })
        }
        ["api", "graphql", ..] => fake_graphql(),
        ["run", "list", "--commit", _, ..] => json!([{
            "databaseId": 77,
            "workflowName": "CI",
            "status": "completed",
            "conclusion": ends,
            "url": "https://github.com/ada/storefront/actions/runs/77",
        }]),
        ["run", "view", "77", "--json", "jobs"] => json!({ "jobs": [
            { "name": "daemon (windows-latest)", "conclusion": ends },
            { "name": "app", "conclusion": "success" },
        ]}),
        ["pr", "list", "--head", branch, ..] => pull_request(branch),
        ["pr", "list", "--state", _, ..] => open_pulls(),
        ["pr", "view", _, "--json", "headRefOid"] => json!({ "headRefOid": git(&["rev-parse", "HEAD"]) }),
        ["pr", "view", _, ..] => open_pulls()[0].clone(),
        ["issue", "list", ..] => fake_issues(),
        ["issue", "view", _, ..] => fake_issues()[0].clone(),
        _ => std::process::exit(1),
    };
    println!("{told}");
}
