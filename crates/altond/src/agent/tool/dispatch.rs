//! Translating incoming MCP `tools/call` payloads into Alton host calls and formatting replies.

use std::path::Path;

use alton_proto::{
    CANVAS_PRODUCER_AGENT, Call, CanvasFocus, CanvasPatch, Chosen, Described, Errand, GitHubApproval, GitHubKind,
    GitHubLink, JobShell, MergeMethod, PreviewActKind, PreviewCommand, PreviewFocus, RemoteJob, ReviewVerdict,
    RoleAccess, RoleAgentChoice, RoleConfigAction, RoleConfigProposal, RoleContextMode, RoleHook, RoleHookEvent,
    RoleHookMode, RoleOptionChoice, SessionId, Shell, TerminalId, normalize_loopback_url,
};
use serde_json::{Value, json};

use super::{
    ALLOW, CANVAS_OPEN, CANVAS_READ, CANVAS_UPDATE, CI_LOGS, CLAIM, CONFIGURE_ROLE, DRAW, GH_APPROVAL, LINK_GITHUB,
    LIST, LIST_AGENTS, LIST_REX, LIST_ROLE_CONFIGS, LIST_ROLES, LIST_TERMINALS, MESSAGE, MESSAGE_REX, PREVIEW_ACT,
    PREVIEW_CONSOLE, PREVIEW_INSPECT, PREVIEW_OPEN, PROPOSE_PLUGIN, READ_REX, READ_ROLE_RESULT, READ_TERMINAL, RELEASE,
    REMOTE_JOB, RUN_ON_COMPUTER, START, START_DEV_SERVER, START_REX, STOP_DEV_SERVER, Telling, WAIT, WATCH_PR, call_id,
    format::{
        listed_terminals, listed_with_options, now_ms, told, told_dev_server_started, told_dev_server_stopped,
        told_job, words,
    },
    plugin_mcp,
};

pub(super) fn call(home: &Path, session: &SessionId, params: &Value) -> Result<(String, Option<Errand>), String> {
    let (name, given) = (params["name"].as_str().unwrap_or_default(), &params["arguments"]);
    let maybe = |key: &str| given[key].as_str().map(str::to_owned).filter(|value| !value.trim().is_empty());
    let initial_busy = (name == RUN_ON_COMPUTER)
        .then(|| maybe("computer"))
        .flatten()
        .map(|computer| format!("Connecting to {computer}\u{2026}"));
    let _telling = match initial_busy.as_deref() {
        Some(text) => Telling::busy_text(home, session, text, call_id(&params["_meta"])),
        None => Telling::busy(home, session, name, call_id(&params["_meta"])),
    };
    let text =
        |key: &str| given[key].as_str().map(str::to_owned).ok_or_else(|| format!("{name} needs `{key}`, as text."));
    let wait = given["seconds"].as_u64().unwrap_or(0);
    let errand = |answer: Value| {
        let errand: Errand = serde_json::from_value(answer["errand"].clone()).map_err(|why| why.to_string())?;
        Ok((told(&errand), Some(errand)))
    };
    let asked = |text: String,
                 to: Option<SessionId>,
                 folders: Vec<String>,
                 agent: Option<String>,
                 model: Option<String>,
                 effort: Option<String>,
                 chosen: Vec<Chosen>| Call::Errand {
        session: session.clone(),
        computer: maybe("computer").unwrap_or_default(),
        text,
        to,
        folders,
        agent,
        model,
        effort,
        chosen,
        wait,
    };
    match name {
        LIST => {
            let computer = maybe("computer");
            let filtered_single = computer.is_some();
            let running_only = given["running_only"].as_bool().unwrap_or(false);
            let answer = alton_client::ask_once(home, Call::Survey { computer })?;
            let computers: Vec<Described> = serde_json::from_value(answer["computers"].clone()).unwrap_or_default();
            Ok((listed_with_options(&computers, now_ms(), filtered_single, running_only), None))
        }
        LIST_AGENTS => {
            let call = Call::ListAgents {
                computer: maybe("computer").unwrap_or_default(),
                agent: maybe("agent"),
                refresh: given["refresh"].as_bool().unwrap_or(false),
            };
            let answer = alton_client::ask_once(home, call)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        START => {
            let folders = match &given["folders"] {
                Value::Array(all) => all.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                Value::String(one) => vec![one.clone()],
                _ => Vec::new(),
            };
            let chosen = match given.get("options") {
                None | Some(Value::Null) => Vec::new(),
                Some(Value::Object(map)) => map
                    .iter()
                    .map(|(k, v)| {
                        let val = v
                            .as_str()
                            .ok_or_else(|| format!("{name}: option `{k}` must have a string value."))?
                            .to_owned();
                        Ok(Chosen { id: k.clone(), value: val })
                    })
                    .collect::<Result<Vec<_>, String>>()?,
                Some(_) => return Err(format!("{name}: `options` must be an object mapping option IDs to strings.")),
            };
            errand(alton_client::ask_once(
                home,
                asked(text("request")?, None, folders, maybe("agent"), maybe("model"), maybe("effort"), chosen),
            )?)
        }
        MESSAGE => {
            let to = SessionId(text("session")?.trim().to_owned());
            let target_here = maybe("computer").is_none_or(|c| c.eq_ignore_ascii_case("here"));
            if target_here && to == *session {
                return Err("message_session cannot target its own session; reply directly instead.".to_owned());
            }
            errand(alton_client::ask_once(
                home,
                asked(text("message")?, Some(to), Vec::new(), None, None, None, Vec::new()),
            )?)
        }
        WAIT => errand(alton_client::ask_once(home, Call::AwaitErrand { errand: text("errand")?, wait })?),
        CLAIM => {
            let claim = Call::Claim {
                session: session.clone(),
                what: text("what")?,
                why: maybe("why").unwrap_or_default(),
                wait,
            };
            Ok((words(alton_client::ask_once(home, claim)?), None))
        }
        RELEASE => {
            let release = Call::ReleaseClaim { session: session.clone(), what: maybe("what") };
            Ok((words(alton_client::ask_once(home, release)?), None))
        }
        ALLOW => {
            let need = Call::Need {
                session: session.clone(),
                permission: text("permission")?,
                why: maybe("why").unwrap_or_default(),
                wait,
            };
            Ok((words(alton_client::ask_once(home, need)?), None))
        }
        DRAW => {
            let draw = Call::Draw { session: session.clone(), title: text("title")?, svg: text("svg")? };
            Ok((words(alton_client::ask_once(home, draw)?), None))
        }
        CANVAS_OPEN => {
            let focus = match maybe("focus").as_deref() {
                Some("passive") => CanvasFocus::Passive,
                Some("auto") | None => CanvasFocus::Auto,
                Some(other) => return Err(format!("{name}: unknown focus `{other}` (use auto or passive).")),
            };
            let state = given.get("state").cloned().unwrap_or_else(|| json!({}));
            let open = Call::CanvasOpen {
                session: session.clone(),
                producer: CANVAS_PRODUCER_AGENT.to_owned(),
                id: text("id")?,
                title: text("title")?,
                html: text("html")?,
                state,
                focus,
            };
            Ok((words(alton_client::ask_once(home, open)?), None))
        }
        CANVAS_UPDATE => {
            let patches = match given.get("patches").and_then(Value::as_array) {
                Some(items) => items
                    .iter()
                    .map(|item| {
                        let find = item["find"]
                            .as_str()
                            .ok_or_else(|| format!("{name}: each patch needs `find` as text."))?
                            .to_owned();
                        let replace = item["replace"]
                            .as_str()
                            .ok_or_else(|| format!("{name}: each patch needs `replace` as text."))?
                            .to_owned();
                        Ok(CanvasPatch { find, replace })
                    })
                    .collect::<Result<Vec<_>, String>>()?,
                None => Vec::new(),
            };
            let update = Call::CanvasUpdate {
                session: session.clone(),
                producer: CANVAS_PRODUCER_AGENT.to_owned(),
                id: text("id")?,
                title: maybe("title"),
                html: maybe("html"),
                patches,
                state: given.get("state").cloned(),
            };
            Ok((words(alton_client::ask_once(home, update)?), None))
        }
        CANVAS_READ => {
            let include_html = given["include_html"].as_bool().unwrap_or(false);
            let read = Call::CanvasRead {
                session: session.clone(),
                producer: CANVAS_PRODUCER_AGENT.to_owned(),
                id: text("id")?,
                include_html,
            };
            let answer = alton_client::ask_once(home, read)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PREVIEW_OPEN => {
            let raw_url = text("url")?;
            let url = normalize_loopback_url(&raw_url).ok_or_else(|| {
                format!(
                    "{name}: `url` must be a loopback HTTP URL on port 1024+ (e.g. http://localhost:5173); got `{raw_url}`."
                )
            })?;
            let focus = match maybe("focus").as_deref() {
                Some("passive") => PreviewFocus::Passive,
                Some("auto") | None => PreviewFocus::Auto,
                Some(other) => return Err(format!("{name}: unknown focus `{other}` (use auto or passive).")),
            };
            let answer = alton_client::ask_once(
                home,
                Call::PreviewCommand { session: session.clone(), command: PreviewCommand::Open { url, focus } },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PREVIEW_INSPECT => {
            let selector = maybe("selector");
            let max_depth = given["max_depth"].as_u64().and_then(|n| u8::try_from(n).ok()).map(|n| n.clamp(1, 12));
            let include_styles = given["include_styles"].as_bool().unwrap_or(selector.is_some());
            let answer = alton_client::ask_once(
                home,
                Call::PreviewCommand {
                    session: session.clone(),
                    command: PreviewCommand::Inspect { selector, max_depth, include_styles },
                },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PREVIEW_CONSOLE => {
            let level = maybe("level");
            if let Some(ref lvl) = level
                && !matches!(lvl.as_str(), "all" | "error" | "warn" | "log" | "network")
            {
                return Err(format!("{name}: unknown level `{lvl}` (use all, error, warn, log, or network)."));
            }
            let clear = given["clear"].as_bool().unwrap_or(false);
            let answer = alton_client::ask_once(
                home,
                Call::PreviewCommand { session: session.clone(), command: PreviewCommand::Console { level, clear } },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        PREVIEW_ACT => {
            let kind = match text("action")?.as_str() {
                "click" => PreviewActKind::Click,
                "fill" => PreviewActKind::Fill,
                "select" => PreviewActKind::Select,
                "scroll" => PreviewActKind::Scroll,
                "press" => PreviewActKind::Press,
                "reload" => PreviewActKind::Reload,
                "eval" => PreviewActKind::Eval,
                other => {
                    return Err(format!(
                        "{name}: unknown action `{other}` (use click, fill, select, scroll, press, reload, or eval)."
                    ));
                }
            };
            let target = maybe("target");
            let value = maybe("value");
            let script = maybe("script");
            if matches!(kind, PreviewActKind::Click | PreviewActKind::Fill | PreviewActKind::Select) && target.is_none()
            {
                return Err(format!("{name}: `target` is required for this action."));
            }
            if kind == PreviewActKind::Eval && script.is_none() {
                return Err(format!("{name}: `script` is required when `action` is `eval`."));
            }
            let answer = alton_client::ask_once(
                home,
                Call::PreviewCommand {
                    session: session.clone(),
                    command: PreviewCommand::Act { kind, target, value, script },
                },
            )?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        LIST_ROLES => {
            let answer = alton_client::ask_once(home, Call::ListRoles { session: session.clone() })?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        READ_ROLE_RESULT => {
            let role = text("role")?.trim().trim_start_matches('@').to_ascii_lowercase();
            let include_history = given["include_history"].as_bool().unwrap_or(false);
            let answer =
                alton_client::ask_once(home, Call::ReadRoleResult { session: session.clone(), role, include_history })?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        LIST_ROLE_CONFIGS => {
            let include_templates = given["include_templates"].as_bool().unwrap_or(false);
            let answer = alton_client::ask_once(home, Call::ListRoleConfigs { include_templates })?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        CONFIGURE_ROLE => {
            let action = match text("action")?.as_str() {
                "save" => RoleConfigAction::Save,
                "delete" => RoleConfigAction::Delete,
                other => return Err(format!("{name}: unknown action `{other}` (use save or delete).")),
            };
            let handle = text("handle")?.trim().trim_start_matches('@').to_ascii_lowercase();
            let obj = given.as_object();
            let agent = match obj.and_then(|map| map.get("agent")) {
                None => None,
                Some(Value::Null) => Some(RoleAgentChoice::Auto),
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("auto") {
                        Some(RoleAgentChoice::Auto)
                    } else {
                        Some(RoleAgentChoice::Agent(trimmed.to_owned()))
                    }
                }
                Some(_) => return Err(format!("{name}: `agent` must be a string or null.")),
            };
            let parse_opt_choice = |key: &str| -> Result<Option<RoleOptionChoice>, String> {
                match obj.and_then(|map| map.get(key)) {
                    None => Ok(None),
                    Some(Value::Null) => Ok(Some(RoleOptionChoice::Default)),
                    Some(Value::String(s)) => {
                        let trimmed = s.trim();
                        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("default") {
                            Ok(Some(RoleOptionChoice::Default))
                        } else {
                            Ok(Some(RoleOptionChoice::Value(trimmed.to_owned())))
                        }
                    }
                    Some(_) => Err(format!("{name}: `{key}` must be a string or null.")),
                }
            };
            let model = parse_opt_choice("model")?;
            let effort = parse_opt_choice("effort")?;
            let access = match obj.and_then(|map| map.get("access")) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(
                    RoleAccess::parse(s)
                        .ok_or_else(|| format!("{name}: unknown access `{s}` (use read_only or workspace)."))?,
                ),
                Some(_) => return Err(format!("{name}: `access` must be a string.")),
            };
            let context_mode = match obj.and_then(|map| map.get("context_mode")) {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(RoleContextMode::parse(s).ok_or_else(|| {
                    format!("{name}: unknown context_mode `{s}` (use diff_and_goal, repo_only, or recent_summary).")
                })?),
                Some(_) => return Err(format!("{name}: `context_mode` must be a string.")),
            };
            let hooks = match obj.and_then(|map| map.get("hooks")) {
                None | Some(Value::Null) => None,
                Some(Value::Array(items)) => {
                    let mut parsed = Vec::with_capacity(items.len());
                    for item in items {
                        let event_raw =
                            item["event"].as_str().ok_or_else(|| format!("{name}: each hook needs string `event`."))?;
                        let event = RoleHookEvent::parse(event_raw)
                            .ok_or_else(|| format!("{name}: unknown hook event `{event_raw}`."))?;
                        let mode_raw =
                            item["mode"].as_str().ok_or_else(|| format!("{name}: each hook needs string `mode`."))?;
                        let mode = RoleHookMode::parse(mode_raw).ok_or_else(|| {
                            format!("{name}: unknown hook mode `{mode_raw}` (use off, offer, or auto).")
                        })?;
                        let min_changed_lines =
                            item["min_changed_lines"].as_u64().unwrap_or(0).min(u32::MAX as u64) as u32;
                        parsed.push(RoleHook { event, mode, min_changed_lines });
                    }
                    Some(parsed)
                }
                Some(_) => return Err(format!("{name}: `hooks` must be an array.")),
            };
            let proposal = RoleConfigProposal {
                action,
                handle,
                label: obj.and_then(|m| m.get("label")).and_then(Value::as_str).map(str::to_owned),
                agent,
                model,
                effort,
                access,
                context_mode,
                system_prompt: obj.and_then(|m| m.get("system_prompt")).and_then(Value::as_str).map(str::to_owned),
                default_ask: obj.and_then(|m| m.get("default_ask")).and_then(Value::as_str).map(str::to_owned),
                hooks,
                summary: maybe("summary").unwrap_or_default(),
            };
            let wait = given["seconds"].as_u64().unwrap_or(0);
            let answer =
                alton_client::ask_once(home, Call::ConfigureRole { session: session.clone(), proposal, wait })?;
            let told = answer["told"].as_str().unwrap_or("Done.").to_owned();
            Ok((told, None))
        }
        PROPOSE_PLUGIN => plugin_mcp::invoke_propose_plugin(home, session, given),
        LINK_GITHUB => {
            let kind = match text("kind")?.as_str() {
                "pull_request" => GitHubKind::PullRequest,
                "issue" => GitHubKind::Issue,
                other => return Err(format!("{name}: unknown kind `{other}` (use pull_request or issue).")),
            };
            let number = given["number"].as_u64().ok_or_else(|| format!("{name} needs `number`, as an integer."))?;
            let link = GitHubLink {
                kind,
                number,
                title: maybe("title").unwrap_or_default(),
                url: maybe("url").unwrap_or_default(),
                state: String::new(),
                repo: String::new(),
                head_sha: None,
                draft: false,
            };
            let answer = alton_client::ask_once(home, Call::GitHubLink { session: session.clone(), link })?;
            let title = answer["link"]["title"].as_str().unwrap_or_default();
            let label = if kind == GitHubKind::PullRequest { "PR" } else { "Issue" };
            let detail = if title.is_empty() {
                format!("Linked {label} #{number}.")
            } else {
                format!("Linked {label} #{number}: {title}")
            };
            Ok((detail, None))
        }
        WATCH_PR => {
            if given["stop"].as_bool().unwrap_or(false) {
                let call =
                    Call::GitHubWatchPr { session: session.clone(), number: None, auto_wake: None, watch: false };
                alton_client::ask_once(home, call)?;
                Ok(("Stopped watching pull request; it stays linked.".to_owned(), None))
            } else {
                let number = given["number"].as_u64();
                let auto_wake = given["auto_wake"].as_bool();
                let call = Call::GitHubWatchPr { session: session.clone(), number, auto_wake, watch: true };
                alton_client::ask_once(home, call)?;
                let mode = if auto_wake == Some(true) { " (auto-wake on)" } else { "" };
                Ok((format!("Watching pull request{mode}."), None))
            }
        }
        CI_LOGS => {
            let call = Call::GitHubCiLogs {
                session: session.clone(),
                check: maybe("check"),
                tail_lines: given["tail_lines"].as_u64().map(|n| n as u32),
            };
            Ok((words(alton_client::ask_once(home, call)?), None))
        }
        GH_APPROVAL => {
            let number = given["number"].as_u64().ok_or_else(|| format!("{name} needs `number`, as an integer."))?;
            let expected_head_sha = text("expected_head_sha")?;
            let summary = maybe("summary").unwrap_or_default();
            let approval = match text("action")?.as_str() {
                "merge" => {
                    let method = match maybe("method").as_deref() {
                        Some("merge") => MergeMethod::Merge,
                        Some("rebase") => MergeMethod::Rebase,
                        _ => MergeMethod::Squash,
                    };
                    GitHubApproval::Merge { number, expected_head_sha, method, summary }
                }
                "approve" => GitHubApproval::Review {
                    number,
                    expected_head_sha,
                    verdict: ReviewVerdict::Approve,
                    body: maybe("body").unwrap_or_default(),
                    summary,
                },
                "request_changes" => GitHubApproval::Review {
                    number,
                    expected_head_sha,
                    verdict: ReviewVerdict::RequestChanges,
                    body: maybe("body").unwrap_or_default(),
                    summary,
                },
                "comment" => GitHubApproval::Review {
                    number,
                    expected_head_sha,
                    verdict: ReviewVerdict::Comment,
                    body: maybe("body").unwrap_or_default(),
                    summary,
                },
                other => return Err(format!("{name}: unknown action `{other}`.")),
            };
            let call = Call::GitHubRequestApproval { session: session.clone(), approval, wait };
            Ok((words(alton_client::ask_once(home, call)?), None))
        }
        RUN_ON_COMPUTER => {
            let shell = match maybe("shell").as_deref() {
                Some("powershell") => JobShell::Powershell,
                Some("cmd") => JobShell::Cmd,
                Some("sh") => JobShell::Sh,
                _ => JobShell::Default,
            };
            let sync = given["sync"].as_bool().unwrap_or(true);
            let artifacts = match &given["artifacts"] {
                Value::Array(all) => all.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
                Value::String(one) => vec![one.clone()],
                _ => Vec::new(),
            };
            let timeout_secs = given["timeout_seconds"].as_u64().unwrap_or(0);
            let summary = maybe("summary").or_else(|| maybe("toolSummary")).or_else(|| maybe("description"));
            let call = Call::RunOnComputer {
                session: session.clone(),
                computer: text("computer")?,
                command: text("command")?,
                summary,
                folder: maybe("folder"),
                shell,
                sync,
                artifacts,
                timeout_secs,
                wait,
            };
            let answer = alton_client::ask_once(home, call)?;
            let job: RemoteJob = serde_json::from_value(answer["remote_job"].clone()).map_err(|e| e.to_string())?;
            Ok((told_job(&job), None))
        }
        REMOTE_JOB => {
            let job_id = text("job")?;
            let call = match maybe("action").as_deref() {
                None | Some("wait") => Call::AwaitRemoteJob { job: job_id, wait, session: Some(session.clone()) },
                Some("stop") => Call::StopRemoteJob { job: job_id, session: Some(session.clone()) },
                Some(other) => return Err(format!("{name}: unknown action `{other}`.")),
            };
            let answer = alton_client::ask_once(home, call)?;
            let job: RemoteJob = serde_json::from_value(answer["remote_job"].clone()).map_err(|e| e.to_string())?;
            Ok((told_job(&job), None))
        }
        LIST_TERMINALS => {
            let answer = alton_client::ask_once(home, Call::Terminals {})?;
            let mut shells: Vec<Shell> = serde_json::from_value(answer["terminals"].clone()).unwrap_or_default();
            shells.retain(|shell| crate::machine::terminals::visible_to_session(shell, session));
            Ok((listed_terminals(&shells), None))
        }
        READ_TERMINAL => {
            let call = Call::ReadTerminal {
                session: Some(session.clone()),
                terminal: maybe("terminal").map(TerminalId),
                tail_lines: given["tail_lines"].as_u64().map(|n| n as u32),
            };
            Ok((words(alton_client::ask_once(home, call)?), None))
        }
        START_DEV_SERVER => {
            let command = text("command")?;
            let port = match given.get("port") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let p = v.as_u64().ok_or_else(|| format!("{name}: `port` must be an integer (1024-65535)."))?;
                    if !(1024..=65535).contains(&p) {
                        return Err(format!("{name}: `port` must be between 1024 and 65535."));
                    }
                    Some(p as u16)
                }
            };
            let wait_secs = given["wait_seconds"].as_u64().unwrap_or(15).min(60);
            let call = Call::StartDevServer {
                session: session.clone(),
                command,
                name: maybe("name"),
                folder: maybe("cwd"),
                port,
                ready_pattern: maybe("ready_pattern"),
                wait: wait_secs,
            };
            let answer = alton_client::ask_once(home, call)?;
            Ok((told_dev_server_started(&answer), None))
        }
        STOP_DEV_SERVER => {
            let call = Call::StopDevServer { session: session.clone(), target: maybe("target") };
            let answer = alton_client::ask_once(home, call)?;
            Ok((told_dev_server_stopped(&answer), None))
        }
        LIST_REX => {
            let call = Call::RexList { host: maybe("host") };
            let answer = alton_client::ask_once(home, call)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        MESSAGE_REX => {
            let call = Call::RexSend {
                host: maybe("host").unwrap_or_default(),
                session: text("session")?,
                block: maybe("block"),
                message: text("message")?,
                submit: given["submit"].as_bool().unwrap_or(true),
                notify_on_done: given["notify_on_done"].as_bool().unwrap_or(true),
                include_reply_hint: given["include_reply_hint"].as_bool().unwrap_or(false),
                from_session: Some(session.clone()),
            };
            let answer = alton_client::ask_once(home, call)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        READ_REX => {
            let call = Call::RexRead {
                host: maybe("host").unwrap_or_default(),
                session: text("session")?,
                block: maybe("block"),
                lines: given["lines"].as_u64().map(|n| n as usize),
            };
            let answer = alton_client::ask_once(home, call)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        START_REX => {
            let call = Call::RexStart {
                host: maybe("host").unwrap_or_default(),
                label: maybe("label"),
                cwd: maybe("cwd"),
                command: maybe("command"),
                notify_on_done: given["notify_on_done"].as_bool().unwrap_or(true),
                include_reply_hint: given["include_reply_hint"].as_bool().unwrap_or(false),
                from_session: Some(session.clone()),
            };
            let answer = alton_client::ask_once(home, call)?;
            Ok((serde_json::to_string_pretty(&answer).unwrap_or_else(|_| answer.to_string()), None))
        }
        other => plugin_mcp::invoke(home, session, other, given),
    }
}
