//! The checks of a pull request, as code hosts tell them: which there are, how each stands, and how
//! they stand together.

use icebow_proto::{CheckItem, CheckRollup};
use serde_json::Value;

use crate::time::parse_rfc3339_ms;

/// The checks of a commit, one for each check: a re-run of a check leaves its earlier runs on the
/// commit, and only its latest run, the one started last, says how it stands.
pub(in crate::files) fn parse_checks_array(nodes: &[Value]) -> Vec<CheckItem> {
    let mut latest: Vec<(String, String, CheckItem)> = Vec::new();
    for node in nodes {
        let Some((workflow, started, check)) = parse_check(node) else { continue };
        match latest.iter_mut().find(|(w, _, kept)| *w == workflow && kept.name == check.name) {
            Some(kept) if started >= kept.1 => *kept = (workflow, started, check),
            Some(_) => {}
            None => latest.push((workflow, started, check)),
        }
    }
    latest.into_iter().map(|(_, _, check)| check).collect()
}

/// One check run or commit status, with the workflow it belongs to and when it started (an
/// RFC 3339 time, which orders as text), as `gh pr list` and GraphQL each tell them.
fn parse_check(node: &Value) -> Option<(String, String, CheckItem)> {
    let typename = node["__typename"].as_str().unwrap_or("");
    if typename == "StatusContext" || node.get("context").is_some() {
        let name = node["context"].as_str()?.to_owned();
        let state = node["state"].as_str().unwrap_or("").to_lowercase();
        let (status, conclusion) = match state.as_str() {
            "pending" | "expected" => ("in_progress".to_owned(), String::new()),
            "success" => ("completed".to_owned(), "success".to_owned()),
            other => ("completed".to_owned(), other.to_owned()),
        };
        let started = node["startedAt"].as_str().or_else(|| node["createdAt"].as_str()).unwrap_or("").to_owned();
        let check = CheckItem {
            name,
            status,
            conclusion,
            url: node["targetUrl"].as_str().unwrap_or_default().to_owned(),
            required: node["isRequired"].as_bool().unwrap_or(false),
            awaiting_approval: false,
        };
        return Some((String::new(), started, check));
    }
    let name = node["name"].as_str()?.to_owned();
    let status = node["status"].as_str().unwrap_or("").to_lowercase();
    let conclusion = node["conclusion"].as_str().unwrap_or("").to_lowercase();
    let awaiting_approval = status == "waiting" || conclusion == "action_required";
    let workflow = node["workflowName"]
        .as_str()
        .or_else(|| node["checkSuite"]["workflowRun"]["workflow"]["name"].as_str())
        .unwrap_or("")
        .to_owned();
    let started = node["startedAt"].as_str().or_else(|| node["completedAt"].as_str()).unwrap_or("").to_owned();
    let check = CheckItem {
        name,
        status,
        conclusion,
        url: node["detailsUrl"].as_str().or_else(|| node["url"].as_str()).unwrap_or_default().to_owned(),
        required: node["isRequired"].as_bool().unwrap_or(false),
        awaiting_approval,
    };
    Some((workflow, started, check))
}

pub(in crate::files) fn rollup_checks(checks: &[CheckItem]) -> CheckRollup {
    if checks.is_empty() {
        return CheckRollup::None;
    }
    if checks.iter().any(|c| matches!(c.conclusion.as_str(), "failure" | "timed_out" | "startup_failure" | "error")) {
        return CheckRollup::Failed;
    }
    if checks.iter().any(|c| c.awaiting_approval) {
        return CheckRollup::AwaitingApproval;
    }
    if checks.iter().any(|c| c.status != "completed" && !c.status.is_empty()) {
        return CheckRollup::Pending;
    }
    if checks.iter().any(|c| matches!(c.conclusion.as_str(), "success" | "neutral" | "skipped")) {
        return CheckRollup::Passed;
    }
    CheckRollup::Unknown
}

pub(in crate::files) fn graphql_checks(pr: &Value) -> Vec<CheckItem> {
    let nodes = pr["commits"]["nodes"]
        .as_array()
        .and_then(|n| n.first())
        .and_then(|c| c["commit"]["statusCheckRollup"]["contexts"]["nodes"].as_array())
        .map(Vec::as_slice)
        .unwrap_or_default();
    let mut checks = parse_checks_array(nodes);
    if pr["state"] == "OPEN" && !graphql_checks_unread(pr) {
        add_unreported(&mut checks, required_contexts(&pr["baseRef"]), |required, name| required == name);
    }
    checks
}

/// The checks the base branch asks for, by its protection rule and by rulesets. GitHub lists a check
/// with the commit's others only once something reports it.
fn required_contexts(base: &Value) -> Vec<String> {
    let by_rule = base["refUpdateRule"]["requiredStatusCheckContexts"].as_array().into_iter().flatten();
    let by_rulesets = base["rules"]["nodes"].as_array().into_iter().flatten();
    let by_rulesets = by_rulesets
        .filter_map(|rule| rule["parameters"]["requiredStatusChecks"].as_array())
        .flatten()
        .map(|check| &check["context"]);
    by_rule.chain(by_rulesets).filter_map(Value::as_str).map(str::to_owned).collect()
}

/// Adds the `required` checks that none of `checks` stands for, as still to come.
pub(in crate::files) fn add_unreported(
    checks: &mut Vec<CheckItem>,
    required: Vec<String>,
    stands_for: impl Fn(&str, &str) -> bool,
) {
    for name in required {
        if !checks.iter().any(|check| stands_for(&name, &check.name)) {
            checks.push(CheckItem { name, status: "expected".to_owned(), required: true, ..CheckItem::default() });
        }
    }
}

/// How long after a pull request got its head commit the first check may still show up.
const CHECKS_SHOW_UP_WITHIN_MS: u64 = 3 * 60 * 1000;

/// Whether the pull request of `repository`, which lists no checks, only has none because they have
/// not started: it is open, it or its head commit was made just now, and the repository's latest pull
/// requests, `recent`, do get checks. When it was last updated does not count, as a comment or an
/// approval updates it too, and GitHub no longer tells when a commit was pushed.
pub(in crate::files) fn graphql_checks_to_come(repository: &Value, now_ms: u64) -> bool {
    let pr = &repository["pullRequest"];
    let head = |pr: &Value| pr["commits"]["nodes"][0]["commit"].clone();
    // The clock of who made the commit may be ahead.
    let just_now = |at: &Value| {
        let at_ms = at.as_str().and_then(parse_rfc3339_ms);
        at_ms.is_some_and(|at_ms| now_ms.abs_diff(at_ms) < CHECKS_SHOW_UP_WITHIN_MS)
    };
    pr["state"] == "OPEN"
        && (just_now(&pr["createdAt"]) || just_now(&head(pr)["committedDate"]))
        && repository["recent"]["nodes"]
            .as_array()
            .is_some_and(|recent| recent.iter().any(|pr| !head(pr)["statusCheckRollup"].is_null()))
}

/// Whether the pull request has more checks than one answer lists.
pub(in crate::files) fn graphql_checks_unread(pr: &Value) -> bool {
    pr["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["pageInfo"]["hasNextPage"] == true
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_rerun_check_stands_as_its_latest_run_and_not_as_the_run_it_replaced() {
        // As `gh pr list` tells them: the failed run first, its passing re-run after it.
        let listed = [
            json!({ "__typename": "CheckRun", "name": "test", "workflowName": "CI", "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-12-01T10:00:00Z", "completedAt": "2026-12-01T10:05:00Z" }),
            json!({ "__typename": "CheckRun", "name": "test", "workflowName": "CI", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-12-01T11:00:00Z", "completedAt": "2026-12-01T11:05:00Z" }),
            json!({ "__typename": "CheckRun", "name": "lint", "workflowName": "CI", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-12-01T10:00:00Z" }),
        ];
        let checks = parse_checks_array(&listed);
        assert_eq!(checks.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["test", "lint"]);
        assert_eq!(checks[0].conclusion, "success");
        assert_eq!(rollup_checks(&checks), CheckRollup::Passed, "the failure was re-run and passed");

        // As GraphQL may tell them, newest first, with the re-run still going.
        let workflow = json!({ "workflowRun": { "workflow": { "name": "CI" } } });
        let told = [
            json!({ "__typename": "CheckRun", "name": "test", "checkSuite": workflow, "status": "IN_PROGRESS", "conclusion": null, "startedAt": "2026-12-01T11:00:00Z" }),
            json!({ "__typename": "CheckRun", "name": "test", "checkSuite": workflow, "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-12-01T10:00:00Z" }),
        ];
        let checks = parse_checks_array(&told);
        assert_eq!(checks.len(), 1);
        assert_eq!(rollup_checks(&checks), CheckRollup::Pending, "the re-run is what stands, still running");
    }

    #[test]
    fn checks_of_one_name_in_different_workflows_are_each_kept() {
        let listed = [
            json!({ "__typename": "CheckRun", "name": "test", "workflowName": "Linux", "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-12-01T10:00:00Z" }),
            json!({ "__typename": "CheckRun", "name": "test", "workflowName": "macOS", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-12-01T11:00:00Z" }),
        ];
        let checks = parse_checks_array(&listed);
        assert_eq!(checks.len(), 2);
        assert_eq!(rollup_checks(&checks), CheckRollup::Failed);
    }

    #[test]
    fn a_required_check_that_has_not_reported_yet_is_still_to_come() {
        let told = |state: &str, more: bool| {
            json!({
                "state": state,
                "baseRef": {
                    "refUpdateRule": { "requiredStatusCheckContexts": ["test", "build (windows)"] },
                    "rules": { "nodes": [
                        { "parameters": null },
                        { "parameters": {} },
                        { "parameters": { "requiredStatusChecks": [{ "context": "lint" }, { "context": "build (windows)" }] } }
                    ] }
                },
                "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "contexts": {
                    "pageInfo": { "hasNextPage": more },
                    "nodes": [{ "__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS" }]
                } } } }] }
            })
        };
        let checks = graphql_checks;
        let found = checks(&told("OPEN", false));
        let names: Vec<_> = found.iter().map(|c| (c.name.as_str(), c.status.as_str(), c.required)).collect();
        let expected =
            [("test", "completed", false), ("build (windows)", "expected", true), ("lint", "expected", true)];
        assert_eq!(names, expected);
        assert_eq!(rollup_checks(&found), CheckRollup::Pending);

        assert_eq!(checks(&told("MERGED", false)).len(), 1, "merged without it");
        assert_eq!(checks(&told("OPEN", true)).len(), 1, "it may be among those not read");
    }

    #[test]
    fn checks_are_to_come_on_a_pull_request_that_just_changed_where_others_get_them() {
        let told = |state: &str, created: &str, committed: &str, others: Value| {
            let commits = |commit: Value| json!({ "nodes": [{ "commit": commit }] });
            json!({
                "recent": { "nodes": [
                    { "commits": commits(json!({ "statusCheckRollup": others })) },
                    { "commits": commits(json!({ "statusCheckRollup": null })) }
                ] },
                "pullRequest": {
                    "state": state,
                    "createdAt": created,
                    "updatedAt": "2026-12-28T22:29:03Z",
                    "commits": commits(json!({ "committedDate": committed, "statusCheckRollup": null }))
                }
            })
        };
        let at = |time: &str| parse_rfc3339_ms(time).unwrap();
        let passed = || json!({ "state": "SUCCESS" });
        let (opened, pushed) = ("2026-12-28T21:58:53Z", "2026-12-28T22:06:25Z");
        let to_come = |told: &Value, now: &str| graphql_checks_to_come(told, at(now));

        let pull = told("OPEN", opened, pushed, passed());
        assert!(to_come(&pull, "2026-12-28T22:06:45Z"), "just pushed to");
        assert!(!to_come(&pull, "2026-12-28T22:10:00Z"), "none started");
        assert!(!to_come(&pull, "2026-12-28T22:29:10Z"), "a comment or an approval starts none");
        let earlier_work = told("OPEN", opened, "2026-12-20T09:00:00Z", passed());
        assert!(to_come(&earlier_work, "2026-12-28T21:59:10Z"), "just opened");
        assert!(to_come(&pull, "2026-12-28T22:06:10Z"), "the clock of who made the commit is ahead");
        assert!(!to_come(&pull, "2026-12-28T21:50:00Z"), "but not by that much");

        let no_ci = told("OPEN", opened, pushed, Value::Null);
        assert!(!to_come(&no_ci, "2026-12-28T22:06:45Z"), "no pull request gets any");
        assert!(!to_come(&told("MERGED", opened, pushed, passed()), "2026-12-28T22:06:45Z"));
    }
}
