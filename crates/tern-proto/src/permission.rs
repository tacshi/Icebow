//! What a host's system has to allow before an agent can use the computer as a person at it
//! does: see the screen, use the mouse and keyboard, open every folder (`docs/protocol.md`,
//! "Permissions"). The answer to `permissions.list`.

use serde::{Deserialize, Serialize};

/// What a host's system allows the agents on it, as it stands now.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Permissions {
    /// What the system's own settings call the program they are allowed to: Tern's host as the
    /// system knows it ("ternd"), or the app that started the host. Every agent the host starts
    /// has what it has. Empty where the system asks nothing.
    #[serde(default)]
    pub program: String,
    /// What an agent may need allowed there, in the order the system's settings list them.
    /// None where the system asks nothing.
    #[serde(default)]
    pub needed: Vec<Permission>,
}

/// One thing a host's system allows a program, or does not.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Permission {
    /// What the host knows it by, to ask for it (`permissions.ask`).
    pub id: String,
    /// What the system's settings call it.
    pub name: String,
    /// What an agent can do with it, in a sentence.
    #[serde(default)]
    pub about: String,
    /// Whether the system allows it now, as a program the host starts finds it. `None` where
    /// the system does not say.
    #[serde(default)]
    pub allowed: Option<bool>,
    /// Where a person allows it in the system's settings, and how, while it is not allowed.
    /// Empty where there is nothing for them to do.
    #[serde(default)]
    pub how: String,
    /// Whether the host can ask the system for it on its own screen: the system's own question,
    /// or its settings opened where it is allowed.
    #[serde(default)]
    pub askable: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_host_did_not_say_of_a_permission_is_not_known() {
        let older: Permissions =
            serde_json::from_str(r#"{"needed":[{"id":"screen","name":"Screen Recording","later":1}]}"#).unwrap();
        let screen = &older.needed[0];
        assert_eq!((screen.id.as_str(), screen.allowed, screen.askable), ("screen", None, false));
        assert!(older.program.is_empty() && screen.how.is_empty());
    }
}
