//! Live spelling and grammar checking for the composer, backed by macOS's `NSSpellChecker`.
//!
//! Checks plain-text blocks of the ProseMirror document, skips code blocks, inline code, links,
//! chips, `@mentions`, URLs and file paths, draws red dotted underlines for spelling errors and
//! green dotted underlines for grammar issues, and supplies suggestions + Ignore/Learn actions
//! for the right-click menu.

use std::{collections::BTreeMap, ops::Range, sync::Arc};

use nsh_base::rich_editor::{
    formats::MarkdownNames,
    model::{Fragment, Node},
    state::{
        Decoration, DecorationSet, EditorState, EditorStateConfig, Plugin, PluginKey, PluginSpec, PluginState,
        TextSelection, Transaction,
    },
    view::EditorSession,
};
use serde_json::Value;
use tokio::sync::oneshot;

const SPELL_PLUGIN_KEY: &str = "composer-spellcheck";
const SPELL_META_KEY: &str = "composer-spellcheck-issues";

const SPELLING_CLASS: &str = "underline decoration-dotted decoration-destructive decoration-2 underline-offset-2";
const GRAMMAR_CLASS: &str = "underline decoration-dotted decoration-success decoration-2 underline-offset-2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum IssueKind {
    Spelling,
    Grammar,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CheckMode {
    /// Fast spelling-only check (e.g. triggered at word boundaries).
    SpellingOnly,
    /// Full spelling and grammar check (triggered on idle pause or explicit recheck).
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Issue {
    /// Document range (ProseMirror UTF-16 offsets: inclusive start, exclusive end).
    pub from: usize,
    pub to: usize,
    pub kind: IssueKind,
    /// The flagged word or phrase in the document.
    pub word: String,
    /// Optional human-readable grammar explanation from macOS (`NSGrammarUserDescription`).
    pub detail: Option<String>,
    /// Suggested replacements (grammar corrections come directly from macOS; spelling guesses
    /// are fetched on demand when opening the context menu).
    pub suggestions: Vec<String>,
    /// Text of the enclosing textblock and the issue's UTF-16 span within it, for context-aware
    /// spelling guesses.
    pub block_text: String,
    pub block_start: usize,
    pub block_len: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawIssue {
    /// UTF-16 offset within the checked block text.
    start: usize,
    /// UTF-16 end offset within the checked block text.
    end: usize,
    kind: IssueKind,
    detail: Option<String>,
    suggestions: Vec<String>,
}

/// Extracted plain text of one textblock with 1:1 UTF-16 alignment to ProseMirror positions.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CheckedBlock {
    /// ProseMirror position of the first character inside this textblock (`block_pos + 1`).
    content_start: usize,
    /// Plain text where every inline child contributes exactly `child.node_size()` UTF-16 units.
    text: String,
    /// UTF-16 length of `text`.
    utf16_len: usize,
    /// UTF-16 ranges in `text` that must never be underlined (inline code, links, chips, etc.).
    excluded: Vec<Range<usize>>,
}

#[derive(Debug, Clone, Default)]
struct SpellState {
    issues: Vec<Issue>,
}

/// ProseMirror plugin that stores the current spelling/grammar issues and emits inline
/// decorations (suppressing the word currently being typed at the caret).
pub(super) fn plugin() -> Plugin {
    Arc::new(SpellCheckPlugin)
}

struct SpellCheckPlugin;

impl PluginSpec for SpellCheckPlugin {
    fn key(&self) -> PluginKey {
        PluginKey::new(SPELL_PLUGIN_KEY)
    }

    fn init_state(&self, _config: &EditorStateConfig, _state: &EditorState) -> Option<PluginState> {
        Some(Arc::new(SpellState::default()))
    }

    fn apply_state(&self, tr: &Transaction, value: &PluginState, _old: &EditorState, new: &EditorState) -> PluginState {
        if let Some(fresh) = tr.get_meta_any::<Vec<Issue>>(SPELL_META_KEY) {
            return Arc::new(SpellState { issues: (*fresh).clone() });
        }
        if !tr.doc_changed() {
            return value.clone();
        }
        let Some(prev) = value.downcast_ref::<SpellState>() else {
            return Arc::new(SpellState::default());
        };
        if prev.issues.is_empty() {
            return value.clone();
        }
        let doc_size = new.doc().content().size();
        let mapping = &tr.mapping;
        let mut mapped = Vec::with_capacity(prev.issues.len());
        for issue in &prev.issues {
            let start = mapping.map_result(issue.from, 1);
            let end = mapping.map_result(issue.to, -1);
            if start.deleted || end.deleted || start.pos >= end.pos || end.pos > doc_size {
                continue;
            }
            // Drop the issue if its span length changed (the user edited inside the word).
            if end.pos - start.pos != issue.to - issue.from {
                continue;
            }
            let mut next = issue.clone();
            next.from = start.pos;
            next.to = end.pos;
            mapped.push(next);
        }
        Arc::new(SpellState { issues: mapped })
    }

    fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
        let spell = PluginKey::new(SPELL_PLUGIN_KEY).get_state::<SpellState>(state)?;
        if spell.issues.is_empty() {
            return Some(DecorationSet::empty());
        }
        let sel = state.selection();
        let active_token = sel.empty().then(|| active_token_range(state.doc(), sel.head())).flatten();
        let mut decorations = Vec::with_capacity(spell.issues.len());
        for issue in &spell.issues {
            // Suppress underline while the caret is inside or immediately attached to the token
            // being typed (matching native macOS NSTextView behavior, and avoiding flashes mid-token
            // on contractions/paths like `don't` or `src/foo`).
            if let Some(ref token) = active_token
                && issue.from <= token.end
                && issue.to >= token.start
            {
                continue;
            }
            let class = match issue.kind {
                IssueKind::Spelling => SPELLING_CLASS,
                IssueKind::Grammar => GRAMMAR_CLASS,
            };
            let mut attrs = BTreeMap::new();
            attrs.insert("class".to_owned(), Value::from(class));
            decorations.push(Decoration::inline(issue.from, issue.to, attrs));
        }
        Some(DecorationSet::create(state.doc(), decorations))
    }
}

/// Returns the spell/grammar issue covering document position `pos`, if any.
pub(super) fn issue_at(state: &EditorState, pos: usize) -> Option<Issue> {
    let spell = PluginKey::new(SPELL_PLUGIN_KEY).get_state::<SpellState>(state)?;
    spell.issues.iter().find(|issue| pos >= issue.from && pos <= issue.to).cloned()
}

/// Applies fresh `issues` to `session` without adding an entry to the undo history.
pub(super) fn apply_issues(session: &EditorSession, issues: Vec<Issue>) {
    let state = session.state();
    let unchanged = PluginKey::new(SPELL_PLUGIN_KEY)
        .get_state::<SpellState>(&state)
        .is_some_and(|current| current.issues == issues);
    if unchanged {
        return;
    }
    let mut tr = state.tr();
    tr.set_meta_any(SPELL_META_KEY, Arc::new(issues));
    tr.set_add_to_history(false);
    let _ = session.dispatch(tr);
}

/// Replaces only spelling issues in `session`, preserving any existing grammar issues until the
/// next full check runs.
pub(super) fn apply_spelling_issues(session: &EditorSession, spelling: Vec<Issue>) {
    let state = session.state();
    let mut merged: Vec<Issue> = PluginKey::new(SPELL_PLUGIN_KEY)
        .get_state::<SpellState>(&state)
        .map(|current| current.issues.iter().filter(|i| i.kind == IssueKind::Grammar).cloned().collect())
        .unwrap_or_default();
    merged.extend(spelling);
    merged.sort_by_key(|i| (i.from, i.to));
    apply_issues(session, merged);
}

/// Returns `true` when the selection is a collapsed caret positioned immediately after a word
/// boundary (whitespace, sentence/clause punctuation, or start of a new line/block) — not
/// mid-word punctuation like `'`, `-`, `_`, or `/`.
pub(super) fn caret_after_boundary(state: &EditorState) -> bool {
    let sel = state.selection();
    if !sel.empty() {
        return false;
    }
    let Ok(rp) = state.doc().resolve(sel.head()) else {
        return false;
    };
    if !rp.parent().is_textblock() {
        return false;
    }
    if rp.parent_offset == 0 {
        return true;
    }
    match rp.node_before() {
        Some(node) if node.text().is_some() => {
            node.text().and_then(|t| t.chars().next_back()).is_some_and(is_word_boundary_char)
        }
        Some(node) => node.ty().name() == MarkdownNames::default().hard_break,
        None => false,
    }
}

fn is_word_boundary_char(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '.' | '!' | '?' | ',' | ';' | ':')
}

/// Returns the document range of the non-boundary token surrounding `head` in its textblock.
/// When `head` is surrounded by boundary characters (e.g. after a space or period), returns an
/// empty range `head..head` so previously completed words are not suppressed.
fn active_token_range(doc: &Node, head: usize) -> Option<Range<usize>> {
    let rp = doc.resolve(head).ok()?;
    let parent = rp.parent();
    if !parent.is_textblock() {
        return None;
    }
    let cursor_u16 = rp.parent_offset;
    let content_start = head.checked_sub(cursor_u16)?;

    // Build a 1:1 UTF-16-aligned string for this textblock (non-text inline nodes become spaces).
    let mut text = String::new();
    for i in 0..parent.child_count() {
        let child = parent.child(i);
        match child.text() {
            Some(words) => text.push_str(words),
            None => {
                for _ in 0..child.node_size() {
                    text.push(' ');
                }
            }
        }
    }

    // Collect (utf16_offset, char) for scanning left and right of `cursor_u16`.
    let mut start_u16 = cursor_u16;
    let mut end_u16 = cursor_u16;
    let mut u16_pos = 0usize;
    let mut chars_before: Vec<(usize, char)> = Vec::new();
    for ch in text.chars() {
        let len = ch.len_utf16();
        if u16_pos + len <= cursor_u16 {
            chars_before.push((u16_pos, ch));
        } else if u16_pos >= cursor_u16 {
            if is_word_boundary_char(ch) {
                break;
            }
            end_u16 = u16_pos + len;
        }
        u16_pos += len;
    }
    for (pos, ch) in chars_before.into_iter().rev() {
        if is_word_boundary_char(ch) {
            break;
        }
        start_u16 = pos;
    }
    Some((content_start + start_u16)..(content_start + end_u16))
}

/// Replaces `issue.from..issue.to` with `replacement`, preserving inline marks on that span.
pub(super) fn replace_issue(session: &EditorSession, issue: &Issue, replacement: &str) -> bool {
    let state = session.state();
    let doc = state.doc();
    if issue.from >= issue.to || issue.to > doc.content().size() {
        return false;
    }
    let marks = doc
        .resolve(issue.from)
        .ok()
        .map(|rp| {
            // Prefer marks of the text node right after `from` so bold/italic styling is kept.
            rp.node_after().map(|node| node.marks().to_vec()).unwrap_or_else(|| rp.marks().to_vec())
        })
        .unwrap_or_default();
    let schema = state.schema();
    let nodes =
        if replacement.is_empty() { Fragment::empty() } else { Fragment::from(vec![schema.text(replacement, marks)]) };
    let mut tr = state.tr();
    if tr.replace_with(issue.from, issue.to, nodes).is_err() {
        return false;
    }
    let caret = issue.from + utf16_len(replacement);
    let sel = TextSelection::create(tr.doc(), caret, None);
    tr.set_selection(sel);
    session.dispatch(tr).is_ok()
}

/// A check of a document's textblocks handed to the system checker, which answers off the main
/// thread so typing never waits on it.
pub(super) struct Check {
    blocks: Vec<CheckedBlock>,
    answers: Vec<oneshot::Receiver<Vec<RawIssue>>>,
}

impl Check {
    /// The issues found, once the checker has answered for every block.
    pub(super) async fn issues(self) -> Vec<Issue> {
        let mut raws = Vec::with_capacity(self.answers.len());
        for answer in self.answers {
            raws.push(answer.await.unwrap_or_default());
        }
        issues_of(self.blocks, raws)
    }

    #[cfg(all(test, target_os = "macos"))]
    fn wait(self) -> Vec<Issue> {
        let raws = self.answers.into_iter().map(|answer| answer.blocking_recv().unwrap_or_default()).collect();
        issues_of(self.blocks, raws)
    }
}

/// Asks `checker` to check every eligible textblock in `doc`.
pub(super) fn check_doc(doc: &Node, checker: &Checker, mode: CheckMode) -> Check {
    const MAX_CHECKED_UTF16: usize = 8_192;
    let mut blocks = Vec::new();
    if checker.is_enabled() {
        let mut checked_utf16 = 0usize;
        for block in extract_blocks(doc) {
            if block.text.trim().is_empty() {
                continue;
            }
            if checked_utf16 >= MAX_CHECKED_UTF16 {
                break;
            }
            checked_utf16 = checked_utf16.saturating_add(block.utf16_len);
            blocks.push(block);
        }
    }
    let answers = blocks.iter().map(|block| checker.request(&block.text, mode)).collect();
    Check { blocks, answers }
}

fn issues_of(blocks: Vec<CheckedBlock>, raws: Vec<Vec<RawIssue>>) -> Vec<Issue> {
    let mut out = Vec::new();
    for (block, raw) in blocks.into_iter().zip(raws) {
        for item in raw {
            if item.start >= item.end || item.end > block.utf16_len {
                continue;
            }
            if block.excluded.iter().any(|ex| item.start < ex.end && item.end > ex.start) {
                continue;
            }
            let Some(word) = slice_utf16(&block.text, item.start, item.end) else {
                continue;
            };
            if word.trim().is_empty() {
                continue;
            }
            out.push(Issue {
                from: block.content_start + item.start,
                to: block.content_start + item.end,
                kind: item.kind,
                word: word.to_owned(),
                detail: item.detail,
                suggestions: item.suggestions,
                block_text: block.text.clone(),
                block_start: item.start,
                block_len: item.end - item.start,
            });
        }
    }
    out
}

/// Extracts checkable textblocks from `doc`, recording excluded ranges (inline code, links,
/// inline atom chips, `@mentions`, URLs, and path-like tokens).
fn extract_blocks(doc: &Node) -> Vec<CheckedBlock> {
    let names = MarkdownNames::default();
    let mut blocks = Vec::new();
    doc.descendants(&mut |node, pos, _, _| {
        if !node.is_textblock() {
            return true;
        }
        if node.ty().spec().code {
            return false;
        }
        let mut text = String::new();
        let mut utf16_at = 0usize;
        let mut excluded: Vec<Range<usize>> = Vec::new();
        for i in 0..node.child_count() {
            let child = node.child(i);
            let size = child.node_size();
            match child.text() {
                Some(words) => {
                    let skip = child.marks().iter().any(|mark| {
                        let name = mark.ty.name();
                        name == names.code || name == names.link
                    });
                    if skip {
                        excluded.push(utf16_at..utf16_at + size);
                    } else {
                        collect_token_exclusions(words, utf16_at, &mut excluded);
                    }
                    text.push_str(words);
                    utf16_at += size;
                }
                None => {
                    if child.ty().name() == names.hard_break {
                        text.push('\n');
                    } else {
                        // Inline atom (session/file/role chip): 1 UTF-16 unit placeholder.
                        text.push('\u{fffc}');
                        excluded.push(utf16_at..utf16_at + size);
                    }
                    utf16_at += size;
                }
            }
        }
        blocks.push(CheckedBlock { content_start: pos + 1, text, utf16_len: utf16_at, excluded });
        false
    });
    blocks
}

/// Marks technical tokens inside plain text (`@mentions`, URLs, `/paths` or `dir/file` paths) as
/// excluded so the spellchecker doesn't underline handles, URLs, or file paths.
fn collect_token_exclusions(words: &str, base_utf16: usize, out: &mut Vec<Range<usize>>) {
    let mut byte_idx = 0;
    let mut utf16_idx = base_utf16;
    while byte_idx < words.len() {
        let rest = &words[byte_idx..];
        if let Some(ch) = rest.chars().next()
            && ch.is_whitespace()
        {
            byte_idx += ch.len_utf8();
            utf16_idx += ch.len_utf16();
            continue;
        }
        let token_len_bytes = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let token = &rest[..token_len_bytes];
        let token_len_utf16 = utf16_len(token);
        if should_exclude_token(token) {
            out.push(utf16_idx..utf16_idx + token_len_utf16);
        }
        byte_idx += token_len_bytes;
        utf16_idx += token_len_utf16;
    }
}

fn should_exclude_token(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';'));
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('@') && trimmed.len() > 1 {
        return true;
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") || trimmed.starts_with("file://") {
        return true;
    }
    // File paths like `src/ui/line/composer.rs` or `/Users/...` (at least one `/` with
    // non-empty path characters around it, not just `and/or`).
    if trimmed.starts_with('/') && trimmed.len() > 1 {
        return true;
    }
    if trimmed.contains('/') && trimmed.contains('.') {
        return true;
    }
    false
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

fn slice_utf16(text: &str, start: usize, end: usize) -> Option<&str> {
    if start > end {
        return None;
    }
    let mut utf16 = 0;
    let mut byte_start = None;
    let mut byte_end = None;
    for (idx, ch) in text.char_indices() {
        if utf16 == start {
            byte_start = Some(idx);
        }
        if utf16 == end {
            byte_end = Some(idx);
            break;
        }
        utf16 += ch.len_utf16();
    }
    if byte_start.is_none() && utf16 == start {
        byte_start = Some(text.len());
    }
    if byte_end.is_none() && utf16 == end {
        byte_end = Some(text.len());
    }
    Some(&text[byte_start?..byte_end?])
}

#[cfg(target_os = "macos")]
mod platform {
    use std::{ptr::NonNull, sync::Mutex};

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2_app_kit::NSSpellChecker;
    use objc2_foundation::{
        NSArray, NSGrammarCorrections, NSGrammarRange, NSGrammarUserDescription, NSInteger, NSOrthography, NSRange,
        NSString, NSTextCheckingResult, NSTextCheckingType, NSTextCheckingTypes, NSValue,
    };
    use tokio::sync::oneshot;

    use super::{CheckMode, IssueKind, RawIssue};

    const MAX_GUESSES: usize = 6;

    pub struct Checker {
        tag: NSInteger,
    }

    impl Checker {
        pub fn new() -> Self {
            let tag = NSSpellChecker::uniqueSpellDocumentTag();
            Self { tag }
        }

        pub fn is_enabled(&self) -> bool {
            true
        }

        /// Asks the system checker to check `text`; it answers on a background queue, so checking
        /// (grammar especially) never blocks typing on the main thread.
        pub(super) fn request(&self, text: &str, mode: CheckMode) -> oneshot::Receiver<Vec<RawIssue>> {
            let (answer, answered) = oneshot::channel();
            let ns = NSString::from_str(text);
            let len = ns.length();
            if len == 0 {
                let _ = answer.send(Vec::new());
                return answered;
            }
            let answer = Mutex::new(Some(answer));
            let handler = RcBlock::new(
                move |_: NSInteger,
                      results: NonNull<NSArray<NSTextCheckingResult>>,
                      _: NonNull<NSOrthography>,
                      _: NSInteger| {
                    // SAFETY: `results` is valid until this completion block returns.
                    let results = unsafe { results.as_ref() };
                    if let Some(answer) = answer.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        let _ = answer.send(raw_issues(results));
                    }
                },
            );
            let checker = NSSpellChecker::sharedSpellChecker();
            // SAFETY: NSSpellChecker's documented asynchronous API; it keeps `ns` and runs the
            // completion block once, on a background queue.
            unsafe {
                checker.requestCheckingOfString_range_types_options_inSpellDocumentWithTag_completionHandler(
                    &ns,
                    NSRange::new(0, len),
                    types(mode),
                    None,
                    self.tag,
                    Some(&handler),
                );
            }
            answered
        }

        pub fn guesses(&self, block_text: &str, start_utf16: usize, len_utf16: usize) -> Vec<String> {
            if len_utf16 == 0 {
                return Vec::new();
            }
            let ns = NSString::from_str(block_text);
            if start_utf16 + len_utf16 > ns.length() {
                return Vec::new();
            }
            let checker = NSSpellChecker::sharedSpellChecker();
            let Some(guesses): Option<Retained<NSArray<NSString>>> = checker
                .guessesForWordRange_inString_language_inSpellDocumentWithTag(
                    NSRange::new(start_utf16, len_utf16),
                    &ns,
                    None,
                    self.tag,
                )
            else {
                return Vec::new();
            };
            guesses.iter().take(MAX_GUESSES).map(|s| s.to_string()).collect()
        }

        pub fn ignore_word(&self, word: &str) {
            if word.is_empty() {
                return;
            }
            let checker = NSSpellChecker::sharedSpellChecker();
            checker.ignoreWord_inSpellDocumentWithTag(&NSString::from_str(word), self.tag);
        }

        pub fn learn_word(&self, word: &str) {
            if word.is_empty() {
                return;
            }
            let checker = NSSpellChecker::sharedSpellChecker();
            checker.learnWord(&NSString::from_str(word));
        }
    }

    impl Drop for Checker {
        fn drop(&mut self) {
            if NSSpellChecker::sharedSpellCheckerExists() {
                NSSpellChecker::sharedSpellChecker().closeSpellDocumentWithTag(self.tag);
            }
        }
    }

    fn types(mode: CheckMode) -> NSTextCheckingTypes {
        let spelling = NSTextCheckingType::Orthography.0 | NSTextCheckingType::Spelling.0;
        match mode {
            CheckMode::SpellingOnly => spelling,
            CheckMode::Full => spelling | NSTextCheckingType::Grammar.0,
        }
    }

    fn raw_issues(results: &NSArray<NSTextCheckingResult>) -> Vec<RawIssue> {
        let mut out = Vec::new();
        for result in results.iter() {
            let kind = result.resultType();
            if kind == NSTextCheckingType::Spelling {
                let r = result.range();
                if r.length > 0 {
                    out.push(RawIssue {
                        start: r.location,
                        end: r.location + r.length,
                        kind: IssueKind::Spelling,
                        detail: None,
                        suggestions: Vec::new(),
                    });
                }
            } else if kind == NSTextCheckingType::Grammar {
                let base = result.range();
                let mut pushed_detail = false;
                if let Some(details) = result.grammarDetails() {
                    for dict in details.iter() {
                        let detail_range = unsafe {
                            dict.objectForKey(NSGrammarRange)
                                .and_then(|obj| obj.downcast::<NSValue>().ok())
                                .map(|val| val.rangeValue())
                        };
                        let (start, end) = match detail_range {
                            Some(dr) if dr.length > 0 => {
                                (base.location + dr.location, base.location + dr.location + dr.length)
                            }
                            _ if base.length > 0 => (base.location, base.location + base.length),
                            _ => continue,
                        };
                        let detail = unsafe {
                            dict.objectForKey(NSGrammarUserDescription)
                                .and_then(|obj| obj.downcast::<NSString>().ok())
                                .map(|s| s.to_string())
                                .filter(|s| !s.trim().is_empty())
                        };
                        let suggestions = unsafe {
                            dict.objectForKey(NSGrammarCorrections)
                                .and_then(|obj| obj.downcast::<NSArray>().ok())
                                .map(|arr| {
                                    let mut list = Vec::new();
                                    for item in arr.iter() {
                                        if let Ok(s) = item.downcast::<NSString>() {
                                            let text = s.to_string();
                                            if !text.is_empty() && !list.contains(&text) {
                                                list.push(text);
                                            }
                                        }
                                        if list.len() >= MAX_GUESSES {
                                            break;
                                        }
                                    }
                                    list
                                })
                                .unwrap_or_default()
                        };
                        out.push(RawIssue { start, end, kind: IssueKind::Grammar, detail, suggestions });
                        pushed_detail = true;
                    }
                }
                if !pushed_detail && base.length > 0 {
                    out.push(RawIssue {
                        start: base.location,
                        end: base.location + base.length,
                        kind: IssueKind::Grammar,
                        detail: None,
                        suggestions: Vec::new(),
                    });
                }
            }
        }
        out
    }
}

#[cfg(not(target_os = "macos"))]
mod platform {
    use tokio::sync::oneshot;

    use super::{CheckMode, RawIssue};

    pub struct Checker;

    impl Checker {
        pub fn new() -> Self {
            Self
        }

        pub fn is_enabled(&self) -> bool {
            false
        }

        pub(super) fn request(&self, _text: &str, _mode: CheckMode) -> oneshot::Receiver<Vec<RawIssue>> {
            let (answer, answered) = oneshot::channel();
            let _ = answer.send(Vec::new());
            answered
        }

        pub fn guesses(&self, _block_text: &str, _start_utf16: usize, _len_utf16: usize) -> Vec<String> {
            Vec::new()
        }

        pub fn ignore_word(&self, _word: &str) {}

        pub fn learn_word(&self, _word: &str) {}
    }
}

pub(super) use platform::Checker;

#[cfg(test)]
mod tests {
    use super::*;
    use nsh_base::rich_editor::{
        extensions::{ExtensionManager, kit},
        state::{EditorStateConfig, TextSelection},
    };

    fn test_schema() -> nsh_base::rich_editor::model::Schema {
        let kit = kit::starter_kit_extensions().into_iter().filter(|(name, _)| *name != "typography");
        ExtensionManager::with_core(kit.map(|(_, ext)| ext).collect()).expect("starter kit").schema().clone()
    }

    fn doc_with_paragraph(schema: &nsh_base::rich_editor::model::Schema, text: &str) -> Node {
        let content =
            if text.is_empty() { Fragment::empty() } else { Fragment::from(vec![schema.text(text, Vec::new())]) };
        let p = schema.node("paragraph", None, content, Vec::new()).unwrap();
        schema.node("doc", None, Fragment::from(vec![p]), Vec::new()).unwrap()
    }

    #[test]
    fn excludes_mentions_urls_and_paths() {
        let mut ex = Vec::new();
        collect_token_exclusions(
            "Check @granualarity and https://exampel.com/foo and src/ui/line/composer.rs please",
            0,
            &mut ex,
        );
        let text = "Check @granualarity and https://exampel.com/foo and src/ui/line/composer.rs please";
        let excluded_tokens: Vec<&str> = ex.iter().map(|r| slice_utf16(text, r.start, r.end).unwrap()).collect();
        assert_eq!(excluded_tokens, vec!["@granualarity", "https://exampel.com/foo", "src/ui/line/composer.rs"]);
    }

    #[test]
    fn suppresses_active_word_at_caret_and_shows_when_caret_moves() {
        let schema = test_schema();
        let doc = doc_with_paragraph(&schema, "small time granualarity.");
        let state = EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(vec![plugin()])).unwrap();
        let session = EditorSession::new(state, Default::default());

        // "granualarity" starts at UTF-16 offset 11 inside the paragraph (doc pos 12..24).
        let issue = Issue {
            from: 12,
            to: 24,
            kind: IssueKind::Spelling,
            word: "granualarity".to_owned(),
            detail: None,
            suggestions: vec!["granularity".to_owned()],
            block_text: "small time granualarity.".to_owned(),
            block_start: 11,
            block_len: 12,
        };
        apply_issues(&session, vec![issue]);

        // Caret inside/at end of "granualarity" -> suppressed.
        let mut tr = session.state().tr();
        let sel = TextSelection::create(tr.doc(), 24, None);
        tr.set_selection(sel);
        session.dispatch(tr).unwrap();
        let decos = session.state().plugins()[0].decorations(&session.state()).unwrap();
        assert!(decos.is_empty());

        // Caret after '.' (pos 25) -> underlined!
        let mut tr = session.state().tr();
        let sel = TextSelection::create(tr.doc(), 25, None);
        tr.set_selection(sel);
        session.dispatch(tr).unwrap();
        let decos = session.state().plugins()[0].decorations(&session.state()).unwrap();
        assert_eq!(decos.iter().count(), 1);
        let d = decos.iter().next().unwrap();
        assert_eq!((d.from, d.to), (12, 24));
    }

    #[test]
    fn suppresses_active_token_across_mid_word_punctuation() {
        let schema = test_schema();
        let doc = doc_with_paragraph(&schema, "don'");
        let state = EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(vec![plugin()])).unwrap();
        let session = EditorSession::new(state, Default::default());

        // "don" is doc pos 1..4; caret is at pos 5 right after the apostrophe.
        let issue = Issue {
            from: 1,
            to: 4,
            kind: IssueKind::Spelling,
            word: "don".to_owned(),
            detail: None,
            suggestions: vec!["do".to_owned()],
            block_text: "don'".to_owned(),
            block_start: 0,
            block_len: 3,
        };
        apply_issues(&session, vec![issue]);

        let mut tr = session.state().tr();
        let sel = TextSelection::create(tr.doc(), 5, None);
        tr.set_selection(sel);
        session.dispatch(tr).unwrap();
        let decos = session.state().plugins()[0].decorations(&session.state()).unwrap();
        assert!(decos.is_empty(), "apostrophe should not unsuppress active token 'don\\''");
    }

    #[test]
    fn caret_after_boundary_distinguishes_word_boundaries_from_mid_word_punctuation() {
        let schema = test_schema();
        for (text, expected) in [
            ("hello ", true),
            ("hello.", true),
            ("hello,", true),
            ("hello?", true),
            ("hello!", true),
            ("don'", false),
            ("foo-", false),
            ("foo_", false),
            ("src/", false),
            ("hello", false),
        ] {
            let doc = doc_with_paragraph(&schema, text);
            let end_pos = 1 + utf16_len(text);
            let mut state =
                EditorState::create(EditorStateConfig::new(schema.clone()).doc(doc).plugins(vec![plugin()])).unwrap();
            let mut tr = state.tr();
            let sel = TextSelection::create(tr.doc(), end_pos, None);
            tr.set_selection(sel);
            state = state.apply(tr).unwrap();
            assert_eq!(caret_after_boundary(&state), expected, "unexpected caret_after_boundary for {text:?}");
        }
    }

    #[test]
    fn apply_spelling_issues_preserves_existing_grammar_issues() {
        let schema = test_schema();
        let doc = doc_with_paragraph(&schema, "This is an test granualarity ");
        let state = EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(vec![plugin()])).unwrap();
        let session = EditorSession::new(state, Default::default());

        let grammar = Issue {
            from: 9,
            to: 11,
            kind: IssueKind::Grammar,
            word: "an".to_owned(),
            detail: Some("Use 'a' before a consonant sound.".to_owned()),
            suggestions: vec!["a".to_owned()],
            block_text: "This is an test granualarity ".to_owned(),
            block_start: 8,
            block_len: 2,
        };
        apply_issues(&session, vec![grammar.clone()]);

        let spelling = Issue {
            from: 17,
            to: 29,
            kind: IssueKind::Spelling,
            word: "granualarity".to_owned(),
            detail: None,
            suggestions: vec!["granularity".to_owned()],
            block_text: "This is an test granualarity ".to_owned(),
            block_start: 16,
            block_len: 12,
        };
        apply_spelling_issues(&session, vec![spelling.clone()]);

        let st = session.state();
        assert_eq!(issue_at(&st, 10), Some(grammar));
        assert_eq!(issue_at(&st, 20), Some(spelling));
    }

    #[test]
    fn replace_issue_updates_document_and_places_caret() {
        let schema = test_schema();
        let doc = doc_with_paragraph(&schema, "small time granualarity.");
        let state = EditorState::create(EditorStateConfig::new(schema).doc(doc).plugins(vec![plugin()])).unwrap();
        let session = EditorSession::new(state, Default::default());
        let issue = Issue {
            from: 12,
            to: 24,
            kind: IssueKind::Spelling,
            word: "granualarity".to_owned(),
            detail: None,
            suggestions: vec!["granularity".to_owned()],
            block_text: "small time granualarity.".to_owned(),
            block_start: 11,
            block_len: 12,
        };
        assert!(replace_issue(&session, &issue, "granularity"));
        assert_eq!(session.state().doc().text_content(), "small time granularity.");
        assert_eq!(session.state().selection().head(), 23);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_spell_checker_flags_misspelling_and_suggests_correction() {
        let schema = test_schema();
        let doc = doc_with_paragraph(&schema, "We should keep locks in small time granualarity. Do you agree?");
        let checker = Checker::new();
        let issues = check_doc(&doc, &checker, CheckMode::Full).wait();
        let found = issues
            .iter()
            .find(|issue| issue.word == "granualarity" && issue.kind == IssueKind::Spelling)
            .expect("macOS NSSpellChecker should flag 'granualarity'");
        let guesses = checker.guesses(&found.block_text, found.block_start, found.block_len);
        assert!(guesses.iter().any(|g| g == "granularity"), "expected 'granularity' in guesses: {guesses:?}");

        // Ignoring the word removes it from subsequent checks for this tag.
        checker.ignore_word("granualarity");
        let after = check_doc(&doc, &checker, CheckMode::Full).wait();
        assert!(after.iter().all(|issue| issue.word != "granualarity"), "ignored word should no longer be flagged");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_grammar_checker_flags_grammar_issue() {
        let schema = test_schema();
        let doc = doc_with_paragraph(&schema, "This is an test. He went to the the store. I has a apple.");
        let checker = Checker::new();
        let spelling_only = check_doc(&doc, &checker, CheckMode::SpellingOnly).wait();
        assert!(
            spelling_only.iter().all(|i| i.kind == IssueKind::Spelling),
            "SpellingOnly mode should not return grammar issues, got: {spelling_only:?}"
        );
        let issues = check_doc(&doc, &checker, CheckMode::Full).wait();
        let grammar: Vec<&Issue> = issues.iter().filter(|i| i.kind == IssueKind::Grammar).collect();
        assert!(
            !grammar.is_empty(),
            "expected macOS NSSpellChecker to flag at least one grammar issue, got: {issues:?}"
        );
        assert!(
            grammar.iter().any(|g| g.word == "an" && g.suggestions.iter().any(|s| s == "a")),
            "expected grammar suggestion 'a' for 'an', got: {grammar:?}"
        );
        assert!(grammar.iter().any(|g| g.detail.is_some()), "expected macOS grammar description, got: {grammar:?}");
    }
}
