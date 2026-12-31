//! Cross-machine project identity, matching, and merging.
//!
//! Multiple paired computers often hold checkouts of the same repository. This module normalizes
//! canonical repository identity (`forge_host` + `forge_repo`, falling back to `github_repo`),
//! maps selected projects across hosts when switching computers, and merges duplicate copies of
//! the same repository across distinct hosts for project pickers and the Command Palette.

use crate::i18n::tr_args;
use std::collections::{HashMap, HashSet};

use icebow_proto::{ForgeKind, ForgeRemote, Project, ProjectId, SessionSummary};
use nsh_core::prelude::SharedString;

use crate::host::{Host, canonical_remote_key, remote_short_name};

/// Canonical cross-machine repository identity (`host` + lowercase `owner/repo` slug).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct RepoIdentity {
    pub(crate) host: String,
    pub(crate) repo: String,
}

impl RepoIdentity {
    pub(crate) fn stable_key(&self) -> SharedString {
        SharedString::from(format!("repo:{}/{}", self.host, self.repo))
    }
}

/// Extracts a canonical remote identity for `project` when it has a known git forge remote.
///
/// Local non-git folders and repositories without a recognized forge host return `None` so
/// unrelated local folders that happen to share a name are never merged automatically.
pub(crate) fn canonical_repo(project: &Project) -> Option<RepoIdentity> {
    let (host, repo) = project.canonical_repo()?;
    Some(RepoIdentity { host, repo })
}

/// What `project` is told apart by across computers: its remote, the same on each of them, else the
/// folder it is on the computer `host_key` names.
pub(crate) fn project_key(host_key: &str, project: &Project) -> SharedString {
    canonical_repo(project)
        .map(|repo| repo.stable_key())
        .unwrap_or_else(|| SharedString::from(format!("folder:{host_key}:{}", project.id.0)))
}

/// Of the computers in `held`, those that hold something none before them does.
pub(crate) fn needed<H>(held: impl IntoIterator<Item = (H, Vec<SharedString>)>) -> Vec<H> {
    let mut covered = HashSet::new();
    held.into_iter()
        .filter_map(|(host, holds)| {
            let before = covered.len();
            covered.extend(holds);
            (covered.len() > before).then_some(host)
        })
        .collect()
}

fn repos_compatible(from: &Project, candidate: &Project) -> bool {
    match (canonical_repo(from), canonical_repo(candidate)) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    }
}

fn normalize_checkout_path(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() && !path.is_empty() { "/" } else { trimmed }
}

pub(crate) fn same_checkout_path(a: &str, b: &str) -> bool {
    let (a, b) = (normalize_checkout_path(a), normalize_checkout_path(b));
    if a == b {
        return true;
    }
    let windows = a.as_bytes().get(1) == Some(&b':') || b.as_bytes().get(1) == Some(&b':');
    windows && a.eq_ignore_ascii_case(b)
}

/// The projects of `known`, those of its computer, that `session` works in, in its order.
pub(crate) fn of_session(session: &SessionSummary, known: &[Project]) -> Vec<Project> {
    let by_path = |path: &String| known.iter().find(|project| same_checkout_path(path, &project.path));
    let by_name = |name: &String| known.iter().find(|project| project.name == *name);
    let named = session.projects.iter().enumerate();
    named
        .filter_map(|(at, name)| session.project_paths.get(at).and_then(by_path).or_else(|| by_name(name)))
        .cloned()
        .collect()
}

/// Whether `target` has a copy of `project`.
pub(crate) fn has_project(project: &Project, target: &[Project]) -> bool {
    match_project(project, target).is_some()
}

fn match_canonical_project(from: &Project, target: &[Project]) -> Option<ProjectId> {
    let repo = canonical_repo(from)?;
    let same_repo: Vec<&Project> = target.iter().filter(|p| canonical_repo(p).as_ref() == Some(&repo)).collect();
    same_repo
        .iter()
        .find(|p| p.name == from.name)
        .or_else(|| same_repo.iter().find(|p| p.name.eq_ignore_ascii_case(&from.name)))
        .or_else(|| same_repo.first())
        .map(|p| p.id.clone())
}

fn match_project(from: &Project, target: &[Project]) -> Option<ProjectId> {
    if let Some(id) = match_canonical_project(from, target) {
        return Some(id);
    }
    if from.name.is_empty() {
        return None;
    }
    target
        .iter()
        .find(|p| p.name == from.name && repos_compatible(from, p))
        .or_else(|| target.iter().find(|p| p.name.eq_ignore_ascii_case(&from.name) && repos_compatible(from, p)))
        .map(|p| p.id.clone())
}

/// Maps every project in `chosen` onto a distinct matching checkout in `target` strictly by
/// canonical git repository identity. Returns `None` if `chosen` is empty, any chosen project is
/// a local-only folder without a canonical remote, or `target` lacks a distinct match for any
/// chosen project — ensuring automatic model routing never drops a repo or jumps to an unrelated
/// local folder that happens to share a name.
pub(crate) fn matching_canonical_projects(chosen: &[Project], target: &[Project]) -> Option<Vec<ProjectId>> {
    if chosen.is_empty() {
        return None;
    }
    let mut matched = Vec::with_capacity(chosen.len());
    for project in chosen {
        let id = match_canonical_project(project, target)?;
        if matched.contains(&id) {
            return None;
        }
        matched.push(id);
    }
    Some(matched)
}

/// Maps `chosen` projects from the previous computer onto matching projects on the target computer
/// (ordered by recency), preferring canonical forge repository matches and falling back to name.
pub(crate) fn matching_projects(chosen: &[Project], target: &[Project]) -> Vec<ProjectId> {
    let mut matched = Vec::new();
    for project in chosen {
        if let Some(id) = match_project(project, target)
            && !matched.contains(&id)
        {
            matched.push(id);
        }
    }
    matched
}

/// Short subtitle describing whether `target` holds matching copies of `chosen` projects, shown in
/// `MachinePicker` so switching machines while composing stays predictable.
pub(crate) fn matching_project_note(chosen: &[Project], target: &[Project]) -> Option<SharedString> {
    if chosen.is_empty() {
        return None;
    }
    let matched = matching_projects(chosen, target);
    if matched.is_empty() {
        return None;
    }
    if matched.len() == 1 {
        let name = if chosen.len() == 1 {
            chosen[0].name.as_str()
        } else {
            target
                .iter()
                .find(|p| p.id == matched[0])
                .map(|p| p.name.as_str())
                .unwrap_or_else(|| chosen[0].name.as_str())
        };
        if !name.is_empty() {
            return Some(tr_args("app.desk_projects.has_name", &[("name", &name)]));
        }
    }
    Some(tr_args("app.desk_projects.has_count_matching_folders", &[("count", &matched.len())]))
}

/// Result of resolving a composer target when switching from one paired computer to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SwitchedTarget {
    NoFolder,
    Projects(Vec<ProjectId>),
    CloudRepo(ForgeRemote),
}

pub(crate) fn remote_of_project(project: &Project) -> Option<ForgeRemote> {
    let (host, repo) = project.canonical_repo()?;
    let kind = project.forge.unwrap_or_else(|| {
        if host == "github.com" {
            ForgeKind::GitHub
        } else if host == "gitlab.com" {
            ForgeKind::GitLab
        } else if host == "codeberg.org" {
            ForgeKind::Codeberg
        } else if host == "bitbucket.org" {
            ForgeKind::Bitbucket
        } else {
            ForgeKind::Unknown
        }
    });
    Some(ForgeRemote { kind, host, repo })
}

pub(crate) fn match_remote_project(remote: &ForgeRemote, target: &[Project]) -> Option<ProjectId> {
    let key = canonical_remote_key(&remote.host, &remote.repo);
    target.iter().find(|p| p.canonical_repo_key().as_deref() == Some(key.as_str())).map(|p| p.id.clone())
}

/// Whether `target` computer can host cloud repository `remote` without dropping it: either via
/// an existing local/managed checkout or lazily via `Feature::ManagedRepos` + connected forge.
pub(crate) fn host_can_host_cloud_repo(
    remote: &ForgeRemote,
    target: &[Project],
    target_supports_managed: bool,
    target_has_forge: impl Fn(&str) -> bool,
) -> bool {
    match_remote_project(remote, target).is_some() || (target_supports_managed && target_has_forge(&remote.host))
}

/// Whether two composer targets share the same primary repository across hosts, so repo-specific
/// branch selections (`Existing`, `PullRequest`, `New { from: Current }`) remain meaningful.
pub(crate) fn same_primary_project(
    from: Option<&Project>,
    from_cloud: Option<&ForgeRemote>,
    to: Option<&Project>,
    to_cloud: Option<&ForgeRemote>,
) -> bool {
    let from_key = from_cloud
        .map(|r| canonical_remote_key(&r.host, &r.repo))
        .or_else(|| from.and_then(Project::canonical_repo_key));
    let to_key =
        to_cloud.map(|r| canonical_remote_key(&r.host, &r.repo)).or_else(|| to.and_then(Project::canonical_repo_key));
    match (from_key, to_key) {
        (Some(a), Some(b)) => a == b,
        (None, None) => match (from, to) {
            (Some(a), Some(b)) => !a.name.is_empty() && a.name.eq_ignore_ascii_case(&b.name),
            _ => false,
        },
        _ => false,
    }
}

/// Short subtitle describing whether `target` holds a local/managed copy of the active draft
/// target or can lazily fetch it as a managed cloud repository.
pub(crate) fn matching_target_note(
    chosen: &[Project],
    from_cloud: Option<&ForgeRemote>,
    target: &[Project],
    target_supports_managed: bool,
    target_has_forge: impl Fn(&str) -> bool,
) -> Option<SharedString> {
    if let Some(note) = matching_project_note(chosen, target) {
        return Some(note);
    }
    let active_remote =
        from_cloud.cloned().or_else(|| if chosen.len() == 1 { remote_of_project(&chosen[0]) } else { None })?;
    if let Some(matched_id) = match_remote_project(&active_remote, target) {
        let name = target
            .iter()
            .find(|p| p.id == matched_id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| remote_short_name(&active_remote.repo));
        if !name.is_empty() {
            return Some(tr_args("app.desk_projects.has_name", &[("name", &name)]));
        }
    }
    if target_supports_managed && target_has_forge(&active_remote.host) {
        let name = remote_short_name(&active_remote.repo);
        if !name.is_empty() {
            return Some(tr_args("app.desk_projects.will_fetch_name", &[("name", &name)]));
        }
    }
    None
}

/// Resolves the draft target when switching computers:
/// 1. Preserves explicit `No project`;
/// 2. Matches existing local/managed checkouts on the target computer (from local projects or a
///    selected cloud repo);
/// 3. Preserves a cloud repo target when the target computer advertises `Feature::ManagedRepos`
///    and has that forge host connected;
/// 4. Otherwise falls back to the target computer's existing or most recent project.
pub(crate) fn resolve_switched_target(
    explicit_none: bool,
    from_chosen: &[Project],
    from_cloud: Option<&ForgeRemote>,
    target_existing: &[ProjectId],
    target_recent: &[Project],
    target_supports_managed: bool,
    target_has_forge: impl Fn(&str) -> bool,
) -> SwitchedTarget {
    if explicit_none {
        return SwitchedTarget::NoFolder;
    }
    if !from_chosen.is_empty() {
        let matched = matching_projects(from_chosen, target_recent);
        if !matched.is_empty() {
            return SwitchedTarget::Projects(matched);
        }
    }
    let active_remote =
        from_cloud.cloned().or_else(|| if from_chosen.len() == 1 { remote_of_project(&from_chosen[0]) } else { None });
    if let Some(remote) = active_remote {
        if let Some(matched_id) = match_remote_project(&remote, target_recent) {
            return SwitchedTarget::Projects(vec![matched_id]);
        }
        if target_supports_managed && target_has_forge(&remote.host) {
            return SwitchedTarget::CloudRepo(remote);
        }
    }
    SwitchedTarget::Projects(resolve_switched_projects(&[], target_existing, target_recent))
}

/// Resolves the project selection when switching from one computer to another:
/// 1. Matches the previously chosen project(s) onto the target computer when present;
/// 2. Otherwise preserves the target computer's own existing active selection;
/// 3. Otherwise picks the target computer's most recent project instead of jumping to `No project`.
pub(crate) fn resolve_switched_projects(
    from_chosen: &[Project],
    target_existing: &[ProjectId],
    target_recent: &[Project],
) -> Vec<ProjectId> {
    if !from_chosen.is_empty() {
        let matched = matching_projects(from_chosen, target_recent);
        if !matched.is_empty() {
            return matched;
        }
    }
    let kept: Vec<ProjectId> =
        target_existing.iter().filter(|id| target_recent.iter().any(|project| &project.id == *id)).cloned().collect();
    if !kept.is_empty() {
        return kept;
    }
    target_recent.first().map(|project| vec![project.id.clone()]).unwrap_or_default()
}

/// One machine's copy inside a [`MergedProject`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectCopy<H = Host> {
    pub(crate) host: H,
    pub(crate) project: Project,
    pub(crate) used_ms: u64,
}

/// Ranking signals for choosing the default copy inside a merged project group.
#[derive(Debug, Clone)]
pub(crate) struct CopyRankMeta {
    pub(crate) host_key: SharedString,
    pub(crate) is_picked: bool,
    pub(crate) connected: bool,
    pub(crate) is_pinned: bool,
    pub(crate) is_current: bool,
    pub(crate) is_own: bool,
}

/// A project entry merged across distinct paired computers when they share a canonical git remote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MergedProject<H = Host> {
    /// Stable list key (`repo:<host>/<repo>` for merged canonical repos, else `folder:<host>:<id>`).
    pub(crate) key: SharedString,
    /// Primary (default) host targeted when this project is selected.
    pub(crate) host: H,
    /// Primary copy's project metadata.
    pub(crate) project: Project,
    /// Freshest activity timestamp across all copies in this merged group.
    pub(crate) used_ms: u64,
    /// All copies in this merged group (primary copy at index 0, alternates in recency order).
    pub(crate) copies: Vec<ProjectCopy<H>>,
}

impl<H: Copy + PartialEq> MergedProject<H> {
    pub(crate) fn single(host: H, host_key: &str, project: Project, used_ms: u64) -> Self {
        let key = project_key(host_key, &project);
        let copy = ProjectCopy { host, project: project.clone(), used_ms };
        Self { key, host, project, used_ms, copies: vec![copy] }
    }

    pub(crate) fn contains_copy(&self, host: &H, id: &ProjectId) -> bool {
        self.copies.iter().any(|copy| copy.host == *host && copy.project.id == *id)
    }

    pub(crate) fn other_count(&self) -> usize {
        self.copies.len().saturating_sub(1)
    }
}

/// Formats the compact secondary-copies badge (`+1 computer`, `+2 computers`).
pub(crate) fn other_computers_label(other_count: usize) -> SharedString {
    match other_count {
        0 => SharedString::from(""),
        1 => SharedString::from("+1 computer"),
        n => SharedString::from(format!("+{n} computers")),
    }
}

/// Formats the merged project subtitle (`RockyMac · +1 computer`).
pub(crate) fn merged_subtitle(primary_computer: &str, other_count: usize) -> SharedString {
    if other_count == 0 {
        SharedString::from(primary_computer.to_owned())
    } else {
        SharedString::from(format!("{primary_computer} \u{00b7} {}", other_computers_label(other_count)))
    }
}

struct PendingGroup<H> {
    key: SharedString,
    used_ms: u64,
    copies: Vec<(ProjectCopy<H>, CopyRankMeta)>,
}

/// Groups `entries` (sorted most-recent-first across all hosts) by canonical repository identity
/// across distinct hosts, leaving non-git folders and secondary checkouts on the same host
/// separate. Within each merged group, chooses the primary target in predictable priority order:
/// 1. Currently selected copy on the active computer
/// 2. Online computer (graceful fallback when one machine is offline)
/// 3. Explicitly pinned computer
/// 4. Most recently used copy (breaking ties by current computer, then local computer)
pub(crate) fn merge_recent_projects<H: Copy + PartialEq>(
    entries: Vec<(H, Project, u64)>,
    meta: impl Fn(&H, &ProjectId) -> CopyRankMeta,
) -> Vec<MergedProject<H>> {
    let mut groups: Vec<PendingGroup<H>> = Vec::new();
    let mut repo_groups: HashMap<RepoIdentity, usize> = HashMap::new();

    for (host, project, used_ms) in entries {
        let rank_meta = meta(&host, &project.id);
        let repo = canonical_repo(&project);
        let copy = ProjectCopy { host, project, used_ms };

        if let Some(repo_id) = repo {
            if let Some(&group_idx) = repo_groups.get(&repo_id) {
                let group = &mut groups[group_idx];
                if !group.copies.iter().any(|(existing, _)| existing.host == host) {
                    group.used_ms = group.used_ms.max(used_ms);
                    group.copies.push((copy, rank_meta));
                    continue;
                }
                // Second checkout of the same repo on the same host stays its own distinct entry.
                let key = SharedString::from(format!("folder:{}:{}", rank_meta.host_key, copy.project.id.0));
                groups.push(PendingGroup { key, used_ms, copies: vec![(copy, rank_meta)] });
            } else {
                let group_idx = groups.len();
                let key = repo_id.stable_key();
                repo_groups.insert(repo_id, group_idx);
                groups.push(PendingGroup { key, used_ms, copies: vec![(copy, rank_meta)] });
            }
        } else {
            let key = SharedString::from(format!("folder:{}:{}", rank_meta.host_key, copy.project.id.0));
            groups.push(PendingGroup { key, used_ms, copies: vec![(copy, rank_meta)] });
        }
    }

    groups
        .into_iter()
        .map(|mut group| {
            let best_idx = group
                .copies
                .iter()
                .enumerate()
                .min_by_key(|(idx, (copy, m))| {
                    (
                        !m.is_picked,
                        !m.connected,
                        !m.is_pinned,
                        std::cmp::Reverse(copy.used_ms),
                        !m.is_current,
                        !m.is_own,
                        *idx,
                    )
                })
                .map(|(idx, _)| idx)
                .unwrap_or(0);
            if best_idx > 0 {
                let winner = group.copies.remove(best_idx);
                group.copies.insert(0, winner);
            }
            let copies: Vec<ProjectCopy<H>> = group.copies.into_iter().map(|(copy, _)| copy).collect();
            let primary = &copies[0];
            MergedProject {
                key: group.key,
                host: primary.host,
                project: primary.project.clone(),
                used_ms: group.used_ms,
                copies,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use icebow_proto::ForgeKind;

    use super::*;

    fn make_project(
        id: &str,
        name: &str,
        forge: Option<ForgeKind>,
        forge_host: Option<&str>,
        slug: Option<&str>,
    ) -> Project {
        Project {
            id: ProjectId(id.into()),
            name: name.into(),
            path: format!("/code/{name}"),
            repository: slug.is_some(),
            branch: None,
            github: forge == Some(ForgeKind::GitHub),
            github_repo: (forge == Some(ForgeKind::GitHub) || forge.is_none())
                .then(|| slug.map(str::to_owned))
                .flatten(),
            forge,
            forge_host: forge_host.map(str::to_owned),
            forge_repo: slug.map(str::to_owned),
            added_ms: 0,
            logo: None,
            managed: false,
        }
    }

    #[test]
    fn a_session_is_in_the_project_of_its_folder_when_two_share_a_name() {
        let known = ["/code/site", "/old/site"].map(|path| Project {
            id: ProjectId(path.into()),
            path: path.into(),
            ..make_project("", "site", None, None, None)
        });
        let session = |paths: &[&str]| -> SessionSummary {
            serde_json::from_value(serde_json::json!({
                "id": "w1", "title": "Site", "state": "done", "says": "", "agent": "Codex",
                "projects": ["site"], "project_paths": paths,
            }))
            .unwrap()
        };
        let first = |paths: &[&str]| of_session(&session(paths), &known)[0].path.clone();
        assert_eq!(first(&["/old/site/"]), "/old/site");
        assert_eq!(first(&[]), "/code/site");
    }

    #[test]
    fn a_computer_is_asked_only_for_a_repository_none_before_it_has() {
        let held = |repos: &[&str]| repos.iter().map(|r| SharedString::from((*r).to_owned())).collect::<Vec<_>>();
        let asked = needed([
            ("pc", held(&["icebow", "115go"])),
            ("mac", held(&["icebow"])),
            ("mini", held(&["icebow", "nsh"])),
            ("empty", held(&[])),
        ]);
        assert_eq!(asked, ["pc", "mini"]);
    }

    #[test]
    fn canonical_repo_normalizes_forges_and_rejects_local_or_hostless_gitea() {
        let gh_legacy = Project {
            id: ProjectId("p1".into()),
            name: "Icebow".into(),
            path: "/code/Icebow".into(),
            repository: true,
            branch: None,
            github: true,
            github_repo: Some("Owner/Icebow.git".into()),
            forge: Some(ForgeKind::GitHub),
            forge_host: None,
            forge_repo: None,
            added_ms: 0,
            logo: None,
            managed: false,
        };
        let gh_full =
            make_project("p2", "icebow-win", Some(ForgeKind::GitHub), Some("GitHub.com"), Some("owner/icebow"));
        assert_eq!(canonical_repo(&gh_legacy), canonical_repo(&gh_full));
        assert_eq!(
            canonical_repo(&gh_full),
            Some(RepoIdentity { host: "github.com".into(), repo: "owner/icebow".into() })
        );

        let gitlab = make_project("p3", "app", Some(ForgeKind::GitLab), Some("gitlab.com"), Some("Org/Sub/App"));
        let gitlab_default = make_project("p4", "app", Some(ForgeKind::GitLab), None, Some("org/sub/app"));
        assert_eq!(canonical_repo(&gitlab), canonical_repo(&gitlab_default));

        let self_hosted_a =
            make_project("p5", "ops", Some(ForgeKind::Gitea), Some("git.a.internal"), Some("infra/ops"));
        let self_hosted_b =
            make_project("p6", "ops", Some(ForgeKind::Gitea), Some("git.b.internal"), Some("infra/ops"));
        assert_ne!(canonical_repo(&self_hosted_a), canonical_repo(&self_hosted_b));

        let hostless_gitea = make_project("p7", "ops", Some(ForgeKind::Gitea), None, Some("infra/ops"));
        assert_eq!(canonical_repo(&hostless_gitea), None);

        let local_only = make_project("p8", "Notes", None, None, None);
        assert_eq!(canonical_repo(&local_only), None);
    }

    #[test]
    fn merge_recent_projects_merges_across_hosts_and_keeps_local_and_same_host_checkouts_separate() {
        let mac_icebow = make_project("p1", "Icebow", Some(ForgeKind::GitHub), Some("github.com"), Some("ada/Icebow"));
        let pc_icebow = make_project("p9", "Icebow", Some(ForgeKind::GitHub), None, Some("ADA/icebow"));
        let mac_icebow_alt =
            make_project("p2", "Icebow-exp", Some(ForgeKind::GitHub), Some("github.com"), Some("ada/Icebow"));
        let mac_notes = make_project("p3", "Notes", None, None, None);
        let pc_notes = make_project("p10", "Notes", None, None, None);

        let merged = merge_recent_projects(
            vec![
                ("mac", mac_icebow.clone(), 500),
                ("mac", mac_notes.clone(), 400),
                ("pc", pc_icebow.clone(), 300),
                ("mac", mac_icebow_alt.clone(), 200),
                ("pc", pc_notes.clone(), 100),
            ],
            |host, _| CopyRankMeta {
                host_key: (*host).into(),
                is_picked: false,
                connected: true,
                is_pinned: false,
                is_current: *host == "mac",
                is_own: *host == "mac",
            },
        );

        assert_eq!(merged.len(), 4);
        assert_eq!(merged[0].key.as_str(), "repo:github.com/ada/icebow");
        assert_eq!(merged[0].host, "mac");
        assert_eq!(merged[0].project.id, ProjectId("p1".into()));
        assert_eq!(merged[0].used_ms, 500);
        assert_eq!(merged[0].copies.len(), 2);
        assert_eq!(merged[0].copies[1].host, "pc");
        assert_eq!(merged[0].copies[1].project.id, ProjectId("p9".into()));

        // Local folders named Notes on Mac and PC do not merge.
        assert_eq!(merged[1].host, "mac");
        assert_eq!(merged[1].project.name, "Notes");
        assert_eq!(merged[1].copies.len(), 1);

        // Second checkout on the same host remains its own distinct entry.
        assert_eq!(merged[2].host, "mac");
        assert_eq!(merged[2].project.id, ProjectId("p2".into()));
        assert_eq!(merged[2].key.as_str(), "folder:mac:p2");
        assert_eq!(merged[2].copies.len(), 1);

        assert_eq!(merged[3].host, "pc");
        assert_eq!(merged[3].project.name, "Notes");
        assert_eq!(merged[3].copies.len(), 1);
    }

    #[test]
    fn merge_recent_projects_prioritizes_picked_then_online_then_pinned_then_recent() {
        let mac_icebow = make_project("p1", "Icebow", Some(ForgeKind::GitHub), Some("github.com"), Some("ada/Icebow"));
        let pc_icebow = make_project("p9", "Icebow", Some(ForgeKind::GitHub), Some("github.com"), Some("ada/Icebow"));

        // 1. Offline Mac falls back to online PC even when Mac was used more recently.
        let offline_fallback =
            merge_recent_projects(vec![("mac", mac_icebow.clone(), 500), ("pc", pc_icebow.clone(), 300)], |host, _| {
                CopyRankMeta {
                    host_key: (*host).into(),
                    is_picked: false,
                    connected: *host == "pc",
                    is_pinned: false,
                    is_current: *host == "mac",
                    is_own: *host == "mac",
                }
            });
        assert_eq!(offline_fallback[0].host, "pc");
        assert_eq!(offline_fallback[0].used_ms, 500);

        // 2. Actively picked copy on PC wins even when Mac is newer and online.
        let active_pc = merge_recent_projects(
            vec![("mac", mac_icebow.clone(), 500), ("pc", pc_icebow.clone(), 300)],
            |host, id| CopyRankMeta {
                host_key: (*host).into(),
                is_picked: *host == "pc" && *id == ProjectId("p9".into()),
                connected: true,
                is_pinned: false,
                is_current: *host == "pc",
                is_own: *host == "mac",
            },
        );
        assert_eq!(active_pc[0].host, "pc");
        assert_eq!(active_pc[0].project.id, ProjectId("p9".into()));

        // 3. Explicitly pinned PC wins over newer online Mac when neither is picked.
        let pinned_pc =
            merge_recent_projects(vec![("mac", mac_icebow, 500), ("pc", pc_icebow, 300)], |host, _| CopyRankMeta {
                host_key: (*host).into(),
                is_picked: false,
                connected: true,
                is_pinned: *host == "pc",
                is_current: *host == "pc",
                is_own: *host == "mac",
            });
        assert_eq!(pinned_pc[0].host, "pc");
    }

    #[test]
    fn matching_project_note_and_non_github_forges() {
        let mac_gl = make_project("p1", "Console", Some(ForgeKind::GitLab), Some("gitlab.com"), Some("acme/console"));
        let pc_gl =
            make_project("p9", "console-win", Some(ForgeKind::GitLab), Some("gitlab.com"), Some("acme/console"));
        let pc_other = make_project("p2", "Other", Some(ForgeKind::GitHub), Some("github.com"), Some("acme/other"));

        assert_eq!(
            matching_projects(std::slice::from_ref(&mac_gl), &[pc_other.clone(), pc_gl.clone()]),
            vec![ProjectId("p9".into())]
        );
        assert_eq!(
            matching_project_note(std::slice::from_ref(&mac_gl), &[pc_other.clone(), pc_gl]),
            Some(SharedString::from("Has Console"))
        );
        assert_eq!(matching_project_note(std::slice::from_ref(&mac_gl), &[pc_other]), None);
    }

    #[test]
    fn resolve_switched_target_preserves_cloud_repo_only_when_supported_and_connected() {
        let mac_api = make_project("p1", "api", Some(ForgeKind::GitHub), Some("github.com"), Some("acme/api"));
        let pc_other = make_project("p2", "other", Some(ForgeKind::GitHub), Some("github.com"), Some("acme/other"));
        let cloud_api = ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: "acme/api".into() };

        // Switching to a newer host with GitHub connected preserves the cloud repo target.
        assert_eq!(
            resolve_switched_target(
                false,
                &[],
                Some(&cloud_api),
                std::slice::from_ref(&pc_other.id),
                std::slice::from_ref(&pc_other),
                true,
                |h| h == "github.com",
            ),
            SwitchedTarget::CloudRepo(cloud_api.clone())
        );

        // Switching to a host that already has a local/managed copy resolves straight to its ProjectId.
        let pc_api = make_project("p9", "api", Some(ForgeKind::GitHub), Some("github.com"), Some("acme/api"));
        assert_eq!(
            resolve_switched_target(
                false,
                &[],
                Some(&cloud_api),
                std::slice::from_ref(&pc_other.id),
                &[pc_other.clone(), pc_api.clone()],
                true,
                |_| false,
            ),
            SwitchedTarget::Projects(vec![pc_api.id.clone()])
        );

        // Switching to an older host without Feature::ManagedRepos NEVER keeps a cloud target.
        assert_eq!(
            resolve_switched_target(
                false,
                &[],
                Some(&cloud_api),
                std::slice::from_ref(&pc_other.id),
                std::slice::from_ref(&pc_other),
                false,
                |h| h == "github.com",
            ),
            SwitchedTarget::Projects(vec![pc_other.id.clone()])
        );

        // MachinePicker subtitle says `Will fetch api` only when supported and connected.
        assert_eq!(
            matching_target_note(std::slice::from_ref(&mac_api), None, std::slice::from_ref(&pc_other), true, |h| h
                == "github.com",),
            Some(SharedString::from("Will fetch api"))
        );
        assert_eq!(
            matching_target_note(std::slice::from_ref(&mac_api), None, std::slice::from_ref(&pc_other), false, |h| h
                == "github.com",),
            None
        );
    }

    #[test]
    fn matching_canonical_projects_requires_every_selected_repo_and_rejects_local_folders() {
        let mac_115 = make_project("p1", "115Lab", Some(ForgeKind::GitHub), Some("github.com"), Some("u/115Lab"));
        let mac_115_go = make_project("p2", "115Lab (go)", None, None, None);
        let mac_icebow = make_project("p3", "Icebow", Some(ForgeKind::GitHub), Some("github.com"), Some("u/Icebow"));
        let pc_115 = make_project("r1", "115Lab", Some(ForgeKind::GitHub), Some("github.com"), Some("u/115Lab"));
        let pc_icebow = make_project("r2", "Icebow", Some(ForgeKind::GitHub), Some("github.com"), Some("u/Icebow"));
        let pc_notes = make_project("r3", "115Lab (go)", None, None, None);

        // Single shared canonical repo matches cleanly.
        assert_eq!(
            matching_canonical_projects(std::slice::from_ref(&mac_115), &[pc_115.clone(), pc_icebow.clone()]),
            Some(vec![ProjectId("r1".into())])
        );
        // Multi-project selection where the peer matches all repos succeeds.
        assert_eq!(
            matching_canonical_projects(&[mac_115.clone(), mac_icebow], &[pc_115.clone(), pc_icebow.clone()]),
            Some(vec![ProjectId("r1".into()), ProjectId("r2".into())])
        );
        // Multi-project selection where the peer lacks one repo returns None instead of dropping it.
        assert_eq!(
            matching_canonical_projects(&[mac_115, mac_115_go.clone()], &[pc_115, pc_icebow, pc_notes.clone()]),
            None
        );
        // Unrelated local non-git folders with the same name never auto-match across hosts.
        assert_eq!(matching_canonical_projects(&[mac_115_go], &[pc_notes]), None);
    }
}
