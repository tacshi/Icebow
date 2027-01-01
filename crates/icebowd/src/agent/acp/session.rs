//! Opening, probing, checking, and forking ACP sessions: capability greeting, terminal login
//! discovery, capturing early session-open notifications, and resuming or creating a session.

use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result};
use icebow_proto::{AgentCommand, AgentOption, Point, SignIn};
use serde_json::{Value, json};

use super::{
    now_ms,
    wire::{HELLO, Heard, OPEN, Refused, Wire, refusal, unable},
};
use crate::agent::{Browser, Start, UsageReport, dialect::CHILD_SESSION_UPDATES, out::Out, shape, tool};

/// What Icebow once asked after a turn, to offer what the person may say next. Sessions from then
/// still hold it, and it is none of the person's own.
const PREDICT: &str = "This question is from Icebow, not from the person. In one line of at most twelve words, \
write the request this person is most likely to send you next, in their own words, as they would type it. Write \
only that line. Use no tools.";
const READY: &str = "This is Icebow, checking that you can work. Reply with the one word: ready. Use no tools.";
const LISTEN: Duration = Duration::from_secs(3);

fn wire_env(env: &BTreeMap<String, String>) -> Vec<(&str, OsString)> {
    env.iter().map(|(k, v)| (k.as_str(), OsString::from(v))).collect()
}

async fn wait_for_v2_idle(wire: &mut Wire, session_id: &str, limit: Duration) -> Result<()> {
    let done = async {
        loop {
            match wire.hear().await? {
                Heard::Told { method, params }
                    if method == "session/update"
                        && params["sessionId"].as_str().is_none_or(|id| id == session_id)
                        && params["update"]["sessionUpdate"] == "state_update"
                        && params["update"]["state"] == "idle" =>
                {
                    let update = &params["update"];
                    if update["stopReason"] == "error" {
                        let err = if update["error"].is_object() {
                            update["error"].clone()
                        } else {
                            json!({ "message": "The agent failed." })
                        };
                        return Err(anyhow::Error::new(refusal(&err)));
                    }
                    return Ok(());
                }
                Heard::Asked { id, method, .. } => wire.refuse(id, &method)?,
                Heard::Answer { .. } | Heard::Told { .. } | Heard::TooLong => {}
            }
        }
    };
    tokio::time::timeout(limit, done).await.context("The agent took too long to answer session/prompt.")?
}

/// Whether the agent can work: what keeps it from working when something does, as it says when
/// asked one short thing in a session of its own. A turn that ends any other way says it can.
pub(crate) async fn works(
    command: &[String],
    folder: &Path,
    env: &BTreeMap<String, String>,
) -> Result<Option<(Out, String)>> {
    let env = wire_env(env);
    let mut wire = Wire::start(command, Some(folder), &env, None)?;
    let tried = async {
        wire.greet(hello(), hello_v1()).await?;
        let session = wire.call("session/new", json!({ "cwd": folder, "mcpServers": [] }), OPEN).await?;
        let id = session["sessionId"].as_str().context("The agent opened its session and gave it no id.")?;
        let prompt = json!({ "sessionId": id, "prompt": [{ "type": "text", "text": READY }] });
        let answer = wire.call("session/prompt", prompt, OPEN).await?;
        if wire.dialect().is_v2() && answer.get("stopReason").is_none() {
            wait_for_v2_idle(&mut wire, id, OPEN).await?;
        }
        anyhow::Ok(())
    };
    match tried.await {
        Ok(()) => Ok(None),
        Err(why) => unable(&why).map(Some).ok_or(why),
    }
}

/// A way an agent signs in that ACP calls terminal auth: its own program with `args` added, run
/// where the person can answer it, signed in once it exits with 0.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct TerminalLogin {
    pub way: SignIn,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: std::collections::BTreeMap<String, String>,
}

fn terminal_logins(agent: &Value) -> Vec<TerminalLogin> {
    let methods = agent["authMethods"].as_array().map(Vec::as_slice).unwrap_or_default();
    let words = |list: &Value| -> Vec<String> {
        list.as_array()
            .map(|all| all.iter().filter_map(|one| one.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
    };
    let login = |method: &Value| {
        let id =
            method["id"].as_str().or_else(|| method["methodId"].as_str()).map(str::trim).filter(|id| !id.is_empty())?;
        let text = |key: &str| method[key].as_str().unwrap_or_default().trim().to_owned();
        let env = if let Some(map) = method["env"].as_object() {
            map.iter().filter_map(|(key, value)| Some((key.clone(), value.as_str()?.to_owned()))).collect()
        } else if let Some(list) = method["env"].as_array() {
            list.iter()
                .filter_map(|entry| {
                    let name = entry["name"].as_str()?.trim();
                    let value = entry["value"].as_str()?;
                    (!name.is_empty()).then(|| (name.to_owned(), value.to_owned()))
                })
                .collect()
        } else {
            BTreeMap::new()
        };
        Some(TerminalLogin {
            way: SignIn {
                id: id.to_owned(),
                name: Some(text("name")).filter(|name| !name.is_empty()).unwrap_or_else(|| id.to_owned()),
                about: text("description"),
            },
            args: words(&method["args"]),
            env,
        })
    };
    methods.iter().filter(|method| method["type"] == "terminal").filter_map(login).collect()
}

/// Notifications an ACP agent can emit while `session/new` or `session/load` is still in flight.
#[derive(Default)]
struct EarlyUpdates {
    options: Vec<AgentOption>,
    commands: Vec<AgentCommand>,
    mode: Option<String>,
    name: Option<String>,
    usage: Vec<UsageReport>,
}

impl EarlyUpdates {
    fn hear(&mut self, update: &Value) {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if kind == "config_option_update" {
            let now = shape::options(update);
            if !now.is_empty() {
                self.options = now;
            }
        }
        if let Some(mode) = shape::current_mode_update(update) {
            self.mode = Some(mode);
        }
        if kind == "available_commands_update" {
            self.commands = shape::commands(update);
        }
        if let Some(name) = shape::session_name(update) {
            self.name = Some(name);
        }
        self.usage.extend(UsageReport::updated(update, now_ms()));
    }
}

/// Applies a `current_mode_update` mode id to the mode option in `options`, returning its option id
/// and whether its active value actually changed.
pub(super) fn apply_mode_update(options: &mut [AgentOption], mode_id: &str) -> Option<(String, bool)> {
    let option = options
        .iter_mut()
        .find(|option| option.id.eq_ignore_ascii_case("mode") || option.category.eq_ignore_ascii_case("mode"))?;
    let changed = option.current != mode_id;
    option.current = mode_id.to_owned();
    Some((option.id.clone(), changed))
}

pub(super) struct Opened {
    pub(super) wire: Wire,
    pub(super) id: String,
    pub(super) options: Vec<AgentOption>,
    pub(super) commands: Vec<AgentCommand>,
    pub(super) name: Option<String>,
    pub(super) usage: Vec<UsageReport>,
    pub(super) legacy_modes: bool,
    pub(super) legacy_models: bool,
    pub(super) over: Option<String>,
    pub(super) forks: bool,
    pub(super) cwd: PathBuf,
    pub(super) can_resume: bool,
    pub(super) can_reconnect_for_folders: bool,
    pub(super) replayed: Vec<(String, Point)>,
}

fn session_capabilities(agent: &Value) -> &Value {
    let v2 = &agent["capabilities"]["session"];
    if v2.is_object() {
        return v2;
    }
    let v1_sc = &agent["agentCapabilities"]["sessionCapabilities"];
    if v1_sc.is_object() {
        return v1_sc;
    }
    &agent["agentCapabilities"]["session"]
}

/// What Icebow takes from an agent beside ACP.
fn beside_acp() -> Value {
    json!({
        "jetbrains": { "air": { "version": 1, "capabilities": ["asyncTasks", "sessionRewind"] } },
        "terminal_output": true,
        "terminal_output_delta": true,
        (CHILD_SESSION_UPDATES): true
    })
}

fn hello() -> Value {
    let info = json!({ "name": "icebow", "title": "Icebow", "version": env!("CARGO_PKG_VERSION") });
    let meta = beside_acp();
    json!({
        "protocolVersion": 2,
        "capabilities": {
            "elicitation": { "form": {}, "url": {} },
            "auth": { "terminal": {} },
            "session": { "promptSuggestions": {}, "compaction": {}, "cursors": {}, "notices": {}, "rewind": {}, "tokenUsage": {} },
            "_meta": meta
        },
        "info": info,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
            "plan": {},
            "elicitation": { "form": {}, "url": {} },
            "auth": { "terminal": true },
            "session": { "promptSuggestions": {}, "compaction": {}, "cursors": {}, "notices": {}, "tokenUsage": {} },
            "_meta": meta
        },
        "clientInfo": info
    })
}

fn hello_v1() -> Value {
    json!({
        "protocolVersion": 1,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false,
            "plan": {},
            "elicitation": { "form": {}, "url": {} },
            "auth": { "terminal": true },
            "session": { "promptSuggestions": {}, "compaction": {}, "cursors": {}, "notices": {}, "tokenUsage": {} },
            "_meta": beside_acp()
        },
        "clientInfo": { "name": "icebow", "title": "Icebow", "version": env!("CARGO_PKG_VERSION") }
    })
}

/// What an agent says of itself before its first session: what it lets the person choose, its
/// commands, the ways it signs in from a terminal, and whether it is signed in.
pub(crate) struct Probed {
    pub options: Vec<AgentOption>,
    pub commands: Vec<AgentCommand>,
    pub logins: Vec<TerminalLogin>,
    /// It opened a session: not when it said it must be signed in first.
    pub signed_in: bool,
}

pub(crate) async fn probe(command: &[String], folder: &Path, env: &BTreeMap<String, String>) -> Result<Probed> {
    let env = wire_env(env);
    let mut wire = Wire::start(command, Some(folder), &env, None)?;
    let agent = wire.greet(hello(), hello_v1()).await?;
    let logins = terminal_logins(&agent);
    let place = json!({ "cwd": folder, "mcpServers": [] });
    let mut early = EarlyUpdates::default();
    let session = match wire.call_hearing("session/new", place, OPEN, |update| early.hear(update)).await {
        Ok(session) => session,
        Err(why) if matches!(unable(&why), Some((Out::Refused, _))) => {
            return Ok(Probed { options: Vec::new(), commands: Vec::new(), logins, signed_in: false });
        }
        Err(why) => return Err(why.context("The agent could not open its own session")),
    };
    let mut options = shape::options(&session);
    if options.is_empty() {
        options = early.options;
    }
    if let Some(mode) = early.mode.as_deref() {
        apply_mode_update(&mut options, mode);
    }
    let mut commands = shape::commands(&session);
    if commands.is_empty() {
        commands = early.commands;
    }
    if commands.is_empty() {
        let heard = async {
            loop {
                match wire.hear().await? {
                    Heard::Told { method, params }
                        if method == "session/update"
                            && params["update"]["sessionUpdate"] == "available_commands_update" =>
                    {
                        return anyhow::Ok(shape::commands(&params["update"]));
                    }
                    Heard::Asked { id, method, .. } => wire.refuse(id, &method)?,
                    Heard::Answer { .. } | Heard::Told { .. } | Heard::TooLong => {}
                }
            }
        };
        if let Ok(Ok(said)) = tokio::time::timeout(LISTEN, heard).await {
            commands = said;
        }
    }
    Ok(Probed { options, commands, logins, signed_in: true })
}

/// Formats Icebow's stdio MCP tool server entry for `session/new` / `session/load` / `session/resume`.
/// ACP v2 requires the `"type": "stdio"` variant discriminator, while ACP v1 uses an untagged stdio object.
fn mcp_server_entry(program: &str, arguments: &[String], env: Vec<Value>, is_v2: bool) -> Value {
    if is_v2 {
        json!({ "type": "stdio", "name": tool::SERVER, "command": program, "args": arguments, "env": env })
    } else {
        json!({ "name": tool::SERVER, "command": program, "args": arguments, "env": env })
    }
}

/// Primary and fallback RPC methods for re-attaching an existing agent session.
fn resume_methods(is_v2: bool, forks: bool, can: &Value) -> [&'static str; 2] {
    let primary = if is_v2 {
        if !can["load"].is_null() { "session/load" } else { "session/resume" }
    } else if forks || can["resume"].is_null() {
        "session/load"
    } else {
        "session/resume"
    };
    let alternate = if primary == "session/load" { "session/resume" } else { "session/load" };
    [primary, alternate]
}

/// Extra directories to advertise via ACP `additionalDirectories`: secondary session folders,
/// the session's `handed`/`received`/`attached` folders, and the safe external git metadata
/// directories of linked git worktrees (`objects`, `refs`, `logs`, and each worktree's own
/// `gitdir`) so sandboxed agents can stage, commit, and rebase without opening `.git/hooks` or
/// `.git/config`.
fn additional_directories(folders: &[PathBuf], outbox: &Path, inbox: &Path, attached: &Path) -> Vec<PathBuf> {
    let more = folders.get(1..).unwrap_or_default();
    let mut dirs: Vec<PathBuf> =
        more.iter().cloned().chain([outbox.to_path_buf(), inbox.to_path_buf(), attached.to_path_buf()]).collect();
    // Deduplicate by exact canonical path rather than ancestor `starts_with`, because sandboxes
    // like Codex keep `<repo>/.git` read-only even when `<repo>` itself is a writable root.
    let mut seen: Vec<PathBuf> = folders
        .iter()
        .chain(dirs.iter())
        .map(|dir| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone()))
        .collect();
    for folder in folders {
        for git_dir in crate::files::worktree_git_dirs(folder) {
            let canon = std::fs::canonicalize(&git_dir).unwrap_or_else(|_| git_dir.clone());
            if seen.contains(&canon) {
                continue;
            }
            seen.push(canon);
            dirs.push(git_dir);
        }
    }
    dirs
}

pub(super) async fn open(command: &[String], start: &Start) -> Result<Opened> {
    open_inner(command, start, false).await
}

/// Reconnects to an existing `start.agent_session` with updated workspace directories, never
/// falling through to `session/new` so a background folder refresh can never reset conversation
/// history.
pub(super) async fn reconnect(command: &[String], start: &Start) -> Result<Opened> {
    open_inner(command, start, true).await
}

async fn open_inner(command: &[String], start: &Start, resume_only: bool) -> Result<Opened> {
    let mut env: Vec<(&str, OsString)> = start.browser.as_ref().map(Browser::env).unwrap_or_default().to_vec();
    if let Some(desktop) = &start.desktop {
        env.extend(desktop.env().iter().cloned());
    }
    for (k, v) in &start.env {
        env.push((k.as_str(), OsString::from(v)));
    }
    let mut wire = Wire::start(command, start.folders.first().map(PathBuf::as_path), &env, start.session.as_ref())?;
    let agent = wire.greet(hello(), hello_v1()).await?;
    let can = session_capabilities(&agent);
    let first = start.folders.first().context("a session has a folder to work in")?;
    let tools = start.tool.as_deref().and_then(<[String]>::split_first);
    let mcp_env: Vec<Value> = if start.disabled_tools.is_empty() {
        Vec::new()
    } else {
        vec![json!({ "name": tool::DISABLED_TOOLS_ENV, "value": start.disabled_tools.join(",") })]
    };
    let tools: Vec<Value> = tools
        .map(|(program, arguments)| mcp_server_entry(program, arguments, mcp_env, wire.dialect().is_v2()))
        .into_iter()
        .collect();
    let mut place = json!({ "cwd": first, "mcpServers": tools });
    let has_additional_directories = !can["additionalDirectories"].is_null();
    if has_additional_directories {
        place["additionalDirectories"] =
            json!(additional_directories(&start.folders, &start.outbox, &start.inbox, &start.attached));
    }
    let forks = !can["fork"].is_null();
    // Every ACP v2 agent resumes its sessions, so none says that it can.
    let can_resume = wire.dialect().is_v2() || !can["load"].is_null() || !can["resume"].is_null();
    let can_reconnect_for_folders = has_additional_directories && can_resume;
    let mut over = None;
    if let Some(session) = &start.agent_session {
        let mut again = place.clone();
        again["sessionId"] = json!(session);
        // An ACP v2 agent tells a session over again only when asked to, which says where it can be forked
        // and go back to.
        if wire.dialect().is_v2() && (forks || !can["rewind"].is_null()) {
            again["replayFrom"] = json!({ "type": "start" });
        }
        let [primary, alternate] = resume_methods(wire.dialect().is_v2(), forks, can);
        let mut resumed = None;
        let mut replay = shape::Replay::default();
        let mut early = EarlyUpdates::default();
        for (attempt, method) in [primary, alternate].into_iter().enumerate() {
            replay = shape::Replay::default();
            early = EarlyUpdates::default();
            match wire
                .call_replaying(method, again.clone(), OPEN, |update| {
                    replay.hear(update);
                    early.hear(update);
                })
                .await
            {
                Ok(answer) => {
                    resumed = Some(answer);
                    break;
                }
                Err(why) if attempt == 0 && why.downcast_ref::<Refused>().is_some_and(Refused::is_method_not_found) => {
                    continue;
                }
                Err(why) => {
                    crate::host_log!("agent could not pick up session {session} by {method}: {why:#}");
                    break;
                }
            }
        }
        if let Some(resumed) = resumed {
            let (legacy_modes, legacy_models) = shape::legacy_option_kinds(&resumed);
            let mut options = shape::options(&resumed);
            if options.is_empty() {
                options = early.options;
            }
            if let Some(mode) = early.mode.as_deref() {
                apply_mode_update(&mut options, mode);
            }
            let mut commands = shape::commands(&resumed);
            if commands.is_empty() {
                commands = early.commands;
            }
            let replayed = replay.points(PREDICT);
            return Ok(Opened {
                wire,
                id: session.clone(),
                options,
                commands,
                name: early.name,
                usage: early.usage,
                legacy_modes,
                legacy_models,
                over: None,
                forks,
                cwd: first.clone(),
                can_resume,
                can_reconnect_for_folders,
                replayed,
            });
        }
        if resume_only {
            anyhow::bail!("The agent could not resume its session with updated folders.");
        }
        over = Some("The agent could not pick up its earlier session, so it is starting over".to_owned());
    } else if resume_only {
        anyhow::bail!("Cannot reconnect an agent session before it has been opened.");
    }
    wire.apply_system_prompt(&mut place, &start.told);
    let mut early = EarlyUpdates::default();
    let session = wire
        .call_hearing("session/new", place, OPEN, |update| early.hear(update))
        .await
        .context("The agent could not open its own session")?;
    let id = session["sessionId"].as_str().context("The agent opened its session and gave it no id.")?.to_owned();
    let (legacy_modes, legacy_models) = shape::legacy_option_kinds(&session);
    let mut options = shape::options(&session);
    if options.is_empty() {
        options = early.options;
    }
    if let Some(mode) = early.mode.as_deref() {
        apply_mode_update(&mut options, mode);
    }
    let mut commands = shape::commands(&session);
    if commands.is_empty() {
        commands = early.commands;
    }
    if let Ok(mode) = std::env::var("ICEBOW_MODE")
        && !start.read_only
    {
        let (method, params) = if wire.dialect().is_v2() && !legacy_modes {
            ("session/set_config_option", json!({ "sessionId": id, "configId": "mode", "type": "id", "value": mode }))
        } else {
            ("session/set_mode", json!({ "sessionId": id, "modeId": mode }))
        };
        let _ = wire.call(method, params, HELLO).await;
    }
    Ok(Opened {
        wire,
        id,
        options,
        commands,
        name: early.name,
        usage: early.usage,
        legacy_modes,
        legacy_models,
        over,
        forks,
        cwd: first.clone(),
        can_resume,
        can_reconnect_for_folders,
        replayed: Vec::new(),
    })
}

pub(in crate::agent) async fn fork(
    command: &[String],
    folder: &Path,
    env: &BTreeMap<String, String>,
    session: &str,
    cursor: Option<&str>,
) -> Result<String> {
    let env = wire_env(env);
    let mut wire = Wire::start(command, Some(folder), &env, None)?;
    wire.greet(hello(), hello_v1()).await?;
    let mut asked = json!({ "sessionId": session, "cwd": folder, "mcpServers": [] });
    if let Some(cursor) = cursor {
        asked["cursorId"] = json!(cursor);
    }
    let forked = wire.call("session/fork", asked, OPEN).await.context("The agent could not fork its session")?;
    let id = forked["sessionId"].as_str().context("The agent forked its session and gave the fork no id.")?;
    Ok(id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_signs_in_from_a_terminal_with_the_words_it_offers_and_icebow_asks_it_for_them() {
        assert_eq!(hello()["clientCapabilities"]["auth"]["terminal"], true);
        let claude = json!({ "authMethods": [
            { "id": "claude-ai-login", "name": "Claude Subscription", "description": "Use Claude subscription ",
              "type": "terminal", "args": ["--cli", "auth", "login", "--claudeai"] },
            { "id": "console-login", "name": "Anthropic Console", "type": "terminal",
              "args": ["--cli", "auth", "login", "--console"], "env": { "NO_BROWSER": "1", "SKIPPED": 3 } },
        ] });
        let logins = terminal_logins(&claude);
        assert_eq!(logins.len(), 2);
        let way = SignIn {
            id: "claude-ai-login".into(),
            name: "Claude Subscription".into(),
            about: "Use Claude subscription".into(),
        };
        assert_eq!(logins[0].way, way);
        assert_eq!(logins[0].args, ["--cli", "auth", "login", "--claudeai"]);
        assert_eq!(logins[1].env, std::collections::BTreeMap::from([("NO_BROWSER".to_owned(), "1".to_owned())]));
        let agy = json!({ "authMethods": [
            { "id": "oauth-personal", "name": "Log in with Google" },
            { "id": "terminal-login", "name": "Log in from the terminal", "type": "terminal", "args": ["--login"] },
            { "id": "", "type": "terminal" },
        ] });
        let logins = terminal_logins(&agy);
        assert_eq!(logins.iter().map(|login| login.way.id.as_str()).collect::<Vec<_>>(), ["terminal-login"]);
        assert!(terminal_logins(&json!({})).is_empty());
    }

    #[test]
    fn early_updates_capture_commands_options_mode_and_title_during_session_open() {
        let mut early = EarlyUpdates::default();
        early.hear(&json!({
            "sessionUpdate": "available_commands_update",
            "availableCommands": [{ "name": "/review", "description": "Review changes" }]
        }));
        early.hear(&json!({
            "sessionUpdate": "config_option_update",
            "configOptions": [{
                "id": "mode", "name": "Mode", "category": "mode", "type": "select",
                "currentValue": "plan",
                "options": [{ "value": "plan", "name": "Plan" }, { "value": "code", "name": "Code" }]
            }]
        }));
        early.hear(&json!({ "sessionUpdate": "current_mode_update", "currentModeId": "code" }));
        early.hear(&json!({ "sessionUpdate": "session_info_update", "title": "Fix ACP quirks" }));

        assert_eq!(early.commands.len(), 1);
        assert_eq!(early.commands[0].name, "review");
        assert_eq!(early.name.as_deref(), Some("Fix ACP quirks"));
        let mut opts = early.options;
        assert_eq!(apply_mode_update(&mut opts, early.mode.as_deref().unwrap()), Some(("mode".to_owned(), true)));
        assert_eq!(opts[0].current, "code");
        assert_eq!(apply_mode_update(&mut opts, "code"), Some(("mode".to_owned(), false)));
    }

    #[test]
    fn hello_advertises_acp_v2_and_v1_plan_capabilities_and_parses_v2_terminal_logins() {
        let init = hello();
        assert_eq!(init["protocolVersion"], 2);
        assert!(init["capabilities"]["auth"]["terminal"].is_object());
        assert!(init["capabilities"]["session"]["notices"].is_object());
        assert_eq!(init["info"]["name"], "icebow");
        assert!(init["clientCapabilities"]["plan"].is_object());
        assert_eq!(init["clientCapabilities"]["auth"]["terminal"], true);
        assert_eq!(hello_v1()["protocolVersion"], 1);
        assert!(hello_v1()["clientCapabilities"]["plan"].is_object());

        let v2_agent = json!({
            "protocolVersion": 2,
            "capabilities": { "session": { "fork": {}, "load": {}, "additionalDirectories": {} } },
            "authMethods": [{
                "methodId": "codex-login",
                "name": "Codex Login",
                "type": "terminal",
                "args": ["login"],
                "env": [{ "name": "ACP_INTERACTIVE_LOGIN", "value": "1" }]
            }]
        });
        assert!(!session_capabilities(&v2_agent)["fork"].is_null());
        assert!(!session_capabilities(&v2_agent)["load"].is_null());
        let logins = terminal_logins(&v2_agent);
        assert_eq!(logins.len(), 1);
        assert_eq!(logins[0].way.id, "codex-login");
        assert_eq!(logins[0].env, BTreeMap::from([("ACP_INTERACTIVE_LOGIN".to_owned(), "1".to_owned())]));
    }

    #[test]
    fn mcp_server_entry_includes_stdio_type_only_for_acp_v2_and_resume_methods_match_capabilities() {
        let env = vec![json!({ "name": "ICEBOW_DISABLED_TOOLS", "value": "read_main" })];
        let v1 = mcp_server_entry("/bin/icebowd", &["tool".into()], env.clone(), false);
        assert!(v1.get("type").is_none());
        assert_eq!(v1["name"], tool::SERVER);
        assert_eq!(v1["command"], "/bin/icebowd");

        let v2 = mcp_server_entry("/bin/icebowd", &["tool".into()], env, true);
        assert_eq!(v2["type"], "stdio");
        assert_eq!(v2["name"], tool::SERVER);
        assert_eq!(v2["command"], "/bin/icebowd");
        assert_eq!(v2["env"][0]["name"], "ICEBOW_DISABLED_TOOLS");

        // Codex ACP v2 omits `capabilities.session.load` and uses `session/resume`.
        let codex_v2 = json!({ "fork": {}, "additionalDirectories": {} });
        assert_eq!(resume_methods(true, true, &codex_v2), ["session/resume", "session/load"]);
        // A v2 agent advertising `load` tries `session/load` first, falling back to `session/resume`.
        let with_load_v2 = json!({ "load": {}, "fork": {} });
        assert_eq!(resume_methods(true, true, &with_load_v2), ["session/load", "session/resume"]);
        // ACP v1 keeps its existing preference order.
        let v1_caps = json!({ "resume": {} });
        assert_eq!(resume_methods(false, false, &v1_caps), ["session/resume", "session/load"]);
        assert_eq!(resume_methods(false, true, &v1_caps), ["session/load", "session/resume"]);
    }

    #[test]
    fn additional_directories_includes_linked_worktree_common_git_dir_without_duplicates() {
        let root = std::env::temp_dir().join(format!("icebow-acp-add-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let repo = root.join("repo");
        let wt1 = root.join("wt1");
        let wt2 = root.join("wt2");
        let outbox = root.join("handed");
        let inbox = root.join("received");
        let attached = root.join("attached");
        for dir in [&repo, &outbox, &inbox, &attached] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let run = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git").current_dir(cwd).args(args).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        run(&repo, &["init", "--quiet", "-b", "main"]);
        run(&repo, &["config", "user.name", "Ada"]);
        run(&repo, &["config", "user.email", "ada@example.com"]);
        run(&repo, &["config", "commit.gpgsign", "false"]);
        std::fs::write(repo.join("README.md"), "hi\n").unwrap();
        run(&repo, &["add", "README.md"]);
        run(&repo, &["commit", "--quiet", "-m", "init"]);
        run(&repo, &["worktree", "add", "--quiet", "-b", "b1", &wt1.to_string_lossy(), "main"]);
        run(&repo, &["worktree", "add", "--quiet", "-b", "b2", &wt2.to_string_lossy(), "main"]);

        let clean = |path: PathBuf| crate::files::strip_verbatim_prefix(&std::fs::canonicalize(path).unwrap());
        let common_git = clean(repo.join(".git"));
        let wt1_gitdir = clean(repo.join(".git/worktrees/wt1"));
        let wt2_gitdir = clean(repo.join(".git/worktrees/wt2"));
        let objects = common_git.join("objects");
        let refs = common_git.join("refs");
        let logs = common_git.join("logs");

        // Single linked worktree adds only objects/refs/logs + its own gitdir, never `.git` itself.
        let single = additional_directories(std::slice::from_ref(&wt1), &outbox, &inbox, &attached);
        assert_eq!(
            single,
            vec![
                outbox.clone(),
                inbox.clone(),
                attached.clone(),
                objects.clone(),
                refs.clone(),
                logs.clone(),
                wt1_gitdir.clone(),
            ]
        );

        // Two linked worktrees of the same repo deduplicate shared dirs while keeping both gitdirs.
        let both = additional_directories(&[wt1.clone(), wt2.clone()], &outbox, &inbox, &attached);
        assert_eq!(
            both,
            vec![
                wt2,
                outbox.clone(),
                inbox.clone(),
                attached.clone(),
                objects.clone(),
                refs.clone(),
                logs.clone(),
                wt1_gitdir.clone(),
                wt2_gitdir,
            ]
        );

        // Even when the main repo is also attached, worktree git dirs stay listed explicitly so
        // sandboxes that mark `<repo>/.git` read-only still allow committing from the worktree.
        let with_main = additional_directories(&[wt1, repo.clone()], &outbox, &inbox, &attached);
        assert_eq!(
            with_main,
            vec![repo.clone(), outbox.clone(), inbox.clone(), attached.clone(), objects, refs, logs, wt1_gitdir]
        );

        // A regular repo needs no extra git dir.
        let plain = additional_directories(&[repo], &outbox, &inbox, &attached);
        assert_eq!(plain, vec![outbox, inbox, attached]);

        let _ = std::fs::remove_dir_all(root);
    }
}
