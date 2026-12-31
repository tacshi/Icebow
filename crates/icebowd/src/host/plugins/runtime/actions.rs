//! Plugin Actions (`plugin.action`) and draft-giving `/spell` commands (`plugin.command`).

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use icebow_proto::{
    CanvasDisplay, CanvasFocus, CanvasScope, MAX_PLUGIN_DRAFT_BYTES, PluginActionAnswer, PluginActionTarget,
    PluginCommandAnswer, PluginTier, SessionId, valid_canvas_slug,
};
use serde_json::{Value, json};

use super::super::{CanvasUpsert, PluginManager, PluginSlot, sources::expand_spell_template};

pub(crate) const ACTION_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_ACTION_SAY_CHARS: usize = 240;

/// Cuts `text` to at most `max_bytes` on a UTF-8 character boundary.
/// Returns `(prefix, was_cut)`.
pub(crate) fn cut_utf8_bytes(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    (&text[..end], true)
}

fn primary_action_input(on: PluginActionTarget, item: &Value) -> String {
    match on {
        PluginActionTarget::Reply | PluginActionTarget::Selection => {
            item.get("text").and_then(Value::as_str).unwrap_or_default().to_owned()
        }
        PluginActionTarget::File => item
            .get("text")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .or_else(|| item.get("path").and_then(Value::as_str))
            .unwrap_or_default()
            .to_owned(),
        PluginActionTarget::Diff => item.get("patch").and_then(Value::as_str).unwrap_or_default().to_owned(),
        PluginActionTarget::Pull => {
            let repo = item.get("repo").and_then(Value::as_str).unwrap_or_default();
            let number = item.get("number").and_then(Value::as_u64);
            let title = item.get("title").and_then(Value::as_str).unwrap_or_default();
            let url = item.get("url").and_then(Value::as_str).unwrap_or_default();
            let head = match (repo.is_empty(), number) {
                (false, Some(n)) => format!("{repo}#{n}"),
                (true, Some(n)) => format!("#{n}"),
                _ => repo.to_owned(),
            };
            let first = match (head.is_empty(), title.is_empty()) {
                (false, false) => format!("{head}: {title}"),
                (false, true) => head,
                (true, false) => title.to_owned(),
                (true, true) => String::new(),
            };
            match (first.is_empty(), url.is_empty()) {
                (false, false) => format!("{first}\n{url}"),
                (false, true) => first,
                (true, false) => url.to_owned(),
                (true, true) => String::new(),
            }
        }
        PluginActionTarget::Unknown => String::new(),
    }
}

/// Expands a declarative action `template` or `prompt` asset against the host-resolved `item` in a
/// single pass so user text containing `{{...}}` is never re-expanded.
pub(super) fn expand_action_template(template: &str, on: PluginActionTarget, item: &Value) -> String {
    let input = primary_action_input(on, item);
    let trimmed = template.trim();
    let mut out = String::with_capacity(trimmed.len() + input.len());
    let mut rest = trimmed;
    let mut matched_any = false;

    while let Some(open) = rest.find("{{") {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            out.push_str(&rest[open..]);
            rest = "";
            break;
        };
        let key = &after_open[..close];
        let replacement = match key {
            "input" | "args" => Some(input.clone()),
            "text" => Some(item.get("text").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "patch" => Some(item.get("patch").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "path" => Some(item.get("path").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "session" => Some(item.get("session").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "turn" => Some(item.get("turn").and_then(Value::as_u64).map(|n| n.to_string()).unwrap_or_default()),
            "forge" => Some(item.get("forge").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "host" => Some(item.get("host").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "repo" => Some(item.get("repo").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "number" => Some(item.get("number").and_then(Value::as_u64).map(|n| n.to_string()).unwrap_or_default()),
            "title" => Some(item.get("title").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "url" => Some(item.get("url").and_then(Value::as_str).unwrap_or_default().to_owned()),
            "head_sha" => Some(item.get("head_sha").and_then(Value::as_str).unwrap_or_default().to_owned()),
            _ => None,
        };
        if let Some(value) = replacement {
            matched_any = true;
            out.push_str(&value);
        } else {
            out.push_str(&rest[open..open + 2 + close + 2]);
        }
        rest = &after_open[close + 2..];
    }
    out.push_str(rest);

    if matched_any {
        out.trim().to_owned()
    } else if input.is_empty() {
        trimmed.to_owned()
    } else {
        format!("{trimmed}\n\n{input}")
    }
}

fn clean_say(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_ACTION_SAY_CHARS {
        return trimmed.to_owned();
    }
    let mut out: String = trimmed.chars().take(MAX_ACTION_SAY_CHARS).collect();
    out.push('\u{2026}');
    out
}

impl PluginManager {
    /// Runs one plugin action declared under `"actions"` on the host-resolved `item`.
    pub(crate) async fn run_action(
        &self,
        plugin: &str,
        action_id: &str,
        on: PluginActionTarget,
        item: Value,
        session: Option<&SessionId>,
    ) -> Result<PluginActionAnswer> {
        if on == PluginActionTarget::Unknown {
            bail!("Unsupported action target.");
        }
        let action_id = action_id.trim();
        let slot = self.get_slot(plugin)?;
        if !slot.enabled {
            bail!("Plugin `{}` is disabled.", slot.manifest.id);
        }
        let Some(decl) = slot.manifest.actions.iter().find(|a| a.id == action_id) else {
            bail!("Plugin `{}` has no action `{action_id}`.", slot.manifest.id);
        };
        if !decl.on.contains(&on) {
            bail!("Plugin `{}` action `{action_id}` does not apply to `{}`.", slot.manifest.id, on.as_str());
        }
        if let Some(template) = slot.manifest.resolve_action_template(&slot.dir, action_id)? {
            let rendered = expand_action_template(&template, on, &item);
            let draft = cut_utf8_bytes(&rendered, MAX_PLUGIN_DRAFT_BYTES).0.to_owned();
            return Ok(PluginActionAnswer { draft: Some(draft), ..PluginActionAnswer::default() });
        }
        if slot.manifest.tier != PluginTier::Subprocess {
            bail!("Plugin `{}` action `{action_id}` requires a subprocess or a `template`/`prompt`.", slot.manifest.id);
        }
        let raw = slot
            .call_subprocess_bounded(
                &self.icebow_home,
                &self.bridge,
                &self.triggers,
                "plugin.action",
                json!({
                    "action": action_id,
                    "on": on.as_str(),
                    "item": item,
                }),
                ACTION_TIMEOUT,
            )
            .await?;
        self.parse_action_answer(&slot, action_id, session, raw)
    }

    fn parse_action_answer(
        &self,
        slot: &PluginSlot,
        action_id: &str,
        session: Option<&SessionId>,
        raw: Value,
    ) -> Result<PluginActionAnswer> {
        let plugin_id = &slot.manifest.id;
        if raw.is_null() {
            return Ok(PluginActionAnswer::default());
        }
        let Some(map) = raw.as_object() else {
            bail!("Plugin `{plugin_id}` action `{action_id}` returned an invalid answer.");
        };
        let say = match map.get("say") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(clean_say(s)),
            Some(_) => bail!("Plugin `{plugin_id}` action `{action_id}` returned a non-string `say`."),
        };
        let draft = match map.get("draft") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(cut_utf8_bytes(s, MAX_PLUGIN_DRAFT_BYTES).0.to_owned()),
            Some(_) => bail!("Plugin `{plugin_id}` action `{action_id}` returned a non-string `draft`."),
        };
        let open_canvas = match map.get("open_canvas") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => {
                let slug = s.trim();
                if slug.is_empty() {
                    None
                } else {
                    if !valid_canvas_slug(slug) {
                        bail!("Plugin `{plugin_id}` action `{action_id}` named an invalid canvas `{slug}`.");
                    }
                    Some(slug.to_owned())
                }
            }
            Some(_) => bail!("Plugin `{plugin_id}` action `{action_id}` returned a non-string `open_canvas`."),
        };
        let kinds = usize::from(say.is_some()) + usize::from(draft.is_some()) + usize::from(open_canvas.is_some());
        if kinds > 1 {
            bail!(
                "Plugin `{plugin_id}` action `{action_id}` may answer with only one of `say`, `draft`, or `open_canvas`."
            );
        }
        if let Some(slug) = open_canvas {
            let scope = self.ensure_own_canvas_open(slot, &slug, session)?;
            return Ok(PluginActionAnswer {
                open_canvas: Some(slug),
                open_canvas_scope: Some(scope),
                ..PluginActionAnswer::default()
            });
        }
        Ok(PluginActionAnswer { say, draft, open_canvas: None, open_canvas_scope: None })
    }

    fn ensure_own_canvas_open(
        &self,
        slot: &PluginSlot,
        slug: &str,
        session: Option<&SessionId>,
    ) -> Result<CanvasScope> {
        let plugin_id = &slot.manifest.id;
        let tracked = slot.scope.lock().unwrap_or_else(|p| p.into_inner()).tracked_canvases();
        if let Some(sid) = session {
            let session_scope = CanvasScope::Session { session: sid.clone() };
            if tracked.iter().any(|(scope, id)| *scope == session_scope && id == slug) {
                return Ok(session_scope);
            }
        }
        if tracked.iter().any(|(scope, id)| *scope == CanvasScope::Host && id == slug) {
            return Ok(CanvasScope::Host);
        }
        let declared = slot.manifest.canvases.iter().any(|c| c.id == slug);
        if !declared {
            bail!("Plugin `{plugin_id}` cannot open canvas `{slug}`: it is not one of its own canvases.");
        }
        if self.bridge.canvas_read(&CanvasScope::Host, plugin_id, slug, false).is_err() {
            let seed = slot
                .manifest
                .seed_canvases(&slot.dir)?
                .into_iter()
                .find(|c| c.id == slug)
                .ok_or_else(|| anyhow!("Canvas `{slug}` not found in plugin `{plugin_id}`."))?;
            let created = self.bridge.canvas_open(CanvasUpsert {
                scope: &CanvasScope::Host,
                producer: plugin_id,
                id: &seed.id,
                title: &seed.title,
                html: &seed.html,
                state: &seed.state,
                focus: CanvasFocus::Auto,
                display: CanvasDisplay::Stage,
                height: None,
                mcp_app: None,
            })?;
            slot.scope.lock().unwrap_or_else(|p| p.into_inner()).track_canvas(CanvasScope::Host, created.id);
        }
        Ok(CanvasScope::Host)
    }

    /// Runs a plugin `/spell` command (`plugins.command`) with a 15 s timeout so `"gives": "draft"`
    /// commands can populate the composer message box before sending.
    pub(crate) async fn run_command(
        &self,
        plugin: Option<&str>,
        command: &str,
        args: &str,
        session: Option<&SessionId>,
    ) -> Result<PluginCommandAnswer> {
        let cmd_name = command.trim().trim_start_matches('/');
        if cmd_name.is_empty() {
            bail!("Command name cannot be empty.");
        }
        let slot = match plugin.map(str::trim).filter(|s| !s.is_empty()) {
            Some(pid) => {
                let slot = self.get_slot(pid)?;
                if !slot.enabled {
                    bail!("Plugin `{}` is disabled.", slot.manifest.id);
                }
                if !slot.manifest.commands.iter().any(|c| c.name == cmd_name) {
                    bail!("Plugin `{}` has no command `/{cmd_name}`.", slot.manifest.id);
                }
                slot
            }
            None => self
                .slots
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .values()
                .find(|s| s.enabled && s.manifest.commands.iter().any(|c| c.name == cmd_name))
                .cloned()
                .ok_or_else(|| anyhow!("No enabled plugin declares command `/{cmd_name}`."))?,
        };
        let decl = slot
            .manifest
            .commands
            .iter()
            .find(|c| c.name == cmd_name)
            .ok_or_else(|| anyhow!("Plugin `{}` has no command `/{cmd_name}`.", slot.manifest.id))?;
        let gives_draft = decl.gives.is_draft();
        if let Some(template) = slot.manifest.resolve_command_template(&slot.dir, cmd_name)? {
            let expanded = expand_spell_template(&template, args);
            if gives_draft {
                let draft = cut_utf8_bytes(&expanded, MAX_PLUGIN_DRAFT_BYTES).0.to_owned();
                return Ok(PluginCommandAnswer { draft: Some(draft), prompt: None });
            }
            return Ok(PluginCommandAnswer { draft: None, prompt: Some(expanded) });
        }
        if slot.manifest.tier != PluginTier::Subprocess {
            bail!(
                "Plugin `{}` command `/{cmd_name}` requires a subprocess or a `template`/`prompt`.",
                slot.manifest.id
            );
        }
        let raw = slot
            .call_subprocess_bounded(
                &self.icebow_home,
                &self.bridge,
                &self.triggers,
                "plugin.command",
                json!({
                    "command": cmd_name,
                    "args": args,
                    "session": session.map(|s| s.0.as_str()),
                }),
                COMMAND_TIMEOUT,
            )
            .await?;
        if let Some(draft_raw) = raw.get("draft").and_then(Value::as_str) {
            let draft = cut_utf8_bytes(draft_raw, MAX_PLUGIN_DRAFT_BYTES).0.to_owned();
            return Ok(PluginCommandAnswer { draft: Some(draft), prompt: None });
        }
        if let Some(prompt_raw) = raw.get("prompt").and_then(Value::as_str) {
            if gives_draft {
                let draft = cut_utf8_bytes(prompt_raw, MAX_PLUGIN_DRAFT_BYTES).0.to_owned();
                return Ok(PluginCommandAnswer { draft: Some(draft), prompt: None });
            }
            return Ok(PluginCommandAnswer { draft: None, prompt: Some(prompt_raw.to_owned()) });
        }
        bail!("Plugin `{}` command `/{cmd_name}` did not return a draft or prompt.", slot.manifest.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_utf8_bytes_keeps_valid_char_boundaries_and_reports_truncation() {
        assert_eq!(cut_utf8_bytes("hello", 10), ("hello", false));
        assert_eq!(cut_utf8_bytes("hello", 5), ("hello", false));
        assert_eq!(cut_utf8_bytes("hello", 3), ("hel", true));
        // Multi-byte UTF-8: '中' is 3 bytes.
        assert_eq!(cut_utf8_bytes("a中b", 3), ("a", true));
        assert_eq!(cut_utf8_bytes("a中b", 4), ("a中", true));
    }

    #[test]
    fn expand_action_template_fills_input_and_target_fields() {
        let sel = json!({ "session": "w-1", "text": "let x = 1;", "path": "src/main.rs" });
        assert_eq!(
            expand_action_template("Explain this:\n\n{{input}}", PluginActionTarget::Selection, &sel),
            "Explain this:\n\nlet x = 1;"
        );
        assert_eq!(
            expand_action_template("Check {{path}}:\n{{text}}", PluginActionTarget::Selection, &sel),
            "Check src/main.rs:\nlet x = 1;"
        );

        let diff = json!({ "session": "w-1", "path": "a.rs", "patch": "@@ -1 +1 @@\n-old\n+new\n" });
        assert_eq!(
            expand_action_template("Review diff", PluginActionTarget::Diff, &diff),
            "Review diff\n\n@@ -1 +1 @@\n-old\n+new\n"
        );

        let binary_file = json!({ "session": "w-1", "path": "logo.png" });
        assert_eq!(
            expand_action_template("Inspect {{input}}", PluginActionTarget::File, &binary_file),
            "Inspect logo.png"
        );

        let pull = json!({
            "forge": "github",
            "host": "github.com",
            "repo": "tacshi/Icebow",
            "number": 42,
            "title": "Add actions",
            "url": "https://github.com/tacshi/Icebow/pull/42",
            "head_sha": "abc123"
        });
        assert_eq!(
            expand_action_template("Summarize {{input}}", PluginActionTarget::Pull, &pull),
            "Summarize tacshi/Icebow#42: Add actions\nhttps://github.com/tacshi/Icebow/pull/42"
        );

        // Single-pass expansion supports `{{args}}` and never re-expands literal tokens inside user text.
        let injected = json!({ "session": "w-1", "text": "keep literal {{path}}", "path": "secret.rs" });
        assert_eq!(
            expand_action_template("Review {{args}} in {{path}}", PluginActionTarget::Selection, &injected),
            "Review keep literal {{path}} in secret.rs"
        );
    }
}
