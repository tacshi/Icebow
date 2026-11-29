//! Things asked of a host and answered, one after another, on a connection of its own that is
//! kept no longer: what a tool does that shows nothing and follows nothing, and how a device
//! sends a file ahead of what it says.

use std::{
    io::Read,
    path::{Path, PathBuf},
};

use serde_json::Value;
use tern_link::DialError;
use tern_proto::{Answer, Bytes, Call, Frame, Hello, Reader, SessionId, agree, encode};

use crate::client::{Host, VERSIONS, next};

/// How much of a file crosses in one part: well inside the largest frame, once it is text.
const PART: usize = 256 * 1024;

/// A connection on which each thing asked is answered before the next is asked.
struct Asking {
    line: tern_link::Line,
    reader: Reader,
    asked: u64,
}

impl Asking {
    /// Reaches `host` and greets it. `Err` is why not, in words a person can read.
    fn open(host: &Host) -> Result<Self, String> {
        let gone = |_| "The connection to the host was lost.".to_owned();
        let mut line = match host {
            Host::Here(home) => tern_link::reach_locally(home)
                .map_err(|_| "Tern\u{2019}s host is not running on this computer.".to_owned())?,
            Host::Linked { home, .. } => tern_link::dial(home).map_err(|why| match why {
                DialError::Unpaired => "This device is not paired with that computer.".to_owned(),
                DialError::Device(why) => format!("This device could not start: {why}."),
                _ => "That computer did not answer. It may be asleep, or on another network.".to_owned(),
            })?,
        };
        let ours = Hello::ours(env!("CARGO_PKG_VERSION"));
        let hello = serde_json::to_value(Frame::Hello(ours.clone())).map_err(|why| why.to_string())?;
        line.write.write_all(&encode(&hello)).map_err(gone)?;
        let mut reader = Reader::default();
        match next(&mut *line.read, &mut reader)? {
            Frame::Hello(theirs) if agree(&ours, &theirs).is_some() => Ok(Self { line, reader, asked: 0 }),
            Frame::Bye { reason } => Err(reason),
            _ => Err(VERSIONS.into()),
        }
    }

    /// Asks for one thing and waits for its answer, for as long as the host takes over it.
    fn ask(&mut self, call: Call) -> Result<Value, String> {
        self.asked += 1;
        let asked = serde_json::to_value(Frame::Req { id: self.asked, call }).map_err(|why| why.to_string())?;
        let gone = |_| "The connection to the host was lost.".to_owned();
        self.line.write.write_all(&encode(&asked)).map_err(gone)?;
        loop {
            match next(&mut *self.line.read, &mut self.reader)? {
                Frame::Res { id, answer } if id == self.asked => {
                    return match answer {
                        Answer::Ok(value) => Ok(value),
                        Answer::Error(why) => Err(why),
                    };
                }
                Frame::Bye { reason } => return Err(reason),
                _ => {}
            }
        }
    }
}

/// Asks the host on this machine whose folder is `home` for one thing, as its own screen
/// would, and waits for the answer for as long as the host takes over it. `Err` is why not,
/// in words a person can read.
pub fn ask_once(home: &Path, call: Call) -> Result<Value, String> {
    ask(&Host::Here(home.to_path_buf()), call)
}

/// Asks `host` for one thing, on a connection of its own that is kept no longer, and waits for
/// the answer for as long as the host takes over it. It waits on the host, so it is called off
/// the thread that draws. `Err` is why not, in words a person can read.
pub fn ask(host: &Host, call: Call) -> Result<Value, String> {
    Asking::open(host)?.ask(call)
}

/// What `host` would tell an agent of one of its sessions that a person points at
/// (`sessions.describe`): the request it began with, and a few lines about it, for the device to
/// carry to another host. It waits on the host, so it is called off the thread that draws.
pub fn describe(host: &Host, session: &SessionId) -> Result<(String, String), String> {
    let said = Asking::open(host)?.ask(Call::Describe { session: session.clone() })?;
    match (said["title"].as_str(), said["told"].as_str()) {
        (Some(title), Some(told)) => Ok((title.to_owned(), told.to_owned())),
        _ => Err("That computer did not say what the session is.".to_owned()),
    }
}

/// Sends `files` of this device to `host`, ahead of what the device says next, a part at a
/// time (`files.put`): where each now is on the host, for `sessions.send` to name. It waits on
/// the host, so it is called off the thread that draws. `Err` is why a file did not arrive.
pub fn attach(host: &Host, files: &[PathBuf]) -> Result<Vec<String>, String> {
    let mut asking = Asking::open(host)?;
    let mut sent = Vec::new();
    for file in files {
        let name = file.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let unread = |_| format!("{name} could not be read to attach it.");
        if file.is_dir() {
            return Err(format!("{name} is a folder. A folder is attached only on the computer it is on."));
        }
        let mut from = std::fs::File::open(file).map_err(unread)?;
        let (mut id, mut at, mut part) = (None::<String>, 0_u64, vec![0_u8; PART]);
        let mut put = None::<String>;
        loop {
            let read = from.read(&mut part).map_err(unread)?;
            // A file with nothing in it is still sent: one part, empty.
            if read == 0 && id.is_some() {
                break;
            }
            let call = Call::Attach { id: id.clone(), name: name.clone(), at, data: Bytes(part[..read].to_vec()) };
            let answer = asking.ask(call)?;
            at += read as u64;
            id = answer["id"].as_str().map(str::to_owned);
            put = answer["path"].as_str().map(str::to_owned);
            if id.is_none() || read < PART {
                break;
            }
        }
        sent.push(put.ok_or_else(|| "The host did not say where it put the file.".to_owned())?);
    }
    Ok(sent)
}
