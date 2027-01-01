//! What `gh` lists: the repositories the person can reach, and the pull requests and issues of one,
//! searched for and by one author.

use std::path::Path;

use anyhow::{Context, Result};
use icebow_proto::{ForgeAuthor, ForgeRepo, IssueSummary, PullSummary};
use serde_json::Value;

use super::{
    gh::ask_json,
    names::{in_repo, slug_of},
    reading::{opened_by, parse_iso_ms, parse_issue_summary, parse_pull_summary},
};

const REPOS_PAGE: usize = 100;

/// Page `page` of the repositories the person can reach, the most recently updated first, and
/// whether another may follow.
pub(crate) async fn repos_page(folder: &Path, page: u32) -> Result<(Vec<ForgeRepo>, bool)> {
    let path = format!(
        "/user/repos?affiliation=owner,collaborator,organization_member&sort=updated&per_page={REPOS_PAGE}&page={page}"
    );
    let told = ask_json(folder, &["api", "--hostname", "github.com", &path]).await?;
    let items = told.as_array().context("GitHub (`gh`) returned unexpected output.")?;
    Ok((items.iter().filter_map(parse_repo).collect(), items.len() == REPOS_PAGE))
}

fn parse_repo(repo: &Value) -> Option<ForgeRepo> {
    let text = |key: &str| repo[key].as_str().unwrap_or_default().to_owned();
    Some(ForgeRepo {
        kind: icebow_proto::ForgeKind::GitHub,
        host: "github.com".to_owned(),
        full_name: repo["full_name"].as_str()?.to_owned(),
        description: text("description"),
        private: repo["private"].as_bool().unwrap_or(false),
        archived: repo["archived"].as_bool().unwrap_or(false),
        default_branch: text("default_branch"),
        html_url: text("html_url"),
        updated_ms: parse_iso_ms(repo["updated_at"].as_str()),
    })
}

/// Which pull requests or issues of a repository to list, the most recently updated first.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ListQuery<'a> {
    pub state: &'a str,
    pub query: &'a str,
    /// Whose alone, if not everyone's.
    pub author: Option<&'a ForgeAuthor>,
    /// How many at most.
    pub limit: usize,
}

impl<'a> ListQuery<'a> {
    /// The open ones, whoever opened them.
    #[cfg(test)]
    pub(crate) fn open(limit: usize) -> Self {
        Self { state: "open", query: "", author: None, limit }
    }

    /// Whose alone are asked for, as `gh` and plugins are told.
    pub(crate) fn author_named(&self) -> Option<&'a str> {
        self.author.map(|author| match author {
            ForgeAuthor::Me => "@me",
            ForgeAuthor::Login(login) => login,
        })
    }

    /// Whether what `author` opened is asked for, where `viewer` is signed in.
    pub(crate) fn wants(&self, author: &str, viewer: &str) -> bool {
        match self.author {
            None => true,
            Some(ForgeAuthor::Me) => opened_by(Some(author), Some(viewer)),
            Some(ForgeAuthor::Login(login)) => opened_by(Some(author), Some(login)),
        }
    }
}

/// The arguments that keep a list of `gh` to what is searched for and whose is asked for.
fn narrowed<'a>(asked: &ListQuery<'a>) -> Vec<&'a str> {
    let query = Some(asked.query.trim()).filter(|query| !query.is_empty());
    let named = |name, value: Option<&'a str>| value.map(|value| [name, value]).into_iter().flatten();
    named("--search", query).chain(named("--author", asked.author_named())).collect()
}

/// Lists pull requests of `repo`, or of `folder`'s own repository when it is empty.
pub(crate) async fn list_pulls(folder: &Path, repo: &str, asked: ListQuery<'_>) -> Result<Vec<PullSummary>> {
    let state = match asked.state {
        "closed" | "merged" | "all" => asked.state,
        _ => "open",
    };
    let fields = "number,title,url,state,author,isDraft,isCrossRepository,headRefName,baseRefName,headRefOid,\
                  mergeable,reviewDecision,statusCheckRollup,comments,updatedAt,labels";
    let limit = asked.limit.to_string();
    let mut args = in_repo(repo, &["pr", "list", "--state", state, "--limit", &limit, "--json", fields]);
    args.extend(narrowed(&asked));
    let told = ask_json(folder, &args).await?;
    let repo = slug_of(folder, repo);
    let items = told.as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(items.iter().filter_map(|v| parse_pull_summary(v, &repo)).collect())
}

/// Lists issues of `repo`, or of `folder`'s own repository when it is empty.
pub(crate) async fn list_issues(folder: &Path, repo: &str, asked: ListQuery<'_>) -> Result<Vec<IssueSummary>> {
    let state = match asked.state {
        "closed" | "all" => asked.state,
        _ => "open",
    };
    let fields = "number,title,url,state,author,comments,updatedAt,labels";
    let limit = asked.limit.to_string();
    let mut args = in_repo(repo, &["issue", "list", "--state", state, "--limit", &limit, "--json", fields]);
    args.extend(narrowed(&asked));
    let told = ask_json(folder, &args).await?;
    let repo = slug_of(folder, repo);
    let items = told.as_array().map(Vec::as_slice).unwrap_or_default();
    Ok(items.iter().filter_map(|v| parse_issue_summary(v, &repo)).collect())
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_repository_is_read_as_github_tells_of_it() {
        let told = json!({ "full_name": "ada/dots", "description": null, "private": true, "archived": false,
                           "default_branch": "main", "html_url": "https://github.com/ada/dots",
                           "updated_at": "2026-04-12T10:20:30Z" });
        let repo = parse_repo(&told).unwrap();
        assert!(repo.private && !repo.archived && repo.updated_ms > 0);
        assert_eq!((repo.full_name.as_str(), repo.host.as_str()), ("ada/dots", "github.com"));
    }

    #[test]
    fn a_list_is_kept_to_what_is_searched_for_and_whose_is_asked_for() {
        let open = ListQuery::open(30);
        assert!(narrowed(&open).is_empty());
        assert_eq!(narrowed(&ListQuery { author: Some(&ForgeAuthor::Me), ..open }), ["--author", "@me"]);
        let bot = ForgeAuthor::Login("app/dependabot".into());
        assert_eq!(
            narrowed(&ListQuery { query: " bump ", author: Some(&bot), ..open }),
            ["--search", "bump", "--author", "app/dependabot"]
        );
    }
}
