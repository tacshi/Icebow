//! Folder inheritance, worktree validation, and cross-computer project matching for `start_session`.

use std::{collections::HashMap, path::Path};

use anyhow::{Result, bail};
use icebow_proto::{Base, Branching, Described, Project, SessionId};

use super::{Aim, Place};
use crate::host::Host;

pub(super) fn worktree_kind(branching: Option<&Branching>) -> Option<&'static str> {
    match branching {
        Some(Branching::New { from: Base::Trunk }) => Some("trunk"),
        Some(Branching::New { .. }) => Some("new"),
        _ => None,
    }
}

/// Fills `aim.folders` when a local caller omitted `folders` for a worktree or detached session,
/// and checks that an explicit `worktree: "new"` or `"trunk"` has at least one repository folder
/// and was not combined with `folders: []`.
pub(super) fn resolve_folders(host: &Host, session: &SessionId, aim: &mut Aim) -> Result<()> {
    if aim.to.is_some() {
        return Ok(());
    }
    let here = matches!(aim.place, Place::Here);
    if let Some(kind) = worktree_kind(aim.branching.as_ref()) {
        if aim.no_folders {
            bail!("worktree \"{kind}\" requires a git repository folder and cannot be combined with `folders: []`.");
        }
        if aim.folders.is_empty() && here {
            aim.folders = match aim.branching {
                Some(Branching::New { from: Base::Trunk }) => host.origin_repositories(session),
                _ => host.repository_folders(session),
            };
            if aim.folders.is_empty() {
                aim.folders = host.origin_repositories(session);
            }
        }
        if aim.folders.is_empty() {
            bail!(
                "worktree \"{kind}\" requires a git repository folder: pass `folders` or call from a repository \
                 session on this computer."
            );
        }
        return Ok(());
    }
    if aim.mode.is_detached() && aim.folders.is_empty() && !aim.no_folders && here {
        if matches!(aim.branching, Some(Branching::Here)) {
            aim.folders = host.session_folders(session);
        }
        if aim.folders.is_empty()
            && let Ok(Some(summary)) = host.summary(session)
        {
            aim.folders = summary.project_paths;
        }
    }
    Ok(())
}

/// Projects that a `computer: "auto"` errand without explicit `folders` expects the chosen computer
/// to have (empty when no project inheritance applies).
pub(super) fn inherited_projects_for_auto(host: &Host, session: &SessionId, aim: &Aim) -> Result<Vec<Project>> {
    if aim.to.is_some() || !aim.folders.is_empty() || aim.no_folders {
        return Ok(Vec::new());
    }
    let wt_kind = worktree_kind(aim.branching.as_ref());
    if !aim.mode.is_detached() && wt_kind.is_none() {
        return Ok(Vec::new());
    }
    let mut projects = host.session_projects(session);
    if let Some(kind) = wt_kind {
        projects.retain(|p| p.repository || crate::files::is_repository(Path::new(&p.path)));
        if projects.is_empty() {
            bail!(
                "worktree \"{kind}\" requires a git repository folder: pass `folders` or call from a repository \
                 session on this computer."
            );
        }
    }
    Ok(projects)
}

fn project_matches(candidate: &Project, wanted: &Project) -> bool {
    match (candidate.canonical_repo_key(), wanted.canonical_repo_key()) {
        (Some(a), Some(b)) => a == b,
        _ => {
            (!wanted.repository || candidate.repository)
                && !wanted.name.trim().is_empty()
                && candidate.name.trim().eq_ignore_ascii_case(wanted.name.trim())
        }
    }
}

fn match_remote_projects(computer: &Described, want: &[Project]) -> Option<Vec<String>> {
    let mut matched = Vec::with_capacity(want.len());
    for wanted in want {
        let found = computer.projects.iter().find(|candidate| project_matches(candidate, wanted))?;
        matched.push(found.path.clone());
    }
    Some(matched)
}

#[derive(Debug)]
pub(super) struct FilteredComputers {
    pub eligible: Vec<Described>,
    pub remote_folders: HashMap<String, Vec<String>>,
    pub skipped: Vec<String>,
}

/// Filters `computers` for `computer: "auto"` so only computers holding all `want` projects are
/// ranked, returning eligible computers, mapped remote project paths, and skipped online names.
pub(super) fn filter_computers_for_projects(computers: Vec<Described>, want: &[Project]) -> Result<FilteredComputers> {
    if want.is_empty() {
        return Ok(FilteredComputers { eligible: computers, remote_folders: HashMap::new(), skipped: Vec::new() });
    }
    let mut eligible = Vec::new();
    let mut remote_folders = HashMap::new();
    let mut skipped = Vec::new();
    for computer in computers {
        if computer.unreached.is_some() || computer.here {
            eligible.push(computer);
            continue;
        }
        if let Some(paths) = match_remote_projects(&computer, want) {
            remote_folders.insert(computer.name.clone(), paths);
            eligible.push(computer);
        } else {
            skipped.push(computer.name);
        }
    }
    if !eligible.iter().any(|c| c.unreached.is_none()) {
        let names: Vec<&str> = want.iter().map(|p| p.name.as_str()).collect();
        bail!(
            "No online computer has the required project(s) ({}). Pass `folders` explicitly or pass `folders: []` for \
             no project.",
            names.join(", ")
        );
    }
    Ok(FilteredComputers { eligible, remote_folders, skipped })
}

#[cfg(test)]
mod tests {
    use icebow_proto::{Described, Project, ProjectId};

    use super::*;

    fn project(name: &str, path: &str, repo: bool, gh: Option<&str>) -> Project {
        Project {
            id: ProjectId(format!("p-{name}")),
            name: name.into(),
            path: path.into(),
            repository: repo,
            branch: None,
            github: gh.is_some(),
            github_repo: gh.map(str::to_owned),
            forge: None,
            forge_host: None,
            forge_repo: None,
            added_ms: 0,
            logo: None,
            managed: false,
        }
    }

    fn computer(name: &str, here: bool, projects: Vec<Project>) -> Described {
        Described { name: name.into(), here, agents: vec!["Quill".into()], projects, ..Described::default() }
    }

    #[test]
    fn auto_computer_filters_out_peers_missing_project_and_maps_remote_paths() {
        let want = vec![project("Icebow", r"E:\projects\Icebow", true, Some("tacshi/Icebow"))];
        let local = computer("ROCKYPC", true, want.clone());
        let mac_with_repo = computer(
            "MacBook",
            false,
            vec![project("icebow-checkout", "/Users/rocky/src/Icebow", true, Some("tacshi/Icebow"))],
        );
        let linux_without = computer("LinuxBox", false, vec![project("Other", "/home/rocky/other", true, None)]);
        let mac_fork_same_name =
            computer("ForkMac", false, vec![project("Icebow", "/Users/other/Icebow", true, Some("someone/Icebow"))]);

        let FilteredComputers { eligible, remote_folders, skipped } =
            filter_computers_for_projects(vec![local, mac_with_repo, linux_without, mac_fork_same_name], &want)
                .unwrap();
        let names: Vec<&str> = eligible.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, vec!["ROCKYPC", "MacBook"]);
        assert_eq!(remote_folders.get("MacBook").unwrap(), &vec!["/Users/rocky/src/Icebow".to_owned()]);
        assert_eq!(skipped, vec!["LinuxBox", "ForkMac"]);

        // Name-only fallback works when canonical repo key is absent, and rejects non-repo mismatch.
        let local_only_repo = vec![project("Notes", "/local/notes", true, None)];
        let peer_non_repo = computer("PeerNonRepo", false, vec![project("Notes", "/peer/notes", false, None)]);
        let peer_repo = computer("PeerRepo", false, vec![project("notes", "/peer/git/notes", true, None)]);
        let FilteredComputers { eligible, remote_folders, skipped } =
            filter_computers_for_projects(vec![peer_non_repo, peer_repo], &local_only_repo).unwrap();
        assert_eq!(eligible.len(), 1);
        assert_eq!(eligible[0].name, "PeerRepo");
        assert_eq!(remote_folders.get("PeerRepo").unwrap(), &vec!["/peer/git/notes".to_owned()]);
        assert_eq!(skipped, vec!["PeerNonRepo"]);

        // Errors cleanly when no online computer has the project.
        let err =
            filter_computers_for_projects(vec![computer("LinuxBox", false, vec![])], &want).unwrap_err().to_string();
        assert!(err.contains("Icebow") && err.contains("folders: []"), "{err}");
    }
}
