//! Pairing with a host by a code a person gave: what a device does for its first host, and
//! `join` for each more. What comes of it is said in words a person can read.

use std::path::PathBuf;

use tern_link::{Given, PairError};
use tern_proto::HostId;

/// What a person gave, if it is a pairing code; or why it is none.
pub(crate) fn given(code: &str) -> Result<Given, String> {
    Given::parse(code).map_err(|why| why.to_string())
}

/// Pairs by `given`, as `name`, keeping each host it would pair with where `place` says, or
/// passing it over, and why (`tern_link::pair`). The folder of the host that took the device
/// comes back. It waits for the host, so it is called off the thread that draws.
pub(crate) fn pair(
    given: &Given,
    name: &str,
    place: impl Fn(&HostId) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    tern_link::pair(given, name, place).map_err(|why| said(&why))
}

/// Why a pairing came to nothing, in words a person can read.
fn said(why: &PairError) -> String {
    match why {
        PairError::NoneNearby => {
            "No computer on this network is showing a pairing code. Check that this device is on the same Wi\u{2011}Fi."
                .to_owned()
        }
        PairError::NotAllowed => "Tern may not look for computers on this network. Allow it in Settings, under \
                                   Privacy & Security, then Local Network, and try again."
            .to_owned(),
        PairError::PassedOver(why) => why.clone(),
        PairError::Unreachable => {
            "The computer that made that code did not answer from here. It may be asleep, or stopped.".to_owned()
        }
        PairError::NothingOffered => "That computer is not showing a code now. Make a new one there.".to_owned(),
        PairError::NotFromHere => {
            "Those digits work on the computer\u{2019}s own network. From elsewhere, use its long code.".to_owned()
        }
        PairError::Wrong { left: 0 } => {
            "That is not the code, and it was the last try. Make a new code on the computer.".to_owned()
        }
        PairError::Wrong { left: 1 } => "That is not the code the computer shows. 1 try left.".to_owned(),
        PairError::Wrong { left } => format!("That is not the code the computer shows. {left} tries left."),
        PairError::Device(why) => format!("This device could not pair: {why}."),
    }
}
