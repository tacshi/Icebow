//! Untrusted GitHub Markdown sanitization, safe URL validation, in-app Markdown rendering, and
//! action-intent prompt builders for pull requests and issues.

use std::{collections::BTreeMap, ops::Range, rc::Rc};

use icebow_proto::{IssueDetail, PullDetail};
use nsh_core::prelude::*;

use crate::{
    host::Host,
    ui::{OpenLink, is_safe_http_url, reading_http_document},
};

/// Where the host serves the pictures GitHub gives only to who is signed in, by the address each is
/// written with.
pub(super) type Pictures = Rc<BTreeMap<String, String>>;

pub(crate) fn issue_work_prompt(detail: &IssueDetail) -> String {
    let s = &detail.summary;
    format!(
        "Work on GitHub issue #{}: {}\nURL: {}\n\n{}\n\n\
         Explore the codebase, implement a clean fix or feature addressing this issue, run the relevant tests, \
         and summarize what changed.",
        s.number,
        s.title,
        s.url,
        trimmed_body(&detail.body),
    )
}

pub(crate) fn issue_brainstorm_prompt(detail: &IssueDetail) -> String {
    let s = &detail.summary;
    format!(
        "Brainstorm and plan GitHub issue #{}: {}\nURL: {}\n\n{}\n\n\
         Do not edit files yet. Inspect the relevant code, analyze tradeoffs and edge cases, ask any clarifying \
         questions, and propose a concrete implementation plan.",
        s.number,
        s.title,
        s.url,
        trimmed_body(&detail.body),
    )
}

pub(crate) fn pr_review_prompt(detail: &PullDetail) -> String {
    let s = &detail.summary;
    let short = s.head_sha.get(..7).unwrap_or(&s.head_sha);
    format!(
        "Review GitHub PR #{}: {} (head {short}, {} -> {})\nURL: {}\n\n{}\n\n\
         1. Inspect the diff (`gh pr diff {}`) and verify intent, correctness, edge cases, and codebase style.\n\
         2. Run affected checks/tests in this worktree.\n\
         3. Report concrete findings with `file:line` references and a clear verdict.\n\
         4. Do not approve, request changes, or merge silently: if ready to post a review or merge, use \
            `request_github_approval` with expected_head_sha `{}`.",
        s.number,
        s.title,
        s.head_branch,
        s.base_branch,
        s.url,
        trimmed_body(&detail.body),
        s.number,
        s.head_sha,
    )
}

pub(crate) fn pr_carry_on_prompt(detail: &PullDetail) -> String {
    let s = &detail.summary;
    let unresolved = detail.threads.iter().filter(|t| !t.resolved).count();
    let failing: Vec<&str> = detail
        .checks
        .iter()
        .filter(|c| matches!(c.conclusion.as_str(), "failure" | "timed_out" | "startup_failure" | "error"))
        .map(|c| c.name.as_str())
        .collect();
    let mut focus = Vec::new();
    if !failing.is_empty() {
        focus.push(format!("Fix failing CI checks: {}.", failing.join(", ")));
    }
    if unresolved > 0 {
        focus.push(format!("Address the {unresolved} unresolved review thread(s)."));
    }
    if focus.is_empty() {
        focus.push("Continue work on this pull request, verify tests, and prepare it to merge.".to_owned());
    }
    format!(
        "Carry on GitHub PR #{}: {} ({} -> {})\nURL: {}\n\n{}",
        s.number,
        s.title,
        s.head_branch,
        s.base_branch,
        s.url,
        focus.join(" "),
    )
}

pub(crate) fn pr_conflict_prompt(detail: &PullDetail) -> String {
    let s = &detail.summary;
    format!(
        "Resolve merge conflicts on GitHub PR #{}: {} ({} -> {})\nURL: {}\n\n\
         Merge `origin/{}` into this branch (do not rebase or force-push), resolve every conflict preserving \
         the PR's intent and newer trunk changes without asking questions, run the relevant build/tests, and push.",
        s.number, s.title, s.head_branch, s.base_branch, s.url, s.base_branch,
    )
}

fn trimmed_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "(No description provided.)".to_owned()
    } else if trimmed.chars().count() > 2500 {
        let cut: String = trimmed.chars().take(2500).collect();
        format!("{cut}\n\u{2026}")
    } else {
        trimmed.to_owned()
    }
}

/// Has the changes made that a review of `detail` asks for.
pub(crate) fn pr_changes_prompt(detail: &PullDetail, asked: &str) -> String {
    let s = &detail.summary;
    format!(
        "Make the changes requested on GitHub PR #{}: {} ({} -> {})\nURL: {}\n\n{}\n\n\
         Work on this pull request's branch, run the relevant tests, and push.",
        s.number,
        s.title,
        s.head_branch,
        s.base_branch,
        s.url,
        asked.trim(),
    )
}

pub(super) fn display_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() { "(No description provided.)".to_owned() } else { trimmed.to_owned() }
}

pub(in crate::screens) fn is_safe_markdown_link_url(url: &str) -> bool {
    if is_safe_http_url(url) {
        return true;
    }
    let trimmed = url.trim();
    if trimmed.bytes().any(|b| b.is_ascii_control()) {
        return false;
    }
    trimmed.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("mailto:")) && trimmed.len() > 7
}

/// Where in `tag` the address of its picture is.
fn img_tag_src(tag: &str) -> Option<Range<usize>> {
    let bytes = tag.as_bytes();
    let mut i = 4; // skip `<img`
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let attr_start = i;
        while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_') {
            i += 1;
        }
        let attr_name = &tag[attr_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        if bytes[i] != b'=' {
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let s = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let v = s..i;
            if i < bytes.len() {
                i += 1;
            }
            v
        } else {
            let s = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            s..i
        };
        if attr_name.eq_ignore_ascii_case("src") {
            return Some(val);
        }
    }
    None
}

fn is_blank_line_break(bytes: &[u8], nl_pos: usize) -> bool {
    let mut p = nl_pos + 1;
    while p < bytes.len() && matches!(bytes[p], b' ' | b'\t') {
        p += 1;
    }
    p < bytes.len() && matches!(bytes[p], b'\n' | b'\r')
}

fn unsafe_ref_def_bracket(segment: &str, line_start: usize) -> Option<usize> {
    let bytes = segment.as_bytes();
    let mut pos = line_start;
    // Strip CommonMark blockquote container prefixes (`>`, nested `> >`, with up to 3 spaces each).
    loop {
        let mut spaces = 0usize;
        while spaces < 4 && bytes.get(pos + spaces) == Some(&b' ') {
            spaces += 1;
        }
        if spaces > 3 {
            return None;
        }
        if bytes.get(pos + spaces) == Some(&b'>') {
            pos += spaces + 1;
            if bytes.get(pos).is_some_and(|&b| matches!(b, b' ' | b'\t')) {
                pos += 1;
            }
            continue;
        }
        pos += spaces;
        break;
    }
    if bytes.get(pos) != Some(&b'[') {
        return None;
    }
    let bracket_pos = pos;
    let mut j = bracket_pos + 1;
    while j < bytes.len() {
        if bytes[j] == b'\\' && j + 1 < bytes.len() {
            j += 2;
            continue;
        }
        if bytes[j] == b'[' {
            return None;
        }
        if bytes[j] == b'\n' && is_blank_line_break(bytes, j) {
            return None;
        }
        if bytes[j] == b']' {
            if bytes.get(j + 1) == Some(&b':') {
                // CommonMark allows optional spaces/tabs and at most one line break (plus any
                // blockquote `>` continuation) before the destination.
                let mut k = j + 2;
                while k < bytes.len() && matches!(bytes[k], b' ' | b'\t') {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'\r' {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b'\n' {
                    k += 1;
                    loop {
                        while k < bytes.len() && matches!(bytes[k], b' ' | b'\t') {
                            k += 1;
                        }
                        if bytes.get(k) == Some(&b'>') {
                            k += 1;
                            continue;
                        }
                        break;
                    }
                }
                let after = &segment[k..];
                let target = if let Some(inner) = after.strip_prefix('<') {
                    inner.split(['>', '\n', '\r']).next().unwrap_or("")
                } else {
                    after.split_whitespace().next().unwrap_or("")
                };
                if !target.is_empty() && !target.starts_with('#') && !is_safe_markdown_link_url(target) {
                    return Some(bracket_pos);
                }
            }
            return None;
        }
        j += 1;
    }
    None
}

fn sanitize_markdown_segment_outside_code(segment: &str, pictures: &BTreeMap<String, String>) -> String {
    let bytes = segment.as_bytes();
    let mut out = String::with_capacity(segment.len());
    let mut i = 0;

    while i < bytes.len() {
        // Neutralize reference definitions `[label]: /local/or/unsafe` (including multiline
        // `[label]:\nfile:///...`) at the start of any line (<= 3 leading spaces).
        if (i == 0 || bytes[i - 1] == b'\n')
            && let Some(bracket_pos) = unsafe_ref_def_bracket(segment, i)
        {
            out.push_str(&segment[i..bracket_pos]);
            out.push('\\');
            out.push('[');
            i = bracket_pos + 1;
            continue;
        }

        // Skip inline code spans (matching backtick run length, never crossing a blank line).
        if bytes[i] == b'`' {
            let tick_start = i;
            while i < bytes.len() && bytes[i] == b'`' {
                i += 1;
            }
            let tick_len = i - tick_start;
            let mut closed = None;
            let mut j = i;
            while j < bytes.len() {
                if bytes[j] == b'\n' && is_blank_line_break(bytes, j) {
                    break;
                }
                if bytes[j] == b'`' {
                    let s = j;
                    while j < bytes.len() && bytes[j] == b'`' {
                        j += 1;
                    }
                    if j - s == tick_len {
                        closed = Some(j);
                        break;
                    }
                } else {
                    j += 1;
                }
            }
            let end = closed.unwrap_or(i);
            out.push_str(&segment[tick_start..end]);
            i = end;
            continue;
        }

        // Inline Markdown image `![alt](target)`
        if bytes[i] == b'!' && bytes.get(i + 1) == Some(&b'[') {
            let mut j = i + 2;
            let mut depth = 1usize;
            while j < bytes.len() && depth > 0 {
                if bytes[j] == b'\\' && j + 1 < bytes.len() {
                    j += 2;
                    continue;
                }
                if bytes[j] == b'[' {
                    depth += 1;
                } else if bytes[j] == b']' {
                    depth -= 1;
                }
                j += 1;
            }
            if depth == 0 && bytes.get(j) == Some(&b'(') {
                let alt = &segment[i + 2..j - 1];
                let mut k = j + 1;
                let mut paren_depth = 1usize;
                while k < bytes.len() && paren_depth > 0 {
                    if bytes[k] == b'\\' && k + 1 < bytes.len() {
                        k += 2;
                        continue;
                    }
                    if bytes[k] == b'(' {
                        paren_depth += 1;
                    } else if bytes[k] == b')' {
                        paren_depth -= 1;
                    }
                    k += 1;
                }
                if paren_depth == 0 {
                    let raw_target = segment[j + 1..k - 1].trim();
                    let dest = if let Some(inner) = raw_target.strip_prefix('<') {
                        inner.split('>').next().unwrap_or("")
                    } else {
                        raw_target.split_whitespace().next().unwrap_or("")
                    };
                    if !is_safe_http_url(dest) {
                        let trimmed_alt = alt.trim();
                        if trimmed_alt.is_empty() {
                            out.push_str("[Image]");
                        } else {
                            out.push_str("[Image: ");
                            out.push_str(trimmed_alt);
                            out.push(']');
                        }
                        i = k;
                        continue;
                    }
                    if let Some(served) = pictures.get(dest) {
                        let at = j + 1 + segment[j + 1..k].find(dest).unwrap_or(0);
                        out.push_str(&segment[i..at]);
                        out.push_str(served);
                        out.push_str(&segment[at + dest.len()..k]);
                        i = k;
                        continue;
                    }
                }
            }
        }

        // Raw HTML `<img ...>` tag (single-line or multiline).
        if bytes[i] == b'<'
            && bytes.get(i + 1..i + 4).is_some_and(|t| t.eq_ignore_ascii_case(b"img"))
            && bytes.get(i + 4).is_some_and(|b| b.is_ascii_whitespace() || *b == b'/' || *b == b'>')
        {
            let mut k = i + 4;
            let mut quote: Option<u8> = None;
            let mut closed_tag = false;
            while k < bytes.len() {
                let b = bytes[k];
                match quote {
                    Some(q) if b == q => quote = None,
                    Some(_) => {}
                    None if b == b'"' || b == b'\'' => quote = Some(b),
                    None if b == b'>' => {
                        k += 1;
                        closed_tag = true;
                        break;
                    }
                    None => {}
                }
                k += 1;
            }
            if !closed_tag {
                // Unterminated `<img` is not a valid HTML tag; keep literal prefix without swallowing prose.
                out.push_str(&segment[i..i + 4]);
                i += 4;
                continue;
            }
            let tag = &segment[i..k];
            let Some(src) = img_tag_src(tag).filter(|src| is_safe_http_url(tag[src.clone()].trim())) else {
                out.push_str("[Image]");
                i = k;
                continue;
            };
            if let Some(served) = pictures.get(tag[src.clone()].trim()) {
                out.push_str(&tag[..src.start]);
                out.push_str(served);
                out.push_str(&tag[src.end..]);
            } else {
                out.push_str(tag);
            }
            i = k;
            continue;
        }

        let ch = segment[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Strips or neutralizes local/non-HTTP(S) image embeds (`file://`, `/abs/path`, relative paths)
/// from untrusted GitHub PR/Issue Markdown outside fenced code blocks and inline code spans, and
/// points the embeds in `pictures` where the host serves them.
pub(in crate::screens) fn sanitize_github_markdown(text: &str, pictures: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut plain = String::new();
    let mut fence: Option<(u8, usize)> = None;
    let flush_plain = |plain: &mut String, out: &mut String| {
        if !plain.is_empty() {
            out.push_str(&sanitize_markdown_segment_outside_code(plain, pictures));
            plain.clear();
        }
    };
    for (idx, line) in text.split('\n').enumerate() {
        let trimmed = line.trim_start();
        let leading = line.len() - trimmed.len();
        let mut is_fence_line = false;
        if leading <= 3 {
            let f_byte = trimmed.as_bytes().first().copied();
            if matches!(f_byte, Some(b'`' | b'~')) {
                let ch = f_byte.unwrap();
                let count = trimmed.bytes().take_while(|&b| b == ch).count();
                if count >= 3 {
                    match fence {
                        None => {
                            if ch != b'`' || !trimmed[count..].contains('`') {
                                fence = Some((ch, count));
                                is_fence_line = true;
                            }
                        }
                        Some((open_ch, open_count))
                            if open_ch == ch && count >= open_count && trimmed[count..].trim().is_empty() =>
                        {
                            fence = None;
                            is_fence_line = true;
                        }
                        Some(_) => {}
                    }
                }
            }
        }
        if is_fence_line || fence.is_some() {
            flush_plain(&mut plain, &mut out);
            if idx > 0 {
                out.push('\n');
            }
            out.push_str(line);
        } else {
            if idx > 0 {
                if plain.is_empty() && !out.is_empty() {
                    out.push('\n');
                } else {
                    plain.push('\n');
                }
            }
            plain.push_str(line);
        }
    }
    flush_plain(&mut plain, &mut out);
    out
}

pub(super) fn gh_markdown(host: Host, text: String, pictures: &Pictures) -> View {
    let sanitized = SharedString::from(sanitize_github_markdown(&text, pictures));
    view().child(dynamic(move || {
        provide_context(OpenLink(Rc::new(|url, _, _| {
            if is_safe_markdown_link_url(url) {
                drop(open_url(url.to_owned()));
            }
            true
        })));
        let words = sanitized.clone();
        reading_http_document(
            move || words.clone(),
            |_| {},
            |_| {},
            move |all, first| {
                let mut adjusted_first = 0usize;
                let mut filtered = Vec::new();
                for (idx, (name, src)) in all.into_iter().enumerate() {
                    if is_safe_http_url(&src) {
                        if idx == first {
                            adjusted_first = filtered.len();
                        }
                        filtered.push((name, src));
                    }
                }
                if !filtered.is_empty() {
                    host.show_pictures(filtered, adjusted_first, None);
                }
            },
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_img_and_ref_definitions_are_sanitized_without_mangling_valid_uploads() {
        let evil_img = "<img\nsrc=\"file:///etc/passwd\">";
        let clean_img = sanitize_github_markdown(evil_img, &BTreeMap::new());
        assert!(!clean_img.contains("file:///"), "multiline <img\\nsrc=file:///> bypassed sanitizer: {clean_img:?}");

        let evil_ref = "[x]:\nfile:///etc/passwd";
        let clean_ref = sanitize_github_markdown(evil_ref, &BTreeMap::new());
        assert!(clean_ref.starts_with("\\[x]:"), "multiline reference definition bypassed sanitizer: {clean_ref:?}");

        let good_multiline = "<img width=\"600\"\nsrc=\"https://example.com/a.png\" />";
        let clean_good = sanitize_github_markdown(good_multiline, &BTreeMap::new());
        assert!(
            !clean_good.starts_with("[Image]\n") && clean_good.contains("https://example.com/a.png"),
            "valid multiline GitHub <img> upload was mangled: {clean_good:?}"
        );

        let mut pictures = BTreeMap::new();
        pictures.insert("https://example.com/a.png".into(), "http://127.0.0.1:9999/a.png".into());
        let rewritten = sanitize_github_markdown(good_multiline, &pictures);
        assert!(
            rewritten.contains("http://127.0.0.1:9999/a.png"),
            "valid multiline GitHub <img> upload was not rewritten via pictures map: {rewritten:?}"
        );
    }

    #[test]
    fn blockquote_ref_defs_and_whitespace_blank_line_backticks_cannot_bypass_sanitizer() {
        // CommonMark container reference definition inside a blockquote.
        let quoted_ref = "> ![secret][x]\n>\n> [x]: file:///etc/passwd";
        let clean_quoted = sanitize_github_markdown(quoted_ref, &BTreeMap::new());
        assert!(
            clean_quoted.contains("> \\[x]:"),
            "blockquote reference definition bypassed sanitizer: {clean_quoted:?}"
        );

        // Unclosed backtick before a whitespace-only blank line must NOT swallow a following image.
        let blank_line_ticks = "`open\n   \n![leak](file:///etc/passwd)\n`";
        let clean_ticks = sanitize_github_markdown(blank_line_ticks, &BTreeMap::new());
        assert!(
            !clean_ticks.contains("file:///etc/passwd") && clean_ticks.contains("[Image: leak]"),
            "whitespace-only blank line allowed backtick bypass: {clean_ticks:?}"
        );

        // Unterminated `<img` must not consume subsequent Markdown prose.
        let unterminated = "Look at <img src=\"broken\nand keep this prose intact.";
        let clean_unterm = sanitize_github_markdown(unterminated, &BTreeMap::new());
        assert!(
            clean_unterm.contains("and keep this prose intact."),
            "unterminated <img swallowed following prose: {clean_unterm:?}"
        );
    }
}
