//! `@role` sidecar specifications, hooks, proposals, templates, and cross-device `SharedConfig` sync.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Permission level enforced for a role sidecar session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleAccess {
    /// Deterministic read-only mode: file reads, search, and read-only git commands are allowed;
    /// edits, file writes, and mutating commands are denied.
    #[default]
    ReadOnly,
    /// Full workspace permissions matching a normal session.
    Workspace,
}

impl RoleAccess {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Workspace => "workspace",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "read_only" | "read-only" | "readonly" | "ro" => Some(Self::ReadOnly),
            "workspace" | "rw" | "write" => Some(Self::Workspace),
            _ => None,
        }
    }
}

/// Curated context packed for a role sidecar when invoked from a parent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleContextMode {
    /// Parent's opening/latest goal plus current git status and diff.
    #[default]
    DiffAndGoal,
    /// Project/worktree folders and the user's prompt only (ideal for pre-start brainstorming).
    RepoOnly,
    /// Bounded recent transcript summary from the parent session.
    RecentSummary,
}

impl RoleContextMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DiffAndGoal => "diff_and_goal",
            Self::RepoOnly => "repo_only",
            Self::RecentSummary => "recent_summary",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "diff_and_goal" | "diff-and-goal" | "diff" => Some(Self::DiffAndGoal),
            "repo_only" | "repo-only" | "repo" => Some(Self::RepoOnly),
            "recent_summary" | "recent-summary" | "summary" => Some(Self::RecentSummary),
            _ => None,
        }
    }
}

/// What in a session may set a role going on its own: a turn that changed files, or a plan the
/// agent put forward. (`on_ci_fail` is kept for later and fires nothing yet.)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleHookEvent {
    AfterTurnWithChanges,
    OnPlanProposal,
    OnCiFail,
}

/// How a role hook reacts when its event fires.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleHookMode {
    #[default]
    Off,
    Offer,
    Auto,
}

impl RoleHookEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AfterTurnWithChanges => "after_turn_with_changes",
            Self::OnPlanProposal => "on_plan_proposal",
            Self::OnCiFail => "on_ci_fail",
        }
    }

    /// Reads an event as `altond role set --hook` writes it.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().replace('-', "_").as_str() {
            "after_turn_with_changes" | "after_turn" | "changes" => Some(Self::AfterTurnWithChanges),
            "on_plan_proposal" | "plan" => Some(Self::OnPlanProposal),
            "on_ci_fail" | "ci" => Some(Self::OnCiFail),
            _ => None,
        }
    }
}

impl RoleHookMode {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "off" => Some(Self::Off),
            "offer" => Some(Self::Offer),
            "auto" => Some(Self::Auto),
            _ => None,
        }
    }
}

/// When a role sets itself going: on `event`, offering a one-tap run or running at once.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleHook {
    pub event: RoleHookEvent,
    #[serde(default)]
    pub mode: RoleHookMode,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub min_changed_lines: u32,
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Persisted configuration for one `@role` stored in `<ALTON_HOME>/roles.json`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoleSpec {
    /// Human-readable name (e.g. `"Reviewer"`, `"Brainstormer"`).
    #[serde(default)]
    pub label: String,
    /// Built-in agent ID or Agent Profile ID (e.g. `"codex-acp"`). `None` guides the user to pick one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Optional model override for the pinned `agent` (choice `value` or display name).
    /// `None` follows the provider's default model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional reasoning/effort override for the pinned `agent` (choice `value` or display name).
    /// `None` follows the provider's default effort.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Permission boundary enforced by Alton's ACP guard.
    #[serde(default)]
    pub access: RoleAccess,
    /// Context automatically packed from the parent session when invoked.
    #[serde(default)]
    pub context_mode: RoleContextMode,
    /// Role-specific instructions appended to Alton's system prompt.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_prompt: String,
    /// Default prompt used when the user submits a bare `@role` with no extra text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_ask: String,
    /// Extra Alton MCP tool names hidden for this role.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    /// Optional lifecycle hook triggers (schema reserved in Phase 1; executed in Phase 1.5).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<RoleHook>,
}

/// Action requested by an agent proposing a `@role` configuration change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleConfigAction {
    Save,
    Delete,
}

/// How a `RoleConfigProposal` sets a role's provider when present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleAgentChoice {
    Auto,
    Agent(String),
}

/// How a `RoleConfigProposal` sets a role's optional model or effort override when present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleOptionChoice {
    Default,
    Value(String),
}

/// Proposed creation, partial update, or deletion of a `@role` in `<ALTON_HOME>/roles.json`,
/// gated by a one-tap confirmation card before persisting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleConfigProposal {
    pub action: RoleConfigAction,
    pub handle: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<RoleAgentChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<RoleOptionChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<RoleOptionChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub access: Option<RoleAccess>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_mode: Option<RoleContextMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_ask: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hooks: Option<Vec<RoleHook>>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
}

/// One resolved `@role` advertised to clients inside `HostSettings.roles`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoleOffer {
    pub handle: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// Resolved display name of `agent`, empty if unconfigured or unavailable.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_name: String,
    /// Optional model override (option choice `value` or display name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Resolved display name of `model`, empty when following provider default.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model_name: String,
    /// Optional reasoning/effort override (option choice `value` or display name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Resolved display name of `effort`, empty when following provider default.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub effort_name: String,
    /// Whether `agent` is configured, installed, and enabled on this host.
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub access: RoleAccess,
    #[serde(default)]
    pub context_mode: RoleContextMode,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub system_prompt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub default_ask: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<RoleHook>,
}

impl RoleSpec {
    /// How this role answers `event`: off unless a hook says otherwise.
    pub fn hook_mode(&self, event: RoleHookEvent) -> RoleHookMode {
        self.hooks.iter().find(|hook| hook.event == event).map_or(RoleHookMode::Off, |hook| hook.mode)
    }

    /// Sets how this role answers `event`, keeping the hook's other settings; off drops the hook.
    pub fn set_hook(&mut self, event: RoleHookEvent, mode: RoleHookMode) {
        match self.hooks.iter_mut().find(|hook| hook.event == event) {
            _ if mode == RoleHookMode::Off => self.hooks.retain(|hook| hook.event != event),
            Some(hook) => hook.mode = mode,
            None => self.hooks.push(RoleHook { event, mode, min_changed_lines: 0 }),
        }
    }

    /// Minimum changed lines required before `event` fires (0 means any change).
    pub fn hook_min_changed_lines(&self, event: RoleHookEvent) -> u32 {
        self.hooks.iter().find(|hook| hook.event == event).map_or(0, |hook| hook.min_changed_lines)
    }

    /// Updates `min_changed_lines` on an active hook for `event`.
    pub fn set_hook_min_changed_lines(&mut self, event: RoleHookEvent, lines: u32) {
        if let Some(hook) = self.hooks.iter_mut().find(|hook| hook.event == event) {
            hook.min_changed_lines = lines;
        }
    }
}

impl RoleOffer {
    pub fn to_spec(&self) -> RoleSpec {
        RoleSpec {
            label: self.label.clone(),
            agent: self.agent.clone(),
            model: self.model.clone(),
            effort: self.effort.clone(),
            access: self.access,
            context_mode: self.context_mode,
            system_prompt: self.system_prompt.clone(),
            default_ask: self.default_ask.clone(),
            disabled_tools: self.disabled_tools.clone(),
            hooks: self.hooks.clone(),
        }
    }
}

fn is_reserved_or_session_handle(handle: &str) -> bool {
    if matches!(handle, "all" | "here" | "main" | "auto" | "custom") {
        return true;
    }
    handle.strip_prefix('w').is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

/// Validates a `@role` handle: 1–32 lowercase ASCII chars starting with a letter, avoiding
/// session-id collisions (`w12`) and reserved handles.
pub fn valid_role_handle(handle: &str) -> bool {
    if handle.is_empty() || handle.len() > 32 {
        return false;
    }
    let bytes = handle.as_bytes();
    bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
        && !is_reserved_or_session_handle(handle)
}

fn make_role_template(
    handle: &str,
    label: &str,
    context_mode: RoleContextMode,
    system_prompt: &str,
    default_ask: &str,
    hooks: Vec<RoleHook>,
) -> (String, RoleSpec) {
    (
        handle.to_owned(),
        RoleSpec {
            label: label.to_owned(),
            agent: None,
            model: None,
            effort: None,
            access: RoleAccess::ReadOnly,
            context_mode,
            system_prompt: system_prompt.to_owned(),
            default_ask: default_ask.to_owned(),
            disabled_tools: Vec::new(),
            hooks,
        },
    )
}

/// Seed templates offered on first run and in Settings ("Restore defaults").
pub fn built_in_role_templates() -> Vec<(String, RoleSpec)> {
    vec![
        make_role_template(
            "reviewer",
            "Reviewer",
            RoleContextMode::DiffAndGoal,
            "You are an independent code reviewer inspecting changes in this workspace alongside \
             the main builder session. Stay read-only: never attempt to edit files or commit. \
             Focus on correctness bugs, race conditions, security or data-loss risks, edge cases, \
             and regressions. Group findings clearly by severity (Blockers, Suggestions, Nits) \
             with exact file paths and line numbers, and keep feedback concise and actionable.",
            "Review the current changes for bugs, edge cases, and regressions.",
            Vec::new(),
        ),
        make_role_template(
            "brainstormer",
            "Brainstormer",
            RoleContextMode::RepoOnly,
            "You are a collaborative design and architecture partner brainstorming alongside the \
             main session. Stay read-only: inspect the codebase to ground your ideas, never edit \
             files. Surface 2–3 concrete options with trade-offs, key risks, and open questions, \
             and end with a crisp, copy-ready recommendation the main session can implement.",
            "Brainstorm approaches, trade-offs, and open questions before implementation.",
            Vec::new(),
        ),
        make_role_template(
            "debugger",
            "Debugger",
            RoleContextMode::DiffAndGoal,
            "You are a read-only root-cause debugger investigating failing CI checks, test failures, \
             and regressions alongside the main builder session. Never attempt to edit files or run \
             mutating commands. Pinpoint the exact failing assertion or error, trace it to the \
             responsible code path with file paths and line numbers, and end with a concise fix \
             hypothesis the main session can apply.",
            "Diagnose the failing check or bug and identify the root cause.",
            vec![RoleHook { event: RoleHookEvent::OnCiFail, mode: RoleHookMode::Offer, min_changed_lines: 0 }],
        ),
    ]
}

/// Optional non-default role templates (currently empty now that `@debugger` is built-in).
pub fn optional_role_templates() -> Vec<(String, RoleSpec)> {
    Vec::new()
}

/// One synced `@role` entry with LWW timestamp and tombstone (`spec: None` = deleted).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoleSyncEntry {
    /// Milliseconds since Unix epoch when this handle was last edited or deleted.
    /// Built-in seeded defaults start at `0` so any real edit or deletion on another device wins.
    #[serde(default)]
    pub updated_ms: u64,
    /// `Some(spec)` when active, `None` when deleted (tombstone).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec: Option<RoleSpec>,
}

/// Synced LWW state of one changeable Alton instruction piece.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedPiece {
    /// Milliseconds since Unix epoch when this piece was last changed. `0` means untouched default.
    #[serde(default)]
    pub updated_ms: u64,
    /// The person's replacement words, or `None` when using Alton's words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yours: Option<String>,
    /// Alton's words at the time `yours` was written (used for `moved` detection).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// Synced LWW text value (used for the person's own global instructions).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SyncedText {
    /// Milliseconds since Unix epoch when this text was last changed. `0` means untouched default.
    #[serde(default)]
    pub updated_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

fn is_default_synced_text(v: &SyncedText) -> bool {
    v.updated_ms == 0 && v.text.is_empty()
}

/// Portable cross-device LWW sync snapshot for user settings (roles + instructions).
///
/// Merging two `SharedConfig` values is commutative, associative, and idempotent:
/// newer `updated_ms` wins per key, with a deterministic tie-breaker on equal timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SharedConfig {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub roles: BTreeMap<String, RoleSyncEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub instructions: BTreeMap<String, SyncedPiece>,
    #[serde(default, skip_serializing_if = "is_default_synced_text")]
    pub own_words: SyncedText,
}

fn lww_wins<T: Serialize + PartialEq>(current_ms: u64, current: &T, incoming_ms: u64, incoming: &T) -> bool {
    if current == incoming {
        return false;
    }
    match incoming_ms.cmp(&current_ms) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => {
            // Deterministic tie-breaker so convergence is commutative even on identical timestamps.
            let a = serde_json::to_string(current).unwrap_or_default();
            let b = serde_json::to_string(incoming).unwrap_or_default();
            b > a
        }
    }
}

fn is_active_role_entry(handle: &str, entry: &RoleSyncEntry) -> bool {
    valid_role_handle(handle) && (entry.updated_ms > 0 || entry.spec.is_some())
}

fn is_active_instruction_piece(id: &str, piece: &SyncedPiece) -> bool {
    !id.trim().is_empty() && (piece.updated_ms > 0 || piece.yours.is_some() || piece.off || piece.deleted)
}

impl SharedConfig {
    /// Clamps any future-skewed LWW timestamps to `max_ms` so a misconfigured device clock cannot
    /// permanently freeze future edits on other devices.
    pub fn clamp_timestamps(&mut self, max_ms: u64) {
        for entry in self.roles.values_mut() {
            entry.updated_ms = entry.updated_ms.min(max_ms);
        }
        for piece in self.instructions.values_mut() {
            piece.updated_ms = piece.updated_ms.min(max_ms);
        }
        self.own_words.updated_ms = self.own_words.updated_ms.min(max_ms);
    }

    fn prune_inert(&mut self) -> bool {
        let before_roles_len = self.roles.len();
        self.roles.retain(|h, e| is_active_role_entry(h, e));
        let before_inst_len = self.instructions.len();
        self.instructions.retain(|id, p| is_active_instruction_piece(id, p));
        self.roles.len() != before_roles_len || self.instructions.len() != before_inst_len
    }

    fn merge_roles(&mut self, incoming: &BTreeMap<String, RoleSyncEntry>) -> bool {
        let mut changed = false;
        for (raw_handle, incoming_entry) in incoming {
            let handle = raw_handle.trim().to_ascii_lowercase();
            if !valid_role_handle(&handle) {
                continue;
            }
            match self.roles.get(&handle) {
                None if incoming_entry.updated_ms > 0 || incoming_entry.spec.is_some() => {
                    self.roles.insert(handle, incoming_entry.clone());
                    changed = true;
                }
                Some(current) if lww_wins(current.updated_ms, current, incoming_entry.updated_ms, incoming_entry) => {
                    self.roles.insert(handle, incoming_entry.clone());
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    fn merge_instructions(&mut self, incoming: &BTreeMap<String, SyncedPiece>) -> bool {
        let mut changed = false;
        for (id, incoming_piece) in incoming {
            if id.trim().is_empty() {
                continue;
            }
            match self.instructions.get(id) {
                None if is_active_instruction_piece(id, incoming_piece) => {
                    self.instructions.insert(id.clone(), incoming_piece.clone());
                    changed = true;
                }
                Some(current) if lww_wins(current.updated_ms, current, incoming_piece.updated_ms, incoming_piece) => {
                    self.instructions.insert(id.clone(), incoming_piece.clone());
                    changed = true;
                }
                _ => {}
            }
        }
        changed
    }

    /// Merges `incoming` into `self` using per-entry LWW rules.
    /// Returns `true` if `self` changed.
    pub fn merge(&mut self, incoming: &SharedConfig) -> bool {
        let mut changed = self.prune_inert();
        changed |= self.merge_roles(&incoming.roles);
        changed |= self.merge_instructions(&incoming.instructions);
        if lww_wins(self.own_words.updated_ms, &self.own_words, incoming.own_words.updated_ms, &incoming.own_words) {
            self.own_words = incoming.own_words.clone();
            changed = true;
        }
        changed
    }
}

#[cfg(test)]
mod role_tests {
    use super::*;

    #[test]
    fn validates_role_handles_and_rejects_session_id_collisions() {
        assert!(valid_role_handle("reviewer"));
        assert!(valid_role_handle("brainstormer"));
        assert!(valid_role_handle("sec_audit-2"));
        assert!(!valid_role_handle(""));
        assert!(!valid_role_handle("Reviewer"));
        assert!(!valid_role_handle("1rev"));
        assert!(!valid_role_handle("w1"));
        assert!(!valid_role_handle("w420"));
        assert!(!valid_role_handle("main"));
        assert!(!valid_role_handle("all"));
        assert!(valid_role_handle("worker"));
    }

    #[test]
    fn built_in_templates_are_valid_and_read_only() {
        let templates = built_in_role_templates();
        assert_eq!(templates.len(), 3);
        assert!(templates.iter().any(|(h, _)| h == "debugger"));
        for (handle, spec) in templates.into_iter().chain(optional_role_templates()) {
            assert!(valid_role_handle(&handle));
            assert_eq!(spec.access, RoleAccess::ReadOnly);
            assert!(spec.agent.is_none());
            assert!(!spec.system_prompt.is_empty());
            assert!(!spec.default_ask.is_empty());
        }
    }

    #[test]
    fn shared_config_lww_merge_is_commutative_idempotent_and_handles_tombstones() {
        let rev_seed = RoleSpec { label: "Reviewer".into(), ..RoleSpec::default() };
        let rev_edited =
            RoleSpec { label: "Strict Reviewer".into(), agent: Some("codex-acp".into()), ..RoleSpec::default() };
        let sec = RoleSpec { label: "Security".into(), ..RoleSpec::default() };

        let mut mac = SharedConfig::default();
        mac.roles.insert("reviewer".into(), RoleSyncEntry { updated_ms: 2_000, spec: Some(rev_edited.clone()) });
        mac.roles.insert("brainstormer".into(), RoleSyncEntry { updated_ms: 3_000, spec: None }); // deleted on Mac
        mac.roles.insert("security".into(), RoleSyncEntry { updated_ms: 4_000, spec: Some(sec.clone()) });
        mac.instructions.insert(
            "tidying".into(),
            SyncedPiece {
                updated_ms: 2_500,
                yours: Some("Keep branches.".into()),
                from: "orig".into(),
                off: false,
                deleted: false,
            },
        );
        mac.own_words = SyncedText { updated_ms: 1_500, text: "Answer in French.".into() };

        let mut pc = SharedConfig::default();
        pc.roles.insert("reviewer".into(), RoleSyncEntry { updated_ms: 0, spec: Some(rev_seed.clone()) });
        pc.roles.insert("brainstormer".into(), RoleSyncEntry { updated_ms: 0, spec: Some(rev_seed) });
        pc.instructions.insert(
            "pictures".into(),
            SyncedPiece { updated_ms: 5_000, yours: None, from: String::new(), off: true, deleted: false },
        );
        pc.own_words = SyncedText { updated_ms: 2_000, text: String::new() }; // cleared later on PC

        let mut mac_then_pc = mac.clone();
        assert!(mac_then_pc.merge(&pc));
        assert!(!mac_then_pc.merge(&pc), "merge must be idempotent");

        let mut pc_then_mac = pc.clone();
        assert!(pc_then_mac.merge(&mac));
        assert!(!pc_then_mac.merge(&mac), "merge must be idempotent");

        assert_eq!(mac_then_pc, pc_then_mac, "merge must be commutative");
        assert_eq!(mac_then_pc.roles["reviewer"].spec.as_ref(), Some(&rev_edited));
        assert_eq!(mac_then_pc.roles["brainstormer"].spec, None, "deletion tombstone must beat seed");
        assert_eq!(mac_then_pc.roles["security"].spec.as_ref(), Some(&sec));
        assert_eq!(mac_then_pc.instructions["tidying"].yours.as_deref(), Some("Keep branches."));
        assert!(mac_then_pc.instructions["pictures"].off);
        assert_eq!(mac_then_pc.own_words.text, "", "later clearing of own_words must beat earlier text");
        assert_eq!(mac_then_pc.own_words.updated_ms, 2_000);

        // Restoring brainstormer later (t=6000) beats the earlier tombstone (t=3000).
        let mut restore = SharedConfig::default();
        restore.roles.insert("brainstormer".into(), RoleSyncEntry { updated_ms: 6_000, spec: Some(sec.clone()) });
        assert!(mac_then_pc.merge(&restore));
        assert_eq!(mac_then_pc.roles["brainstormer"].spec.as_ref(), Some(&sec));
    }
}
