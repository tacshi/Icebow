//! What agents ask of the code hosts connected on a host, and what they are told.

use serde::{Deserialize, Serialize};

use super::github::{ForgeConnectionSummary, ForgeKind, ForgeRemote, GitHubDetail, GitHubKind, GitHubList};

/// A repository an account connected on this host can reach.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeRepo {
    #[serde(default)]
    pub kind: ForgeKind,
    #[serde(default)]
    pub host: String,
    /// Forge-native repository path, e.g. `"owner/repo"` or `"group/subgroup/repo"`.
    pub full_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub archived: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_branch: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub html_url: String,
    /// `0` when the forge did not say.
    #[serde(default)]
    pub updated_ms: u64,
}

/// One read-only question about the connected code hosts. An empty `host` or `repo` is for the host
/// to work out: from the session's own repository, or from there being only one that fits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ForgeQuery {
    Hosts,
    /// Without a `host`, the repositories of every connected one.
    Repos {
        #[serde(default)]
        host: String,
        #[serde(default)]
        query: String,
        limit: u32,
    },
    Items {
        kind: GitHubKind,
        #[serde(default)]
        host: String,
        #[serde(default)]
        repo: String,
        #[serde(default)]
        state: String,
        #[serde(default)]
        query: String,
        limit: u32,
    },
    Item {
        kind: GitHubKind,
        #[serde(default)]
        host: String,
        #[serde(default)]
        repo: String,
        number: u64,
    },
}

impl ForgeQuery {
    /// The host it names, empty when it leaves that out.
    pub fn host(&self) -> &str {
        match self {
            ForgeQuery::Hosts => "",
            ForgeQuery::Repos { host, .. } | ForgeQuery::Items { host, .. } | ForgeQuery::Item { host, .. } => host,
        }
    }
}

/// The answer to a [`ForgeQuery`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum ForgeAnswer {
    Hosts {
        hosts: Vec<ForgeConnectionSummary>,
    },
    Repos {
        /// The hosts that answered, some perhaps with nothing.
        hosts: Vec<ForgeRepos>,
        /// Why others did not.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        failed: Vec<String>,
    },
    Items {
        remote: ForgeRemote,
        list: GitHubList,
    },
    Item {
        remote: ForgeRemote,
        detail: GitHubDetail,
    },
}

/// The repositories found on one host, the most recently updated first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeRepos {
    pub host: String,
    pub repos: Vec<ForgeRepo>,
}

/// Client-facing cached repository listing across connected code hosts (`forge.repos`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgeReposResponse {
    #[serde(default)]
    pub hosts: Vec<ForgeRepos>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    /// True when served from a cache entry older than the host's refresh TTL while a background
    /// refresh is in flight.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stale: bool,
    /// Epoch milliseconds when this cache snapshot was last refreshed (`0` when uncached).
    #[serde(default)]
    pub updated_ms: u64,
}
