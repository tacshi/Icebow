//! What a person does to a session's repositories themselves, from the app rather than through the
//! agent, and how those repositories stand.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{Checkout, GitAct, GitHubKind, GitHubLink, SessionId};

use crate::{
    files::{
        self,
        forge::{ForgeProvider, ForgeRegistry},
        github::NewPull,
    },
    host::shared::Shared,
    store::Kept,
};

pub(in crate::host) struct GitActs {
    shared: Arc<Shared>,
    forge: Arc<ForgeRegistry>,
}

impl GitActs {
    pub(in crate::host) fn new(shared: Arc<Shared>, forge: Arc<ForgeRegistry>) -> Self {
        Self { shared, forge }
    }

    /// The repositories `session` works in, as they stand now.
    pub(in crate::host) async fn checkouts(&self, session: &SessionId) -> Result<Vec<Checkout>> {
        let places = self.repositories(session)?;
        let merged = self.shared.store().merged_pr_heads(session).unwrap_or_default();
        let (forge, mark) = (Arc::clone(&self.forge), session.0.clone());
        let look = move |place: Kept| {
            let has_forge = forge.detect_remote(&place.path).is_some();
            let to = files::destination(&place.path);
            // Read before `work`: a commit made between the two then still shows as one to push,
            // rather than as nothing left to do while its push is under way.
            let files = files::loose(&place.path).unwrap_or_default();
            Some(Checkout {
                at: place.position,
                name: place.name,
                branch: files::on_branch(&place.path),
                work: files::git_state(&place.path, has_forge, &merged)?,
                files,
                stashes: files::stashed(&place.path, &mark),
                opens_pulls: has_forge
                    && to.is_some_and(|to| to.remote == files::ORIGIN)
                    && forge.opens_pulls(&place.path),
            })
        };
        Ok(tokio::task::spawn_blocking(move || places.into_iter().filter_map(look).collect()).await?)
    }

    pub(in crate::host) fn folder(&self, session: &SessionId, at: u32) -> Result<PathBuf> {
        let mut places = self.repositories(session)?.into_iter();
        let place = places.find(|place| place.position == at);
        Ok(place.context("That folder is no longer one of the session's.")?.path)
    }

    /// Does `act` in `folder`, and gives the pull request it opened, if it did.
    pub(in crate::host) async fn act(
        &self,
        session: &SessionId,
        folder: &Path,
        act: GitAct,
    ) -> Result<Option<GitHubLink>> {
        match act {
            GitAct::Commit { message, push } => {
                files::commit(folder, &message).await?;
                if push {
                    files::push(folder).await.map_err(|why| why.context("It is committed, but not pushed"))?;
                }
            }
            GitAct::Push => files::push(folder).await?,
            GitAct::OpenPull { title, body, draft } => {
                return self.open_pull(folder, title, body, draft).await.map(Some);
            }
            GitAct::Discard { paths } => {
                let at = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
                let name = format!("refs/icebow/turns/{}/discarded/{at}", session.0);
                let scratch = self.shared.home().join("tmp");
                files::aside(folder, move |folder| files::discard(&scratch, folder, &paths, &name)).await?;
            }
            GitAct::Stash => {
                let mark = session.0.clone();
                files::aside(folder, move |folder| files::stash(folder, &mark)).await?;
            }
            GitAct::Unstash => {
                let mark = session.0.clone();
                files::aside(folder, move |folder| files::unstash(folder, &mark)).await?;
            }
        }
        Ok(None)
    }

    async fn open_pull(&self, folder: &Path, title: String, body: String, draft: bool) -> Result<GitHubLink> {
        let title = title.trim().to_owned();
        if title.is_empty() {
            bail!("Give the pull request a title first.")
        }
        // All that can keep it from being opened is found before anything is pushed.
        let forge = Arc::clone(&self.forge);
        let (remote, base, head) = files::aside(folder, move |folder| {
            let remote = forge.detect_remote(folder);
            let remote = remote.context("Icebow does not know the place this repository is pushed to.")?;
            if !forge.opens_pulls(folder) {
                bail!("Icebow cannot open pull requests there itself. Ask the agent to.")
            }
            let base = files::trunk(folder).context("This repository does not say which branch is its main one.")?;
            let to = files::destination(folder);
            let to = to.context("No branch is checked out here. Put the work on a branch of its own first.")?;
            if to.branch == base {
                bail!("This is on {base}. Put the work on a branch of its own first.")
            }
            if to.remote != files::ORIGIN {
                bail!("This branch is pushed to {}, so its pull request is opened from there.", to.remote)
            }
            Ok((remote, base, to.branch))
        })
        .await?;
        files::push(folder).await?;
        let new = NewPull { title: title.clone(), body, head, base, draft };
        let opened = self.forge.create_pull(folder, &new).await;
        let opened = opened.map_err(|why| why.context("The branch is pushed, but no pull request was opened"))?;
        Ok(GitHubLink {
            forge: remote.kind,
            forge_host: if remote.kind.is_github() { String::new() } else { remote.host },
            kind: GitHubKind::PullRequest,
            number: opened.number,
            title,
            url: opened.url,
            state: "open".to_owned(),
            repo: remote.repo,
            head_sha: None,
            draft,
        })
    }

    fn repositories(&self, session: &SessionId) -> Result<Vec<Kept>> {
        let places = self.shared.store().places(session)?;
        Ok(places.into_iter().filter(|place| files::is_repository(&place.path)).collect())
    }
}
