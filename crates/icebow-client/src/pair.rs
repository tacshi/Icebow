use std::path::PathBuf;

use icebow_link::{Given, PairError};
use icebow_proto::HostId;

pub(crate) fn given(code: &str) -> Result<Given, String> {
    Given::parse(code).map_err(|why| why.to_string())
}

pub(crate) fn pair(
    given: &Given,
    name: &str,
    place: impl Fn(&HostId) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    icebow_link::pair(given, name, place).map_err(|why| said(&why))
}

pub(crate) fn said(why: &PairError) -> String {
    match why {
        PairError::NoneNearby => {
            "No computer on this network is showing a pairing code. Check that this device is on the same Wi\u{2011}Fi."
                .to_owned()
        }
        PairError::NotAllowed => "Icebow may not look for computers on this network. Allow it in Settings, under \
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
