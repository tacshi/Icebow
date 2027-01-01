//! What the host answers: to the apps and agents that call it, each subject in a file of its own, and to
//! the plugins it runs.

mod bridge;
mod computer;
mod devices;
mod files;
mod forges;
mod plugins;
mod rex;
mod sessions;

use std::ops::ControlFlow;

use anyhow::{Result, bail};
use icebow_proto::{Call, ConsultSidecar, DeviceId, SessionId};
use serde_json::Value;

use crate::host::{Host, Screen};

#[cfg(test)]
pub(super) use bridge::open_plugins;
pub(super) use bridge::open_plugins_with_bridge;
pub(crate) use bridge::wrap_untrusted_plugin_output;

fn own_screen(screen: Screen, what: &str) -> Result<()> {
    if screen == Screen::Elsewhere {
        bail!("{what} on the host's own screen.")
    }
    Ok(())
}

/// Answers with what a subject has to say to a call, unless it gives the call back as not its own.
macro_rules! unless_answered {
    ($asked:expr) => {
        match $asked.await? {
            ControlFlow::Break(answer) => return Ok(answer),
            ControlFlow::Continue(call) => call,
        }
    };
}

/// Who asks.
#[derive(Clone, Copy)]
struct By<'a> {
    from: Option<&'a DeviceId>,
    screen: Screen,
    agent_peer: bool,
}

impl Host {
    pub(crate) async fn answer_team_on(
        &self,
        call: Call,
        from: Option<&DeviceId>,
        agent_peer: bool,
        ui_client: bool,
    ) -> Result<Value> {
        self.sessions.answer_team_call(call, self.home(), from, agent_peer, ui_client).await
    }

    pub(crate) async fn past(&self, asking: SessionId, look: icebow_proto::PastLook) -> Result<Value> {
        self.results.past(asking, look).await
    }

    pub(crate) async fn consult_on(
        &self,
        req: ConsultSidecar,
        from: Option<&DeviceId>,
        screen: Screen,
        agent_peer: bool,
    ) -> Result<Value> {
        if let Some(ref parent) = req.session {
            self.reject_if_sidecar(parent, "consult")?;
        }
        let answer = self.sessions.consult_sidecar_async(&req, screen, agent_peer).await?;
        // From a blank message box, the session it is beside is new.
        let beside = answer["sidecar_invoked"]["parent"].as_str().map(|id| SessionId(id.to_owned()));
        if let Some(session) = beside.or(req.session).filter(|_| !agent_peer) {
            self.wrote_from(session, from);
        }
        Ok(answer)
    }

    pub(crate) fn is_own_or_paired_computer(&self, screen: Screen, from: Option<&DeviceId>) -> bool {
        screen == Screen::Own
            || from.is_some_and(|device| crate::vouch::computer_screened_by(self.home(), device).is_some())
    }

    fn require_own_or_paired_computer(&self, screen: Screen, from: Option<&DeviceId>, what: &str) -> Result<()> {
        if !self.is_own_or_paired_computer(screen, from) {
            bail!("{what} only from this computer\u{2019}s own screen or a paired computer.");
        }
        Ok(())
    }

    pub(crate) async fn answer_on(&self, call: Call, from: Option<&DeviceId>, screen: Screen) -> Result<Value> {
        self.answer_on_with_origin(call, from, screen, false).await
    }

    pub(crate) async fn answer_on_with_origin(
        &self,
        call: Call,
        from: Option<&DeviceId>,
        screen: Screen,
        agent_peer: bool,
    ) -> Result<Value> {
        let by = By { from, screen, agent_peer };
        let call = unless_answered!(self.of_sessions(call, by));
        let call = unless_answered!(self.of_files(call, by));
        let call = unless_answered!(self.of_plugins(call, by));
        let call = unless_answered!(self.of_forges(call, by));
        let call = unless_answered!(self.of_rex(call, by));
        let call = unless_answered!(self.of_computer(call, by));
        unless_answered!(self.of_devices(call, by));
        bail!("The host's own connection answers that, not the host.")
    }
}
