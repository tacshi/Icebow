//! SQLite persistence for GitHub session links, reviewed PR head SHAs, and rich PR watch state.
//! Routes all reads and writes through [`Shared::store`] so `state.sqlite` is serialized behind a
//! single connection and mutex without `SQLITE_BUSY_SNAPSHOT` races.

use std::{collections::HashMap, path::PathBuf};

use alton_proto::{Event, GitHubKind, GitHubLink, PrWatchState, SessionId};
use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::{
    host::shared::Shared,
    store::{Failed, github as db},
};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PrWatchRecord {
    #[serde(flatten)]
    pub state: PrWatchState,
    #[serde(default)]
    pub repo: String,
    #[serde(default)]
    pub folder: PathBuf,
    #[serde(default)]
    pub seen_comment_ids: Vec<String>,
    #[serde(default)]
    pub seen_failed_checks: Vec<String>,
    #[serde(default)]
    pub seen_awaiting_approval: Vec<String>,
    #[serde(default)]
    pub ready_announced: bool,
    #[serde(default)]
    pub conflict_woken: bool,
    #[serde(default)]
    pub since_ms: u64,
}

pub(crate) fn link_item(shared: &Shared, session: &SessionId, link: &GitHubLink) -> Result<Event> {
    db::link_item(&mut shared.store(), session, link)
}

pub(crate) fn unlink_item(
    shared: &Shared,
    session: &SessionId,
    kind: GitHubKind,
    number: u64,
) -> Result<Option<Event>> {
    db::unlink_item(&mut shared.store(), session, kind, number)
}

pub(crate) fn update_link_state(
    shared: &Shared,
    repo: &str,
    kind: GitHubKind,
    number: u64,
    state: &str,
    head_sha: Option<&str>,
) -> Result<(Vec<SessionId>, Vec<Event>)> {
    db::update_link_state(&mut shared.store(), repo, kind, number, state, head_sha)
}

/// Whether `session` has at least one linked pull request and every linked pull request is merged.
pub(crate) fn all_pull_links_merged(shared: &Shared, session: &SessionId) -> bool {
    db::all_pull_links_merged(&shared.store(), session)
}

/// Open pull requests `(folder_repo_slug, number)` linked to `session`, so `Landings` can notice
/// when an unwatched PR session (such as a zero-diff review worktree) has merged on GitHub.
pub(crate) fn open_pull_links(shared: &Shared, session: &SessionId) -> Vec<(String, u64)> {
    db::open_pull_links(&shared.store(), session)
}

pub(crate) fn linked_sessions_map(
    shared: &Shared,
    repo: &str,
    kind: GitHubKind,
) -> Result<HashMap<u64, Vec<SessionId>>> {
    db::linked_sessions_map(&shared.store(), repo, kind)
}

pub(crate) fn record_pr_review(
    shared: &Shared,
    repo: &str,
    number: u64,
    head_sha: &str,
    session: Option<&SessionId>,
) -> Result<()> {
    db::record_pr_review(&mut shared.store(), repo, number, head_sha, session)
}

pub(crate) fn reviewed_shas(shared: &Shared, repo: &str) -> Result<HashMap<u64, String>> {
    db::reviewed_shas(&shared.store(), repo)
}

pub(crate) fn pr_watch(shared: &Shared, session: &SessionId) -> Result<Option<PrWatchRecord>> {
    db::pr_watch_json(&shared.store(), session)
}

pub(crate) fn save_pr_watch(
    shared: &Shared,
    session: &SessionId,
    watch: Option<&PrWatchRecord>,
    alert: Option<Failed<'_>>,
) -> Result<Option<Event>> {
    let kept = watch.map(serde_json::to_string).transpose()?;
    Ok(Some(db::save_pr_watch_json(&mut shared.store(), session, kept.as_deref(), alert)?))
}

pub(crate) fn active_pr_watches(shared: &Shared) -> Result<Vec<(SessionId, PrWatchRecord)>> {
    db::active_pr_watches_json(&shared.store())
}
