//! What an MCP server offers: its tools, the names it knows them by, and what each shows.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard},
};

use icebow_proto::{PluginToolApproval, PluginToolSpec, encode_plugin_tool_name, valid_plugin_tool_name};
use serde_json::{Value, json};

use super::super::subprocess::{HostContext, RpcCallError};

/// A server that always names another page is asked for no more than this.
const MAX_PAGES: usize = 50;

#[derive(Debug, Clone)]
pub(in crate::host::plugins) struct McpToolUi {
    pub(in crate::host::plugins) resource_uri: String,
    pub(in crate::host::plugins) wire_name: String,
    pub(in crate::host::plugins) title: String,
}

/// What a server told of itself and its tools, whichever way it is reached.
#[derive(Default)]
pub(in crate::host::plugins) struct McpTools(Mutex<Told>);

#[derive(Default)]
struct Told {
    server: Option<String>,
    /// The server's own names of its tools, by the ones agents call them.
    wire_names: HashMap<String, String>,
    /// Those an app the server shows may call, by either name.
    for_apps: HashMap<String, String>,
    shown: HashMap<String, McpToolUi>,
}

impl McpTools {
    fn told(&self) -> MutexGuard<'_, Told> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Keeps the name the server gives itself in its answer to `initialize`.
    pub(super) fn meet(&self, answer: &Value) {
        if let Some(name) = answer["serverInfo"]["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            self.told().server = Some(name.to_owned());
        }
    }

    /// Reads every page of the server's tools, asking with `list` and its parameters, and offers
    /// them to agents in place of those it had.
    pub(super) async fn refresh<Listed>(
        &self,
        ctx: &HostContext,
        list: impl Fn(Value) -> Listed,
    ) -> Result<(), RpcCallError>
    where
        Listed: Future<Output = Result<Value, RpcCallError>>,
    {
        let mut items = Vec::new();
        let mut cursor = None::<String>;
        for _ in 0..MAX_PAGES {
            let params = cursor.as_ref().map_or_else(|| json!({}), |cursor| json!({ "cursor": cursor }));
            let mut page = list(params).await?;
            let Some(tools) = page["tools"].as_array_mut() else {
                if cursor.is_none() {
                    return Ok(());
                }
                break;
            };
            items.append(tools);
            let next = page["nextCursor"].as_str().filter(|next| !next.is_empty()).map(str::to_owned);
            if next.is_none() || next == cursor {
                break;
            }
            cursor = next;
        }

        let mut told = Told::default();
        let specs = items.iter().filter_map(|item| told.take_in(ctx, item)).collect();
        {
            let mut kept = self.told();
            told.server = kept.server.take();
            *kept = told;
        }
        ctx.scope.lock().unwrap_or_else(|p| p.into_inner()).replace_dynamic_tools(specs);
        ctx.bridge.on_tools_changed();
        Ok(())
    }

    pub(in crate::host::plugins) fn server_name(&self) -> Option<String> {
        self.told().server.clone()
    }

    /// What `tool` shows, if it shows anything.
    pub(in crate::host::plugins) fn shown_by(&self, tool: &str) -> Option<McpToolUi> {
        self.told().shown.get(tool).cloned()
    }

    pub(in crate::host::plugins) fn wire_name(&self, tool: &str) -> String {
        self.told().wire_names.get(tool).cloned().unwrap_or_else(|| tool.to_owned())
    }

    /// The server's own name of the tool an app it shows calls `name`, if apps may call it.
    pub(in crate::host::plugins) fn for_app(&self, name: &str) -> Option<String> {
        let name = name.trim();
        let told = self.told();
        told.for_apps.get(name).or_else(|| told.for_apps.get(&slug_of(name))).cloned()
    }
}

impl Told {
    /// Takes in a tool as the server lists it. Gives what to offer agents, if they may call it.
    fn take_in(&mut self, ctx: &HostContext, item: &Value) -> Option<PluginToolSpec> {
        let raw_name = item["name"].as_str().map(str::trim).filter(|s| !s.is_empty())?;
        let name = slug_of(raw_name);
        let (for_model, for_app) = visible_to(item);
        if for_app {
            self.for_apps.insert(raw_name.to_owned(), raw_name.to_owned());
            if !name.is_empty() {
                self.for_apps.insert(name.clone(), raw_name.to_owned());
            }
        }
        if !valid_plugin_tool_name(&name) {
            return None;
        }
        if let Some(resource_uri) = ui_resource_of(item) {
            let title = [&item["title"], &item["annotations"]["title"]]
                .into_iter()
                .find_map(|title| title.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .unwrap_or(raw_name)
                .to_owned();
            self.shown.insert(name.clone(), McpToolUi { resource_uri, wire_name: raw_name.to_owned(), title });
        }
        self.wire_names.insert(name.clone(), raw_name.to_owned());
        if !for_model {
            return None;
        }
        // How freely it may be called comes from `icebow-plugin.json` alone, never from the server's
        // own `readOnlyHint`.
        let policy = ctx.declared_tool_policies.get(&name).copied().unwrap_or_default();
        Some(PluginToolSpec {
            plugin: ctx.plugin_id.clone(),
            mcp_name: encode_plugin_tool_name(&ctx.plugin_id, &name)?,
            name,
            description: item["description"].as_str().unwrap_or_default().to_owned(),
            input_schema: item
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
            read_only: policy.read_only,
            auto_allow: policy.auto_allow && policy.approval != PluginToolApproval::Always,
            approval: policy.approval,
            untrusted_output: policy.untrusted_output,
        })
    }
}

/// A server's answer to `tools/call` as the agent is given it.
pub(in crate::host::plugins) fn read_call(answer: Value) -> Result<Value, RpcCallError> {
    let parts = answer["content"].as_array().map(Vec::as_slice).unwrap_or_default();
    let texts: Vec<&str> = parts.iter().filter_map(|part| part["text"].as_str()).filter(|t| !t.is_empty()).collect();
    let text = texts.join("\n");
    if answer["isError"].as_bool() == Some(true) {
        let why = if text.is_empty() { "MCP tool returned `isError: true`.".to_owned() } else { text };
        return Err(RpcCallError::App(why));
    }
    Ok(if text.is_empty() { answer } else { json!({ "text": text, "raw": answer }) })
}

/// The app resource that a tool, or what it answered, names in its `_meta`.
pub(in crate::host::plugins) fn ui_resource_of(value: &Value) -> Option<String> {
    value["_meta"]["ui"]["resourceUri"]
        .as_str()
        .or_else(|| value["_meta"]["ui/resourceUri"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 512)
        .map(str::to_owned)
}

fn slug_of(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '_' })
        .collect()
}

/// Whether agents, and apps the server shows, may call the tool `item`.
fn visible_to(item: &Value) -> (bool, bool) {
    let Some(named) = item["_meta"]["ui"]["visibility"].as_array() else {
        return (true, true);
    };
    let is_for = |who: &str| named.iter().any(|v| v.as_str() == Some(who));
    (is_for("model"), is_for("app"))
}
