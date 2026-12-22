//! What agents read of the code hosts connected here: which there are, their repositories, and the
//! pull requests and issues of any of those, with or without a checkout of it.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    ForgeAnswer, ForgeConnectionSummary, ForgeKind, ForgeQuery, ForgeRemote, ForgeRepos, GitHubDetail, GitHubKind,
    GitHubList,
};

use crate::files::{
    self,
    forge::{ForgeConnectors, ForgeCtx, ForgeProvider, ForgeRegistry, same_remote},
};

/// The most of anything one question is answered with.
const MOST: u32 = 100;

fn bounded(limit: u32) -> usize {
    limit.clamp(1, MOST) as usize
}

/// Answers `query` for a session working in `folders`. `home` is where to ask from, no checkout.
pub(in crate::host) async fn answer(
    connectors: &ForgeConnectors,
    forge: &ForgeRegistry,
    home: &Path,
    folders: &[PathBuf],
    query: ForgeQuery,
) -> Result<ForgeAnswer> {
    // Whether GitHub is signed in to takes running its CLI, which another host's answer need not wait for.
    let mut hosts = connectors.connected();
    if query.host().trim().is_empty() || named(&hosts, query.host()).is_err() {
        hosts.extend(connectors.github().await);
    }
    let at = |host: &str, repo: &str| {
        let own = || own_remotes(forge, folders);
        place(&hosts, host, repo, own)
    };
    match query {
        ForgeQuery::Hosts => Ok(ForgeAnswer::Hosts { hosts }),
        ForgeQuery::Repos { host, query, limit } => {
            let asked = if host.trim().is_empty() { hosts } else { vec![named(&hosts, &host)?.clone()] };
            if asked.is_empty() {
                bail!(NONE_CONNECTED);
            }
            repos(forge, home, &asked, &query, bounded(limit)).await
        }
        ForgeQuery::Items { kind, host, repo, state, query, limit } => {
            let remote = at(&host, &repo)?;
            let (ctx, limit) = (ForgeCtx::at(home, &remote), bounded(limit));
            let mut list = GitHubList::default();
            match kind {
                GitHubKind::Issue => list.issues = forge.list_issues(ctx, &state, &query, limit).await?,
                _ => list.pulls = forge.list_pulls(ctx, &state, &query, limit).await?,
            }
            Ok(ForgeAnswer::Items { remote, list })
        }
        ForgeQuery::Item { kind, host, repo, number } => {
            let remote = at(&host, &repo)?;
            let ctx = ForgeCtx::at(home, &remote);
            let detail = match kind {
                GitHubKind::Issue => GitHubDetail::Issue(Box::new(forge.issue_detail(ctx, number).await?)),
                _ => GitHubDetail::Pull(Box::new(forge.pull(ctx, number).await?.0)),
            };
            Ok(ForgeAnswer::Item { remote, detail })
        }
    }
}

const NONE_CONNECTED: &str = "No code host is connected here. The person connects one in Settings \u{2192} Connectors.";

/// The repositories at each of `hosts`. One that does not answer is told of beside the others, and
/// is an error only when none did.
async fn repos(
    forge: &ForgeRegistry,
    home: &Path,
    hosts: &[ForgeConnectionSummary],
    query: &str,
    limit: usize,
) -> Result<ForgeAnswer> {
    let asked = hosts.iter().map(|on| async move {
        let ctx = ForgeCtx { folder: home, repo: "", host: &on.host };
        (on.host.clone(), forge.list_repos(ctx, query, limit).await)
    });
    let (mut found, mut failed) = (Vec::new(), Vec::new());
    for (host, told) in futures_util::future::join_all(asked).await {
        match told {
            Ok(repos) => found.push(ForgeRepos { host, repos }),
            Err(why) => failed.push(format!("{host}: {why:#}")),
        }
    }
    if found.is_empty() {
        bail!("{}", failed.join("\n"));
    }
    Ok(ForgeAnswer::Repos { hosts: found, failed })
}

/// The repositories `folders` hold checkouts of, each once.
fn own_remotes(forge: &ForgeRegistry, folders: &[PathBuf]) -> Vec<ForgeRemote> {
    let mut own: Vec<ForgeRemote> = Vec::new();
    for remote in files::repositories_in(folders).iter().filter_map(|folder| forge.detect_remote(folder)) {
        if !own.iter().any(|known| same_remote(known, &remote)) {
            own.push(remote);
        }
    }
    own
}

fn listed<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    names.into_iter().collect::<Vec<_>>().join(", ")
}

/// The one of `hosts` called `name`: its address, or its kind when only one is of that kind.
fn named<'a>(hosts: &'a [ForgeConnectionSummary], name: &str) -> Result<&'a ForgeConnectionSummary> {
    let name = name.trim().trim_start_matches("https://").trim_end_matches('/').to_ascii_lowercase();
    if let Some(found) = hosts.iter().find(|on| on.host == name) {
        return Ok(found);
    }
    let kind = ForgeKind::from_db(&name);
    let of_kind: Vec<_> = hosts.iter().filter(|on| kind != ForgeKind::Unknown && on.kind == kind).collect();
    match of_kind.as_slice() {
        [only] => Ok(only),
        [] if hosts.is_empty() => bail!(NONE_CONNECTED),
        [] => bail!(
            "{name} is not connected here; {} is. The person connects code hosts in Settings \u{2192} Connectors.",
            listed(hosts.iter().map(|on| on.host.as_str()))
        ),
        several => bail!(
            "Several hosts are {name}: give `host` as one of {}.",
            listed(several.iter().map(|on| on.host.as_str()))
        ),
    }
}

/// The repository meant by `host` and `repo`, either of which may be left empty. What is missing is
/// taken from the session's `own` repositories, or from there being one connected host.
fn place(
    hosts: &[ForgeConnectionSummary],
    host: &str,
    repo: &str,
    own: impl Fn() -> Vec<ForgeRemote>,
) -> Result<ForgeRemote> {
    let repo = repo.trim().trim_matches('/');
    let on = if host.trim().is_empty() { None } else { Some(named(hosts, host)?) };
    let here = || {
        let fits = |own: &ForgeRemote| {
            on.is_none_or(|on| on.host == own.host) && (repo.is_empty() || own.repo.eq_ignore_ascii_case(repo))
        };
        own().into_iter().filter(fits).collect::<Vec<_>>()
    };
    if repo.is_empty() {
        let mut here = here();
        return match here.len() {
            1 => Ok(here.remove(0)),
            0 => bail!("This session has no repository of its own there: give `repo`, as owner/name."),
            _ => bail!("Give `repo` as one of {}.", listed(here.iter().map(|own| own.repo.as_str()))),
        };
    }
    check_path(repo)?;
    let on = match (on, hosts) {
        (Some(on), _) => on,
        (None, []) => bail!(NONE_CONNECTED),
        (None, [only]) => only,
        (None, _) => {
            return here().into_iter().next().with_context(|| {
                format!("Give the `host` {repo} is on: {}.", listed(hosts.iter().map(|on| on.host.as_str())))
            });
        }
    };
    Ok(ForgeRemote { kind: on.kind, host: on.host.clone(), repo: repo.to_owned() })
}

/// Refuses a `repo` that is no path of names, which would ask a forge for something else.
fn check_path(repo: &str) -> Result<()> {
    let named = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part.chars().all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '~' | '+'))
    };
    if !repo.contains('/') || !repo.split('/').all(named) {
        bail!("`{repo}` is not a repository: give `repo` as owner/name.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(kind: ForgeKind, host: &str) -> ForgeConnectionSummary {
        ForgeConnectionSummary { kind, host: host.into(), configured: true, account: String::new(), secret_version: 0 }
    }

    fn remote(kind: ForgeKind, host: &str, repo: &str) -> ForgeRemote {
        ForgeRemote { kind, host: host.into(), repo: repo.into() }
    }

    #[test]
    fn a_host_is_known_by_its_address_or_by_its_kind_when_that_is_enough() {
        let hosts = [
            on(ForgeKind::Codeberg, "codeberg.org"),
            on(ForgeKind::GitLab, "git.corp.internal"),
            on(ForgeKind::GitLab, "gitlab.com"),
        ];
        assert_eq!(named(&hosts, "codeberg").unwrap().host, "codeberg.org");
        assert_eq!(named(&hosts, "https://Codeberg.org/").unwrap().host, "codeberg.org");
        assert_eq!(named(&hosts, "gitlab.com").unwrap().host, "gitlab.com");
        let either = named(&hosts, "gitlab").unwrap_err().to_string();
        assert!(either.contains("git.corp.internal, gitlab.com"), "{either}");
        let missing = named(&hosts, "bitbucket").unwrap_err().to_string();
        assert!(missing.contains("bitbucket is not connected") && missing.contains("codeberg.org"), "{missing}");
        assert!(named(&hosts, "unknown").is_err());
        assert_eq!(named(&[], "codeberg").unwrap_err().to_string(), NONE_CONNECTED);
    }

    #[test]
    fn a_repository_is_placed_without_a_checkout_and_the_sessions_own_fills_in_what_is_left_out() {
        let both = [on(ForgeKind::Codeberg, "codeberg.org"), on(ForgeKind::GitHub, "github.com")];
        let none = Vec::new;
        let dots = remote(ForgeKind::Codeberg, "codeberg.org", "ada/dots");
        assert_eq!(place(&both, "codeberg", "ada/dots", none).unwrap(), dots);
        assert_eq!(place(&both[..1], "", "ada/dots", none).unwrap(), dots);
        let unsaid = place(&both, "", "ada/dots", none).unwrap_err().to_string();
        assert!(unsaid.contains("codeberg.org, github.com"), "{unsaid}");
        assert!(place(&both, "", "", none).unwrap_err().to_string().contains("owner/name"));

        let own = || vec![dots.clone()];
        assert_eq!(place(&both, "", "", own).unwrap(), dots);
        assert_eq!(place(&both, "", "Ada/dots", own).unwrap(), dots);
        assert!(place(&both, "github", "", own).is_err(), "its own is on another host");
        let two = || vec![dots.clone(), remote(ForgeKind::GitHub, "github.com", "ada/icebow")];
        assert!(place(&both, "", "", two).unwrap_err().to_string().contains("ada/dots, ada/icebow"));
        assert_eq!(place(&both, "github", "", two).unwrap().repo, "ada/icebow");
    }

    #[test]
    fn a_repository_that_would_reach_another_path_is_refused() {
        for wrong in ["dots", "ada/../user", "ada/dots?x=1", "ada//dots", "ada/dots#", "ada/%2e%2e", "a b/c"] {
            assert!(check_path(wrong).is_err(), "{wrong}");
        }
        assert!(check_path("org/sub.group/app_1").is_ok());
    }
}
