//! Session approval prompts, plans, and plugin hook interceptors.

mod approvals;
mod commands;
mod plugin_hooks;

pub(in crate::host::sessions) use commands::{Started, ToRun};

use serde_json::Value;

/// Who initiated a turn sent into a session, so automated/plugin wakes never masquerade as
/// direct user input (resetting CI-fix/team wake caps or erasing unsent drafts).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::host::sessions) enum TurnOrigin {
    User,
    Automated,
    Plugin { plugin: String, meta: Option<Value> },
}

impl TurnOrigin {
    pub(in crate::host::sessions) fn plugin(&self) -> Option<&str> {
        match self {
            Self::Plugin { plugin, .. } => Some(plugin.as_str()),
            Self::User | Self::Automated => None,
        }
    }

    pub(in crate::host::sessions) fn meta(&self) -> Option<&Value> {
        match self {
            Self::Plugin { meta, .. } => meta.as_ref(),
            Self::User | Self::Automated => None,
        }
    }

    pub(in crate::host::sessions) fn from_held(sent: &Value) -> Self {
        if let Some(plugin) = sent["origin_plugin"].as_str() {
            let meta = sent.get("origin_meta").filter(|v| v.is_object()).cloned();
            Self::Plugin { plugin: plugin.to_owned(), meta }
        } else if sent["automated"].as_bool() == Some(true) {
            Self::Automated
        } else {
            Self::User
        }
    }
}
