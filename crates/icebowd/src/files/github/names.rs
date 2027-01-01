//! How repositories, pull requests and commits are named on GitHub, and told from an address.

use std::path::Path;

use crate::files::git::settings::origin_address;

/// Splits an HTTPS or SSH git remote URL into `(lowercase_host, clean_repo_path)`.
pub(in crate::files) fn split_git_remote(url: &str) -> Option<(String, String)> {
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

pub(in crate::files) fn clean_repo_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim_matches('/');
    let trimmed = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    let segs: Vec<&str> = trimmed.split('/').collect();
    if segs.len() < 2 || segs.iter().any(|s| s.is_empty() || *s == "." || *s == "..") {
        return None;
    }
    Some(segs.join("/"))
}

/// The `owner/repo` a git remote's address names on GitHub, over HTTPS or SSH.
pub(crate) fn parse_github_slug(url: &str) -> Option<String> {
    fn valid_part(part: &str) -> bool {
        part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }
    let (host, path) = split_git_remote(url)?;
    // The second is where SSH is taken on port 443, for networks that let nothing else out.
    let is_github = matches!(host.as_str(), "github.com" | "ssh.github.com");
    let (owner, name) = path.split_once('/')?;
    (is_github && valid_part(owner) && valid_part(name)).then_some(path)
}

/// Returns `owner/repo` when `folder`'s `origin` remote points at GitHub.
pub(crate) fn repo_slug(folder: &Path) -> Option<String> {
    parse_github_slug(&origin_address(folder)?)
}

/// Extracts `(owner/repo, kind, number)` from a GitHub pull request or issue URL.
pub(crate) fn parse_github_item_url(url: &str) -> Option<(String, icebow_proto::GitHubKind, u64)> {
    fn valid_part(part: &str) -> bool {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }
    let trimmed = url.trim();
    let rest = if let Some(prefix) = trimmed.get(..8).filter(|s| s.eq_ignore_ascii_case("https://")) {
        &trimmed[prefix.len()..]
    } else {
        let prefix = trimmed.get(..7).filter(|s| s.eq_ignore_ascii_case("http://"))?;
        &trimmed[prefix.len()..]
    };
    let (host, path_and_more) = rest.split_once('/')?;
    if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com") {
        return None;
    }
    let path = path_and_more.split(['#', '?']).next().unwrap_or("").trim_end_matches('/');
    let mut parts = path.split('/');
    let owner = parts.next().filter(|s| valid_part(s))?;
    let repo = parts.next().filter(|s| valid_part(s))?;
    let kind = match parts.next()? {
        "pull" => icebow_proto::GitHubKind::PullRequest,
        "issues" => icebow_proto::GitHubKind::Issue,
        _ => return None,
    };
    let number = parts.next()?.parse::<u64>().ok().filter(|&n| n > 0)?;
    if parts.next().is_some() {
        return None;
    }
    Some((format!("{owner}/{repo}"), kind, number))
}

/// The repository meant: `repo`, or the one `folder` is a checkout of when it is empty.
pub(super) fn slug_of(folder: &Path, repo: &str) -> String {
    if repo.is_empty() { repo_slug(folder).unwrap_or_default() } else { repo.to_owned() }
}

/// `args` with `repo` named in them, or as they are when it is empty and `gh` is to take the
/// repository from its folder.
pub(super) fn in_repo<'a>(repo: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    let named = (!repo.is_empty()).then_some(["--repo", repo]);
    args.iter().copied().chain(named.into_iter().flatten()).collect()
}

pub(crate) fn sha_matches(live: &str, expected: &str) -> bool {
    live.eq_ignore_ascii_case(expected)
        || (expected.len() >= 7 && live.to_ascii_lowercase().starts_with(&expected.to_ascii_lowercase()))
}

/// Whether both are one commit, either of them perhaps abbreviated (Bitbucket lists them so).
pub(crate) fn same_commit(a: &str, b: &str) -> bool {
    sha_matches(a, b) || sha_matches(b, a)
}

pub(crate) fn short_sha(sha: &str) -> &str {
    sha.get(..7).unwrap_or(sha)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_remote_urls_extract_owner_and_repo() {
        assert_eq!(parse_github_slug("git@github.com:ada/icebow.git").as_deref(), Some("ada/icebow"));
        assert_eq!(parse_github_slug("https://github.com/ada/icebow.git").as_deref(), Some("ada/icebow"));
        assert_eq!(parse_github_slug("https://github.com/ada/icebow/").as_deref(), Some("ada/icebow"));
        assert_eq!(parse_github_slug("ssh://git@github.com/ada/icebow.git").as_deref(), Some("ada/icebow"));
        assert_eq!(parse_github_slug("https://gitlab.com/ada/icebow.git"), None);
        assert_eq!(parse_github_slug("https://github.com/ada/icebow?foo=bar"), None);
        assert_eq!(parse_github_slug("https://github.com/../icebow"), None);
        assert_eq!(parse_github_slug("https://github.com/ada/.."), None);
        assert_eq!(parse_github_slug("https://evil.example/x@github.com/ada/icebow"), None);
        assert_eq!(parse_github_slug("https://ada:secret@github.com/ada/icebow.git").as_deref(), Some("ada/icebow"));
        assert_eq!(parse_github_slug("ssh://git@ssh.github.com:443/o/r.git").as_deref(), Some("o/r"));
        assert_eq!(parse_github_slug("ssh://git@github.com:22/o/r").as_deref(), Some("o/r"));
        assert_eq!(parse_github_slug("git@ssh.github.com:o/r.git").as_deref(), Some("o/r"));
    }

    #[test]
    fn parse_github_item_url_reads_pull_requests_and_issues() {
        assert_eq!(
            parse_github_item_url("https://github.com/tacshi/115Lab/pull/150"),
            Some(("tacshi/115Lab".into(), icebow_proto::GitHubKind::PullRequest, 150))
        );
        assert_eq!(
            parse_github_item_url("https://github.com/tacshi/Portkey/issues/9#issuecomment-1"),
            Some(("tacshi/Portkey".into(), icebow_proto::GitHubKind::Issue, 9))
        );
    }

    #[test]
    fn a_repository_named_is_asked_of_gh_by_name_and_an_unnamed_one_is_left_to_its_folder() {
        assert_eq!(in_repo("ada/dots", &["pr", "list"]), ["pr", "list", "--repo", "ada/dots"]);
        assert_eq!(in_repo("", &["pr", "list"]), ["pr", "list"]);
        assert_eq!(slug_of(Path::new("/nowhere"), "ada/dots"), "ada/dots");
    }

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
}
