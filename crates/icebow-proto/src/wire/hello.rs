use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub lowest: u16,
    pub highest: u16,
    pub build: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    /// The time on a host's clock (unix ms) as it says hello: the times it tells are of that clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub now_ms: Option<u64>,
}

/// Something a peer says it can do in its `Hello`, which an older peer reads as missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    /// Long events arrive in parts.
    EventParts,
    /// Long answers arrive in parts.
    ResponseParts,
    /// The host's screen can be seen and used from elsewhere.
    Screen,
    /// Enriched remote control: dragging, right/double clicking, scrolling, hotkeys, and clipboard sharing.
    ScreenControl,
    /// A new session's branch can be chosen: `Saying::branching` and `Call::Branches`.
    Branches,
    /// The host runs agentless remote jobs (`jobs.start`, `jobs.status`, `jobs.stop`, `jobs.files`).
    Jobs,
    /// Frames may be raw-deflate compressed (`COMPRESSED_FLAG` in the length header).
    Deflate,
    /// Lightweight errand calls: `host.describe`, `host.brief_settings` and `shell.subscribe_light`.
    LightErrand,
    /// The host takes a `Saying` with a `once` key at most once, and answers a repeat of it with
    /// what it answered the first time, so a client may say it again after a connection drops.
    SaidOnce,
    /// The host supports Team boards, automatic host reports, and cross-computer board sync (`board`).
    Board,
    /// The host supports managed forge repositories (`forge.repos`, `Saying.repos`, `sessions.retryPrepare`).
    ManagedRepos,
    /// The host merges a pull request once its checks pass (`github.autoMerge`).
    AutoMerge,
    /// Going back to a message can put the files back too (`sessions.rewind` with `files`).
    RewindFiles,
    /// Words said in its sessions can be found (`sessions.search`).
    SearchSessions,
    /// The person can commit, push, discard and more themselves (`git.status`, `git.act`).
    GitActs,
    /// Teams have tasks (`board.task`, `TeamSnapshot.tasks`).
    TeamTasks,
    /// Sessions can be started or promoted as a team from `Saying.team`.
    TeamStart,
    /// A session can go on with another agent in the middle of a turn (`sessions.agent` with
    /// `interrupt`).
    SwitchMidTurn,
    /// The host may ask an app for its own settings (`app.opened`, `app.answer`).
    AppSettings,
    /// Long frames of every other kind arrive in parts too, as long events do.
    FrameParts,
    /// The app reads the board of a team itself (`team.read`), so what it hears of the team comes
    /// without posts.
    BoardReads,
    /// Simulators can be turned, locked and more, and a screenshot of them taken
    /// (`simulators.screenshot`, and every `SimulatorButton` but Home and Back).
    SimulatorTools,
    /// The app plays the sounds of plugins (`Frame::PluginAudio`, `app.audio`).
    PluginAudio,
    /// Sessions can move to and from this host (`sessions.move`, `sessions.moveIn`).
    MoveSessions,
    /// Detached sessions and new teams started by an agent carry `Saying.started_by` for
    /// non-child attribution and hop limits.
    DetachedStart,
}

impl Feature {
    const fn word(self) -> &'static str {
        match self {
            Feature::EventParts => "event_parts",
            Feature::ResponseParts => "response_parts",
            Feature::Screen => "screen",
            Feature::ScreenControl => "screen_control",
            Feature::Branches => "branches",
            Feature::Jobs => "jobs",
            Feature::Deflate => "deflate",
            Feature::LightErrand => "light_errand",
            Feature::SaidOnce => "said_once",
            Feature::Board => "board",
            Feature::ManagedRepos => "managed_repos",
            Feature::AutoMerge => "auto_merge",
            Feature::RewindFiles => "rewind_files",
            Feature::SearchSessions => "search_sessions",
            Feature::GitActs => "git_acts",
            Feature::TeamTasks => "team_tasks",
            Feature::TeamStart => "team_start",
            Feature::SwitchMidTurn => "switch_mid_turn",
            Feature::AppSettings => "app_settings",
            Feature::FrameParts => "frame_parts",
            Feature::BoardReads => "board_reads",
            Feature::SimulatorTools => "simulator_tools",
            Feature::PluginAudio => "plugin_audio",
            Feature::MoveSessions => "move_sessions",
            Feature::DetachedStart => "detached_start",
        }
    }
}

impl Hello {
    /// How far the clock of the host that said this is ahead of ours (behind, below zero), when we
    /// said our hello at `asked_ms` and heard this at `heard_ms`. Nothing while its time fits in
    /// between: then no difference can be told from the time the answer took.
    pub fn clock_ahead_ms(&self, asked_ms: u64, heard_ms: u64) -> i64 {
        let Some(now_ms) = self.now_ms else { return 0 };
        let nearest = now_ms.clamp(asked_ms.min(heard_ms), heard_ms);
        i64::try_from(i128::from(now_ms) - i128::from(nearest)).unwrap_or(0)
    }

    pub fn ours(build: impl Into<String>) -> Self {
        let features = [
            Feature::EventParts,
            Feature::ResponseParts,
            Feature::FrameParts,
            Feature::BoardReads,
            Feature::PluginAudio,
            Feature::Branches,
            Feature::Deflate,
            Feature::ManagedRepos,
        ];
        let features = features.iter().map(|feature| feature.word().to_owned()).collect();
        Self { lowest: 2, highest: 2, build: build.into(), features, name: None, home: None, now_ms: None }
    }

    /// Whether this peer said it can do `feature`.
    pub fn has(&self, feature: Feature) -> bool {
        self.features.iter().any(|known| known == feature.word())
    }

    /// This hello, not saying it can do `feature`.
    pub fn without(mut self, feature: Feature) -> Self {
        self.features.retain(|known| known != feature.word());
        self
    }

    /// This hello, saying it can do `feature` too when `enabled`.
    pub fn with(mut self, feature: Feature, enabled: bool) -> Self {
        if enabled && !self.has(feature) {
            self.features.push(feature.word().into());
        }
        self
    }
}

pub fn agree(ours: &Hello, theirs: &Hello) -> Option<u16> {
    let highest = ours.highest.min(theirs.highest);
    let lowest = ours.lowest.max(theirs.lowest);
    (lowest <= highest).then_some(highest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaks(lowest: u16, highest: u16) -> Hello {
        Hello { lowest, highest, build: "test".into(), features: Vec::new(), name: None, home: None, now_ms: None }
    }

    #[test]
    fn peers_use_the_highest_version_both_speak() {
        assert_eq!(agree(&speaks(1, 3), &speaks(2, 5)), Some(3));
        assert_eq!(agree(&speaks(1, 1), &speaks(1, 1)), Some(1));
    }

    #[test]
    fn a_peer_says_its_name_or_says_nothing_of_one() {
        let named = Hello { name: Some("Ada's Mac".into()), ..Hello::ours("0.1.0") };
        let wire = serde_json::to_value(&named).unwrap();
        assert_eq!(wire["name"], "Ada's Mac");
        assert_eq!(serde_json::from_value::<Hello>(wire).unwrap(), named);
        assert!(serde_json::to_value(Hello::ours("0.1.0")).unwrap().get("name").is_none());
    }

    #[test]
    fn a_host_says_the_home_its_paths_are_written_under_and_an_older_one_reads_without_it() {
        let homed = Hello { home: Some("/Users/ada".into()), ..Hello::ours("0.1.0") };
        let wire = serde_json::to_value(&homed).unwrap();
        assert_eq!(wire["home"], "/Users/ada");
        assert_eq!(serde_json::from_value::<Hello>(wire).unwrap(), homed);
        let older: Hello = serde_json::from_str(r#"{"lowest":2,"highest":2,"build":"0.1.0"}"#).unwrap();
        assert_eq!(older.home, None);
    }

    #[test]
    fn a_hosts_clock_is_told_apart_from_the_time_its_answer_took() {
        let said = |now_ms| Hello { now_ms, ..Hello::ours("0.1.0") };
        assert_eq!(said(Some(1_050)).clock_ahead_ms(1_000, 1_100), 0);
        assert_eq!(said(Some(61_100)).clock_ahead_ms(1_000, 1_100), 60_000);
        assert_eq!(said(Some(400)).clock_ahead_ms(1_000, 1_100), -600);
        assert_eq!(said(None).clock_ahead_ms(1_000, 1_100), 0, "an older host");
        assert_eq!(said(Some(500)).clock_ahead_ms(1_000, 500), 0, "our clock was set back meanwhile");
    }

    #[test]
    fn a_host_that_shows_its_screen_says_so_and_an_older_one_reads_as_not_showing_it() {
        let wire = serde_json::to_value(Hello::ours("0.1.0").with(Feature::Screen, true)).unwrap();
        assert!(serde_json::from_value::<Hello>(wire).unwrap().has(Feature::Screen));
        assert!(!Hello::ours("0.1.0").with(Feature::Screen, false).has(Feature::Screen));
    }

    #[test]
    fn a_host_that_supports_board_says_so_and_an_older_one_reads_as_not_supporting_it() {
        let wire = serde_json::to_value(Hello::ours("0.1.0").with(Feature::Board, true)).unwrap();
        assert!(serde_json::from_value::<Hello>(wire).unwrap().has(Feature::Board));
        let older: Hello = serde_json::from_str(r#"{"lowest":2,"highest":2,"build":"0.1.0"}"#).unwrap();
        assert!(!older.has(Feature::Board));
        let older: Hello = serde_json::from_str(r#"{"lowest":2,"highest":2,"build":"0.1.0"}"#).unwrap();
        assert!(!older.has(Feature::Screen));
    }

    #[test]
    fn a_host_that_chooses_branches_says_so_and_an_older_one_reads_as_not_choosing_them() {
        let wire = serde_json::to_value(Hello::ours("0.1.0")).unwrap();
        assert!(serde_json::from_value::<Hello>(wire).unwrap().has(Feature::Branches));
        let older: Hello = serde_json::from_str(r#"{"lowest":2,"highest":2,"build":"0.1.0"}"#).unwrap();
        assert!(!older.has(Feature::Branches));
    }

    #[test]
    fn a_host_that_supports_managed_repos_says_so_and_an_older_one_reads_as_not_supporting_it() {
        let wire = serde_json::to_value(Hello::ours("0.1.0")).unwrap();
        assert!(serde_json::from_value::<Hello>(wire).unwrap().has(Feature::ManagedRepos));
        let older: Hello = serde_json::from_str(r#"{"lowest":2,"highest":2,"build":"0.1.0"}"#).unwrap();
        assert!(!older.has(Feature::ManagedRepos));
    }

    #[test]
    fn peers_with_no_version_in_common_do_not_agree() {
        assert_eq!(agree(&speaks(1, 2), &speaks(3, 4)), None);
    }

    #[test]
    fn a_hello_from_a_newer_peer_still_reads() {
        let newer = r#"{"lowest":2,"highest":3,"build":"0.9.0","features":["x"],"added_later":true}"#;
        let hello: Hello = serde_json::from_str(newer).unwrap();
        assert_eq!(hello.highest, 3);
        assert_eq!(agree(&Hello::ours("0.1.0"), &hello), Some(2));
    }

    #[test]
    fn a_peer_from_before_sessions_were_named_so_is_told_to_update() {
        assert_eq!(agree(&Hello::ours("0.1.0"), &speaks(1, 1)), None);
    }
}
