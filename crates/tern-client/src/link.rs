//! What a device hears from its connection to a host.

use tern_proto::{
    Computer, Device, DeviceId, HandedFile, HostId, HostSettings, Opener, Permissions, Project, SessionId,
    SessionSummary,
};

/// Whether the host can be reached.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Connected,
    /// Nothing answers where the host should be.
    NoHost,
    /// This device has not paired with a host: it needs a pairing code from one.
    Unpaired,
    /// The host this device paired with does not answer where it was last reached.
    Unreachable,
    /// The connection to the host ended, or this device could not open its own end of one.
    /// Why, in words a person can read.
    Lost(String),
}

/// One line of a session's timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub text: String,
    pub by: By,
    /// The words of the session the person pointed at when they said this, if any.
    pub about: Option<String>,
    /// The other session whose agent said this, in a person's words, when an agent did.
    pub from: Option<String>,
}

/// Whose line it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// Something the agent did.
    Agent,
    /// Something the agent said on its way, before it went on working. It may be Markdown.
    AgentSaid,
    /// Something the person said to continue the session.
    Person,
}

/// What a device hears from its connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    Link(Link),
    /// What the host calls itself: its machine's name, as it said when it was last reached.
    Host(String),
    /// The host's sessions, newest activity first.
    Sessions(Vec<SessionSummary>),
    /// The host's projects, in the order they were added.
    Projects(Vec<Project>),
    /// A watched session's steps so far.
    Steps {
        session: SessionId,
        steps: Vec<Step>,
    },
    /// What a watched session's agent said when a turn ended, in full. It may be Markdown.
    /// `turn` is that turn's place in the session, from 1, or 0 from a host that did not say.
    Message {
        session: SessionId,
        text: String,
        turn: u64,
    },
    /// What a watched session's agent is saying now, so far, as it writes. Not kept: the next
    /// steps or message of the session have the whole of it.
    Saying {
        session: SessionId,
        text: String,
    },
    /// What this device sent became this session. It is watched from here on.
    Started(SessionId),
    /// And what became of it there, where the host said: the turn it began, or what it is held
    /// as until the turn that runs there ends. Heard just after `Started`.
    Sent {
        session: SessionId,
        turn: Option<u64>,
        held: Option<String>,
    },
    /// Where the host serves a session's Changes, as this device asked: an address for a web view.
    /// With it, where else they can be opened on the host's own screen, and which of those a
    /// person chose last.
    Opened {
        session: SessionId,
        url: String,
        openers: Vec<Opener>,
        opener: Option<String>,
    },
    /// The host would not do what this device asked. Why, in words a person can read.
    Refused(String),
    /// The devices the host trusts, and which are connected now.
    Devices(Vec<Device>),
    /// A pairing the host offers, as this device asked, to give a new device once: the eight
    /// digits, for one on the host's network, and the long code, for a computer anywhere.
    Invited(tern_link::Invitation),
    /// The relays the host will be reached through from its next start, as this device chose.
    Relays(String),
    /// What the host says of itself and what its owner chose for it, as this device asked or
    /// changed, or as the host said unasked when they changed by themselves (an agent it was
    /// installing is ready). Boxed: they are far larger than any other update, and every
    /// update is as large as the largest.
    Settings(Box<HostSettings>),
    /// What the host's system allows the agents on it, as this device asked.
    Permissions(Permissions),
    /// Who the host is on the link and where it can be reached now, as its own screen asked.
    Reach {
        host: HostId,
        reach: Vec<String>,
        name: Option<String>,
    },
    /// The host this device brought its own host to has taken it: `screen` is who that host's
    /// own screen will be when it dials here, and `name` what that host calls itself.
    Joined {
        screen: DeviceId,
        name: Option<String>,
    },
    /// The folders in one of the host's folders, or the places to begin from, as this device
    /// asked, to pick one to add as a project.
    Folders(tern_proto::FolderListing),
    /// The other computers the host is paired with, which its agents can ask to do work, as
    /// this device asked or changed.
    Computers(Vec<Computer>),
    /// The files that were attached in a session, and what each one's address begins with
    /// (`address`, `save`).
    Attached {
        session: SessionId,
        from: String,
        files: Vec<HandedFile>,
    },
    /// The files a session handed over, and what each one's address begins with (`save`).
    Files {
        session: SessionId,
        from: String,
        files: Vec<HandedFile>,
    },
}
