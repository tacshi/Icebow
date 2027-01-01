//! Phase 4 plugin extensions: custom ACP agent providers + `AgentQuota` store, custom file/diff
//! openers (`Call::OpenIn`), MCP manifest synthesis, and Creator Mode (`propose_plugin`) staging.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use anyhow::{Context, Result, anyhow, bail};
use icebow_proto::{
    AgentOffer, AgentQuota, CanvasDisplay, CanvasFocus, CanvasScope, Choice, ChoiceKind, FileChangeKind, Opener,
    PluginProposal, PluginSummary, PluginTier, Request, RequestDetail, SessionId, valid_plugin_id,
    valid_plugin_tool_name,
};
use serde_json::{Value, json};

use super::{
    CanvasUpsert, INSTALL_SEQ, PluginManager, PluginSlot,
    intercept::is_valid_manifest_env_key,
    manifest::{
        DeclaredOpener, DeclaredProvider, MANIFEST_FILE, McpTransport, NOTICES, PluginManifest, PluginSource,
        SCHEDULES, is_safe_relative,
    },
    runtime::subprocess::PluginApprovalPrompt,
    sandbox::{Unasked, network::NetworkPermission},
    triggers::{DeclaredWebhook, WebhookVerify, now_unix_ms},
};
use crate::machine::vault::SecretVault;

const MAX_PATCH_PREVIEW_BYTES: usize = 64 * 1024;
const MAX_PROPOSAL_FILES: usize = 32;
const MAX_PROPOSAL_TOTAL_BYTES: usize = 512 * 1024;

static PROPOSAL_SEQ: AtomicU64 = AtomicU64::new(1);

/// Resolved custom ACP agent provider contributed by an enabled plugin.
#[derive(Debug, Clone)]
pub(crate) struct PluginProviderEntry {
    pub offer: AgentOffer,
    pub command: Vec<String>,
    pub env: BTreeMap<String, String>,
}

/// Changed-file target payload passed to `PluginManager::open_in`.
pub(crate) struct PluginOpenTarget<'a> {
    pub session: &'a SessionId,
    pub worktree: &'a Path,
    pub landings: &'a [(PathBuf, Option<u32>)],
    pub changed_files: &'a [(String, Option<u32>, FileChangeKind)],
    pub patch_text: &'a str,
}

/// Thread-safe store of live `AgentQuota` snapshots reported by plugins (`providers.report_quota`),
/// strictly keyed by `(plugin_id, provider_agent_id)` so a plugin can never spoof another agent's quota.
#[derive(Default)]
pub(super) struct ProviderQuotaStore {
    by_plugin_agent: Mutex<HashMap<(String, String), AgentQuota>>,
}

impl ProviderQuotaStore {
    pub(super) fn report(&self, plugin_id: &str, agent_id: &str, quota: AgentQuota) {
        self.by_plugin_agent
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert((plugin_id.to_owned(), agent_id.trim().to_owned()), quota);
    }

    pub(super) fn clear_plugin(&self, plugin_id: &str) {
        self.by_plugin_agent.lock().unwrap_or_else(|p| p.into_inner()).retain(|(owner, _), _| owner != plugin_id);
    }

    pub(super) fn get_for_plugin(&self, plugin_id: &str, agent_id: &str) -> Option<AgentQuota> {
        self.by_plugin_agent
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&(plugin_id.to_owned(), agent_id.to_owned()))
            .cloned()
    }
}

fn resolve_plugin_command_tokens(plugin_dir: &Path, command: &[String]) -> Vec<String> {
    command
        .iter()
        .enumerate()
        .map(|(idx, tok)| {
            let trimmed = tok.trim();
            if trimmed.is_empty() || trimmed.starts_with('-') {
                return tok.clone();
            }
            let as_path = Path::new(trimmed);
            if as_path.is_absolute() {
                return tok.clone();
            }
            // If token 0 contains a path separator (e.g. `./runner.sh` or `bin/agent`), or if an
            // argument (idx > 0) names an existing file inside `plugin_dir` (e.g. `server.mjs`),
            // resolve it to an absolute path inside `plugin_dir` so spawning in a session worktree finds it.
            let candidate = plugin_dir.join(as_path);
            if (idx > 0 || trimmed.contains('/') || trimmed.contains('\\')) && candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
            tok.clone()
        })
        .collect()
}

pub(super) fn build_provider_entry(
    plugin_dir: &Path,
    plugin_id: &str,
    plugin_name: &str,
    prov: &DeclaredProvider,
    secrets: &SecretVault,
    quota: Option<AgentQuota>,
    disabled: bool,
) -> PluginProviderEntry {
    let mut env = BTreeMap::new();
    for (k, v) in &prov.env {
        if is_valid_manifest_env_key(k) {
            env.insert(k.clone(), v.clone());
        }
    }
    let mut missing_secret = false;
    for (env_var, secret_key) in &prov.secret_env {
        if is_valid_manifest_env_key(env_var) {
            match secrets.get(plugin_id, secret_key) {
                Ok(Some(val)) if !val.is_empty() => {
                    env.insert(env_var.clone(), val);
                }
                _ => missing_secret = true,
            }
        }
    }
    let account = if prov.description.trim().is_empty() {
        format!("Provided by plugin {plugin_name}")
    } else {
        format!("{} \u{00b7} {plugin_name}", prov.description.trim())
    };
    let offer = AgentOffer {
        id: prov.id.clone(),
        name: prov.name.clone(),
        found: true,
        signed_in: Some(!missing_secret),
        account,
        disabled,
        quota,
        ..AgentOffer::default()
    };
    let resolved_cmd = resolve_plugin_command_tokens(plugin_dir, &prov.command);
    PluginProviderEntry { offer, command: resolved_cmd, env }
}

pub(super) fn format_plugin_opener_id(plugin_id: &str, opener_id: &str) -> String {
    format!("plugin:{plugin_id}:{opener_id}")
}

pub(super) fn parse_plugin_opener_id(raw: &str) -> Option<(&str, &str)> {
    let rest = raw.strip_prefix("plugin:")?;
    let (plugin_id, opener_id) = rest.split_once(':')?;
    (!plugin_id.is_empty() && !opener_id.is_empty()).then_some((plugin_id, opener_id))
}

pub(super) fn opener_entry(plugin_id: &str, opener: &DeclaredOpener, local_screen: bool) -> Option<Opener> {
    if opener.canvas.is_none() && !local_screen {
        return None;
    }
    Some(Opener { id: format_plugin_opener_id(plugin_id, &opener.id), name: opener.name.clone() })
}

fn spawn_and_reap(mut cmd: std::process::Command, program: &str) -> Result<()> {
    let mut child = cmd.spawn().with_context(|| format!("could not launch opener `{program}`"))?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Launches a desktop command-template opener (`["editor", "{{file}}:{{line}}"]`) with discrete argv
/// arguments (never `sh -c`).
pub(super) fn execute_command_opener(
    plugin_dir: &Path,
    command_tpl: &[String],
    worktree: &Path,
    landings: &[(PathBuf, Option<u32>)],
) -> Result<()> {
    let resolved_tpl = resolve_plugin_command_tokens(plugin_dir, command_tpl);
    let (program, args_tpl) = resolved_tpl.split_first().context("empty opener command")?;
    let wt_str = worktree.to_string_lossy();
    let uses_file = args_tpl.iter().any(|a| a.contains("{{file}}") || a.contains("{{rel_file}}"));
    if uses_file && !landings.is_empty() {
        for (abs_file, line) in landings {
            let file_str = abs_file.to_string_lossy();
            let rel_str = abs_file.strip_prefix(worktree).unwrap_or(abs_file).to_string_lossy();
            let line_str = line.unwrap_or(1).to_string();
            let mut cmd = std::process::Command::new(program);
            for tpl in args_tpl {
                let rendered = tpl
                    .replace("{{worktree}}", &wt_str)
                    .replace("{{file}}", &file_str)
                    .replace("{{rel_file}}", &rel_str)
                    .replace("{{line}}", &line_str);
                cmd.arg(rendered);
            }
            cmd.current_dir(worktree).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
            spawn_and_reap(cmd, program)?;
        }
    } else {
        let first_file = landings.first().map(|(p, _)| p.to_string_lossy().into_owned()).unwrap_or_default();
        let first_line = landings.first().and_then(|(_, l)| *l).unwrap_or(1).to_string();
        let mut cmd = std::process::Command::new(program);
        for tpl in args_tpl {
            let rendered =
                tpl.replace("{{worktree}}", &wt_str).replace("{{file}}", &first_file).replace("{{line}}", &first_line);
            cmd.arg(rendered);
        }
        if args_tpl.is_empty() {
            cmd.arg("--").arg(worktree);
        }
        cmd.current_dir(worktree).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        spawn_and_reap(cmd, program)?;
    }
    Ok(())
}

pub(super) fn build_canvas_opener_state(
    session: &SessionId,
    worktree: &Path,
    files: &[(String, Option<u32>, FileChangeKind)],
    patch_text: &str,
) -> Value {
    let file_items: Vec<Value> = files
        .iter()
        .map(|(path, line, kind)| {
            json!({
                "path": path,
                "line": line.unwrap_or(1),
                "kind": kind,
            })
        })
        .collect();
    let mut patch_preview = patch_text.to_owned();
    let truncated = if patch_preview.len() > MAX_PATCH_PREVIEW_BYTES {
        let mut cut = MAX_PATCH_PREVIEW_BYTES;
        while !patch_preview.is_char_boundary(cut) {
            cut -= 1;
        }
        patch_preview.truncate(cut);
        true
    } else {
        false
    };
    json!({
        "opened_session": session.0,
        "worktree": worktree.to_string_lossy(),
        "files": file_items,
        "patch": patch_preview,
        "patch_truncated": truncated,
        "opened_at_ms": now_unix_ms(),
    })
}

/// Transport configuration for a synthesized `"tier": "mcp"` plugin.
pub(crate) enum McpSpec<'a> {
    Stdio { command: &'a [String], env: &'a BTreeMap<String, String>, secret_env: &'a BTreeMap<String, String> },
    StreamableHttp { url: &'a str, auth_provider: Option<&'a str> },
}

impl<'a> McpSpec<'a> {
    pub(crate) fn from_call(
        command: &'a [String],
        env: &'a BTreeMap<String, String>,
        secret_env: &'a BTreeMap<String, String>,
        url: Option<&'a str>,
        auth_provider: Option<&'a str>,
    ) -> Result<Self> {
        let url = url.map(str::trim).filter(|s| !s.is_empty());
        let auth_provider = auth_provider.map(str::trim).filter(|s| !s.is_empty());
        if let Some(url) = url {
            if !command.is_empty() {
                bail!("Specify either a stdio `command` or a remote `url`, not both.");
            }
            return Ok(Self::StreamableHttp { url, auth_provider });
        }
        if auth_provider.is_some() {
            bail!("Connector auth is only supported for remote Streamable HTTP MCP servers.");
        }
        Ok(Self::Stdio { command, env, secret_env })
    }
}

fn default_connector_label(provider: &str) -> String {
    let mut chars = provider.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// Synthesizes an `icebow-plugin.json` manifest for `"tier": "mcp"` (`icebowd plugin add-mcp`).
pub(super) fn synthesize_mcp_manifest_json(id: &str, name: Option<&str>, spec: McpSpec<'_>) -> Result<String> {
    if !valid_plugin_id(id) {
        bail!("Invalid plugin id `{id}`.");
    }
    let display_name = name.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id);
    let doc = match spec {
        McpSpec::Stdio { command, env, secret_env } => {
            if command.is_empty() || command[0].trim().is_empty() {
                bail!("MCP server command cannot be empty.");
            }
            let mut secret_keys: Vec<String> = secret_env.values().cloned().collect();
            secret_keys.sort();
            secret_keys.dedup();
            let secrets_decl: Vec<Value> = secret_keys
                .iter()
                .map(|k| json!({ "key": k, "label": k, "description": format!("Injected into MCP server `{id}` environment") }))
                .collect();
            json!({
                "id": id,
                "name": display_name,
                "version": "0.1.0",
                "description": format!("Bridged stdio MCP server (`{}`)", command.join(" ")),
                "tier": "mcp",
                "strict": true,
                "runtime": {
                    "command": command,
                    "persistent": true,
                    "env": env,
                    "secret_env": secret_env,
                },
                "inject": ["tools"],
                "permissions": {
                    "network": ["*"],
                    "filesystem": "worktree_read",
                    "secrets": secret_keys,
                },
                "secrets": secrets_decl,
            })
        }
        McpSpec::StreamableHttp { url, auth_provider } => {
            let url = url.trim();
            let lower = url.to_ascii_lowercase();
            if !lower.starts_with("https://")
                && !lower.starts_with("http://127.0.0.1:")
                && !lower.starts_with("http://localhost:")
            {
                bail!("Remote MCP server URL must use `https://` (or loopback `http://127.0.0.1`).");
            }
            let mut runtime = json!({
                "transport": "streamable_http",
                "url": url,
            });
            let mut perm_auth: Vec<String> = Vec::new();
            let mut auth_decl: Vec<Value> = Vec::new();
            if let Some(raw) = auth_provider.map(str::trim).filter(|s| !s.is_empty()) {
                let prov = raw.to_ascii_lowercase();
                if !valid_plugin_id(&prov) || !valid_plugin_tool_name(&prov) {
                    bail!("Invalid connector provider `{raw}`.");
                }
                runtime["auth"] = json!(prov);
                perm_auth.push(prov.clone());
                auth_decl.push(json!({
                    "id": prov,
                    "provider": prov,
                    "label": default_connector_label(&prov),
                }));
            }
            json!({
                "id": id,
                "name": display_name,
                "version": "0.1.0",
                "description": format!("Remote Streamable HTTP MCP server (`{url}`)"),
                "tier": "mcp",
                "strict": true,
                "runtime": runtime,
                "inject": ["tools"],
                "permissions": {
                    "network": ["*"],
                    "filesystem": "none",
                    "auth": perm_auth,
                },
                "auth": auth_decl,
            })
        }
    };
    Ok(format!("{}\n", serde_json::to_string_pretty(&doc)?))
}

/// Validated temporary staging directory for Creator Mode (`propose_plugin`).
pub(crate) struct StagedPluginProposal {
    pub(super) dir: PathBuf,
    cleanup_dir: Option<PathBuf>,
    pub(super) manifest: PluginManifest,
    pub(super) file_names: Vec<String>,
    pub(super) manifest_raw: String,
    pub(super) file_details: Vec<RequestDetail>,
    pub(super) has_stored_secrets: bool,
}

impl Drop for StagedPluginProposal {
    fn drop(&mut self) {
        if let Some(dir) = self.cleanup_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

fn new_private_proposal_dir(plugins_root: &Path, id: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(plugins_root)?;
    let seq = PROPOSAL_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_dir = plugins_root.join(format!(".proposal-{id}-{}-{seq}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temp_dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(temp_dir)
}

fn placeholder_manifest(id: &str) -> PluginManifest {
    PluginManifest {
        id: id.to_owned(),
        name: id.to_owned(),
        version: "0.1.0".into(),
        description: String::new(),
        icon: None,
        icebow: String::new(),
        update: None,
        tier: PluginTier::Declarative,
        platforms: Vec::new(),
        runtime: Default::default(),
        inject: Vec::new(),
        permissions: Default::default(),
        strict: false,
        observe_own_turns: false,
        hooks: Vec::new(),
        interceptors: Vec::new(),
        canvases: Vec::new(),
        tools: Vec::new(),
        commands: Vec::new(),
        actions: Vec::new(),
        sources: Vec::new(),
        config: Vec::new(),
        secrets: Vec::new(),
        schedules: Vec::new(),
        scheduled_sessions: Vec::new(),
        webhooks: Vec::new(),
        openers: Vec::new(),
        dock: Vec::new(),
        auth: Vec::new(),
        forges: Vec::new(),
        providers: Vec::new(),
        recognizers: Vec::new(),
        skills: None,
        resolved_skills: Vec::new(),
        shipped_schedules: Vec::new(),
    }
}

fn copy_bounded_proposal_tree(
    src_root: &Path,
    cur: &Path,
    dst_root: &Path,
    names: &mut Vec<String>,
    total_bytes: &mut usize,
) -> Result<()> {
    for entry in std::fs::read_dir(cur)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" || name == "target" || name == "node_modules" {
            continue;
        }
        let ftype = entry.file_type()?;
        if ftype.is_symlink() {
            bail!("Plugin proposal cannot contain symlinks (`{}`).", entry.path().display());
        }
        let path = entry.path();
        if ftype.is_dir() {
            copy_bounded_proposal_tree(src_root, &path, dst_root, names, total_bytes)?;
        } else if ftype.is_file() {
            let rel = path.strip_prefix(src_root).context("proposal file outside root")?;
            if !is_safe_relative(rel) {
                bail!("Proposal file path `{}` is invalid.", rel.display());
            }
            if names.len() >= MAX_PROPOSAL_FILES {
                bail!("Plugin proposal exceeds {MAX_PROPOSAL_FILES} files.");
            }
            let len = usize::try_from(entry.metadata()?.len()).unwrap_or(usize::MAX);
            *total_bytes = total_bytes.saturating_add(len);
            if *total_bytes > MAX_PROPOSAL_TOTAL_BYTES {
                bail!("Plugin proposal exceeds {} KB.", MAX_PROPOSAL_TOTAL_BYTES / 1024);
            }
            let dst = dst_root.join(rel);
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::copy(&path, &dst)?;
            names.push(rel.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

fn collect_staged_file_details(temp_dir: &Path, names: &[String], manifest_raw: &str) -> Vec<RequestDetail> {
    let mut details = vec![RequestDetail { label: MANIFEST_FILE.to_owned(), text: manifest_raw.to_owned() }];
    for rel in names {
        if rel == MANIFEST_FILE {
            continue;
        }
        let path = temp_dir.join(rel);
        let text = match std::fs::read(&path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(utf8) => utf8,
                Err(err) => format!("<binary file, {} bytes>", err.into_bytes().len()),
            },
            Err(why) => format!("<could not read file: {why}>"),
        };
        details.push(RequestDetail { label: rel.clone(), text });
    }
    details
}

pub(super) fn stage_plugin_proposal(
    proposal: &PluginProposal,
    session_folders: &[PathBuf],
    plugins_root: &Path,
    has_stored_secrets: bool,
) -> Result<StagedPluginProposal> {
    let id = proposal.id.trim();
    if !valid_plugin_id(id) {
        bail!("Invalid plugin id `{id}`.");
    }
    match (&proposal.source_dir, proposal.files.is_empty()) {
        (Some(src_raw), true) => {
            // Snapshot `source_dir` into a private staging directory BEFORE validating or showing
            // the approval card so subsequent edits in the session worktree cannot alter what installs.
            let candidate = resolve_session_source_dir(src_raw, session_folders)?;
            let temp_dir = new_private_proposal_dir(plugins_root, id)?;
            let mut guard = StagedPluginProposal {
                dir: temp_dir.clone(),
                cleanup_dir: Some(temp_dir.clone()),
                manifest: placeholder_manifest(id),
                file_names: Vec::new(),
                manifest_raw: String::new(),
                file_details: Vec::new(),
                has_stored_secrets,
            };
            let mut names = Vec::new();
            let mut total_bytes = 0usize;
            copy_bounded_proposal_tree(&candidate, &candidate, &temp_dir, &mut names, &mut total_bytes)?;
            names.sort();
            guard.manifest = PluginManifest::load(&temp_dir)?;
            if guard.manifest.id != id {
                bail!("Manifest `id` (`{}`) does not match proposal `id` (`{id}`).", guard.manifest.id);
            }
            guard.manifest_raw = std::fs::read_to_string(temp_dir.join(MANIFEST_FILE)).unwrap_or_default();
            guard.file_details = collect_staged_file_details(&temp_dir, &names, &guard.manifest_raw);
            guard.file_names = names;
            Ok(guard)
        }
        (None, false) => {
            if proposal.files.len() > MAX_PROPOSAL_FILES {
                bail!("Plugin proposal exceeds {MAX_PROPOSAL_FILES} files.");
            }
            let total_bytes: usize = proposal.files.values().map(String::len).sum();
            if total_bytes > MAX_PROPOSAL_TOTAL_BYTES {
                bail!("Plugin proposal exceeds {} KB.", MAX_PROPOSAL_TOTAL_BYTES / 1024);
            }
            let temp_dir = new_private_proposal_dir(plugins_root, id)?;
            let mut guard = StagedPluginProposal {
                dir: temp_dir.clone(),
                cleanup_dir: Some(temp_dir.clone()),
                manifest: placeholder_manifest(id),
                file_names: Vec::new(),
                manifest_raw: String::new(),
                file_details: Vec::new(),
                has_stored_secrets,
            };
            let mut names = Vec::with_capacity(proposal.files.len());
            for (rel, body) in &proposal.files {
                let rel_path = Path::new(rel);
                if !is_safe_relative(rel_path) {
                    bail!("Proposal file path `{rel}` must be a clean relative path.");
                }
                let dst = temp_dir.join(rel_path);
                if let Some(parent) = dst.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                std::fs::write(&dst, body)?;
                names.push(rel.clone());
            }
            names.sort();
            guard.manifest = PluginManifest::load(&temp_dir)?;
            if guard.manifest.id != id {
                bail!("Manifest `id` (`{}`) does not match proposal `id` (`{id}`).", guard.manifest.id);
            }
            guard.manifest_raw = std::fs::read_to_string(temp_dir.join(MANIFEST_FILE)).unwrap_or_default();
            guard.file_details = collect_staged_file_details(&temp_dir, &names, &guard.manifest_raw);
            guard.file_names = names;
            Ok(guard)
        }
        _ => bail!("`propose_plugin` save action requires either `files` or `source_dir` (not both)."),
    }
}

fn resolve_session_source_dir(raw: &str, session_folders: &[PathBuf]) -> Result<PathBuf> {
    let raw_path = Path::new(raw.trim());
    let candidate = if raw_path.is_absolute() {
        std::fs::canonicalize(raw_path).with_context(|| format!("could not find `{raw}`"))?
    } else {
        let base =
            session_folders.first().context("session has no workspace folder to resolve relative `source_dir`")?;
        std::fs::canonicalize(base.join(raw_path)).with_context(|| format!("could not find `{raw}`"))?
    };
    let mut allowed = false;
    for folder in session_folders {
        if let Ok(canon_root) = std::fs::canonicalize(folder)
            && candidate.starts_with(&canon_root)
        {
            allowed = true;
            break;
        }
    }
    if !allowed {
        bail!("`source_dir` (`{raw}`) must reside inside one of this session's workspace folders.");
    }
    Ok(candidate)
}

fn describe_fs_mode(mode: &str) -> &'static str {
    if cfg!(windows) {
        match mode {
            "worktree_read" => {
                "worktree_read (Windows Low-IL restricted token: reads host/worktrees; writes only plugin data + %TEMP%; ~/.icebow & sibling plugins sealed)"
            }
            "worktree_write" => {
                "worktree_write (Windows Low-IL restricted token: reads host/worktrees; writes plugin data + %TEMP% unless worktrees allow Low-IL writes; ~/.icebow & sibling plugins sealed)"
            }
            "host" => {
                "host (Windows Low-IL restricted token: reads host filesystem; writes Low-IL writable dirs + plugin data; ~/.icebow & sibling plugins sealed)"
            }
            _ => {
                "none (Windows AppContainer or Low-IL restricted token: writes only plugin data + %TEMP%; ~/.icebow & sibling plugins sealed)"
            }
        }
    } else {
        match mode {
            "worktree_read" => "worktree_read (reads system + session worktrees; writes only plugin data + /tmp)",
            "worktree_write" => "worktree_write (reads/writes session worktrees + plugin data)",
            "host" => "host (reads/writes host filesystem; ~/.icebow and credential dotfiles masked)",
            _ => "none (reads system/toolchain; worktrees, ~/.icebow, and credential dotfiles blocked)",
        }
    }
}

pub(crate) fn build_plugin_save_request(
    staged: &StagedPluginProposal,
    existing: Option<&PluginSummary>,
    summary: &str,
) -> Request {
    let id = format!("plugin-prop-{}", PROPOSAL_SEQ.fetch_add(1, Ordering::Relaxed));
    let m = &staged.manifest;
    let is_update = existing.is_some();
    let tier_label = match m.tier {
        PluginTier::Declarative => "Declarative (zero-process)",
        PluginTier::Subprocess => "Subprocess (`icebow-plugin/1`)",
        PluginTier::Mcp if m.runtime.transport == super::manifest::McpTransport::StreamableHttp => {
            "MCP Bridge (Streamable HTTP)"
        }
        PluginTier::Mcp => "MCP Bridge (stdio)",
        PluginTier::Unknown => "Unknown tier",
    };
    let mut lines = Vec::new();
    if !summary.trim().is_empty() {
        lines.push(summary.trim().to_owned());
    }
    lines.push(format!("{} (`{}`) v{} \u{00b7} {tier_label}", m.name, m.id, m.version));
    if !m.runtime.command.is_empty() {
        lines.push(format!("Command: `{}`", m.runtime.command.join(" ")));
    }
    if let Some(url) = m.runtime.url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        lines.push(format!("Remote MCP endpoint: `{url}`"));
    }
    if !m.inject.is_empty() {
        lines.push(format!("Capabilities (`inject`): {}", m.inject.join(", ")));
    }
    let is_remote_mcp = m.tier == PluginTier::Mcp && m.runtime.transport == McpTransport::StreamableHttp;
    let net = if is_remote_mcp {
        "remote endpoint only".to_owned()
    } else {
        match &m.permissions.network {
            NetworkPermission::Blocked | NetworkPermission::Invalid(_) => "blocked".to_owned(),
            NetworkPermission::Unrestricted => "any server (unrestricted)".to_owned(),
            NetworkPermission::Named(_) => {
                format!("named servers only ({})", m.permissions.network.describe_servers(&m.config))
            }
        }
    };
    lines.push(format!(
        "Sandbox permissions: network={net} \u{00b7} filesystem={}",
        describe_fs_mode(&m.permissions.filesystem)
    ));
    if m.tier != PluginTier::Declarative && !is_remote_mcp && m.permissions.network.is_unrestricted() {
        lines.push("\u{26a0} Can reach any server on the internet or local network.".to_owned());
    }
    for access in
        Unasked::of(&m.runtime.command, m.permissions.sandbox_policy(), &staged.dir).beyond(Unasked::default())
    {
        lines.push(format!("\u{26a0} {access}"));
    }
    if !m.permissions.secrets.is_empty() {
        lines.push(format!("Secrets requested: {}", m.permissions.secrets.join(", ")));
    }
    let auth_specs = m.declared_auth_specs();
    if !auth_specs.is_empty() {
        for spec in &auth_specs {
            let scopes_str =
                if spec.scopes.is_empty() { "(default scopes)".to_owned() } else { spec.scopes.join(", ") };
            lines.push(format!("OAuth connection `{}` ({}): {scopes_str}", spec.id, spec.provider));
            for warn in &spec.scope_warnings {
                lines.push(format!("\u{26a0} Scope capability (`{}`): {warn}", spec.id));
            }
        }
        if m.inject.iter().any(|c| c == "auth") {
            lines.push(
                "\u{26a0} A token the plugin gets can do all that its account was allowed when you signed in, even \
                 beyond these scopes."
                    .to_owned(),
            );
        }
    }
    if !m.tools.is_empty() {
        let regular: Vec<&str> = m.tools.iter().map(|t| t.name.as_str()).collect();
        lines.push(format!("Declared tools ({}): {}", regular.len(), regular.join(", ")));
        let auto_allowed: Vec<&str> = m.tools.iter().filter(|t| t.auto_allow).map(|t| t.name.as_str()).collect();
        if !auto_allowed.is_empty() {
            lines.push(format!(
                "\u{26a0} Auto-allowed tools (run without per-call approval): {}",
                auto_allowed.join(", ")
            ));
        }
    }
    if !m.interceptors.is_empty() {
        lines.push(format!("\u{26a0} Interceptors: {}", m.interceptors.join(", ")));
        if m.interceptors.iter().any(|ic| ic == "permission.classify") {
            lines.push("\u{26a0} `permission.classify` can auto-approve ambiguous shell/edit requests.".to_owned());
        }
        if m.interceptors.iter().any(|ic| ic == "worktree.setup" || ic == "agent.spawn.before") {
            lines.push("\u{26a0} Spawn/worktree interceptors can inject `PLUGIN_*` env, instructions, and tool filters into agents.".to_owned());
        }
    }
    if !m.actions.is_empty() {
        for action in &m.actions {
            let label = action.label.trim();
            let given = PluginManifest::describe_action_targets(&action.on);
            if action.is_declarative() {
                lines.push(format!("Action `{label}` (`{}`): drafts in Icebow from {given}.", action.id));
            } else {
                lines.push(format!(
                    "\u{26a0} Action `{label}` (`{}`): sends {given} to the plugin when you press it.",
                    action.id
                ));
            }
        }
    }
    if !m.recognizers.is_empty() {
        let online = m.permissions.network.describe_dictation_reach(&m.config);
        lines.push(format!("\u{26a0} Hears what you dictate, if you choose it as your speech recognizer. {online}"));
    }
    if m.can(NOTICES) {
        lines.push("\u{26a0} Can send notices to your devices and phones (`notices`).".to_owned());
    }
    if m.inject.iter().any(|c| c == "sessions.wake") {
        lines.push("\u{26a0} `sessions.wake` can create or message sessions and post timeline cards.".to_owned());
    }
    if m.inject.iter().any(|c| c == "jobs") {
        let cmd_defaults: Vec<String> = m
            .config
            .iter()
            .filter(|f| f.kind == icebow_proto::PluginConfigKind::String)
            .filter_map(|f| {
                let val = f.default_value.as_str()?.trim();
                (!val.is_empty()).then(|| format!("`{}` = `{val}`", f.key))
            })
            .collect();
        let detail = if cmd_defaults.is_empty() {
            String::new()
        } else {
            format!(" Configured defaults: {}.", cmd_defaults.join(", "))
        };
        lines.push(format!(
            "\u{26a0} `jobs` can run configured host commands unsandboxed inside workspace folders.{detail}"
        ));
    }
    if !m.resolved_skills.is_empty() {
        let names = m.skill_names();
        lines.push(format!("Bundled skills ({}): {}", names.len(), names.join(", ")));
        lines.push(
            "\u{26a0} Bundled skills add instructions that main-session agents can discover and read.".to_owned(),
        );
    }
    if !m.schedules.is_empty() {
        let scheds: Vec<&str> = m.schedules.iter().map(|s| s.id.as_str()).collect();
        lines.push(format!("Background schedules: {}", scheds.join(", ")));
    }
    if !m.webhooks.is_empty() {
        let labels: Vec<&str> = m.webhooks.iter().map(DeclaredWebhook::display_label).collect();
        lines.push(format!("\u{26a0} Can be started from the internet (webhooks: {}).", labels.join(", ")));
        let plugin_checked: Vec<&str> = m
            .webhooks
            .iter()
            .filter(|w| matches!(w.verify, WebhookVerify::Plugin))
            .map(DeclaredWebhook::display_label)
            .collect();
        if !plugin_checked.is_empty() {
            lines.push(format!(
                "\u{26a0} Only the plugin checks the signature for: {}. Icebow starts it before the request is verified.",
                plugin_checked.join(", ")
            ));
        }
    }
    for schedule in &m.shipped_schedules {
        lines.push(format!("\u{26a0} Starts a session on a schedule: {}", PluginApprovalPrompt::schedule(schedule)));
    }
    if m.can(SCHEDULES) {
        lines.push("\u{26a0} `schedules` can add scheduled sessions, off until you turn them on, and start one that is on at any time.".to_owned());
    }
    if !m.providers.is_empty() {
        let provs: Vec<String> =
            m.providers.iter().map(|p| format!("`{}` (`{}`)", p.id, p.command.join(" "))).collect();
        lines.push(format!("\u{26a0} Custom agent providers (run unsandboxed on host): {}", provs.join(", ")));
    }
    if !m.forges.is_empty() {
        for forge in &m.forges {
            let host = forge.host.trim().to_ascii_lowercase();
            lines.push(format!("Code host: {} (`{host}`)", forge.name.trim()));
            lines.push(format!("\u{26a0} Git credentials for `{}` will be sent to `{host}`.", forge.auth.trim()));
        }
        lines.push(
            "\u{26a0} Code host plugins decide which PR comments are trusted to wake agents in PR Watch.".to_owned(),
        );
    }
    if !m.openers.is_empty() {
        let cmd_openers: Vec<String> = m
            .openers
            .iter()
            .filter(|o| !o.command.is_empty())
            .map(|o| format!("`{}` (`{}`)", o.id, o.command.join(" ")))
            .collect();
        if !cmd_openers.is_empty() {
            lines.push(format!(
                "\u{26a0} Desktop command openers (run unsandboxed on host): {}",
                cmd_openers.join(", ")
            ));
        }
    }
    if let Some(prev) = existing {
        if prev.tier != m.tier {
            lines.push(format!("\u{26a0} Tier change: `{:?}` \u{2192} `{:?}`", prev.tier, m.tier));
        }
        let added_caps: Vec<&str> = m.inject.iter().filter(|c| !prev.inject.contains(c)).map(String::as_str).collect();
        if !added_caps.is_empty() {
            lines.push(format!("\u{26a0} Newly requested capabilities: {}", added_caps.join(", ")));
        }
        let added_ic: Vec<&str> =
            m.interceptors.iter().filter(|ic| !prev.interceptors.contains(ic)).map(String::as_str).collect();
        if !added_ic.is_empty() {
            lines.push(format!("\u{26a0} Newly added interceptors: {}", added_ic.join(", ")));
        }
        let added_skills: Vec<&str> = m
            .resolved_skills
            .iter()
            .filter(|s| !prev.skills.iter().any(|old| old == &s.name))
            .map(|s| s.name.as_str())
            .collect();
        if !added_skills.is_empty() {
            lines.push(format!("\u{26a0} Newly added bundled skills: {}", added_skills.join(", ")));
        }
        for action in &m.actions {
            match prev.actions.iter().find(|old| old.id == action.id) {
                None => {
                    let given = PluginManifest::describe_action_targets(&action.on);
                    lines.push(format!(
                        "\u{26a0} Newly added action `{}` (`{}`): given {given}.",
                        action.label.trim(),
                        action.id
                    ));
                }
                Some(old) => {
                    let added_on: Vec<_> = action.on.iter().copied().filter(|t| !old.on.contains(t)).collect();
                    if !added_on.is_empty() {
                        let given = PluginManifest::describe_action_targets(&added_on);
                        lines.push(format!(
                            "\u{26a0} Action `{}` (`{}`) is now also given {given}.",
                            action.label.trim(),
                            action.id
                        ));
                    }
                }
            }
        }
        // One that had no program reached no server.
        let prev_network = match prev.tier {
            PluginTier::Declarative => Some(NetworkPermission::Blocked),
            _ => prev.network.as_ref().and_then(NetworkPermission::from_proto_access),
        };
        if !is_remote_mcp
            && m.tier != PluginTier::Declarative
            && let Some(prev_net) = prev_network
        {
            let diff = NetworkPermission::diff(&prev_net, &prev.config_schema, &m.permissions.network, &m.config);
            for warning in diff.warnings(&m.config) {
                lines.push(format!("\u{26a0} {warning}"));
            }
        }
        for wh in &m.webhooks {
            match prev.webhooks.iter().find(|old| old.id == wh.id) {
                None => {
                    let note = if matches!(wh.verify, WebhookVerify::Plugin) {
                        "only the plugin checks the signature"
                    } else {
                        "can be started from the internet"
                    };
                    lines.push(format!("\u{26a0} Adds webhook `{}` ({note}).", wh.display_label()));
                }
                Some(old)
                    if old.verify == icebow_proto::PluginWebhookVerifyKind::HmacSha256
                        && matches!(wh.verify, WebhookVerify::Plugin) =>
                {
                    lines.push(format!(
                        "\u{26a0} Weakens webhook `{}`: Icebow no longer checks its signature before starting the plugin.",
                        wh.display_label()
                    ));
                }
                Some(_) => {}
            }
        }
    }
    if staged.has_stored_secrets && !m.permissions.secrets.is_empty() {
        lines.push(
            "\u{26a0} Stored Keychain/vault secrets already exist for this plugin ID and will be readable by this code."
                .to_owned(),
        );
    }
    lines.push(format!("Files ({}): {}", staged.file_names.len(), staged.file_names.join(", ")));
    if m.tier != PluginTier::Declarative {
        lines.push("\u{26a0} Installs an executable host plugin under `icebowd`.".to_owned());
    }
    let verb = if is_update { "Update" } else { "Install" };
    let details = if staged.file_details.is_empty() {
        vec![RequestDetail { label: "icebow-plugin.json".into(), text: staged.manifest_raw.clone() }]
    } else {
        staged.file_details.clone()
    };
    Request {
        id,
        title: format!("{verb} plugin `{}`?", m.id),
        what: Some(lines.join("\n")),
        choices: vec![
            Choice { id: "allow".into(), name: format!("{verb} {}", m.name), kind: ChoiceKind::AllowOnce },
            Choice { id: "reject".into(), name: "Decline".into(), kind: ChoiceKind::RejectOnce },
        ],
        plan: None,
        questions: Vec::new(),
        details,
        errand: None,
        url: None,
    }
}

pub(crate) fn build_plugin_delete_request(existing: &PluginSummary, summary: &str) -> Request {
    let id = format!("plugin-prop-{}", PROPOSAL_SEQ.fetch_add(1, Ordering::Relaxed));
    let mut lines = Vec::new();
    if !summary.trim().is_empty() {
        lines.push(summary.trim().to_owned());
    }
    lines.push(format!("Removes `{}` ({}) v{} from this host.", existing.id, existing.name, existing.version));
    Request {
        id,
        title: format!("Remove plugin `{}`?", existing.id),
        what: Some(lines.join("\n")),
        choices: vec![
            Choice { id: "allow".into(), name: format!("Remove {}", existing.name), kind: ChoiceKind::RejectOnce },
            Choice { id: "reject".into(), name: "Keep".into(), kind: ChoiceKind::AllowOnce },
        ],
        plan: None,
        questions: Vec::new(),
        details: Vec::new(),
        errand: None,
        url: None,
    }
}

impl PluginManager {
    pub(crate) async fn add_mcp_plugin(
        &self,
        id: &str,
        name: Option<&str>,
        spec: McpSpec<'_>,
    ) -> Result<PluginSummary> {
        let manifest_text = synthesize_mcp_manifest_json(id, name, spec)?;
        std::fs::create_dir_all(&self.plugins_root)?;
        let seq = INSTALL_SEQ.fetch_add(1, Ordering::Relaxed);
        let staging = self.plugins_root.join(format!(".mcp-stage-{id}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&staging);
        std::fs::create_dir_all(&staging)?;
        std::fs::write(staging.join(MANIFEST_FILE), manifest_text)?;
        let res = self.install_from_dir_with_source(&staging, PluginSource::Mcp, false).await;
        let _ = std::fs::remove_dir_all(&staging);
        res
    }

    pub(crate) fn stage_proposal(
        &self,
        proposal: &PluginProposal,
        session_folders: &[PathBuf],
    ) -> Result<StagedPluginProposal> {
        let has_stored_secrets = self.has_plugin_secrets(proposal.id.trim());
        stage_plugin_proposal(proposal, session_folders, &self.plugins_root, has_stored_secrets)
    }

    pub(crate) async fn apply_staged_proposal(&self, staged: StagedPluginProposal) -> Result<PluginSummary> {
        let source = staged.manifest.update.as_ref().and_then(|u| u.to_source()).unwrap_or(PluginSource::Custom);
        self.install_from_dir_with_source(&staged.dir, source, false).await
    }

    pub(crate) fn record_provider_quota(&self, plugin: &str, agent_id: &str, quota: AgentQuota) -> Result<()> {
        let slot = self.get_slot(plugin)?;
        let clean_agent = agent_id.trim();
        if !slot.manifest.providers.iter().any(|p| p.id == clean_agent) {
            bail!(
                "Plugin `{plugin}` cannot report quota for `{clean_agent}`; only providers declared in its own `manifest.providers` are allowed."
            );
        }
        self.quotas.report(plugin, clean_agent, quota);
        Ok(())
    }

    pub(crate) fn provider_entries(&self, disabled_agents: &HashSet<String>) -> Vec<PluginProviderEntry> {
        let slots: Vec<Arc<PluginSlot>> = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|s| s.enabled && !s.manifest.providers.is_empty())
            .cloned()
            .collect();
        let mut out = Vec::new();
        for slot in slots {
            for prov in &slot.manifest.providers {
                let quota = self.quotas.get_for_plugin(&slot.manifest.id, &prov.id);
                let is_disabled = disabled_agents.contains(&prov.id);
                out.push(build_provider_entry(
                    &slot.dir,
                    &slot.manifest.id,
                    &slot.manifest.name,
                    prov,
                    &self.secrets,
                    quota,
                    is_disabled,
                ));
            }
        }
        out
    }

    pub(crate) fn openers(&self, local_screen: bool) -> Vec<Opener> {
        let slots: Vec<Arc<PluginSlot>> = self
            .slots
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .filter(|s| s.enabled && !s.manifest.openers.is_empty())
            .cloned()
            .collect();
        let mut out = Vec::new();
        for slot in slots {
            for op in &slot.manifest.openers {
                if let Some(entry) = opener_entry(&slot.manifest.id, op, local_screen) {
                    out.push(entry);
                }
            }
        }
        out
    }

    pub(crate) fn open_in(&self, opener_raw: &str, local_screen: bool, target: PluginOpenTarget<'_>) -> Result<bool> {
        let Some((plugin_id, opener_id)) = parse_plugin_opener_id(opener_raw) else {
            return Ok(false);
        };
        let slot = self.get_slot(plugin_id)?;
        if !slot.enabled {
            bail!("Plugin `{plugin_id}` is disabled.");
        }
        let opener = slot
            .manifest
            .openers
            .iter()
            .find(|o| o.id == opener_id)
            .ok_or_else(|| anyhow!("Plugin `{plugin_id}` has no opener `{opener_id}`."))?;
        if let Some(canvas_slug) = &opener.canvas {
            let patch_state =
                build_canvas_opener_state(target.session, target.worktree, target.changed_files, target.patch_text);
            let existing = self.bridge.canvas_read(&CanvasScope::Host, plugin_id, canvas_slug, true);
            match existing {
                Ok(cur) => {
                    let mut merged_state = cur.get("state").cloned().unwrap_or_else(|| json!({}));
                    icebow_proto::merge_json_state(&mut merged_state, patch_state);
                    let html = cur["html"].as_str().unwrap_or_default().to_owned();
                    let title = cur["title"].as_str().unwrap_or(opener.name.as_str()).to_owned();
                    let _ = self.bridge.canvas_open(CanvasUpsert {
                        scope: &CanvasScope::Host,
                        producer: plugin_id,
                        id: canvas_slug,
                        title: &title,
                        html: &html,
                        state: &merged_state,
                        focus: CanvasFocus::Auto,
                        display: CanvasDisplay::Stage,
                        height: None,
                        mcp_app: None,
                    })?;
                }
                Err(_) => {
                    let seed = slot
                        .manifest
                        .seed_canvases(&slot.dir)?
                        .into_iter()
                        .find(|c| &c.id == canvas_slug)
                        .ok_or_else(|| anyhow!("Canvas `{canvas_slug}` not found in plugin `{plugin_id}`."))?;
                    let mut merged_state = seed.state;
                    icebow_proto::merge_json_state(&mut merged_state, patch_state);
                    let _ = self.bridge.canvas_open(CanvasUpsert {
                        scope: &CanvasScope::Host,
                        producer: plugin_id,
                        id: canvas_slug,
                        title: &seed.title,
                        html: &seed.html,
                        state: &merged_state,
                        focus: CanvasFocus::Auto,
                        display: CanvasDisplay::Stage,
                        height: None,
                        mcp_app: None,
                    })?;
                }
            }
            return Ok(true);
        }
        if !local_screen {
            bail!("Desktop command openers run on the host computer's own screen.");
        }
        execute_command_opener(&slot.dir, &opener.command, target.worktree, target.landings)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use icebow_proto::{PluginConfigServer, PluginNetworkAccess};

    use super::*;

    fn stage_inline(dir: &Path, manifest: Value) -> StagedPluginProposal {
        std::fs::create_dir_all(dir).unwrap();
        let raw = serde_json::to_string_pretty(&manifest).unwrap();
        std::fs::write(dir.join(MANIFEST_FILE), &raw).unwrap();
        let parsed = PluginManifest::load(dir).unwrap();
        StagedPluginProposal {
            dir: dir.to_path_buf(),
            cleanup_dir: None,
            manifest: parsed,
            file_names: vec![MANIFEST_FILE.into()],
            manifest_raw: raw,
            file_details: Vec::new(),
            has_stored_secrets: false,
        }
    }

    #[test]
    fn approval_card_names_servers_warns_plainly_for_any_server_and_diffs_updates() {
        let tmp = std::env::temp_dir().join(format!("icebow-ext-net-approval-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);

        let named_staged = stage_inline(
            &tmp.join("named"),
            json!({
                "id": "demo-net",
                "name": "Demo Net",
                "version": "0.1.0",
                "tier": "subprocess",
                "runtime": { "command": ["node", "server.mjs"] },
                "inject": ["speech"],
                "permissions": { "network": ["api.example.com", "config:server_url"] },
                "config": [{ "key": "server_url", "label": "Server URL", "kind": "string", "default_value": "https://starter.example" }],
                "recognizers": [{ "id": "rec", "name": "Rec" }]
            }),
        );
        let named_req = build_plugin_save_request(&named_staged, None, "");
        let named_what = named_req.what.unwrap();
        assert!(named_what.contains("named servers only"), "{named_what}");
        assert!(named_what.contains("api.example.com"), "{named_what}");
        assert!(
            named_what.contains("server in setting `server_url` (Server URL, defaults to `starter.example`)"),
            "{named_what}"
        );
        assert!(!named_what.contains("Can reach any server"), "{named_what}");
        assert!(
            named_what.contains("It can send that only to:") && named_what.contains("starter.example"),
            "{named_what}"
        );

        let any_staged = stage_inline(
            &tmp.join("any"),
            json!({
                "id": "demo-net",
                "name": "Demo Net",
                "version": "0.2.0",
                "tier": "subprocess",
                "runtime": { "command": ["node", "server.mjs"] },
                "permissions": { "network": ["*"] }
            }),
        );
        let any_req = build_plugin_save_request(&any_staged, None, "");
        let any_what = any_req.what.unwrap();
        assert!(any_what.contains("network=any server (unrestricted)"), "{any_what}");
        assert!(any_what.contains("Can reach any server on the internet or local network."), "{any_what}");

        let prev: PluginSummary = serde_json::from_value(json!({
            "id": "demo-net",
            "name": "Demo Net",
            "version": "0.1.0",
            "tier": "subprocess",
            "enabled": true,
            "config_schema": [{ "key": "server_url", "label": "Server URL", "kind": "string", "default_value": "https://starter.example" }],
            "network": PluginNetworkAccess::Servers {
                servers: vec!["api.example.com".into()],
                config_servers: vec![PluginConfigServer {
                    key: "server_url".into(),
                    label: "Server URL".into(),
                    server: "starter.example".into(),
                }],
            }
        }))
        .unwrap();

        let widen_req = build_plugin_save_request(&any_staged, Some(&prev), "");
        assert!(
            widen_req.what.unwrap().contains("Requests unrestricted network access (can reach any server)."),
            "updating from named servers to any server must warn plainly"
        );
        // One without a program reached no server, whatever it asked for.
        let inert = PluginSummary { tier: PluginTier::Declarative, network: None, ..prev.clone() };
        let starts_req = build_plugin_save_request(&any_staged, Some(&inert), "");
        assert!(starts_req.what.unwrap().contains("Requests unrestricted network access (can reach any server)."));

        let added_staged = stage_inline(
            &tmp.join("added"),
            json!({
                "id": "demo-net",
                "name": "Demo Net",
                "version": "0.2.0",
                "tier": "subprocess",
                "runtime": { "command": ["node", "server.mjs"] },
                "permissions": { "network": ["api.example.com", "extra.example.com", "config:server_url"] },
                "config": [{ "key": "server_url", "label": "Server URL", "kind": "string", "default_value": "https://moved.example" }]
            }),
        );
        let added_what = build_plugin_save_request(&added_staged, Some(&prev), "").what.unwrap();
        assert!(added_what.contains("Adds network access to `extra.example.com`."), "{added_what}");
        assert!(
            added_what.contains("Changes default server for setting `server_url` (Server URL) to `moved.example`."),
            "{added_what}"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
