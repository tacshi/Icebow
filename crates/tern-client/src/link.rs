//! What a device hears from its connection to a host.

use tern_proto::{Computer, Device, DeviceId, HandedFile, HostId, HostSettings, Opener, Project, WorkId, WorkSummary};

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

/// One line of a Work's timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub text: String,
    pub by: By,
    /// The words of the Work the person pointed at when they said this, if any.
    pub about: Option<String>,
}

/// Whose line it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    /// Something the agent did.
    Agent,
    /// Something the agent said on its way, before it went on working. It may be Markdown.
    AgentSaid,
    /// Something the person said to continue the Work.
    Person,
}

/// What a device hears from its connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Update {
    Link(Link),
    /// What the host calls itself: its machine's name, as it said when it was last reached.
    Host(String),
    /// The host's Works, newest activity first.
    Works(Vec<WorkSummary>),
    /// The host's projects, in the order they were added.
    Projects(Vec<Project>),
    /// A watched Work's steps so far.
    Steps {
        work: WorkId,
        steps: Vec<Step>,
    },
    /// What a watched Work's agent said when its last turn ended, in full. It may be Markdown.
    Message {
        work: WorkId,
        text: String,
    },
    /// What this device sent became this Work. It is watched from here on.
    Started(WorkId),
    /// Where the host serves a Work's Changes, as this device asked: an address for a web view.
    /// With it, where else they can be opened on the host's own screen, and which of those a
    /// person chose last.
    Opened {
        work: WorkId,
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
    /// installing is ready).
    Settings(HostSettings),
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
    /// The other computers the host is paired with, which its agents can ask to do work, as
    /// this device asked or changed.
    Computers(Vec<Computer>),
    /// The files that were attached in a Work, and what each one's address begins with
    /// (`address`, `save`).
    Attached {
        work: WorkId,
        from: String,
        files: Vec<HandedFile>,
    },
    /// The files a Work handed over, and what each one's address begins with (`save`).
    Files {
        work: WorkId,
        from: String,
        files: Vec<HandedFile>,
    },
}
