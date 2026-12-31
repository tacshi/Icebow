//! What an agent remembers of a session, as its own app keeps it, taken from one computer to another:
//! the session goes on there as if it had never been anywhere else. Only for agents known to pick it
//! up; any other is told what came before.

mod agy;
mod claude;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use super::{antigravity, is_antigravity_command, is_claude_command};
use crate::{
    files::{Repath, carry::parcel::Parcel},
    projects::home_dir,
};

/// What an agent remembers of a session, on its way to another computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Remembered {
    /// What the agent knows the session by.
    pub session: String,
    /// The folder it was kept in there, for an agent whose memory names it and can be changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kept_in: Option<String>,
}

/// The memory of an agent that can go on from it on another computer, by the folder it is kept in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Memory {
    Claude(PathBuf),
    Antigravity(PathBuf),
}

impl Memory {
    /// The memory of the agent that `command` starts with `env`, if it is one that can be taken along.
    pub(crate) fn of(command: &[String], env: &BTreeMap<String, String>) -> Option<Self> {
        if is_claude_command(command) {
            claude::folder(env).map(Self::Claude)
        } else if is_antigravity_command(command) {
            antigravity::data_folder(command, home_dir().as_deref()).map(Self::Antigravity)
        } else {
            None
        }
    }

    /// What computers call it between them.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Claude(_) => "claude",
            Self::Antigravity(_) => "agy",
        }
    }

    /// Whether the agent still remembers `agent_session`: it clears what is old by itself.
    pub(crate) fn remembers(&self, agent_session: &str) -> bool {
        plain(agent_session).is_ok()
            && match self {
                Self::Claude(kept) => claude::remembers(kept, agent_session),
                Self::Antigravity(kept) => agy::remembers(kept, agent_session),
            }
    }

    /// Has what the agent remembers of `agent_session`, if anything, go along in `parcel`, and names the
    /// files it can do without that are too large for that. What has to be made for it is in the folder
    /// `out` until the parcel is written. The agent is not at work in it any more.
    pub(crate) fn pack(
        &self,
        agent_session: &str,
        out: &Path,
        parcel: &mut Parcel,
    ) -> Result<Option<(Remembered, Vec<String>)>> {
        plain(agent_session)?;
        if !self.remembers(agent_session) {
            return Ok(None);
        }
        let (kept_in, too_large) = match self {
            Self::Claude(kept) => (Some(claude::pack(kept, agent_session, parcel)?), Vec::new()),
            Self::Antigravity(kept) => (None, agy::pack(kept, agent_session, out, parcel)?),
        };
        let kept_in = kept_in.map(|folder| folder.to_string_lossy().into_owned());
        Ok(Some((Remembered { session: agent_session.to_owned(), kept_in }, too_large)))
    }

    /// Puts what [`Self::pack`] had go along, in the parcel opened in `came`, where the agent looks for
    /// it, for a session that works in `folder` here. The places it names are as they are here where
    /// that can be changed.
    pub(crate) fn unpack(&self, remembered: &Remembered, folder: &Path, came: &Path, places: &Repath) -> Result<()> {
        let Remembered { session, kept_in } = remembered;
        plain(session)?;
        match self {
            Self::Claude(kept) => claude::unpack(kept, session, kept_in.as_deref(), folder, came, places),
            Self::Antigravity(kept) => agy::unpack(kept, session, came),
        }
    }

    /// Clears what [`Self::unpack`] put where the agent looks for it, of a session that does not go on
    /// here.
    pub(crate) fn forget(&self, remembered: &Remembered, folder: &Path) {
        let agent_session = remembered.session.as_str();
        if plain(agent_session).is_err() {
            return;
        }
        match self {
            Self::Claude(kept) => claude::forget(kept, agent_session, folder),
            Self::Antigravity(kept) => agy::forget(kept, agent_session),
        }
    }
}

fn plain(agent_session: &str) -> Result<()> {
    let letters = agent_session.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if agent_session.is_empty() || !letters {
        bail!("its agent names the session in a way that cannot be taken along")
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_agents_known_to_pick_it_up_have_a_memory_to_take_along() {
        let at = std::env::temp_dir();
        let of = |command: &[&str]| {
            let command: Vec<String> = command.iter().map(|word| (*word).to_owned()).collect();
            let env = BTreeMap::from([("CLAUDE_CONFIG_DIR".to_owned(), at.to_string_lossy().into_owned())]);
            Memory::of(&command, &env)
        };
        assert_eq!(of(&["claude-agent-acp"]), Some(Memory::Claude(at.clone())));
        let agy = of(&["/opt/agy", "acp", "--gemini-dir", &at.to_string_lossy()]);
        assert_eq!(agy, Some(Memory::Antigravity(at.join("antigravity-cli"))));
        assert_eq!(agy.unwrap().kind(), "agy");
        assert_eq!(of(&["codex-acp"]), None);
    }

    #[test]
    fn a_name_that_leads_elsewhere_is_no_session() {
        let memory = Memory::Antigravity("kept".into());
        assert!(!memory.remembers("../s-1"));
        assert!(memory.pack("../s-1", Path::new("out"), &mut Parcel::default()).is_err());
    }
}
