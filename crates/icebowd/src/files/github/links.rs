//! The little that a link to a pull request shows of it.

use std::path::Path;

use serde_json::Value;

use super::{
    gh::{ask, graphql_of},
    names::{parse_github_item_url, repo_slug},
    reading::parse_iso_ms,
};

/// Lightweight pull request metadata used for automatic session PR linking and status sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PrLinkMeta {
    pub repo: String,
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: String,
    pub head_ref: String,
    pub head_sha: String,
    pub draft: bool,
    pub created_ms: Option<u64>,
    pub authored_by_viewer: bool,
}

const PR_LINK_META_GRAPHQL: &str = "\
query($owner:String!, $name:String!, $number:Int!) {
  viewer { login }
  repository(owner:$owner, name:$name) {
    pullRequest(number:$number) {
      number title url state isDraft headRefName headRefOid createdAt
      author { login }
    }
  }
}";

/// Fetches lightweight metadata for PR `number` in `repo` (or `folder`'s origin when `repo` is
/// empty). Works from any working directory when `repo` is supplied.
pub(crate) async fn pull_link_meta(folder: &Path, repo: &str, number: u64) -> Option<PrLinkMeta> {
    let slug = if !repo.trim().is_empty() { repo.trim().to_owned() } else { repo_slug(folder).unwrap_or_default() };
    if let Ok(told) = graphql_of(folder, &slug, PR_LINK_META_GRAPHQL, number).await
        && let Some(meta) = parse_pr_link_meta_graphql(&told, &slug, number)
    {
        return Some(meta);
    }
    let num = number.to_string();
    let fields = "number,title,url,state,isDraft,headRefName,headRefOid,createdAt";
    let args = if slug.is_empty() {
        vec!["pr", "view", &num, "--json", fields]
    } else {
        vec!["pr", "view", &num, "--repo", &slug, "--json", fields]
    };
    let told = ask(folder, &args).await?;
    parse_pr_link_meta_cli(&told, &slug, number)
}

fn normalize_pr_state(raw: Option<&str>) -> String {
    match raw.map(str::trim).unwrap_or_default().to_ascii_lowercase().as_str() {
        "merged" => "merged".to_owned(),
        "closed" => "closed".to_owned(),
        _ => "open".to_owned(),
    }
}

fn parse_pr_link_meta_graphql(told: &Value, fallback_repo: &str, fallback_number: u64) -> Option<PrLinkMeta> {
    let pr = &told["data"]["repository"]["pullRequest"];
    if pr.is_null() {
        return None;
    }
    let number = pr["number"].as_u64().filter(|&n| n > 0).unwrap_or(fallback_number);
    let url = pr["url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("https://github.com/{fallback_repo}/pull/{number}"));
    let repo = parse_github_item_url(&url).map(|(r, _, _)| r).unwrap_or_else(|| fallback_repo.to_owned());
    let viewer = told["data"]["viewer"]["login"].as_str().unwrap_or_default().trim();
    let author = pr["author"]["login"].as_str().unwrap_or_default().trim();
    let authored_by_viewer = !viewer.is_empty() && !author.is_empty() && viewer.eq_ignore_ascii_case(author);
    let created = parse_iso_ms(pr["createdAt"].as_str());
    Some(PrLinkMeta {
        repo,
        number,
        title: pr["title"].as_str().unwrap_or_default().to_owned(),
        url,
        state: normalize_pr_state(pr["state"].as_str()),
        head_ref: pr["headRefName"].as_str().unwrap_or_default().to_owned(),
        head_sha: pr["headRefOid"].as_str().unwrap_or_default().to_owned(),
        draft: pr["isDraft"].as_bool().unwrap_or(false),
        created_ms: (created > 0).then_some(created),
        authored_by_viewer,
    })
}

fn parse_pr_link_meta_cli(told: &Value, fallback_repo: &str, fallback_number: u64) -> Option<PrLinkMeta> {
    if !told.is_object() {
        return None;
    }
    let number = told["number"].as_u64().filter(|&n| n > 0).unwrap_or(fallback_number);
    let url = told["url"]
        .as_str()
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("https://github.com/{fallback_repo}/pull/{number}"));
    let repo = parse_github_item_url(&url).map(|(r, _, _)| r).unwrap_or_else(|| fallback_repo.to_owned());
    let created = parse_iso_ms(told["createdAt"].as_str());
    Some(PrLinkMeta {
        repo,
        number,
        title: told["title"].as_str().unwrap_or_default().to_owned(),
        url,
        state: normalize_pr_state(told["state"].as_str()),
        head_ref: told["headRefName"].as_str().unwrap_or_default().to_owned(),
        head_sha: told["headRefOid"].as_str().unwrap_or_default().to_owned(),
        draft: told["isDraft"].as_bool().unwrap_or(false),
        created_ms: (created > 0).then_some(created),
        authored_by_viewer: false,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parse_pr_link_meta_extracts_viewer_authorship_and_creation_timestamp() {
        let gql = json!({
            "data": {
                "viewer": { "login": "tacshi" },
                "repository": {
                    "pullRequest": {
                        "number": 4,
                        "title": "JDesire v2 signing",
                        "url": "https://github.com/tacshi/Portkey/pull/4",
                        "state": "OPEN",
                        "isDraft": false,
                        "headRefName": "feat/jdesire-v2-signing",
                        "headRefOid": "e8daac9",
                        "createdAt": "2026-12-16T07:09:30Z",
                        "author": { "login": "Tacshi" }
                    }
                }
            }
        });
        let meta = parse_pr_link_meta_graphql(&gql, "tacshi/Portkey", 4).expect("parsed");
        assert_eq!(meta.repo, "tacshi/Portkey");
        assert_eq!(meta.number, 4);
        assert_eq!(meta.title, "JDesire v2 signing");
        assert_eq!(meta.state, "open");
        assert_eq!(meta.head_ref, "feat/jdesire-v2-signing");
        assert_eq!(meta.head_sha, "e8daac9");
        assert!(meta.created_ms.is_some());
        assert!(meta.authored_by_viewer);
    }
}
