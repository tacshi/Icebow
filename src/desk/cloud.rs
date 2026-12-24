//! The repositories on the code hosts connected to any paired computer, each listed once with the
//! computer a session on it starts on.

use std::collections::HashSet;

use icebow_proto::{ForgeRepo, Project};
use nsh_core::prelude::*;

use super::{Desk, projects::needed};
use crate::host::{Host, canonical_remote_key};

/// A repository on a connected code host, and the computer that would fetch it.
#[derive(Clone, PartialEq)]
pub(crate) struct CloudRepo<H = Host> {
    pub(crate) host: H,
    pub(crate) repo: ForgeRepo,
    /// Its canonical `<host>/<owner/repo>`, as [`Project::canonical_repo_key`] tells a checkout's.
    pub(crate) key: String,
    /// Checked out on `host` already.
    pub(crate) local: bool,
    /// Checked out on some computer.
    pub(crate) checked_out: bool,
}

/// What the connected code hosts have told so far.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct CloudRepos {
    pub(crate) repos: Vec<CloudRepo>,
    pub(crate) loading: bool,
    pub(crate) searching: bool,
    /// Why there are none, when a code host said.
    pub(crate) error: Option<SharedString>,
}

/// Whose repository it is and on which code host, then the computer it starts on when that is
/// `elsewhere`.
pub(crate) fn cloud_repo_subtitle(repo: &ForgeRepo, elsewhere: Option<&str>) -> String {
    let owner = repo.full_name.rsplit_once('/').map(|(owner, _)| owner).filter(|owner| !owner.is_empty());
    let parts: Vec<&str> = owner.into_iter().chain([repo.host.as_str()]).chain(elsewhere).collect();
    parts.join(" \u{b7} ")
}

impl Desk {
    /// The computers to ask for repositories: the current one first, and of the others only those
    /// signed in to an account none before them is, as the same account lists the same ones. Another
    /// computer has to be connected; the current one keeps what it last listed while it is not.
    pub(crate) fn cloud_hosts(&self) -> Vec<Host> {
        let current = self.current();
        let mut hosts = self.hosts();
        hosts.retain(|host| {
            (host.connected() || *host == current) && host.supports_managed_repos() && host.has_any_forge_connected()
        });
        hosts.sort_by_key(|host| (!host.connected(), *host != current));
        needed(hosts.into_iter().map(|host| (host, host.forge_accounts())))
    }

    /// The code hosts those computers are connected to.
    pub(crate) fn cloud_forges(&self) -> Vec<SharedString> {
        let mut forges: Vec<SharedString> = Vec::new();
        for forge in self.cloud_hosts().iter().flat_map(Host::connected_forge_hosts) {
            if !forges.iter().any(|known| known.eq_ignore_ascii_case(&forge)) {
                forges.push(forge);
            }
        }
        forges
    }

    /// The repositories on the connected code hosts, the last one changed first. The current computer
    /// starts one it has checked out or can list; another computer only what the current one cannot.
    pub(crate) fn cloud_repos(&self) -> CloudRepos {
        let checkouts: Vec<(Host, HashSet<String>)> = self
            .hosts()
            .into_iter()
            .map(|host| (host, host.projects_added().iter().filter_map(Project::canonical_repo_key).collect()))
            .collect();
        let current = Some(self.current()).filter(Host::connected);
        let mut told = CloudRepos::default();
        let mut listed = Vec::new();
        for host in self.cloud_hosts() {
            let state = host.forge_repos_state();
            told.loading |= state.loading;
            told.searching |= state.searching_remote;
            told.error = told.error.or(state.error);
            listed.push((host, state.repos));
        }
        told.repos = merge(listed, &checkouts, current);
        told.error = told.error.filter(|_| told.repos.is_empty());
        told
    }

    /// Has the connected code hosts list their repositories, again when `refresh`.
    pub(crate) fn look_cloud_repos(&self, refresh: bool) {
        for host in untracked(|| self.cloud_hosts()) {
            host.look_forge_repos(refresh);
        }
    }

    /// Searches the connected code hosts for repositories beyond those they listed.
    pub(crate) fn search_cloud_repos(&self, query: &str) {
        for host in untracked(|| self.cloud_hosts()) {
            host.search_forge_repos_remote(query.to_owned());
        }
    }
}

/// Puts together what each computer `listed`, the last one changed first. A repository starts on
/// `current` when it has a checkout of it, else on the first computer that listed it.
fn merge<H: Copy + PartialEq>(
    listed: Vec<(H, Vec<ForgeRepo>)>,
    checkouts: &[(H, HashSet<String>)],
    current: Option<H>,
) -> Vec<CloudRepo<H>> {
    let has = |host: H, key: &str| checkouts.iter().any(|(at, keys)| *at == host && keys.contains(key));
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for (lister, repos) in listed {
        for repo in repos {
            let key = canonical_remote_key(&repo.host, &repo.full_name);
            if !seen.insert(key.clone()) {
                continue;
            }
            let host = current.filter(|current| has(*current, &key)).unwrap_or(lister);
            let local = has(host, &key);
            let checked_out = checkouts.iter().any(|(_, keys)| keys.contains(&key));
            merged.push(CloudRepo { host, repo, key, local, checked_out });
        }
    }
    merged.sort_by(|a, b| {
        b.repo.updated_ms.cmp(&a.repo.updated_ms).then_with(|| a.repo.full_name.cmp(&b.repo.full_name))
    });
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(full_name: &str, updated_ms: u64) -> ForgeRepo {
        ForgeRepo { host: "github.com".into(), full_name: full_name.into(), updated_ms, ..ForgeRepo::default() }
    }

    #[test]
    fn repositories_two_computers_list_are_there_once_and_know_every_checkout() {
        let listed = vec![
            ("mac", vec![repo("Ada/Tides", 50), repo("ada/lab", 10)]),
            ("pc", vec![repo("ada/tides", 50), repo("work/portal", 30), repo("ada/lab", 10)]),
        ];
        let checkouts = [
            ("mac", HashSet::new()),
            ("pc", HashSet::from(["github.com/ada/tides".to_owned(), "github.com/work/portal".to_owned()])),
        ];
        let told = |current| -> Vec<_> {
            merge(listed.clone(), &checkouts, current)
                .into_iter()
                .map(|row| (row.key, row.host, row.local, row.checked_out))
                .collect()
        };
        assert_eq!(
            told(Some("mac")),
            [
                ("github.com/ada/tides".to_owned(), "mac", false, true),
                ("github.com/work/portal".to_owned(), "pc", true, true),
                ("github.com/ada/lab".to_owned(), "mac", false, false),
            ]
        );
        assert_eq!(told(Some("pc"))[0], ("github.com/ada/tides".to_owned(), "pc", true, true));
    }

    #[test]
    fn a_repository_names_its_computer_only_when_it_is_another_one() {
        let tides = repo("ada/tides", 0);
        assert_eq!(cloud_repo_subtitle(&tides, None), "ada \u{b7} github.com");
        assert_eq!(cloud_repo_subtitle(&tides, Some("RockyMac")), "ada \u{b7} github.com \u{b7} RockyMac");
    }
}
