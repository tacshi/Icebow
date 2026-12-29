//! Inbound Rex -> Icebow `client_perform_requested` action handlers (`icebow.*`), `host.unasked`
//! authorization checks, bounded `hand_file` decoding, and verified `reply_back` delivery.

use std::{
    path::PathBuf,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    ConsultSidecar, Event, HostId, Item, JobShell, Saying, SessionId, SessionState, SessionSummary, SidecarAccess,
    SidecarContextMode, THIS_COMPUTER,
};
use serde_json::{Value, json};
use tokio::sync::broadcast;

use super::{
    DEFAULT_REX_WAIT_SESSION_SECONDS, MAX_HAND_FILE_BYTES, MAX_HAND_FILENAME_CHARS, MAX_REX_NOTIFY_BODY_CHARS,
    MAX_REX_NOTIFY_TITLE_CHARS, MAX_REX_WAIT_SECONDS, REX_REPLY_BACK_TTL, REX_RPC_TIMEOUT, REX_SUBMIT_PAUSE, RexBridge,
    RexJobRequest,
    client::{PerformHandler, RexClient, RexPerformReply, RexPerformRequest},
    config::{encode_reply_back_input, format_inbound_rex_message, format_outbound_rex_reply, is_safe_reply_back_pane},
    query::{fetch_terminal_meta, resolve_rex_block},
};
use crate::host::shared::Change;

impl RexBridge {
    fn is_host_unasked(&self) -> bool {
        self.pairing.unasked(&HostId(THIS_COMPUTER.to_owned()))
    }

    pub(super) fn make_perform_handler(self: &Arc<Self>, host_id: String, host_label: String) -> PerformHandler {
        let this = self.clone();
        Arc::new(move |req: RexPerformRequest| {
            let bridge = this.clone();
            let host_id = host_id.clone();
            let host_label = host_label.clone();
            Box::pin(async move { bridge.handle_perform(&host_id, &host_label, req).await })
        })
    }

    pub(super) async fn handle_perform(
        self: &Arc<Self>,
        host_id: &str,
        host_label: &str,
        req: RexPerformRequest,
    ) -> RexPerformReply {
        if !self.allow_anonymous_requesters && req.requester_principal_kind == "anonymous" {
            return RexPerformReply::Err {
                code: "refused".to_owned(),
                message: "Refusing anonymous Rex requester; connect over Tailscale or local socket.".to_owned(),
            };
        }

        match req.action.as_str() {
            "icebow.list_sessions" => self.action_list_sessions(&req.args),
            "icebow.read_session" => self.action_read_session(&req.args),
            "icebow.message_session" => self.action_message_session(host_id, host_label, &req).await,
            "icebow.start_session" => self.action_start_session(host_id, host_label, &req).await,
            "icebow.wait_session" => self.action_wait_session(host_id, &req).await,
            "icebow.list_computers" => self.action_list_computers(),
            "icebow.consult" => self.action_consult(host_id, host_label, &req).await,
            "icebow.notify" => self.action_notify(host_id, host_label, &req),
            "icebow.hand_file" => self.action_hand_file(host_id, &req),
            "icebow.run_on_computer" => self.action_run_on_computer(host_id, &req).await,
            "icebow.remote_job" => self.action_remote_job(&req).await,
            other => RexPerformReply::Err {
                code: "not_supported".to_owned(),
                message: format!("Unknown Icebow action `{other}`."),
            },
        }
    }

    fn action_list_sessions(&self, args: &Value) -> RexPerformReply {
        let running_only = args["running_only"].as_bool().unwrap_or(false);
        let store = self.shared.store();
        let sessions: Vec<SessionSummary> = match store.snapshot() {
            Ok(Event::Snapshot { sessions, .. }) => sessions,
            Ok(_) => Vec::new(),
            Err(err) => {
                return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
            }
        };
        let projects = store.projects().unwrap_or_default();
        drop(store);

        let items: Vec<Value> = sessions
            .into_iter()
            .filter(|s| !s.archived && (!running_only || s.state == SessionState::Running))
            .map(|s| {
                json!({
                    "session": s.id.0,
                    "title": s.title,
                    "state": format!("{:?}", s.state).to_ascii_lowercase(),
                    "says": s.says,
                    "projects": s.projects,
                    "agent": s.agent,
                    "updated_ms": s.updated_ms,
                })
            })
            .collect();
        let proj_items: Vec<Value> = projects.into_iter().map(|p| json!({ "name": p.name, "path": p.path })).collect();

        let mut payload = json!({
            "computer": icebow_link::machine_name(),
            "sessions": items,
            "projects": proj_items,
        });
        if let Some(provider) = self.computers_provider.get() {
            let overview = provider();
            if let Some(agents) = overview.get("agents") {
                payload["agents"] = agents.clone();
            }
        }
        RexPerformReply::Ok(payload)
    }

    fn action_list_computers(&self) -> RexPerformReply {
        let Some(provider) = self.computers_provider.get() else {
            return RexPerformReply::Ok(json!({
                "computer": icebow_link::machine_name(),
                "agents": [],
                "paired_computers": [],
            }));
        };
        RexPerformReply::Ok(provider())
    }

    async fn action_consult(
        self: &Arc<Self>,
        host_id: &str,
        host_label: &str,
        req: &RexPerformRequest,
    ) -> RexPerformReply {
        let Some(agent) =
            req.args["agent"].as_str().map(|s| s.trim().trim_start_matches('@')).filter(|s| !s.is_empty())
        else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message:
                    "`agent` is required (e.g. codex, claude, agy). Call icebow.list_computers to see enabled providers."
                        .to_owned(),
            };
        };
        let Some(request) = req.args["request"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`request` is required.".to_owned(),
            };
        };
        let reply_target = match resolve_reply_back_target(req) {
            Ok(target) => target,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };
        let access = match req.args["access"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            None => SidecarAccess::ReadOnly,
            Some(raw) => match SidecarAccess::parse(raw) {
                Some(parsed) => parsed,
                None => {
                    return RexPerformReply::Err {
                        code: "bad_request".to_owned(),
                        message: format!("Unknown `access` `{raw}` (use read_only or workspace)."),
                    };
                }
            },
        };
        let parent_session =
            req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| SessionId(s.to_owned()));
        if access == SidecarAccess::Workspace && !self.is_host_unasked() {
            return RexPerformReply::Err {
                code: "refused".to_owned(),
                message: "Workspace-write sidecar consultation from Rex requires `Auto-allow on this computer` (`unasked`) to be enabled on the Icebow host.".to_owned(),
            };
        }
        if !self.is_host_unasked()
            && !parent_session.as_ref().is_some_and(|sid| {
                self.has_recent_outbound(sid, host_id, req.session_id.as_deref(), req.block_id.as_deref())
            })
        {
            return RexPerformReply::Err {
                code: "refused".to_owned(),
                message: "Consulting an Icebow sidecar from Rex requires `Auto-allow on this computer` (`unasked`) to be enabled unless that Icebow session already messaged this Rex pane.".to_owned(),
            };
        }
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let Some(consult_handler) = self.consult_handler.get().cloned() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Icebow host sidecars are not ready.".to_owned(),
            };
        };

        let model = req.args["model"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let effort = req.args["effort"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let reset = req.args["reset"].as_bool().unwrap_or(false);

        let wait_secs = req.args["wait_seconds"].as_u64().unwrap_or(0).min(MAX_REX_WAIT_SECONDS);
        let need_listener = wait_secs > 0 || reply_target.is_some();
        let mut changes = need_listener.then(|| self.shared.listen());
        let started_at = Instant::now();

        let formatted = format_inbound_rex_message(host_label, req, request, reply_target.is_some());
        let consult_req = ConsultSidecar {
            session: parent_session,
            agent: agent.to_owned(),
            model,
            effort,
            access,
            context_mode: SidecarContextMode::Auto,
            text: formatted,
            reset,
            wait_seconds: None,
            from_agent: true,
            ..ConsultSidecar::default()
        };

        let invoked = match tokio::task::spawn_blocking(move || consult_handler(&consult_req)).await {
            Ok(Ok(val)) => val,
            Ok(Err(err)) => return RexPerformReply::Err { code: "bad_request".to_owned(), message: err.to_string() },
            Err(err) => return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() },
        };

        let sidecar = &invoked["sidecar_invoked"];
        let child_id = sidecar["child"].as_str().unwrap_or_default().to_owned();
        let parent_id = sidecar["parent"].as_str().unwrap_or_default().to_owned();
        let child_sid = SessionId(child_id.clone());

        let mut carried_reply = None;
        if wait_secs > 0
            && !child_id.is_empty()
            && let Some(ref mut rx) = changes
            && let Some((state, reply_text)) =
                self.wait_for_session_turn(&child_sid, rx, Duration::from_secs(wait_secs), &mut carried_reply).await
        {
            return RexPerformReply::Ok(json!({
                "session": child_id,
                "parent": parent_id,
                "agent": sidecar["agent"],
                "handle": sidecar["handle"],
                "name": sidecar["name"],
                "model": sidecar["model"],
                "access": sidecar["access"],
                "state": format!("{state:?}").to_ascii_lowercase(),
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let mut reply_back_armed = false;
        if let (Some((rex_session, rex_block)), Some(rx)) = (reply_target, changes)
            && !child_id.is_empty()
        {
            self.spawn_reply_back(host_id.to_owned(), rex_session, rex_block, child_sid, started_at, rx, carried_reply);
            reply_back_armed = true;
        }

        let active_label = self.active_client_label(host_id);
        let hint = if reply_back_armed {
            format!(
                "Sidecar reply will be delivered back to this Rex pane automatically. Check progress with `rex -C {active_label} do icebow.read_session session={child_id} --json`."
            )
        } else {
            format!(
                "Call `rex -C {active_label} do icebow.wait_session session={child_id} --json` or `icebow.read_session` for the sidecar reply."
            )
        };
        RexPerformReply::Ok(json!({
            "session": child_id,
            "parent": parent_id,
            "agent": sidecar["agent"],
            "handle": sidecar["handle"],
            "name": sidecar["name"],
            "model": sidecar["model"],
            "access": sidecar["access"],
            "state": "running",
            "reply_back": reply_back_armed,
            "hint": hint,
        }))
    }

    fn action_notify(&self, host_id: &str, host_label: &str, req: &RexPerformRequest) -> RexPerformReply {
        let Some(raw_title) = req.args["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err { code: "bad_request".to_owned(), message: "`title` is required.".to_owned() };
        };
        if raw_title.chars().count() > MAX_REX_NOTIFY_TITLE_CHARS {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: format!("`title` must be {MAX_REX_NOTIFY_TITLE_CHARS} characters or fewer."),
            };
        }
        let body = req.args["body"].as_str().map(str::trim).filter(|s| !s.is_empty());
        if let Some(b) = body
            && b.chars().count() > MAX_REX_NOTIFY_BODY_CHARS
        {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: format!("`body` must be {MAX_REX_NOTIFY_BODY_CHARS} characters or fewer."),
            };
        }
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let linked_session =
            req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| SessionId(s.to_owned()));
        if let Some(ref sid) = linked_session
            && self.shared.store().summary(sid).ok().flatten().is_none()
        {
            return RexPerformReply::Err {
                code: "not_found".to_owned(),
                message: format!("Session `{}` does not exist on this Icebow host.", sid.0),
            };
        }
        let Some(pushes) = self.pushes.get().and_then(Weak::upgrade) else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Icebow push notifications are not initialized on this host.".to_owned(),
            };
        };
        let notice = icebow_proto::notice::rex_notify(host_label, raw_title, body);
        pushes.push_rex_blocked(notice, linked_session.clone(), None);
        RexPerformReply::Ok(json!({
            "sent": true,
            "host": host_label,
            "title": raw_title,
            "session": linked_session.map(|s| s.0),
        }))
    }

    fn action_hand_file(&self, host_id: &str, req: &RexPerformRequest) -> RexPerformReply {
        let args = &req.args;
        let Some(raw_session) = args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`session` is required (e.g. session=w1275).".to_owned(),
            };
        };
        let Some(raw_filename) = args["filename"].as_str() else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`filename` is required.".to_owned(),
            };
        };
        let filename = match sanitize_handed_filename(raw_filename) {
            Ok(name) => name,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };
        let session = SessionId(raw_session.to_owned());
        if !self.is_host_unasked()
            && !self.has_recent_outbound(&session, host_id, req.session_id.as_deref(), req.block_id.as_deref())
        {
            return RexPerformReply::Err {
                code: "refused".to_owned(),
                message: "Handing files to an Icebow session from Rex requires `Auto-allow on this computer` (`unasked`) to be enabled unless that Icebow session already messaged this Rex pane.".to_owned(),
            };
        }
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        if !crate::attached::valid_session(&session) || self.shared.store().summary(&session).ok().flatten().is_none() {
            return RexPerformReply::Err {
                code: "not_found".to_owned(),
                message: format!("Session `{raw_session}` does not exist on this Icebow host."),
            };
        }

        let text_opt = args.get("content").and_then(Value::as_str);
        let b64_opt = args.get("content_base64").and_then(Value::as_str);
        let bytes = match (text_opt, b64_opt) {
            (Some(text), None) => {
                if text.len() > MAX_HAND_FILE_BYTES {
                    return RexPerformReply::Err {
                        code: "bad_request".to_owned(),
                        message: format!("Handed file exceeds maximum size ({MAX_HAND_FILE_BYTES} bytes)."),
                    };
                }
                text.as_bytes().to_vec()
            }
            (None, Some(b64)) => {
                if b64.len() > MAX_HAND_FILE_BYTES * 2 {
                    return RexPerformReply::Err {
                        code: "bad_request".to_owned(),
                        message: format!(
                            "Handed file base64 payload exceeds maximum size ({MAX_HAND_FILE_BYTES} bytes)."
                        ),
                    };
                }
                match decode_base64_bytes(b64) {
                    Ok(decoded) => decoded,
                    Err(err) => {
                        return RexPerformReply::Err { code: "bad_request".to_owned(), message: err.to_string() };
                    }
                }
            }
            (Some(_), Some(_)) => {
                return RexPerformReply::Err {
                    code: "bad_request".to_owned(),
                    message: "Specify either `content` or `content_base64`, not both.".to_owned(),
                };
            }
            (None, None) => {
                return RexPerformReply::Err {
                    code: "bad_request".to_owned(),
                    message: "Specify either `content` (UTF-8 text) or `content_base64`.".to_owned(),
                };
            }
        };

        let append = args["append"].as_bool().unwrap_or(false);
        let dir = self.shared.home().join("handed").join(&session.0);
        if let Err(err) = std::fs::create_dir_all(&dir) {
            return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
        }
        let target = dir.join(&filename);
        let existing_len = match std::fs::symlink_metadata(&target) {
            Ok(meta) => {
                if !meta.is_file() {
                    return RexPerformReply::Err {
                        code: "refused".to_owned(),
                        message: format!("`{filename}` is not a regular file."),
                    };
                }
                if append { meta.len() as usize } else { 0 }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0,
            Err(err) => return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() },
        };
        let total = existing_len.saturating_add(bytes.len());
        if total > MAX_HAND_FILE_BYTES {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: format!("Handed file exceeds maximum size ({MAX_HAND_FILE_BYTES} bytes)."),
            };
        }

        let write_res = if append {
            use std::io::Write;
            std::fs::OpenOptions::new().create(true).append(true).open(&target).and_then(|mut f| f.write_all(&bytes))
        } else {
            std::fs::write(&target, &bytes)
        };
        if let Err(err) = write_res {
            return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
        }
        if let Some(refresh) = self.handed_refresher.get() {
            let _ = refresh(&session);
        }

        RexPerformReply::Ok(json!({
            "session": session.0,
            "filename": filename,
            "bytes_written": bytes.len(),
            "total_bytes": total,
            "append": append,
            "path": target.display().to_string(),
        }))
    }

    async fn action_run_on_computer(&self, host_id: &str, req: &RexPerformRequest) -> RexPerformReply {
        let Some(computer) = req.args["computer"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`computer` is required (use \"here\" or a name from icebow.list_computers).".to_owned(),
            };
        };
        let Some(command) = req.args["command"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`command` is required.".to_owned(),
            };
        };
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let Some(runner) = self.job_runner.get().cloned() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Remote job runner is not available on this Icebow host.".to_owned(),
            };
        };

        let shell = match req.args["shell"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            None | Some("default") => JobShell::Default,
            Some("powershell") => JobShell::Powershell,
            Some("cmd") => JobShell::Cmd,
            Some("sh") => JobShell::Sh,
            Some(other) => {
                return RexPerformReply::Err {
                    code: "bad_request".to_owned(),
                    message: format!("Unknown `shell` `{other}` (use default, sh, powershell, or cmd)."),
                };
            }
        };
        let session =
            req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(|s| SessionId(s.to_owned()));
        let summary = req.args["summary"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let folder = req.args["folder"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let timeout_secs = req.args["timeout_seconds"].as_u64().unwrap_or(0);
        let wait_secs =
            req.args["wait_seconds"].as_u64().unwrap_or(DEFAULT_REX_WAIT_SESSION_SECONDS).min(MAX_REX_WAIT_SECONDS);

        match runner(RexJobRequest::Run {
            computer: computer.to_owned(),
            command: command.to_owned(),
            summary,
            folder,
            shell,
            session,
            timeout_secs,
            wait_secs,
        })
        .await
        {
            Ok(val) => RexPerformReply::Ok(val),
            Err(err) => RexPerformReply::Err { code: "refused".to_owned(), message: err.to_string() },
        }
    }

    async fn action_remote_job(&self, req: &RexPerformRequest) -> RexPerformReply {
        let Some(job) = req.args["job"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`job` is required (e.g. job=j1).".to_owned(),
            };
        };
        let Some(runner) = self.job_runner.get().cloned() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Remote job runner is not available on this Icebow host.".to_owned(),
            };
        };
        let action = req.args["action"].as_str().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("wait");
        let job_req = match action {
            "wait" => RexJobRequest::Wait {
                job: job.to_owned(),
                wait_secs: req.args["wait_seconds"]
                    .as_u64()
                    .unwrap_or(DEFAULT_REX_WAIT_SESSION_SECONDS)
                    .min(MAX_REX_WAIT_SECONDS),
            },
            "stop" => RexJobRequest::Stop { job: job.to_owned() },
            other => {
                return RexPerformReply::Err {
                    code: "bad_request".to_owned(),
                    message: format!("Unknown `action` `{other}` (use wait or stop)."),
                };
            }
        };
        match runner(job_req).await {
            Ok(val) => RexPerformReply::Ok(val),
            Err(err) => RexPerformReply::Err { code: "not_found".to_owned(), message: err.to_string() },
        }
    }

    fn action_read_session(&self, args: &Value) -> RexPerformReply {
        let Some(raw_id) = args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`session` is required (e.g. session=w1275).".to_owned(),
            };
        };
        let session = SessionId(raw_id.to_owned());
        let store = self.shared.store();
        let summary = match store.summary(&session) {
            Ok(Some(s)) => s,
            Ok(None) => {
                return RexPerformReply::Err {
                    code: "not_found".to_owned(),
                    message: format!("Session `{raw_id}` does not exist on this Icebow host."),
                };
            }
            Err(err) => {
                return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
            }
        };
        let last_reply = store.conversation(&session).ok().and_then(|items| {
            items.into_iter().rev().find_map(|timed| match timed.item {
                Item::Message { text, .. } => Some(text),
                _ => None,
            })
        });
        drop(store);

        RexPerformReply::Ok(json!({
            "session": summary.id.0,
            "title": summary.title,
            "state": format!("{:?}", summary.state).to_ascii_lowercase(),
            "says": summary.says,
            "last_reply": last_reply,
        }))
    }

    async fn action_message_session(
        self: &Arc<Self>,
        host_id: &str,
        host_label: &str,
        req: &RexPerformRequest,
    ) -> RexPerformReply {
        let Some(raw_id) = req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`session` is required.".to_owned(),
            };
        };
        let Some(message) = req.args["message"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`message` is required.".to_owned(),
            };
        };
        let reply_target = match resolve_reply_back_target(req) {
            Ok(target) => target,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };

        let session = SessionId(raw_id.to_owned());
        if !self.is_host_unasked()
            && !self.has_recent_outbound(&session, host_id, req.session_id.as_deref(), req.block_id.as_deref())
        {
            return RexPerformReply::Err {
                code: "refused".to_owned(),
                message: "Messaging an Icebow session from Rex requires `Auto-allow on this computer` (`unasked`) to be enabled unless that Icebow session already messaged this Rex pane.".to_owned(),
            };
        }
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let Some(send_session) = self.session_sender.get() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Icebow host sessions are not ready.".to_owned(),
            };
        };

        let exists = self.shared.store().summary(&session).ok().flatten().is_some();
        if !exists {
            return RexPerformReply::Err {
                code: "not_found".to_owned(),
                message: format!("Session `{raw_id}` does not exist on this Icebow host."),
            };
        }

        let wait_secs = req.args["wait_seconds"].as_u64().unwrap_or(0).min(MAX_REX_WAIT_SECONDS);
        let need_listener = wait_secs > 0 || reply_target.is_some();
        let mut changes = need_listener.then(|| self.shared.listen());
        let started_at = Instant::now();

        let origin = format!("rex:{host_id}");
        let formatted = format_inbound_rex_message(host_label, req, message, reply_target.is_some());
        let said = Saying { session: Some(session.clone()), text: formatted, ..Saying::default() };

        let sent = match send_session(&said, &origin) {
            Ok(sent) => sent,
            Err(err) => {
                return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
            }
        };

        let mut carried_reply = None;
        if wait_secs > 0
            && let Some(ref mut rx) = changes
            && let Some((state, reply_text)) =
                self.wait_for_session_turn(&session, rx, Duration::from_secs(wait_secs), &mut carried_reply).await
        {
            return RexPerformReply::Ok(json!({
                "delivered": true,
                "session": session.0,
                "state": format!("{state:?}").to_ascii_lowercase(),
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let mut reply_back_armed = false;
        if let (Some((rex_session, rex_block)), Some(rx)) = (reply_target, changes) {
            self.spawn_reply_back(
                host_id.to_owned(),
                rex_session,
                rex_block,
                sent.session.clone(),
                started_at,
                rx,
                carried_reply,
            );
            reply_back_armed = true;
        }

        let active_label = self.active_client_label(host_id);
        let hint = if reply_back_armed {
            format!(
                "Icebow's final reply will be delivered back to this Rex pane automatically. You can also check status with `rex -C {active_label} do icebow.read_session session={} --json`.",
                sent.session.0
            )
        } else {
            format!(
                "Call `rex -C {active_label} do icebow.wait_session session={} --json` or `icebow.read_session` to get the reply.",
                sent.session.0
            )
        };
        RexPerformReply::Ok(json!({
            "delivered": true,
            "session": sent.session.0,
            "turn": sent.turn,
            "held": sent.held,
            "state": "running",
            "reply_back": reply_back_armed,
            "hint": hint,
        }))
    }

    async fn action_start_session(
        self: &Arc<Self>,
        host_id: &str,
        host_label: &str,
        req: &RexPerformRequest,
    ) -> RexPerformReply {
        let Some(prompt) = req.args["prompt"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`prompt` is required.".to_owned(),
            };
        };
        let reply_target = match resolve_reply_back_target(req) {
            Ok(target) => target,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };
        if !self.is_host_unasked() {
            return RexPerformReply::Err {
                code: "refused".to_owned(),
                message: "Starting a new Icebow session from Rex requires `Auto-allow on this computer` (`unasked`) to be enabled on the Icebow host.".to_owned(),
            };
        }
        if let Err(reason) = self.check_wake_budget(host_id) {
            return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
        }
        let Some(send_session) = self.session_sender.get() else {
            return RexPerformReply::Err {
                code: "internal".to_owned(),
                message: "Icebow host sessions are not ready.".to_owned(),
            };
        };

        let mut folders = Vec::new();
        if let Some(raw_folder) = req.args["folder"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            let projects = self.shared.store().projects().unwrap_or_default();
            let candidate = std::fs::canonicalize(raw_folder).unwrap_or_else(|_| PathBuf::from(raw_folder));
            let matched = projects.into_iter().find(|proj| {
                let p = PathBuf::from(&proj.path);
                let canon = std::fs::canonicalize(&p).unwrap_or(p);
                canon == candidate || proj.name.eq_ignore_ascii_case(raw_folder)
            });
            let Some(proj) = matched else {
                return RexPerformReply::Err {
                    code: "refused".to_owned(),
                    message: format!(
                        "Folder `{raw_folder}` is not a registered project in Icebow. Call icebow.list_sessions to see available projects."
                    ),
                };
            };
            folders.push(proj.path);
        }

        let wait_secs = req.args["wait_seconds"].as_u64().unwrap_or(0).min(MAX_REX_WAIT_SECONDS);
        let need_listener = wait_secs > 0 || reply_target.is_some();
        let mut changes = need_listener.then(|| self.shared.listen());
        let started_at = Instant::now();

        let agent = req.args["agent"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(ToOwned::to_owned);
        let formatted = format_inbound_rex_message(host_label, req, prompt, reply_target.is_some());
        let said = Saying { session: None, text: formatted, folders, agent, ..Saying::default() };
        let origin = format!("rex:{host_id}");

        let sent = match send_session(&said, &origin) {
            Ok(sent) => sent,
            Err(err) => return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() },
        };

        let mut carried_reply = None;
        if wait_secs > 0
            && let Some(ref mut rx) = changes
            && let Some((state, reply_text)) =
                self.wait_for_session_turn(&sent.session, rx, Duration::from_secs(wait_secs), &mut carried_reply).await
        {
            return RexPerformReply::Ok(json!({
                "session": sent.session.0,
                "state": format!("{state:?}").to_ascii_lowercase(),
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let mut reply_back_armed = false;
        if let (Some((rex_session, rex_block)), Some(rx)) = (reply_target, changes) {
            self.spawn_reply_back(
                host_id.to_owned(),
                rex_session,
                rex_block,
                sent.session.clone(),
                started_at,
                rx,
                carried_reply,
            );
            reply_back_armed = true;
        }

        let active_label = self.active_client_label(host_id);
        let hint = if reply_back_armed {
            format!(
                "Icebow's final reply will be delivered back to this Rex pane automatically. You can also check status with `rex -C {active_label} do icebow.read_session session={} --json`.",
                sent.session.0
            )
        } else {
            format!(
                "Call `rex -C {active_label} do icebow.wait_session session={} --json` or `icebow.read_session` to get the reply.",
                sent.session.0
            )
        };
        RexPerformReply::Ok(json!({
            "session": sent.session.0,
            "state": "running",
            "reply_back": reply_back_armed,
            "hint": hint,
        }))
    }

    async fn action_wait_session(self: &Arc<Self>, host_id: &str, req: &RexPerformRequest) -> RexPerformReply {
        let Some(raw_id) = req.args["session"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return RexPerformReply::Err {
                code: "bad_request".to_owned(),
                message: "`session` is required (e.g. session=w1275).".to_owned(),
            };
        };
        let reply_target = match resolve_reply_back_target(req) {
            Ok(target) => target,
            Err(message) => return RexPerformReply::Err { code: "bad_request".to_owned(), message },
        };
        let session = SessionId(raw_id.to_owned());
        if reply_target.is_some() {
            if !self.is_host_unasked()
                && !self.has_recent_outbound(&session, host_id, req.session_id.as_deref(), req.block_id.as_deref())
            {
                return RexPerformReply::Err {
                    code: "refused".to_owned(),
                    message: "Arming `reply_back` on an Icebow session from Rex requires `Auto-allow on this computer` (`unasked`) to be enabled unless that Icebow session already messaged this Rex pane.".to_owned(),
                };
            }
            if let Err(reason) = self.check_wake_budget(host_id) {
                return RexPerformReply::Err { code: "refused".to_owned(), message: reason };
            }
        }
        let mut rx = self.shared.listen();
        let started_at = Instant::now();

        let summary = match self.shared.store().summary(&session) {
            Ok(Some(s)) => s,
            Ok(None) => {
                return RexPerformReply::Err {
                    code: "not_found".to_owned(),
                    message: format!("Session `{raw_id}` does not exist on this Icebow host."),
                };
            }
            Err(err) => {
                return RexPerformReply::Err { code: "internal".to_owned(), message: err.to_string() };
            }
        };

        if summary.state != SessionState::Running {
            let reply_text = self.last_session_reply(&session);
            return RexPerformReply::Ok(json!({
                "session": summary.id.0,
                "state": format!("{:?}", summary.state).to_ascii_lowercase(),
                "completed": true,
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let wait_secs =
            req.args["wait_seconds"].as_u64().unwrap_or(DEFAULT_REX_WAIT_SESSION_SECONDS).min(MAX_REX_WAIT_SECONDS);
        let mut carried_reply = None;
        if wait_secs > 0
            && let Some((state, reply_text)) =
                self.wait_for_session_turn(&session, &mut rx, Duration::from_secs(wait_secs), &mut carried_reply).await
        {
            return RexPerformReply::Ok(json!({
                "session": session.0,
                "state": format!("{state:?}").to_ascii_lowercase(),
                "completed": true,
                "reply": reply_text,
                "reply_back": false,
            }));
        }

        let mut reply_back_armed = false;
        if let Some((rex_session, rex_block)) = reply_target {
            self.spawn_reply_back(
                host_id.to_owned(),
                rex_session,
                rex_block,
                session.clone(),
                started_at,
                rx,
                carried_reply,
            );
            reply_back_armed = true;
        }

        let active_label = self.active_client_label(host_id);
        let hint = if reply_back_armed {
            "Still running; Icebow's final reply will be delivered back to this Rex pane automatically.".to_owned()
        } else {
            format!(
                "Still running. Call `rex -C {active_label} do icebow.wait_session session={} reply_back=true --json` or poll again.",
                session.0
            )
        };
        RexPerformReply::Ok(json!({
            "session": session.0,
            "state": "running",
            "completed": false,
            "reply_back": reply_back_armed,
            "hint": hint,
        }))
    }

    fn last_session_reply(&self, session: &SessionId) -> Option<String> {
        self.shared.store().conversation(session).ok().and_then(|items| {
            items.into_iter().rev().find_map(|t| match t.item {
                Item::Message { text, .. } => Some(text),
                _ => None,
            })
        })
    }

    async fn wait_for_session_turn(
        &self,
        session: &SessionId,
        rx: &mut broadcast::Receiver<Change>,
        wait: Duration,
        carried_reply: &mut Option<String>,
    ) -> Option<(SessionState, Option<String>)> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return None;
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Ok(Ok(Change::Item { session: sid, timed })) if sid == *session => {
                    if let Item::Message { text, .. } = timed.item {
                        *carried_reply = Some(text);
                    }
                }
                Ok(Ok(Change::Shell(Event::Session { session: summary, .. })))
                    if summary.id == *session && summary.state != SessionState::Running =>
                {
                    let reply = carried_reply.clone().or_else(|| self.last_session_reply(session));
                    return Some((summary.state, reply));
                }
                Ok(Ok(_)) => {}
                Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                    let summary = self.shared.store().summary(session);
                    if let Ok(Some(summary)) = summary
                        && summary.state != SessionState::Running
                    {
                        let reply = carried_reply.clone().or_else(|| self.last_session_reply(session));
                        return Some((summary.state, reply));
                    }
                }
                Ok(Err(_)) | Err(_) => return None,
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_reply_back(
        self: &Arc<Self>,
        host_id: String,
        rex_session: String,
        rex_block: Option<String>,
        icebow_session: SessionId,
        started_at: Instant,
        mut rx: broadcast::Receiver<Change>,
        mut carried_reply: Option<String>,
    ) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let bridge = self.clone();
        handle.spawn(async move {
            let Some((state, reply_text)) =
                bridge.wait_for_session_turn(&icebow_session, &mut rx, REX_REPLY_BACK_TTL, &mut carried_reply).await
            else {
                return;
            };
            let Some(client) = bridge.client_for_host(&host_id) else {
                return;
            };
            let (target_session_id, target_block_id) = match rex_block.as_deref() {
                Some(blk) if rex_session.starts_with("session:") && blk.starts_with("block:") => {
                    (rex_session, blk.to_owned())
                }
                _ => match resolve_rex_block(&client, &rex_session, rex_block.as_deref()).await {
                    Ok(resolved) => (resolved.session_id, resolved.block_id),
                    Err(_) => return,
                },
            };
            // If the Icebow agent already called `message_rex` for this pane during the turn, skip
            // automatic reply_back so the Rex pane doesn't receive a duplicate message.
            if bridge.sent_outbound_since(&icebow_session, &host_id, &target_session_id, &target_block_id, started_at) {
                return;
            }
            // Verify the target pane is actively running a coding agent / TUI expecting a reply,
            // never an idle interactive shell prompt where submitting text + Enter would run commands.
            let meta = fetch_terminal_meta(&client, &target_session_id, &target_block_id).await;
            if !is_safe_reply_back_pane(
                meta.title.as_deref(),
                meta.program_state.as_deref(),
                meta.program_kind.as_deref(),
            ) {
                return;
            }
            let active_label = client.welcome().client_label.clone();
            let computer = icebow_link::machine_name();
            let state_str = format!("{state:?}").to_ascii_lowercase();
            let text = format_outbound_rex_reply(
                computer.as_deref(),
                &icebow_session.0,
                &state_str,
                reply_text.as_deref(),
                &active_label,
            );
            let _ = write_reply_back_message(&client, &target_session_id, &target_block_id, &text).await;
            let _ = bridge.pane_events.send((host_id, target_session_id, target_block_id));
        });
    }
}

async fn write_reply_back_message(client: &RexClient, session_id: &str, block_id: &str, text: &str) -> Result<()> {
    let (payload, send_enter) = encode_reply_back_input(text);
    if !payload.is_empty() {
        client
            .write_terminal_chunked(session_id, block_id, &payload, REX_RPC_TIMEOUT)
            .await
            .context("write reply_back message to Rex terminal")?;
    }
    if send_enter {
        if !payload.is_empty() {
            tokio::time::sleep(REX_SUBMIT_PAUSE).await;
        }
        client
            .call(
                "com.superlogical.terminal.write",
                json!({
                    "session_id": session_id,
                    "block_id": block_id,
                    "args": { "data": "\r" },
                }),
                REX_RPC_TIMEOUT,
            )
            .await
            .context("send Enter to Rex terminal")?;
    }
    Ok(())
}

fn sanitize_handed_filename(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("`filename` must not be empty.".to_owned());
    }
    if name.chars().count() > MAX_HAND_FILENAME_CHARS {
        return Err(format!("`filename` must be {MAX_HAND_FILENAME_CHARS} characters or fewer."));
    }
    if name == "."
        || name == ".."
        || name.starts_with('.')
        || name.contains(['/', '\\', '\0'])
        || name.chars().any(char::is_control)
    {
        return Err(
            "`filename` must be a plain file name with no path separators, leading dots, or control characters."
                .to_owned(),
        );
    }
    Ok(name.to_owned())
}

fn decode_base64_bytes(input: &str) -> Result<Vec<u8>> {
    let cap = ((input.len() * 3) / 4).min(MAX_HAND_FILE_BYTES.saturating_add(1));
    let mut out = Vec::with_capacity(cap);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => bail!("invalid base64 character 0x{b:02x}"),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if out.len() >= MAX_HAND_FILE_BYTES {
                bail!("Handed file exceeds maximum size ({MAX_HAND_FILE_BYTES} bytes).");
            }
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

fn resolve_reply_back_target(req: &RexPerformRequest) -> Result<Option<(String, Option<String>)>, String> {
    if req.args["reply_back"].as_bool() != Some(true) {
        return Ok(None);
    }
    let session = req.args["reply_session"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| req.session_id.clone());
    let Some(session) = session else {
        return Err("`reply_back=true` requires running inside a Rex pane or passing `reply_session`.".to_owned());
    };
    let block = req.args["reply_block"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| req.block_id.clone());
    Ok(Some((session, block)))
}
