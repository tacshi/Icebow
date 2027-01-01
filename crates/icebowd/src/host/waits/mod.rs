//! What an agent waits for before its work on this computer can go on: something another session
//! holds, or the person to unlock the computer. Each says how things stand in words for the agent,
//! and lets it go before its tool call gives up.

mod claims;
mod unlocks;

pub(super) use self::{claims::Claims, unlocks::Unlocks};
