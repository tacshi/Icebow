use std::{io::Write, process::Command};

use serde_json::{Value, json};

/// What `git` says in the folder `gh` runs in.
fn git(args: &[&str]) -> String {
    let told = Command::new("git").args(args).output().map(|done| done.stdout).unwrap_or_default();
    String::from_utf8_lossy(&told).trim().to_owned()
}

fn common_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]))
}

/// The repository asked about, as `gh` takes it: the one named in `asked`, or else the folder's
/// `origin` on GitHub. A folder whose `origin` is elsewhere stands for ada/storefront.
fn repository(asked: &[&str]) -> String {
    let named = |field: &str| asked.iter().find_map(|arg| arg.strip_prefix(field));
    if let (Some(owner), Some(name)) = (named("owner="), named("name=")) {
        return format!("{owner}/{name}");
    }
    if let Some(at) = asked.iter().position(|arg| *arg == "--repo")
        && let Some(repo) = asked.get(at + 1)
    {
        return (*repo).to_owned();
    }
    let origin = git(&["remote", "get-url", "origin"]);
    let repo = origin.strip_prefix("https://github.com/").map(|path| path.trim_end_matches(".git"));
    repo.unwrap_or("ada/storefront").to_owned()
}

/// The pull request of `branch`: the one the scripted agent opened, or a test left, as `OPEN` or
/// `MERGED` in `fake-pr` in the repository's git folder, with the branch's commit at its head.
fn pull_request(repo: &str, branch: &str) -> Value {
    let Ok(state) = std::fs::read_to_string(common_dir().join("fake-pr")) else { return json!([]) };
    let head = git(&["rev-parse", branch]);
    let url = format!("https://github.com/{repo}/pull/7");
    json!([{ "number": 7, "state": state.trim(), "headRefOid": head, "url": url }])
}

/// The open pull requests: one from the branch a test named in `fake-open-pr` in the repository's git
/// folder, or none.
fn open_pulls(repo: &str) -> Value {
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
        "url": format!("https://github.com/{repo}/pull/12"),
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
        "statusCheckRollup": [{ "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": format!("https://github.com/{repo}/actions/runs/77") }],
        "comments": [],
        "updatedAt": "2026-12-01T10:00:00Z",
        "labels": [{ "name": "bug" }],
        "additions": 14,
        "deletions": 3,
        "changedFiles": 2
    }])
}

fn fake_issues(repo: &str) -> Value {
    json!([{
        "number": 18,
        "title": "Support dark theme",
        "url": format!("https://github.com/{repo}/issues/18"),
        "state": "OPEN",
        "author": { "login": "bob" },
        "body": format!("Please add dark theme tokens.\n\n![Mock](https://github.com/{repo}/blob/main/docs/mock.png?raw=true)"),
        "comments": [{ "id": "ic1", "author": { "login": "ada" }, "body": "On it!", "updatedAt": "2026-12-01T11:00:00Z" }],
        "updatedAt": "2026-12-01T11:00:00Z",
        "labels": [{ "name": "enhancement" }]
    }])
}

/// The pull request that reverts #12 once a test reverted it, as GitHub would open it.
const REVERTING: u64 = 13;

/// What GitHub answers a GraphQL query or mutation in `asked`: deleting #12's branch or reverting
/// #12, each noted in the repository's git folder, or else the details of the pull request asked.
fn fake_graphql(asked: &[&str]) -> Value {
    let dir = common_dir();
    let repo = repository(asked);
    let query = asked.iter().find_map(|arg| arg.strip_prefix("query=")).unwrap_or_default();
    if query.contains("on PullRequestReviewThread") && asked.contains(&"cursor=previous") {
        return json!({"data":{"node":{"comments":{"nodes":[{"id":"first","body":"First reply"}],"pageInfo":{"hasPreviousPage":false}}}}});
    }
    if query.contains("deleteRef") {
        let _ = std::fs::write(dir.join("fake-branch-deleted"), asked.join(" "));
        return json!({ "data": { "deleteRef": { "clientMutationId": null } } });
    }
    if query.contains("revertPullRequest") {
        let _ = std::fs::write(dir.join("fake-reverted"), asked.join(" "));
        let url = format!("https://github.com/{repo}/pull/{REVERTING}");
        let reverting = json!({ "number": REVERTING, "url": url });
        return json!({ "data": { "revertPullRequest": { "revertPullRequest": reverting } } });
    }
    if let Ok(raw) = std::fs::read_to_string(dir.join("fake-graphql.json"))
        && let Ok(val) = serde_json::from_str::<Value>(&raw)
    {
        return val;
    }
    let number = asked.iter().find_map(|arg| arg.strip_prefix("number=")).and_then(|n| n.parse().ok());
    if number == Some(REVERTING) {
        return reverting_pull(&repo);
    }
    let head = git(&["rev-parse", "HEAD"]);
    let state =
        std::fs::read_to_string(dir.join("fake-pr")).map(|s| s.trim().to_owned()).unwrap_or_else(|_| "OPEN".to_owned());
    // A test leaves `fake-conflicting` for #12 to conflict with its base.
    let mergeable = if dir.join("fake-conflicting").exists() { "CONFLICTING" } else { "MERGEABLE" };
    let check = json!({
        "__typename": "CheckRun",
        "name": "test",
        "status": "COMPLETED",
        "conclusion": "SUCCESS",
        "detailsUrl": format!("https://github.com/{repo}/actions/runs/77"),
        "isRequired": true
    });
    let commits = json!({ "nodes": [{ "commit": { "statusCheckRollup": { "contexts": { "nodes": [check] } } } }] });
    let deleted = dir.join("fake-branch-deleted").exists();
    let pr = json!({
        "id": "PR_12",
        "number": 12,
        "title": "Fix the Tuesday times",
        "url": format!("https://github.com/{repo}/pull/12"),
        "state": state,
        "body": "Updates Tuesday tide calculation.",
        "isDraft": false,
        "isCrossRepository": false,
        "headRefName": "tide-fix",
        "baseRefName": "main",
        "headRefOid": head,
        "mergeable": mergeable,
        "reviewDecision": "APPROVED",
        "additions": 14,
        "deletions": 3,
        "changedFiles": 2,
        "updatedAt": "2026-12-01T10:00:00Z",
        "viewerCanDeleteHeadRef": !deleted,
        "headRef": if deleted { Value::Null } else { json!({ "id": "REF_tide_fix" }) },
        "author": { "login": "ada" },
        "labels": { "nodes": [{ "name": "bug" }] },
        "commits": commits,
        "reviewThreads": { "nodes": [] },
        "comments": { "nodes": [] }
    });
    if query.contains("pullRequests(headRefName:") {
        let nodes = if state == "MERGED" { json!([pr]) } else { json!([]) };
        return json!({
            "data": {
                "repository": {
                    "defaultBranchRef": { "name": "main" },
                    "pullRequests": { "nodes": nodes }
                }
            }
        });
    }
    in_repository(pr)
}

/// The pull request that reverts #12, open and new.
fn reverting_pull(repo: &str) -> Value {
    in_repository(json!({
        "id": "PR_13",
        "number": REVERTING,
        "title": "Revert \"Fix the Tuesday times\"",
        "url": format!("https://github.com/{repo}/pull/{REVERTING}"),
        "state": "OPEN",
        "body": format!("Reverts {repo}#12"),
        "isDraft": false,
        "isCrossRepository": false,
        "headRefName": "revert-12-tide-fix",
        "baseRefName": "main",
        "headRefOid": "f00dfeed1234567",
        "mergeable": "MERGEABLE",
        "reviewDecision": null,
        "additions": 3,
        "deletions": 14,
        "changedFiles": 2,
        "updatedAt": "2026-12-01T11:00:00Z",
        "viewerCanDeleteHeadRef": false,
        "headRef": { "id": "REF_revert" },
        "author": { "login": "ada" },
        "labels": { "nodes": [] },
        "commits": { "nodes": [] },
        "reviewThreads": { "nodes": [] },
        "comments": { "nodes": [] }
    }))
}

fn in_repository(pr: Value) -> Value {
    json!({
        "data": {
            "viewer": { "login": "ada" },
            "repository": {
                "mergeCommitAllowed": true,
                "squashMergeAllowed": true,
                "rebaseMergeAllowed": false,
                "defaultBranchRef": { "name": "main" },
                "pullRequest": pr
            }
        }
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ends = std::env::var("ICEBOW_FAKE_CI").unwrap_or_else(|_| "success".to_owned());
    let asked: Vec<&str> = args.iter().map(String::as_str).collect();
    let repo = repository(&asked);
    match asked.as_slice() {
        ["run", "view", "77", "--log-failed", "--job", "88"] => {
            println!("only job 88");
            return;
        }
        ["run", "view", "77", "--log-failed"] => {
            println!("line 1\nerror: test_tuesday_times failed\nline 3");
            return;
        }
        ["pr", "merge", num, ..] => {
            if let Some(pos) = asked.iter().position(|a| *a == "--match-head-commit")
                && let Some(want) = asked.get(pos + 1)
            {
                let live = git(&["rev-parse", "HEAD"]);
                if !live.is_empty() && *want != live {
                    eprintln!("Head branch was modified. Expected {want}, got {live}.");
                    std::process::exit(1);
                }
            }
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
        ["api", "--method", "POST", path, "--input", "-"] if *path == format!("repos/{repo}/pulls/12/reviews") => {
            let said = std::io::read_to_string(std::io::stdin()).unwrap_or_default();
            let _ = std::fs::write(common_dir().join("fake-reviewed"), said);
            println!("{}", json!({ "id": 1 }));
            return;
        }
        ["api", .., path] if *path == format!("repos/{repo}/contents/docs/mock.png?ref=main") => {
            let _ = std::io::stdout().write_all(b"\x89PNG\r\n\x1a\nmock");
            return;
        }
        ["auth", "status", ..] => {
            println!("github.com\n  Logged in to github.com account ada (keyring)");
            return;
        }
        _ => {}
    }
    let told = match asked.as_slice() {
        ["api", p, ..] if p.starts_with("user/repos") => json!([]),
        ["api", "--paginate", "--slurp", path] if *path == format!("repos/{repo}/pulls/12/files?per_page=100") => {
            let files: Vec<_> =
                (0..101).map(|i| json!({"filename":format!("file-{i}"), "patch":"x".repeat(11000)})).collect();
            json!([files[..100], files[100..]])
        }
        ["api", path] if *path == format!("repos/{repo}/pulls/12") => {
            json!({"head":{"sha":git(&["rev-parse","HEAD"])}, "changed_files":101})
        }
        ["api", "rate_limit"] => {
            let rem = if std::env::var("ICEBOW_FAKE_QUOTA").as_deref() == Ok("low") { 100 } else { 4900 };
            json!({ "resources": { "core": { "remaining": rem, "reset": 9_999_999_999_u64 }, "graphql": { "remaining": rem, "reset": 9_999_999_999_u64 } } })
        }
        ["api", "graphql", ..] => fake_graphql(&asked),
        ["run", "list", "--commit", _, ..] => json!([{
            "databaseId": 77,
            "workflowName": "CI",
            "status": "completed",
            "conclusion": ends,
            "url": format!("https://github.com/{repo}/actions/runs/77"),
        }]),
        ["run", "view", "77", "--json", "jobs"] => json!({ "jobs": [
            { "name": "daemon (windows-latest)", "conclusion": ends },
            { "name": "app", "conclusion": "success" },
        ]}),
        ["pr", "list", "--head", branch, ..] => pull_request(&repo, branch),
        ["pr", "list", "--state", _, ..] => open_pulls(&repo),
        ["pr", "view", _, "--json", "headRefOid"] => json!({ "headRefOid": git(&["rev-parse", "HEAD"]) }),
        ["pr", "view", _, ..] => open_pulls(&repo)[0].clone(),
        ["issue", "list", ..] => fake_issues(&repo),
        ["issue", "view", _, ..] => fake_issues(&repo)[0].clone(),
        _ => std::process::exit(1),
    };
    println!("{told}");
}
