//! Desktop automation scoping for each session's agent, when `agent-desktop` is on the PATH the
//! host was given. Alton does not ship it: the agent drives it from the shell, and Alton scopes
//! its snapshot namespace to the session so concurrent sessions do not collide on refs.

use std::ffi::OsString;

use alton_proto::SessionId;

use super::catalog::on_path;

const SESSION: &str = "AGENT_DESKTOP_SESSION";
/// `agent-desktop` requires session IDs to be 1-64 characters of `[A-Za-z0-9_-]`.
const MAX_SESSION_LEN: usize = 64;

/// A session's `agent-desktop` scope: gives its agent a session-isolated snapshot namespace via
/// `AGENT_DESKTOP_SESSION`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Desktop {
    env: Vec<(&'static str, OsString)>,
}

impl Desktop {
    /// The session's desktop automation scope, when `agent-desktop` is on the PATH.
    pub(crate) fn for_session(session: &SessionId) -> Option<Desktop> {
        on_path("agent-desktop")?;
        Some(Desktop::new(session))
    }

    fn new(session: &SessionId) -> Desktop {
        let namespace = session_namespace(&session.0);
        Desktop { env: vec![(SESSION, OsString::from(namespace))] }
    }

    /// What the session's agent is started with, so its `agent-desktop` snapshots stay isolated
    /// from other Alton sessions.
    pub(super) fn env(&self) -> &[(&'static str, OsString)] {
        &self.env
    }
}

/// Builds a valid `agent-desktop` session ID (`1..=64` chars of ASCII letters, digits, `-`, `_`).
fn session_namespace(id: &str) -> String {
    let mut out = String::from("alton-");
    for ch in id.chars() {
        if out.len() >= MAX_SESSION_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        } else {
            out.push('-');
        }
    }
    if out.len() == "alton-".len() {
        out.push_str("session");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_gets_its_own_agent_desktop_namespace() {
        let desktop = Desktop::new(&SessionId("w8".to_owned()));
        let env: Vec<(&str, &str)> = desktop.env().iter().map(|(k, v)| (*k, v.to_str().unwrap())).collect();
        assert_eq!(env, [(SESSION, "alton-w8")]);
    }

    #[test]
    fn session_namespace_stays_within_agent_desktop_id_rules() {
        assert_eq!(session_namespace("w1179"), "alton-w1179");
        assert_eq!(session_namespace("bad/id:1"), "alton-bad-id-1");
        assert_eq!(session_namespace(""), "alton-session");
        let long = session_namespace(&"a".repeat(100));
        assert_eq!(long.len(), MAX_SESSION_LEN);
        assert!(long.starts_with("alton-"));
    }
}
