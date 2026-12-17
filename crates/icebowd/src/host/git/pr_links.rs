//! Cross-repository pull request discovery, per-turn tracking, and local folder resolution.

use std::{
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use icebow_proto::{GitHubKind, GitHubLink};

use crate::{files, store::Store};

pub(in crate::host) type ProjectRepoHint = (PathBuf, Option<String>, bool);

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
    dispatched_created: Vec<(String, u64)>,
    mentioned_prs: Vec<(String, u64)>,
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

    pub(in crate::host) fn note_mentioned(&mut self, urls: Vec<(String, u64)>) {
        for (repo, num) in urls {
            if !self.mentioned_prs.iter().any(|(r, n)| *n == num && r.eq_ignore_ascii_case(&repo)) {
                self.mentioned_prs.push((repo, num));
            }
        }
    }

    pub(in crate::host) fn take_new_created(&mut self, urls: Vec<(String, u64)>) -> Vec<(String, u64)> {
        let mut fresh = Vec::new();
        for (repo, num) in urls {
            if !self.dispatched_created.iter().any(|(r, n)| *n == num && r.eq_ignore_ascii_case(&repo)) {
                self.dispatched_created.push((repo.clone(), num));
                fresh.push((repo, num));
            }
        }
        fresh
    }

    pub(in crate::host) fn take_turn_end(&mut self) -> (Vec<(String, u64)>, Vec<PathBuf>, u64) {
        let mentioned = std::mem::take(&mut self.mentioned_prs);
        let cwds = std::mem::take(&mut self.step_cwds);
        let started_ms = self.started_ms;
        self.dispatched_created.clear();
        (mentioned, cwds, started_ms)
    }
}

pub(super) fn same_repo(a: &str, b: &str) -> bool {
    a.is_empty() || b.is_empty() || a.eq_ignore_ascii_case(b)
}

pub(super) fn link_matches_pr(link: &GitHubLink, repo: &str, number: u64) -> bool {
    if link.kind != GitHubKind::PullRequest || link.number != number {
        return false;
    }
    let known = if !link.repo.is_empty() {
        link.repo.clone()
    } else {
        files::parse_github_item_url(&link.url).map(|(r, _, _)| r).unwrap_or_default()
    };
    same_repo(&known, repo)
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
        .map(|p| (PathBuf::from(p.path), p.github_repo, p.repository))
        .collect()
}

pub(super) fn resolve_repo_folder(
    session_folders: &[PathBuf],
    extra_cwds: &[PathBuf],
    project_hints: &[ProjectRepoHint],
    repo: &str,
    url: &str,
) -> Option<PathBuf> {
    let wanted = if !repo.trim().is_empty() {
        Some(repo.trim().to_owned())
    } else {
        files::parse_github_item_url(url).map(|(slug, _, _)| slug)
    };
    if let Some(found) = files::find_repository_for(session_folders, repo, url) {
        return Some(found);
    }
    let slug = wanted.as_deref()?;
    for cwd in extra_cwds {
        if let Some(root) = files::git_root(cwd)
            && files::repo_slug(&root).as_deref().is_some_and(|s| s.eq_ignore_ascii_case(slug))
        {
            return Some(root);
        }
    }
    for (path, github_repo, is_repo) in project_hints {
        if *is_repo && github_repo.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(slug)) {
            return Some(path.clone());
        }
    }
    for (path, _, is_repo) in project_hints {
        if *is_repo && files::repo_slug(path).as_deref().is_some_and(|s| s.eq_ignore_ascii_case(slug)) {
            return Some(path.clone());
        }
    }
    let non_git_roots: Vec<PathBuf> = project_hints
        .iter()
        .filter(|(path, _, is_repo)| !*is_repo && !session_folders.contains(path))
        .map(|(path, _, _)| path.clone())
        .collect();
    if !non_git_roots.is_empty() {
        for nested in files::repositories_in(&non_git_roots) {
            if files::repo_slug(&nested).as_deref().is_some_and(|s| s.eq_ignore_ascii_case(slug)) {
                return Some(nested);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let project_hints = vec![(other.clone(), Some("tacshi/OtherProj".to_owned()), true)];

        assert_eq!(resolve_repo_folder(&session_folders, &[], &project_hints, "tacshi/115Lab", ""), Some(lab.clone()));
        let found_portkey = resolve_repo_folder(&session_folders, &[portkey_sub], &project_hints, "tacshi/Portkey", "")
            .expect("portkey resolved via step cwd");
        assert_eq!(std::fs::canonicalize(&found_portkey).unwrap(), std::fs::canonicalize(&portkey).unwrap());
        assert_eq!(resolve_repo_folder(&session_folders, &[], &project_hints, "tacshi/OtherProj", ""), Some(other));
        assert_eq!(resolve_repo_folder(&session_folders, &[], &project_hints, "tacshi/Unknown", ""), None);

        let _ = std::fs::remove_dir_all(&root);
    }
}
