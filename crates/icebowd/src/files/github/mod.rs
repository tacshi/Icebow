//! GitHub, as its own program `gh` tells of it.

mod acts;
mod branches;
pub(super) mod checks;
mod detail;
mod diffs;
mod gh;
mod links;
mod list;
mod logs;
mod names;
mod quota;
mod reading;
mod threads;
mod watch;

pub(crate) use acts::{
    NewPull, OpenedPull, create_pull, merge_pr, post_comment, pr_head_sha, revert_pr, submit_review,
};
pub(crate) use branches::{BranchPr, MergedBranch, delete_ref, merged_branch, open_pulls};
pub(crate) use detail::{issue_detail, pull};
pub(crate) use diffs::{file_patch, pull_files};
pub(super) use gh::ask;
pub(crate) use gh::{gh_installed, raw};
pub(crate) use links::{PrLinkMeta, pull_link_meta};
pub(crate) use list::{ListQuery, list_issues, list_pulls, repos_page};
pub(crate) use logs::{check_logs, ci_logs};
pub(super) use names::{clean_repo_path, split_git_remote};
pub(crate) use names::{parse_github_item_url, parse_github_slug, repo_slug, same_commit, short_sha};
pub(crate) use quota::{QuotaStatus, check_quota};
pub(crate) use reading::opened_by;
pub(super) use reading::with_reviews;
pub(crate) use watch::{AuthorTrust, PrRemark, PrSnapshot, pr_watch_snapshot_for_repo};
