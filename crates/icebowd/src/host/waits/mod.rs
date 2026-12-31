//! What an agent waits for before its work on this computer can go on: something another session
//! holds, or the person to unlock the computer. Each says how things stand in words for the agent,
//! and lets it go before its tool call gives up.

mod claims;
mod unlocks;

use std::time::Duration;

pub(super) use self::{claims::Claims, unlocks::Unlocks};

const USUAL: u64 = 50;
const LONGEST: u64 = 600;

/// How long an agent that asked to wait `seconds` does: the usual while where it named none.
fn at_most(seconds: u64) -> Duration {
    Duration::from_secs(if seconds == 0 { USUAL } else { seconds.min(LONGEST) })
}
