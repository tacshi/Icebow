//! Streaming extraction of inline Codex directives and wrappers from assistant message text:
//!
//! - `::browser-complete{title="..."}` (or single-colon) → `StepKind::Web` step
//! - `::code-comment[label]{title="..." path="..." start="..." end="..." priority="..." body="..."}`
//!   → `StepKind::Comment` step (with clickable file reference and expandable comment body)
//! - `::automation-update[label]{title="..." summary="..." status="..."}`
//!   → `StepKind::Automation` step
//! - `:codex-file-citation{path="..." line|start|end="..."}` (1 or 2 colons)
//!   → inline Markdown file chip (`[@name](path)`)
//! - `<proposed_plan>...</proposed_plan>` → `Proposal`
//!
//! Directives inside Markdown code spans or fenced code blocks are left untouched verbatim, and
//! any text before, between, after, or inside an incomplete/malformed directive is never dropped.

use std::collections::VecDeque;

use icebow_proto::{StepDetail, StepFile, StepKind};

use super::{STEP, line};

const MAX_DIRECTIVE_LEN: usize = 2048;
const MAX_PROPOSED_PLAN_LEN: usize = 128 * 1024;
pub(super) const PROPOSED_PLAN_OPEN: &str = "<proposed_plan>";
const PROPOSED_PLAN_CLOSE: &str = "</proposed_plan>";

const COLON_DIRECTIVES: [(&str, DirectiveKind); 4] = [
    ("browser-complete", DirectiveKind::BrowserComplete),
    ("codex-file-citation", DirectiveKind::FileCitation),
    ("code-comment", DirectiveKind::CodeComment),
    ("automation-update", DirectiveKind::AutomationUpdate),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirectiveKind {
    BrowserComplete,
    FileCitation,
    CodeComment,
    AutomationUpdate,
}

/// A step extracted from an inline Codex directive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectiveStep {
    pub(crate) text: String,
    pub(crate) detail: StepDetail,
}

/// One piece yielded while scanning assistant message text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Piece {
    /// Confirmed prose text to append verbatim (including inline rewrites such as file chips).
    Text(String),
    /// A step extracted from an inline directive.
    Step(Box<DirectiveStep>),
    /// A `<proposed_plan>...</proposed_plan>` block extracted from assistant prose.
    Proposal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Completed {
    InlineText(String),
    Step(Box<DirectiveStep>),
    Proposal(String),
    Strip,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
enum MatchState {
    Partial,
    Complete(Completed),
    Invalid,
}

#[derive(Debug, Clone)]
struct CodeState {
    line_start: bool,
    leading_spaces: u8,
    fence: Option<(char, usize)>,
    close_run: usize,
    close_broken: bool,
    open_run: Option<(char, usize)>,
    opening_fence: Option<(char, usize)>,
    inline_code: usize,
    backtick_run: usize,
    cur_blank: bool,
}

impl Default for CodeState {
    fn default() -> Self {
        Self {
            line_start: true,
            leading_spaces: 0,
            fence: None,
            close_run: 0,
            close_broken: false,
            open_run: None,
            opening_fence: None,
            inline_code: 0,
            backtick_run: 0,
            cur_blank: true,
        }
    }
}

impl CodeState {
    fn in_code(&self) -> bool {
        self.fence.is_some()
            || self.opening_fence.is_some()
            || self.inline_code > 0
            || self.backtick_run > 0
            || matches!(self.open_run, Some(('`', _)))
    }

    /// Finalizes any accumulated backtick/tilde opening run when a non-matching character arrives,
    /// so `in_code()` reflects the exact state for `next`.
    fn flush_runs_before(&mut self, next: char) {
        if let Some((ch, count)) = self.open_run
            && ch != next
        {
            self.open_run = None;
            if count >= 3 {
                self.opening_fence = Some((ch, count));
            } else if ch == '`' {
                self.toggle_inline_code(count);
            }
            self.line_start = false;
        }
        if self.backtick_run > 0 && next != '`' {
            let count = std::mem::take(&mut self.backtick_run);
            if let Some(('`', open_count)) = self.opening_fence.take() {
                // CommonMark: backtick fence info strings cannot contain backticks, so this line
                // started an inline code span instead of a fenced code block.
                if count != open_count {
                    self.inline_code = open_count;
                }
            } else {
                self.toggle_inline_code(count);
            }
        }
    }

    fn toggle_inline_code(&mut self, count: usize) {
        if self.inline_code == 0 {
            self.inline_code = count;
        } else if self.inline_code == count {
            self.inline_code = 0;
        }
    }

    fn push(&mut self, ch: char) {
        if let Some((fence_ch, fence_len)) = self.fence {
            if ch == '\n' {
                if !self.close_broken && self.close_run >= fence_len {
                    self.fence = None;
                }
                self.line_start = true;
                self.leading_spaces = 0;
                self.close_run = 0;
                self.close_broken = false;
                self.cur_blank = true;
                return;
            }
            if ch == '\r' {
                return;
            }
            if self.line_start {
                if ch == ' ' && self.close_run == 0 && self.leading_spaces < 3 {
                    self.leading_spaces += 1;
                    return;
                }
                if ch == fence_ch && !self.close_broken {
                    self.close_run += 1;
                    return;
                }
                self.line_start = false;
            }
            if self.close_run >= fence_len && matches!(ch, ' ' | '\t') {
                return;
            }
            self.close_broken = true;
            return;
        }

        self.flush_runs_before(ch);

        if ch == '\n' {
            if let Some(opening) = self.opening_fence.take() {
                self.fence = Some(opening);
                self.close_run = 0;
                self.close_broken = false;
            } else if self.cur_blank {
                // Blank line resets any unclosed inline backtick so stray prose backticks cannot
                // disable directive extraction for the rest of the message.
                self.inline_code = 0;
            }
            self.line_start = true;
            self.leading_spaces = 0;
            self.cur_blank = true;
            return;
        }
        if ch == '\r' {
            return;
        }

        if self.line_start {
            if ch == ' ' && self.open_run.is_none() && self.leading_spaces < 3 {
                self.leading_spaces += 1;
                return;
            }
            if matches!(ch, '`' | '~') && self.inline_code == 0 && self.open_run.is_none_or(|(run_ch, _)| run_ch == ch)
            {
                let count = self.open_run.map_or(0, |(_, n)| n) + 1;
                self.open_run = Some((ch, count));
                self.cur_blank = false;
                return;
            }
            self.line_start = false;
        }

        if !matches!(ch, ' ' | '\t') {
            self.cur_blank = false;
        }
        if ch == '`' {
            self.backtick_run += 1;
        }
    }
}

/// Stateful scanner for streaming `agent_message_chunk` updates.
///
/// The caller owns the `pending` string (inside `Words`), ensuring that even if the turn is
/// interrupted, steered, or ended mid-chunk, any buffered candidate prefix is flushed intact.
#[derive(Debug, Clone, Default)]
pub(crate) struct DirectiveStream {
    code: CodeState,
    generation: u64,
    sep_after_strip: bool,
}

impl DirectiveStream {
    /// Resets Markdown code-block state whenever the backing `Words` buffer was cleared or taken
    /// (for example on a tool call, mid-turn steer, or new turn).
    pub(crate) fn sync_generation(&mut self, generation: u64) {
        if self.generation != generation {
            self.code = CodeState::default();
            self.generation = generation;
            self.sep_after_strip = false;
        }
    }

    /// Scans `chunk`, continuing from `pending`, returning ordered [`Piece`]s and updating
    /// `pending` with any incomplete trailing candidate prefix.
    pub(crate) fn push(&mut self, chunk: &str, pending: &mut String, had_committed_non_ws: bool) -> Vec<Piece> {
        let mut out = Vec::new();
        let mut text = String::new();
        let mut committed_non_ws = had_committed_non_ws;

        let flush_text = |text: &mut String, out: &mut Vec<Piece>| {
            if !text.is_empty() {
                out.push(Piece::Text(std::mem::take(text)));
            }
        };

        let feed_char = |this: &mut Self,
                         ch: char,
                         pending: &mut String,
                         text: &mut String,
                         out: &mut Vec<Piece>,
                         committed_non_ws: &mut bool| {
            // Stack-less re-scan queue used when a candidate prefix fails and we emit its first
            // character while re-checking the remaining suffix (e.g. `:::browser-complete{...}`).
            let mut queue = VecDeque::with_capacity(1);
            queue.push_back(ch);
            while let Some(c) = queue.pop_front() {
                if pending.is_empty() {
                    this.code.flush_runs_before(c);
                    if !this.code.in_code() && matches!(c, ':' | '<') {
                        pending.push(c);
                        continue;
                    }
                    if this.sep_after_strip {
                        this.sep_after_strip = false;
                        if *committed_non_ws && !c.is_whitespace() {
                            text.push(' ');
                        }
                    }
                    text.push(c);
                    *committed_non_ws = !c.is_whitespace();
                    this.code.push(c);
                    continue;
                }

                pending.push(c);
                match classify(pending) {
                    MatchState::Partial => {}
                    MatchState::Complete(completed) => {
                        pending.clear();
                        match completed {
                            Completed::InlineText(inline) => {
                                if this.sep_after_strip {
                                    this.sep_after_strip = false;
                                    if *committed_non_ws
                                        && inline.chars().next().is_some_and(|first| !first.is_whitespace())
                                    {
                                        text.push(' ');
                                    }
                                }
                                text.push_str(&inline);
                                if let Some(last) = inline.chars().next_back() {
                                    *committed_non_ws = !last.is_whitespace();
                                }
                                // Keep `code` state synchronized with the emitted plain Markdown link.
                                for ic in inline.chars() {
                                    this.code.push(ic);
                                }
                            }
                            Completed::Step(step) => {
                                flush_text(text, out);
                                this.sep_after_strip = false;
                                *committed_non_ws = false;
                                this.code = CodeState::default();
                                out.push(Piece::Step(step));
                            }
                            Completed::Proposal(plan) => {
                                flush_text(text, out);
                                this.sep_after_strip = false;
                                *committed_non_ws = false;
                                this.code = CodeState::default();
                                out.push(Piece::Proposal(plan));
                            }
                            Completed::Strip => {
                                if *committed_non_ws {
                                    this.sep_after_strip = true;
                                }
                            }
                        }
                    }
                    MatchState::Invalid => {
                        let first = pending.remove(0);
                        let rest = std::mem::take(pending);
                        if this.sep_after_strip {
                            this.sep_after_strip = false;
                            if *committed_non_ws && !first.is_whitespace() {
                                text.push(' ');
                            }
                        }
                        text.push(first);
                        *committed_non_ws = !first.is_whitespace();
                        this.code.push(first);
                        for rc in rest.chars().rev() {
                            queue.push_front(rc);
                        }
                    }
                }
            }
        };

        for ch in chunk.chars() {
            feed_char(self, ch, pending, &mut text, &mut out, &mut committed_non_ws);
        }
        flush_text(&mut text, &mut out);
        out
    }
}

/// Parses a complete (non-streaming) assistant message into ordered [`Piece`]s without losing
/// any trailing incomplete prefix.
pub(crate) fn split_complete(input: &str) -> Vec<Piece> {
    let mut stream = DirectiveStream::default();
    let mut pending = String::new();
    let mut pieces = stream.push(input, &mut pending, false);
    if !pending.is_empty() {
        match pieces.last_mut() {
            Some(Piece::Text(tail)) => tail.push_str(&pending),
            _ => pieces.push(Piece::Text(pending)),
        }
    }
    pieces
}

fn classify(buf: &str) -> MatchState {
    if buf.starts_with('<') {
        return classify_proposed_plan(buf);
    }
    if buf.starts_with(':') {
        return classify_colon_directive(buf);
    }
    MatchState::Invalid
}

fn classify_proposed_plan(buf: &str) -> MatchState {
    if buf.len() <= PROPOSED_PLAN_OPEN.len() {
        return if PROPOSED_PLAN_OPEN.starts_with(buf) { MatchState::Partial } else { MatchState::Invalid };
    }
    if !buf.starts_with(PROPOSED_PLAN_OPEN) || buf.len() > MAX_PROPOSED_PLAN_LEN {
        return MatchState::Invalid;
    }
    let body = &buf[PROPOSED_PLAN_OPEN.len()..];
    // It is asked at each character, so the end can only have just come: to look for it from the start
    // each time would take ever longer.
    if let Some(plan) = body.strip_suffix(PROPOSED_PLAN_CLOSE) {
        let plan = plan.trim();
        if plan.is_empty() {
            return MatchState::Complete(Completed::Strip);
        }
        let plan = if plan.contains("codex-file-citation") { expand_file_citations(plan) } else { plan.to_owned() };
        return MatchState::Complete(Completed::Proposal(plan));
    }
    MatchState::Partial
}

fn expand_file_citations(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for piece in split_complete(input) {
        match piece {
            Piece::Text(text) => out.push_str(&text),
            Piece::Step(step) => out.push_str(&step.text),
            Piece::Proposal(inner) => out.push_str(&inner),
        }
    }
    out
}

fn classify_colon_directive(buf: &str) -> MatchState {
    if buf.len() > MAX_DIRECTIVE_LEN {
        return MatchState::Invalid;
    }
    let colons = buf.bytes().take_while(|b| *b == b':').count();
    if colons == 0 || colons > 2 {
        return MatchState::Invalid;
    }
    let after_colons = &buf[colons..];
    if after_colons.is_empty() {
        return MatchState::Partial;
    }

    // Scan directive name until `[` or `{`.
    let delim = after_colons.find(['[', '{']);
    let Some(delim_idx) = delim else {
        // Still reading the directive name; verify it is a prefix of at least one known directive.
        let could_match = COLON_DIRECTIVES.iter().any(|(name, _)| name.starts_with(after_colons));
        return if could_match { MatchState::Partial } else { MatchState::Invalid };
    };

    let name = &after_colons[..delim_idx];
    let Some((_, kind)) = COLON_DIRECTIVES.iter().find(|(known, _)| *known == name) else {
        return MatchState::Invalid;
    };

    let mut rest = &after_colons[delim_idx..];
    let mut label: Option<&str> = None;
    if let Some(after_bracket) = rest.strip_prefix('[') {
        if let Some(nl) = after_bracket.find(['\n', '\r']) {
            let _ = nl;
            return MatchState::Invalid;
        }
        let Some(close_bracket) = after_bracket.find(']') else {
            return MatchState::Partial;
        };
        label = Some(&after_bracket[..close_bracket]);
        rest = &after_bracket[close_bracket + 1..];
        if rest.is_empty() {
            return MatchState::Partial;
        }
    }

    let Some(body) = rest.strip_prefix('{') else {
        return MatchState::Invalid;
    };

    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in body.char_indices() {
        if matches!(ch, '\n' | '\r') {
            return MatchState::Invalid;
        }
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(q) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
        } else if matches!(ch, '"' | '\'') {
            quote = Some(ch);
        } else if ch == '}' {
            let attrs = parse_attrs(&body[..idx]);
            return MatchState::Complete(build_directive(*kind, label, &attrs));
        }
    }
    MatchState::Partial
}

fn build_directive(kind: DirectiveKind, label: Option<&str>, attrs: &[(String, String)]) -> Completed {
    let attr = |key: &str| {
        attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.trim()).filter(|v| !v.is_empty())
    };
    let label = label.map(str::trim).filter(|s| !s.is_empty());

    match kind {
        DirectiveKind::BrowserComplete => {
            let Some(raw) = attr("title").or(label) else {
                return Completed::Strip;
            };
            let text = line(raw, STEP);
            if text.is_empty() {
                return Completed::Strip;
            }
            Completed::Step(Box::new(DirectiveStep {
                text,
                detail: StepDetail { kind: Some(StepKind::Web), ..StepDetail::default() },
            }))
        }
        DirectiveKind::FileCitation => {
            let Some(raw_path) = attr("path").or_else(|| attr("file")) else {
                return label.map(|l| Completed::InlineText(l.to_owned())).unwrap_or(Completed::Strip);
            };
            let path = normalize_file_path(raw_path);
            if path.is_empty() {
                return label.map(|l| Completed::InlineText(l.to_owned())).unwrap_or(Completed::Strip);
            }
            let lines = parse_line_range(attr("line"), attr("start"), attr("end"), attr("lines"));
            let base = path.rsplit(['/', '\\']).next().unwrap_or(&path);
            let display = match lines {
                Some((s, e)) if s == e => format!("{base}:{s}"),
                Some((s, e)) => format!("{base}:{s}-{e}"),
                None => base.to_owned(),
            };
            let target = match lines {
                Some((s, e)) if s == e => format!("{path}#L{s}"),
                Some((s, e)) => format!("{path}#L{s}-L{e}"),
                None => path,
            };
            Completed::InlineText(format_file_chip(&display, &target))
        }
        DirectiveKind::CodeComment => {
            let raw_path = attr("path").or_else(|| attr("file")).map(normalize_file_path).filter(|p| !p.is_empty());
            let lines = parse_line_range(attr("line"), attr("start"), attr("end"), attr("lines"));
            let file = raw_path.as_ref().map(|path| StepFile { path: path.clone(), lines });
            let body = attr("body")
                .or_else(|| attr("comment"))
                .or_else(|| attr("message"))
                .or_else(|| attr("description"))
                .map(str::to_owned);
            let base_title = attr("title").or(label).map(str::to_owned).or_else(|| {
                raw_path.as_deref().map(|p| format!("Comment on {}", p.rsplit(['/', '\\']).next().unwrap_or(p)))
            });
            let Some(base_title) = base_title else {
                return Completed::Strip;
            };
            let titled = match attr("priority").and_then(format_priority) {
                Some(prio) if !base_title.to_ascii_uppercase().contains(&prio) => format!("[{prio}] {base_title}"),
                _ => base_title,
            };
            let text = line(&titled, STEP);
            if text.is_empty() {
                return Completed::Strip;
            }
            Completed::Step(Box::new(DirectiveStep {
                text,
                detail: StepDetail { kind: Some(StepKind::Comment), file, output: body, ..StepDetail::default() },
            }))
        }
        DirectiveKind::AutomationUpdate => {
            let raw = attr("title")
                .or_else(|| attr("summary"))
                .or_else(|| attr("name"))
                .or(label)
                .map(str::to_owned)
                .or_else(|| attr("status").map(|s| format!("Automation update: {s}")));
            let Some(raw) = raw else {
                return Completed::Strip;
            };
            let text = line(&raw, STEP);
            if text.is_empty() {
                return Completed::Strip;
            }
            let output = attr("details").or_else(|| attr("message")).map(str::to_owned);
            Completed::Step(Box::new(DirectiveStep {
                text,
                detail: StepDetail { kind: Some(StepKind::Automation), output, ..StepDetail::default() },
            }))
        }
    }
}

fn normalize_file_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let stripped = if let Some(rest) = trimmed.strip_prefix("file:///") {
        // Windows drive path (`file:///C:/...`) drops the leading slash; POSIX keeps `/...`.
        if rest.as_bytes().get(1) == Some(&b':') { rest.to_owned() } else { format!("/{rest}") }
    } else if let Some(rest) = trimmed.strip_prefix("file://") {
        rest.to_owned()
    } else {
        trimmed.to_owned()
    };
    stripped.replace('\\', "/")
}

/// Formats an Icebow clickable file chip link matching `src/timeline/naming.rs::file_written`:
/// `[@name](path)` (or `[@name](<path>)` when `path` contains whitespace or delimiter chars).
fn format_file_chip(name: &str, path: &str) -> String {
    let mut words = String::with_capacity(name.len() + 2);
    for letter in name.chars() {
        if matches!(letter, '\\' | '[' | ']') {
            words.push('\\');
        }
        words.push(letter);
    }
    if path.chars().any(|letter| letter.is_whitespace() || "()<>".contains(letter)) {
        let escaped = path.replace('<', "\\<").replace('>', "\\>");
        return format!("[@{words}](<{escaped}>)");
    }
    format!("[@{words}]({path})")
}

fn format_priority(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.chars().all(|c| c.is_ascii_digit()) {
        return Some(format!("P{trimmed}"));
    }
    Some(trimmed.to_ascii_uppercase())
}

fn parse_line_range(
    line_attr: Option<&str>,
    start_attr: Option<&str>,
    end_attr: Option<&str>,
    lines_attr: Option<&str>,
) -> Option<(u32, u32)> {
    let num = |s: &str| s.trim().trim_start_matches(['L', 'l']).parse::<u32>().ok().filter(|n| *n > 0);
    if let Some(start) = start_attr.and_then(num) {
        let end = end_attr.and_then(num).unwrap_or(start).max(start);
        return Some((start, end));
    }
    if let Some(single) = line_attr.and_then(num) {
        return Some((single, single));
    }
    let range = lines_attr?.trim();
    if let Some((a, b)) = range.split_once(['-', ':']) {
        let start = num(a)?;
        let end = num(b).unwrap_or(start).max(start);
        return Some((start, end));
    }
    num(range).map(|n| (n, n))
}

fn parse_attrs(attrs: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = attrs.trim();
    while !rest.is_empty() {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';'));
        if rest.is_empty() {
            break;
        }
        let key_end = rest.find(|c: char| c.is_whitespace() || matches!(c, '=' | ',' | ';')).unwrap_or(rest.len());
        let key = &rest[..key_end];
        rest = rest[key_end..].trim_start();
        let Some(after_eq) = rest.strip_prefix('=') else {
            continue;
        };
        rest = after_eq.trim_start();
        let (value, next) = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => match parse_quoted(&rest[q.len_utf8()..], q) {
                Some(parsed) => parsed,
                None => break,
            },
            Some(_) => {
                let end = rest.find(|c: char| c.is_whitespace() || matches!(c, ',' | ';')).unwrap_or(rest.len());
                (rest[..end].to_owned(), &rest[end..])
            }
            None => (String::new(), ""),
        };
        rest = next;
        if !key.is_empty() {
            out.push((key.to_owned(), value));
        }
    }
    out
}

fn parse_quoted(src: &str, quote: char) -> Option<(String, &str)> {
    let mut out = String::new();
    let mut escaped = false;
    for (idx, ch) in src.char_indices() {
        if escaped {
            out.push(match ch {
                'n' => '\n',
                't' => '\t',
                other => other,
            });
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == quote {
            return Some((out, &src[idx + quote.len_utf8()..]));
        }
        out.push(ch);
    }
    None
}
