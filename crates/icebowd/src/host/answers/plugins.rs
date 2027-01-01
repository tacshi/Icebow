//! What is asked of plugins and of the accounts they use.

use std::{ops::ControlFlow, sync::Arc};

use anyhow::{Result, bail};
use icebow_proto::Call;
use serde_json::{Value, json};

use super::{By, own_screen};
use crate::{
    agent::LONGEST_WAIT,
    host::{Change, Host, fence_untrusted, plugins, wrap_untrusted_plugin_output},
};

impl Host {
    pub(super) async fn of_plugins(&self, call: Call, by: By<'_>) -> Result<ControlFlow<Value, Call>> {
        let By { from, screen, .. } = by;
        let sessions = &self.sessions;
        let answer: Result<Value> = match call {
            Call::ListPlugins {} => Ok(json!({
                "plugins": self.plugins.list(),
                "built_in_plugins": self.plugins.built_in_catalog(),
            })),
            Call::AddPlugin { path } => {
                own_screen(screen, "Plugins are installed")?;
                let summary = self.plugins.add_from_spec(&path).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::InstallBuiltInPlugin { plugin } => {
                let summary = self.plugins.install_built_in(&plugin).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::AddMcpPlugin { id, name, command, env, secret_env, url, auth_provider } => {
                own_screen(screen, "MCP plugins are installed")?;
                let spec =
                    plugins::McpSpec::from_call(&command, &env, &secret_env, url.as_deref(), auth_provider.as_deref())?;
                let summary = self.plugins.add_mcp_plugin(&id, name.as_deref(), spec).await?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::ProposePlugin { session, proposal, wait } => {
                self.reject_if_read_only_role(&session, "propose_plugin")?;
                let told = sessions.propose_plugin(&session, proposal, wait).await?;
                Ok(json!({ "told": told }))
            }
            Call::RemovePlugin { plugin } => {
                let removed = self.plugins.remove(&plugin).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "removed": removed, "plugins": self.plugins.list() }))
            }
            Call::ReloadPlugin { plugin } => {
                let summary = self.plugins.reload(&plugin).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::CheckPluginUpdates { plugin } => {
                let plugins = self.plugins.check_updates(plugin.as_deref()).await?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugins": plugins }))
            }
            Call::PreviewPluginUpdate { plugin } => {
                let preview = self.plugins.preview_update(&plugin).await?;
                Ok(json!({ "preview": preview }))
            }
            Call::ApplyPluginUpdate { plugin, expected_hash } => {
                if !self.plugins.is_built_in_update(&plugin) {
                    own_screen(screen, "Third-party plugin updates are applied")?;
                }
                let summary = self.plugins.apply_update(&plugin, &expected_hash).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginEnabled { plugin, enabled, local_only } => {
                let summary = self.plugins.set_enabled_with_scope(&plugin, enabled, local_only).await?;
                self.forge_repos.invalidate();
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::ExportPluginBundle { plugin, expected_hash } => {
                self.require_own_or_paired_computer(screen, from, "Plugin bundles are exported")?;
                let bundle = self.plugins.export_bundle(&plugin, &expected_hash)?;
                Ok(json!({ "bundle": bundle }))
            }
            Call::ImportPluginBundle { bundle } => {
                self.require_own_or_paired_computer(screen, from, "Plugin bundles are imported")?;
                let imported = self.plugins.import_bundle(bundle).await?;
                Ok(json!({ "imported": imported }))
            }
            Call::SharePlugin { plugin } => {
                own_screen(screen, "Local plugins are shared")?;
                let summary = self.plugins.share_plugin(&plugin)?;
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginScheduleHost { plugin, host_id } => {
                self.plugins.set_schedule_host(&plugin, &host_id)?;
                Ok(json!({ "plugins": self.plugins.list() }))
            }
            Call::ReplacePluginWebhook { plugin } => {
                let summary = self.plugins.replace_webhook(&plugin).await?;
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginConfig { plugin, key, value } => {
                let summary = self.plugins.set_config(&plugin, &key, value).await?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginToolAutoAllow { plugin, tool, auto_allow } => {
                let summary = self.plugins.set_tool_auto_allow(&plugin, &tool, auto_allow)?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginNotices { plugin, enabled } => {
                let summary = self.plugins.set_notices_enabled(&plugin, enabled)?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::SetPluginProjectConfig { plugin, project, values, canvas, .. } => {
                if canvas.as_deref().is_some_and(|c| !c.trim().is_empty()) && !self.plugins.is_built_in(&plugin) {
                    bail!("Project config updates from Canvas are only allowed for built-in plugins.");
                }
                let result = self.plugins.set_project_config(&plugin, &project, values).await?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "result": result, "plugins": self.plugins.list() }))
            }
            Call::SetPluginSecret { plugin, key, value } => {
                own_screen(screen, "Plugin secrets are changed")?;
                let summary = self.plugins.set_secret(&plugin, &key, value.as_deref())?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "plugin": summary, "plugins": self.plugins.list() }))
            }
            Call::QueryPluginSource { prefix, query, session } => {
                let items = self.plugins.query_source_autocomplete(&prefix, &query, session.as_ref()).await;
                Ok(json!({ "prefix": prefix, "query": query, "source_items": items }))
            }
            Call::PluginCardAction { session, plugin, card_id, action_id, payload } => {
                self.shared.store().check_card_action(&session, &plugin, &card_id, &action_id, &payload)?;
                let result = self.plugins.card_action(&session, &plugin, &card_id, &action_id, payload).await?;
                Ok(json!({ "result": result }))
            }
            Call::PluginAction { plugin, action, item } => {
                let resolved = self.resolve_action_item(&item).await?;
                let answer = self.plugins.run_action(&plugin, &action, item.target(), resolved, item.session()).await?;
                Ok(serde_json::to_value(answer)?)
            }
            Call::PluginCommand { plugin, command, args, session } => {
                let answer = self.plugins.run_command(plugin.as_deref(), &command, &args, session.as_ref()).await?;
                Ok(serde_json::to_value(answer)?)
            }
            Call::ListConnectors {} => Ok(json!({
                "connectors": self.connectors.list_accounts(),
                "oauth_apps": self.connectors.list_apps(),
            })),
            Call::ConfigureOAuthApp { provider, client_id, client_secret, authorize_url, token_url } => {
                let apps = self.connectors.configure_app(
                    &provider,
                    &client_id,
                    client_secret.as_deref(),
                    authorize_url.as_deref(),
                    token_url.as_deref(),
                )?;
                self.shared.tell(Change::Settings);
                Ok(json!({ "oauth_apps": apps }))
            }
            Call::DiscoverOAuth { issuer } => {
                let (authorize_url, token_url) = plugins::discover_oauth(&issuer).await?;
                Ok(json!({ "authorize_url": authorize_url, "token_url": token_url }))
            }
            Call::ExportConnectorSecrets { forges, oauth_apps, accounts, plugins, webhook_inboxes } => {
                self.require_own_or_paired_computer(screen, from, "Connection secrets are exported")?;
                let bundle = self.export_connector_secrets(&forges, &oauth_apps, &accounts, &plugins, &webhook_inboxes);
                Ok(json!({ "bundle": bundle }))
            }
            Call::ImportConnectorSecrets { bundle } => {
                self.require_own_or_paired_computer(screen, from, "Connection secrets are imported")?;
                let imported = self.import_connector_secrets(&bundle)?;
                Ok(json!({ "imported": imported }))
            }
            Call::StartConnectorAuth { provider, scopes, mobile_callback } => {
                let shared = self.shared.clone();
                let plugins = self.plugins.clone();
                let prov = provider.clone();
                let on_done = Arc::new(move || {
                    plugins.notify_connector_changed(Some(&prov));
                    shared.tell(Change::Settings);
                });
                let started = self.connectors.start_auth(&provider, scopes, mobile_callback, Some(on_done)).await?;
                Ok(json!({ "auth": started }))
            }
            Call::AddConnectorKey { provider, key, label } => {
                let label = match label {
                    Some(label) => Some(label),
                    None => plugins::identify_key(&provider, &key).await?,
                };
                let account = self.connectors.add_key(&provider, &key, label.as_deref())?;
                self.plugins.notify_connector_changed(Some(&provider));
                self.shared.tell(Change::Settings);
                Ok(json!({
                    "account": account,
                    "connectors": self.connectors.list_accounts(),
                }))
            }
            Call::FinishConnectorAuth { state, code, label } => {
                let account = self.connectors.finish_auth(&state, &code, label.as_deref()).await?;
                self.plugins.notify_connector_changed(Some(&account.provider));
                self.shared.tell(Change::Settings);
                Ok(json!({
                    "account": account,
                    "connectors": self.connectors.list_accounts(),
                }))
            }
            Call::RemoveConnector { id } => {
                let removed_provider =
                    self.connectors.list_accounts().into_iter().find(|a| a.id == id).map(|a| a.provider);
                let connectors = self.connectors.remove_account(&id)?;
                self.plugins.notify_connector_changed(removed_provider.as_deref());
                self.shared.tell(Change::Settings);
                Ok(json!({ "connectors": connectors }))
            }
            Call::PluginCall { plugin, session, canvas, method, params, .. } => {
                if let Some(ref s) = session {
                    self.reject_if_read_only_role(s, "plugin_call")?;
                }
                if method.trim() == "__icebow.setProjectConfig" {
                    if canvas.as_deref().map(str::trim).unwrap_or_default().is_empty() {
                        bail!("Project config updates via plugin call require a Stage Canvas.");
                    }
                    if !self.plugins.is_built_in(&plugin) {
                        bail!("Project config updates from Canvas are only allowed for built-in plugins.");
                    }
                    let project = params["project"].as_str().map(str::trim).unwrap_or_default();
                    if project.is_empty() {
                        bail!("Project path is required.");
                    }
                    let values: std::collections::BTreeMap<String, Value> = params
                        .get("values")
                        .and_then(Value::as_object)
                        .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
                        .unwrap_or_default();
                    let result = self.plugins.set_project_config(&plugin, project, values).await?;
                    self.shared.tell(Change::Settings);
                    return Ok(ControlFlow::Break(json!({ "result": result })));
                }
                if plugin == "preview-tunnel"
                    && method.trim() == "open"
                    && params.get("provider").and_then(Value::as_str) != Some("loopback")
                    && !self.allows_tunnels()
                {
                    bail!("Preview tunnels are turned off in this host\u{2019}s settings.");
                }
                let result =
                    self.plugins.call_plugin(&plugin, session.as_ref(), canvas.as_deref(), &method, params).await?;
                Ok(json!({ "result": result }))
            }
            Call::ListPluginTools {} => {
                Ok(json!({ "tools": self.plugins.tools(), "has_skills": self.plugins.has_skills() }))
            }
            Call::ReadPluginSkill { plugin, skill, path } => {
                let content = self.plugins.read_skill(&plugin, &skill, path.as_deref())?;
                Ok(json!({ "content": content }))
            }
            Call::PluginToolCall { session, plugin, tool, arguments } => {
                let mcp_name = icebow_proto::encode_plugin_tool_name(&plugin, &tool)
                    .unwrap_or_else(|| format!("plugin_{plugin}__{tool}"));
                let policy = self.plugins.tool_policy_detail(&mcp_name);
                let is_read_only = policy.as_ref().is_some_and(|spec| spec.read_only);
                if !is_read_only {
                    self.reject_if_read_only_role(&session, &mcp_name)?;
                }
                let is_external_preview_tunnel = plugin == "preview-tunnel"
                    && tool == "open"
                    && arguments.get("provider").and_then(Value::as_str) != Some("loopback");
                if is_external_preview_tunnel && !self.allows_tunnels() {
                    bail!("Preview tunnels are turned off in this host\u{2019}s settings (`allow_tunnels`).");
                }
                let requires_approval = is_external_preview_tunnel
                    || policy.as_ref().is_some_and(|spec| spec.approval == icebow_proto::PluginToolApproval::Always);
                if requires_approval {
                    let pretty_args =
                        serde_json::to_string_pretty(&arguments).unwrap_or_else(|_| arguments.to_string());
                    let summary = policy
                        .as_ref()
                        .map(|s| s.description.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("Plugin `{plugin}` wants to run `{tool}`."));
                    let approved = sessions
                        .request_plugin_approval(plugins::PluginApprovalPrompt {
                            session: session.clone(),
                            title: format!("Approve `{plugin}`: `{tool}`"),
                            summary,
                            details: vec![icebow_proto::RequestDetail {
                                label: "Tool arguments".to_owned(),
                                text: plugins::PluginApprovalPrompt::shown(&pretty_args, plugins::MAX_APPROVAL_TEXT),
                            }],
                            confirm_label: "Allow".to_owned(),
                            cancel_label: "Decline".to_owned(),
                            wait_secs: LONGEST_WAIT,
                        })
                        .await?;
                    if !approved {
                        bail!("Declined by the person. Plugin tool `{plugin}.{tool}` did not run.");
                    }
                }
                let outcome = self.plugins.call_tool(&session, &plugin, &tool, arguments).await;
                let result = if policy.as_ref().is_some_and(|spec| spec.untrusted_output) {
                    // What went wrong may be told in words from outside as well.
                    let raw =
                        outcome.map_err(|why| anyhow::anyhow!(fence_untrusted(&plugin, &tool, &format!("{why:#}"))))?;
                    wrap_untrusted_plugin_output(&plugin, &tool, raw)
                } else {
                    outcome?
                };
                Ok(json!({ "result": result }))
            }
            other => return Ok(ControlFlow::Continue(other)),
        };
        answer.map(ControlFlow::Break)
    }
}
