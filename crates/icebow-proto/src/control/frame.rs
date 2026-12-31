//! What crosses the link between an app and a host, one frame at a time: requests and their answers, and
//! what the host tells by itself.

use serde::{Deserialize, Serialize};

use super::{Answer, AppAct, Call, Item, is_zero, items::is_false};
use crate::{
    device::{HostActivity, PasswordAsk, Simulator},
    id::{Seq, SessionId},
    plugin::PluginHapticCommand,
    rex::{RexListSnapshot, RexPaneSnapshot},
    session::Event,
    settings::HostSettings,
    stage::{
        canvas::{Canvas, CanvasScope},
        preview::PreviewCommand,
    },
    terminal::{Shell, TerminalId},
    wire::{Bytes, Hello},
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "frame", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Frame {
    Hello(Hello),
    Req {
        id: u64,
        #[serde(flatten)]
        call: Call,
    },
    Res {
        id: u64,
        #[serde(flatten)]
        answer: Answer,
    },
    Event(Event),
    /// Contiguous UTF-8 pieces of one serialized frame that is not an answer, published only when
    /// complete. For a peer without `Feature::FrameParts` it is always an event.
    EventPart {
        text: String,
        last: bool,
    },
    ResponsePart {
        text: String,
        last: bool,
    },
    Replay {
        session: SessionId,
        finished: bool,
    },
    Item {
        session: SessionId,
        seq: Seq,
        #[serde(default, skip_serializing_if = "is_zero")]
        at: u64,
        #[serde(flatten)]
        item: Item,
    },
    Saying {
        session: SessionId,
        text: String,
    },
    Busy {
        session: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        text: Option<String>,
        /// Unix timestamp (ms) when it began to be busy with `text`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        since_ms: Option<u64>,
    },
    Settings(Box<HostSettings>),
    Reach {
        reach: Vec<String>,
    },
    Asking {
        asking: bool,
        #[serde(default, skip_serializing_if = "is_false")]
        at_computer: bool,
        /// The dialog that waits for the password, told as soon as it is seen: `asking` waits to
        /// be sure that the dialog stays.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        password: Option<PasswordAsk>,
    },
    Activity(HostActivity),
    Output {
        terminal: TerminalId,
        data: Bytes,
        #[serde(default, skip_serializing_if = "is_false")]
        fresh: bool,
    },
    /// Text a program in the terminal copied (OSC 52), for the clipboard of the device that typed
    /// into the terminal last, or opened it.
    Copied {
        terminal: TerminalId,
        text: String,
    },
    Terminals {
        terminals: Vec<Shell>,
    },
    Simulators {
        simulators: Vec<Simulator>,
    },
    Canvas {
        canvas: Box<Canvas>,
    },
    CanvasRemoved {
        scope: CanvasScope,
        producer: String,
        id: String,
    },
    PreviewCommand {
        request_id: String,
        session: SessionId,
        command: PreviewCommand,
    },
    /// Asks this one app to do something with its own settings, and to say so in `Call::AppAnswer`.
    App {
        request: String,
        act: AppAct,
    },
    /// Live Rex sessions/blocks snapshot pushed when any client creates, closes, or renames
    /// a Rex session or pane.
    RexList(Box<RexListSnapshot>),
    /// Live terminal output & OSC 7501 metadata pushed for a watched Rex pane.
    RexPane(Box<RexPaneSnapshot>),
    /// Live binary stream chunk (`rex.data.terminal.v1` snapshot + raw PTY bytes, or VT fallback)
    /// pushed for a watched Rex pane.
    RexOutput {
        host_id: String,
        session_id: String,
        block_id: String,
        data: Bytes,
        #[serde(default, skip_serializing_if = "is_false")]
        fresh: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nonce: Option<u64>,
    },
    /// Stream or snapshot error pushed when `Call::RexWatch` cannot connect to or read a watched
    /// Rex pane.
    RexError {
        host_id: String,
        session_id: String,
        block_id: String,
        error: String,
    },
    /// A team as it is now, pushed when its members, their states or its tasks change.
    Team(Box<crate::TeamSnapshot>),
    /// Incremental shared board message pushed immediately when any member or the user posts.
    BoardPost {
        root: SessionId,
        post: crate::BoardPost,
    },
    /// Live haptic command emitted by an authorized plugin (`"inject": ["haptics"]`).
    PluginHaptic(PluginHapticCommand),
    /// Live notice command emitted by an authorized plugin (`"inject": ["notices"]`).
    PluginNotice(crate::PluginNoticeCommand),
    /// Has this one app play a plugin's sound, or stop it (`"inject": ["audio"]`).
    PluginAudio(crate::PluginAudioCommand),
    /// Tells this one app what a plugin's recognizer made of its `dictation` (`Call::StartSpeech`).
    Speech {
        dictation: String,
        #[serde(flatten)]
        news: crate::SpeechNews,
    },
    Bye {
        reason: String,
    },
}
