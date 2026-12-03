//! How an agent signs in, past the ways its ACP server offers in a terminal, and how it says who is
//! signed in. Each sign-in is the agent's own program, run where the person answers it, so Gannet
//! never holds what an agent signs in with.

use std::{collections::BTreeMap, path::Path, time::Duration};

use gannet_proto::SignIn;
use serde_json::Value;

use super::install::on_path;

/// A way an agent signs in, with all it runs: the program, its arguments, and what is set for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Login {
    pub way: SignIn,
    pub argv: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Whether an agent is signed in, and as whom, as its own program said.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Account {
    pub signed_in: Option<bool>,
    pub who: String,
}

pub(super) const CLAUDE: &str = "claude-agent-acp";
pub(super) const CODEX: &str = "codex-acp";
pub(super) const AGY: &str = "agy";
const ASKED_FOR: Duration = Duration::from_secs(15);

/// Codex's ACP server offers no sign-in in a terminal; its CLI signs in with a one-time code,
/// entered on a page any phone or computer can open.
pub(crate) fn own_login(id: &str, server: &[String]) -> Option<Login> {
    if id != CODEX {
        return None;
    }
    let mut argv = codex_cli(server)?;
    argv.extend(["login", "--device-auth"].map(str::to_owned));
    let way = SignIn {
        id: format!("{CODEX}-device"),
        name: "ChatGPT".to_owned(),
        about: "A one-time code, entered on a page any phone or computer can open.".to_owned(),
    };
    Some(Login { way, argv, env: BTreeMap::new() })
}

/// Codex's CLI: the person's own, or the one its ACP server came with, beside its script.
pub(super) fn codex_cli(server: &[String]) -> Option<Vec<String>> {
    if let Some(own) = on_path("codex") {
        return Some(vec![own.to_string_lossy().into_owned()]);
    }
    let script = std::fs::canonicalize(server.first()?).ok()?;
    let beside = |folder: &Path| folder.join("node_modules").join("@openai").join("codex").join("bin").join("codex.js");
    let launcher = script.ancestors().map(beside).find(|launcher| launcher.is_file())?;
    Some(vec!["node".to_owned(), launcher.to_string_lossy().into_owned()])
}

/// What asks an agent who is signed in, for the agents that say: Claude Code's ACP server carries
/// Claude's CLI, and Codex has its own.
fn status_of(id: &str, server: &[String]) -> Option<Vec<String>> {
    let (mut argv, asks): (Vec<String>, &[&str]) = match id {
        CLAUDE => (server.to_vec(), &["--cli", "auth", "status"]),
        CODEX => (codex_cli(server)?, &["login", "status"]),
        _ => return None,
    };
    argv.extend(asks.iter().map(|word| (*word).to_owned()));
    Some(argv)
}

/// What signs an agent out, for the agents whose CLI supports it.
pub(crate) fn logout_of(id: &str, server: &[String]) -> Option<Vec<String>> {
    let (mut argv, asks): (Vec<String>, &[&str]) = match id {
        CLAUDE => (server.to_vec(), &["--cli", "auth", "logout"]),
        CODEX => (codex_cli(server)?, &["logout"]),
        _ => return None,
    };
    argv.extend(asks.iter().map(|word| (*word).to_owned()));
    Some(argv)
}

/// Signs an agent out using its own CLI.
pub(crate) async fn sign_out(id: &str, server: &[String]) -> anyhow::Result<()> {
    let Some(argv) = logout_of(id, server) else {
        anyhow::bail!("This agent does not support signing out from Gannet.");
    };
    let (program, args) = argv.split_first().ok_or_else(|| anyhow::anyhow!("Missing sign-out command."))?;
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let out = tokio::time::timeout(ASKED_FOR, cmd.output())
        .await
        .map_err(|_| anyhow::anyhow!("Signing out timed out."))??;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        if detail.is_empty() {
            anyhow::bail!("Sign out exited with status {}.", out.status);
        }
        anyhow::bail!("{detail}");
    }
    Ok(())
}

/// Asks an agent who is signed in, when it says; `None` for one that does not, or did not answer.
pub(crate) async fn ask(id: &str, server: &[String]) -> Option<Account> {
    let argv = status_of(id, server)?;
    let (program, args) = argv.split_first()?;
    let mut asking = tokio::process::Command::new(program);
    asking.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
    let told = tokio::time::timeout(ASKED_FOR, asking.output()).await.ok()?.ok()?;
    let said = [told.stdout, told.stderr].map(|said| String::from_utf8_lossy(&said).into_owned()).join("\n");
    read(id, &said)
}

fn read(id: &str, said: &str) -> Option<Account> {
    match id {
        CLAUDE => claude(said),
        CODEX => Some(codex(said)),
        _ => None,
    }
}

/// Claude's `auth status` prints JSON: whether it is logged in, the email, and the plan.
fn claude(said: &str) -> Option<Account> {
    let json = &said[said.find('{')?..=said.rfind('}')?];
    let told: Value = serde_json::from_str(json).ok()?;
    let signed_in = told["loggedIn"].as_bool()?;
    let plan = match (told["planTier"].as_str(), told["subscriptionType"].as_str(), told["authMethod"].as_str()) {
        (Some(tier), ..) if !tier.is_empty() => worded(tier),
        (_, Some(kind), _) if !kind.is_empty() => worded(kind),
        (.., Some("console")) => "Anthropic Console".to_owned(),
        _ => String::new(),
    };
    let email = told["email"].as_str().unwrap_or_default();
    let who = [email, plan.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    Some(Account { signed_in: Some(signed_in), who: if signed_in { who } else { String::new() } })
}

/// `max_20x` as a person reads it: Max 20x.
fn worded(tier: &str) -> String {
    let mut words = tier.split('_').filter(|word| !word.is_empty()).map(|word| {
        let mut letters = word.chars();
        letters.next().map(|first| first.to_uppercase().chain(letters).collect::<String>()).unwrap_or_default()
    });
    let first = words.next().unwrap_or_default();
    std::iter::once(first).chain(words.map(|word| word.to_lowercase())).collect::<Vec<_>>().join(" ")
}

/// Codex's `login status` says how it is logged in, or that it is not; never the key itself.
fn codex(said: &str) -> Account {
    let said = said.trim();
    if said.contains("Not logged in") {
        return Account { signed_in: Some(false), who: String::new() };
    }
    let Some(how) = said.lines().find_map(|line| line.trim().strip_prefix("Logged in using ")) else {
        return Account::default();
    };
    let who = match how {
        how if how.starts_with("ChatGPT") => "ChatGPT",
        how if how.to_lowercase().contains("api key") => "API key",
        _ => "",
    };
    Account { signed_in: Some(true), who: who.to_owned() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claude_says_its_email_and_plan_and_codex_how_it_signed_in_never_the_key() {
        let claude_said = r#"{ "loggedIn": true, "authMethod": "claude.ai", "email": "ada@example.com",
            "subscriptionType": "max", "planTier": "max_20x" }"#;
        let signed = Account { signed_in: Some(true), who: "ada@example.com \u{b7} Max 20x".to_owned() };
        assert_eq!(read(CLAUDE, claude_said), Some(signed));
        let console = r#"{ "loggedIn": true, "authMethod": "console", "email": "ada@example.com" }"#;
        assert_eq!(read(CLAUDE, console).unwrap().who, "ada@example.com \u{b7} Anthropic Console");
        assert_eq!(
            read(CLAUDE, r#"{ "loggedIn": false }"#),
            Some(Account { signed_in: Some(false), who: String::new() })
        );
        assert_eq!(read(CLAUDE, "not JSON"), None, "an answer it cannot read says nothing");
        assert_eq!(read(CODEX, "Logged in using ChatGPT\n").unwrap().who, "ChatGPT");
        let key = read(CODEX, "Logged in using an API key - sk-proj-***ABCD").unwrap();
        assert_eq!(key, Account { signed_in: Some(true), who: "API key".to_owned() });
        assert_eq!(read(CODEX, "Not logged in").unwrap().signed_in, Some(false));
        assert_eq!(read(CODEX, "Error: config.toml is broken"), Some(Account::default()));
        assert_eq!(read("agy", "anything"), None);
    }

    #[test]
    fn only_codex_has_a_sign_in_of_its_own_beside_its_acp_server() {
        assert_eq!(own_login("agy", &["agy".to_owned(), "acp".to_owned()]), None);
        assert_eq!(status_of("agy", &["agy".to_owned()]), None);
        let claude = status_of(CLAUDE, &["/opt/claude-agent-acp".to_owned()]).unwrap();
        assert_eq!(claude, ["/opt/claude-agent-acp", "--cli", "auth", "status"]);
        let claude_out = logout_of(CLAUDE, &["/opt/claude-agent-acp".to_owned()]).unwrap();
        assert_eq!(claude_out, ["/opt/claude-agent-acp", "--cli", "auth", "logout"]);
        assert_eq!(logout_of("agy", &["agy".to_owned(), "acp".to_owned()]), None);
    }
}
