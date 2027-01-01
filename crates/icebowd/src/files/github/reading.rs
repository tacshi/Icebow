//! Reads what GitHub tells of pull requests and issues, in the same words wherever it does.

use icebow_proto::{GitHubComment, IssueSummary, Mergeability, PullSummary, ReviewDecision};
use serde_json::Value;

use super::checks::{parse_checks_array, rollup_checks};

pub(super) fn parse_mergeability(raw: Option<&str>) -> Mergeability {
    match raw {
        Some("MERGEABLE") => Mergeability::Mergeable,
        Some("CONFLICTING") => Mergeability::Conflicting,
        _ => Mergeability::Unknown,
    }
}

pub(super) fn parse_review_decision(raw: Option<&str>) -> ReviewDecision {
    match raw {
        Some("APPROVED") => ReviewDecision::Approved,
        Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewDecision::ReviewRequired,
        _ => ReviewDecision::None,
    }
}

fn parse_labels(val: &Value) -> Vec<String> {
    let nodes = val["nodes"].as_array().or_else(|| val.as_array());
    nodes.map(|items| items.iter().filter_map(|l| l["name"].as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

pub(super) fn parse_iso_ms(raw: Option<&str>) -> u64 {
    raw.and_then(crate::time::parse_rfc3339_ms).unwrap_or(0)
}

pub(super) fn parse_comments(nodes: &[Value]) -> Vec<GitHubComment> {
    nodes
        .iter()
        .enumerate()
        .map(|(idx, c)| GitHubComment {
            id: c["id"].as_str().map(str::to_owned).unwrap_or_else(|| format!("c{idx}")),
            author: c["author"]["login"].as_str().unwrap_or_default().to_owned(),
            body: c["body"].as_str().unwrap_or_default().to_owned(),
            updated_ms: ["updatedAt", "createdAt", "submittedAt"]
                .iter()
                .find_map(|at| c[at].as_str())
                .map_or(0, |at| parse_iso_ms(Some(at))),
        })
        .collect()
}

pub(super) fn parse_pull_summary(v: &Value, repo: &str) -> Option<PullSummary> {
    let number = v["number"].as_u64()?;
    let checks_raw = v["statusCheckRollup"].as_array().map(Vec::as_slice).unwrap_or_default();
    let checks = rollup_checks(&parse_checks_array(checks_raw));
    let comment_count = v["comments"]
        .as_array()
        .map(|a| a.len() as u32)
        .or_else(|| v["comments"]["totalCount"].as_u64().map(|n| n as u32))
        .unwrap_or(0);
    Some(PullSummary {
        forge: icebow_proto::ForgeKind::GitHub,
        forge_host: String::new(),
        number,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        url: v["url"].as_str().unwrap_or_default().to_owned(),
        state: v["state"].as_str().unwrap_or("OPEN").to_lowercase(),
        repo: repo.to_owned(),
        author: v["author"]["login"].as_str().unwrap_or_default().to_owned(),
        draft: v["isDraft"].as_bool().unwrap_or(false),
        fork: v["isCrossRepository"].as_bool().unwrap_or(false),
        head_branch: v["headRefName"].as_str().unwrap_or_default().to_owned(),
        base_branch: v["baseRefName"].as_str().unwrap_or_default().to_owned(),
        head_sha: v["headRefOid"].as_str().unwrap_or_default().to_owned(),
        mergeable: parse_mergeability(v["mergeable"].as_str()),
        review_decision: parse_review_decision(v["reviewDecision"].as_str()),
        checks,
        comment_count,
        updated_ms: parse_iso_ms(v["updatedAt"].as_str()),
        labels: parse_labels(&v["labels"]),
        linked_sessions: Vec::new(),
        reviewed_head_sha: None,
        project: None,
    })
}

pub(super) fn parse_issue_summary(v: &Value, repo: &str) -> Option<IssueSummary> {
    let number = v["number"].as_u64()?;
    let comment_count = v["comments"].as_array().map(|a| a.len() as u32).unwrap_or(0);
    Some(IssueSummary {
        forge: icebow_proto::ForgeKind::GitHub,
        forge_host: String::new(),
        number,
        title: v["title"].as_str().unwrap_or_default().to_owned(),
        url: v["url"].as_str().unwrap_or_default().to_owned(),
        state: v["state"].as_str().unwrap_or("OPEN").to_lowercase(),
        repo: repo.to_owned(),
        author: v["author"]["login"].as_str().unwrap_or_default().to_owned(),
        comment_count,
        updated_ms: parse_iso_ms(v["updatedAt"].as_str()),
        labels: parse_labels(&v["labels"]),
        linked_sessions: Vec::new(),
        project: None,
    })
}

/// Whether `viewer`, who is signed in, is the `author`. One who is not told is no one.
pub(crate) fn opened_by(author: Option<&str>, viewer: Option<&str>) -> bool {
    let told = |who: Option<&str>| who.map(str::trim).filter(|who| !who.is_empty()).map(str::to_lowercase);
    told(author).is_some_and(|author| Some(author) == told(viewer))
}

/// What was said of a pull request as a whole, in comments and with reviews, oldest first.
pub(in crate::files) fn with_reviews(
    mut comments: Vec<GitHubComment>,
    reviews: Vec<GitHubComment>,
) -> Vec<GitHubComment> {
    // Most reviews say nothing but their verdict, or only something about a line.
    comments.extend(reviews.into_iter().filter(|said| !said.body.trim().is_empty()));
    comments.sort_by_key(|said| said.updated_ms);
    comments
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn a_pull_request_is_ones_own_only_when_both_are_told_to_be_the_same() {
        assert!(opened_by(Some("Ada"), Some("ada")));
        assert!(!opened_by(Some("bob"), Some("ada")));
        assert!(!opened_by(Some(""), Some("")));
        assert!(!opened_by(None, None));
    }
}
