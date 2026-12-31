//! Permission requests, tool-call context caching, and form elicitations from an ACP agent:
//! auto-allow rules (read-only roles, planning, Guardian, auto-edits file tools), pending requests
//! waiting on the person, and sending answers back on the wire.

use std::{
    borrow::Cow,
    collections::{HashMap, VecDeque},
    path::PathBuf,
};

use anyhow::Result;
use icebow_proto::{AgentOption, RequestDetail, StepDetail, StepKind, StepStatus};
use serde_json::{Value, json};

use super::{Doing, Runner, compact::CompactKind, wire};
use crate::agent::{
    Did, HostCommand, Reviewed, Start,
    always::{self, Allowed, Grant},
    form, guardian, shape, tool,
};

const MAX_TRACKED_TOOL_CALLS: usize = 256;
/// The shell the host runs commands in for an agent, as far as reading them goes.
const HOST_SHELL: always::Shell = if cfg!(windows) { always::Shell::PowerShell } else { always::Shell::Posix };

/// Remembers recent in-flight `tool_call` / `tool_call_update` payloads by `toolCallId`, which is a
/// call's own only in the session it is made in (a subagent's, or none for the agent's), so that a
/// subsequent `session/request_permission` whose `toolCall` omits `name`, `rawInput`, `args`, or
/// `_meta` still has full context for auto-allow, Guardian, and request formatting.
#[derive(Default)]
pub(super) struct ToolCalls {
    by_id: HashMap<CallId, Value>,
    order: VecDeque<CallId>,
}

/// The session a call is made in, and its id there.
type CallId = (Option<String>, String);

fn call_id(session: Option<&str>, id: &str) -> CallId {
    (session.map(str::to_owned), id.to_owned())
}

/// The tool call an ACP v2 agent asks about, which may be no more than a command to run.
fn subject_call(params: &Value) -> Option<Value> {
    let subject = &params["subject"];
    match subject["type"].as_str()? {
        "tool_call" => Some(subject["toolCall"].clone()).filter(Value::is_object),
        "command" => Some(json!({
            "toolCallId": subject["toolCallId"],
            "title": subject["command"],
            "kind": "execute",
            "rawInput": { "command": subject["command"], "cwd": subject["cwd"] },
        })),
        _ => None,
    }
}

impl ToolCalls {
    pub(super) fn record(&mut self, session: Option<&str>, update: &Value) {
        if !matches!(update["sessionUpdate"].as_str(), Some("tool_call" | "tool_call_update")) {
            return;
        }
        let Some(id) = update["toolCallId"].as_str().map(|id| call_id(session, id)) else { return };
        if matches!(update["status"].as_str(), Some("completed" | "failed")) {
            self.by_id.remove(&id);
            if self.order.len() > MAX_TRACKED_TOOL_CALLS * 2 {
                self.order.retain(|known| self.by_id.contains_key(known));
            }
            return;
        }
        if !self.by_id.contains_key(&id) {
            self.by_id.insert(id.clone(), json!({}));
            self.order.push_back(id.clone());
            while self.by_id.len() > MAX_TRACKED_TOOL_CALLS {
                let Some(oldest) = self.order.pop_front() else { break };
                self.by_id.remove(&oldest);
            }
        }
        let Some(entry) = self.by_id.get_mut(&id).and_then(Value::as_object_mut) else { return };
        for key in ["name", "kind", "title"] {
            if let Some(val) = update[key].as_str().filter(|val| !val.is_empty()) {
                entry.insert(key.to_owned(), Value::String(val.to_owned()));
            }
        }
        for key in ["rawInput", "args"] {
            if update[key].as_object().is_some_and(|map| !map.is_empty()) {
                entry.insert(key.to_owned(), update[key].clone());
            }
        }
        if let Some(meta) = update["_meta"].as_object() {
            let target = entry.entry("_meta".to_owned()).or_insert_with(|| json!({}));
            if let Some(target) = target.as_object_mut() {
                for (k, v) in meta {
                    target.insert(k.clone(), v.clone());
                }
            }
        }
    }

    fn enrich<'a>(&self, session: Option<&str>, params: &'a Value) -> Cow<'a, Value> {
        let owned = subject_call(params).filter(|_| !params["toolCall"].is_object()).map(|call| {
            let mut normalized = params.clone();
            normalized["toolCall"] = call;
            normalized
        });
        let current = owned.as_ref().unwrap_or(params);
        let Some(cached) = current["toolCall"]["toolCallId"].as_str().and_then(|id| self.get(session, id)) else {
            return match owned {
                Some(normalized) => Cow::Owned(normalized),
                None => Cow::Borrowed(params),
            };
        };
        let Some(cached) = cached.as_object() else {
            return match owned {
                Some(normalized) => Cow::Owned(normalized),
                None => Cow::Borrowed(params),
            };
        };
        let mut enriched = owned.unwrap_or_else(|| params.clone());
        let Some(call) = enriched["toolCall"].as_object_mut() else {
            return Cow::Owned(enriched);
        };
        for key in ["name", "kind", "title"] {
            let missing = call.get(key).and_then(Value::as_str).is_none_or(str::is_empty);
            if missing && let Some(val) = cached.get(key) {
                call.insert(key.to_owned(), val.clone());
            }
        }
        for key in ["rawInput", "args"] {
            let missing = !call.get(key).and_then(Value::as_object).is_some_and(|map| !map.is_empty());
            if missing && let Some(val) = cached.get(key) {
                call.insert(key.to_owned(), val.clone());
            }
        }
        if let Some(meta) = cached.get("_meta").and_then(Value::as_object) {
            let target = call.entry("_meta".to_owned()).or_insert_with(|| json!({}));
            if let Some(target) = target.as_object_mut() {
                for (k, v) in meta {
                    target.entry(k.clone()).or_insert_with(|| v.clone());
                }
            }
        }
        Cow::Owned(enriched)
    }

    pub(super) fn get(&self, session: Option<&str>, id: &str) -> Option<&Value> {
        self.by_id.get(&call_id(session, id))
    }

    pub(super) fn clear(&mut self) {
        self.by_id.clear();
        self.order.clear();
    }
}

/// The agent's own "this once" to answer what it asks with, when the person need not be asked: a
/// call of Icebow's own tool, a command the person let it run without asking, or (when `routine`
/// is true) a routine non-destructive git / GitHub PR workflow command.
fn unasked<'a>(
    params: &'a Value,
    allowed: &Allowed,
    routine: bool,
    planning: bool,
    shell: always::Shell,
    roots: &[PathBuf],
) -> Option<&'a Value> {
    if planning {
        tool::auto_allow_while_planning(&params["toolCall"])?;
        return shape::allow_once(params);
    }
    if tool::auto_allow(&params["toolCall"]).is_some() {
        return shape::allow_once(params);
    }
    if guardian::is_hard_gated_or_disallowed_for(params, roots, shell)
        || !allowed.lets_for(params, routine, shell, roots)
    {
        return None;
    }
    shape::allow_once(params)
}

/// The agent's own "this once" to answer a safe workspace/worktree file tool when the session is
/// in an auto-edits ACP mode (`auto`, `accept-edits`, `acceptEdits`) outside planning and
/// read-only mode, even when Guardian is off.
fn auto_file_allow<'a>(
    params: &'a Value,
    options: &[AgentOption],
    read_only: bool,
    planning: bool,
    roots: &[PathBuf],
) -> Option<&'a Value> {
    if read_only || planning || !shape::auto_edits_mode(options) {
        return None;
    }
    guardian::review_auto_file_tool(params, roots)?;
    shape::allow_once(params)
}

/// Something the agent asked the person and waits to hear, in or after a turn.
pub(super) struct Pending {
    /// The id of the request the person sees.
    pub(super) request: String,
    /// The id of the agent's own call that asked it.
    pub(super) asked: Value,
    /// For questions asked as a form, how their answers go back into it.
    pub(super) form: Option<form::Form>,
    /// Icebow's own "always" among its choices, for an agent that offers none.
    pub(super) always: Option<always::Offered>,
    /// Cross-session "always allow" for an Icebow plugin MCP tool `(plugin, tool)`.
    pub(super) plugin_always: Option<(String, String)>,
    /// The agent's own choice that allows what it asks this once, which Icebow's "allow all while
    /// it plans" comes to.
    pub(super) allows: Option<Value>,
    /// Whether this request is a plan approval card (rejecting it cancels the turn normally so the
    /// session rests in plan mode).
    pub(super) is_plan: bool,
    /// Whether approving this request grants one `preview_act` `eval` invocation.
    pub(super) is_preview_eval: bool,
}

impl Pending {
    pub(super) fn allows_choice(&self, choice: &str) -> bool {
        if choice == shape::ALLOW_WHILE_PLANNING {
            return true;
        }
        if self.always.is_some() && choice == "icebow-always" {
            return true;
        }
        if self.plugin_always.is_some() && choice == always::PLUGIN_ALWAYS {
            return true;
        }
        if self.form.as_ref().is_some_and(|form| form.is_accept_choice(choice)) {
            return true;
        }
        self.allows.as_ref().and_then(Value::as_str) == Some(choice)
    }

    /// What the agent hears of the person's choice: the option itself, its own "this once" for
    /// Icebow's "always", or the elicitation response (accept / decline).
    pub(super) fn chose(&self, choice: &str) -> Value {
        let option = match &self.allows {
            Some(allows)
                if choice == shape::ALLOW_WHILE_PLANNING
                    || (self.plugin_always.is_some() && choice == always::PLUGIN_ALWAYS) =>
            {
                allows.clone()
            }
            _ => json!(self.always.as_ref().map_or(choice, |always| always.option(choice))),
        };
        match &self.form {
            None => json!({ "outcome": { "outcome": "selected", "optionId": option } }),
            Some(form) => form.chose(choice),
        }
    }

    /// What the agent hears when the turn that asked is stopped.
    pub(super) fn called_off(&self) -> Value {
        match self.form {
            None => json!({ "outcome": { "outcome": "cancelled" } }),
            Some(_) => json!({ "action": "cancel" }),
        }
    }
}

impl<F: Fn(u64, Did)> Runner<F> {
    /// Puts what the agent asks to the person, in a turn or after it: something it still works on
    /// on its own, such as an agent of its own in the background, may ask after the turn ends. One
    /// that works in a session of its own asks from there.
    pub(super) async fn permission(&mut self, id: Value, params: &Value) -> Result<()> {
        if matches!(self.doing, Doing::Compacting { kind: CompactKind::FreshHandoff, .. }) {
            let outcome = match shape::reject_once(params) {
                Some(no) => json!({ "outcome": "selected", "optionId": no }),
                None => json!({ "outcome": "cancelled" }),
            };
            let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
            return wire(&mut self.session)?.send(reply).await;
        }
        let asks_in = self.asks_in(self.subagent_of(params));
        let enriched = self.tool_calls.enrich(asks_in, params);
        let params = enriched.as_ref();
        let shell = self.session.as_ref().map_or(always::Shell::Posix, |session| session.wire.dialect().shell());
        let roots = self.roots();
        if self.start.read_only {
            match guardian::review_read_only_for(params, &roots, shell) {
                guardian::Verdict::Allow(summary) => {
                    if let Some(yes) = shape::allow_once(params) {
                        (self.did)(
                            self.last,
                            Did::Step {
                                text: format!("Read-only allowed: {summary}"),
                                detail: Some(StepDetail {
                                    kind: Some(StepKind::Guardian),
                                    status: StepStatus::Done,
                                    ..StepDetail::default()
                                }),
                                update: false,
                            },
                        );
                        let outcome = json!({ "outcome": "selected", "optionId": yes });
                        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
                        return wire(&mut self.session)?.send(reply).await;
                    }
                }
                guardian::Verdict::Deny(reason) => {
                    // Without a "reject once" of its own the request is cancelled: it must never
                    // fall through to the routines and Guardian that may allow it.
                    self.read_only_denied = Some(reason.clone());
                    (self.did)(
                        self.last,
                        Did::Step {
                            text: format!("Read-only blocked: {reason}"),
                            detail: Some(StepDetail {
                                kind: Some(StepKind::Guardian),
                                status: StepStatus::Failed,
                                ..StepDetail::default()
                            }),
                            update: false,
                        },
                    );
                    let outcome = match shape::reject_once(params) {
                        Some(no) => json!({ "outcome": "selected", "optionId": no }),
                        None => json!({ "outcome": "cancelled" }),
                    };
                    let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
                    return wire(&mut self.session)?.send(reply).await;
                }
                guardian::Verdict::Ask => {}
            }
        }
        let planning = shape::planning(&self.options).is_some();
        let planning_safe = planning && guardian::review_while_planning_for(params, &roots, shell);
        let shared_workspace_busy = !self.start.read_only
            && self.start.workspace_conflict.as_ref().is_some_and(|check| check.0(&self.start.folders))
            && guardian::is_workspace_mutating_for(params, &roots, shell);
        let auto_routine = !planning && !self.start.read_only && !shared_workspace_busy;
        let allowed = if shared_workspace_busy {
            None
        } else {
            unasked(params, &self.allowed, auto_routine, planning, shell, &roots)
                .or_else(|| shape::allow_once(params).filter(|_| planning_safe && self.allowed_while_planning))
        };
        if let Some(yes) = allowed {
            let outcome = json!({ "outcome": "selected", "optionId": yes });
            let allowed = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
            return wire(&mut self.session)?.send(allowed).await;
        }
        if self.start.guardian && !planning && !shared_workspace_busy {
            let async_review =
                guardian::will_run_async_classifier_for(params, &roots, self.start.classifier.as_ref(), shell);
            if async_review {
                (self.did)(self.last, Did::Busy(Some("Guardian reviewing\u{2026}".into())));
            }
            let verdict = guardian::review_for(params, &roots, self.start.classifier.as_ref(), shell).await;
            if async_review {
                (self.did)(self.last, Did::Busy(None));
            }
            match verdict {
                guardian::Verdict::Allow(summary) => {
                    if let Some(yes) = shape::allow_once(params) {
                        (self.did)(
                            self.last,
                            Did::Step {
                                text: format!("Guardian allowed: {summary}"),
                                detail: Some(StepDetail {
                                    kind: Some(StepKind::Guardian),
                                    status: StepStatus::Done,
                                    ..StepDetail::default()
                                }),
                                update: false,
                            },
                        );
                        let outcome = json!({ "outcome": "selected", "optionId": yes });
                        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
                        return wire(&mut self.session)?.send(reply).await;
                    }
                }
                guardian::Verdict::Deny(reason) => {
                    if let Some(no) = shape::reject_once(params) {
                        (self.did)(
                            self.last,
                            Did::Step {
                                text: format!("Guardian blocked: {reason}"),
                                detail: Some(StepDetail {
                                    kind: Some(StepKind::Guardian),
                                    status: StepStatus::Failed,
                                    ..StepDetail::default()
                                }),
                                update: false,
                            },
                        );
                        let outcome = json!({ "outcome": "selected", "optionId": no });
                        let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
                        return wire(&mut self.session)?.send(reply).await;
                    }
                }
                guardian::Verdict::Ask => {}
            }
        } else if !self.start.read_only
            && !planning
            && !shared_workspace_busy
            && let Some(yes) = auto_file_allow(params, &self.options, self.start.read_only, planning, &roots)
        {
            let outcome = json!({ "outcome": "selected", "optionId": yes });
            let reply = json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } });
            return wire(&mut self.session)?.send(reply).await;
        }
        self.asked_for += 1;
        let mut request = shape::request(params, self.asked_for);
        // Calls of two sessions may go by the same id, which the answer goes by too.
        if self.pending.iter().any(|pending| pending.request == request.id) {
            request.id = format!("{}:r{}", request.id, self.asked_for);
        }
        if shared_workspace_busy {
            request.details.push(RequestDetail {
                label: "Shared workspace".to_owned(),
                text: "The main session is currently running in this folder. Confirm before modifying files."
                    .to_owned(),
            });
        }
        // While it plans, one tap allows read-only exploration until it is done planning; else a
        // plugin tool or command line it asks about can be allowed from then on.
        let (always, plugin_always) = if planning {
            if planning_safe {
                request = shape::while_planning(request);
            }
            (None, None)
        } else if shared_workspace_busy {
            (None, None)
        } else if let Some(target) = always::offer_plugin_always(params, &mut request) {
            (None, Some(target))
        } else {
            (always::offer(params, &mut request, shell), None)
        };
        let allows = shape::allow_once(params).cloned();
        let is_plan = request.plan.is_some();
        let is_preview_eval = tool::is_gated_preview_act_call(&params["toolCall"]);
        self.pending.push(Pending {
            request: request.id.clone(),
            asked: id,
            form: None,
            always,
            plugin_always,
            allows,
            is_plan,
            is_preview_eval,
        });
        self.refresh_implicit_settle();
        (self.did)(self.last, Did::Asked(request));
        Ok(())
    }

    /// The folders the agent may work in unasked: the session's, and those its files come and go by.
    fn roots(&self) -> Vec<PathBuf> {
        let Start { folders, outbox, inbox, attached, .. } = &self.start;
        folders.iter().chain([outbox, inbox, attached]).cloned().collect()
    }

    /// What holds for a command Icebow is to run for the agent. While it plans, or only reads, the
    /// person is asked about each; while it may do anything unasked, about none. Neither what they
    /// allowed nor their reviewer has a say in what is always asked about, as a deletion.
    pub(super) async fn review_command(&self, command: &HostCommand) -> Reviewed {
        if self.start.read_only || shape::planning(&self.options).is_some() {
            return Reviewed::Asks(None);
        }
        if shape::unrestricted_mode(&self.options) {
            return Reviewed::Runs;
        }
        let (line, guardian) = (command.line.as_str(), self.start.guardian);
        // Its own folder goes first, as the one its relative paths start from.
        let roots = [vec![command.folder.clone()], self.roots()].concat();
        // The request the agent would make to run it itself.
        let asked = json!({ "toolCall": { "kind": "execute", "title": line, "rawInput": { "command": line } } });
        let shared_workspace_busy =
            self.start.workspace_conflict.as_ref().is_some_and(|check| check.0(&self.start.folders));
        if cfg!(windows) && guardian::is_misread_on_windows(line, command.serves)
            || shared_workspace_busy && guardian::is_workspace_mutating_for(&asked, &roots, HOST_SHELL)
            || guardian::is_hard_gated_or_disallowed_for(&asked, &roots, HOST_SHELL)
        {
            return Reviewed::Asks(None);
        }
        let safe_server = guardian && command.serves && guardian::is_safe_dev_server_command(line, &roots);
        if safe_server || self.allowed.lets_for(&asked, true, HOST_SHELL, &roots) {
            return Reviewed::Runs;
        }
        if guardian {
            match guardian::review_for(&asked, &roots, self.start.classifier.as_ref(), HOST_SHELL).await {
                guardian::Verdict::Allow(_) => return Reviewed::Runs,
                guardian::Verdict::Deny(reason) => return Reviewed::Refused(reason),
                guardian::Verdict::Ask => {}
            }
        }
        Reviewed::Asks(Grant::of(line, HOST_SHELL))
    }

    /// Puts the questions the agent asks as a form to the person; a form Icebow cannot show is
    /// declined, as if the person had skipped it.
    pub(super) async fn elicited(&mut self, id: Value, params: &Value, line: &str) -> Result<()> {
        if matches!(self.doing, Doing::Compacting { kind: CompactKind::FreshHandoff, .. }) {
            let declined = json!({ "jsonrpc": "2.0", "id": id, "result": { "action": "decline" } });
            return wire(&mut self.session)?.send(declined).await;
        }
        self.asked_for += 1;
        let Some((mut request, form)) = form::asked(line, self.asked_for) else {
            let declined = json!({ "jsonrpc": "2.0", "id": id, "result": { "action": "decline" } });
            return wire(&mut self.session)?.send(declined).await;
        };
        if let Some(call_id) = params["toolCallId"].as_str()
            && let Some(cached) = self.tool_calls.get(self.asks_in(self.subagent_of(params)), call_id)
        {
            if request.what.is_none()
                && let Some(title) = shape::call_title(cached, None)
            {
                request.what = Some(title);
            }
            if request.details.is_empty()
                && let Some(args) = cached.get("rawInput").or_else(|| cached.get("args"))
                && args.as_object().is_some_and(|map| !map.is_empty())
                && let Ok(pretty) = serde_json::to_string_pretty(args)
            {
                let (capped, _) = shape::cap_step_output(&pretty);
                request.details.push(RequestDetail { label: "Arguments".to_owned(), text: capped });
            }
        }
        self.pending.push(Pending {
            request: request.id.clone(),
            asked: id,
            form: Some(form),
            always: None,
            plugin_always: None,
            allows: None,
            is_plan: false,
            is_preview_eval: false,
        });
        self.refresh_implicit_settle();
        (self.did)(self.last, Did::Asked(request));
        Ok(())
    }

    /// Answers what the agent asked as `request`, with what `answer` makes of it.
    pub(super) async fn reply(&mut self, request: &str, answer: impl FnOnce(&Pending) -> Option<Value>) -> Result<()> {
        let Some(at) = self.pending.iter().position(|pending| pending.request == request) else { return Ok(()) };
        let Some(result) = answer(&self.pending[at]) else { return Ok(()) };
        let pending = self.pending.remove(at);
        self.refresh_implicit_settle();
        wire(&mut self.session)?.send(json!({ "jsonrpc": "2.0", "id": pending.asked, "result": result })).await
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn auto_edits_acp_modes_approve_safe_workspace_and_worktree_file_tools_without_guardian() {
        let tmp = std::env::temp_dir().join(format!("icebow-acp-auto-edits-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        let linked = tmp.join("worktrees/w1142-hooks");
        let unrelated = tmp.join("worktrees/other");
        std::fs::create_dir_all(repo.join(".git/worktrees/w1142-hooks")).unwrap();
        std::fs::create_dir_all(repo.join(".git/hooks")).unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::create_dir_all(linked.join("src")).unwrap();
        std::fs::create_dir_all(unrelated.join("src")).unwrap();
        std::fs::write(repo.join(".git/worktrees/w1142-hooks/gitdir"), format!("{}\n", linked.join(".git").display()))
            .unwrap();

        let repo_file = repo.join("src/main.rs");
        let wt_file = linked.join("src/role_hooks.rs");
        let unrelated_file = unrelated.join("src/other.rs");
        std::fs::write(&repo_file, "fn main() {}\n").unwrap();
        std::fs::write(&wt_file, "pub fn hook() {}\n").unwrap();
        std::fs::write(&unrelated_file, "pub fn other() {}\n").unwrap();

        let mode_opt = |current: &str| {
            vec![AgentOption {
                id: "mode".into(),
                name: "Mode".into(),
                category: "mode".into(),
                current: current.into(),
                ..AgentOption::default()
            }]
        };
        let file_req = |kind: &str, path: &Path| {
            json!({
                "toolCall": { "kind": kind, "title": format!("{kind} {}", path.display()), "rawInput": { "Path": path.to_string_lossy() } },
                "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
            })
        };
        let roots = vec![repo.clone()];

        for mode in ["auto", "accept-edits", "acceptEdits"] {
            let opts = mode_opt(mode);
            for kind in ["read", "search", "edit", "write"] {
                assert_eq!(
                    auto_file_allow(&file_req(kind, &repo_file), &opts, false, false, &roots),
                    Some(&json!("allow")),
                    "{mode} should allow {kind} in workspace"
                );
                assert_eq!(
                    auto_file_allow(&file_req(kind, &wt_file), &opts, false, false, &roots),
                    Some(&json!("allow")),
                    "{mode} should allow {kind} in linked worktree"
                );
            }
            // Sensitive paths and unrelated worktrees stay blocked.
            assert_eq!(
                auto_file_allow(&file_req("edit", &unrelated_file), &opts, false, false, &roots),
                None,
                "{mode} must block unrelated worktree"
            );
            assert_eq!(
                auto_file_allow(&file_req("write", &repo.join(".git/hooks/pre-commit")), &opts, false, false, &roots),
                None,
                "{mode} must block sensitive .git/hooks"
            );
            // Shell commands are never auto-approved by auto_file_allow.
            let exec_req = json!({
                "toolCall": { "kind": "execute", "rawInput": { "CommandLine": "cargo test" } },
                "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
            });
            assert_eq!(auto_file_allow(&exec_req, &opts, false, false, &roots), None);
        }

        // Default mode, planning, and read-only must not auto-approve.
        assert_eq!(auto_file_allow(&file_req("edit", &wt_file), &mode_opt("default"), false, false, &roots), None);
        assert_eq!(auto_file_allow(&file_req("edit", &wt_file), &mode_opt("auto"), false, true, &roots), None);
        assert_eq!(auto_file_allow(&file_req("edit", &wt_file), &mode_opt("auto"), true, false, &roots), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn while_it_plans_watching_what_runs_is_unasked_but_starting_a_command_is_not() {
        let allowed = Allowed::new(Vec::new());
        let planning = |given: Value| {
            let call = json!({
                "toolCall": { "name": "mcp__icebow__watch_background", "kind": "other", "rawInput": given },
                "options": [{ "optionId": "allow", "name": "Allow", "kind": "allow_once" }]
            });
            unasked(&call, &allowed, false, true, always::Shell::Posix, &[]).is_some()
        };
        assert!(planning(json!({ "kind": "process", "pid": 42 })));
        assert!(planning(json!({ "kind": "workflow", "branch": "main" })));
        assert!(!planning(json!({ "kind": "command", "command": "make release" })));
        assert!(!planning(json!({ "kind": "workflow", "stop": true })), "it would end running commands");
    }

    #[test]
    fn permission_request_inherits_tool_call_context_for_lazy_icebow_mcp_auto_allow() {
        let mut tracked = ToolCalls::default();
        tracked.record(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call_claim_1",
                "name": "call_mcp_tool",
                "kind": "other",
                "title": "MCP Tool claim",
                "status": "pending",
                "rawInput": {
                    "ServerName": "icebow",
                    "ToolName": "claim",
                    "Arguments": { "what": "the screen", "why": "capture" }
                }
            }),
        );
        tracked.record(
            None,
            &json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "call_other_1",
                "name": "call_mcp_tool",
                "kind": "other",
                "title": "MCP Tool claim",
                "status": "pending",
                "rawInput": {
                    "ServerName": "github",
                    "ToolName": "claim",
                    "Arguments": {}
                }
            }),
        );

        let allowed = Allowed::new(Vec::new());
        let options = json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
        ]);

        // Minimal permission request (exact shape seen in Antigravity: only toolCallId + title).
        let icebow_perm = json!({
            "toolCall": { "toolCallId": "call_claim_1", "title": "MCP Tool claim", "kind": "other" },
            "options": options
        });
        assert_eq!(
            unasked(&icebow_perm, &allowed, false, false, always::Shell::Posix, &[]),
            None,
            "raw minimal payload lacks server proof"
        );
        let enriched = tracked.enrich(None, &icebow_perm);
        assert_eq!(unasked(&enriched, &allowed, false, false, always::Shell::Posix, &[]), Some(&json!("allow")));

        // Another MCP server's `claim` tool still prompts.
        let other_perm = json!({
            "toolCall": { "toolCallId": "call_other_1", "title": "MCP Tool claim", "kind": "other" },
            "options": options
        });
        let enriched_other = tracked.enrich(None, &other_perm);
        assert_eq!(unasked(&enriched_other, &allowed, false, false, always::Shell::Posix, &[]), None);

        // Completing a tool call prunes it from the tracker.
        tracked.record(
            None,
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call_claim_1",
                "status": "completed"
            }),
        );
        let after_done = tracked.enrich(None, &icebow_perm);
        assert_eq!(unasked(&after_done, &allowed, false, false, always::Shell::Posix, &[]), None);

        // ACP v2 permission request with `subject: { type: "tool_call", toolCall: ... }` normalizes into `toolCall`.
        tracked.record(
            None,
            &json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "call_v2_1",
                "name": "mcp__icebow__claim",
                "kind": "other",
                "title": "claim",
                "status": "pending",
                "rawInput": { "what": "the screen" }
            }),
        );
        let v2_perm = json!({
            "sessionId": "s1",
            "subject": { "type": "tool_call", "toolCall": { "toolCallId": "call_v2_1" } },
            "options": options
        });
        let enriched_v2 = tracked.enrich(None, &v2_perm);
        assert_eq!(enriched_v2["toolCall"]["name"], "mcp__icebow__claim");
        assert_eq!(unasked(&enriched_v2, &allowed, false, false, always::Shell::Posix, &[]), Some(&json!("allow")));
    }

    #[test]
    fn routine_commit_and_pr_auto_allow_for_claude_and_antigravity_without_bypassing_hard_gates() {
        let tmp = std::env::temp_dir().join(format!("icebow-acp-commit-pr-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(repo.join("pr_body.md"), "## Summary\n").unwrap();

        let allowed = Allowed::new(Vec::new());
        let roots = vec![repo.clone()];
        let claude_options = json!([
            { "optionId": "allow-once", "name": "Yes", "kind": "allow_once" },
            { "optionId": "allow-always", "name": "Yes, always", "kind": "allow_always" },
            { "optionId": "reject-once", "name": "No", "kind": "reject_once" }
        ]);
        let req = |cmd: &str| {
            json!({
                "toolCall": { "name": "Bash", "kind": "execute", "rawInput": { "command": cmd } },
                "options": claude_options
            })
        };

        let claude_commit = "git commit -m \"$(cat <<'EOF'\n/plan: fix blur\n\n- Updated `src/ui.rs`\nEOF\n)\"";
        let claude_pr =
            "gh pr create --title \"Fix blur\" --body \"$(cat <<'EOF'\n## Summary\n- Fixed `blur.rs`\nEOF\n)\"";
        assert_eq!(
            unasked(&req(claude_commit), &allowed, true, false, always::Shell::Posix, &roots),
            Some(&json!("allow-once"))
        );
        assert_eq!(
            unasked(&req(claude_pr), &allowed, true, false, always::Shell::Posix, &roots),
            Some(&json!("allow-once"))
        );
        assert_eq!(
            unasked(
                &req("gh pr create --title \"Fix\" --body-file pr_body.md"),
                &allowed,
                true,
                false,
                always::Shell::Posix,
                &roots
            ),
            Some(&json!("allow-once"))
        );

        let ps_pr = "$body = @'\n## Summary\n- Fixed `blur.rs`\n'@\ngh pr create --title \"Fix\" --body $body";
        assert_eq!(
            unasked(&req(ps_pr), &allowed, true, false, always::Shell::PowerShell, &roots),
            Some(&json!("allow-once"))
        );

        // Hard-gated actions and planning mode must still prompt.
        assert_eq!(unasked(&req("gh pr merge 12"), &allowed, true, false, always::Shell::Posix, &roots), None);
        assert_eq!(
            unasked(&req("git push --force origin main"), &allowed, true, false, always::Shell::Posix, &roots),
            None
        );
        assert_eq!(
            unasked(
                &req("gh pr create --title \"x\" --body-file /etc/passwd"),
                &allowed,
                true,
                false,
                always::Shell::Posix,
                &roots
            ),
            None
        );
        assert_eq!(unasked(&req(claude_commit), &allowed, true, true, always::Shell::Posix, &roots), None);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn plugin_tool_prompt_offers_cross_session_always_allow_and_respects_approval_always() {
        use icebow_proto::{PluginToolApproval, PluginToolSpec};

        tool::sync_plugin_tool_policies(&[
            PluginToolSpec {
                plugin: "discord".into(),
                name: "post_message".into(),
                mcp_name: "plugin_discord__post_message".into(),
                description: "Posts a message to a Discord channel.".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                read_only: false,
                auto_allow: false,
                approval: PluginToolApproval::Auto,
                untrusted_output: false,
            },
            PluginToolSpec {
                plugin: "deploy".into(),
                name: "prod".into(),
                mcp_name: "plugin_deploy__prod".into(),
                description: "Deploys to prod.".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                read_only: false,
                auto_allow: false,
                approval: PluginToolApproval::Always,
                untrusted_output: false,
            },
        ]);

        let options = json!([
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" }
        ]);
        let post_params = json!({
            "toolCall": {
                "name": "call_mcp_tool",
                "title": "MCP Tool plugin_discord__post_message",
                "rawInput": {
                    "ServerName": "icebow",
                    "ToolName": "plugin_discord__post_message",
                    "Arguments": { "channel_id": "123", "content": "hi" }
                }
            },
            "options": options
        });
        let allowed = Allowed::new(Vec::new());
        assert_eq!(unasked(&post_params, &allowed, true, false, always::Shell::Posix, &[]), None);

        let mut req = shape::request(&post_params, 1);
        let offered = always::offer_plugin_always(&post_params, &mut req);
        assert_eq!(offered, Some(("discord".to_owned(), "post_message".to_owned())));
        assert!(req.choices.iter().any(|c| c.id == always::PLUGIN_ALWAYS));

        let deploy_params = json!({
            "toolCall": {
                "name": "mcp__icebow__plugin_deploy__prod",
                "title": "MCP Tool plugin_deploy__prod"
            },
            "options": options
        });
        let mut deploy_req = shape::request(&deploy_params, 2);
        assert_eq!(always::offer_plugin_always(&deploy_params, &mut deploy_req), None);

        // Once the user opts into auto-allow, `unasked` approves immediately with no prompt.
        tool::sync_plugin_tool_policies(&[PluginToolSpec {
            plugin: "discord".into(),
            name: "post_message".into(),
            mcp_name: "plugin_discord__post_message".into(),
            description: "Posts a message to a Discord channel.".into(),
            input_schema: json!({ "type": "object", "properties": {} }),
            read_only: false,
            auto_allow: true,
            approval: PluginToolApproval::Auto,
            untrusted_output: false,
        }]);
        assert_eq!(unasked(&post_params, &allowed, true, false, always::Shell::Posix, &[]), Some(&json!("allow")));
        tool::sync_plugin_tool_policies(&[]);
    }
}
