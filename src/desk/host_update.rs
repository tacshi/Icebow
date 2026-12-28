//! Keeping this computer's host at the version of the app. An update replaces both programs, and
//! the host that was running goes on from before it until it is started again.

use icebow_ground::off_thread;
use std::time::Duration;

use icebow_client::Link;
use icebow_proto::SessionState;
use nsh_core::prelude::*;

use super::{
    Desk,
    hosts::{Starting, stop_host_running},
};
use crate::host::Host;

/// How long a host is heard out before it counts as having nothing under way.
const SETTLES: Duration = Duration::from_secs(5);

/// Whether a host of version `host` is from before the app's, `app`.
fn behind(host: &str, app: &str) -> bool {
    !nsh_updater::version_at_least(host, app)
}

/// Whether nothing would be lost by starting `host` again: no agent works or waits for an answer,
/// and no terminal is open.
fn at_rest(host: &Host) -> bool {
    let working = |state| matches!(state, SessionState::Running | SessionState::Waiting);
    host.sessions_heard()
        && !host.with_sessions(|all| all.iter().any(|session| working(session.state)))
        && host.shells().count() == 0
        && host.shells().elsewhere().is_empty()
}

impl Desk {
    /// The version this computer's host still runs from before an update of Icebow, while it does.
    pub(crate) fn host_behind(&self) -> Option<String> {
        if self.daemon.get() == crate::LocalDaemon::Disabled {
            return None;
        }
        let build = self.own()?.settings()?.build;
        behind(&build, env!("CARGO_PKG_VERSION")).then_some(build)
    }

    /// Whether this computer's own host answers in a way this app cannot follow, so that starting
    /// it again, at the app's version, is the way on.
    pub(crate) fn host_astray(&self) -> bool {
        self.own().is_some_and(|own| matches!(own.link(), Link::Lost(_)))
            && self.daemon.get() != crate::LocalDaemon::Disabled
    }

    /// Stops this computer's host, with the sessions and terminals running in it, and starts the
    /// one that came with this app.
    pub(crate) fn replace_host(&self) {
        if matches!(self.starting.get_untracked(), Starting::Asked { .. }) || self.own().is_none() {
            return;
        }
        let desk = *self;
        let (home, daemon) = (self.home_override.get(), self.daemon.get());
        self.starting.set(Starting::replacing());
        self.owner.run(|| {
            drop(spawn(async move {
                off_thread(move || stop_host_running(home, daemon)).await;
                desk.start_host_attempt(0);
            }))
        });
    }

    /// Replaces a host left behind by an update once nothing runs in it. One that is busy is left
    /// alone: the person is told, and chooses when.
    pub(super) fn watch_host_version(self) {
        let tried = stored(false);
        let ready =
            move || self.host_behind().is_some() && self.own().is_some_and(|own| own.connected() && at_rest(&own));
        effect(move || {
            if !ready() || tried.get() {
                return;
            }
            self.owner.run(|| {
                drop(spawn(async move {
                    timer(SETTLES).await;
                    if untracked(ready) && !tried.replace(true) {
                        log::info!("starting this computer's host again at the version of the app");
                        self.replace_host();
                    }
                }))
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_host_older_than_the_app_is_behind() {
        assert!(behind("0.1.0", "0.2.0"));
        assert!(!behind("0.2.0", "0.2.0"));
        assert!(!behind("0.3.0", "0.2.0"));
    }
}
