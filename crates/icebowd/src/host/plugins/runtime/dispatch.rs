//! Runtime RPC, tool, MCP App canvas, hook outbox, interceptor, `/spell`, and `@source:` dispatch for
//! `PluginManager`.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use icebow_proto::{
    CanvasDisplay, CanvasFocus, CanvasMcpApp, CanvasScope, MAX_CANVAS_HTML, MAX_CANVAS_MCP_PAYLOAD, PluginSourceItem,
    PluginTier, Request, SessionId, valid_canvas_slug, valid_source_item_id,
};
use serde_json::{Value, json};

use super::super::{
    HostBridge, PluginManager, PluginSlot, PluginVerdict, SlotBackend, SpawnInterceptPatch, TurnInterceptPatch,
    WorktreeSetupPatch,
    intercept::{
        CLASSIFY_INTERCEPT_TIMEOUT, COMPACT_INTERCEPT_TIMEOUT, CompactInterceptPatch, SPAWN_INTERCEPT_TIMEOUT,
        TURN_INTERCEPT_TIMEOUT, WORKTREE_SETUP_TIMEOUT, WORKTREE_TEARDOWN_TIMEOUT, parse_verdict,
    },
    manifest::McpTransport,
    sources::{expand_spell_template, extract_source_refs, parse_leading_spell},
    triggers::{Schedules, now_unix_ms},
};
use super::{
    actions::{COMMAND_TIMEOUT, cut_utf8_bytes},
    calls::CallGuard,
    mcp_bridge::{self, McpBridgeProcess, McpToolUi, StreamableHttpMcpClient},
    subprocess::{CALL_TIMEOUT, CanvasUpsert, HOOK_TIMEOUT, RpcCallError, sanitize_plugin_link},
};

const AUTOCOMPLETE_TIMEOUT: Duration = Duration::from_millis(1_200);
const PREPARE_TURN_DEADLINE: Duration = Duration::from_millis(2_500);

enum ActiveMcpClient {
    Stdio(Arc<McpBridgeProcess>),
    Http(Arc<StreamableHttpMcpClient>),
}

impl ActiveMcpClient {
    fn resolve_app_tool(&self, name: &str) -> Option<String> {
        match self {
            Self::Stdio(m) => m.resolve_app_tool(name),
            Self::Http(m) => m.resolve_app_tool(name),
        }
    }

    async fn call_tool_raw(
        &self,
        wire_name: &str,
        arguments: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        match self {
            Self::Stdio(m) => m.call_tool_raw(wire_name, arguments, timeout).await,
            Self::Http(m) => m.call_tool_raw(wire_name, arguments, timeout).await,
        }
    }

    async fn read_resource_raw(&self, uri: &str, timeout: Duration) -> std::result::Result<Value, RpcCallError> {
        match self {
            Self::Stdio(m) => m.read_resource_raw(uri, timeout).await,
            Self::Http(m) => m.read_resource_raw(uri, timeout).await,
        }
    }

    async fn call_tool(
        &self,
        tool: &str,
        arguments: Value,
        timeout: Duration,
    ) -> std::result::Result<Value, RpcCallError> {
        match self {
            Self::Stdio(m) => m.call_tool(tool, arguments, timeout).await,
            Self::Http(m) => m.call_tool(tool, arguments, timeout).await,
        }
    }

    fn tool_ui(&self, slug: &str) -> Option<McpToolUi> {
        match self {
            Self::Stdio(m) => m.tool_ui(slug),
            Self::Http(m) => m.tool_ui(slug),
        }
    }

    fn wire_tool_name(&self, slug: &str) -> String {
        match self {
            Self::Stdio(m) => m.wire_tool_name(slug),
            Self::Http(m) => m.wire_tool_name(slug),
        }
    }

    fn server_name(&self) -> Option<String> {
        match self {
            Self::Stdio(m) => m.server_name(),
            Self::Http(m) => m.server_name(),
        }
    }
}

impl PluginManager {
    fn resolved_folders_for(&self, session: Option<&SessionId>) -> Vec<String> {
        if let Some(sid) = session {
            let folders = self.bridge.session_folders(sid);
            if !folders.is_empty() {
                return folders.into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
            }
        }
        let bare_worktrees = self.icebow_home.join("worktrees");
        let canon_bare = std::fs::canonicalize(&bare_worktrees).unwrap_or_else(|_| bare_worktrees.clone());
        self.bridge
            .workspace_roots()
            .into_iter()
            .filter(|p| {
                if *p == bare_worktrees {
                    return false;
                }
                std::fs::canonicalize(p).map_or(true, |c| c != canon_bare)
            })
            .map(|p| p.to_string_lossy().into_owned())
            .collect()
    }

    fn resolved_projects_for(&self, session: Option<&SessionId>) -> Vec<Value> {
        match session {
            Some(sid) => self.bridge.session_projects(sid),
            None => Vec::new(),
        }
    }

    pub(crate) async fn call_plugin(
        &self,
        id: &str,
        session: Option<&SessionId>,
        canvas: Option<&str>,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let slot = self.get_slot(id)?;
        let method = method.trim();
        if method.is_empty() {
            bail!("Plugin RPC `method` cannot be empty.");
        }
        if slot.manifest.tier == PluginTier::Mcp {
            return self.call_mcp_app_host_method(&slot, method, params).await;
        }
        let folders_str = self.resolved_folders_for(session);
        let projects = self.resolved_projects_for(session);
        let all_projects = self.bridge.all_projects();
        slot.call_subprocess_bounded(
            &self.icebow_home,
            &self.bridge,
            &self.triggers,
            "plugin.call",
            json!({
                "method": method,
                "params": params,
                "session": session.map(|s| s.0.as_str()),
                "canvas": canvas,
                "folders": folders_str,
                "projects": projects,
                "all_projects": all_projects,
            }),
            CALL_TIMEOUT,
        )
        .await
    }

    async fn ensure_active_mcp(&self, slot: &Arc<PluginSlot>) -> std::result::Result<ActiveMcpClient, RpcCallError> {
        if slot.manifest.runtime.transport == McpTransport::StreamableHttp {
            slot.ensure_mcp_http(&self.bridge, &self.triggers).await.map(ActiveMcpClient::Http)
        } else {
            slot.ensure_mcp_process(&self.icebow_home, &self.bridge, &self.triggers).await.map(ActiveMcpClient::Stdio)
        }
    }

    async fn call_mcp_app_host_method(&self, slot: &Arc<PluginSlot>, method: &str, params: Value) -> Result<Value> {
        let id = slot.manifest.id.as_str();
        let Some(guard) = CallGuard::acquire(&slot.scope) else {
            bail!("Plugin `{id}` circuit breaker is open after repeated transport errors.");
        };
        let started = Instant::now();
        let fut = async {
            let mcp = self.ensure_active_mcp(slot).await?;
            match method {
                "tools/call" => {
                    let raw_name = params["name"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| RpcCallError::App("`tools/call` requires a non-empty `name`.".into()))?;
                    let wire_name = mcp.resolve_app_tool(raw_name).ok_or_else(|| {
                        RpcCallError::App(format!("MCP plugin `{id}` does not allow app tool `{raw_name}`."))
                    })?;
                    let arguments = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                    mcp.call_tool_raw(&wire_name, arguments, CALL_TIMEOUT).await
                }
                "resources/read" => {
                    let uri = params["uri"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| RpcCallError::App("`resources/read` requires a non-empty `uri`.".into()))?;
                    mcp.read_resource_raw(uri, CALL_TIMEOUT).await
                }
                other => Err(RpcCallError::App(format!("Unsupported MCP App method `{other}`."))),
            }
        };
        match tokio::time::timeout(CALL_TIMEOUT, fut).await {
            Ok(Ok(res)) => {
                guard.finish_ok(started.elapsed().as_millis() as u64);
                Ok(res)
            }
            Ok(Err(rpc_err)) => {
                let msg = rpc_err.to_string();
                guard.finish_err(started.elapsed().as_millis() as u64, &rpc_err);
                Err(anyhow!("{msg}"))
            }
            Err(_) => {
                let err = RpcCallError::Transport(format!(
                    "MCP plugin `{id}` timed out after {}ms on `{method}`.",
                    CALL_TIMEOUT.as_millis()
                ));
                let msg = err.to_string();
                guard.finish_err(started.elapsed().as_millis() as u64, &err);
                Err(anyhow!("{msg}"))
            }
        }
    }

    pub(crate) async fn call_tool(&self, session: &SessionId, id: &str, tool: &str, arguments: Value) -> Result<Value> {
        let slot = self.get_slot(id)?;
        if slot.manifest.tier == PluginTier::Mcp {
            let Some(guard) = CallGuard::acquire(&slot.scope) else {
                bail!("Plugin `{id}` circuit breaker is open after repeated transport errors.");
            };
            let started = Instant::now();
            let call_args = arguments.clone();
            let fut = async {
                let mcp = self.ensure_active_mcp(&slot).await?;
                let is_registered = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tool(tool).is_some();
                if !is_registered {
                    return Err(RpcCallError::App(format!("MCP plugin `{id}` does not expose a tool named `{tool}`.")));
                }
                let res = mcp.call_tool(tool, call_args, CALL_TIMEOUT).await?;
                Ok((mcp, res))
            };
            return match tokio::time::timeout(CALL_TIMEOUT, fut).await {
                Ok(Ok((mcp, res))) => {
                    guard.finish_ok(started.elapsed().as_millis() as u64);
                    self.maybe_open_mcp_app_canvas(&slot, &mcp, session, tool, &arguments, &res).await;
                    Ok(res)
                }
                Ok(Err(rpc_err)) => {
                    let msg = rpc_err.to_string();
                    guard.finish_err(started.elapsed().as_millis() as u64, &rpc_err);
                    Err(anyhow!("{msg}"))
                }
                Err(_) => {
                    let err = RpcCallError::Transport(format!(
                        "MCP plugin `{id}` timed out after {}ms on `{tool}`.",
                        CALL_TIMEOUT.as_millis()
                    ));
                    let msg = err.to_string();
                    guard.finish_err(started.elapsed().as_millis() as u64, &err);
                    Err(anyhow!("{msg}"))
                }
            };
        }
        let is_registered = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tool(tool).is_some();
        if !is_registered {
            bail!("Plugin `{id}` does not expose a tool named `{tool}`.");
        }
        let folders_str = self.resolved_folders_for(Some(session));
        let projects = self.resolved_projects_for(Some(session));
        let all_projects = self.bridge.all_projects();
        slot.call_subprocess_bounded(
            &self.icebow_home,
            &self.bridge,
            &self.triggers,
            "plugin.tool_call",
            json!({
                "tool": tool,
                "arguments": arguments,
                "session": session.0,
                "folders": folders_str,
                "projects": projects,
                "all_projects": all_projects,
            }),
            CALL_TIMEOUT,
        )
        .await
    }

    async fn maybe_open_mcp_app_canvas(
        &self,
        slot: &Arc<PluginSlot>,
        mcp: &ActiveMcpClient,
        session: &SessionId,
        tool: &str,
        arguments: &Value,
        wrapped_res: &Value,
    ) {
        let raw_result = wrapped_res.get("raw").unwrap_or(wrapped_res);
        let declared_ui = mcp.tool_ui(tool);
        let resolved = if let Some(embedded) = mcp_bridge::extract_embedded_ui_resource(raw_result) {
            Some(embedded)
        } else {
            let uri = mcp_bridge::extract_meta_resource_uri(raw_result)
                .or_else(|| declared_ui.as_ref().map(|u| u.resource_uri.clone()));
            if let Some(uri) = uri {
                match mcp.read_resource_raw(&uri, CALL_TIMEOUT).await {
                    Ok(fetched) => mcp_bridge::parse_mcp_app_resource(&uri, &fetched).map(|parsed| (uri, parsed)),
                    Err(why) => {
                        crate::host_log!("mcp-app {}: failed reading UI resource `{uri}`: {why}", slot.manifest.id);
                        None
                    }
                }
            } else {
                None
            }
        };
        let Some((resource_uri, resource)) = resolved else {
            return;
        };
        if resource.html.len() > MAX_CANVAS_HTML {
            crate::host_log!(
                "mcp-app {}: skipping UI resource `{resource_uri}` ({} bytes exceeds {} KB limit)",
                slot.manifest.id,
                resource.html.len(),
                MAX_CANVAS_HTML / 1024
            );
            return;
        }
        let wire_name = declared_ui.as_ref().map(|u| u.wire_name.clone()).unwrap_or_else(|| mcp.wire_tool_name(tool));
        let fallback_title =
            declared_ui.as_ref().map(|u| u.title.as_str()).filter(|s| !s.is_empty()).unwrap_or(wire_name.as_str());
        let title = mcp_bridge::extract_mcp_app_title(raw_result, arguments, fallback_title);
        let app_name = mcp.server_name().unwrap_or_else(|| slot.manifest.name.clone());
        let view_url = mcp_bridge::extract_view_url(raw_result);
        let (tool_input, tool_result) = bound_mcp_app_payload(arguments.clone(), raw_result.clone());
        let mcp_app = CanvasMcpApp {
            app_name,
            resource_uri,
            tool_name: wire_name,
            tool_input,
            tool_result,
            csp: resource.csp,
            view_url,
            prefers_border: resource.prefers_border,
        };
        let canvas_id = next_mcp_app_canvas_id(tool);
        let scope = CanvasScope::session(session.clone());
        match self.bridge.canvas_open(CanvasUpsert {
            scope: &scope,
            producer: &slot.manifest.id,
            id: &canvas_id,
            title: &title,
            html: &resource.html,
            state: &json!({}),
            focus: CanvasFocus::Passive,
            display: CanvasDisplay::Inline,
            height: None,
            mcp_app: Some(&mcp_app),
        }) {
            Ok(opened) => {
                slot.scope.lock().unwrap_or_else(|p| p.into_inner()).track_canvas(scope, opened.id);
            }
            Err(why) => {
                crate::host_log!("mcp-app {}: could not open inline canvas `{canvas_id}`: {why:#}", slot.manifest.id);
            }
        }
    }

    pub(crate) fn on_canvas_event(
        self: &Arc<Self>,
        id: &str,
        scope: CanvasScope,
        canvas_id: String,
        action: String,
        payload: Value,
    ) {
        let Ok(slot) = self.get_slot(id) else { return };
        if !slot.enabled || slot.manifest.tier != PluginTier::Subprocess {
            return;
        }
        let home = self.icebow_home.clone();
        let bridge = self.bridge.clone();
        let triggers = self.triggers.clone();
        tokio::spawn(async move {
            let session = scope.session_id().map(|s| s.0.clone());
            let _ = slot
                .call_subprocess_bounded(
                    &home,
                    &bridge,
                    &triggers,
                    "plugin.canvas_event",
                    json!({
                        "session": session,
                        "canvas": canvas_id,
                        "action": action,
                        "payload": payload,
                    }),
                    HOOK_TIMEOUT,
                )
                .await;
        });
    }

    /// Persists a post-hook event to `state.sqlite`'s `plugin_outbox` (enriching session-scoped
    /// events with `origin_plugin` and `origin_meta` when unset) and wakes the outbox drainer.
    pub(crate) fn emit_hook(&self, event: &str, session: Option<&SessionId>, mut payload: Value) {
        if let Some(s) = session
            && payload.is_object()
            && payload.get("origin_plugin").is_none()
            && let Some((origin, meta)) = self.last_session_origin_with_meta(s)
        {
            payload["origin_plugin"] = Value::String(origin);
            if payload.get("origin_meta").is_none()
                && let Some(meta) = meta
            {
                payload["origin_meta"] = meta;
            }
        }
        let active_hook_plugins: Vec<String> =
            self.hook_subscribed_slots().into_iter().map(|s| s.manifest.id.clone()).collect();
        let _ = self.outbox.add(event, session, &payload, &active_hook_plugins);
    }

    /// Emits a durable `session.asked` post-hook event when an agent or host raises an approval or
    /// question prompt on `session`.
    pub(crate) fn emit_session_asked(&self, session: &SessionId, request: &Request) {
        let question_items: Vec<Value> = request
            .questions
            .iter()
            .map(|q| {
                json!({
                    "id": q.id,
                    "header": q.header,
                    "text": q.text,
                    "many": q.many,
                    "own": q.own,
                    "options": q
                        .options
                        .iter()
                        .map(|o| json!({ "value": o.value, "name": o.name }))
                        .collect::<Vec<_>>(),
                })
            })
            .collect();
        self.emit_hook(
            "session.asked",
            Some(session),
            json!({
                "session": session.0,
                "request_id": request.id,
                "title": request.title,
                "what": request.what,
                "questions": request.questions.len(),
                "question_items": question_items,
            }),
        );
    }

    /// Notifies a live subprocess that its `runtime.single_host` ownership changed.
    pub(in crate::host::plugins) fn notify_host_ownership(&self, slot: Arc<PluginSlot>, owns: bool) {
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        rt.spawn(async move {
            let maybe_proc = match &*slot.backend.lock().await {
                SlotBackend::Subprocess { proc: p, .. } if p.is_alive() => Some(p.clone()),
                _ => None,
            };
            if let Some(proc) = maybe_proc {
                let _ = proc.request("plugin.host_changed", json!({ "owns_host": owns }), HOOK_TIMEOUT).await;
            }
        });
    }

    pub(in crate::host::plugins) fn supervise_persistent_slot(&self, slot: &Arc<PluginSlot>) {
        spawn_persistent_supervisor(
            slot.clone(),
            self.icebow_home.clone(),
            self.bridge.clone(),
            self.triggers.clone(),
            self.update_stop.clone(),
            self.update_stop_notify.clone(),
        );
    }

    /// Notifies enabled subprocess plugins that declare `provider` (or any connector when `None`)
    /// that a connected account changed, and wakes persistent plugins that were waiting for auth.
    pub(crate) fn notify_connector_changed(&self, provider: Option<&str>) {
        let want = provider.map(|p| p.trim().to_ascii_lowercase()).filter(|p| !p.is_empty());
        let matching: Vec<(Arc<PluginSlot>, String)> = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter_map(|slot| {
                if !slot.enabled
                    || slot.decommissioned.load(Ordering::SeqCst)
                    || slot.manifest.tier != PluginTier::Subprocess
                    || slot.waits_for_node()
                {
                    return None;
                }
                let matched_prov = match &want {
                    Some(target) => slot
                        .manifest
                        .auth
                        .iter()
                        .find(|a| a.provider.eq_ignore_ascii_case(target))
                        .map(|a| a.provider.clone()),
                    None => slot.manifest.auth.first().map(|a| a.provider.clone()),
                }?;
                Some((slot.clone(), matched_prov))
            })
            .collect();
        if matching.is_empty() {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        for (slot, prov) in matching {
            let home = self.icebow_home.clone();
            let bridge = self.bridge.clone();
            let triggers = self.triggers.clone();
            let accounts = self.connectors.list_accounts_for_provider(&prov);
            rt.spawn(async move {
                let maybe_proc = match &*slot.backend.lock().await {
                    SlotBackend::Subprocess { proc: p, .. } if p.is_alive() => Some(p.clone()),
                    _ => None,
                };
                if let Some(proc) = maybe_proc {
                    let _ = proc
                        .request(
                            "plugin.connector_changed",
                            json!({ "provider": prov, "accounts": accounts }),
                            HOOK_TIMEOUT,
                        )
                        .await;
                } else if slot.manifest.runtime.persistent {
                    let _ = slot.ensure_process(&home, &bridge, &triggers).await;
                }
            });
        }
    }

    pub(in crate::host) async fn drain_outbox_once(&self) -> bool {
        let mut retry_needed = false;
        for slot in self.hook_subscribed_slots() {
            let home = &self.icebow_home;
            let bridge = &self.bridge;
            let triggers = &self.triggers;
            let more = self
                .outbox
                .drain(&slot.manifest.id, &slot.decommissioned, &slot.scope, |rpc_payload| {
                    let slot = slot.clone();
                    async move {
                        let fut = async {
                            let proc = slot.ensure_process(home, bridge, triggers).await?;
                            proc.request("plugin.hook", rpc_payload, HOOK_TIMEOUT).await.map(|_| ())
                        };
                        match tokio::time::timeout(HOOK_TIMEOUT, fut).await {
                            Ok(Ok(())) => Ok(()),
                            Ok(Err(why)) => Err(anyhow!("{why}")),
                            Err(_) => bail!("plugin `{}` hook timed out", slot.manifest.id),
                        }
                    }
                })
                .await;
            retry_needed |= more;
        }
        retry_needed
    }

    pub(crate) async fn intercept_worktree_setup(
        &self,
        session: &SessionId,
        origin: &Path,
        worktree: &Path,
        branch: &str,
    ) -> Result<WorktreeSetupPatch> {
        let mut out = WorktreeSetupPatch::default();
        let payload = json!({
            "session": session.0,
            "origin": origin.to_string_lossy(),
            "worktree": worktree.to_string_lossy(),
            "branch": branch,
        });
        for slot in self.interceptor_slots("worktree.setup") {
            match slot
                .run_intercept(
                    &self.icebow_home,
                    &self.bridge,
                    &self.triggers,
                    "worktree.setup",
                    &payload,
                    WORKTREE_SETUP_TIMEOUT,
                )
                .await
            {
                Ok(Some(res)) => {
                    out.merge_response(&slot.manifest.id, &res);
                    if let Some(abort) = &out.abort {
                        bail!("{abort}");
                    }
                }
                Ok(None) if slot.manifest.strict => {
                    bail!("Strict plugin `{}` circuit breaker is open during `worktree.setup`.", slot.manifest.id);
                }
                Ok(None) => {}
                Err(why) if slot.manifest.strict => return Err(why),
                Err(_) => {}
            }
        }
        Ok(out)
    }

    pub(crate) async fn intercept_worktree_teardown(
        &self,
        session: &SessionId,
        origin: &Path,
        worktree: &Path,
        branch: &str,
        landed: bool,
    ) -> Option<String> {
        let payload = json!({
            "session": session.0,
            "origin": origin.to_string_lossy(),
            "worktree": worktree.to_string_lossy(),
            "branch": branch,
            "landed": landed,
        });
        for slot in self.interceptor_slots("worktree.teardown") {
            match slot
                .run_intercept(
                    &self.icebow_home,
                    &self.bridge,
                    &self.triggers,
                    "worktree.teardown",
                    &payload,
                    WORKTREE_TEARDOWN_TIMEOUT,
                )
                .await
            {
                Ok(Some(res)) => {
                    if let Some(reason) = res["block_reason"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        return Some(format!("Plugin `{}` blocked teardown: {reason}", slot.manifest.id));
                    }
                }
                Err(why) if slot.manifest.strict => {
                    return Some(format!("Strict plugin `{}` teardown failed: {why:#}", slot.manifest.id));
                }
                _ => {}
            }
        }
        None
    }

    pub(crate) async fn intercept_agent_spawn(
        &self,
        session: &SessionId,
        agent: &str,
        folders: &[PathBuf],
        read_only: bool,
    ) -> SpawnInterceptPatch {
        let mut out = SpawnInterceptPatch::default();
        let slots = self.interceptor_slots("agent.spawn.before");
        if slots.is_empty() {
            return out;
        }
        let folders_str: Vec<String> = folders.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        let payload = json!({
            "session": session.0,
            "agent": agent,
            "folders": folders_str,
            "read_only": read_only,
        });
        for slot in slots {
            if let Ok(Some(res)) = slot
                .run_intercept(
                    &self.icebow_home,
                    &self.bridge,
                    &self.triggers,
                    "agent.spawn.before",
                    &payload,
                    SPAWN_INTERCEPT_TIMEOUT,
                )
                .await
            {
                out.merge_response(&res);
            }
        }
        out
    }

    pub(crate) async fn intercept_turn_before(
        &self,
        session: &SessionId,
        turn: u64,
        text: &str,
        folders: &[PathBuf],
        origin_plugin: Option<&str>,
    ) -> TurnInterceptPatch {
        let mut out = TurnInterceptPatch::default();
        let slots = self.interceptor_slots("session.turn.before");
        if slots.is_empty() {
            return out;
        }
        let folders_str: Vec<String> = folders.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        let projects = self.bridge.session_projects(session);
        let payload = json!({
            "session": session.0,
            "turn": turn,
            "text": text,
            "folders": folders_str,
            "projects": projects,
            "origin_plugin": origin_plugin,
        });
        for slot in slots {
            if origin_plugin == Some(slot.manifest.id.as_str()) {
                continue;
            }
            if let Ok(Some(res)) = slot
                .run_intercept(
                    &self.icebow_home,
                    &self.bridge,
                    &self.triggers,
                    "session.turn.before",
                    &payload,
                    TURN_INTERCEPT_TIMEOUT,
                )
                .await
            {
                out.merge_response(&slot.manifest.id, &res);
            }
        }
        out
    }

    pub(crate) async fn intercept_compact_before(
        &self,
        session: &SessionId,
        mode: icebow_proto::CompactMode,
        instructions: Option<&str>,
        used_tokens: Option<u64>,
        context_window: Option<u64>,
        folders: &[PathBuf],
    ) -> CompactInterceptPatch {
        let mut out = CompactInterceptPatch::default();
        let slots = self.interceptor_slots("session.compact.before");
        if slots.is_empty() {
            return out;
        }
        let folders_str: Vec<String> = folders.iter().map(|f| f.to_string_lossy().into_owned()).collect();
        let projects = self.bridge.session_projects(session);
        let payload = json!({
            "session": session.0,
            "mode": mode,
            "instructions": instructions,
            "used_tokens": used_tokens,
            "context_window": context_window,
            "folders": folders_str,
            "projects": projects,
        });
        for slot in slots {
            if let Ok(Some(res)) = slot
                .run_intercept(
                    &self.icebow_home,
                    &self.bridge,
                    &self.triggers,
                    "session.compact.before",
                    &payload,
                    COMPACT_INTERCEPT_TIMEOUT,
                )
                .await
            {
                out.merge_response(&slot.manifest.id, &res);
            }
        }
        out
    }

    pub(crate) async fn intercept_permission_classify(
        &self,
        params: &Value,
        allowed_roots: &[PathBuf],
    ) -> Option<PluginVerdict> {
        let slots = self.interceptor_slots("permission.classify");
        if slots.is_empty() {
            return None;
        }
        let roots: Vec<String> = allowed_roots.iter().map(|r| r.to_string_lossy().into_owned()).collect();
        let payload = json!({
            "toolCall": params["toolCall"],
            "allowedRoots": roots,
        });
        let mut strict_failed = false;
        let mut allow_reason: Option<String> = None;
        for slot in slots {
            match slot
                .run_intercept(
                    &self.icebow_home,
                    &self.bridge,
                    &self.triggers,
                    "permission.classify",
                    &payload,
                    CLASSIFY_INTERCEPT_TIMEOUT,
                )
                .await
            {
                Ok(Some(res)) => match parse_verdict(&slot.manifest.id, &res) {
                    PluginVerdict::Deny(reason) => return Some(PluginVerdict::Deny(reason)),
                    // `Ask` means "no opinion / abstain", allowing another classifier plugin to decide.
                    PluginVerdict::Ask => {}
                    PluginVerdict::Allow(reason) => {
                        if allow_reason.is_none() {
                            allow_reason = Some(reason);
                        }
                    }
                },
                Ok(None) | Err(_) => {
                    if slot.manifest.strict {
                        strict_failed = true;
                    }
                }
            }
        }
        if strict_failed {
            Some(PluginVerdict::Ask)
        } else {
            Some(allow_reason.map(PluginVerdict::Allow).unwrap_or(PluginVerdict::Ask))
        }
    }

    fn find_source_slot(&self, prefix_lc: &str) -> Option<Arc<PluginSlot>> {
        self.slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .find(|s| {
                s.enabled
                    && s.manifest.tier == PluginTier::Subprocess
                    && s.manifest.sources.iter().any(|src| src.prefix == prefix_lc)
            })
            .cloned()
    }

    fn parse_source_items(plugin_id: &str, prefix: &str, val: &Value) -> Vec<PluginSourceItem> {
        let mut out = Vec::new();
        if let Some(arr) = val["items"].as_array().or_else(|| val.as_array()) {
            for raw in arr.iter().take(20) {
                let Some(id) = raw["id"].as_str().map(str::trim).filter(|s| valid_source_item_id(s)) else {
                    continue;
                };
                let Some(title) = raw["title"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };
                out.push(PluginSourceItem {
                    plugin: plugin_id.to_owned(),
                    prefix: prefix.to_owned(),
                    id: id.to_owned(),
                    title: title.chars().take(200).collect(),
                    subtitle: raw["subtitle"].as_str().unwrap_or_default().trim().chars().take(200).collect(),
                    url: raw["url"].as_str().unwrap_or_default().trim().chars().take(512).collect(),
                });
            }
        }
        out
    }

    /// Non-throwing, non-breaker-tripping autocomplete query used by `Call::QueryPluginSource` so
    /// fast composer typing never raises `Refused` toasts or trips the plugin's circuit breaker.
    pub(crate) async fn query_source_autocomplete(
        &self,
        prefix: &str,
        query: &str,
        session: Option<&SessionId>,
    ) -> Vec<PluginSourceItem> {
        let prefix = prefix.trim().to_ascii_lowercase();
        let Some(slot) = self.find_source_slot(&prefix) else {
            return Vec::new();
        };
        if slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open_now() {
            return Vec::new();
        }
        let fut = async {
            let proc = slot.ensure_process(&self.icebow_home, &self.bridge, &self.triggers).await?;
            proc.request(
                "plugin.source_query",
                json!({
                    "prefix": prefix,
                    "query": query,
                    "session": session.map(|s| s.0.as_str()),
                }),
                AUTOCOMPLETE_TIMEOUT,
            )
            .await
        };
        match tokio::time::timeout(AUTOCOMPLETE_TIMEOUT, fut).await {
            Ok(Ok(val)) => Self::parse_source_items(&slot.manifest.id, &prefix, &val),
            _ => Vec::new(),
        }
    }

    #[cfg(test)]
    pub(crate) async fn query_source(
        &self,
        prefix: &str,
        query: &str,
        session: Option<&SessionId>,
    ) -> Result<Vec<PluginSourceItem>> {
        let prefix = prefix.trim().to_ascii_lowercase();
        let Some(slot) = self.find_source_slot(&prefix) else {
            return Ok(Vec::new());
        };
        let val = slot
            .call_subprocess_bounded(
                &self.icebow_home,
                &self.bridge,
                &self.triggers,
                "plugin.source_query",
                json!({
                    "prefix": prefix,
                    "query": query,
                    "session": session.map(|s| s.0.as_str()),
                }),
                HOOK_TIMEOUT,
            )
            .await?;
        Ok(Self::parse_source_items(&slot.manifest.id, &prefix, &val))
    }

    /// Expands a leading `/spell` command within its own time, then resolves up to 5
    /// `@<prefix>:<id>` context chips and runs `session.turn.before` interceptors under a hard overall
    /// deadline, so a hung plugin holds up a turn only for so long and never undoes the spell.
    pub(crate) async fn prepare_turn_prompt(
        &self,
        session: &SessionId,
        turn: u64,
        text: String,
        folders: &[PathBuf],
        origin_plugin: Option<&str>,
    ) -> String {
        let expanded = self.expand_leading_spell(session, text).await;
        let context = async {
            let mut patch = self.resolve_source_mentions(session, &expanded).await;
            let intercept_patch = self.intercept_turn_before(session, turn, &expanded, folders, origin_plugin).await;
            patch.blocks.extend(intercept_patch.blocks);
            patch
        };
        match tokio::time::timeout(PREPARE_TURN_DEADLINE, context).await {
            Ok(patch) => patch.apply_to_prompt(expanded),
            Err(_) => expanded,
        }
    }

    pub(in crate::host) async fn expand_leading_spell(&self, session: &SessionId, text: String) -> String {
        let Some((cmd_name, args)) = parse_leading_spell(&text) else {
            return text;
        };
        let slot = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .find(|s| s.enabled && s.manifest.commands.iter().any(|c| c.name == cmd_name))
            .cloned();
        let Some(slot) = slot else {
            return text;
        };
        if let Ok(Some(template)) = slot.manifest.resolve_command_template(&slot.dir, cmd_name) {
            return expand_spell_template(&template, args);
        }
        if slot.manifest.tier != PluginTier::Subprocess {
            return text;
        }
        if slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open_now() {
            return text;
        }
        let gives_draft = slot.manifest.commands.iter().any(|c| c.name == cmd_name && c.gives.is_draft());
        match slot
            .call_subprocess_bounded(
                &self.icebow_home,
                &self.bridge,
                &self.triggers,
                "plugin.command",
                json!({ "command": cmd_name, "args": args, "session": session.0 }),
                if gives_draft { COMMAND_TIMEOUT } else { TURN_INTERCEPT_TIMEOUT },
            )
            .await
        {
            Ok(res) => {
                if let Some(prompt) = res["prompt"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    prompt.to_owned()
                } else if let Some(draft) = res["draft"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    cut_utf8_bytes(draft, icebow_proto::MAX_PLUGIN_DRAFT_BYTES).0.to_owned()
                } else {
                    text
                }
            }
            Err(_) => text,
        }
    }

    async fn resolve_source_mentions(&self, session: &SessionId, text: &str) -> TurnInterceptPatch {
        let mut out = TurnInterceptPatch::default();
        let prefix_map: BTreeMap<String, Arc<PluginSlot>> = {
            let guard = self.slots.read().unwrap_or_else(|p| p.into_inner());
            let mut map = BTreeMap::new();
            for slot in guard.values().filter(|s| s.enabled && s.manifest.tier == PluginTier::Subprocess) {
                for src in &slot.manifest.sources {
                    map.entry(src.prefix.clone()).or_insert_with(|| slot.clone());
                }
            }
            map
        };
        if prefix_map.is_empty() {
            return out;
        }
        let known_prefixes: BTreeSet<String> = prefix_map.keys().cloned().collect();
        for (prefix, item_id) in extract_source_refs(text, &known_prefixes) {
            let Some(slot) = prefix_map.get(&prefix) else { continue };
            if slot.scope.lock().unwrap_or_else(|p| p.into_inner()).is_breaker_open_now() {
                continue;
            }
            let Ok(val) = slot
                .call_subprocess_bounded(
                    &self.icebow_home,
                    &self.bridge,
                    &self.triggers,
                    "plugin.source_resolve",
                    json!({ "prefix": prefix, "id": item_id, "session": session.0 }),
                    TURN_INTERCEPT_TIMEOUT,
                )
                .await
            else {
                continue;
            };
            out.merge_untrusted_source(&slot.manifest.id, &prefix, &val);
            let link_obj = val.get("link").filter(|v| v.is_object()).unwrap_or(&val);
            let raw_title = link_obj["title"].as_str().unwrap_or(&item_id);
            let raw_kind = link_obj["kind_label"].as_str().unwrap_or(&prefix);
            let raw_url = link_obj["url"].as_str().unwrap_or_default();
            let raw_canvas = link_obj["canvas"].as_str().unwrap_or_default();
            if let Ok(link) =
                sanitize_plugin_link(&slot.manifest.id, &item_id, raw_title, raw_kind, raw_url, raw_canvas)
                && (!link.url.is_empty() || !link.canvas.is_empty())
            {
                let _ = self.bridge.session_link_item(session, &link);
            }
        }
        out
    }
}

const PERSISTENT_MIN_BACKOFF: Duration = Duration::from_secs(1);
const PERSISTENT_MAX_BACKOFF: Duration = Duration::from_secs(30);
const PERSISTENT_HEALTHY_RUN: Duration = Duration::from_secs(30);

pub(in crate::host::plugins) fn spawn_persistent_supervisor(
    slot: Arc<PluginSlot>,
    home: PathBuf,
    bridge: Arc<dyn HostBridge>,
    triggers: Arc<Schedules>,
    stop: Arc<AtomicBool>,
    stop_notify: Arc<tokio::sync::Notify>,
) {
    if !slot.enabled
        || slot.manifest.tier != PluginTier::Subprocess
        || !slot.manifest.runtime.persistent
        || slot.decommissioned.load(Ordering::SeqCst)
        || stop.load(Ordering::SeqCst)
    {
        return;
    }
    if slot.supervisor_started.swap(true, Ordering::SeqCst) {
        return;
    }
    let Ok(rt) = tokio::runtime::Handle::try_current() else {
        slot.supervisor_started.store(false, Ordering::SeqCst);
        return;
    };
    rt.spawn(async move {
        let mut backoff = PERSISTENT_MIN_BACKOFF;
        loop {
            if slot.decommissioned.load(Ordering::SeqCst) || stop.load(Ordering::SeqCst) {
                break;
            }
            let started = Instant::now();
            let proc_res = {
                let existing = match &*slot.backend.lock().await {
                    SlotBackend::Subprocess { proc: p, .. } if p.is_alive() => Some(p.clone()),
                    _ => None,
                };
                match existing {
                    Some(p) => Ok(p),
                    None => slot.ensure_process(&home, &bridge, &triggers).await,
                }
            };
            match proc_res {
                Ok(proc) => {
                    let mut exited = proc.exited();
                    tokio::select! {
                        _ = exited.wait_for(|done| *done) => {}
                        () = slot.decommissioned_notify.notified() => break,
                        () = stop_notify.notified() => break,
                    }
                    if slot.decommissioned.load(Ordering::SeqCst) || stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if started.elapsed() >= PERSISTENT_HEALTHY_RUN {
                        backoff = PERSISTENT_MIN_BACKOFF;
                    }
                }
                Err(why) => {
                    slot.scope.lock().unwrap_or_else(|p| p.into_inner()).set_trouble(why.to_string());
                }
            }
            let wait = backoff;
            backoff = (backoff * 2).min(PERSISTENT_MAX_BACKOFF);
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = slot.decommissioned_notify.notified() => break,
                () = stop_notify.notified() => break,
            }
        }
    });
}

static MCP_APP_CANVAS_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_mcp_app_canvas_id(tool: &str) -> String {
    let seq = MCP_APP_CANVAS_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = now_unix_ms() % 1_000_000;
    let clean: String = tool
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_' {
                c
            } else if c.is_ascii_uppercase() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(36)
        .collect();
    let suffix = format!("-{ts}-{seq}");
    let stem = clean.trim_matches(['-', '_']);
    let candidate = if stem.is_empty() { format!("app{suffix}") } else { format!("app-{stem}{suffix}") };
    if valid_canvas_slug(&candidate) { candidate } else { format!("app-{ts}-{seq}") }
}

fn bound_mcp_app_payload(mut input: Value, mut result: Value) -> (Value, Value) {
    let total_len = |a: &Value, b: &Value| -> usize {
        serde_json::to_string(a).map_or(0, |s| s.len()) + serde_json::to_string(b).map_or(0, |s| s.len())
    };
    if total_len(&input, &result) <= MAX_CANVAS_MCP_PAYLOAD {
        return (input, result);
    }
    // First strip inline HTML/blob resource items from `result.content` since the HTML is already
    // stored on `Canvas.html`.
    if let Some(arr) = result.get_mut("content").and_then(Value::as_array_mut) {
        for item in arr.iter_mut() {
            if item["type"].as_str() == Some("resource")
                && let Some(res) = item.get_mut("resource").and_then(Value::as_object_mut)
            {
                res.remove("text");
                res.remove("blob");
            }
        }
    }
    if total_len(&input, &result) <= MAX_CANVAS_MCP_PAYLOAD {
        return (input, result);
    }
    if serde_json::to_string(&input).map_or(0, |s| s.len()) > MAX_CANVAS_MCP_PAYLOAD / 2 {
        input = json!({ "_truncated": true });
    }
    if total_len(&input, &result) > MAX_CANVAS_MCP_PAYLOAD {
        let structured = result.get("structuredContent").cloned();
        let is_error = result.get("isError").cloned();
        let mut compact = json!({ "_truncated": true });
        if let Some(sc) = structured
            && serde_json::to_string(&sc).map_or(usize::MAX, |s| s.len()) <= MAX_CANVAS_MCP_PAYLOAD / 2
        {
            compact["structuredContent"] = sc;
        }
        if let Some(err) = is_error {
            compact["isError"] = err;
        }
        result = compact;
    }
    (input, result)
}
