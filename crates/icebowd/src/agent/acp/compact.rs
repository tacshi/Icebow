//! Context compaction on an ACP session: native `session/compact` RPC, `/compact` slash command,
//! and fresh-context handoff summary fallback.

use anyhow::{Context, Result};
use icebow_proto::{CompactMode, CompactionStatus, CompactionTrigger};
use serde_json::{Value, json};

use super::{Doing, PromptWait, Runner, Said, Speaking, now_ms, wire::Refused};
use crate::agent::{CompactionEvent, Did, shape};

const COMPACT: &str = "session/compact";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CompactKind {
    NativeRpc,
    NativeSlash,
    FreshHandoff,
}

fn handoff_compact_prompt(instructions: Option<&str>) -> String {
    let mut prompt = String::from(
        "Compact this session into a concise, self-contained handoff summary so work can continue in a fresh context \
         window. Do NOT run any tools, edit any files, or perform new work\u{2014}only write the handoff summary.\n\n\
         Include:\n\
         1. **Goal & Constraints**: What the person wants and any explicit requirements or preferences.\n\
         2. **Completed Work**: What was implemented or changed, with exact file paths, symbol names, and key decisions.\n\
         3. **Current State**: Build/test results, exact error messages (if any), and branch or uncommitted state.\n\
         4. **Open Items & Next Steps**: What remains to be done next.",
    );
    if let Some(focus) = instructions.map(str::trim).filter(|s| !s.is_empty()) {
        prompt.push_str("\n\nPay special attention to preserving: ");
        prompt.push_str(focus);
    }
    prompt
}

impl<F: Fn(u64, Did)> Runner<F> {
    fn has_compact_command(&self) -> bool {
        self.commands.iter().any(|c| c.name.eq_ignore_ascii_case("compact"))
    }

    pub(super) async fn compact(
        &mut self,
        turn: u64,
        compaction_id: String,
        instructions: Option<String>,
        mode: CompactMode,
    ) -> Result<()> {
        if self.working() {
            (self.did)(
                turn,
                Did::Compaction(CompactionEvent {
                    id: compaction_id,
                    status: CompactionStatus::Failed,
                    trigger: CompactionTrigger::Manual,
                    summary: String::new(),
                    error: Some("The session is still working. Wait for it to finish, then compact.".into()),
                }),
            );
            (self.did)(turn, Did::CompactionDone { handoff: false });
            return Ok(());
        }
        self.last = turn;
        self.abandon_guess().await;
        self.doing = Doing::Idle;
        self.opened().await?;
        self.choose().await;
        let has_rpc = self.session.as_ref().is_some_and(|s| s.wire.dialect.native_compact_rpc);
        let has_slash = self.has_compact_command();
        match mode {
            CompactMode::FreshHandoff => self.start_handoff_compact(turn, compaction_id, instructions).await,
            CompactMode::Native => {
                if has_rpc {
                    self.start_rpc_compact(turn, compaction_id, instructions, false).await
                } else if has_slash {
                    self.start_slash_compact(turn, compaction_id, instructions, false).await
                } else {
                    (self.did)(
                        turn,
                        Did::Compaction(CompactionEvent {
                            id: compaction_id,
                            status: CompactionStatus::Failed,
                            trigger: CompactionTrigger::Manual,
                            summary: String::new(),
                            error: Some("This agent does not support native compaction.".into()),
                        }),
                    );
                    (self.did)(turn, Did::CompactionDone { handoff: false });
                    Ok(())
                }
            }
            CompactMode::Auto => {
                if has_rpc {
                    self.start_rpc_compact(turn, compaction_id, instructions, true).await
                } else if has_slash {
                    self.start_slash_compact(turn, compaction_id, instructions, true).await
                } else {
                    self.start_handoff_compact(turn, compaction_id, instructions).await
                }
            }
        }
    }

    pub(super) async fn finish_compaction(&mut self, result: Result<Value, Refused>) -> Result<()> {
        if self.stopping.take().is_some() {
            self.finish_stop(false);
            return Ok(());
        }
        let Doing::Compacting {
            turn,
            compaction_id,
            trigger,
            kind,
            mut speaking,
            saw_native_update,
            instructions,
            allow_handoff_fallback,
            ..
        } = std::mem::replace(&mut self.doing, Doing::Idle)
        else {
            return Ok(());
        };
        let (message, _) = speaking.end();
        self.start.words.clear();
        match (kind, result) {
            (CompactKind::NativeRpc, Err(refused)) if refused.is_method_not_found() => {
                if self.has_compact_command() {
                    return self.start_slash_compact(turn, compaction_id, instructions, allow_handoff_fallback).await;
                }
                if allow_handoff_fallback {
                    return self.start_handoff_compact(turn, compaction_id, instructions).await;
                }
                (self.did)(
                    turn,
                    Did::Compaction(CompactionEvent {
                        id: compaction_id,
                        status: CompactionStatus::Failed,
                        trigger,
                        summary: String::new(),
                        error: Some("This agent does not support native compaction.".into()),
                    }),
                );
                (self.did)(turn, Did::CompactionDone { handoff: false });
                Ok(())
            }
            (CompactKind::NativeRpc, Ok(val)) => {
                if let Some(usage) = shape::prompt_usage(&val, now_ms()) {
                    self.context_used = usage.used;
                    (self.did)(turn, Did::ContextUsage(usage));
                }
                if !saw_native_update {
                    let summary = shape::extract_compaction_summary(&val["summary"]);
                    (self.did)(
                        turn,
                        Did::Compaction(CompactionEvent {
                            id: compaction_id,
                            status: CompactionStatus::Completed,
                            trigger,
                            summary,
                            error: None,
                        }),
                    );
                }
                (self.did)(turn, Did::CompactionDone { handoff: false });
                Ok(())
            }
            (CompactKind::NativeSlash, Ok(ended)) => {
                if let Some(usage) = shape::prompt_usage(&ended, now_ms()) {
                    self.context_used = usage.used;
                    (self.did)(turn, Did::ContextUsage(usage));
                }
                if !saw_native_update {
                    (self.did)(
                        turn,
                        Did::Compaction(CompactionEvent {
                            id: compaction_id,
                            status: CompactionStatus::Completed,
                            trigger,
                            summary: message,
                            error: None,
                        }),
                    );
                }
                (self.did)(turn, Did::CompactionDone { handoff: false });
                Ok(())
            }
            (CompactKind::FreshHandoff, Ok(ended)) => {
                if let Some(usage) = shape::prompt_usage(&ended, now_ms()) {
                    self.context_used = usage.used;
                    (self.did)(turn, Did::ContextUsage(usage));
                }
                let summary = message.trim().to_owned();
                if summary.is_empty() {
                    (self.did)(
                        turn,
                        Did::Compaction(CompactionEvent {
                            id: compaction_id,
                            status: CompactionStatus::Failed,
                            trigger,
                            summary: String::new(),
                            error: Some("The agent returned an empty compaction summary.".into()),
                        }),
                    );
                    (self.did)(turn, Did::CompactionDone { handoff: false });
                    return Ok(());
                }
                // Drop the live ACP session so the next turn starts cleanly in a fresh
                // context window seeded with this structured handoff summary.
                self.session = None;
                self.start.agent_session = None;
                self.before = None;
                (self.did)(
                    turn,
                    Did::Compaction(CompactionEvent {
                        id: compaction_id,
                        status: CompactionStatus::Completed,
                        trigger: CompactionTrigger::HostHandoff,
                        summary,
                        error: None,
                    }),
                );
                (self.did)(turn, Did::CompactionDone { handoff: true });
                Ok(())
            }
            (_, Err(refused)) => {
                (self.did)(
                    turn,
                    Did::Compaction(CompactionEvent {
                        id: compaction_id,
                        status: CompactionStatus::Failed,
                        trigger,
                        summary: String::new(),
                        error: Some(refused.said),
                    }),
                );
                (self.did)(turn, Did::CompactionDone { handoff: false });
                Ok(())
            }
        }
    }

    async fn start_rpc_compact(
        &mut self,
        turn: u64,
        compaction_id: String,
        instructions: Option<String>,
        allow_handoff_fallback: bool,
    ) -> Result<()> {
        let session = self.session.as_mut().context("an agent session was just opened")?;
        let mut params = json!({ "sessionId": session.id });
        if let Some(focus) = instructions.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            params["instructions"] = json!(focus);
        }
        (self.did)(turn, Did::Busy(Some("Compacting context\u{2026}".into())));
        let asked = session.wire.request(COMPACT, params).await?;
        self.stopping = None;
        self.start.words.clear();
        self.doing = Doing::Compacting {
            turn,
            compaction_id,
            trigger: CompactionTrigger::Manual,
            wait: PromptWait::Response(asked),
            kind: CompactKind::NativeRpc,
            speaking: Speaking::new(self.start.words.clone(), None),
            saw_native_update: false,
            instructions,
            allow_handoff_fallback,
        };
        Ok(())
    }

    async fn start_slash_compact(
        &mut self,
        turn: u64,
        compaction_id: String,
        instructions: Option<String>,
        allow_handoff_fallback: bool,
    ) -> Result<()> {
        let text = match instructions.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(focus) => format!("/compact {focus}"),
            None => "/compact".to_owned(),
        };
        let said = Said { turn, of: None, text, files: Vec::new(), wakes: false };
        let session = self.session.as_mut().context("an agent session was just opened")?;
        let is_v2 = session.wire.dialect.is_v2();
        (self.did)(turn, Did::Busy(Some("Compacting context\u{2026}".into())));
        let asked = session.wire.say(&session.id, said.prompt(session.wire.dialect.images)).await?;
        self.stopping = None;
        self.start.words.clear();
        self.doing = Doing::Compacting {
            turn,
            compaction_id,
            trigger: CompactionTrigger::Manual,
            wait: PromptWait::start(asked, is_v2),
            kind: CompactKind::NativeSlash,
            speaking: Speaking::new(self.start.words.clone(), None),
            saw_native_update: false,
            instructions,
            allow_handoff_fallback,
        };
        Ok(())
    }

    async fn start_handoff_compact(
        &mut self,
        turn: u64,
        compaction_id: String,
        instructions: Option<String>,
    ) -> Result<()> {
        let mut prompt = handoff_compact_prompt(instructions.as_deref());
        let mut files = Vec::new();
        if let Some(before) = self.before.take() {
            prompt = format!("{}\n\n{}", before.text, prompt);
            files = before.files;
        }
        let said = Said { turn, of: None, text: prompt, files, wakes: false };
        let session = self.session.as_mut().context("an agent session was just opened")?;
        let is_v2 = session.wire.dialect.is_v2();
        (self.did)(
            turn,
            Did::Compaction(CompactionEvent {
                id: compaction_id.clone(),
                status: CompactionStatus::InProgress,
                trigger: CompactionTrigger::HostHandoff,
                summary: String::new(),
                error: None,
            }),
        );
        (self.did)(turn, Did::Busy(Some("Compacting context\u{2026}".into())));
        let asked = session.wire.say(&session.id, said.prompt(session.wire.dialect.images)).await?;
        self.stopping = None;
        self.start.words.clear();
        self.doing = Doing::Compacting {
            turn,
            compaction_id,
            trigger: CompactionTrigger::HostHandoff,
            wait: PromptWait::start(asked, is_v2),
            kind: CompactKind::FreshHandoff,
            speaking: Speaking::new(self.start.words.clone(), None),
            saw_native_update: false,
            instructions,
            allow_handoff_fallback: false,
        };
        Ok(())
    }
}
