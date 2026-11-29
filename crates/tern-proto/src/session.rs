//! A session as the `shell` subscription carries it: one summary per session.

use serde::{Deserialize, Serialize};

use crate::id::{DeviceId, ProjectId, Seq, SessionId};

/// Where a session stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    /// The agent is working.
    Running,
    /// The agent needs an answer from a person.
    Waiting,
    Done,
    /// A person stopped it, or it could not go on.
    Stopped,
}

/// Something a session's agent asks to be allowed before it goes on. The choices are the agent's
/// own, passed through as it gave them: Tern adds none and renames none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Unique among its session's requests.
    pub id: String,
    /// What is asked, in a sentence.
    pub title: String,
    /// What would run or change, as the agent names it: a command, or a file it would edit.
    #[serde(default)]
    pub what: Option<String>,
    pub choices: Vec<Choice>,
}

/// One answer an agent offers to its own request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    /// The agent's words for it.
    pub name: String,
    pub kind: ChoiceKind,
}

/// What a choice does, where the agent says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChoiceKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
    /// A kind this build does not know.
    #[serde(other)]
    Other,
}

/// What was chosen for one session alone among its agent's own options (`AgentOption`): the
/// option by its id, and the value it is to be at for this session's turns, in place of what its
/// host's owner chose for every session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub id: String,
    pub value: String,
}

/// What the sessions list shows of one session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: SessionId,
    /// The request, as the person wrote it.
    pub title: String,
    /// The names of the projects it runs in, in the order chosen.
    #[serde(default)]
    pub projects: Vec<String>,
    pub state: SessionState,
    /// One sentence a person can read.
    pub says: String,
    /// When it last changed, in milliseconds since 1970.
    #[serde(default)]
    pub updated_ms: u64,
    /// It has ended, and a person has looked at it and left: it folds away in the inbox.
    #[serde(default)]
    pub settled: bool,
    /// What its agent guessed the person would say next, in their words, when its last turn
    /// ended: a request they could send as it is. A device may offer it; nothing sends it.
    #[serde(default)]
    pub next: Option<String>,
    /// What its agent is waiting to be allowed, while it waits. Any device may answer; the
    /// first answer is the answer.
    #[serde(default)]
    pub request: Option<Request>,
    /// The files it changed, once a turn has changed any.
    #[serde(default)]
    pub changes: Option<Changes>,
    /// The files it handed over for a person to save, once it has handed any.
    #[serde(default)]
    pub handed: Option<Handed>,
    /// The files a person attached to what they said in it, once they have attached any.
    /// `results.attached` gives them all, and where the host serves them: a device shows a
    /// picture among them, whichever device attached it.
    #[serde(default)]
    pub attached: Option<Handed>,
    /// What was chosen for this session alone among its agent's own options.
    #[serde(default)]
    pub chosen: Vec<Chosen>,
    /// What a person said to it while a turn ran, waiting to be sent, in order: each starts a
    /// turn of its own once the one before has ended well. A session that was stopped, or whose
    /// host stopped, keeps them until it is sent something, or one is sent now
    /// (`sessions.release`).
    #[serde(default)]
    pub held: Vec<Held>,
    /// What a person calls the agent that took its latest turn: empty for the stand-in.
    #[serde(default)]
    pub agent: String,
    /// When its latest turn began, in milliseconds since 1970.
    #[serde(default)]
    pub since_ms: u64,
    /// How many turns it has had: its latest turn's place, from 1.
    #[serde(default)]
    pub turns: u64,
    /// It was put away: it is out of the list, kept on the host, and can be brought back. A
    /// session that goes on is back in the list.
    #[serde(default)]
    pub archived: bool,
}

/// Something said to a session while a turn ran, waiting to be sent: what the person wrote, and
/// what the session knows it by, to take it back.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub id: String,
    pub text: String,
}

/// The files a session handed over, as its list shows them: how many, how much, and the first by
/// name. `results.files` gives them all, and where the host serves them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Handed {
    pub files: u32,
    /// All of them together, in bytes.
    #[serde(default)]
    pub bytes: u64,
    /// The name of the first, which is the only one when there is one.
    #[serde(default)]
    pub name: String,
}

/// The files a session changed in its projects, as of its latest turn that changed any
/// (`docs/results.md`, "Changes"). The host serves them as a page: `results.open` gives the
/// page's address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    /// The turn, counted from 1.
    pub turn: u64,
    /// How many files that turn changed, added or removed.
    pub files: u32,
    /// The projects those files are in, in the session's order.
    #[serde(default)]
    pub projects: Vec<String>,
}

/// A device a host trusts: it paired once, with a code made on the host's own screen, and may
/// connect from then on (`docs/protocol.md`, "Pairing").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// Its own key on the link: who it is to the host.
    pub id: DeviceId,
    /// What it called itself when it paired.
    pub name: String,
    /// When it paired, in milliseconds since 1970.
    #[serde(default)]
    pub added_ms: u64,
    /// Whether it is connected now.
    #[serde(default)]
    pub here: bool,
}

/// Somewhere else a result can be opened, on the host's own screen: the person's browser, or an
/// editor found on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opener {
    /// What the host knows it by: `browser`, `code`, `zed`.
    pub id: String,
    /// What a person calls it.
    pub name: String,
}

/// A folder on the host that sessions may run in (`docs/projects.md`). It is worked in where it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    /// The folder's name, made unique on the host.
    pub name: String,
    /// Where it is on the host.
    pub path: String,
    /// Whether it is a Git repository.
    #[serde(default)]
    pub repository: bool,
}

/// What a host sends on the `shell` subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    /// Everything, sent when the host cannot continue from the device's cursor.
    Snapshot {
        seq: Seq,
        sessions: Vec<SessionSummary>,
        #[serde(default)]
        projects: Vec<Project>,
    },
    /// One session was added or changed. It is by far the largest thing an event carries, so it
    /// is kept apart from the event itself.
    Session { seq: Seq, session: Box<SessionSummary> },
    /// One session left the list.
    Gone { seq: Seq, id: SessionId },
    /// The host's projects changed: all of them, in the order they were added.
    Projects { seq: Seq, projects: Vec<Project> },
    /// The devices the host trusts changed, or one came or went: all of them. A device that
    /// has just connected asks for them (`devices.list`).
    Devices { seq: Seq, devices: Vec<Device> },
}

impl Event {
    /// Where this event sits in the subscription.
    pub fn seq(&self) -> Seq {
        match self {
            Event::Snapshot { seq, .. }
            | Event::Session { seq, .. }
            | Event::Gone { seq, .. }
            | Event::Projects { seq, .. }
            | Event::Devices { seq, .. } => *seq,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_reads_with_fields_it_does_not_know() {
        let wire = r#"{"id":"w1","title":"Fix the test","state":"waiting","says":"Waiting for you","later":1}"#;
        let session: SessionSummary = serde_json::from_str(wire).unwrap();
        assert_eq!(session.state, SessionState::Waiting);
        assert!(session.projects.is_empty());
    }

    #[test]
    fn an_event_says_what_kind_it_is() {
        let event = Event::Gone { seq: Seq(7), id: SessionId("w1".into()) };
        let wire = serde_json::to_string(&event).unwrap();
        assert_eq!(wire, r#"{"kind":"gone","seq":7,"id":"w1"}"#);
        assert_eq!(serde_json::from_str::<Event>(&wire).unwrap().seq(), Seq(7));
    }
}
