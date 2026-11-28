//! The agents a host can start by name: the ACP programs Mayfly knows, and whether each is
//! installed here. Which of them takes a Work's turns is its owner's choice (`host.rs`).

/// An agent a host can start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownAgent {
    /// What the host knows it by: the name of its program.
    pub id: String,
    /// What a person calls it.
    pub name: String,
    /// The command that starts it, speaking ACP on its standard input and output.
    pub command: Vec<String>,
    /// Whether its program is on this machine.
    pub found: bool,
}

/// The agents Mayfly knows by the name of their ACP program, in the order it prefers them.
const KNOWN: [(&str, &str); 2] = [("claude-agent-acp", "Claude Code"), ("codex-acp", "Codex")];

/// Whether a program called `name` is on this user's path. On Windows a program has an ending
/// (`.exe`, `.cmd`) its name is given without.
fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else { return false };
    let endings: &[&str] = if cfg!(windows) { &["", ".exe", ".cmd", ".bat"] } else { &[""] };
    std::env::split_paths(&path)
        .any(|folder| endings.iter().any(|ending| folder.join(format!("{name}{ending}")).is_file()))
}

impl KnownAgent {
    /// The agents Mayfly knows, each with whether it is installed on this machine.
    pub fn known() -> Vec<KnownAgent> {
        let known = |(id, name): (&str, &str)| KnownAgent {
            id: id.to_owned(),
            name: name.to_owned(),
            command: vec![id.to_owned()],
            found: on_path(id),
        };
        KNOWN.into_iter().map(known).collect()
    }
}

/// A command as a person writes it: a command line, or a JSON list when a part of it has a
/// space. `None` if nothing was written.
pub(crate) fn command_line(written: &str) -> Option<Vec<String>> {
    let written = written.trim();
    let listed = serde_json::from_str::<Vec<String>>(written).ok();
    let parts = listed.unwrap_or_else(|| written.split_whitespace().map(str::to_owned).collect());
    (!parts.is_empty()).then_some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_reads_as_a_line_or_as_a_list() {
        assert_eq!(command_line(" node  adapter.js "), Some(vec!["node".into(), "adapter.js".into()]));
        let listed = r#"["/Applications/My Agent/agent", "--acp"]"#;
        assert_eq!(command_line(listed), Some(vec!["/Applications/My Agent/agent".into(), "--acp".into()]));
        assert_eq!(command_line("  "), None);
        assert_eq!(command_line("[]"), None);
    }

    #[test]
    fn the_agents_mayfly_knows_are_claude_code_then_codex() {
        let known = KnownAgent::known();
        assert_eq!(known.iter().map(|agent| agent.name.as_str()).collect::<Vec<_>>(), ["Claude Code", "Codex"]);
        assert!(known.iter().all(|agent| agent.command == [agent.id.clone()]));
    }
}
