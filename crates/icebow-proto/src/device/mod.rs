mod audio;
mod claim;
mod permission;
mod screen;
mod simulator;
mod speech;
mod web;

pub use audio::{AudioKind, AudioPace, AudioPlay, AudioState, MAX_AUDIO_BYTES, PluginAudioCommand};
pub use claim::{ClaimedDevice, claimed_devices, format_claim_with_simulators, format_device_claim};
pub use permission::{Permission, PermissionStep, Permissions};
pub use screen::{
    Area, ClipboardContent, Display, Edge, HostActivity, Key, KeyModifiers, MouseButton, PasswordAsk, Picture,
    PointerPhase, Prompt,
};
pub use simulator::{Simulator, SimulatorButton, SimulatorId, SimulatorPicture, Spot, System, Touch};
pub use speech::{PluginRecognizer, RecognizerState, SPEECH_RATE, SpeechNews};
pub use web::WebDoor;
