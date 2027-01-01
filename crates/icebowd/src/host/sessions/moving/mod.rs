//! Sessions that move between the person's computers. The one a session is on packs up its
//! conversation, commits, files and memory, and sends them (`leaving`); the other sets them up beside
//! what it has (`arriving`), and only once all of it stands there does the first let go, and keeps a
//! copy for a while (`copies`). Until then nothing here has changed, so a move that fails or is called
//! off leaves the session where it was. Whether a session can be gone on with here is kept with it in
//! the store, for the rest of the host to ask. A member of a team stays one, which the computer the
//! team is led from hears (`team`).

mod arriving;
mod copies;
mod leaving;
mod list;
mod team;

use std::{path::PathBuf, sync::Arc};

use anyhow::Result;
use icebow_proto::{HostId, Item, MoveAct, SessionId, SessionMove, SessionState};
use serde_json::Value;

use super::Sessions;
use crate::host::shared::{Change, OneEach};

/// The moves this computer is part of.
#[derive(Default)]
pub(super) struct Moves {
    leaving: leaving::Leaving,
    /// What comes for a session is set up, and gone on with or cleared, one at a time.
    arriving: OneEach,
}

/// What the agent is asked when the turn that was stopped for the move goes on.
const GO_ON: &str = "Go on where you stopped, carrying out the person's last request.";

/// The folder of what is packed for `session`, or came for it.
fn aside(home: &std::path::Path, way: &str, session: &SessionId) -> PathBuf {
    home.join("moving").join(format!("{way}-{}", session.0))
}

impl Sessions {
    /// Goes on with the moves a restart of this computer's Icebow came between, and clears the copies
    /// of the ones before once they were kept long enough.
    pub(super) fn start_moves(self: &Arc<Self>) {
        self.go_on_with_moves();
        self.clear_copies_in_time();
    }

    /// Does what a person asks about moving `session` from here.
    pub(in crate::host) async fn move_session(self: &Arc<Self>, session: &SessionId, act: MoveAct) -> Result<Value> {
        match act {
            MoveAct::Look => Ok(serde_json::to_value(self.look_at_move(session).await?)?),
            MoveAct::Begin { to, agent, now, left_out } => {
                self.begin_move(session, to, agent, now, left_out).await.map(|()| Value::Null)
            }
            MoveAct::Cancel => self.cancel_move(session).map(|()| Value::Null),
        }
    }

    fn tell_move(&self, session: &SessionId, moved: &SessionMove) -> Result<()> {
        let event = self.store().set_move(session, moved)?;
        self.tell(Change::Shell(event));
        Ok(())
    }

    /// Goes on with the turn of `session` that was stopped for a move, `told` of that when it is
    /// somewhere else now, and of what the person said while it ran that may wait for an answer yet. A
    /// turn that cannot go on is over, as one that failed.
    fn go_on_by_itself(self: &Arc<Self>, session: &SessionId, moment: &str, told: Option<&str>) {
        if let Err(why) = self.turn_goes_on(session, moment, told) {
            self.does_not_go_on(session, &format!("{why:#}"));
        }
    }

    fn turn_goes_on(self: &Arc<Self>, session: &SessionId, moment: &str, told: Option<&str>) -> Result<()> {
        let hops = self.store().hops(session)?;
        let (unanswered, files) = self.unanswered_user_steers(session)?.unzip();
        let moment = Item::Step { text: moment.to_owned(), moment: true, detail: None };
        self.again(session, moment, hops, None, false)?;
        let unanswered = unanswered.map(|said| {
            format!(
                "While that turn ran, the person sent the following message(s) that may not have been answered \
                 yet (oldest first):\n\n{said}\n\nAddress these message(s) first if you have not already."
            )
        });
        let asked: Vec<&str> = told.into_iter().chain(unanswered.as_deref()).chain([GO_ON]).collect();
        self.ask(session, &asked.join("\n\n"), files.unwrap_or_default(), None, None, None)
    }

    /// Has a turn that was stopped for a move, and is not gone on with because of `why`, be over: as it
    /// was stopped, or begun again as it may be by then. Its team hears of it as of any that failed.
    fn does_not_go_on(&self, session: &SessionId, why: &str) {
        let why = format!("Could not go on by itself: {why}");
        crate::host_log!("{}: {why}", session.0);
        let as_stopped = self.store().fails_to_go_on(session, &why);
        let over = match as_stopped {
            Ok(Some(failed)) => {
                self.tell(Change::Shell(failed));
                self.moment(session, &why);
                Ok(())
            }
            Ok(None) => self.asking.end(session, SessionState::Stopped, &why).map(drop),
            Err(why) => Err(why),
        };
        if let Err(why) = over {
            crate::host_log!("{} could not say so: {why:#}", session.0);
        }
    }

    /// The person's name for this computer.
    fn own_name(&self) -> String {
        crate::host::shared::Settings::host_name(&self.shared).unwrap_or_else(|| "this computer".to_owned())
    }

    /// The person's name for the paired computer `host`.
    fn name_of(&self, host: &HostId) -> Option<String> {
        icebow_link::host_name(&icebow_link::other(self.shared.home(), host)).filter(|name| !name.trim().is_empty())
    }
}
