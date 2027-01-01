//! What a running plugin asks of `notices.post` and `notices.clear` (`"inject": ["notices"]`).
//!
//! Rate limits (3 per minute, 20 per hour) and the per-plugin Notices switch live on the host-wide
//! [`Notices`] store so restarting a plugin subprocess cannot reset its quota and toggling the
//! switch in Settings takes effect immediately without restarting the plugin.

#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use icebow_proto::{
    PluginNoticeCommand, SessionId,
    notice::{self, MAX_PLUGIN_NOTICE_BODY, MAX_PLUGIN_NOTICE_TITLE, Notice},
};
use serde_json::{Value, json};

use crate::host::shared::{Change, Shared};

const LIMIT_PER_MINUTE: usize = 3;
const LIMIT_PER_HOUR: usize = 20;
const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3_600);
const MAX_NOTICE_ID_CHARS: usize = 128;

#[derive(Default)]
struct PluginNoticeState {
    muted: bool,
    sent: VecDeque<Instant>,
}

/// Host-wide rate-limit, mute switch, and broadcast coordinator for plugin notices.
pub(in crate::host::plugins) struct Notices {
    shared: Arc<Shared>,
    entries: Mutex<HashMap<String, PluginNoticeState>>,
}

struct OutboundNotice {
    id: String,
    formatted: Notice,
    session: Option<SessionId>,
}

impl Notices {
    pub(in crate::host::plugins) fn new(shared: Arc<Shared>) -> Self {
        Self { shared, entries: Mutex::default() }
    }

    /// Sets whether `plugin` is allowed to post notices (called from host lifecycle/settings).
    pub(in crate::host::plugins) fn set_allowed(&self, plugin: &str, allowed: bool) {
        let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        guard.entry(plugin.to_owned()).or_default().muted = !allowed;
    }

    fn post_at(
        &self,
        plugin: &str,
        outbound: OutboundNotice,
        now: Instant,
        push: impl FnOnce(&str, &str, Notice, Option<SessionId>),
    ) -> Result<Value> {
        {
            let mut guard = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
            let state = guard.entry(plugin.to_owned()).or_default();
            if state.muted {
                return Ok(json!({
                    "shown": false,
                    "why": "Notices are turned off for this plugin in Settings.",
                }));
            }
            check_and_record_budget(plugin, &mut state.sent, now)?;
        }
        let OutboundNotice { id, formatted, session } = outbound;
        self.shared.tell(Change::PluginNotice(PluginNoticeCommand::Post {
            plugin: plugin.to_owned(),
            id: id.clone(),
            title: formatted.title.clone(),
            body: formatted.body.clone(),
            session: session.clone(),
        }));
        push(plugin, &id, formatted, session);
        Ok(json!({ "shown": true }))
    }

    fn clear(&self, plugin: &str, id: String) {
        self.shared.tell(Change::PluginNotice(PluginNoticeCommand::Clear { plugin: plugin.to_owned(), id }));
    }
}

/// Per-plugin handle for `notices.post` and `notices.clear`.
pub(in crate::host::plugins) struct PluginNotices {
    plugin: String,
    name: String,
    all: Arc<Notices>,
}

impl PluginNotices {
    pub(in crate::host::plugins) fn new(plugin: &str, name: &str, all: Arc<Notices>) -> Self {
        Self { plugin: plugin.to_owned(), name: name.to_owned(), all }
    }

    pub(super) fn answer(
        &self,
        method: &str,
        params: &Value,
        has_session: impl FnOnce(&SessionId) -> Result<bool>,
        push: impl FnOnce(&str, &str, Notice, Option<SessionId>),
    ) -> Result<Value> {
        self.answer_at(method, params, has_session, push, Instant::now())
    }

    pub(super) fn answer_at(
        &self,
        method: &str,
        params: &Value,
        has_session: impl FnOnce(&SessionId) -> Result<bool>,
        push: impl FnOnce(&str, &str, Notice, Option<SessionId>),
        now: Instant,
    ) -> Result<Value> {
        match method {
            "notices.post" => self.post(params, has_session, push, now),
            "notices.clear" => self.clear(params),
            _ => bail!("Unknown Icebow host method `{method}`."),
        }
    }

    fn post(
        &self,
        params: &Value,
        has_session: impl FnOnce(&SessionId) -> Result<bool>,
        push: impl FnOnce(&str, &str, Notice, Option<SessionId>),
        now: Instant,
    ) -> Result<Value> {
        let id = read_notice_id(params, "notices.post")?;
        let title = notice::straight_text(params["title"].as_str().context("`notices.post` requires `title`")?);
        if title.is_empty() {
            bail!("`notices.post` requires a non-empty `title`.");
        }
        if title.chars().any(char::is_control) {
            bail!("`notices.post` `title` cannot contain control characters or newlines.");
        }
        if title.chars().count() > MAX_PLUGIN_NOTICE_TITLE {
            bail!("`notices.post` `title` exceeds {MAX_PLUGIN_NOTICE_TITLE} characters.");
        }
        let body = match params.get("body") {
            None | Some(Value::Null) => "",
            Some(Value::String(s)) => s.trim(),
            Some(_) => bail!("`notices.post` `body` must be a string."),
        };
        if body.chars().any(|c| c.is_control() && c != '\n') {
            bail!("`notices.post` `body` cannot contain control characters.");
        }
        if body.chars().count() > MAX_PLUGIN_NOTICE_BODY {
            bail!("`notices.post` `body` exceeds {MAX_PLUGIN_NOTICE_BODY} characters.");
        }
        let session = match params.get("session") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    let sid = SessionId(trimmed.to_owned());
                    if !has_session(&sid)? {
                        bail!("Session not found.");
                    }
                    Some(sid)
                }
            }
            Some(_) => bail!("`notices.post` `session` must be a string."),
        };
        let formatted = notice::plugin_notice(&self.name, &title, body);
        self.all.post_at(&self.plugin, OutboundNotice { id, formatted, session }, now, push)
    }

    fn clear(&self, params: &Value) -> Result<Value> {
        let id = read_notice_id(params, "notices.clear")?;
        self.all.clear(&self.plugin, id);
        Ok(json!({ "ok": true }))
    }
}

fn check_and_record_budget(plugin: &str, log: &mut VecDeque<Instant>, now: Instant) -> Result<()> {
    while log.front().is_some_and(|&t| now.saturating_duration_since(t) >= HOUR) {
        log.pop_front();
    }
    let min_count = log.iter().filter(|&&t| now.saturating_duration_since(t) < MINUTE).count();
    let min_wait = if min_count >= LIMIT_PER_MINUTE {
        log.get(log.len() - LIMIT_PER_MINUTE).map(|&t| (t + MINUTE).saturating_duration_since(now))
    } else {
        None
    };
    let hour_wait = if log.len() >= LIMIT_PER_HOUR {
        log.get(log.len() - LIMIT_PER_HOUR).map(|&t| (t + HOUR).saturating_duration_since(now))
    } else {
        None
    };
    if let Some((limit_desc, wait)) = match (min_wait, hour_wait) {
        (Some(mw), Some(hw)) if hw >= mw => Some(("20 notices per hour", hw)),
        (Some(mw), _) => Some(("3 notices per minute", mw)),
        (None, Some(hw)) => Some(("20 notices per hour", hw)),
        (None, None) => None,
    } {
        bail!("Plugin `{plugin}` reached its limit of {limit_desc}. Try again in {}.", retry_after_words(wait));
    }
    log.push_back(now);
    Ok(())
}

fn read_notice_id(params: &Value, method: &str) -> Result<String> {
    let raw = params["id"].as_str().with_context(|| format!("`{method}` requires `id`"))?.trim();
    if raw.is_empty() || raw.chars().count() > MAX_NOTICE_ID_CHARS {
        bail!("`{method}` `id` must be 1..={MAX_NOTICE_ID_CHARS} characters.");
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        bail!("`{method}` `id` cannot contain whitespace or control characters.");
    }
    Ok(raw.to_owned())
}

fn retry_after_words(wait: Duration) -> String {
    let secs = wait.as_secs().saturating_add(u64::from(wait.subsec_nanos() > 0)).max(1);
    if secs < 60 {
        return format!("{secs} second{}", if secs == 1 { "" } else { "s" });
    }
    let mins = secs / 60;
    let rem = secs % 60;
    let min_word = if mins == 1 { "minute" } else { "minutes" };
    if rem == 0 {
        format!("{mins} {min_word}")
    } else {
        let sec_word = if rem == 1 { "second" } else { "seconds" };
        format!("{mins} {min_word} {rem} {sec_word}")
    }
}
