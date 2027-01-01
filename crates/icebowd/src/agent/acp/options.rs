//! Option selection, deferred tier-gated choices, and executor model-error diagnostics for an ACP
//! session.

use icebow_proto::AgentOption;
use serde_json::{Value, json};

use super::{CONFIG_TIMEOUT, Choosing, Runner, wire::Refused};
use crate::agent::{Did, shape};

/// Whether to ask the agent's session for `value`: one it offers and does not have yet, or any,
/// when it has not said what it offers, as an agent picking a session up again may not. If the
/// agent returned partial options that omitted the model option (e.g. a cold-start catalog fetch
/// timed out), still try applying a configured model rather than silently dropping it. When
/// `force` is set, re-send a valid offered choice even if `current` already matches.
pub(super) fn wanted(options: &[AgentOption], option: &str, value: &str, force: bool) -> bool {
    if options.is_empty() {
        return true;
    }
    match options.iter().find(|offered| offered.id == option) {
        Some(offered) => {
            (force || offered.current != value) && offered.choices.iter().any(|choice| choice.value == value)
        }
        None => shape::is_model_option(options, option),
    }
}

/// Model-binding failure emitted by an agent executor in assistant prose instead of a JSON-RPC error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ExecutorModelError {
    /// No plan/LLM model was bound to the session (as Antigravity can emit on a cold `session/new`).
    MissingPlanModel,
    /// The session's bound model key vanished from the agent process's in-memory model catalog
    /// (e.g. after a periodic `fetchAvailableModels` refresh returned an empty/degraded catalog).
    UnknownModelKey,
}

/// Detects an agent executor error reporting a missing plan model or an unknown model key, while
/// ignoring ordinary assistant prose that merely quotes or discusses the error string.
pub(super) fn detect_executor_model_error(message: &str) -> Option<ExecutorModelError> {
    let trimmed = message.trim();
    let body = trimmed.strip_prefix('\u{26a0}').unwrap_or(trimmed).trim();
    let lower = body.to_ascii_lowercase();
    if lower.starts_with("failed to construct executor: plan model not specified")
        || lower.starts_with("plan model not specified; you must specify a valid model")
    {
        return Some(ExecutorModelError::MissingPlanModel);
    }
    let unknown_model_prefix = lower.starts_with("failed to construct executor: unknown model key ")
        || lower.starts_with("agent executor error: generating and executing: unknown model key ")
        || lower.starts_with("agent executor error: unknown model key ")
        || lower.starts_with("generating and executing: unknown model key ")
        || lower.starts_with("unknown model key ");
    if unknown_model_prefix && (lower.ends_with(": model not found") || lower.ends_with(": model not found.")) {
        return Some(ExecutorModelError::UnknownModelKey);
    }
    None
}

fn has_model_options(options: &[AgentOption]) -> bool {
    options.iter().any(|option| shape::is_model_option(options, &option.id) && !option.choices.is_empty())
}

/// Formats a persistent executor model failure with the most specific available cause (backend
/// region/network/auth error from the agent log or stderr, empty model catalog, or model selection
/// refusal) so the person knows what to fix instead of seeing only the raw executor line.
pub(super) fn describe_executor_model_error(
    kind: ExecutorModelError,
    raw_detail: &str,
    is_antigravity: bool,
    has_models: bool,
    backend_error: Option<&str>,
    model_refusal: Option<&str>,
) -> String {
    let agent = if is_antigravity { "agy" } else { "The agent" };
    if let Some(cause) = backend_error.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = cause.to_ascii_lowercase();
        let summary = if lower.contains("location is not supported")
            || lower.contains("not available in your country")
            || lower.contains("not available in your region")
            || lower.contains("unsupported region")
            || lower.contains("unsupported country")
            || lower.contains("country or region")
            || lower.contains("ineligible")
        {
            format!(
                "{agent} is unavailable in your current network region ({cause}). \
                 Check your VPN or proxy region and try again."
            )
        } else if lower.contains("dial tcp")
            || lower.contains("connection refused")
            || lower.contains("connection reset")
            || lower.contains("i/o timeout")
            || lower.contains("timed out")
            || lower.contains("deadline exceeded")
            || lower.contains("no such host")
            || lower.contains("tls")
            || lower.contains("handshake")
            || lower.contains("proxyconnect")
            || lower.contains("network is unreachable")
            || lower.contains("lookup ")
            || lower.contains("eof")
        {
            format!(
                "{agent} could not reach its backend to load models ({cause}). \
                 Check your network, proxy, or VPN and try again."
            )
        } else if lower.contains("not logged in")
            || lower.contains("unauthenticated")
            || lower.contains("code 401")
            || lower.contains("invalid_grant")
        {
            format!(
                "{agent} could not authenticate to load models ({cause}). \
                 Sign in again in Settings \u{2192} Agents and try again."
            )
        } else {
            format!(
                "{agent} could not load its model catalog ({cause}). \
                 Check your network, proxy/VPN region, or account and try again."
            )
        };
        return format!("{summary} ({raw_detail})");
    }
    if !has_models {
        return format!(
            "{agent} loaded no available models for this session \u{2014} check your network, \
             proxy/VPN region, or account eligibility and try again. ({raw_detail})"
        );
    }
    if let Some(refusal) = model_refusal.map(str::trim).filter(|s| !s.is_empty()) {
        return format!(
            "{agent} rejected the selected model ({refusal}). Pick another model and try again. ({raw_detail})"
        );
    }
    match kind {
        ExecutorModelError::MissingPlanModel => format!(
            "{agent} could not start with the selected model ({raw_detail}). \
             Try choosing a model again or starting a new session."
        ),
        ExecutorModelError::UnknownModelKey => format!(
            "{agent}'s model catalog no longer recognizes the selected model ({raw_detail}). \
             Pick another model or try again in a few minutes."
        ),
    }
}

/// Each option whose value `now` differs from the one known `before`, with its new value.
pub(super) fn switched(before: &[AgentOption], now: &[AgentOption]) -> Vec<(String, String)> {
    let changed = |option: &&AgentOption| before.iter().any(|was| was.id == option.id && was.current != option.current);
    now.iter()
        .filter(changed)
        .filter(|option| !option.current.is_empty())
        .map(|option| (option.id.clone(), option.current.clone()))
        .collect()
}

impl<F: Fn(u64, Did)> Runner<F> {
    pub(super) fn fallback_model_option(&self) -> Option<(String, String)> {
        let opt = self.options.iter().find(|option| shape::is_model_option(&self.options, &option.id))?;
        let value = (!opt.current.is_empty())
            .then(|| opt.current.clone())
            .or_else(|| opt.choices.first().map(|choice| choice.value.clone()))?;
        Some((opt.id.clone(), value))
    }

    pub(super) fn executor_runtime_error_message(&self, err: &icebow_proto::session_error::AgentError) -> String {
        let is_antigravity = self.session.as_ref().is_some_and(|session| session.wire.dialect().confirm_model_on_open);
        err.summary_for(is_antigravity.then_some("agy"))
    }

    pub(super) fn executor_model_error_message(&self, kind: ExecutorModelError, raw_detail: &str) -> String {
        let is_antigravity = self.session.as_ref().is_some_and(|session| session.wire.dialect().confirm_model_on_open);
        let backend_error = self
            .session
            .as_ref()
            .and_then(|session| session.wire.model_catalog_error().or_else(|| session.wire.stderr_hint()));
        describe_executor_model_error(
            kind,
            raw_detail,
            is_antigravity,
            has_model_options(&self.options),
            backend_error.as_deref(),
            self.last_model_error.as_deref(),
        )
    }

    pub(super) fn defer_unoffered(&mut self, option: String, value: String) {
        if self.start.read_only && shape::is_mode_option(&self.options, &option) {
            return;
        }
        if self.options.iter().any(|offered| offered.id == option && offered.current == value) {
            return;
        }
        if let Some(existing) = self.deferred_chosen.iter_mut().find(|(id, _)| *id == option) {
            existing.1 = value;
        } else {
            self.deferred_chosen.push((option, value));
        }
    }

    pub(super) fn promote_deferred(&mut self) {
        if self.deferred_chosen.is_empty() {
            return;
        }
        let mut still_deferred = Vec::with_capacity(self.deferred_chosen.len());
        for (option, value) in std::mem::take(&mut self.deferred_chosen) {
            if self.start.read_only && shape::is_mode_option(&self.options, &option) {
                continue;
            }
            if wanted(&self.options, &option, &value, false) {
                if !self.chosen.iter().any(|(id, _)| *id == option) {
                    self.chosen.push_back((option, value));
                }
            } else if !self.options.iter().any(|offered| offered.id == option && offered.current == value) {
                still_deferred.push((option, value));
            }
        }
        self.deferred_chosen = still_deferred;
    }

    pub(super) fn is_option_pending(&self, option: &str) -> bool {
        self.is_stopping()
            || self.choosing.is_some()
            || self.chosen.iter().any(|(id, _)| id == option)
            || self.deferred_chosen.iter().any(|(id, _)| id == option)
    }

    pub(super) fn record_agent_switch(&mut self, option: &str, value: &str) {
        self.deferred_chosen.retain(|(id, _)| id != option);
        if let Some(existing) = self.last_chosen.iter_mut().find(|(id, _)| id == option) {
            existing.1 = value.to_owned();
        } else {
            self.last_chosen.push((option.to_owned(), value.to_owned()));
        }
    }

    /// Queues the agent's preferred workspace mode (from `last_chosen`, else leaving a strict
    /// `read-only` CLI mode such as Codex's) after `start.read_only` flips to `false`.
    pub(super) fn restore_workspace_mode(&mut self) {
        let preferred = self.last_chosen.iter().find_map(|(id, value)| {
            if !shape::is_mode_option(&self.options, id) {
                return None;
            }
            let flat = value.to_lowercase().replace(['-', '_', ' '], "");
            (flat != "readonly").then(|| (id.clone(), value.clone()))
        });
        let target = preferred.or_else(|| shape::workspace_mode(&self.options));
        if let Some((mode_id, value)) = target {
            if self.choosing.as_ref().is_some_and(|c| c.option == mode_id && c.value == value) {
                return;
            }
            self.chosen.retain(|(id, _)| id != &mode_id && !shape::is_mode_option(&self.options, id));
            self.chosen.push_front((mode_id, value));
        }
    }

    /// Asks the agent's session for the next of what was chosen that it does not have yet. It is
    /// not waited for, so a choice reaches the agent while it works, as a model chosen in Claude
    /// Code answers from its next request on; a turn begins once what was chosen is set. Defers
    /// while `session/cancel` is unwinding so new choices never race an in-flight stop.
    pub(super) async fn choose(&mut self) {
        if self.choosing.is_some() || self.session.is_none() || self.is_stopping() {
            return;
        }
        if self.confirm_model {
            if let Some(pos) = self.chosen.iter().position(|(option, _)| shape::is_model_option(&self.options, option))
            {
                if pos > 0
                    && let Some(model) = self.chosen.remove(pos)
                {
                    self.chosen.push_front(model);
                }
            } else if let Some(model) = self.fallback_model_option() {
                self.chosen.push_front(model);
            } else {
                self.confirm_model = false;
            }
        }
        if self.start.read_only {
            self.deferred_chosen.retain(|(option, _)| !shape::is_mode_option(&self.options, option));
            if let Some((mode, asks)) = shape::asking_mode(&self.options).filter(|_| self.acts_unasked.is_none()) {
                // A read-only role stays in a mode where the agent asks before it edits or runs
                // anything, whatever was chosen for it, so every such step meets the read-only gate.
                self.chosen.retain(|(option, _)| *option != mode && !shape::is_mode_option(&self.options, option));
                self.chosen.push_front((mode, asks));
            } else {
                self.chosen.retain(|(option, _)| !shape::is_mode_option(&self.options, option));
            }
        }
        while let Some((option, value)) = self.chosen.pop_front() {
            let force = self.confirm_model && shape::is_model_option(&self.options, &option);
            if force {
                self.confirm_model = false;
            }
            if !wanted(&self.options, &option, &value, force) {
                self.defer_unoffered(option, value);
                continue;
            }
            let Some(session) = self.session.as_mut() else { return };
            let asked = if self.legacy_modes && shape::is_mode_option(&self.options, &option) {
                let mode = json!({ "sessionId": session.id, "modeId": value });
                session.wire.request("session/set_mode", mode)
            } else if self.legacy_models && shape::is_model_option(&self.options, &option) {
                session.wire.set_legacy_model(&session.id, &value)
            } else {
                session.wire.set_option(&session.id, &option, &value)
            };
            if let Ok(asked) = asked {
                self.choosing =
                    Some(Choosing { asked, option, value, deadline: tokio::time::Instant::now() + CONFIG_TIMEOUT });
            }
            return;
        }
    }

    pub(super) async fn chose(&mut self, choosing: Choosing, result: Result<Value, Refused>) {
        let setting_model = shape::is_model_option(&self.options, &choosing.option);
        match result {
            Ok(now) => {
                if setting_model {
                    self.last_model_error = None;
                }
                match shape::options(&now) {
                    said if said.is_empty() => {
                        let mut options = std::mem::take(&mut self.options);
                        for option in options.iter_mut() {
                            if option.id == choosing.option {
                                option.current = choosing.value.clone();
                            } else if setting_model
                                && option.kind() == Some(icebow_proto::OptionKind::Effort)
                                && self.chosen.iter().any(|(id, _)| id == &option.id)
                            {
                                option.current.clear();
                            }
                        }
                        self.offered(options);
                    }
                    said => self.offered(said),
                }
                (self.did)(self.last, Did::Offers(self.options.clone()));
                self.promote_deferred();
            }
            Err(refused) => {
                self.did_not_choose(&choosing.option, &refused.said);
                if setting_model {
                    self.last_model_error = Some(refused.said);
                }
            }
        }
        self.choose().await;
    }

    /// Its session goes on as it was, for `why`. A read-only role whose agent will not ask before it acts
    /// is told of no turn, and not asked over and over.
    pub(super) fn did_not_choose(&mut self, option: &str, why: &str) {
        if self.start.read_only && shape::is_mode_option(&self.options, option) {
            self.acts_unasked = Some(why.to_owned());
        }
    }

    /// Why nothing may be said to the agent of a read-only role, when it would not ask before it acts.
    pub(super) fn would_act_unasked(&mut self) -> Option<String> {
        let why = self.acts_unasked.take()?;
        Some(format!("This role is read-only, and its agent would not ask before it acts: {why}"))
    }
}
