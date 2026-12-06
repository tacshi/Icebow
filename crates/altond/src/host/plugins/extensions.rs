//! Phase 4 plugin extensions: custom ACP agent providers + `AgentQuota` store, custom file/diff
//! openers (`Call::OpenIn`), MCP manifest synthesis, and Creator Mode (`propose_plugin`) staging.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use alton_proto::{
    AgentOffer, AgentQuota, Choice, ChoiceKind, FileChangeKind, Opener, PluginProposal, PluginSummary, PluginTier,
    Request, RequestDetail, SessionId, valid_plugin_id,
};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::{
    intercept::is_safe_injected_env_key,
    manifest::{DeclaredOpener, DeclaredProvider, MANIFEST_FILE, PluginManifest, is_safe_relative},
    secrets::SecretVault,
    triggers::now_unix_ms,
};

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

/// Thread-safe store of live `AgentQuota` snapshots reported by plugins (`providers.report_quota`).
#[derive(Default)]
pub(super) struct ProviderQuotaStore {
    /// Maps `agent_id -> (reporting_plugin_id, AgentQuota)`.
    by_agent: Mutex<HashMap<String, (String, AgentQuota)>>,
}

impl ProviderQuotaStore {
    pub(super) fn report(&self, plugin_id: &str, agent_id: &str, quota: AgentQuota) {
        self.by_agent
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(agent_id.trim().to_owned(), (plugin_id.to_owned(), quota));
    }

    pub(super) fn clear_plugin(&self, plugin_id: &str) {
        self.by_agent.lock().unwrap_or_else(|p| p.into_inner()).retain(|_, (owner, _)| owner != plugin_id);
    }

    pub(super) fn get(&self, agent_id: &str) -> Option<AgentQuota> {
        self.by_agent.lock().unwrap_or_else(|p| p.into_inner()).get(agent_id).map(|(_, q)| q.clone())
    }
}

pub(super) fn build_provider_entry(
    plugin_id: &str,
    plugin_name: &str,
    prov: &DeclaredProvider,
    secrets: &SecretVault,
    quota: Option<AgentQuota>,
    disabled: bool,
) -> PluginProviderEntry {
    let mut env = BTreeMap::new();
    for (k, v) in &prov.env {
        if is_safe_injected_env_key(k) {
            env.insert(k.clone(), v.clone());
        }
    }
    let mut missing_secret = false;
    for (env_var, secret_key) in &prov.secret_env {
        if is_safe_injected_env_key(env_var) {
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
    PluginProviderEntry { offer, command: prov.command.clone(), env }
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

/// Launches a desktop command-template opener (`["zed", "{{file}}:{{line}}"]`) with discrete argv
/// arguments (never `sh -c`).
pub(super) fn execute_command_opener(
    command_tpl: &[String],
    worktree: &Path,
    landings: &[(PathBuf, Option<u32>)],
) -> Result<()> {
    let (program, args_tpl) = command_tpl.split_first().context("empty opener command")?;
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
            cmd.spawn().with_context(|| format!("could not launch opener `{program}`"))?;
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
            cmd.arg(worktree);
        }
        cmd.current_dir(worktree).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        cmd.spawn().with_context(|| format!("could not launch opener `{program}`"))?;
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

/// Synthesizes an `alton-plugin.json` manifest for `"tier": "mcp"` (`altond plugin add-mcp`).
pub(super) fn synthesize_mcp_manifest_json(
    id: &str,
    name: Option<&str>,
    command: &[String],
    env: &BTreeMap<String, String>,
    secret_env: &BTreeMap<String, String>,
) -> Result<String> {
    if !valid_plugin_id(id) {
        bail!("Invalid plugin id `{id}`.");
    }
    if command.is_empty() || command[0].trim().is_empty() {
        bail!("MCP server command cannot be empty.");
    }
    let display_name = name.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(id);
    let mut secret_keys: Vec<String> = secret_env.values().cloned().collect();
    secret_keys.sort();
    secret_keys.dedup();
    let secrets_decl: Vec<Value> = secret_keys
        .iter()
        .map(|k| json!({ "key": k, "label": k, "description": format!("Injected into MCP server `{id}` environment") }))
        .collect();
    let doc = json!({
        "id": id,
        "name": display_name,
        "version": "0.1.0",
        "description": format!("Bridged stdio MCP server (`{}`)", command.join(" ")),
        "tier": "mcp",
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
    });
    Ok(format!("{}\n", serde_json::to_string_pretty(&doc)?))
}

/// Validated temporary staging directory for Creator Mode (`propose_plugin`).
pub(crate) struct StagedPluginProposal {
    pub(super) dir: PathBuf,
    cleanup_dir: Option<PathBuf>,
    pub(super) manifest: PluginManifest,
    pub(super) file_names: Vec<String>,
    pub(super) manifest_raw: String,
}

impl Drop for StagedPluginProposal {
    fn drop(&mut self) {
        if let Some(dir) = self.cleanup_dir.take() {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
}

pub(super) fn stage_plugin_proposal(
    proposal: &PluginProposal,
    session_folders: &[PathBuf],
    plugins_root: &Path,
) -> Result<StagedPluginProposal> {
    let id = proposal.id.trim();
    if !valid_plugin_id(id) {
        bail!("Invalid plugin id `{id}`.");
    }
    match (&proposal.source_dir, proposal.files.is_empty()) {
        (Some(src_raw), true) => {
            let candidate = resolve_session_source_dir(src_raw, session_folders)?;
            let manifest = PluginManifest::load(&candidate)?;
            if manifest.id != id {
                bail!("Manifest `id` (`{}`) does not match proposal `id` (`{id}`).", manifest.id);
            }
            let manifest_raw = std::fs::read_to_string(candidate.join(MANIFEST_FILE)).unwrap_or_default();
            let mut file_names = collect_relative_files(&candidate, &candidate)?;
            file_names.sort();
            Ok(StagedPluginProposal { dir: candidate, cleanup_dir: None, manifest, file_names, manifest_raw })
        }
        (None, false) => {
            if proposal.files.len() > MAX_PROPOSAL_FILES {
                bail!("Plugin proposal exceeds {MAX_PROPOSAL_FILES} files.");
            }
            let total_bytes: usize = proposal.files.values().map(String::len).sum();
            if total_bytes > MAX_PROPOSAL_TOTAL_BYTES {
                bail!("Plugin proposal exceeds {} KB.", MAX_PROPOSAL_TOTAL_BYTES / 1024);
            }
            std::fs::create_dir_all(plugins_root)?;
            let seq = PROPOSAL_SEQ.fetch_add(1, Ordering::Relaxed);
            let temp_dir = plugins_root.join(format!(".proposal-{id}-{}-{seq}", std::process::id()));
            let _ = std::fs::remove_dir_all(&temp_dir);
            std::fs::create_dir_all(&temp_dir)?;
            let mut guard = StagedPluginProposal {
                dir: temp_dir.clone(),
                cleanup_dir: Some(temp_dir.clone()),
                manifest: PluginManifest {
                    id: id.to_owned(),
                    name: id.to_owned(),
                    version: "0.1.0".into(),
                    description: String::new(),
                    alton: String::new(),
                    tier: PluginTier::Declarative,
                    runtime: Default::default(),
                    inject: Vec::new(),
                    permissions: Default::default(),
                    strict: false,
                    hooks: Vec::new(),
                    interceptors: Vec::new(),
                    canvases: Vec::new(),
                    tools: Vec::new(),
                    commands: Vec::new(),
                    sources: Vec::new(),
                    config: Vec::new(),
                    secrets: Vec::new(),
                    schedules: Vec::new(),
                    openers: Vec::new(),
                    providers: Vec::new(),
                },
                file_names: Vec::new(),
                manifest_raw: String::new(),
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

fn collect_relative_files(root: &Path, cur: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(cur)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == ".git" || name == "target" || name == "node_modules" {
            continue;
        }
        let path = entry.path();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            out.extend(collect_relative_files(root, &path)?);
        } else if meta.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_string_lossy().into_owned());
        }
    }
    Ok(out)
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
        PluginTier::Subprocess => "Subprocess (`alton-plugin/1`)",
        PluginTier::Mcp => "MCP Bridge (stdio)",
    };
    let mut lines = Vec::new();
    if !summary.trim().is_empty() {
        lines.push(summary.trim().to_owned());
    }
    lines.push(format!("{} (`{}`) v{} \u{00b7} {tier_label}", m.name, m.id, m.version));
    if !m.runtime.command.is_empty() {
        lines.push(format!("Command: `{}`", m.runtime.command.join(" ")));
    }
    if !m.inject.is_empty() {
        lines.push(format!("Capabilities (`inject`): {}", m.inject.join(", ")));
    }
    let net = if m.permissions.network.is_empty() { "none".to_owned() } else { m.permissions.network.join(", ") };
    lines.push(format!("Sandbox permissions: network={net} \u{00b7} filesystem={}", m.permissions.filesystem));
    if !m.permissions.secrets.is_empty() {
        lines.push(format!("Secrets requested: {}", m.permissions.secrets.join(", ")));
    }
    lines.push(format!("Files ({}): {}", staged.file_names.len(), staged.file_names.join(", ")));
    if m.tier != PluginTier::Declarative {
        lines.push("\u{26a0} Installs an executable host plugin under `altond`.".to_owned());
    }
    let verb = if is_update { "Update" } else { "Install" };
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
        details: vec![RequestDetail { label: "alton-plugin.json".into(), text: staged.manifest_raw.clone() }],
        errand: None,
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
    }
}
