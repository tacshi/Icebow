//! How what an agent tells in a way of its own comes to be heard in the words the rest of Icebow knows:
//! ACP v1's for calls, and ACP v2's for subagents.

mod grok;
mod kimi;
mod opencode;
mod qwen;
mod told;
mod v2;

use std::path::Path;

use serde_json::Value;

pub(super) use self::told::{Told, words};
use super::now_ms;
use crate::agent::{
    Start,
    dialect::{Dialect, SubagentFeed},
};

/// How one agent tells, and what of it is still to be told on.
pub(super) struct Retelling(Kind);

enum Kind {
    /// All it tells is heard as it is.
    None,
    V2(v2::Calls),
    Grok(grok::Subagents),
    OpenCode(opencode::Subagents),
    Qwen(qwen::Subagents),
    Kimi(kimi::Logs),
}

impl Retelling {
    /// For the agent that speaks `dialect`, opened as `start` says with the session `id` in `folder`.
    pub(super) fn new(dialect: Dialect, start: &Start, id: &str, folder: &Path) -> Self {
        if dialect.is_v2() {
            return Self(Kind::V2(v2::Calls::default()));
        }
        Self(match dialect.subagent_feed {
            SubagentFeed::Acp => Kind::None,
            SubagentFeed::GrokBuild => Kind::Grok(grok::Subagents::new(folder)),
            SubagentFeed::OpenCode => Kind::OpenCode(opencode::Subagents::default()),
            SubagentFeed::QwenCode => Kind::Qwen(qwen::Subagents::default()),
            SubagentFeed::KimiCode => {
                let kept = kimi::sessions(start.env.get("KIMI_CODE_HOME").map(Into::into));
                kept.map_or(Kind::None, |kept| Kind::Kimi(kimi::Logs::new(kept, id, folder, now_ms())))
            }
        })
    }

    /// What to hear in place of `update`, told in the session of the subagent `of` or in the agent's own,
    /// or none when it is heard as it is.
    pub(super) fn hear(&mut self, of: Option<&str>, update: &Value) -> Option<Vec<Told>> {
        match &mut self.0 {
            Kind::None => None,
            Kind::V2(calls) => {
                let instead = calls.hear(of, update)?;
                Some(instead.into_iter().map(|update| Told::new(of, update)).collect())
            }
            Kind::Grok(subagents) => subagents.hear(of?, update),
            Kind::OpenCode(subagents) => subagents.hear(of, update),
            Kind::Qwen(subagents) => subagents.hear(update),
            Kind::Kimi(logs) => logs.hear(update),
        }
    }

    /// What there is to hear when `method` tells `params` beside ACP, of the subagent `of` or the agent.
    pub(super) fn beside(&mut self, method: &str, of: Option<&str>, params: &Value) -> Vec<Told> {
        match &mut self.0 {
            Kind::Grok(subagents) if of.is_none() => subagents.beside(method, params),
            Kind::OpenCode(subagents) => subagents.beside(method, params),
            _ => Vec::new(),
        }
    }

    /// Whether there may be news of its subagents that the agent does not tell.
    pub(super) fn keeps_news(&self) -> bool {
        matches!(&self.0, Kind::Kimi(logs) if logs.growing())
    }

    /// That news, which is only of subagents.
    pub(super) fn news(&mut self) -> Vec<Told> {
        match &mut self.0 {
            Kind::Kimi(logs) => logs.read(),
            _ => Vec::new(),
        }
    }

    /// What the end of a turn the agent was asked for says of its subagents.
    pub(super) fn turn_over(&mut self) -> Vec<Told> {
        match &mut self.0 {
            Kind::Qwen(subagents) => subagents.turn_over(),
            Kind::Kimi(logs) => logs.turn_over(),
            _ => Vec::new(),
        }
    }
}
