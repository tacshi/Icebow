//! The copy a session leaves on the computer it moved from: how it was then, for coming back to be
//! quick, and clearing it once it was kept long enough.

use std::{path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Result, bail};
use icebow_proto::{SessionId, SessionMove};
use serde::{Deserialize, Serialize};

use super::aside;
use crate::{
    files::{self, carry::Carried},
    host::sessions::{Sessions, recover::now_ms},
};

/// How often it is looked for copies that were kept long enough.
const CLEARS: Duration = Duration::from_secs(60 * 60);

/// How a session was here as it left, for when it comes back or its copy is cleared.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct LeftAs {
    pub places: Vec<LeftPlace>,
    /// The messages that waited to be sent and went along.
    #[serde(default)]
    pub held: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct LeftPlace {
    pub path: PathBuf,
    pub carried: Carried,
}

impl Sessions {
    pub(super) fn left_as(&self, session: &SessionId) -> LeftAs {
        let kept = self.store().left_as(session).ok().flatten();
        kept.and_then(|kept| serde_json::from_str(&kept).ok()).unwrap_or_default()
    }

    pub(super) fn clear_copies_in_time(self: &Arc<Self>) {
        let host = Arc::downgrade(self);
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move {
            while let Some(host) = host.upgrade() {
                host.clear_copies().await;
                drop(host);
                tokio::time::sleep(CLEARS).await;
            }
        });
    }

    /// Clears the copies of sessions that left long enough ago, unless something changed in one since.
    async fn clear_copies(self: &Arc<Self>) {
        let now = now_ms();
        let moves = self.store().moves().unwrap_or_default();
        let over = |moved: &SessionMove| moved.kept_until_ms().is_some_and(|until| until <= now);
        // One whose team is still to hear where it went is what that is kept with.
        let copies: Vec<SessionId> = moves
            .into_iter()
            .filter(|(_, moved, asked)| over(moved) && asked.is_none())
            .map(|(session, ..)| session)
            .collect();
        for session in copies {
            if let Err(why) = self.clear_copy(&session).await {
                crate::host_log!("the copy of {} stays: {why:#}", session.0);
            }
        }
    }

    async fn clear_copy(self: &Arc<Self>, session: &SessionId) -> Result<()> {
        let left = self.left_as(session);
        let (host, of) = (Arc::clone(self), session.clone());
        let cleared = tokio::task::spawn_blocking(move || -> Result<bool> {
            let _guard = host.worktrees.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            let scratch = aside(host.shared.home(), "out", &of);
            let mut cleared = true;
            for worktree in host.store().worktrees(&of)? {
                let place = left.places.iter().find(|place| place.path == worktree.at);
                cleared &= match place {
                    Some(place) => worktree.remove_left(&scratch, &of.0, &place.carried)?,
                    None => !worktree.at.is_dir(),
                };
                if cleared {
                    files::prune_turn_refs(&worktree.origin, &of.0);
                }
            }
            let _ = std::fs::remove_dir_all(&scratch);
            Ok(cleared)
        })
        .await??;
        if !cleared {
            bail!("its files changed after it left")
        }
        self.store().archive_copy(session)?;
        self.clear_archived(vec![session.clone()]).await?;
        Ok(())
    }
}
