//! What a person does to a session's repositories themselves, asked of the host and heard back.

use icebow_proto::{Call, Checkout, GitAct, SessionId};

use nsh_core::prelude::*;

use crate::host::Host;
use crate::i18n::tr;

/// What is known of a session's repositories, and what is being done to one.
#[derive(Clone, Copy)]
pub(in crate::host) struct GitActs {
    /// Whether the host takes them from the person.
    can: Signal<bool>,
    /// How the repositories of the session last looked at stood.
    checkouts: Signal<Option<(SessionId, Vec<Checkout>)>>,
    /// The session one of whose repositories something is being done to.
    acting: Signal<Option<SessionId>>,
    /// How many times something was done, so that what shows their files looks at them again.
    done: Signal<u64>,
}

impl GitActs {
    pub(in crate::host) fn new() -> Self {
        Self { can: signal(false), checkouts: signal(None), acting: signal(None), done: signal(0) }
    }

    pub(in crate::host) fn hear_can(&self, can: bool) {
        self.can.set(can);
    }

    /// Nothing asked before the host went away will be answered.
    pub(in crate::host) fn let_go(&self) {
        self.acting.set(None);
    }

    /// Clears all cached repository checkouts and capability flags on host unpair.
    pub(in crate::host) fn forget(&self) {
        self.can.set(false);
        self.checkouts.set(None);
        self.acting.set(None);
        self.done.set(0);
    }
}

impl Host {
    /// Whether the person can commit, push and discard here without the agent.
    pub(crate) fn can_act_on_git(&self) -> bool {
        self.git.can.get()
    }

    /// Asks how the repositories `session` works in stand.
    pub(crate) fn look_at_git(&self, session: &SessionId) {
        self.ask(Call::GitStatus { session: session.clone() });
    }

    /// How the repositories of `session` stood when last looked at.
    pub(crate) fn checkouts(&self, session: &SessionId) -> Vec<Checkout> {
        self.git.checkouts.with(|known| match known {
            Some((of, checkouts)) if of == session => checkouts.clone(),
            _ => Vec::new(),
        })
    }

    /// Whether something is being done to a repository here.
    pub(crate) fn acting_on_git(&self) -> bool {
        self.git.acting.with(Option::is_some)
    }

    pub(crate) fn act_on_git(&self, session: &SessionId, at: u32, act: GitAct) {
        self.git.acting.set(Some(session.clone()));
        if !self.ask(Call::GitAct { session: session.clone(), at, act }) {
            self.git.acting.set(None);
            self.say(tr("common.host_did_not_hear"));
        }
    }

    /// Changes each time something was done to a repository here.
    pub(crate) fn git_acts_done(&self) -> u64 {
        self.git.done.get()
    }

    pub(in crate::host) fn hear_checkouts(&self, session: SessionId, checkouts: Vec<Checkout>) {
        self.git.checkouts.set(Some((session, checkouts)));
    }

    pub(in crate::host) fn hear_git_acted(&self, session: SessionId, done: Result<Vec<Checkout>, String>) {
        self.git.acting.set(None);
        match done {
            Ok(checkouts) => self.hear_checkouts(session, checkouts),
            // It may have changed the repository all the same, as a commit whose push failed has.
            Err(why) => {
                self.look_at_git(&session);
                self.say(why);
            }
        }
        self.git.done.update(|done| *done += 1);
    }
}
