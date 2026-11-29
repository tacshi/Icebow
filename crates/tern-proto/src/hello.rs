//! The first frame each way on the control stream.

use serde::{Deserialize, Serialize};

/// What a peer says about itself before anything else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// The lowest protocol version this peer speaks.
    pub lowest: u16,
    /// The highest protocol version this peer speaks.
    pub highest: u16,
    /// The peer's build, for a person reading a log.
    pub build: String,
    /// Optional features the peer has. Unknown names are ignored.
    #[serde(default)]
    pub features: Vec<String>,
    /// What the peer is called, for a person to read: a host says its machine's name, and a
    /// device shows that for its host. A peer may say none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Hello {
    /// This build's hello.
    /// Version 2: what was a Work is a session, in every method and field (`sessions.*`,
    /// `session`). A peer that speaks only 1 cannot be understood, and is told to update.
    pub fn ours(build: impl Into<String>) -> Self {
        Self { lowest: 2, highest: 2, build: build.into(), features: Vec::new(), name: None }
    }

    /// The same hello, saying what this peer is called.
    pub fn named(self, name: Option<String>) -> Self {
        Self { name, ..self }
    }
}

/// The version two peers use: the highest both speak. `None` when there is none, and the
/// connection must end with a message a person can act on.
pub fn agree(ours: &Hello, theirs: &Hello) -> Option<u16> {
    let highest = ours.highest.min(theirs.highest);
    let lowest = ours.lowest.max(theirs.lowest);
    (lowest <= highest).then_some(highest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaks(lowest: u16, highest: u16) -> Hello {
        Hello { lowest, highest, build: "test".into(), features: Vec::new(), name: None }
    }

    #[test]
    fn peers_use_the_highest_version_both_speak() {
        assert_eq!(agree(&speaks(1, 3), &speaks(2, 5)), Some(3));
        assert_eq!(agree(&speaks(1, 1), &speaks(1, 1)), Some(1));
    }

    #[test]
    fn a_peer_says_its_name_or_says_nothing_of_one() {
        let named = Hello::ours("0.1.0").named(Some("Ada's Mac".into()));
        let wire = serde_json::to_value(&named).unwrap();
        assert_eq!(wire["name"], "Ada's Mac");
        assert_eq!(serde_json::from_value::<Hello>(wire).unwrap(), named);
        // One with no name leaves the word out, as a peer from before names did.
        assert!(serde_json::to_value(Hello::ours("0.1.0")).unwrap().get("name").is_none());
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
