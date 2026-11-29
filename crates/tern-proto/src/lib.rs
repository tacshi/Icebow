//! Wire types and ids shared by Tern's daemon and app (`docs/protocol.md`). No I/O.
//!
//! Within one protocol version, messages and fields are only added, and a peer ignores what it
//! does not know. So every type here reads JSON with unknown fields in it.

mod base64;
mod control;
mod errand;
mod frame;
mod hello;
mod id;
mod session;
mod settings;

pub use base64::Bytes;
pub use control::{Answer, Brought, Call, Frame, Item};
pub use errand::{Computer, Errand, ErrandState};
pub use frame::{FrameError, MAX_FRAME, Reader, encode};
pub use hello::{Hello, agree};
pub use id::{DeviceId, HostId, ProjectId, Seq, SessionId};
pub use session::{
    Changes, Choice, ChoiceKind, Chosen, Device, Event, Handed, Held, Opener, Project, Request, SessionState,
    SessionSummary,
};
pub use settings::{
    AGENT_AUTO, AGENT_CUSTOM, AgentCommand, AgentOffer, AgentOption, HandedFile, HostSettings, OptionChoice,
};

/// The link's protocol name. A change an old peer cannot survive raises the number.
pub const PROTOCOL: &str = "tern/2";
