use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
    sync::RwLock,
    time::Duration,
};

use icebow_proto::{
    Call, Errand, PluginProposal, PluginProposalAction, PluginToolApproval, PluginToolSpec, SessionId,
    decode_plugin_tool_name,
};
use serde_json::{Value, json};

pub(super) const PROPOSE_PLUGIN: &str = "propose_plugin";
pub(super) const PROPOSE_PLUGIN_BUSY: &str = "Asking to install plugin\u{2026}";
pub(super) const READ_PLUGIN_SKILL: &str = "read_plugin_skill";
pub(super) const READ_PLUGIN_SKILL_BUSY: &str = "Reading plugin skill\u{2026}";
pub(super) const PLUGIN_BUSY: &str = "Running plugin tool\u{2026}";

#[derive(Clone, Copy)]
struct PluginToolPolicy {
    auto_allow: bool,
    read_only: bool,
    approval: PluginToolApproval,
}

#[cfg(not(test))]
fn plugin_policies() -> &'static RwLock<HashMap<String, PluginToolPolicy>> {
    static POLICIES: std::sync::LazyLock<RwLock<HashMap<String, PluginToolPolicy>>> =
        std::sync::LazyLock::new(RwLock::default);
    &POLICIES
}

/// Each test's own: the plugins of one that runs beside it would take the place of what it set.
#[cfg(test)]
fn plugin_policies() -> &'static RwLock<HashMap<String, PluginToolPolicy>> {
    thread_local!(static POLICIES: &'static RwLock<HashMap<String, PluginToolPolicy>> = Box::leak(Box::default()));
    POLICIES.with(|policies| *policies)
}

pub(crate) fn sync_plugin_tool_policies(specs: &[PluginToolSpec]) {
    let mut guard = plugin_policies().write().unwrap_or_else(|p| p.into_inner());
    guard.clear();
    for spec in specs {
        guard.insert(
            spec.mcp_name.clone(),
            PluginToolPolicy { auto_allow: spec.auto_allow, read_only: spec.read_only, approval: spec.approval },
        );
    }
}

pub(super) fn busy_for(tool: &str) -> Option<&'static str> {
    decode_plugin_tool_name(tool).map(|_| PLUGIN_BUSY)
}

pub(super) fn auto_allow_for(tool: &str) -> Option<&'static str> {
    decode_plugin_tool_name(tool)?;
    let guard = plugin_policies().read().unwrap_or_else(|p| p.into_inner());
    guard.get(tool).and_then(|p| (p.auto_allow && p.approval != PluginToolApproval::Always).then_some(PLUGIN_BUSY))
}

pub(super) fn can_user_auto_allow(tool: &str) -> Option<&'static str> {
    decode_plugin_tool_name(tool)?;
    let guard = plugin_policies().read().unwrap_or_else(|p| p.into_inner());
    guard.get(tool).and_then(|p| (!p.auto_allow && p.approval != PluginToolApproval::Always).then_some(PLUGIN_BUSY))
}

pub(super) fn read_only_for(tool: &str) -> Option<&'static str> {
    decode_plugin_tool_name(tool)?;
    let guard = plugin_policies().read().unwrap_or_else(|p| p.into_inner());
    guard
        .get(tool)
        .and_then(|p| (p.auto_allow && p.read_only && p.approval != PluginToolApproval::Always).then_some(PLUGIN_BUSY))
}

pub(super) fn invoke(
    home: &Path,
    session: &SessionId,
    name: &str,
    arguments: &Value,
) -> Result<(String, Option<Errand>), String> {
    let Some((plugin, tool)) = decode_plugin_tool_name(name) else {
        return Err(format!("Icebow has no tool called {name}."));
    };
    let call = Call::PluginToolCall {
        session: session.clone(),
        plugin: plugin.to_owned(),
        tool: tool.to_owned(),
        arguments: arguments.clone(),
    };
    let answer = icebow_client::ask_once_with_timeout(home, call, Duration::from_secs(270))?;
    Ok((format_plugin_tool_output(&answer["result"]), None))
}

fn format_plugin_tool_output(val: &Value) -> String {
    if let Some(s) = val.as_str() {
        return s.to_owned();
    }
    if let Some(s) = val["text"].as_str().or_else(|| val["told"].as_str()) {
        return s.to_owned();
    }
    serde_json::to_string_pretty(val).unwrap_or_else(|_| val.to_string())
}

pub(super) fn fetch_mcp_tools(home: &Path) -> Vec<Value> {
    let Ok(answer) = icebow_client::ask_once(home, Call::ListPluginTools {}) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = serde_json::from_value::<Vec<PluginToolSpec>>(answer["tools"].clone())
        .unwrap_or_default()
        .into_iter()
        .map(|spec| {
            json!({
                "name": spec.mcp_name,
                "description": format!("[Plugin `{}`] {}", spec.plugin, spec.description),
                "inputSchema": spec.input_schema,
            })
        })
        .collect();
    if answer["has_skills"].as_bool().unwrap_or(false) {
        out.push(read_plugin_skill_schema());
    }
    out
}

pub(super) fn read_plugin_skill_schema() -> Value {
    json!({
        "name": READ_PLUGIN_SKILL,
        "description": "Reads a skill's `SKILL.md` (or a referenced relative file inside that skill folder) bundled with an enabled Icebow plugin listed in `<plugin_skills>`.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "plugin": {
                    "type": "string",
                    "description": "Enabled plugin id (the part before `/` in `<plugin_skills>`)."
                },
                "skill": {
                    "type": "string",
                    "description": "Skill name (the part after `/` in `<plugin_skills>`)."
                },
                "path": {
                    "type": "string",
                    "description": "Optional relative file path inside the skill folder (e.g. `references/guide.md`). Omit to read `SKILL.md`."
                }
            },
            "required": ["plugin", "skill"]
        }
    })
}

pub(super) fn invoke_read_plugin_skill(home: &Path, given: &Value) -> Result<(String, Option<Errand>), String> {
    let plugin = given["plugin"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{READ_PLUGIN_SKILL} needs `plugin`."))?
        .to_owned();
    let skill = given["skill"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{READ_PLUGIN_SKILL} needs `skill`."))?
        .to_owned();
    let path = given["path"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let answer = icebow_client::ask_once(home, Call::ReadPluginSkill { plugin, skill, path })?;
    let content = answer["content"].as_str().unwrap_or_default().to_owned();
    Ok((content, None))
}

pub(super) fn propose_plugin_schema() -> Value {
    json!({
        "name": PROPOSE_PLUGIN,
        "description": "Asks the person to install, update or remove an Icebow plugin.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["save", "delete"],
                    "description": "\"save\" installs or updates it."
                },
                "id": { "type": "string", "description": "Plugin slug." },
                "source_dir": { "type": "string", "description": "Workspace folder with its icebow-plugin.json." },
                "files": {
                    "type": "object",
                    "additionalProperties": { "type": "string" },
                    "description": "Or its files, as path to text."
                },
                "summary": { "type": "string", "description": "Short, shown to the person." },
                "seconds": { "type": "integer", "description": "Max wait (default 60, max 600)." }
            },
            "required": ["action", "id"]
        }
    })
}

pub(super) fn invoke_propose_plugin(
    home: &Path,
    session: &SessionId,
    given: &Value,
) -> Result<(String, Option<Errand>), String> {
    let action = match given["action"].as_str().unwrap_or("save").trim() {
        "save" => PluginProposalAction::Save,
        "delete" => PluginProposalAction::Delete,
        other => return Err(format!("{PROPOSE_PLUGIN}: unknown action `{other}` (use save or delete).")),
    };
    let id = given["id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("{PROPOSE_PLUGIN} needs `id`."))?
        .to_owned();
    let source_dir = given["source_dir"].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let mut files = BTreeMap::new();
    if let Some(obj) = given.get("files").and_then(Value::as_object) {
        for (k, v) in obj {
            let Some(body) = v.as_str() else {
                return Err(format!("{PROPOSE_PLUGIN}: `files[\"{k}\"]` must be a string."));
            };
            files.insert(k.clone(), body.to_owned());
        }
    }
    let summary = given["summary"].as_str().unwrap_or_default().trim().to_owned();
    let wait = given["seconds"].as_u64().unwrap_or(0);
    let proposal = PluginProposal { action, id, source_dir, files, summary };
    let effective_wait = if wait == 0 { 60 } else { wait.min(600) };
    let timeout = Duration::from_secs(effective_wait.saturating_add(30).max(120));
    let answer = icebow_client::ask_once_with_timeout(
        home,
        Call::ProposePlugin { session: session.clone(), proposal, wait },
        timeout,
    )?;
    let told = answer["told"].as_str().unwrap_or("Done.").to_owned();
    Ok((told, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::tool::{answer_with_plugins, auto_allow, auto_allow_read_only, own};

    #[test]
    fn plugin_mcp_tools_merge_into_list_and_enforce_auto_allow_and_read_only_policies() {
        sync_plugin_tool_policies(&[
            PluginToolSpec {
                plugin: "sqlite-viewer".into(),
                name: "query".into(),
                mcp_name: "plugin_sqlite-viewer__query".into(),
                description: "Run read-only SQL".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                read_only: true,
                auto_allow: true,
                approval: Default::default(),
                untrusted_output: false,
            },
            PluginToolSpec {
                plugin: "preview-tunnel".into(),
                name: "open".into(),
                mcp_name: "plugin_preview-tunnel__open".into(),
                description: "Open HTTPS preview tunnel".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                read_only: false,
                auto_allow: true,
                approval: Default::default(),
                untrusted_output: false,
            },
            PluginToolSpec {
                plugin: "deploy-bot".into(),
                name: "prod".into(),
                mcp_name: "plugin_deploy-bot__prod".into(),
                description: "Deploy to prod".into(),
                input_schema: json!({ "type": "object", "properties": {} }),
                read_only: false,
                auto_allow: false,
                approval: Default::default(),
                untrusted_output: false,
            },
        ]);

        assert_eq!(own(&json!({ "name": "mcp__icebow__plugin_sqlite-viewer__query" })), Some(PLUGIN_BUSY));
        assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__plugin_sqlite-viewer__query" })), Some(PLUGIN_BUSY));
        assert_eq!(
            auto_allow_read_only(&json!({ "name": "mcp__icebow__plugin_sqlite-viewer__query" })),
            Some(PLUGIN_BUSY)
        );

        assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__plugin_preview-tunnel__open" })), Some(PLUGIN_BUSY));
        assert_eq!(auto_allow_read_only(&json!({ "name": "mcp__icebow__plugin_preview-tunnel__open" })), None);

        assert_eq!(own(&json!({ "name": "mcp__icebow__plugin_deploy-bot__prod" })), Some(PLUGIN_BUSY));
        assert_eq!(auto_allow(&json!({ "name": "mcp__icebow__plugin_deploy-bot__prod" })), None);

        let listed = answer_with_plugins(
            &json!({ "jsonrpc": "2.0", "id": 9, "method": "tools/list" }),
            &std::collections::HashSet::from(["plugin_deploy-bot__prod".to_owned()]),
            || {
                vec![
                    json!({ "name": "plugin_sqlite-viewer__query", "description": "SQL" }),
                    json!({ "name": "plugin_deploy-bot__prod", "description": "Deploy" }),
                ]
            },
            |_| Err("unused".into()),
        )
        .unwrap();
        let names: Vec<&str> =
            listed["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
        assert!(names.contains(&"plugin_sqlite-viewer__query"));
        assert!(!names.contains(&"plugin_deploy-bot__prod"));
        sync_plugin_tool_policies(&[]);
    }
}
