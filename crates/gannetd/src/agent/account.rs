//! How an agent signs in, past the ways its ACP server offers in a terminal, and how it says who is
//! signed in. Each sign-in is the agent's own program, run where the person answers it, so Gannet
//! never holds what an agent signs in with.

use std::{collections::BTreeMap, ffi::OsStr, path::{Path, PathBuf}, time::Duration};

use gannet_proto::SignIn;
use serde_json::Value;

use super::install::on_path;
use crate::projects::home_dir;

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
///
/// Claude Code caches `subscriptionType` and `planTier` in `.credentials.json` at sign-in time and
/// does not always refresh them after a plan change, whereas `~/.claude.json` (`oauthAccount`) is
/// refreshed from Anthropic's profile API. When both match the same account, prefer the fresher
/// profile tier.
fn claude(said: &str) -> Option<Account> {
    let json = &said[said.find('{')?..=said.rfind('}')?];
    let told: Value = serde_json::from_str(json).ok()?;
    let profile = (told["loggedIn"].as_bool() == Some(true) && told["authMethod"].as_str() == Some("claude.ai"))
        .then(|| claude_profile(told["configDirectory"].as_str()))
        .flatten();
    claude_with_profile(&told, profile.as_ref())
}

fn claude_with_profile(told: &Value, profile: Option<&Value>) -> Option<Account> {
    let signed_in = told["loggedIn"].as_bool()?;
    let plan = profile
        .and_then(|profile| claude_profile_plan(told, profile))
        .unwrap_or_else(|| {
            match (told["planTier"].as_str(), told["subscriptionType"].as_str(), told["authMethod"].as_str()) {
                (Some(tier), ..) if !tier.is_empty() => worded(tier),
                (_, Some(kind), _) if !kind.is_empty() => worded(kind),
                (.., Some("console")) => "Anthropic Console".to_owned(),
                _ => String::new(),
            }
        });
    let email = told["email"].as_str().unwrap_or_default();
    let who = [email, plan.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    Some(Account { signed_in: Some(signed_in), who: if signed_in { who } else { String::new() } })
}

fn claude_profile(config_dir: Option<&str>) -> Option<Value> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Some(dir) = config_dir.map(str::trim).filter(|dir| !dir.is_empty()) {
        let dir = Path::new(dir);
        paths.push(dir.join(".claude.json"));
        if dir.file_name() == Some(OsStr::new(".claude"))
            && let Some(parent) = dir.parent()
        {
            paths.push(parent.join(".claude.json"));
        }
    }
    if let Some(home) = home_dir() {
        let default = home.join(".claude.json");
        if !paths.contains(&default) {
            paths.push(default);
        }
    }
    for path in paths {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        if let Ok(value) = serde_json::from_str::<Value>(&text) {
            return Some(value);
        }
    }
    None
}

fn claude_profile_plan(told: &Value, profile: &Value) -> Option<String> {
    let oauth = profile.get("oauthAccount")?;
    let email = told["email"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let profile_email = oauth["emailAddress"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let org = told["orgId"].as_str().map(str::trim).filter(|s| !s.is_empty());
    let profile_org = oauth["organizationUuid"].as_str().map(str::trim).filter(|s| !s.is_empty());

    let mut matched = false;
    if let (Some(a), Some(b)) = (email, profile_email) {
        if !a.eq_ignore_ascii_case(b) {
            return None;
        }
        matched = true;
    }
    if let (Some(a), Some(b)) = (org, profile_org) {
        if a != b {
            return None;
        }
        matched = true;
    }
    if !matched {
        return None;
    }

    for field in ["userRateLimitTier", "organizationRateLimitTier"] {
        if let Some(tier) = oauth[field].as_str().and_then(claude_rate_limit_tier) {
            return Some(tier);
        }
    }
    oauth["organizationType"].as_str().and_then(claude_org_type)
}

fn claude_rate_limit_tier(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("default_claude_").or_else(|| lower.strip_prefix("claude_")).unwrap_or(&lower);
    if rest.is_empty() || rest == "ai" {
        return None;
    }
    Some(worded(rest))
}

fn claude_org_type(raw: &str) -> Option<String> {
    let lower = raw.trim().to_ascii_lowercase();
    let rest = lower.strip_prefix("claude_").unwrap_or(&lower);
    if rest.is_empty() || rest == "ai" || rest == "individual" {
        return None;
    }
    Some(worded(rest))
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

    #[test]
    fn claude_prefers_fresh_profile_tier_over_stale_sign_in_tier() {
        let stale: Value = serde_json::from_str(
            r#"{ "loggedIn": true, "authMethod": "claude.ai", "email": "ada@example.com",
                 "orgId": "org-1", "subscriptionType": "max", "planTier": "max_20x" }"#,
        )
        .unwrap();
        let downgraded: Value = serde_json::from_str(
            r#"{ "oauthAccount": { "emailAddress": "ada@example.com", "organizationUuid": "org-1",
                 "organizationType": "claude_pro", "organizationRateLimitTier": "default_claude_ai",
                 "userRateLimitTier": null } }"#,
        )
        .unwrap();
        assert_eq!(
            claude_with_profile(&stale, Some(&downgraded)).unwrap().who,
            "ada@example.com \u{b7} Pro"
        );

        let max_5x: Value = serde_json::from_str(
            r#"{ "oauthAccount": { "emailAddress": "ada@example.com", "organizationUuid": "org-1",
                 "organizationType": "claude_max", "organizationRateLimitTier": "default_claude_max_5x" } }"#,
        )
        .unwrap();
        assert_eq!(
            claude_with_profile(&stale, Some(&max_5x)).unwrap().who,
            "ada@example.com \u{b7} Max 5x"
        );

        let other_account: Value = serde_json::from_str(
            r#"{ "oauthAccount": { "emailAddress": "other@example.com", "organizationUuid": "org-2",
                 "organizationType": "claude_pro", "organizationRateLimitTier": "default_claude_ai" } }"#,
        )
        .unwrap();
        assert_eq!(
            claude_with_profile(&stale, Some(&other_account)).unwrap().who,
            "ada@example.com \u{b7} Max 20x",
            "a profile for a different account must not override auth status"
        );
    }
}
