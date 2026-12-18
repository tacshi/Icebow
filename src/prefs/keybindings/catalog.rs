//! Complete catalog of bindable actions, scopes, groups, and core presets (Default, Gamepad)
//! plus dynamic preset support for input plugins.

use nsh_core::platform::Os;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::binding::{Binding, PadButton};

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

/// Metadata and default-binding generator for a preset contributed by an active input plugin.
#[derive(Clone, Copy)]
pub(crate) struct PluginPresetSpec {
    pub(crate) key: &'static str,
    pub(crate) name: &'static str,
    pub(crate) about: &'static str,
    pub(crate) couch_mode: bool,
    pub(crate) defaults: fn(ActionId, Os) -> Vec<Binding>,
}

/// Keybinding profile: core presets (`Default`, `Gamepad`) or a preset contributed by an enabled
/// input plugin (such as `"tv_remote"`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Preset {
    #[default]
    Default,
    Gamepad,
    Plugin(String),
}

impl Preset {
    pub(crate) fn plugin(key: impl Into<String>) -> Self {
        Self::Plugin(key.into())
    }

    pub(crate) fn key(&self) -> &str {
        match self {
            Self::Default => "default",
            Self::Gamepad => "gamepad",
            Self::Plugin(key) => key.as_str(),
        }
    }

    pub(crate) fn from_key(key: &str) -> Self {
        match key.trim() {
            "default" => Self::Default,
            "gamepad" => Self::Gamepad,
            other => Self::Plugin(other.to_owned()),
        }
    }

    pub(crate) fn default_couch_mode(&self, plugin_presets: &[PluginPresetSpec]) -> bool {
        match self {
            Self::Default => false,
            Self::Gamepad => true,
            Self::Plugin(key) => plugin_presets.iter().find(|p| p.key == key).is_some_and(|p| p.couch_mode),
        }
    }
}

impl Serialize for Preset {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.key())
    }
}

impl<'de> Deserialize<'de> for Preset {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self::from_key(&raw))
    }
}

/// Every bindable button or shortcut action in Icebow.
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
    NavGuide,
    NavCycleMode,
    NavStageMode,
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
    StageToggleFiles,
    StageSplitTerminal,
    StageSplitTerminalDown,
    StageZoomTerminal,
    StageToggleFull,
    StageNextSurface,
    StagePrevSurface,
    StageToggleSplit,
    StageClose,
    CloseFocused,
    TerminalNewTab,
    TerminalNextTab,
    TerminalPrevTab,
}

impl ActionId {
    pub(crate) const ALL: [Self; 61] = [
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
        Self::NavGuide,
        Self::NavCycleMode,
        Self::NavStageMode,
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
        Self::StageToggleFiles,
        Self::StageSplitTerminal,
        Self::StageSplitTerminalDown,
        Self::StageZoomTerminal,
        Self::StageToggleFull,
        Self::StageNextSurface,
        Self::StagePrevSurface,
        Self::StageToggleSplit,
        Self::StageClose,
        Self::CloseFocused,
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

    /// Optional plugin ID required for this action to appear in Settings -> Shortcuts.
    pub(crate) fn required_plugin(self) -> Option<&'static str> {
        match self {
            Self::NavGuide | Self::NavCycleMode | Self::NavStageMode => Some("tv-remote"),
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
            Self::NavGuide => "nav.remote_hud",
            Self::NavCycleMode => "remote.cycle_mode",
            Self::NavStageMode => "remote.stage_mode",
            Self::FeedScrollUp => "feed.scroll_up",
            Self::FeedScrollDown => "feed.scroll_down",
            Self::ComposerFocus => "composer.focus",
            Self::ComposerAcceptPrediction => "composer.accept_prediction",
            Self::ComposerSendPrediction => "composer.send_prediction",
            Self::ComposerSend => "composer.send",
            Self::ComposerStop => "composer.stop",
            Self::ComposerTalk => "composer.talk",
            Self::StageToggleTerminal => "stage.toggle_terminal",
            Self::StageToggleFiles => "stage.toggle_files",
            Self::StageSplitTerminal => "stage.split_terminal",
            Self::StageSplitTerminalDown => "stage.split_terminal_down",
            Self::StageZoomTerminal => "stage.zoom_terminal",
            Self::StageToggleFull => "stage.toggle_full",
            Self::StageNextSurface => "stage.next_surface",
            Self::StagePrevSurface => "stage.prev_surface",
            Self::StageToggleSplit => "stage.toggle_split",
            Self::StageClose => "stage.close",
            Self::CloseFocused => "stage.close_focused",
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
            Self::NavGuide => "Toggle Remote Guide",
            Self::NavCycleMode => "Toggle Navigate mode",
            Self::NavStageMode => "Toggle Stage mode",
            Self::FeedScrollUp => "Scroll conversation up",
            Self::FeedScrollDown => "Scroll conversation down",
            Self::ComposerFocus => "Focus / blur composer",
            Self::ComposerAcceptPrediction => "Accept prompt prediction",
            Self::ComposerSendPrediction => "Accept & send prediction",
            Self::ComposerSend => "Send message",
            Self::ComposerStop => "Stop agent",
            Self::ComposerTalk => "Talk (voice dictation)",
            Self::StageToggleTerminal => "Toggle Terminal",
            Self::StageToggleFiles => "Toggle Files",
            Self::StageSplitTerminal => "Split Terminal right",
            Self::StageSplitTerminalDown => "Split Terminal down",
            Self::StageZoomTerminal => "Zoom Terminal pane",
            Self::StageToggleFull => "Zoom Right Stage",
            Self::StageNextSurface => "Next Stage tab",
            Self::StagePrevSurface => "Previous Stage tab",
            Self::StageToggleSplit => "Toggle Stage split",
            Self::StageClose => "Close Right Stage",
            Self::CloseFocused => "Close focused pane or tab",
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
            Self::SessionPr => "Open or close the linked pull request for the current session.",
            Self::NavGlance => "Show or hide the Glance grid of active sessions.",
            Self::NavSidebar => "Show or hide the left session list.",
            Self::NavBack => "Navigate back in session history or close the top overlay.",
            Self::NavForward => "Navigate forward in session history.",
            Self::NavDismiss => "Close overlays, exit full-screen Stage, or blur the composer.",
            Self::NavPaletteCommands => "Open the command palette.",
            Self::NavPaletteSessions => "Open the quick session switcher.",
            Self::NavSettings => "Open Icebow Settings.",
            Self::NavGitHub => "Browse pull requests and issues.",
            Self::NavRex => "Switch between Icebow and Rex tabs in the sidebar, or jump to a blocked pane.",
            Self::NavGuide => "Show or hide the on-screen button cheat sheet.",
            Self::NavCycleMode => "Toggle spatial Navigate mode for browsing sessions and controls.",
            Self::NavStageMode => "Toggle Stage mode for scrolling and switching tabs in Right Stage.",
            Self::FeedScrollUp => "Scroll the active conversation up.",
            Self::FeedScrollDown => "Scroll the active conversation down.",
            Self::ComposerFocus => "Move keyboard focus into or out of the Line composer.",
            Self::ComposerAcceptPrediction => "Fill the composer with the predicted follow-up prompt.",
            Self::ComposerSendPrediction => "Fill and immediately send the predicted follow-up prompt.",
            Self::ComposerSend => "Send the current draft in the Line.",
            Self::ComposerStop => "Stop the currently running agent turn.",
            Self::ComposerTalk => "Toggle voice dictation when supported on this device.",
            Self::StageToggleTerminal => "Show or hide the Terminal in Right Stage.",
            Self::StageToggleFiles => "Show or hide the open session's files in Right Stage.",
            Self::StageSplitTerminal => "Split the focused terminal or Rex pane side by side.",
            Self::StageSplitTerminalDown => "Split the focused terminal or Rex pane top to bottom.",
            Self::StageZoomTerminal => "Toggle full-tab zoom on the focused terminal or Rex pane.",
            Self::StageToggleFull => "Toggle full-screen Right Stage (reopening the last tab if closed).",
            Self::StageNextSurface => "Cycle to the next open Right Stage tab.",
            Self::StagePrevSurface => "Cycle to the previous open Right Stage tab.",
            Self::StageToggleSplit => "Split or unsplit Right Stage vertically.",
            Self::StageClose => "Close Right Stage.",
            Self::CloseFocused => {
                "Close the focused terminal pane, Rex pane, or Right Stage tab; otherwise closes the focused window."
            }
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
            | Self::NavGuide
            | Self::NavCycleMode
            | Self::FeedScrollUp
            | Self::FeedScrollDown => ActionGroup::Sessions,

            Self::ComposerFocus
            | Self::ComposerAcceptPrediction
            | Self::ComposerSendPrediction
            | Self::ComposerSend
            | Self::ComposerStop
            | Self::ComposerTalk => ActionGroup::Composer,

            Self::NavStageMode
            | Self::StageToggleTerminal
            | Self::StageToggleFiles
            | Self::StageSplitTerminal
            | Self::StageSplitTerminalDown
            | Self::StageZoomTerminal
            | Self::StageToggleFull
            | Self::StageNextSurface
            | Self::StagePrevSurface
            | Self::StageToggleSplit
            | Self::StageClose
            | Self::CloseFocused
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
                | Self::CloseFocused
                | Self::TerminalNewTab
                | Self::TerminalNextTab
                | Self::TerminalPrevTab => ActionScope::Terminal,
                Self::StageToggleTerminal | Self::StageToggleFiles | Self::StageToggleFull | Self::NavStageMode => {
                    ActionScope::Global
                }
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
                | Self::StageToggleFiles
                | Self::StageSplitTerminal
                | Self::StageSplitTerminalDown
                | Self::StageZoomTerminal
                | Self::StageNextSurface
                | Self::StagePrevSurface
                | Self::StageToggleSplit
                | Self::CloseFocused
                | Self::TerminalNewTab
                | Self::TerminalNextTab
                | Self::TerminalPrevTab
                | Self::ComposerStop
                | Self::CardPrimary
                | Self::CardSecondary
                | Self::CardReject
        )
    }

    /// Actions bound on non-desktop hardware keyboards (e.g. iPad Magic Keyboard / Bluetooth
    /// keyboard) so `Cmd+T`, `Cmd+W`, `Cmd+D`, `Cmd+Shift+D`, `Cmd+Shift+Enter`,
    /// `Ctrl+PageUp/Down`, and `Cmd+J` work seamlessly without intercepting desktop-only shortcuts.
    pub(crate) fn is_touch_hardware_shortcut(self) -> bool {
        matches!(
            self,
            Self::CloseFocused
                | Self::TerminalNewTab
                | Self::TerminalNextTab
                | Self::TerminalPrevTab
                | Self::StageSplitTerminal
                | Self::StageSplitTerminalDown
                | Self::StageZoomTerminal
                | Self::StageToggleTerminal
        )
    }

    /// Whether this action's keyboard binding should only be mounted while an active handler can
    /// handle it, allowing chords like `Cmd+W` to fall through to the focused OS window and
    /// modified card chords (`Option+Delete`, `Option+Enter`, `Option+Shift+Enter`) to reach text
    /// inputs and terminals when no active card handles them.
    pub(crate) fn conditional_capture(self) -> bool {
        matches!(self, Self::CloseFocused | Self::CardPrimary | Self::CardSecondary | Self::CardReject)
    }

    /// Default desktop keyboard bindings for `self` on `os`.
    pub(crate) fn default_keyboard(self, os: Os) -> Vec<Binding> {
        default_keyboard(self, os)
    }

    /// Default bindings for `self` under `preset` on `os`, consulting registered plugin presets.
    pub(crate) fn defaults(self, preset: &Preset, os: Os, plugin_presets: &[PluginPresetSpec]) -> Vec<Binding> {
        let keyboard = default_keyboard(self, os);
        match preset {
            Preset::Default => keyboard,
            Preset::Gamepad => {
                let mut pad = default_gamepad(self);
                pad.extend(keyboard);
                pad
            }
            Preset::Plugin(key) => {
                if let Some(spec) = plugin_presets.iter().find(|p| p.key == key) {
                    (spec.defaults)(self, os)
                } else {
                    keyboard
                }
            }
        }
    }
}

fn default_keyboard(action: ActionId, os: Os) -> Vec<Binding> {
    let k = Binding::key;
    let apple = matches!(os, Os::MacOs | Os::Ios);
    match action {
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
        ActionId::NavSidebar => vec![k("mod+/")],
        ActionId::NavBack => {
            if apple {
                vec![k("mod+[")]
            } else {
                vec![k("mod+["), k("alt+left")]
            }
        }
        ActionId::NavForward => {
            if apple {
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
        ActionId::NavGuide => Vec::new(),
        ActionId::NavCycleMode => Vec::new(),
        ActionId::NavStageMode => Vec::new(),
        ActionId::FeedScrollUp => vec![k("pageup")],
        ActionId::FeedScrollDown => vec![k("pagedown")],

        ActionId::ComposerFocus => vec![k("mod+l"), k("i")],
        ActionId::ComposerAcceptPrediction => Vec::new(),
        ActionId::ComposerSendPrediction => Vec::new(),
        ActionId::ComposerSend => Vec::new(),
        ActionId::ComposerStop => vec![k("mod+.")],
        ActionId::ComposerTalk => Vec::new(),

        ActionId::StageToggleTerminal => {
            if apple {
                vec![k("mod+j"), k("ctrl+`")]
            } else {
                vec![k("ctrl+`")]
            }
        }
        ActionId::StageToggleFiles => vec![k("mod+shift+e")],
        ActionId::StageSplitTerminal => {
            if apple {
                vec![k("mod+d")]
            } else {
                vec![k("ctrl+shift+5")]
            }
        }
        ActionId::StageSplitTerminalDown => {
            if apple {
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
            if apple {
                vec![k("mod+shift+j")]
            } else {
                vec![k("ctrl+shift+`")]
            }
        }
        ActionId::StageClose => Vec::new(),
        ActionId::CloseFocused => {
            if apple {
                vec![k("mod+w")]
            } else {
                Vec::new()
            }
        }
        ActionId::TerminalNewTab => {
            if apple {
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

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn every_action_has_unique_id_and_valid_defaults() {
        let mut ids = HashSet::new();
        for action in ActionId::ALL {
            assert!(ids.insert(action.id()), "duplicate action id {}", action.id());
            assert_eq!(ActionId::from_id(action.id()), Some(action));
            for preset in [Preset::Default, Preset::Gamepad] {
                for os in [Os::MacOs, Os::Ios, Os::Windows, Os::Linux] {
                    for binding in action.defaults(&preset, os, &[]) {
                        assert_eq!(
                            Binding::parse(&binding.canonical(), os),
                            Some(binding),
                            "default binding for {:?} under {:?} on {:?} failed to round-trip",
                            action,
                            preset,
                            os
                        );
                    }
                }
            }
        }
    }
}
