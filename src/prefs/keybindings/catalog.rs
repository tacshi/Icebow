//! Complete catalog of bindable actions, scopes, groups, and core presets (Default)
//! plus dynamic preset support for input plugins.

use crate::i18n::tr;
use nsh_core::platform::Os;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::binding::Binding;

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

    pub(crate) fn title(self) -> nsh_core::prelude::SharedString {
        match self {
            Self::Cards => tr("app.keybindings_catalog.card_actions"),
            Self::Sessions => tr("app.keybindings_catalog.sessions_navigation"),
            Self::Composer => tr("app.keybindings_catalog.composer_voice"),
            Self::Stage => tr("app.keybindings_catalog.right_stage_terminal"),
        }
    }
}

/// Context scope in which an action is active. Two actions in non-overlapping scopes may
/// intentionally share a key (for example, `Esc` rejects an active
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
        self == other || (!matches!(self, Self::Card) && !matches!(other, Self::Card))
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

/// Keybinding profile: core `Default` preset or a preset contributed by an enabled
/// input plugin (such as `"tv_remote"`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum Preset {
    #[default]
    Default,
    Plugin(String),
}

impl Preset {
    pub(crate) fn plugin(key: impl Into<String>) -> Self {
        Self::Plugin(key.into())
    }

    pub(crate) fn key(&self) -> &str {
        match self {
            Self::Default => "default",
            Self::Plugin(key) => key.as_str(),
        }
    }

    pub(crate) fn from_key(key: &str) -> Self {
        match key.trim() {
            "" | "default" | "gamepad" => Self::Default,
            other => Self::Plugin(other.to_owned()),
        }
    }

    pub(crate) fn default_couch_mode(&self, plugin_presets: &[PluginPresetSpec]) -> bool {
        match self {
            Self::Default => false,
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
    SessionFind,
    SessionSearch,
    SessionSettle,
    SessionPin,
    SessionMute,
    SessionChanges,
    SessionFiles,
    SessionPr,
    SessionTodos,
    NavGlance,
    NavSidebar,
    NavBack,
    NavForward,
    NavDismiss,
    NavPaletteCommands,
    NavPaletteSessions,
    NavSettings,
    NavGitHub,
    GitHubPrev,
    GitHubNext,
    GitHubFilter,
    NavRex,
    NavGuide,
    NavCycleMode,
    NavStageMode,
    FeedScrollUp,
    FeedScrollDown,
    FeedPrevMessage,
    FeedNextMessage,

    // Composer & voice
    ComposerFocus,
    ComposerAcceptPrediction,
    ComposerSendPrediction,
    ComposerSend,
    ComposerSendTo,
    ComposerStop,
    ComposerTalk,

    // Right Stage & terminal
    StageToggleTerminal,
    StageToggleFiles,
    StageSaveFile,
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
    TerminalFocusLeft,
    TerminalFocusRight,
    TerminalFocusUp,
    TerminalFocusDown,
}

impl ActionId {
    pub(crate) const ALL: [Self; 74] = [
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
        Self::SessionFind,
        Self::SessionSearch,
        Self::SessionSettle,
        Self::SessionPin,
        Self::SessionMute,
        Self::SessionChanges,
        Self::SessionFiles,
        Self::SessionPr,
        Self::SessionTodos,
        Self::NavGlance,
        Self::NavSidebar,
        Self::NavBack,
        Self::NavForward,
        Self::NavDismiss,
        Self::NavPaletteCommands,
        Self::NavPaletteSessions,
        Self::NavSettings,
        Self::NavGitHub,
        Self::GitHubPrev,
        Self::GitHubNext,
        Self::GitHubFilter,
        Self::NavRex,
        Self::NavGuide,
        Self::NavCycleMode,
        Self::NavStageMode,
        Self::FeedScrollUp,
        Self::FeedScrollDown,
        Self::FeedPrevMessage,
        Self::FeedNextMessage,
        // Composer & voice
        Self::ComposerFocus,
        Self::ComposerAcceptPrediction,
        Self::ComposerSendPrediction,
        Self::ComposerSend,
        Self::ComposerSendTo,
        Self::ComposerStop,
        Self::ComposerTalk,
        // Right Stage & terminal
        Self::StageToggleTerminal,
        Self::StageToggleFiles,
        Self::StageSaveFile,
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
        Self::TerminalFocusLeft,
        Self::TerminalFocusRight,
        Self::TerminalFocusUp,
        Self::TerminalFocusDown,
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
            Self::SessionFind => "session.find",
            Self::SessionSearch => "session.search",
            Self::SessionSettle => "session.settle",
            Self::SessionPin => "session.pin",
            Self::SessionMute => "session.mute",
            Self::SessionChanges => "session.changes",
            Self::SessionFiles => "session.files",
            Self::SessionPr => "session.pr",
            Self::SessionTodos => "session.todos",
            Self::NavGlance => "nav.glance",
            Self::NavSidebar => "nav.sidebar",
            Self::NavBack => "nav.back",
            Self::NavForward => "nav.forward",
            Self::NavDismiss => "nav.dismiss",
            Self::NavPaletteCommands => "nav.palette_commands",
            Self::NavPaletteSessions => "nav.palette_sessions",
            Self::NavSettings => "nav.settings",
            Self::NavGitHub => "nav.github",
            Self::GitHubPrev => "github.prev",
            Self::GitHubNext => "github.next",
            Self::GitHubFilter => "github.filter",
            Self::NavRex => "nav.rex",
            Self::NavGuide => "nav.remote_hud",
            Self::NavCycleMode => "remote.cycle_mode",
            Self::NavStageMode => "remote.stage_mode",
            Self::FeedScrollUp => "feed.scroll_up",
            Self::FeedScrollDown => "feed.scroll_down",
            Self::FeedPrevMessage => "feed.previous_message",
            Self::FeedNextMessage => "feed.next_message",
            Self::ComposerFocus => "composer.focus",
            Self::ComposerAcceptPrediction => "composer.accept_prediction",
            Self::ComposerSendPrediction => "composer.send_prediction",
            Self::ComposerSend => "composer.send",
            Self::ComposerSendTo => "composer.send_to",
            Self::ComposerStop => "composer.stop",
            Self::ComposerTalk => "composer.talk",
            Self::StageToggleTerminal => "stage.toggle_terminal",
            Self::StageToggleFiles => "stage.toggle_files",
            Self::StageSaveFile => "stage.save_file",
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
            Self::TerminalFocusLeft => "terminal.focus_left",
            Self::TerminalFocusRight => "terminal.focus_right",
            Self::TerminalFocusUp => "terminal.focus_up",
            Self::TerminalFocusDown => "terminal.focus_down",
        }
    }

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|action| action.id() == id)
    }

    pub(crate) fn label(self) -> nsh_core::prelude::SharedString {
        match self {
            Self::CardPrimary => tr("app.keybindings_catalog.primary_card_action"),
            Self::CardSecondary => tr("app.keybindings_catalog.secondary_card_action"),
            Self::CardReject => tr("app.keybindings_catalog.reject_dismiss_card"),
            Self::CardRejectAlways => tr("app.keybindings_catalog.never_allow"),
            Self::CardInspect => tr("app.keybindings_catalog.inspect_card_details"),
            Self::CardChoice1 => tr("app.keybindings_catalog.card_choice_1"),
            Self::CardChoice2 => tr("app.keybindings_catalog.card_choice_2"),
            Self::CardChoice3 => tr("app.keybindings_catalog.card_choice_3"),
            Self::CardChoice4 => tr("app.keybindings_catalog.card_choice_4"),
            Self::CardChoice5 => tr("app.keybindings_catalog.card_choice_5"),
            Self::CardPrevPage => tr("app.keybindings_catalog.previous_question"),
            Self::CardNextPage => tr("app.keybindings_catalog.next_question"),
            Self::CardSkip => tr("app.keybindings_catalog.skip_question"),
            Self::CardPrevCard => tr("app.keybindings_catalog.previous_card"),
            Self::CardNextCard => tr("app.keybindings_catalog.next_card"),
            Self::SessionNextWaiting => tr("app.keybindings_catalog.next_waiting_session"),
            Self::SessionNext => tr("app.keybindings_catalog.next_session"),
            Self::SessionPrev => tr("app.keybindings_catalog.previous_session"),
            Self::SessionNew => tr("app.keybindings_catalog.new_session"),
            Self::SessionFind => tr("app.find.in_conversation"),
            Self::SessionSearch => tr("app.keybindings_catalog.search_sessions"),
            Self::SessionSettle => tr("app.keybindings_catalog.settle_session"),
            Self::SessionPin => tr("app.keybindings_catalog.pin_unpin_session"),
            Self::SessionMute => tr("app.keybindings_catalog.mute_unmute_session"),
            Self::SessionChanges => tr("app.keybindings_catalog.open_changes"),
            Self::SessionFiles => tr("app.keybindings_catalog.open_handed_files"),
            Self::SessionPr => tr("app.keybindings_catalog.open_pull_request"),
            Self::SessionTodos => tr("app.keybindings_catalog.show_or_hide_to_dos"),
            Self::NavGlance => tr("app.keybindings_catalog.toggle_glance"),
            Self::NavSidebar => tr("app.keybindings_catalog.toggle_sessions_sidebar"),
            Self::NavBack => tr("app.keybindings_catalog.back"),
            Self::NavForward => tr("app.keybindings_catalog.forward"),
            Self::NavDismiss => tr("app.keybindings_catalog.close_escape"),
            Self::NavPaletteCommands => tr("app.keybindings_catalog.command_palette"),
            Self::NavPaletteSessions => tr("app.keybindings_catalog.quick_switcher"),
            Self::NavSettings => tr("app.keybindings_catalog.open_settings"),
            Self::NavGitHub => tr("app.keybindings_catalog.open_github"),
            Self::GitHubPrev => tr("app.keybindings_catalog.github_prev"),
            Self::GitHubNext => tr("app.keybindings_catalog.github_next"),
            Self::GitHubFilter => tr("app.keybindings_catalog.github_filter"),
            Self::NavRex => tr("app.keybindings_catalog.toggle_rex"),
            Self::NavGuide => tr("app.keybindings_catalog.toggle_remote_guide"),
            Self::NavCycleMode => tr("app.keybindings_catalog.toggle_navigate_mode"),
            Self::NavStageMode => tr("app.keybindings_catalog.toggle_stage_mode"),
            Self::FeedScrollUp => tr("app.keybindings_catalog.scroll_conversation_up"),
            Self::FeedScrollDown => tr("app.keybindings_catalog.scroll_conversation_down"),
            Self::FeedPrevMessage => tr("app.keybindings_catalog.previous_message_you_sent"),
            Self::FeedNextMessage => tr("app.keybindings_catalog.next_message_you_sent"),
            Self::ComposerFocus => tr("app.keybindings_catalog.focus_blur_composer"),
            Self::ComposerAcceptPrediction => tr("app.keybindings_catalog.accept_prompt_prediction"),
            Self::ComposerSendPrediction => tr("app.keybindings_catalog.accept_send_prediction"),
            Self::ComposerSend => tr("app.keybindings_catalog.send_message"),
            Self::ComposerSendTo => tr("app.keybindings_catalog.send_to_another_agent"),
            Self::ComposerStop => tr("app.keybindings_catalog.stop_agent"),
            Self::ComposerTalk => tr("app.keybindings_catalog.talk_voice_dictation"),
            Self::StageToggleTerminal => tr("app.keybindings_catalog.toggle_terminal"),
            Self::StageToggleFiles => tr("app.keybindings_catalog.toggle_files"),
            Self::StageSaveFile => tr("app.keybindings_catalog.save_file"),
            Self::StageSplitTerminal => tr("app.keybindings_catalog.split_terminal_right"),
            Self::StageSplitTerminalDown => tr("app.keybindings_catalog.split_terminal_down"),
            Self::StageZoomTerminal => tr("app.keybindings_catalog.zoom_terminal_pane"),
            Self::StageToggleFull => tr("app.keybindings_catalog.zoom_right_stage"),
            Self::StageNextSurface => tr("app.keybindings_catalog.next_stage_tab"),
            Self::StagePrevSurface => tr("app.keybindings_catalog.previous_stage_tab"),
            Self::StageToggleSplit => tr("app.keybindings_catalog.toggle_stage_split"),
            Self::StageClose => tr("app.keybindings_catalog.close_right_stage"),
            Self::CloseFocused => tr("app.keybindings_catalog.close_focused_pane_or_tab"),
            Self::TerminalNewTab => tr("app.keybindings_catalog.new_terminal_tab"),
            Self::TerminalNextTab => tr("app.keybindings_catalog.next_terminal_tab"),
            Self::TerminalPrevTab => tr("app.keybindings_catalog.previous_terminal_tab"),
            Self::TerminalFocusLeft => tr("app.keybindings_catalog.focus_pane_left"),
            Self::TerminalFocusRight => tr("app.keybindings_catalog.focus_pane_right"),
            Self::TerminalFocusUp => tr("app.keybindings_catalog.focus_pane_up"),
            Self::TerminalFocusDown => tr("app.keybindings_catalog.focus_pane_down"),
        }
    }

    pub(crate) fn description(self) -> nsh_core::prelude::SharedString {
        match self {
            Self::CardPrimary => tr("app.keybindings_catalog.approve_answer_watch_ci_fix_ci_or_run_th"),
            Self::CardSecondary => tr("app.keybindings_catalog.always_allow_diagnose_with_a_role_or_tri"),
            Self::CardReject => tr("app.keybindings_catalog.deny_a_permission_keep_planning_skip_a_q"),
            Self::CardRejectAlways => tr("app.keybindings_catalog.choose_never_allow_when_offered_on_a_per"),
            Self::CardInspect => tr("app.keybindings_catalog.read_the_whole_plan_toggle_details_swap"),
            Self::CardChoice1 => tr("app.keybindings_catalog.trigger_button_1_or_toggle_option_1_on_t"),
            Self::CardChoice2 => tr("app.keybindings_catalog.trigger_button_2_or_toggle_option_2_on_t"),
            Self::CardChoice3 => tr("app.keybindings_catalog.trigger_button_3_or_toggle_option_3_on_t"),
            Self::CardChoice4 => tr("app.keybindings_catalog.trigger_button_4_or_toggle_option_4_on_t"),
            Self::CardChoice5 => tr("app.keybindings_catalog.trigger_button_5_or_toggle_option_5_on_t"),
            Self::CardPrevPage => tr("app.keybindings_catalog.step_to_the_previous_question_on_a_multi"),
            Self::CardNextPage => tr("app.keybindings_catalog.step_to_the_next_question_on_a_multi_que"),
            Self::CardSkip => tr("app.keybindings_catalog.skip_the_current_optional_question"),
            Self::CardPrevCard => tr("app.keybindings_catalog.target_the_previous_interactive_card_in"),
            Self::CardNextCard => tr("app.keybindings_catalog.target_the_next_interactive_card_in_the"),
            Self::SessionNextWaiting => tr("app.keybindings_catalog.jump_straight_to_the_next_session_waitin"),
            Self::SessionNext => tr("app.keybindings_catalog.open_the_next_session_in_the_inbox"),
            Self::SessionPrev => tr("app.keybindings_catalog.open_the_previous_session_in_the_inbox"),
            Self::SessionNew => tr("app.keybindings_catalog.start_a_fresh_session_in_the_line"),
            Self::SessionFind => tr("app.find.about"),
            Self::SessionSearch => tr("app.keybindings_catalog.focus_the_session_search_field"),
            Self::SessionSettle => tr("app.keybindings_catalog.settle_the_currently_open_session"),
            Self::SessionPin => tr("app.keybindings_catalog.pin_or_unpin_the_currently_open_session"),
            Self::SessionMute => tr("app.keybindings_catalog.mute_or_unmute_notifications_for_the_ope"),
            Self::SessionChanges => tr("app.keybindings_catalog.open_the_current_sessions_file_diff_in_r"),
            Self::SessionFiles => tr("app.keybindings_catalog.open_handed_files_for_the_current_sessio"),
            Self::SessionPr => tr("app.keybindings_catalog.open_or_close_the_linked_pull_request_fo"),
            Self::SessionTodos => tr("app.keybindings_catalog.open_or_close_the_to_dos_above_the_messa"),
            Self::NavGlance => tr("app.keybindings_catalog.show_or_hide_the_glance_grid_of_active_s"),
            Self::NavSidebar => tr("app.keybindings_catalog.show_or_hide_the_left_session_list"),
            Self::NavBack => tr("app.keybindings_catalog.navigate_back_in_session_history_or_clos"),
            Self::NavForward => tr("app.keybindings_catalog.navigate_forward_in_session_history"),
            Self::NavDismiss => tr("app.keybindings_catalog.close_overlays_exit_full_screen_stage_or"),
            Self::NavPaletteCommands => tr("app.keybindings_catalog.open_the_command_palette"),
            Self::NavPaletteSessions => tr("app.keybindings_catalog.open_the_quick_session_switcher"),
            Self::NavSettings => tr("app.keybindings_catalog.open_icebow_settings"),
            Self::NavGitHub => tr("app.keybindings_catalog.browse_pull_requests_and_issues"),
            Self::GitHubPrev => tr("app.keybindings_catalog.github_prev_about"),
            Self::GitHubNext => tr("app.keybindings_catalog.github_next_about"),
            Self::GitHubFilter => tr("app.keybindings_catalog.github_filter_about"),
            Self::NavRex => tr("app.keybindings_catalog.switch_between_icebow_and_rex_tabs_in_th"),
            Self::NavGuide => tr("app.keybindings_catalog.show_or_hide_the_on_screen_button_cheat"),
            Self::NavCycleMode => tr("app.keybindings_catalog.toggle_spatial_navigate_mode_for_browsin"),
            Self::NavStageMode => tr("app.keybindings_catalog.toggle_stage_mode_for_scrolling_and_swit"),
            Self::FeedScrollUp => tr("app.keybindings_catalog.scroll_the_active_conversation_up"),
            Self::FeedScrollDown => tr("app.keybindings_catalog.scroll_the_active_conversation_down"),
            Self::FeedPrevMessage => tr("app.keybindings_catalog.go_back_to_the_message_you_sent_before"),
            Self::FeedNextMessage => tr("app.keybindings_catalog.go_on_to_the_message_you_sent_next"),
            Self::ComposerFocus => tr("app.keybindings_catalog.move_keyboard_focus_into_or_out_of_the_l"),
            Self::ComposerAcceptPrediction => tr("app.keybindings_catalog.fill_the_composer_with_the_predicted_fol"),
            Self::ComposerSendPrediction => tr("app.keybindings_catalog.fill_and_immediately_send_the_predicted"),
            Self::ComposerSend => tr("app.keybindings_catalog.send_the_current_draft_in_the_line"),
            Self::ComposerSendTo => tr("app.keybindings_catalog.choose_who_a_draft_goes_to_or_who_review"),
            Self::ComposerStop => tr("app.keybindings_catalog.stop_the_currently_running_agent_turn"),
            Self::ComposerTalk => tr("app.keybindings_catalog.toggle_voice_dictation_when_supported_on"),
            Self::StageToggleTerminal => tr("app.keybindings_catalog.show_or_hide_the_terminal_in_right_stage"),
            Self::StageToggleFiles => tr("app.keybindings_catalog.show_or_hide_the_open_sessions_files_in"),
            Self::StageSaveFile => tr("app.keybindings_catalog.save_the_file_being_edited"),
            Self::StageSplitTerminal => tr("app.keybindings_catalog.split_the_focused_terminal_or_rex_pane_s"),
            Self::StageSplitTerminalDown => tr("app.keybindings_catalog.split_the_focused_terminal_or_rex_pane_t"),
            Self::StageZoomTerminal => tr("app.keybindings_catalog.toggle_full_tab_zoom_on_the_focused_term"),
            Self::StageToggleFull => tr("app.keybindings_catalog.toggle_full_screen_right_stage_reopening"),
            Self::StageNextSurface => tr("app.keybindings_catalog.cycle_to_the_next_open_right_stage_tab"),
            Self::StagePrevSurface => tr("app.keybindings_catalog.cycle_to_the_previous_open_right_stage_t"),
            Self::StageToggleSplit => tr("app.keybindings_catalog.split_or_unsplit_right_stage_vertically"),
            Self::StageClose => tr("app.keybindings_catalog.close_right_stage_2"),
            Self::CloseFocused => tr("app.keybindings_catalog.close_the_focused_terminal_pane_rex_pane"),
            Self::TerminalNewTab => tr("app.keybindings_catalog.open_a_new_terminal_tab_or_rex_window"),
            Self::TerminalNextTab => tr("app.keybindings_catalog.switch_to_the_next_terminal_or_rex_tab"),
            Self::TerminalPrevTab => tr("app.keybindings_catalog.switch_to_the_previous_terminal_or_rex_t"),
            Self::TerminalFocusLeft => tr("app.keybindings_catalog.move_to_the_terminal_or_rex_pane_left"),
            Self::TerminalFocusRight => tr("app.keybindings_catalog.move_to_the_terminal_or_rex_pane_right"),
            Self::TerminalFocusUp => tr("app.keybindings_catalog.move_to_the_terminal_or_rex_pane_up"),
            Self::TerminalFocusDown => tr("app.keybindings_catalog.move_to_the_terminal_or_rex_pane_down"),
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
            | Self::SessionFind
            | Self::SessionSearch
            | Self::SessionSettle
            | Self::SessionPin
            | Self::SessionMute
            | Self::SessionChanges
            | Self::SessionFiles
            | Self::SessionPr
            | Self::SessionTodos
            | Self::NavGlance
            | Self::NavSidebar
            | Self::NavBack
            | Self::NavForward
            | Self::NavDismiss
            | Self::NavPaletteCommands
            | Self::NavPaletteSessions
            | Self::NavSettings
            | Self::NavGitHub
            | Self::GitHubPrev
            | Self::GitHubNext
            | Self::GitHubFilter
            | Self::NavRex
            | Self::NavGuide
            | Self::NavCycleMode
            | Self::FeedScrollUp
            | Self::FeedScrollDown
            | Self::FeedPrevMessage
            | Self::FeedNextMessage => ActionGroup::Sessions,

            Self::ComposerFocus
            | Self::ComposerAcceptPrediction
            | Self::ComposerSendPrediction
            | Self::ComposerSend
            | Self::ComposerSendTo
            | Self::ComposerStop
            | Self::ComposerTalk => ActionGroup::Composer,

            Self::NavStageMode
            | Self::StageToggleTerminal
            | Self::StageToggleFiles
            | Self::StageSaveFile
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
            | Self::TerminalPrevTab
            | Self::TerminalFocusLeft
            | Self::TerminalFocusRight
            | Self::TerminalFocusUp
            | Self::TerminalFocusDown => ActionGroup::Stage,
        }
    }

    pub(crate) fn scope(self) -> ActionScope {
        match self.group() {
            ActionGroup::Cards => ActionScope::Card,
            ActionGroup::Sessions => match self {
                Self::FeedScrollUp
                | Self::FeedScrollDown
                | Self::FeedPrevMessage
                | Self::FeedNextMessage
                | Self::SessionSettle
                | Self::SessionPin
                | Self::SessionMute
                | Self::SessionChanges
                | Self::SessionFiles
                | Self::SessionPr
                | Self::SessionTodos => ActionScope::Session,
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
                | Self::TerminalPrevTab
                | Self::TerminalFocusLeft
                | Self::TerminalFocusRight
                | Self::TerminalFocusUp
                | Self::TerminalFocusDown => ActionScope::Terminal,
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

    /// Whether the active card keeps a button it shares with this action, even one it has nothing to do
    /// for just then, as to go back from the first of its questions.
    pub(crate) fn yields_to_card(self) -> bool {
        matches!(self, Self::ComposerSendTo | Self::SessionTodos)
    }

    /// Whether keyboard auto-repeat should re-trigger this action while held.
    pub(crate) fn repeats_on_hold(self) -> bool {
        matches!(self, Self::FeedScrollUp | Self::FeedScrollDown | Self::GitHubPrev | Self::GitHubNext)
    }

    /// Whether a text-editing-safe binding (modifier/F-key) should fire even inside a focused
    /// input/terminal.
    pub(crate) fn fires_in_text_when_modified(self) -> bool {
        matches!(
            self,
            Self::SessionNew
                | Self::SessionFind
                | Self::SessionSearch
                | Self::SessionNextWaiting
                | Self::SessionNext
                | Self::SessionPrev
                | Self::SessionSettle
                | Self::SessionPin
                | Self::SessionMute
                | Self::SessionChanges
                | Self::SessionFiles
                | Self::SessionPr
                | Self::SessionTodos
                | Self::NavGlance
                | Self::NavSidebar
                | Self::NavBack
                | Self::NavForward
                | Self::NavPaletteCommands
                | Self::NavPaletteSessions
                | Self::NavSettings
                | Self::NavGitHub
                | Self::NavRex
                | Self::StageToggleTerminal
                | Self::StageToggleFiles
                | Self::StageSaveFile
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
                | Self::TerminalPrevTab
                | Self::TerminalFocusLeft
                | Self::TerminalFocusRight
                | Self::TerminalFocusUp
                | Self::TerminalFocusDown
                | Self::ComposerAcceptPrediction
                | Self::ComposerSendPrediction
                | Self::ComposerSend
                | Self::ComposerSendTo
                | Self::ComposerStop
                | Self::ComposerTalk
                | Self::CardPrimary
                | Self::CardSecondary
                | Self::CardReject
                | Self::CardPrevCard
                | Self::CardNextCard
        )
    }

    /// Actions bound on non-desktop hardware keyboards (e.g. iPad Magic Keyboard / Bluetooth
    /// keyboard) so `Cmd+T`, `Cmd+W`, `Cmd+D`, `Cmd+Shift+D`, `Cmd+Shift+Enter`,
    /// `Ctrl+PageUp/Down`, `Cmd+Option+Arrow`, and `Cmd+J` work seamlessly without intercepting desktop-only shortcuts.
    pub(crate) fn is_touch_hardware_shortcut(self) -> bool {
        matches!(
            self,
            Self::CloseFocused
                | Self::TerminalNewTab
                | Self::TerminalNextTab
                | Self::TerminalPrevTab
                | Self::TerminalFocusLeft
                | Self::TerminalFocusRight
                | Self::TerminalFocusUp
                | Self::TerminalFocusDown
                | Self::StageSplitTerminal
                | Self::StageSplitTerminalDown
                | Self::StageZoomTerminal
                | Self::StageToggleTerminal
        )
    }

    /// Whether this action's keyboard binding should only be mounted while an active handler can
    /// handle it, allowing chords like `Cmd+W` to fall through to the focused OS window,
    /// `Cmd+Option+Up/Down` to add carets in a focused file editor, the arrows to scroll wherever
    /// there is no list of pull requests to step through, and
    /// modified card chords (`Option+Delete`, `Option+Enter`, `Option+Shift+Enter`) to reach text
    /// inputs and terminals when no active card handles them.
    pub(crate) fn conditional_capture(self) -> bool {
        matches!(
            self,
            Self::CloseFocused
                | Self::StageSaveFile
                | Self::TerminalFocusLeft
                | Self::TerminalFocusRight
                | Self::TerminalFocusUp
                | Self::TerminalFocusDown
                | Self::GitHubPrev
                | Self::GitHubNext
                | Self::GitHubFilter
                | Self::CardPrimary
                | Self::CardSecondary
                | Self::CardReject
        )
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
        ActionId::SessionFind => vec![k("mod+f")],
        ActionId::SessionSearch => vec![k("mod+shift+f")],
        ActionId::SessionSettle => Vec::new(),
        ActionId::SessionPin => Vec::new(),
        ActionId::SessionMute => Vec::new(),
        ActionId::SessionChanges => Vec::new(),
        ActionId::SessionFiles => Vec::new(),
        ActionId::SessionPr => Vec::new(),
        ActionId::SessionTodos => Vec::new(),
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
        ActionId::GitHubPrev => vec![k("k"), k("up")],
        ActionId::GitHubNext => vec![k("j"), k("down")],
        ActionId::GitHubFilter => vec![k("/")],
        ActionId::NavRex => Vec::new(),
        ActionId::NavGuide => Vec::new(),
        ActionId::NavCycleMode => Vec::new(),
        ActionId::NavStageMode => Vec::new(),
        ActionId::FeedScrollUp => vec![k("pageup")],
        ActionId::FeedScrollDown => vec![k("pagedown")],
        ActionId::FeedPrevMessage => vec![k("shift+[")],
        ActionId::FeedNextMessage => vec![k("shift+]")],

        ActionId::ComposerFocus => vec![k("mod+l"), k("i")],
        ActionId::ComposerAcceptPrediction => Vec::new(),
        ActionId::ComposerSendPrediction => Vec::new(),
        ActionId::ComposerSend => Vec::new(),
        ActionId::ComposerSendTo => Vec::new(),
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
        ActionId::StageSaveFile => vec![k("mod+s")],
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
        ActionId::TerminalFocusLeft => focus_pane_keys("left", apple),
        ActionId::TerminalFocusRight => focus_pane_keys("right", apple),
        ActionId::TerminalFocusUp => focus_pane_keys("up", apple),
        ActionId::TerminalFocusDown => focus_pane_keys("down", apple),
    }
}

/// `Cmd+Option+Arrow` as in the Rex app on Apple platforms (off them it would be `Ctrl+Alt+Arrow`,
/// which desktops keep for workspaces), and `Ctrl+Shift+Arrow` everywhere.
fn focus_pane_keys(arrow: &str, apple: bool) -> Vec<Binding> {
    let everywhere = Binding::key(format!("ctrl+shift+{arrow}"));
    if apple { vec![Binding::key(format!("mod+alt+{arrow}")), everywhere] } else { vec![everywhere] }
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
            for preset in [Preset::Default] {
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
