//! What an agent is told as it starts, and the tools kept from it, by what its session has.

use std::path::PathBuf;

use icebow_proto::{SessionId, SessionSidecar};

use super::Sessions;
use crate::{
    agent::{self, Projects, Start},
    files::{self, forge::ForgeProvider},
    host::setup::Has,
};

impl Sessions {
    /// What Icebow tells the agent of `start`, and the tools it keeps from it, which both go by the
    /// folders it works in: said once those are there.
    pub(in crate::host::sessions) fn brief(
        &self,
        session: &SessionId,
        start: &mut Start,
        role: Option<&SessionSidecar>,
    ) {
        let git = start.folders.iter().any(|folder| files::in_repository(folder));
        let github = self.setup.github() && start.folders.iter().any(|folder| self.forge.repo_slug(folder).is_some());
        start.projects = self.projects_known(session, &start.folders, role.is_some());
        let has = Has {
            tools: start.tool.is_some(),
            // A sidecar works on its main session's behalf, so it never counts as having none.
            project: role.is_some() || !start.projects.now.is_empty(),
            git,
            handed: &start.outbox,
            received: &start.inbox,
        };
        start.told = self.setup.told(&has);
        if let Some(sidecar) = role {
            let (extra, kept_from_it) = self.sidecar_system_prompt(sidecar);
            start.told.push_str(&extra);
            disable(&mut start.disabled_tools, &kept_from_it);
        } else {
            disable(&mut start.disabled_tools, agent::SIDECAR_ONLY_TOOLS);
        }
        let reaches = Reaches {
            github,
            forges: self.setup.has_forges(),
            computers: self.has_paired_computers(),
            rex: self.setup.has_rex_hosts(),
        };
        extend_context_disabled_tools(&mut start.disabled_tools, &reaches);
    }

    /// What the agent of `session`, which starts in `folders`, knows of its projects. One that has
    /// none is told how to work then, except a sidecar, which works on its main session's behalf.
    fn projects_known(&self, session: &SessionId, folders: &[PathBuf], is_sidecar: bool) -> Projects {
        let now = self.projects_in(folders);
        let told = self.store().told_projects(session, None).unwrap_or_else(|why| {
            crate::host_log!("could not read which projects the agent of {} knows of: {why:#}", session.0);
            None
        });
        let without = if is_sidecar { String::new() } else { self.setup.told_without_project() };
        Projects { told: told.unwrap_or_else(|| now.clone()), now, without }
    }
}

/// What there is for a session's tools to reach; those with nothing to are kept from its agent.
#[derive(Default)]
struct Reaches {
    /// A repository of its own on a forge.
    github: bool,
    /// Code hosts connected here, whether or not it has a repository.
    forges: bool,
    computers: bool,
    rex: bool,
}

/// Adds `tools` to those `disabled`, each once.
fn disable(disabled: &mut Vec<String>, tools: &[impl AsRef<str>]) {
    for name in tools.iter().map(AsRef::as_ref) {
        if !disabled.iter().any(|existing| existing == name) {
            disabled.push(name.to_owned());
        }
    }
}

fn extend_context_disabled_tools(disabled: &mut Vec<String>, has: &Reaches) {
    if !has.github {
        disable(disabled, agent::GITHUB_TOOLS);
    }
    if !has.forges {
        disable(disabled, agent::FORGE_TOOLS);
    }
    if !has.computers {
        disable(disabled, agent::REMOTE_JOB_TOOLS);
    }
    if !has.rex {
        disable(disabled, agent::REX_TOOLS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_disables_github_forge_remote_job_and_rex_tools_only_when_unavailable() {
        let mut none = Vec::new();
        extend_context_disabled_tools(&mut none, &Reaches::default());
        let (forge, rex) = (crate::agent::FORGE_TOOLS, crate::agent::REX_TOOLS);
        for &tool in crate::agent::GITHUB_TOOLS.iter().chain(crate::agent::REMOTE_JOB_TOOLS).chain(forge).chain(rex) {
            assert!(none.iter().any(|name| name == tool), "expected {tool} disabled: {none:?}");
        }

        let mut github_only = Vec::new();
        extend_context_disabled_tools(&mut github_only, &Reaches { github: true, ..Reaches::default() });
        for &tool in crate::agent::GITHUB_TOOLS {
            assert!(!github_only.iter().any(|name| name == tool), "did not expect {tool} disabled");
        }
        for &tool in crate::agent::REMOTE_JOB_TOOLS.iter().chain(crate::agent::REX_TOOLS) {
            assert!(github_only.iter().any(|name| name == tool), "expected {tool} disabled");
        }

        // A general session has no repository, and still reads the code hosts connected here.
        let mut forges_only = Vec::new();
        extend_context_disabled_tools(&mut forges_only, &Reaches { forges: true, ..Reaches::default() });
        assert!(!forges_only.iter().any(|name| name == "forge"), "{forges_only:?}");
        for &tool in crate::agent::GITHUB_TOOLS {
            assert!(forges_only.iter().any(|name| name == tool), "expected {tool} disabled");
        }

        let mut rex_only = Vec::new();
        extend_context_disabled_tools(&mut rex_only, &Reaches { rex: true, ..Reaches::default() });
        for &tool in crate::agent::REX_TOOLS {
            assert!(!rex_only.iter().any(|name| name == tool), "did not expect {tool} disabled");
        }
        for &tool in crate::agent::GITHUB_TOOLS.iter().chain(crate::agent::REMOTE_JOB_TOOLS) {
            assert!(rex_only.iter().any(|name| name == tool), "expected {tool} disabled");
        }

        let mut all = vec!["draw".to_owned()];
        extend_context_disabled_tools(&mut all, &Reaches { github: true, forges: true, computers: true, rex: true });
        assert_eq!(all, vec!["draw"]);

        let mut dup = vec!["link_github_item".to_owned(), "run_on_computer".to_owned(), "message_rex".to_owned()];
        extend_context_disabled_tools(&mut dup, &Reaches::default());
        assert_eq!(dup.iter().filter(|name| name.as_str() == "link_github_item").count(), 1);
        assert_eq!(dup.iter().filter(|name| name.as_str() == "run_on_computer").count(), 1);
        assert_eq!(dup.iter().filter(|name| name.as_str() == "message_rex").count(), 1);
    }
}
