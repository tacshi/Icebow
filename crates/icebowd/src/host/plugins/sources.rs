//! Pure parsers and template expanders for `/spells` and `@prefix:id` context chips.

use std::collections::BTreeSet;

use icebow_proto::{valid_plugin_tool_name, valid_source_item_id};

pub(super) const MAX_SOURCE_REFS_PER_TURN: usize = 5;
const RESERVED_SOURCE_PREFIXES: &[&str] = &["w", "file", "session", "role", "agent", "icebow", "host"];

/// Validates a plugin slash command name (`1..=40` chars, starts with `a-z`, uses `a-z0-9-_`).
pub(super) fn valid_plugin_command_name(name: &str) -> bool {
    valid_plugin_tool_name(name)
}

/// Validates an `@prefix:` context source prefix (`2..=24` chars, starts with `a-z`, uses `a-z0-9-_`).
pub(super) fn valid_source_prefix(prefix: &str) -> bool {
    let bytes = prefix.as_bytes();
    bytes.len() >= 2
        && bytes.len() <= 24
        && bytes[0].is_ascii_lowercase()
        && bytes.iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-' || *b == b'_')
        && !RESERVED_SOURCE_PREFIXES.contains(&prefix)
}

fn is_source_id_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':')
}

/// Parses a leading `/<command> [args]` from `text`.
pub(super) fn parse_leading_spell(text: &str) -> Option<(&str, &str)> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    let cmd = &rest[..end];
    if !valid_plugin_command_name(cmd) {
        return None;
    }
    let args = rest[end..].trim();
    Some((cmd, args))
}

/// Puts what `value` knows of into the `{{…}}` of a template, in one pass, so what is put in is never
/// filled in itself. Gives nothing when there was nothing to fill in.
pub(super) fn fill_template(template: &str, value: impl Fn(&str) -> Option<String>) -> Option<String> {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    let mut filled = false;
    while let Some(close) = rest.find("}}") {
        let (before, after) = (&rest[..close], &rest[close + 2..]);
        match before.rfind("{{").and_then(|open| Some((open, value(&before[open + 2..])?))) {
            Some((open, value)) => {
                filled = true;
                out.push_str(&before[..open]);
                out.push_str(&value);
            }
            None => out.push_str(&rest[..close + 2]),
        }
        rest = after;
    }
    out.push_str(rest);
    filled.then_some(out)
}

/// Expands a `/spell` Markdown prompt template with `args`.
pub(super) fn expand_spell_template(template: &str, args: &str) -> String {
    let trimmed = template.trim();
    if let Some(filled) = fill_template(trimmed, |key| matches!(key, "args" | "input").then(|| args.to_owned())) {
        filled.trim().to_owned()
    } else if args.is_empty() {
        trimmed.to_owned()
    } else {
        format!("{trimmed}\n\n{args}")
    }
}

/// Extracts deduplicated `(prefix, id)` pairs referenced in `text` via either:
/// - Markdown source links `[@<prefix>:<id>](plugin://<prefix>/<id>)`
/// - Bare `@<prefix>:<id>` tokens outside backtick code spans
pub(super) fn extract_source_refs(text: &str, known_prefixes: &BTreeSet<String>) -> Vec<(String, String)> {
    if known_prefixes.is_empty() || (!text.contains('@') && !text.contains("plugin://")) {
        return Vec::new();
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut push = |prefix: &str, id: &str| {
        if out.len() >= MAX_SOURCE_REFS_PER_TURN {
            return;
        }
        let p = prefix.to_ascii_lowercase();
        let clean_id = id.trim_end_matches(['.', ',', ';', ')', ']', ':']);
        if valid_source_item_id(clean_id)
            && known_prefixes.contains(&p)
            && seen.insert((p.clone(), clean_id.to_owned()))
        {
            out.push((p, clean_id.to_owned()));
        }
    };

    // Scan `plugin://<prefix>/<id>` targets and bare `@<prefix>:<id>` tokens outside backtick code spans
    // (supporting multi-backtick spans like ``code`` and ```fenced```).
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            let mut ticks = 0;
            while i + ticks < bytes.len() && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            i += ticks;
            while i < bytes.len() {
                if bytes[i] == b'`' {
                    let mut close_ticks = 0;
                    while i + close_ticks < bytes.len() && bytes[i + close_ticks] == b'`' {
                        close_ticks += 1;
                    }
                    i += close_ticks;
                    if close_ticks == ticks {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if bytes[i..].starts_with(b"plugin://") {
            let after = &text[i + "plugin://".len()..];
            let end = after
                .bytes()
                .position(|b| b.is_ascii_whitespace() || matches!(b, b')' | b'"' | b'\'' | b'>'))
                .unwrap_or(after.len());
            if let Some((prefix, id)) = after[..end].split_once('/') {
                push(prefix, id);
            }
            i += "plugin://".len() + end;
            continue;
        }
        if bytes[i] == b'@' {
            let preceded_by_word = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            if !preceded_by_word {
                let rest = &text[i + 1..];
                if let Some(colon) = rest.find(':') {
                    let prefix = &rest[..colon];
                    if !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    {
                        let after_colon = &rest[colon + 1..];
                        let id_len =
                            after_colon.bytes().position(|b| !is_source_id_char(b)).unwrap_or(after_colon.len());
                        if id_len > 0 {
                            push(prefix, &after_colon[..id_len]);
                            i += 1 + colon + 1 + id_len;
                            continue;
                        }
                    }
                }
            }
        }
        i += 1;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spell_and_source_ref_parsers_handle_markdown_chips_and_skip_code_spans() {
        assert!(valid_source_prefix("linear"));
        assert!(valid_source_prefix("sentry-prod"));
        assert!(!valid_source_prefix("w"));
        assert!(!valid_source_prefix("role"));
        assert!(!valid_source_prefix("x"));

        assert_eq!(parse_leading_spell("/linear-triage ENG-412 urgent"), Some(("linear-triage", "ENG-412 urgent")));
        assert_eq!(parse_leading_spell("/release-check"), Some(("release-check", "")));
        assert_eq!(parse_leading_spell("hello /not-leading"), None);

        assert_eq!(expand_spell_template("Triage: {{args}}\nDone.", "ENG-412"), "Triage: ENG-412\nDone.");
        assert_eq!(expand_spell_template("Run checklist.", "v0.2.0"), "Run checklist.\n\nv0.2.0");
        // What the person wrote stays as they wrote it, and so does what isn't to be filled in.
        assert_eq!(
            expand_spell_template("Explain {{args}} in {{style}}, {{ {{input}}.", "{{input}}"),
            "Explain {{input}} in {{style}}, {{ {{input}}."
        );

        let known: BTreeSet<String> = ["linear".to_owned(), "sentry".to_owned()].into_iter().collect();
        let prompt =
            "Please fix [@linear:ENG-412](plugin://linear/ENG-412) and check @sentry:ISSUE-9, not `@linear:SKIP-1`.";
        assert_eq!(
            extract_source_refs(prompt, &known),
            vec![("linear".into(), "ENG-412".into()), ("sentry".into(), "ISSUE-9".into())]
        );
    }

    #[test]
    fn extract_source_refs_handles_multibyte_utf8_with_role_quotes_and_refs() {
        let known: BTreeSet<String> = ["linear".to_owned()].into_iter().collect();
        let role_quote = "Shared from a right-side role:\n\n> From @reviewer:\n> Yes — there are **4 design blockers** and ‘edge cases’.";
        assert_eq!(extract_source_refs(role_quote, &known), Vec::<(String, String)>::new());

        let mixed = "请检查 — @linear:ENG-412—详情 和 [@linear:ENG-413](plugin://linear/ENG-413) `—@linear:SKIP-1` 🚀";
        assert_eq!(
            extract_source_refs(mixed, &known),
            vec![("linear".into(), "ENG-412".into()), ("linear".into(), "ENG-413".into())]
        );
    }
}
