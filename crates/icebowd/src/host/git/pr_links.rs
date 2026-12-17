//! Cross-repository pull request discovery, per-turn tracking, and local folder resolution.

use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use icebow_proto::{ForgeRemote, GitHubKind, GitHubLink};

use crate::{
    files,
    files::forge::{ForgeRegistry, PullRef, same_remote},
    store::Store,
};

/// A project's folder, the repository it was last seen to be a checkout of, and whether it is one.
pub(super) type ProjectRepoHint = (PathBuf, Option<ForgeRemote>, bool);

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

fn expand_home_path(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        return Some(PathBuf::from(home).join(rest));
    }
    if trimmed == "~" {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        return Some(PathBuf::from(home));
    }
    Some(PathBuf::from(trimmed))
}

/// Accumulates PR creation signals across a single session turn: step working directories,
/// already-dispatched `gh pr create` results, and PR URLs mentioned in replies or step outputs.
#[derive(Default)]
pub(in crate::host) struct TurnPrTracker {
    started_ms: u64,
    step_cwds: Vec<PathBuf>,
    dispatched_created: Vec<PullRef>,
    mentioned_prs: Vec<PullRef>,
}

impl TurnPrTracker {
    pub(in crate::host) fn began(&mut self, continues: bool) {
        if !continues || self.started_ms == 0 {
            self.started_ms = now_ms();
        }
        if !continues {
            self.step_cwds.clear();
            self.dispatched_created.clear();
            self.mentioned_prs.clear();
        }
    }

    pub(in crate::host) fn started_ms(&self) -> u64 {
        self.started_ms
    }

    pub(in crate::host) fn note_cwd(&mut self, raw: &str) -> Option<PathBuf> {
        let path = expand_home_path(raw)?;
        if !self.step_cwds.contains(&path) {
            self.step_cwds.push(path.clone());
        }
        Some(path)
    }

    pub(in crate::host) fn note_mentioned(&mut self, pulls: Vec<PullRef>) {
        take_new(&mut self.mentioned_prs, pulls);
    }

    pub(in crate::host) fn take_new_created(&mut self, pulls: Vec<PullRef>) -> Vec<PullRef> {
        take_new(&mut self.dispatched_created, pulls)
    }

    pub(in crate::host) fn take_turn_end(&mut self) -> (Vec<PullRef>, Vec<PathBuf>, u64) {
        let mentioned = std::mem::take(&mut self.mentioned_prs);
        let cwds = std::mem::take(&mut self.step_cwds);
        let started_ms = self.started_ms;
        self.dispatched_created.clear();
        (mentioned, cwds, started_ms)
    }
}

/// Adds to `known` the `pulls` it lacks, and gives those back.
fn take_new(known: &mut Vec<PullRef>, pulls: Vec<PullRef>) -> Vec<PullRef> {
    let fresh: Vec<PullRef> = pulls.into_iter().filter(|pull| !known.iter().any(|k| k.same_as(pull))).collect();
    known.extend(fresh.iter().cloned());
    fresh
}

/// The repository `link` is to: told by its URL, or by what was kept with it once its host is no
/// longer known.
pub(in crate::host) fn remote_of(registry: &ForgeRegistry, link: &GitHubLink) -> ForgeRemote {
    let told = registry.parse_item_url_remote(&link.url).map(|(remote, _, _)| remote);
    let mut remote =
        told.unwrap_or_else(|| ForgeRemote { kind: link.forge, host: link.forge_host.clone(), repo: String::new() });
    if !link.repo.trim().is_empty() {
        link.repo.trim().clone_into(&mut remote.repo);
    }
    remote
}

/// Says in `link` which repository it is to. GitHub is one host, which links leave out.
pub(in crate::host) fn place_link(link: &mut GitHubLink, remote: &ForgeRemote) {
    link.forge = remote.kind;
    link.forge_host = if remote.kind.is_github() { String::new() } else { remote.host.clone() };
    link.repo.clone_from(&remote.repo);
}

pub(super) fn link_matches_pr(registry: &ForgeRegistry, link: &GitHubLink, pull: &PullRef) -> bool {
    link.kind == GitHubKind::PullRequest
        && link.number == pull.number
        && same_remote(&remote_of(registry, link), &pull.remote)
}

pub(super) fn link_from_meta(meta: &files::PrLinkMeta) -> GitHubLink {
    GitHubLink {
        kind: GitHubKind::PullRequest,
        number: meta.number,
        title: meta.title.clone(),
        url: meta.url.clone(),
        state: meta.state.clone(),
        repo: meta.repo.clone(),
        head_sha: (!meta.head_sha.is_empty()).then(|| meta.head_sha.clone()),
        draft: meta.draft,
        ..GitHubLink::default()
    }
}

/// Decides whether a PR URL mentioned in a turn's text or step output belongs to this session:
/// either it matches the non-trunk branch checked out in this worktree, or it was created during
/// this turn (in a local repo or by the authenticated GitHub viewer) and does not belong to
/// another worktree, another non-trunk branch, or another session.
pub(super) fn should_link_mentioned_pr(
    meta: &files::PrLinkMeta,
    has_local_folder: bool,
    checked_out_branch: Option<&str>,
    turn_started_ms: u64,
    owned_by_other_worktree: bool,
    linked_to_other_session: bool,
) -> bool {
    if owned_by_other_worktree {
        return false;
    }
    let created_during_turn =
        turn_started_ms > 0 && meta.created_ms.is_some_and(|created| created.saturating_add(15_000) >= turn_started_ms);
    let branch_matches = !meta.head_ref.is_empty() && checked_out_branch.is_some_and(|branch| branch == meta.head_ref);
    if branch_matches {
        return meta.state == "open" || created_during_turn;
    }
    if linked_to_other_session {
        return false;
    }
    if has_local_folder && checked_out_branch.is_some() && !meta.head_ref.is_empty() {
        return false;
    }
    created_during_turn && (has_local_folder || meta.authored_by_viewer)
}

pub(super) fn project_repo_hints(store: &Store) -> Vec<ProjectRepoHint> {
    store
        .projects()
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            let remote = p.forge_repo.map(|repo| ForgeRemote {
                kind: p.forge.unwrap_or_default(),
                host: p.forge_host.unwrap_or_default(),
                repo,
            });
            (PathBuf::from(p.path), remote, p.repository)
        })
        .collect()
}

/// A checkout of `remote` on this host: one of the session's folders (or nested in them), where a
/// step ran, or a project. Any of the session's repositories will do when `remote` names none.
pub(super) fn resolve_repo_folder(
    registry: &ForgeRegistry,
    session_folders: &[PathBuf],
    extra_cwds: &[PathBuf],
    project_hints: &[ProjectRepoHint],
    remote: &ForgeRemote,
) -> Option<PathBuf> {
    let own = files::repositories_in(session_folders);
    if remote.repo.is_empty() {
        return own.into_iter().next();
    }
    let is_of = |folder: &PathBuf| registry.detect_remote(folder).is_some_and(|found| same_remote(&found, remote));
    if let Some(found) = own.into_iter().find(is_of) {
        return Some(found);
    }
    if let Some(found) = extra_cwds.iter().filter_map(|cwd| files::git_root(cwd)).find(is_of) {
        return Some(found);
    }
    let repositories = || project_hints.iter().filter(|(_, _, is_repo)| *is_repo);
    if let Some((path, _, _)) =
        repositories().find(|(_, seen, _)| seen.as_ref().is_some_and(|seen| same_remote(seen, remote)))
    {
        return Some(path.clone());
    }
    if let Some(found) = repositories().map(|(path, _, _)| path).find(|path| is_of(path)) {
        return Some(found.clone());
    }
    let non_git_roots: Vec<PathBuf> = project_hints
        .iter()
        .filter(|(path, _, is_repo)| !*is_repo && !session_folders.contains(path))
        .map(|(path, _, _)| path.clone())
        .collect();
    if non_git_roots.is_empty() {
        return None;
    }
    files::repositories_in(&non_git_roots).into_iter().find(is_of)
}

#[cfg(test)]
mod tests {
    use icebow_proto::ForgeKind;

    use super::*;
    use crate::files::forge::ForgeConnections;

    #[test]
    fn should_link_mentioned_pr_links_turn_created_and_branch_matched_prs_without_false_positives() {
        let turn_start = 1_800_000_000_000_u64;
        let meta = |created_ms: Option<u64>, state: &str, head_ref: &str, authored_by_viewer: bool| files::PrLinkMeta {
            repo: "tacshi/Portkey".into(),
            number: 4,
            title: "JDesire v2 signing".into(),
            url: "https://github.com/tacshi/Portkey/pull/4".into(),
            state: state.into(),
            head_ref: head_ref.into(),
            head_sha: "e8daac9".into(),
            draft: false,
            created_ms,
            authored_by_viewer,
        };

        assert!(should_link_mentioned_pr(
            &meta(Some(turn_start + 5_000), "open", "feat/x", true),
            false,
            None,
            turn_start,
            false,
            false,
        ));
        assert!(should_link_mentioned_pr(
            &meta(Some(turn_start + 5_000), "merged", "feat/x", true),
            false,
            None,
            turn_start,
            false,
            false,
        ));
        assert!(should_link_mentioned_pr(
            &meta(Some(turn_start + 5_000), "open", "feat/x", false),
            true,
            None,
            turn_start,
            false,
            false,
        ));
        assert!(!should_link_mentioned_pr(
            &meta(Some(turn_start + 5_000), "open", "feat/x", false),
            false,
            None,
            turn_start,
            false,
            false,
        ));
        assert!(!should_link_mentioned_pr(
            &meta(Some(turn_start - 120_000), "open", "feat/old", true),
            true,
            None,
            turn_start,
            false,
            false,
        ));
        assert!(!should_link_mentioned_pr(
            &meta(Some(turn_start - 120_000), "merged", "feat/old", true),
            true,
            Some("feat/other"),
            turn_start,
            false,
            false,
        ));
        assert!(should_link_mentioned_pr(
            &meta(Some(turn_start - 120_000), "open", "feat/x", true),
            true,
            Some("feat/x"),
            turn_start,
            false,
            false,
        ));
        // Sibling session PR created during this turn must NOT link when owned by another worktree,
        // already linked to another session, or targeting a different branch than the one checked out here.
        assert!(!should_link_mentioned_pr(
            &meta(Some(turn_start + 5_000), "open", "w4", true),
            true,
            None,
            turn_start,
            true,
            false,
        ));
        assert!(!should_link_mentioned_pr(
            &meta(Some(turn_start + 5_000), "open", "w4", true),
            true,
            None,
            turn_start,
            false,
            true,
        ));
        assert!(!should_link_mentioned_pr(
            &meta(Some(turn_start + 5_000), "open", "w4", true),
            true,
            Some("fix/rex-dedup"),
            turn_start,
            false,
            false,
        ));
        // Own branch PR created and immediately merged during this turn still links.
        assert!(should_link_mentioned_pr(
            &meta(Some(turn_start + 5_000), "merged", "fix/rex-dedup", true),
            true,
            Some("fix/rex-dedup"),
            turn_start,
            false,
            false,
        ));
    }

    #[test]
    fn resolve_repo_folder_finds_repos_across_session_folders_step_cwds_and_host_projects() {
        let root = std::env::temp_dir().join(format!("icebow-resolve-repo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ws = root.join("115");
        let lab = ws.join("115Lab");
        let portkey = root.join("Portkey");
        let portkey_sub = portkey.join("src");
        let other = root.join("OtherProj");
        for (repo, slug) in [(&lab, "tacshi/115Lab"), (&portkey, "tacshi/Portkey"), (&other, "tacshi/OtherProj")] {
            std::fs::create_dir_all(repo).unwrap();
            let init =
                std::process::Command::new("git").arg("-C").arg(repo).args(["init", "--quiet"]).output().unwrap();
            assert!(init.status.success());
            let remote = std::process::Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(["remote", "add", "origin", &format!("https://github.com/{slug}.git")])
                .output()
                .unwrap();
            assert!(remote.status.success());
        }
        std::fs::create_dir_all(&portkey_sub).unwrap();

        let session_folders = vec![ws.clone()];
        let github =
            |repo: &str| ForgeRemote { kind: ForgeKind::GitHub, host: "github.com".into(), repo: repo.to_owned() };
        let project_hints = vec![(other.clone(), Some(github("tacshi/OtherProj")), true)];
        let registry = ForgeRegistry::new(ForgeConnections::open(&root.join("home")).unwrap());
        let find = |cwds: &[PathBuf], remote: &ForgeRemote| {
            resolve_repo_folder(&registry, &session_folders, cwds, &project_hints, remote)
        };

        assert_eq!(find(&[], &github("tacshi/115Lab")), Some(lab.clone()));
        let found_portkey = find(&[portkey_sub], &github("tacshi/Portkey")).expect("portkey resolved via step cwd");
        assert_eq!(std::fs::canonicalize(&found_portkey).unwrap(), std::fs::canonicalize(&portkey).unwrap());
        assert_eq!(find(&[], &github("tacshi/OtherProj")), Some(other));
        assert_eq!(find(&[], &github("tacshi/Unknown")), None);
        // A repository of the same name on another forge is another repository.
        let mirror =
            ForgeRemote { kind: ForgeKind::Codeberg, host: "codeberg.org".into(), repo: "tacshi/115Lab".into() };
        assert_eq!(find(&[], &mirror), None);

        let _ = std::fs::remove_dir_all(&root);
    }
}
