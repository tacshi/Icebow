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
}

const EVENT_PARTS: &str = "event_parts";
const RESPONSE_PARTS: &str = "response_parts";
const SCREEN: &str = "screen";
const BRANCHES: &str = "branches";
const JOBS: &str = "jobs";
const DEFLATE: &str = "deflate";
const LIGHT_ERRAND: &str = "light_errand";

impl Hello {
    pub fn ours(build: impl Into<String>) -> Self {
        let features = vec![EVENT_PARTS.into(), RESPONSE_PARTS.into(), BRANCHES.into(), DEFLATE.into()];
        Self { lowest: 2, highest: 2, build: build.into(), features, name: None, home: None }
    }

    fn has(&self, feature: &str) -> bool {
        self.features.iter().any(|known| known == feature)
    }

    fn with_feature(mut self, enabled: bool, feature: &str) -> Self {
        if enabled && !self.has(feature) {
            self.features.push(feature.into());
        }
        self
    }

    /// Whether a new session's branch can be chosen: `Saying::branching` and `Call::Branches`.
    pub fn chooses_branches(&self) -> bool {
        self.has(BRANCHES)
    }

    pub fn shows_screen(&self) -> bool {
        self.has(SCREEN)
    }

    pub fn running_jobs(self, runs: bool) -> Self {
        self.with_feature(runs, JOBS)
    }

    /// Whether this host runs agentless remote jobs (`jobs.start`, `jobs.status`, `jobs.stop`, `jobs.files`).
    pub fn runs_jobs(&self) -> bool {
        self.has(JOBS)
    }

    /// Whether this peer accepts raw-deflate compressed frames (`COMPRESSED_FLAG` in length header).
    pub fn supports_deflate(&self) -> bool {
        self.has(DEFLATE)
    }

    pub fn light_errand(self, enabled: bool) -> Self {
        self.with_feature(enabled, LIGHT_ERRAND)
    }

    /// Whether this host supports lightweight errand RPCs (`host.describe`, `host.brief_settings`,
    /// and `shell.subscribe_light`).
    pub fn supports_light_errand(&self) -> bool {
        self.has(LIGHT_ERRAND)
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
        Hello { lowest, highest, build: "test".into(), features: Vec::new(), name: None, home: None }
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
    fn a_host_that_shows_its_screen_says_so_and_an_older_one_reads_as_not_showing_it() {
        let wire = serde_json::to_value(Hello::ours("0.1.0").with_feature(true, SCREEN)).unwrap();
        assert!(serde_json::from_value::<Hello>(wire).unwrap().shows_screen());
        assert!(!Hello::ours("0.1.0").with_feature(false, SCREEN).shows_screen());
        let older: Hello = serde_json::from_str(r#"{"lowest":2,"highest":2,"build":"0.1.0"}"#).unwrap();
        assert!(!older.shows_screen());
    }

    #[test]
    fn a_host_that_chooses_branches_says_so_and_an_older_one_reads_as_not_choosing_them() {
        let wire = serde_json::to_value(Hello::ours("0.1.0")).unwrap();
        assert!(serde_json::from_value::<Hello>(wire).unwrap().chooses_branches());
        let older: Hello = serde_json::from_str(r#"{"lowest":2,"highest":2,"build":"0.1.0"}"#).unwrap();
        assert!(!older.chooses_branches());
    }

    #[test]
    fn a_host_that_runs_jobs_says_so_and_an_older_one_reads_as_not_running_them() {
        let wire = serde_json::to_value(Hello::ours("0.1.0").running_jobs(true)).unwrap();
        assert!(serde_json::from_value::<Hello>(wire).unwrap().runs_jobs());
        assert!(!Hello::ours("0.1.0").running_jobs(false).runs_jobs());
        let older: Hello = serde_json::from_str(r#"{"lowest":2,"highest":2,"build":"0.1.0"}"#).unwrap();
        assert!(!older.runs_jobs());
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
