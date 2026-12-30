//! Client-side state and RPC helpers for host-managed cloud repositories.

use std::time::Duration;

use icebow_proto::{Call, ForgeCliStatus, ForgeKind, ForgeRemote, ManagedProjectStatus, ProjectId, SessionId};
use nsh_core::prelude::*;

use crate::host::{ForgeReposCacheState, Host, canonical_remote_key};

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
            let prev_repo = self.first_repository_id_untracked();
            if let Some(id) = local_match {
                self.chosen_cloud_repo.set(None);
                self.chosen.set(vec![id]);
            } else {
                self.chosen.set(Vec::new());
                self.chosen_cloud_repo.set(Some(remote));
            }
            self.chose_none_explicit.set(false);
            self.drop_repo_specific_branching_if_repo_changed(prev_repo);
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
        has_configured || self.github_available()
    }

    pub(crate) fn connected_forge_hosts(&self) -> Vec<SharedString> {
        let mut hosts: Vec<SharedString> = self.settings.with(|settings| {
            settings
                .as_ref()
                .map(|s| {
                    s.forge_connections
                        .iter()
                        .filter(|c| c.configured)
                        .map(|c| SharedString::from(c.host.clone()))
                        .collect()
                })
                .unwrap_or_default()
        });
        if self.github_available() && !hosts.iter().any(|h| h.eq_ignore_ascii_case("github.com")) {
            hosts.insert(0, SharedString::from("github.com"));
        }
        hosts
    }

    /// The accounts this computer is signed in to on the connected code hosts. One whose name is not
    /// known counts as this computer's own.
    pub(crate) fn forge_accounts(&self) -> Vec<SharedString> {
        let account = |forge: SharedString| {
            let name = self.forge_account(&forge).unwrap_or_else(|| format!("on {}", self.key()));
            SharedString::from(format!("{forge}/{name}").to_lowercase())
        };
        self.connected_forge_hosts().into_iter().map(account).collect()
    }

    /// Who this computer is signed in as at the code host `forge`, if that is known.
    pub(crate) fn forge_account(&self, forge: &str) -> Option<String> {
        let connected = self.settings.with(|settings| {
            let all = settings.as_ref().map(|s| s.forge_connections.as_slice()).unwrap_or_default();
            all.iter().find(|c| c.configured && c.host.eq_ignore_ascii_case(forge)).map(|c| c.account.clone())
        });
        let signed_in = || {
            self.forge_clis.with(|clis| {
                let all = clis.as_deref().unwrap_or_default();
                all.iter().find(|c| c.host.eq_ignore_ascii_case(forge)).map(|c| c.account.clone())
            })
        };
        connected.filter(|name| !name.is_empty()).or_else(signed_in).filter(|name| !name.is_empty())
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
        configured || (needle == "github.com" && self.github_available())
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

    /// Latest GitHub/GitLab CLI sign-in status from this host, or `None` while its first probe
    /// is still running. Reading subscribes the caller to updates.
    pub(crate) fn forge_clis(&self) -> Option<Vec<ForgeCliStatus>> {
        self.forge_clis.get()
    }

    /// Whether the GitHub connector (`gh` for github.com) is signed in on this host: `Some(false)`
    /// only when `gh` is missing or said no one is signed in, and `None` while that is not known,
    /// including when its check could not finish (a slow or missing network), so GitHub is never
    /// hidden for that. Reading subscribes the caller to updates.
    pub(crate) fn github_signed_in(&self) -> Option<bool> {
        let clis = self.forge_clis()?;
        let gh = clis.iter().find(|c| c.kind == ForgeKind::GitHub && c.host.eq_ignore_ascii_case("github.com"))?;
        gh.signed_in()
    }

    /// Whether to show what GitHub adds: it is on here, and no one is known to be signed out.
    pub(crate) fn github_available(&self) -> bool {
        self.github_enabled() && self.github_signed_in() != Some(false)
    }

    pub(crate) fn github_shown(&self) -> bool {
        let github = self.github_available();
        self.has_host() && self.projects.with(|projects| projects.iter().any(|p| p.can_browse_forge(github)))
    }

    pub(crate) fn forge_clis_untracked(&self) -> Option<Vec<ForgeCliStatus>> {
        self.forge_clis.try_get().flatten()
    }

    /// Records a probe result obtained outside [`Self::refresh_forge_clis`] (sign-out), superseding
    /// any probe still in flight so its older answer cannot resurrect the previous state.
    pub(crate) fn set_forge_clis(&self, statuses: Vec<ForgeCliStatus>) {
        let changed = self.forge_clis_untracked().is_some_and(|prev| prev != statuses);
        let _ = self.forge_clis_gen.try_with(|generation| *generation = generation.wrapping_add(1));
        let _ = self.forge_clis_probe.try_with(|probe| *probe = None);
        let _ = self.forge_clis.try_set(Some(statuses));
        if changed {
            self.invalidate_forge_repos();
        }
    }

    /// Asks the host which forge CLIs (`gh`, `glab`) are signed in. Keeps the previous answer
    /// until a new one arrives and skips overlapping probes. A failed probe keeps the previous
    /// answer (or stays unloaded, so the next trigger retries) rather than claiming nothing is
    /// connected.
    pub(crate) fn refresh_forge_clis(self) {
        if !self.connected() {
            return;
        }
        let Some(probe_id) = self.forge_clis_gen.try_with(|generation| {
            *generation = generation.wrapping_add(1);
            *generation
        }) else {
            return;
        };
        let claimed = self.forge_clis_probe.try_with(|probe| {
            if probe.is_some() {
                false
            } else {
                *probe = Some(probe_id);
                true
            }
        });
        if claimed != Some(true) {
            return;
        }
        let asker = self.asker();
        self.task(async move {
            let outcome = async {
                let raw = asker.answer(Call::ProbeForgeCli {}, Duration::from_secs(14)).await?;
                let val = raw.get("clis").cloned().unwrap_or(raw);
                serde_json::from_value::<Vec<ForgeCliStatus>>(val).map_err(|e| e.to_string())
            }
            .await;
            // Superseded by forget/sign-out (or disposed): leave the slot to its new owner.
            if self.forge_clis_probe.try_with(|probe| *probe == Some(probe_id)) != Some(true) {
                return;
            }
            let _ = self.forge_clis_probe.try_with(|probe| *probe = None);
            if let Ok(list) = outcome {
                let changed = self.forge_clis_untracked().is_some_and(|prev| prev != list);
                let _ = self.forge_clis.try_set(Some(list));
                if changed {
                    self.invalidate_forge_repos();
                }
            }
        });
    }
}
