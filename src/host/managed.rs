//! Client-side state and RPC helpers for host-managed cloud repositories.

use icebow_proto::{Call, ForgeRemote, ManagedProjectStatus, ProjectId, SessionId};
use nsh_core::prelude::*;

use super::{ForgeReposCacheState, Host, canonical_remote_key};

impl Host {
    pub(crate) fn supports_managed_repos(&self) -> bool {
        self.supports_managed_repos.get()
    }

    pub(crate) fn chosen_cloud_repo(&self) -> Option<ForgeRemote> {
        self.chosen_cloud_repo.get()
    }

    pub(crate) fn pick_cloud_repo(&self, remote: ForgeRemote) {
        let key = canonical_remote_key(&remote.host, &remote.repo);
        let local_match = self.projects.with_untracked(|all| {
            all.iter().find(|p| p.canonical_repo_key().as_deref() == Some(key.as_str())).map(|p| p.id.clone())
        });
        batch(|| {
            if let Some(id) = local_match {
                self.chosen_cloud_repo.set(None);
                self.chosen.set(vec![id]);
            } else {
                self.chosen.set(Vec::new());
                self.chosen_cloud_repo.set(Some(remote));
            }
            self.chose_none_explicit.set(false);
        });
    }

    pub(crate) fn forge_repos_state(&self) -> ForgeReposCacheState {
        self.forge_repos.get()
    }

    pub(crate) fn invalidate_forge_repos(&self) {
        let _ = self.forge_repos.try_set(ForgeReposCacheState { stale: true, ..ForgeReposCacheState::default() });
    }

    pub(crate) fn has_any_forge_connected(&self) -> bool {
        let has_configured = self
            .settings
            .with(|settings| settings.as_ref().is_some_and(|s| s.forge_connections.iter().any(|c| c.configured)));
        has_configured || (self.github_enabled() && self.github_signed_in() != Some(false))
    }

    pub(crate) fn has_forge_host(&self, host: &str) -> bool {
        let needle = host.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return false;
        }
        let configured = self.settings.with(|settings| {
            settings.as_ref().is_some_and(|s| {
                s.forge_connections.iter().any(|c| c.configured && c.host.eq_ignore_ascii_case(&needle))
            })
        });
        configured || (needle == "github.com" && self.github_enabled() && self.github_signed_in() != Some(false))
    }

    pub(crate) fn look_forge_repos(&self, refresh: bool) {
        if !self.supports_managed_repos.get_untracked() || !self.connected() {
            return;
        }
        let already_loading = self.forge_repos.with_untracked(|s| s.loading || (!refresh && s.loaded && !s.stale));
        if already_loading {
            return;
        }
        self.forge_repos.update(|s| {
            s.loading = true;
            s.error = None;
        });
        self.ask(Call::ForgeRepos {
            host: String::new(),
            query: String::new(),
            refresh,
            search_remote: false,
            limit: None,
        });
    }

    pub(crate) fn search_forge_repos_remote(&self, query: String) {
        let trimmed = query.trim();
        if trimmed.is_empty() || !self.supports_managed_repos.get_untracked() || !self.connected() {
            return;
        }
        self.forge_repos.update(|s| {
            s.searching_remote = true;
            s.error = None;
        });
        self.ask(Call::ForgeRepos {
            host: String::new(),
            query: trimmed.to_owned(),
            refresh: false,
            search_remote: true,
            limit: Some(50),
        });
    }

    pub(crate) fn retry_prepare(&self, session: &SessionId) -> bool {
        self.ask(Call::RetryPrepare { session: session.clone() })
    }

    pub(crate) fn look_managed_project_status(&self, project: &ProjectId) {
        if !self.supports_managed_repos.get_untracked() || !self.connected() {
            return;
        }
        self.managed_errors.update(|m| {
            m.remove(project);
        });
        self.ask(Call::ManagedProjectStatus { project: project.clone() });
    }

    pub(crate) fn managed_project_status(&self, project: &ProjectId) -> Option<ManagedProjectStatus> {
        self.managed_statuses.with(|m| m.get(project).cloned())
    }

    pub(crate) fn managed_project_error(&self, project: &ProjectId) -> Option<SharedString> {
        self.managed_errors.with(|m| m.get(project).cloned())
    }

    pub(crate) fn remove_managed_project(&self, project: &ProjectId, force: bool) {
        self.managed_errors.update(|m| {
            m.remove(project);
        });
        self.ask(Call::RemoveManagedProject { project: project.clone(), force });
    }
}
