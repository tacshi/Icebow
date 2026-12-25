//! How an agent signs in, past the ways its ACP server offers in a terminal, and how it says who is
//! signed in. Each sign-in is the agent's own program, run where the person answers it, so Icebow
//! never holds what an agent signs in with.

use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

use icebow_proto::SignIn;
use serde_json::Value;

use super::install::on_path;
use crate::{machine::program::is_executable, projects::home_dir};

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
const GROK: &str = "grok";
const ASKED_FOR: Duration = Duration::from_secs(15);

/// The program that is also its own ACP server, with `args` in place of the ones that serve.
fn beside_serving(server: &[String], args: &[&str]) -> Option<Vec<String>> {
    let program = server.first()?.clone();
    Some(std::iter::once(program).chain(args.iter().map(|arg| (*arg).to_owned())).collect())
}

/// Codex's and Grok Build's ACP servers offer no sign-in in a terminal; their CLIs sign in with a
/// one-time code, entered on a page any phone or computer can open.
pub(crate) fn own_login(id: &str, server: &[String], prefer_global: bool, cli_override: Option<&str>) -> Option<Login> {
    let (program, name) = match id {
        CODEX => (codex_cli(server, prefer_global, cli_override)?, "ChatGPT"),
        GROK => (beside_serving(server, &[])?, "Grok"),
        _ => return None,
    };
    let argv = program.into_iter().chain(["login", "--device-auth"].map(str::to_owned)).collect();
    let way = SignIn {
        id: format!("{id}-device"),
        name: name.to_owned(),
        about: "A one-time code, entered on a page any phone or computer can open.".to_owned(),
    };
    Some(Login { way, argv, env: BTreeMap::new() })
}

fn bundled_codex_cli(server: &[String]) -> Option<Vec<String>> {
    let script = std::fs::canonicalize(server.first()?).ok()?;
    let beside = |folder: &Path| folder.join("node_modules").join("@openai").join("codex").join("bin").join("codex.js");
    let launcher = script.ancestors().map(beside).find(|launcher| launcher.is_file())?;
    Some(vec!["node".to_owned(), launcher.to_string_lossy().into_owned()])
}

fn sibling_codex_cli(server: &[String]) -> Option<Vec<String>> {
    let first = server.first()?;
    let path = Path::new(first);
    let dir = path.parent().filter(|parent| !parent.as_os_str().is_empty())?;
    let endings: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    let sibling =
        endings.iter().map(|ending| dir.join(format!("codex{ending}"))).find(|candidate| is_executable(candidate))?;
    Some(vec![sibling.to_string_lossy().into_owned()])
}

/// Codex's CLI: honors an explicit `cli_override` first, then prefers the sibling/global `codex`
/// binary when `prefer_global` is set, or the one bundled beside its ACP server first when
/// Icebow's managed copy is active (falling back either way).
pub(super) fn codex_cli(server: &[String], prefer_global: bool, cli_override: Option<&str>) -> Option<Vec<String>> {
    if let Some(cli) = cli_override.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(vec![cli.to_owned()]);
    }
    if prefer_global {
        if let Some(sibling) = sibling_codex_cli(server) {
            return Some(sibling);
        }
        if let Some(own) = on_path("codex") {
            return Some(vec![own.to_string_lossy().into_owned()]);
        }
        bundled_codex_cli(server)
    } else {
        if let Some(bundled) = bundled_codex_cli(server) {
            return Some(bundled);
        }
        if let Some(own) = on_path("codex") {
            return Some(vec![own.to_string_lossy().into_owned()]);
        }
        sibling_codex_cli(server)
    }
}

/// Candidate Claude Code CLI invocations in priority order: explicit `cli_override` first, then
/// global `claude` on PATH vs `<claude-agent-acp> --cli`, ordered by `prefer_global`.
pub(super) fn claude_cli_candidates(
    server: &[String],
    prefer_global: bool,
    cli_override: Option<&str>,
) -> Vec<Vec<String>> {
    let explicit = cli_override.map(str::trim).filter(|s| !s.is_empty()).map(|s| vec![s.to_owned()]);
    let global = on_path("claude").map(|own| vec![own.to_string_lossy().into_owned()]);
    let bundled = (!server.is_empty()).then(|| {
        let mut argv = server.to_vec();
        argv.push("--cli".to_owned());
        argv
    });
    let mut out = Vec::with_capacity(3);
    let mut push_unique = |candidate: Option<Vec<String>>| {
        if let Some(candidate) = candidate
            && !out.contains(&candidate)
        {
            out.push(candidate);
        }
    };
    push_unique(explicit);
    if prefer_global {
        push_unique(global);
        push_unique(bundled);
    } else {
        push_unique(bundled);
        push_unique(global);
    }
    out
}

fn status_candidates(id: &str, server: &[String], prefer_global: bool, cli_override: Option<&str>) -> Vec<Vec<String>> {
    match id {
        CLAUDE => claude_cli_candidates(server, prefer_global, cli_override)
            .into_iter()
            .map(|mut argv| {
                argv.extend(["auth", "status"].map(str::to_owned));
                argv
            })
            .collect(),
        CODEX => codex_cli(server, prefer_global, cli_override)
            .map(|mut argv| {
                argv.extend(["login", "status"].map(str::to_owned));
                argv
            })
            .into_iter()
            .collect(),
        GROK => beside_serving(server, &["models"]).into_iter().collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn can_sign_out(id: &str, server: &[String], prefer_global: bool, cli_override: Option<&str>) -> bool {
    !logout_candidates(id, server, prefer_global, cli_override).is_empty()
}

fn logout_candidates(id: &str, server: &[String], prefer_global: bool, cli_override: Option<&str>) -> Vec<Vec<String>> {
    match id {
        CLAUDE => claude_cli_candidates(server, prefer_global, cli_override)
            .into_iter()
            .map(|mut argv| {
                argv.extend(["auth", "logout"].map(str::to_owned));
                argv
            })
            .collect(),
        CODEX => codex_cli(server, prefer_global, cli_override)
            .map(|mut argv| {
                argv.push("logout".to_owned());
                argv
            })
            .into_iter()
            .collect(),
        GROK => beside_serving(server, &["logout"]).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// Signs an agent out using its own CLI.
pub(crate) async fn sign_out(
    id: &str,
    server: &[String],
    prefer_global: bool,
    cli_override: Option<&str>,
) -> anyhow::Result<()> {
    let candidates = logout_candidates(id, server, prefer_global, cli_override);
    if candidates.is_empty() {
        anyhow::bail!("This agent does not support signing out from Icebow.");
    }
    let mut last_err = None;
    for argv in candidates {
        let Some((program, args)) = argv.split_first() else {
            continue;
        };
        let mut cmd = tokio::process::Command::new(program);
        crate::http::apply_proxy_env(&mut cmd);
        cmd.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
        let out = match tokio::time::timeout(ASKED_FOR, cmd.output()).await {
            Ok(Ok(out)) => out,
            Ok(Err(err)) => {
                last_err = Some(anyhow::anyhow!(err));
                continue;
            }
            Err(_) => {
                last_err = Some(anyhow::anyhow!("Signing out timed out."));
                continue;
            }
        };
        if out.status.success() {
            return Ok(());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        last_err = Some(if detail.is_empty() {
            anyhow::anyhow!("Sign out exited with status {}.", out.status)
        } else {
            anyhow::anyhow!("{detail}")
        });
    }
    Err(last_err.unwrap_or_else(|| anyhow::anyhow!("Missing sign-out command.")))
}

/// Asks an agent who is signed in, when it says; `None` for one that does not, or did not answer.
pub(crate) async fn ask(
    id: &str,
    server: &[String],
    prefer_global: bool,
    cli_override: Option<&str>,
) -> Option<Account> {
    for argv in status_candidates(id, server, prefer_global, cli_override) {
        let Some((program, args)) = argv.split_first() else { continue };
        let mut asking = tokio::process::Command::new(program);
        crate::http::apply_proxy_env(&mut asking);
        asking.args(args).stdin(std::process::Stdio::null()).kill_on_drop(true);
        let Ok(Ok(told)) = tokio::time::timeout(ASKED_FOR, asking.output()).await else { continue };
        let said = [told.stdout, told.stderr].map(|said| String::from_utf8_lossy(&said).into_owned()).join("\n");
        if let Some(account) = read(id, &said) {
            return Some(account);
        }
    }
    None
}

fn read(id: &str, said: &str) -> Option<Account> {
    match id {
        CLAUDE => claude(said),
        CODEX => Some(codex(said)),
        GROK => grok(said),
        _ => None,
    }
}

/// `grok models` says first how it is signed in, or that it is not.
fn grok(said: &str) -> Option<Account> {
    said.lines().map(str::trim).find_map(|line| {
        let signed = |signed_in: bool, who: &str| Some(Account { signed_in: Some(signed_in), who: who.to_owned() });
        if line == "You are not authenticated." {
            signed(false, "")
        } else if let Some(host) = line.strip_prefix("You are logged in with ") {
            signed(true, host.trim_end_matches('.'))
        } else if line == "You are using XAI_API_KEY." {
            signed(true, "XAI_API_KEY")
        } else if line == "You are authenticated via deployment key." || line.ends_with("is using its own API key.") {
            signed(true, "API key")
        } else {
            None
        }
    })
}

/// Claude's `auth status` prints JSON: whether it is logged in, the email, and the plan.
///
/// Claude Code caches `subscriptionType` and `planTier` in `.credentials.json` at sign-in time and
/// does not always refresh them after a plan change, whereas `~/.claude.json` (`oauthAccount`) is
/// refreshed from Anthropic's profile API. When both match the same account, prefer the fresher
/// profile tier.
fn claude(said: &str) -> Option<Account> {
    let start = said.find('{')?;
    let end = said.rfind('}')?;
    let json = said.get(start..=end)?;
    let told: Value = serde_json::from_str(json).ok()?;
    let profile = (told["loggedIn"].as_bool() == Some(true) && told["authMethod"].as_str() == Some("claude.ai"))
        .then(|| claude_profile(told["configDirectory"].as_str()))
        .flatten();
    claude_with_profile(&told, profile.as_ref())
}

fn claude_with_profile(told: &Value, profile: Option<&Value>) -> Option<Account> {
    let signed_in = told["loggedIn"].as_bool()?;
    let plan = profile.and_then(|profile| claude_profile_plan(told, profile)).unwrap_or_else(|| {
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
    fn grok_signs_in_out_and_says_who_through_its_own_program() {
        let server = ["/opt/grok", "agent", "stdio"].map(str::to_owned);
        let login = own_login(GROK, &server, true, None).expect("Grok has a sign-in");
        assert_eq!(login.argv, ["/opt/grok", "login", "--device-auth"]);
        assert_eq!(status_candidates(GROK, &server, true, None), [["/opt/grok", "models"]]);
        assert_eq!(logout_candidates(GROK, &server, true, None), [["/opt/grok", "logout"]]);

        let said = |text: &str| read(GROK, text).map(|account| (account.signed_in, account.who));
        assert_eq!(said("You are not authenticated.\n\nDefault model: grok-4.6"), Some((Some(false), String::new())));
        assert_eq!(said("You are logged in with grok.com."), Some((Some(true), "grok.com".into())));
        assert_eq!(said("error: could not reach the server"), None);
    }

    #[test]
    fn only_codex_and_grok_have_a_sign_in_of_their_own_beside_their_acp_servers() {
        assert_eq!(own_login("agy", &["agy".to_owned(), "acp".to_owned()], true, None), None);
        assert!(status_candidates("agy", &["agy".to_owned()], true, None).is_empty());
        let claude = status_candidates(CLAUDE, &["/opt/claude-agent-acp".to_owned()], false, None);
        assert_eq!(
            claude.first().map(Vec::as_slice),
            Some(["/opt/claude-agent-acp", "--cli", "auth", "status"].map(str::to_owned).as_slice())
        );
        let claude_override =
            status_candidates(CLAUDE, &["/opt/claude-agent-acp".to_owned()], false, Some("/custom/claude"));
        assert_eq!(
            claude_override.first().map(Vec::as_slice),
            Some(["/custom/claude", "auth", "status"].map(str::to_owned).as_slice())
        );
        let codex_override = own_login(CODEX, &["/opt/codex-acp".to_owned()], false, Some("/opt/homebrew/bin/codex"));
        assert_eq!(
            codex_override.map(|l| l.argv),
            Some(vec!["/opt/homebrew/bin/codex".into(), "login".into(), "--device-auth".into()])
        );
        let claude_out = logout_candidates(CLAUDE, &["/opt/claude-agent-acp".to_owned()], false, None);
        assert_eq!(
            claude_out.first().map(Vec::as_slice),
            Some(["/opt/claude-agent-acp", "--cli", "auth", "logout"].map(str::to_owned).as_slice())
        );
        assert!(logout_candidates("agy", &["agy".to_owned(), "acp".to_owned()], true, None).is_empty());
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
        assert_eq!(claude_with_profile(&stale, Some(&downgraded)).unwrap().who, "ada@example.com \u{b7} Pro");

        let max_5x: Value = serde_json::from_str(
            r#"{ "oauthAccount": { "emailAddress": "ada@example.com", "organizationUuid": "org-1",
                 "organizationType": "claude_max", "organizationRateLimitTier": "default_claude_max_5x" } }"#,
        )
        .unwrap();
        assert_eq!(claude_with_profile(&stale, Some(&max_5x)).unwrap().who, "ada@example.com \u{b7} Max 5x");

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
