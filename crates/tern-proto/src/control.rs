//! The control stream after `hello`: what a device asks, what the host answers, and what the host
//! tells it unasked (`docs/protocol.md`).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Bytes, Chosen, DeviceId, Event, Hello, HostId, HostSettings, ProjectId, Seq, SessionId};

/// One frame on the control stream, either way.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
pub enum Frame {
    /// The first frame each way.
    Hello(Hello),
    /// A device asks for something.
    Req {
        id: u64,
        #[serde(flatten)]
        call: Call,
    },
    /// The host's answer to the `req` with the same id.
    Res {
        id: u64,
        #[serde(flatten)]
        answer: Answer,
    },
    /// Something changed in the sessions list (the `shell` subscription).
    Event(Event),
    /// Something was added to a session a device is watching.
    Item {
        session: SessionId,
        seq: Seq,
        #[serde(flatten)]
        item: Item,
    },
    /// What the agent of a session a device is watching is saying now, so far, as it writes:
    /// the whole of it each time, a few times a second. It is not kept, and has no place in
    /// the timeline: the `note` or `message` item with all of it follows, and replaces it.
    Saying { session: SessionId, text: String },
    /// The host's settings changed by themselves, as they now stand: an agent finished
    /// installing, or the host heard of a newer version of one. What a device changes itself
    /// comes back in the answer instead.
    Settings(HostSettings),
    /// Where the host can be reached from anywhere now, as it tells a device that pairs: said
    /// once to a device on the link, a moment after its hello, for it to keep and dial there
    /// next time. It may have paired before the host moved, went onto a tailnet or chose
    /// another relay.
    Reach { reach: Vec<String> },
    /// The host is ending the connection, and why, in words a person can act on.
    Bye { reason: String },
}

/// What a device can ask for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params")]
pub enum Call {
    /// The sessions list from now on. With the last place the device heard, the host may skip the
    /// snapshot; with none, or one it cannot continue from, it sends everything.
    #[serde(rename = "shell.subscribe")]
    Subscribe { cursor: Option<Seq> },
    /// One session's items after `cursor`, then as they are added.
    #[serde(rename = "sessions.watch")]
    Watch { session: SessionId, cursor: Option<Seq> },
    /// Starts a session with what the person said, in the projects named. With `session`, it continues
    /// that session in the projects it already has; while a turn of that session runs, what was said
    /// is held, and sent once the turn ends (`held` on its summary).
    #[serde(rename = "sessions.send")]
    Send(Saying),
    /// Chooses one of its agent's own options for one session alone, from its next turn on:
    /// `value` is one the agent offers, or empty to go back to what the host's owner chose.
    #[serde(rename = "sessions.option")]
    Prefer { session: SessionId, option: String, value: String },
    /// Takes back something said to a session that is held, waiting to be sent, by its id.
    #[serde(rename = "sessions.withdraw")]
    Withdraw { session: SessionId, held: String },
    /// Sends the first thing held for a session now: for a session that was stopped, or whose host
    /// stopped, with something still held. A session still running sends it itself when its turn
    /// ends.
    #[serde(rename = "sessions.release")]
    Release { session: SessionId },
    /// The files that were attached to what was said in a session, and where the host serves
    /// them.
    #[serde(rename = "results.attached")]
    Attached { session: SessionId },
    /// What this host would tell an agent of one of its sessions that a person points at: the
    /// request it began with, and a few lines about it. For a device to carry to another host.
    #[serde(rename = "sessions.describe")]
    Describe { session: SessionId },
    /// A part of a file a device sends ahead, to attach to what is said next. The first part
    /// has no `id` and names the file; the answer's `id` goes with every later part. `at` is
    /// how much of the file the host already has, and `data` the next bytes of it.
    /// The answer says where the file now is on the host, for `sessions.send`.
    #[serde(rename = "files.put")]
    Attach {
        #[serde(default)]
        id: Option<String>,
        name: String,
        at: u64,
        data: Bytes,
    },
    /// A person has looked at an ended session and left it, or settled it from the list.
    #[serde(rename = "sessions.settle")]
    Settle { session: SessionId },
    /// Puts an ended session away, out of the list, or with `archived` false brings it back.
    /// It is kept on the host either way. Any device may.
    #[serde(rename = "sessions.archive")]
    Archive { session: SessionId, archived: bool },
    /// A person answers what a session's agent asked to be allowed, with one of its choices.
    #[serde(rename = "requests.answer")]
    Choose { session: SessionId, request: String, choice: String },
    /// Where the host serves a session's Changes, for a web view to show.
    #[serde(rename = "results.open")]
    Open { session: SessionId },
    /// Opens what a session changed somewhere else on the host's own screen: `opener` is one the
    /// host offered in its answer to `results.open`. The host remembers the choice. An editor
    /// the host starts itself; the browser is the device's own to open, with the address it has.
    #[serde(rename = "results.openIn")]
    OpenIn { session: SessionId, opener: String },
    /// Stops a running session.
    #[serde(rename = "sessions.stop")]
    Stop { session: SessionId },
    /// Adds a folder that already exists on the host as a project. Nothing in it is touched.
    #[serde(rename = "projects.add")]
    AddProject { path: String },
    /// Forgets a project. Its folder is left as it is.
    #[serde(rename = "projects.remove")]
    RemoveProject { project: ProjectId },
    /// The folders in `path` on the host, for a device to pick one to add as a project: with no
    /// path, the places to begin from (`FolderListing`). Any device may ask: that is how a phone
    /// adds a folder of its computer's.
    #[serde(rename = "folders.list")]
    Folders {
        #[serde(default)]
        path: Option<String>,
    },
    /// Makes a pairing code: what a new device is given, once, to be trusted by this host. It
    /// works once and for five minutes. Only the host's own screen may ask.
    #[serde(rename = "devices.invite")]
    Invite {},
    /// The devices this host trusts, and which are connected now.
    #[serde(rename = "devices.list")]
    Devices {},
    /// Chooses the relays the host is reached through across networks: `public`, `off`, or a
    /// relay's address. Used when the host next starts. Only the host's own screen may ask.
    #[serde(rename = "host.relays")]
    SetRelays { relays: String },
    /// Stops trusting a device: it is disconnected and must pair again to come back. Only the
    /// host's own screen may ask.
    #[serde(rename = "devices.remove")]
    RemoveDevice { device: DeviceId },
    /// Gives a device the name its owner knows it by, in place of the one it said for itself
    /// when it paired: a phone can say only what kind of phone it is. An empty name gives the
    /// device's own back. Only the host's own screen may ask.
    #[serde(rename = "devices.name")]
    NameDevice { device: DeviceId, name: String },
    /// Trusts a device by its key, with no code: for a device whose key the host's owner has
    /// from somewhere they trust already, which is the other computer of a pair (`hosts.join`).
    /// Only the host's own screen may ask.
    #[serde(rename = "devices.trust")]
    Trust { device: DeviceId, name: String },
    /// What the host says of itself and what its owner chose for it: its name, its agents, its
    /// relays (`HostSettings`). Any device may ask.
    #[serde(rename = "host.settings")]
    Settings {},
    /// Changes one of them: `name`, `agent`, `command` or `relays`. Only the host's own screen
    /// may ask.
    #[serde(rename = "host.set")]
    Set { key: String, value: String },
    /// Installs the host's own copy of one of the agents it knows, by its id, or updates the
    /// copy to the newest version. It answers at once with the settings, the agent among them
    /// installing, and the host sends them again (`settings`) once it is done. Only the
    /// host's own screen may ask.
    #[serde(rename = "agents.install")]
    InstallAgent { agent: String },
    /// Finds out now which of the agents the host installed have newer versions, and updates
    /// those. It answers at once with the settings, `updating` among them, and the host sends
    /// them again (`settings`) once it is done. Only the host's own screen may ask.
    #[serde(rename = "agents.update")]
    UpdateAgents {},
    /// What the host's system allows the agents on it, as it stands now (`Permissions`): see
    /// the screen, use the mouse and keyboard, open every folder. It changes in the system's own
    /// settings, so a screen that shows it asks again while it does. Any device may ask.
    #[serde(rename = "permissions.list")]
    Permissions {},
    /// Asks the host's system for one of those, by its id: the system's own question, or its
    /// settings opened where it is allowed, on the host's own screen. The answer is how they
    /// stand then. Only the host's own screen may ask.
    #[serde(rename = "permissions.ask")]
    Allow { permission: String },
    /// Who the host is on the link and where it can be reached now: what a pairing code says,
    /// without the secret. Only the host's own screen may ask.
    #[serde(rename = "host.reach")]
    Reach {},
    /// The device asking is the screen of a host of its own, `host`, reached at `reach` and
    /// called `name`: this host's own screen is to see that one's sessions too. The answer is who
    /// this host's own screen will be to that host, for it to trust.
    #[serde(rename = "hosts.join")]
    Join { host: HostId, reach: Vec<String>, name: String },
    /// The files a session handed over, and where the host serves them.
    #[serde(rename = "results.files")]
    Files { session: SessionId },
    /// The other computers this host is paired with, which its agents can ask to do work
    /// (`Computer`). Any device may ask.
    #[serde(rename = "hosts.list")]
    Computers {},
    /// The device asking, which this host trusts, is to be trusted by `host` too, one of the
    /// computers this host is paired with: a device paired with one of a person's computers sees
    /// them all. `device` is who it will be there, by a key of its own for that computer, and
    /// `name` what it calls itself. This host vouches for it there (`devices.vouch`) and answers
    /// `{introduced}` once that computer has taken it. Refused from a host's own screen, which
    /// sees its computers already.
    #[serde(rename = "hosts.introduce")]
    Introduce { host: HostId, device: DeviceId, name: String },
    /// Asked by the screen of a computer this host is paired with: trusts `device`, called
    /// `name`, which that computer trusts as `of`. Refused from anyone else, and for a device
    /// this host's owner removed after it was vouched for.
    #[serde(rename = "devices.vouch")]
    Vouch { device: DeviceId, name: String, of: DeviceId },
    /// Asked by the screen of a computer this host is paired with: that computer no longer
    /// trusts its device `of`, so this host no longer trusts the device it vouched for as `of`.
    #[serde(rename = "devices.disown")]
    Disown { of: DeviceId },
    /// Whether this host's agents may ask the computer `host` with no word to the person
    /// first. Only the host's own screen may ask.
    #[serde(rename = "hosts.unasked")]
    Unasked { host: HostId, unasked: bool },
    /// The agent of `session`, in a turn of it, asks for `text` to be done in a session of
    /// `computer` (one of the computers this host is paired with, by its name or its id, or
    /// this one when empty): a new session, in `folders` (one or several, by their paths
    /// there, the first its working folder) with `agent` where they are named, or the session
    /// `to`, which it goes on with. That is an errand. The person is asked first,
    /// unless they said that computer may be asked unasked. The answer is the errand as it
    /// stands when it is over, or after `wait` seconds if it is not over by then. Only the
    /// host's own screen may ask: Tern's own tools for an agent do, from the machine the host
    /// is on.
    #[serde(rename = "errands.ask")]
    Errand {
        session: SessionId,
        #[serde(default)]
        computer: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to: Option<SessionId>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        folders: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent: Option<String>,
        #[serde(default)]
        wait: u64,
    },
    /// What a host's agents are told of the computers they can do work on: this one and each it
    /// is paired with, as each says of itself now (`Described`). Only the host's own screen may
    /// ask: Tern's own tools for an agent do.
    #[serde(rename = "errands.computers")]
    Survey {},
    /// An errand as it stands when it is over, or after `wait` seconds if it is not over by
    /// then. Only the host's own screen may ask.
    #[serde(rename = "errands.wait")]
    AwaitErrand {
        errand: String,
        #[serde(default)]
        wait: u64,
    },
}

/// Something said to a host, to start a session or to continue one (`sessions.send`), and what
/// goes along with it. All but `text` may be left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saying {
    pub text: String,
    /// The projects a new session runs in, by their ids.
    #[serde(default)]
    pub projects: Vec<ProjectId>,
    /// The session it continues, if it continues one.
    #[serde(default)]
    pub session: Option<SessionId>,
    /// Words the session showed that this is about, as the person selected them.
    #[serde(default)]
    pub about: Option<String>,
    /// Files that go with it, each by its whole path on the host: one sent ahead with
    /// `files.put`, or, from the host's own screen, any file or folder on that machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// Other sessions of this host the person points at: the agent is told of each.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentions: Vec<SessionId>,
    /// Sessions of other hosts the person points at, as the device was told of each by the
    /// host that has it (`sessions.describe`): the agent is told of these too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub brought: Vec<Brought>,
    /// What is chosen for this session alone among its agent's own options, from this turn
    /// on: each in place of what the host's owner chose for every session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chosen: Vec<Chosen>,
    /// The agent a new session is to have, by its id or its name (`host.settings` lists
    /// them): one installed on the host. With none, the one its owner chose for every session.
    /// The session keeps it for all its turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Folders on the host a new session runs in, by their whole paths, after `projects`: each
    /// that is not a project becomes one, as `projects.add` would make it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    /// The session whose agent says this, when an agent does and not a person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Asker>,
}

/// Another session whose agent says something to a host (`Saying::from`): what the agent told
/// is told of it, so that it knows who asked and how to answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asker {
    /// Its id, on the computer it is on.
    pub session: SessionId,
    /// The request it began with.
    pub title: String,
    /// What the computer it is on is called.
    pub on: String,
    /// How many agents passed the work along before it reached that session's turn, since a
    /// person last said something: 0 when a person started that turn. A host refuses work
    /// passed along too often, so that agents cannot keep each other busy without end.
    #[serde(default)]
    pub hops: u32,
}

/// A session of another host that a person points at, as a device carries it to this one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Brought {
    /// The request the session began with.
    pub title: String,
    /// What the computer it is on is called.
    pub on: String,
    /// What that computer's host said of it (`sessions.describe`).
    pub text: String,
}

/// How a request went.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Ok(Value),
    /// Why not, in words a person can read.
    Error(String),
}

/// One entry in a session's timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "item", rename_all = "snake_case")]
pub enum Item {
    /// One thing the agent did, in a sentence.
    Step { text: String },
    /// What the person said to continue the session, and the words of the session it was about, if
    /// they pointed at any. `from` is the other session whose agent said it, in a person's
    /// words ("“Fix the tax totals” on The studio PC"), when an agent did and not the person.
    Said {
        text: String,
        #[serde(default)]
        about: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<String>,
    },
    /// What the agent said when its turn ended, in full. It may be Markdown. `turn` is that
    /// turn's place in the session, from 1.
    Message {
        text: String,
        #[serde(default)]
        turn: u64,
    },
    /// What the agent said on its way, before it went on working. It may be Markdown.
    Note { text: String },
    /// A kind of item this build does not know. It is skipped.
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn wire(frame: &Frame) -> Value {
        serde_json::to_value(frame).unwrap()
    }

    #[test]
    fn a_request_reads_as_the_protocol_document_shows_it() {
        let call = Call::Send(Saying {
            text: "Fix the test".into(),
            projects: vec![ProjectId("p2".into())],
            ..Saying::default()
        });
        let frame = Frame::Req { id: 7, call };
        let params = json!({ "text": "Fix the test", "projects": ["p2"], "session": null, "about": null });
        let json = json!({ "frame": "req", "id": 7, "method": "sessions.send", "params": params });
        assert_eq!(wire(&frame), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn an_answer_is_ok_or_an_error() {
        let ok = Frame::Res { id: 7, answer: Answer::Ok(json!({ "session": "w1" })) };
        assert_eq!(wire(&ok), json!({ "frame": "res", "id": 7, "ok": { "session": "w1" } }));
        let error: Frame =
            serde_json::from_value(json!({ "frame": "res", "id": 8, "error": "no such session" })).unwrap();
        assert_eq!(error, Frame::Res { id: 8, answer: Answer::Error("no such session".into()) });
    }

    #[test]
    fn events_and_items_carry_their_place() {
        let gone = Frame::Event(Event::Gone { seq: Seq(4), id: SessionId("w1".into()) });
        assert_eq!(wire(&gone), json!({ "frame": "event", "kind": "gone", "seq": 4, "id": "w1" }));
        let step =
            Frame::Item { session: SessionId("w1".into()), seq: Seq(2), item: Item::Step { text: "Reading".into() } };
        let json = json!({ "frame": "item", "session": "w1", "seq": 2, "item": "step", "text": "Reading" });
        assert_eq!(wire(&step), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), step);
    }

    #[test]
    fn an_item_of_a_kind_added_later_is_skipped_not_refused() {
        let later = json!({ "frame": "item", "session": "w1", "seq": 3, "item": "terminal_mark", "at": 12 });
        let Frame::Item { item, .. } = serde_json::from_value::<Frame>(later).unwrap() else { panic!("an item") };
        assert_eq!(item, Item::Unknown);
    }

    #[test]
    fn asking_for_a_permission_names_it() {
        let frame = Frame::Req { id: 9, call: Call::Allow { permission: "screen".into() } };
        let json =
            json!({ "frame": "req", "id": 9, "method": "permissions.ask", "params": { "permission": "screen" } });
        assert_eq!(wire(&frame), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn a_hello_is_a_frame_like_any_other() {
        let hello = Frame::Hello(Hello::ours("0.1.0"));
        assert_eq!(wire(&hello)["frame"], "hello");
        assert_eq!(serde_json::from_value::<Frame>(wire(&hello)).unwrap(), hello);
    }

    #[test]
    fn settings_the_host_sends_unasked_are_the_settings_beside_the_frame() {
        let settings = HostSettings { name: "The studio Mac".into(), agent: "auto".into(), ..HostSettings::default() };
        let frame = Frame::Settings(settings);
        let json = wire(&frame);
        assert_eq!(
            (&json["frame"], &json["name"], &json["agent"]),
            (&json!("settings"), &json!("The studio Mac"), &json!("auto"))
        );
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }

    #[test]
    fn where_a_host_is_now_is_a_frame_of_its_own() {
        let frame = Frame::Reach { reach: vec!["192.168.1.20:4433".into(), "100.77.132.90:4433".into()] };
        let json = json!({ "frame": "reach", "reach": ["192.168.1.20:4433", "100.77.132.90:4433"] });
        assert_eq!(wire(&frame), json);
        assert_eq!(serde_json::from_value::<Frame>(json).unwrap(), frame);
    }
}
