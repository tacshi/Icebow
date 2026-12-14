//! Complete catalog of bindable actions, scopes, groups, and built-in presets (Default, Gamepad,
//! TV Remote).

use nsh_core::platform::Os;
use serde::{Deserialize, Serialize};

use super::binding::{Binding, PadButton, RemoteButton};

/// Settings UI grouping for bindable actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ActionGroup {
    Cards,
    Sessions,
    Composer,
    Stage,
}

impl ActionGroup {
    pub(crate) const ALL: [Self; 4] = [Self::Cards, Self::Sessions, Self::Composer, Self::Stage];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Self::Cards => "Card actions",
            Self::Sessions => "Sessions & navigation",
            Self::Composer => "Composer & voice",
            Self::Stage => "Right Stage & terminal",
        }
    }
}

/// Context scope in which an action is active. Two actions in non-overlapping scopes may
/// intentionally share a key or controller button (for example, `B` / `Esc` rejects an active
/// card or goes back when no card is active).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ActionScope {
    Global,
    Session,
    Card,
    Stage,
    Terminal,
}

impl ActionScope {
    /// Whether two scopes overlap enough to warn about a binding conflict.
    pub(crate) fn conflicts_with(self, other: Self) -> bool {
        if self == other {
            return true;
        }
        matches!(
            (self, other),
            (Self::Global, Self::Session)
                | (Self::Session, Self::Global)
                | (Self::Stage, Self::Terminal)
                | (Self::Terminal, Self::Stage)
        )
    }
}

/// Built-in keybinding profiles tailored to desktop keyboards, game console controllers, and TV
/// remotes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Preset {
    #[default]
    Default,
    Gamepad,
    TvRemote,
}

impl Preset {
    pub(crate) const ALL: [Self; 3] = [Self::Default, Self::Gamepad, Self::TvRemote];

    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Gamepad => "gamepad",
            Self::TvRemote => "tv_remote",
        }
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.key() == key)
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Gamepad => "Gamepad",
            Self::TvRemote => "TV Remote",
        }
    }

    pub(crate) fn about(self) -> &'static str {
        match self {
            Self::Default => "Desktop keyboard shortcuts.",
            Self::Gamepad => "Controller-first bindings with couch mode enabled for hands-off coding.",
            Self::TvRemote => "D-pad, OK, Back, Channel \u{b1}, and number keys for 6\u{2013}12 button TV remotes.",
        }
    }

    pub(crate) fn default_couch_mode(self) -> bool {
        matches!(self, Self::Gamepad | Self::TvRemote)
    }
}

/// Every bindable button or shortcut action in Alton.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ActionId {
    // Card actions
    CardPrimary,
    CardSecondary,
    CardReject,
    CardRejectAlways,
    CardInspect,
    CardChoice1,
    CardChoice2,
    CardChoice3,
    CardChoice4,
    CardChoice5,
    CardPrevPage,
    CardNextPage,
    CardSkip,
    CardPrevCard,
    CardNextCard,

    // Sessions & navigation
    SessionNextWaiting,
    SessionNext,
    SessionPrev,
    SessionNew,
    SessionSearch,
    SessionSettle,
    SessionPin,
    SessionMute,
    SessionChanges,
    SessionFiles,
    SessionPr,
    NavGlance,
    NavSidebar,
    NavBack,
    NavForward,
    NavDismiss,
    NavPaletteCommands,
    NavPaletteSessions,
    NavSettings,
    NavGitHub,
    NavRex,
    NavRemoteHud,
    RemoteCycleMode,
    RemoteStageMode,
    FeedScrollUp,
    FeedScrollDown,

    // Composer & voice
    ComposerFocus,
    ComposerAcceptPrediction,
    ComposerSendPrediction,
    ComposerSend,
    ComposerStop,
    ComposerTalk,

    // Right Stage & terminal
    StageToggleTerminal,
    StageSplitTerminal,
    StageSplitTerminalDown,
    StageZoomTerminal,
    StageToggleFull,
    StageNextSurface,
    StagePrevSurface,
    StageToggleSplit,
    StageClose,
    TerminalNewTab,
    TerminalNextTab,
    TerminalPrevTab,
}

impl ActionId {
    pub(crate) const ALL: [Self; 59] = [
        // Card actions
        Self::CardPrimary,
        Self::CardSecondary,
        Self::CardReject,
        Self::CardRejectAlways,
        Self::CardInspect,
        Self::CardChoice1,
        Self::CardChoice2,
        Self::CardChoice3,
        Self::CardChoice4,
        Self::CardChoice5,
        Self::CardPrevPage,
        Self::CardNextPage,
        Self::CardSkip,
        Self::CardPrevCard,
        Self::CardNextCard,
        // Sessions & navigation
        Self::SessionNextWaiting,
        Self::SessionNext,
        Self::SessionPrev,
        Self::SessionNew,
        Self::SessionSearch,
        Self::SessionSettle,
        Self::SessionPin,
        Self::SessionMute,
        Self::SessionChanges,
        Self::SessionFiles,
        Self::SessionPr,
        Self::NavGlance,
        Self::NavSidebar,
        Self::NavBack,
        Self::NavForward,
        Self::NavDismiss,
        Self::NavPaletteCommands,
        Self::NavPaletteSessions,
        Self::NavSettings,
        Self::NavGitHub,
        Self::NavRex,
        Self::NavRemoteHud,
        Self::RemoteCycleMode,
        Self::RemoteStageMode,
        Self::FeedScrollUp,
        Self::FeedScrollDown,
        // Composer & voice
        Self::ComposerFocus,
        Self::ComposerAcceptPrediction,
        Self::ComposerSendPrediction,
        Self::ComposerSend,
        Self::ComposerStop,
        Self::ComposerTalk,
        // Right Stage & terminal
        Self::StageToggleTerminal,
        Self::StageSplitTerminal,
        Self::StageSplitTerminalDown,
        Self::StageZoomTerminal,
        Self::StageToggleFull,
        Self::StageNextSurface,
        Self::StagePrevSurface,
        Self::StageToggleSplit,
        Self::StageClose,
        Self::TerminalNewTab,
        Self::TerminalNextTab,
        Self::TerminalPrevTab,
    ];

    pub(crate) const fn card_choice(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::CardChoice1),
            1 => Some(Self::CardChoice2),
            2 => Some(Self::CardChoice3),
            3 => Some(Self::CardChoice4),
            4 => Some(Self::CardChoice5),
            _ => None,
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::CardPrimary => "card.primary",
            Self::CardSecondary => "card.secondary",
            Self::CardReject => "card.reject",
            Self::CardRejectAlways => "card.reject_always",
            Self::CardInspect => "card.inspect",
            Self::CardChoice1 => "card.choice_1",
            Self::CardChoice2 => "card.choice_2",
            Self::CardChoice3 => "card.choice_3",
            Self::CardChoice4 => "card.choice_4",
            Self::CardChoice5 => "card.choice_5",
            Self::CardPrevPage => "card.prev_page",
            Self::CardNextPage => "card.next_page",
            Self::CardSkip => "card.skip",
            Self::CardPrevCard => "card.prev_card",
            Self::CardNextCard => "card.next_card",
            Self::SessionNextWaiting => "session.next_waiting",
            Self::SessionNext => "session.next",
            Self::SessionPrev => "session.prev",
            Self::SessionNew => "session.new",
            Self::SessionSearch => "session.search",
            Self::SessionSettle => "session.settle",
            Self::SessionPin => "session.pin",
            Self::SessionMute => "session.mute",
            Self::SessionChanges => "session.changes",
            Self::SessionFiles => "session.files",
            Self::SessionPr => "session.pr",
            Self::NavGlance => "nav.glance",
            Self::NavSidebar => "nav.sidebar",
            Self::NavBack => "nav.back",
            Self::NavForward => "nav.forward",
            Self::NavDismiss => "nav.dismiss",
            Self::NavPaletteCommands => "nav.palette_commands",
            Self::NavPaletteSessions => "nav.palette_sessions",
            Self::NavSettings => "nav.settings",
            Self::NavGitHub => "nav.github",
            Self::NavRex => "nav.rex",
            Self::NavRemoteHud => "nav.remote_hud",
            Self::RemoteCycleMode => "remote.cycle_mode",
            Self::RemoteStageMode => "remote.stage_mode",
            Self::FeedScrollUp => "feed.scroll_up",
            Self::FeedScrollDown => "feed.scroll_down",
            Self::ComposerFocus => "composer.focus",
            Self::ComposerAcceptPrediction => "composer.accept_prediction",
            Self::ComposerSendPrediction => "composer.send_prediction",
            Self::ComposerSend => "composer.send",
            Self::ComposerStop => "composer.stop",
            Self::ComposerTalk => "composer.talk",
            Self::StageToggleTerminal => "stage.toggle_terminal",
            Self::StageSplitTerminal => "stage.split_terminal",
            Self::StageSplitTerminalDown => "stage.split_terminal_down",
            Self::StageZoomTerminal => "stage.zoom_terminal",
            Self::StageToggleFull => "stage.toggle_full",
            Self::StageNextSurface => "stage.next_surface",
            Self::StagePrevSurface => "stage.prev_surface",
            Self::StageToggleSplit => "stage.toggle_split",
            Self::StageClose => "stage.close",
            Self::TerminalNewTab => "terminal.new_tab",
            Self::TerminalNextTab => "terminal.next_tab",
            Self::TerminalPrevTab => "terminal.prev_tab",
        }
    }

    #[cfg(test)]
    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::CardPrimary => "Primary card action",
            Self::CardSecondary => "Secondary card action",
            Self::CardReject => "Reject / Dismiss card",
            Self::CardRejectAlways => "Never allow",
            Self::CardInspect => "Inspect card details",
            Self::CardChoice1 => "Card choice 1",
            Self::CardChoice2 => "Card choice 2",
            Self::CardChoice3 => "Card choice 3",
            Self::CardChoice4 => "Card choice 4",
            Self::CardChoice5 => "Card choice 5",
            Self::CardPrevPage => "Previous question",
            Self::CardNextPage => "Next question",
            Self::CardSkip => "Skip question",
            Self::CardPrevCard => "Previous card",
            Self::CardNextCard => "Next card",
            Self::SessionNextWaiting => "Next waiting session",
            Self::SessionNext => "Next session",
            Self::SessionPrev => "Previous session",
            Self::SessionNew => "New session",
            Self::SessionSearch => "Search sessions",
            Self::SessionSettle => "Settle session",
            Self::SessionPin => "Pin / unpin session",
            Self::SessionMute => "Mute / unmute session",
            Self::SessionChanges => "Open Changes",
            Self::SessionFiles => "Open Handed Files",
            Self::SessionPr => "Open Pull Request",
            Self::NavGlance => "Toggle Glance",
            Self::NavSidebar => "Toggle sessions sidebar",
            Self::NavBack => "Back",
            Self::NavForward => "Forward",
            Self::NavDismiss => "Close / Escape",
            Self::NavPaletteCommands => "Command palette",
            Self::NavPaletteSessions => "Quick switcher",
            Self::NavSettings => "Open Settings",
            Self::NavGitHub => "Open GitHub",
            Self::NavRex => "Toggle Rex",
            Self::NavRemoteHud => "Toggle Remote HUD",
            Self::RemoteCycleMode => "Toggle Navigate mode (remote)",
            Self::RemoteStageMode => "Toggle Stage mode (remote)",
            Self::FeedScrollUp => "Scroll conversation up",
            Self::FeedScrollDown => "Scroll conversation down",
            Self::ComposerFocus => "Focus / blur composer",
            Self::ComposerAcceptPrediction => "Accept prompt prediction",
            Self::ComposerSendPrediction => "Accept & send prediction",
            Self::ComposerSend => "Send message",
            Self::ComposerStop => "Stop agent",
            Self::ComposerTalk => "Talk (voice dictation)",
            Self::StageToggleTerminal => "Toggle Terminal",
            Self::StageSplitTerminal => "Split Terminal right",
            Self::StageSplitTerminalDown => "Split Terminal down",
            Self::StageZoomTerminal => "Zoom Terminal pane",
            Self::StageToggleFull => "Zoom Right Stage",
            Self::StageNextSurface => "Next Stage tab",
            Self::StagePrevSurface => "Previous Stage tab",
            Self::StageToggleSplit => "Toggle Stage split",
            Self::StageClose => "Close Right Stage",
            Self::TerminalNewTab => "New Terminal tab",
            Self::TerminalNextTab => "Next Terminal tab",
            Self::TerminalPrevTab => "Previous Terminal tab",
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::CardPrimary => "Approve, answer, watch CI, fix CI, or run the primary button on the active card.",
            Self::CardSecondary => "Always allow, diagnose with a role, or trigger the secondary card button.",
            Self::CardReject => "Deny a permission, keep planning, skip a question card, or ignore an offer.",
            Self::CardRejectAlways => "Choose Never allow when offered on a permission card.",
            Self::CardInspect => "Read the whole plan, toggle details, swap errand model, or show card prompt.",
            Self::CardChoice1 => "Trigger button 1 or toggle option 1 on the active card.",
            Self::CardChoice2 => "Trigger button 2 or toggle option 2 on the active card.",
            Self::CardChoice3 => "Trigger button 3 or toggle option 3 on the active card.",
            Self::CardChoice4 => "Trigger button 4 or toggle option 4 on the active card.",
            Self::CardChoice5 => "Trigger button 5 or toggle option 5 on the active card.",
            Self::CardPrevPage => "Step to the previous question on a multi-question card.",
            Self::CardNextPage => "Step to the next question on a multi-question card.",
            Self::CardSkip => "Skip the current optional question.",
            Self::CardPrevCard => "Target the previous interactive card in the conversation.",
            Self::CardNextCard => "Target the next interactive card in the conversation.",
            Self::SessionNextWaiting => "Jump straight to the next session waiting for your input.",
            Self::SessionNext => "Open the next session in the inbox.",
            Self::SessionPrev => "Open the previous session in the inbox.",
            Self::SessionNew => "Start a fresh session in the Line.",
            Self::SessionSearch => "Focus the session search field.",
            Self::SessionSettle => "Settle the currently open session.",
            Self::SessionPin => "Pin or unpin the currently open session.",
            Self::SessionMute => "Mute or unmute notifications for the open session.",
            Self::SessionChanges => "Open the current session\u{2019}s file diff in Right Stage.",
            Self::SessionFiles => "Open handed files for the current session.",
            Self::SessionPr => "Open the linked pull request for the current session.",
            Self::NavGlance => "Show or hide the Glance grid of active sessions.",
            Self::NavSidebar => "Show or hide the left session list.",
            Self::NavBack => "Navigate back in session history or close the top overlay.",
            Self::NavForward => "Navigate forward in session history.",
            Self::NavDismiss => "Close overlays, exit full-screen Stage, or blur the composer.",
            Self::NavPaletteCommands => "Open the command palette.",
            Self::NavPaletteSessions => "Open the quick session switcher.",
            Self::NavSettings => "Open Alton Settings.",
            Self::NavGitHub => "Browse pull requests and issues.",
            Self::NavRex => "Switch between Alton and Rex tabs in the sidebar, or jump to a blocked pane.",
            Self::NavRemoteHud => "Show or hide the on-screen TV remote button cheat sheet.",
            Self::RemoteCycleMode => "Toggle TV remote Navigate mode for browsing sessions with the D-pad.",
            Self::RemoteStageMode => "Toggle TV remote Stage mode for scrolling and switching tabs in Right Stage.",
            Self::FeedScrollUp => "Scroll the active conversation up.",
            Self::FeedScrollDown => "Scroll the active conversation down.",
            Self::ComposerFocus => "Move keyboard focus into or out of the Line composer.",
            Self::ComposerAcceptPrediction => "Fill the composer with the predicted follow-up prompt.",
            Self::ComposerSendPrediction => "Fill and immediately send the predicted follow-up prompt.",
            Self::ComposerSend => "Send the current draft in the Line.",
            Self::ComposerStop => "Stop the currently running agent turn.",
            Self::ComposerTalk => "Toggle voice dictation when supported on this device.",
            Self::StageToggleTerminal => "Show or hide the Terminal in Right Stage.",
            Self::StageSplitTerminal => "Split the focused terminal or Rex pane side by side.",
            Self::StageSplitTerminalDown => "Split the focused terminal or Rex pane top to bottom.",
            Self::StageZoomTerminal => "Toggle full-tab zoom on the focused terminal or Rex pane.",
            Self::StageToggleFull => "Toggle full-screen Right Stage (reopening the last tab if closed).",
            Self::StageNextSurface => "Cycle to the next open Right Stage tab.",
            Self::StagePrevSurface => "Cycle to the previous open Right Stage tab.",
            Self::StageToggleSplit => "Split or unsplit Right Stage vertically.",
            Self::StageClose => "Close Right Stage.",
            Self::TerminalNewTab => "Open a new terminal tab or Rex window.",
            Self::TerminalNextTab => "Switch to the next terminal or Rex tab.",
            Self::TerminalPrevTab => "Switch to the previous terminal or Rex tab.",
        }
    }

    pub(crate) fn group(self) -> ActionGroup {
        match self {
            Self::CardPrimary
            | Self::CardSecondary
            | Self::CardReject
            | Self::CardRejectAlways
            | Self::CardInspect
            | Self::CardChoice1
            | Self::CardChoice2
            | Self::CardChoice3
            | Self::CardChoice4
            | Self::CardChoice5
            | Self::CardPrevPage
            | Self::CardNextPage
            | Self::CardSkip
            | Self::CardPrevCard
            | Self::CardNextCard => ActionGroup::Cards,

            Self::SessionNextWaiting
            | Self::SessionNext
            | Self::SessionPrev
            | Self::SessionNew
            | Self::SessionSearch
            | Self::SessionSettle
            | Self::SessionPin
            | Self::SessionMute
            | Self::SessionChanges
            | Self::SessionFiles
            | Self::SessionPr
            | Self::NavGlance
            | Self::NavSidebar
            | Self::NavBack
            | Self::NavForward
            | Self::NavDismiss
            | Self::NavPaletteCommands
            | Self::NavPaletteSessions
            | Self::NavSettings
            | Self::NavGitHub
            | Self::NavRex
            | Self::NavRemoteHud
            | Self::RemoteCycleMode
            | Self::FeedScrollUp
            | Self::FeedScrollDown => ActionGroup::Sessions,

            Self::ComposerFocus
            | Self::ComposerAcceptPrediction
            | Self::ComposerSendPrediction
            | Self::ComposerSend
            | Self::ComposerStop
            | Self::ComposerTalk => ActionGroup::Composer,

            Self::RemoteStageMode
            | Self::StageToggleTerminal
            | Self::StageSplitTerminal
            | Self::StageSplitTerminalDown
            | Self::StageZoomTerminal
            | Self::StageToggleFull
            | Self::StageNextSurface
            | Self::StagePrevSurface
            | Self::StageToggleSplit
            | Self::StageClose
            | Self::TerminalNewTab
            | Self::TerminalNextTab
            | Self::TerminalPrevTab => ActionGroup::Stage,
        }
    }

    pub(crate) fn scope(self) -> ActionScope {
        match self.group() {
            ActionGroup::Cards => ActionScope::Card,
            ActionGroup::Sessions => match self {
                Self::FeedScrollUp
                | Self::FeedScrollDown
                | Self::SessionSettle
                | Self::SessionPin
                | Self::SessionMute
                | Self::SessionChanges
                | Self::SessionFiles
                | Self::SessionPr => ActionScope::Session,
                _ => ActionScope::Global,
            },
            ActionGroup::Composer => ActionScope::Session,
            ActionGroup::Stage => match self {
                Self::StageSplitTerminal
                | Self::StageSplitTerminalDown
                | Self::StageZoomTerminal
                | Self::TerminalNewTab
                | Self::TerminalNextTab
                | Self::TerminalPrevTab => ActionScope::Terminal,
                Self::StageToggleTerminal | Self::StageToggleFull | Self::RemoteStageMode => ActionScope::Global,
                _ => ActionScope::Stage,
            },
        }
    }

    /// Whether firing this action on a newly arrived card should wait for the arrival safety guard.
    pub(crate) fn guarded_on_card_arrival(self) -> bool {
        matches!(
            self,
            Self::CardPrimary
                | Self::CardSecondary
                | Self::CardReject
                | Self::CardRejectAlways
                | Self::CardChoice1
                | Self::CardChoice2
                | Self::CardChoice3
                | Self::CardChoice4
                | Self::CardChoice5
        )
    }

    /// Whether keyboard auto-repeat should re-trigger this action while held.
    pub(crate) fn repeats_on_hold(self) -> bool {
        matches!(self, Self::FeedScrollUp | Self::FeedScrollDown)
    }

    /// Whether a text-editing-safe binding (modifier/F-key) should fire even inside a focused
    /// input/terminal.
    pub(crate) fn fires_in_text_when_modified(self) -> bool {
        matches!(
            self,
            Self::SessionNew
                | Self::SessionSearch
                | Self::SessionNextWaiting
                | Self::NavGlance
                | Self::NavSidebar
                | Self::NavBack
                | Self::NavForward
                | Self::NavPaletteCommands
                | Self::NavPaletteSessions
                | Self::NavSettings
                | Self::StageToggleTerminal
                | Self::StageSplitTerminal
                | Self::StageSplitTerminalDown
                | Self::StageZoomTerminal
                | Self::StageNextSurface
                | Self::StagePrevSurface
                | Self::StageToggleSplit
                | Self::TerminalNewTab
                | Self::TerminalNextTab
                | Self::TerminalPrevTab
                | Self::ComposerStop
                | Self::CardPrimary
                | Self::CardSecondary
                | Self::CardReject
        )
    }

    /// Default bindings for `self` under `preset` on `os`.
    pub(crate) fn defaults(self, preset: Preset, os: Os) -> Vec<Binding> {
        let keyboard = default_keyboard(self, os);
        match preset {
            Preset::Default => keyboard,
            Preset::Gamepad => {
                // Controller bindings lead so badges favor gamepad glyphs when shown.
                let mut pad = default_gamepad(self);
                pad.extend(keyboard);
                pad
            }
            Preset::TvRemote => {
                let remote = default_tv_remote(self);
                if !remote.is_empty() {
                    return remote;
                }
                // Keep modified desktop shortcuts (⌘/Ctrl/Alt combos) on actions without a remote
                // trigger, while omitting bare single-letter keys so remote rows stay uncluttered.
                keyboard
                    .into_iter()
                    .filter(|binding| {
                        binding
                            .keystroke(os)
                            .is_some_and(|stroke| stroke.modifiers.cmd || stroke.modifiers.ctrl || stroke.modifiers.alt)
                    })
                    .collect()
            }
        }
    }
}

fn default_keyboard(action: ActionId, os: Os) -> Vec<Binding> {
    let k = Binding::key;
    match action {
        // Card actions (single keys fire only when not editing text; Alt combos work anytime)
        ActionId::CardPrimary => vec![k("alt+enter"), k("y")],
        ActionId::CardSecondary => vec![k("alt+shift+enter"), k("a")],
        ActionId::CardReject => vec![k("alt+backspace"), k("n")],
        ActionId::CardRejectAlways => vec![k("shift+n")],
        ActionId::CardInspect => vec![k("o")],
        ActionId::CardChoice1 => vec![k("1")],
        ActionId::CardChoice2 => vec![k("2")],
        ActionId::CardChoice3 => vec![k("3")],
        ActionId::CardChoice4 => vec![k("4")],
        ActionId::CardChoice5 => vec![k("5")],
        ActionId::CardPrevPage => vec![k("[")],
        ActionId::CardNextPage => vec![k("]")],
        ActionId::CardSkip => vec![k("s")],
        ActionId::CardPrevCard => vec![k("alt+up")],
        ActionId::CardNextCard => vec![k("alt+down")],

        // Sessions & navigation
        ActionId::SessionNextWaiting => vec![k("mod+shift+w")],
        ActionId::SessionPrev => vec![k("alt+pageup")],
        ActionId::SessionNext => vec![k("alt+pagedown")],
        ActionId::SessionNew => vec![k("mod+n")],
        ActionId::SessionSearch => vec![k("mod+f")],
        ActionId::SessionSettle => Vec::new(),
        ActionId::SessionPin => Vec::new(),
        ActionId::SessionMute => Vec::new(),
        ActionId::SessionChanges => Vec::new(),
        ActionId::SessionFiles => Vec::new(),
        ActionId::SessionPr => Vec::new(),
        ActionId::NavGlance => vec![k("mod+shift+\\")],
        ActionId::NavSidebar => vec![k("mod+b")],
        ActionId::NavBack => {
            if os == Os::MacOs {
                vec![k("mod+[")]
            } else {
                vec![k("mod+["), k("alt+left")]
            }
        }
        ActionId::NavForward => {
            if os == Os::MacOs {
                vec![k("mod+]")]
            } else {
                vec![k("mod+]"), k("alt+right")]
            }
        }
        ActionId::NavDismiss => vec![k("escape")],
        ActionId::NavPaletteCommands => vec![k("mod+shift+p")],
        ActionId::NavPaletteSessions => vec![k("mod+k")],
        ActionId::NavSettings => vec![k("mod+,")],
        ActionId::NavGitHub => Vec::new(),
        ActionId::NavRex => Vec::new(),
        ActionId::NavRemoteHud => Vec::new(),
        ActionId::RemoteCycleMode => Vec::new(),
        ActionId::RemoteStageMode => Vec::new(),
        ActionId::FeedScrollUp => vec![k("pageup")],
        ActionId::FeedScrollDown => vec![k("pagedown")],

        // Composer & voice
        ActionId::ComposerFocus => vec![k("mod+l"), k("i")],
        ActionId::ComposerAcceptPrediction => Vec::new(),
        ActionId::ComposerSendPrediction => Vec::new(),
        ActionId::ComposerSend => Vec::new(),
        ActionId::ComposerStop => vec![k("mod+.")],
        ActionId::ComposerTalk => Vec::new(),

        // Right Stage & terminal
        ActionId::StageToggleTerminal => {
            if os == Os::MacOs {
                vec![k("mod+j"), k("ctrl+`")]
            } else {
                vec![k("ctrl+`")]
            }
        }
        ActionId::StageSplitTerminal => {
            if os == Os::MacOs {
                vec![k("mod+d")]
            } else {
                vec![k("ctrl+shift+5")]
            }
        }
        ActionId::StageSplitTerminalDown => {
            if os == Os::MacOs {
                vec![k("mod+shift+d")]
            } else {
                vec![k("ctrl+shift+o")]
            }
        }
        ActionId::StageZoomTerminal => vec![k("mod+shift+enter")],
        ActionId::StageToggleFull => Vec::new(),
        ActionId::StageNextSurface => vec![k("mod+shift+]")],
        ActionId::StagePrevSurface => vec![k("mod+shift+[")],
        ActionId::StageToggleSplit => {
            if os == Os::MacOs {
                vec![k("mod+shift+j")]
            } else {
                vec![k("ctrl+shift+`")]
            }
        }
        ActionId::StageClose => Vec::new(),
        ActionId::TerminalNewTab => {
            if os == Os::MacOs {
                vec![k("mod+t")]
            } else {
                vec![k("ctrl+shift+t")]
            }
        }
        ActionId::TerminalNextTab => vec![k("ctrl+pagedown")],
        ActionId::TerminalPrevTab => vec![k("ctrl+pageup")],
    }
}

fn default_gamepad(action: ActionId) -> Vec<Binding> {
    let p = Binding::pad;
    let c = Binding::pad_chord;
    match action {
        ActionId::CardPrimary => vec![p(PadButton::South)],
        ActionId::CardSecondary => vec![p(PadButton::North)],
        ActionId::CardReject => vec![p(PadButton::East)],
        ActionId::CardRejectAlways => vec![c(PadButton::Lb, PadButton::East)],
        ActionId::CardInspect => vec![p(PadButton::West)],
        ActionId::CardChoice1 => vec![c(PadButton::Lb, PadButton::South)],
        ActionId::CardChoice2 => vec![c(PadButton::Lb, PadButton::East)],
        ActionId::CardChoice3 => vec![c(PadButton::Lb, PadButton::West)],
        ActionId::CardChoice4 => vec![c(PadButton::Lb, PadButton::North)],
        ActionId::CardChoice5 => vec![c(PadButton::Rb, PadButton::South)],
        ActionId::CardPrevPage => vec![p(PadButton::DpadLeft)],
        ActionId::CardNextPage => vec![p(PadButton::DpadRight)],
        ActionId::CardSkip => vec![c(PadButton::Lb, PadButton::Select)],
        ActionId::CardPrevCard => vec![c(PadButton::Lt, PadButton::DpadUp)],
        ActionId::CardNextCard => vec![c(PadButton::Lt, PadButton::DpadDown)],
        ActionId::SessionNextWaiting => vec![p(PadButton::Rb)],
        ActionId::SessionPrev => vec![p(PadButton::Lb)],
        ActionId::SessionNext => vec![p(PadButton::Rt)],
        ActionId::NavGlance => vec![p(PadButton::Start)],
        ActionId::NavDismiss => vec![p(PadButton::East)],
        ActionId::NavPaletteSessions => vec![p(PadButton::Select)],
        ActionId::FeedScrollUp => vec![p(PadButton::DpadUp)],
        ActionId::FeedScrollDown => vec![p(PadButton::DpadDown)],
        ActionId::ComposerTalk => vec![p(PadButton::Lt)],
        ActionId::ComposerStop => vec![c(PadButton::Lb, PadButton::Start)],
        ActionId::StageToggleTerminal => vec![p(PadButton::L3)],
        ActionId::StageClose => vec![p(PadButton::R3)],
        _ => Vec::new(),
    }
}

fn default_tv_remote(action: ActionId) -> Vec<Binding> {
    let k = Binding::key;
    let r = Binding::remote;
    let rd = Binding::remote_double;
    let rh = Binding::remote_hold;
    match action {
        ActionId::CardPrimary => vec![r(RemoteButton::Ok), k("enter"), k("space")],
        ActionId::CardSecondary => vec![rh(RemoteButton::Ok), k("f2"), k("0")],
        ActionId::CardReject => vec![r(RemoteButton::Back), k("escape"), k("backspace")],
        ActionId::CardRejectAlways => vec![rh(RemoteButton::Back)],
        ActionId::CardInspect => vec![r(RemoteButton::Menu), k("f4"), k("i")],
        ActionId::CardChoice1 => vec![k("1")],
        ActionId::CardChoice2 => vec![k("2")],
        ActionId::CardChoice3 => vec![k("3")],
        ActionId::CardChoice4 => vec![k("4")],
        ActionId::CardChoice5 => vec![k("5")],
        ActionId::CardPrevPage => vec![r(RemoteButton::Left), k("left")],
        ActionId::CardNextPage => vec![r(RemoteButton::Right), k("right")],
        ActionId::CardNextCard => vec![k("f3")],
        ActionId::SessionNextWaiting => vec![r(RemoteButton::VolDown), k("pagedown")],
        ActionId::SessionPrev => vec![r(RemoteButton::VolUp), k("pageup")],
        ActionId::SessionNew => vec![rd(RemoteButton::Home), k("mod+n")],
        ActionId::NavGlance => vec![r(RemoteButton::Home), k("f1"), k("home")],
        ActionId::NavDismiss => vec![r(RemoteButton::Back), k("escape"), k("backspace")],
        ActionId::NavPaletteCommands => vec![rd(RemoteButton::Menu), k("mod+shift+p")],
        ActionId::NavPaletteSessions => vec![r(RemoteButton::Menu), k("mod+k")],
        ActionId::NavRemoteHud => vec![rh(RemoteButton::Menu)],
        ActionId::RemoteCycleMode => vec![rh(RemoteButton::Home)],
        ActionId::FeedScrollUp => vec![r(RemoteButton::Up), k("up")],
        ActionId::FeedScrollDown => vec![r(RemoteButton::Down), k("down")],
        ActionId::ComposerAcceptPrediction => vec![r(RemoteButton::Right), k("right")],
        ActionId::ComposerSendPrediction => vec![rd(RemoteButton::Right)],
        ActionId::ComposerSend => vec![r(RemoteButton::Ok)],
        ActionId::ComposerStop => vec![r(RemoteButton::Power)],
        ActionId::ComposerTalk => vec![r(RemoteButton::Mic)],
        ActionId::StageToggleTerminal => vec![r(RemoteButton::Tv)],
        ActionId::StageToggleFull => vec![rd(RemoteButton::Tv)],
        ActionId::RemoteStageMode => vec![rh(RemoteButton::Tv)],
        ActionId::StageNextSurface => vec![rh(RemoteButton::Right)],
        ActionId::StagePrevSurface => vec![rh(RemoteButton::Left)],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_action_id_is_unique_and_round_trips() {
        let mut ids = HashSet::new();
        for action in ActionId::ALL {
            assert!(ids.insert(action.id()), "duplicate id {}", action.id());
            assert_eq!(ActionId::from_id(action.id()), Some(action));
            assert!(!action.label().is_empty());
        }
    }

    #[test]
    fn all_default_keyboard_bindings_parse_cleanly_on_every_desktop_os() {
        for os in [Os::MacOs, Os::Windows, Os::Linux] {
            for preset in Preset::ALL {
                for action in ActionId::ALL {
                    for binding in action.defaults(preset, os) {
                        if let Binding::Key(raw) = &binding {
                            let parsed = nsh_core::keymap::Keystroke::parse(raw, os)
                                .unwrap_or_else(|e| panic!("{preset:?} {os:?} {:?} {raw:?}: {e}", action));
                            assert!(
                                parsed.reserved(os).is_none(),
                                "{preset:?} {os:?} {:?} {raw:?} is reserved",
                                action
                            );
                        }
                    }
                }
            }
        }
    }
}
