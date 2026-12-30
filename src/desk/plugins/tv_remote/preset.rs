//! Default keybinding preset contributed by the `tv-remote` plugin.

use icebow_tv_remote::{RemoteButton, RemoteTrigger};
use nsh_core::platform::Os;

use crate::keybindings::{ActionId, Binding, PluginPresetSpec};

use super::TV_REMOTE_PRESET_KEY;

pub(crate) const TV_REMOTE_PRESET_SPEC: PluginPresetSpec = PluginPresetSpec {
    key: TV_REMOTE_PRESET_KEY,
    name: "TV Remote",
    about: "D-pad, OK, Back, Channel \u{b1}, and number keys for 6\u{2013}12 button TV remotes.",
    couch_mode: true,
    defaults: default_tv_remote_for_os,
};

fn tap(button: RemoteButton) -> Binding {
    Binding::plugin(RemoteTrigger::tap(button).canonical())
}

fn double(button: RemoteButton) -> Binding {
    Binding::plugin(RemoteTrigger::double_tap(button).canonical())
}

fn hold(button: RemoteButton) -> Binding {
    Binding::plugin(RemoteTrigger::hold(button).canonical())
}

pub(crate) fn default_tv_remote_for_os(action: ActionId, os: Os) -> Vec<Binding> {
    let remote = default_tv_remote(action);
    if !remote.is_empty() {
        return remote;
    }
    // Keep modified desktop shortcuts (⌘/Ctrl/Alt combos) on actions without a remote trigger,
    // while omitting bare single-letter keys so remote rows stay uncluttered.
    action
        .default_keyboard(os)
        .into_iter()
        .filter(|binding| {
            binding
                .keystroke(os)
                .is_some_and(|stroke| stroke.modifiers.cmd || stroke.modifiers.ctrl || stroke.modifiers.alt)
        })
        .collect()
}

fn default_tv_remote(action: ActionId) -> Vec<Binding> {
    let k = Binding::key;
    match action {
        ActionId::CardPrimary => vec![tap(RemoteButton::Ok), k("enter"), k("space")],
        ActionId::CardSecondary => vec![hold(RemoteButton::Ok), k("f2"), k("0")],
        ActionId::CardReject => vec![tap(RemoteButton::Back), k("escape"), k("backspace")],
        ActionId::CardRejectAlways => vec![hold(RemoteButton::Back)],
        ActionId::CardInspect => vec![tap(RemoteButton::Menu), k("f4"), k("i")],
        ActionId::CardChoice1 => vec![k("1")],
        ActionId::CardChoice2 => vec![k("2")],
        ActionId::CardChoice3 => vec![k("3")],
        ActionId::CardChoice4 => vec![k("4")],
        ActionId::CardChoice5 => vec![k("5")],
        ActionId::CardPrevPage => vec![tap(RemoteButton::Left), k("left")],
        ActionId::CardNextPage => vec![tap(RemoteButton::Right), k("right")],
        ActionId::CardNextCard => vec![k("f3")],
        ActionId::SessionNextWaiting => Vec::new(),
        ActionId::SessionPrev => vec![tap(RemoteButton::VolUp), k("pageup")],
        ActionId::SessionNext => vec![tap(RemoteButton::VolDown), k("pagedown")],
        ActionId::SessionNew => vec![double(RemoteButton::Home)],
        ActionId::SessionSettle => vec![hold(RemoteButton::Back)],
        ActionId::SessionPr => vec![tap(RemoteButton::Tv)],
        ActionId::SessionTodos => vec![tap(RemoteButton::Left), k("left")],
        ActionId::NavGlance => vec![tap(RemoteButton::Home), k("f1"), k("home")],
        ActionId::NavBack => vec![tap(RemoteButton::Back), k("escape"), k("backspace")],
        ActionId::NavDismiss => vec![tap(RemoteButton::Back), k("escape"), k("backspace")],
        ActionId::NavPaletteSessions => vec![tap(RemoteButton::Menu)],
        ActionId::NavPaletteCommands => vec![double(RemoteButton::Menu)],
        ActionId::NavGuide => vec![hold(RemoteButton::Menu)],
        ActionId::NavCycleMode => vec![hold(RemoteButton::Home)],
        ActionId::NavStageMode => vec![hold(RemoteButton::Tv)],
        ActionId::FeedScrollUp => vec![tap(RemoteButton::Up), k("up")],
        ActionId::FeedScrollDown => vec![tap(RemoteButton::Down), k("down")],
        ActionId::ComposerAcceptPrediction => vec![tap(RemoteButton::Right), k("right")],
        ActionId::ComposerSendPrediction => vec![double(RemoteButton::Right)],
        ActionId::ComposerSend => vec![tap(RemoteButton::Ok), k("enter")],
        ActionId::ComposerSendTo => vec![hold(RemoteButton::Ok)],
        ActionId::ComposerStop => vec![tap(RemoteButton::Power)],
        ActionId::ComposerTalk => vec![tap(RemoteButton::Mic)],
        ActionId::StageToggleFull => vec![double(RemoteButton::Tv)],
        _ => Vec::new(),
    }
}
