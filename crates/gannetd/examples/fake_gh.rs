use std::process::Command;

use serde_json::{Value, json};

/// What `git` says in the folder `gh` runs in.
fn git(args: &[&str]) -> String {
    let told = Command::new("git").args(args).output().map(|done| done.stdout).unwrap_or_default();
    String::from_utf8_lossy(&told).trim().to_owned()
}

/// The pull request of `branch`: the one the scripted agent opened, or a test left, as `OPEN` or
/// `MERGED` in `fake-pr` in the repository's git folder, with the branch's commit at its head.
fn pull_request(branch: &str) -> Value {
    let kept = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    let Ok(state) = std::fs::read_to_string(std::path::Path::new(&kept).join("fake-pr")) else { return json!([]) };
    let head = git(&["rev-parse", branch]);
    let url = "https://github.com/ada/storefront/pull/7";
    json!([{ "number": 7, "state": state.trim(), "headRefOid": head, "url": url }])
}

/// The open pull requests: one from the branch a test named in `fake-open-pr` in the repository's git
/// folder, or none.
fn open_pulls() -> Value {
    let kept = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]);
    let Ok(branch) = std::fs::read_to_string(std::path::Path::new(&kept).join("fake-open-pr")) else {
        return json!([]);
    };
    json!([{ "number": 12, "title": "Fix the Tuesday times", "headRefName": branch.trim(), "isCrossRepository": false }])
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ends = std::env::var("GANNET_FAKE_CI").unwrap_or_else(|_| "success".to_owned());
    let asked: Vec<&str> = args.iter().map(String::as_str).collect();
    let told = match asked.as_slice() {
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
        ["pr", "list", "--state", "open", ..] => open_pulls(),
        _ => std::process::exit(1),
    };
    println!("{told}");
}
