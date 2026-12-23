use crate::i18n::{Tr, tr};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use nsh_base::{
    rich_editor::{
        commands::{BoxCommand, chain_commands},
        extensions::{
            Extension, ExtensionManager,
            keymap::keymap,
            kit,
            markdown::{MarkdownOptions, markdown},
        },
        formats::{DocFormat, MarkdownFormat, MarkdownNames},
        model::{AttrSpec, Attrs, Fragment, Mark, Node, NodeSpec, Schema, TextRender},
        state::{
            ClickEvent, EditorState, EditorStateConfig, KeyEvent, Plugin, PluginKey, PluginSpec, Selection,
            TextSelection, Transaction,
        },
        view::{
            EditorSession, NodeView, NodeViewCx, NodeViews, RichEditor, RichEditorApi, RichEditorClasses,
            RichEditorPastedFiles, SessionEventKind, rich_editor,
        },
    },
    theme,
};
use nsh_core::{overlay::OverlayAnchor, prelude::*};
use serde_json::Value;

use super::{
    Given, PASTED_MOST,
    mention::{ChipSurface, Fill, Naming, file_chip, role_chip, session_chip, source_chip},
    menu, pasted,
    spell::{self, IssueKind},
};
use crate::{
    timeline::naming::{self as names, FILE, HANDLE, ID, NAME, ON, PATH, PREFIX, ROLE, SESSION, SOURCE},
    ui::text::{STRONG, Type, label},
};

pub(super) struct Composer {
    pub draft: Signal<String>,
    pub returned: Signal<u64>,
    pub chose_files: Signal<u64>,
    pub blank: Signal<bool>,
    pub handle: LineField,
    pub on_files: Option<Rc<dyn Fn(Given)>>,
    /// What the words can name, to show the sessions they name as chips.
    pub naming: Option<Naming>,
    /// Whether live spelling and grammar checking is enabled (default `true` when omitted).
    pub spell_check: Option<Rc<dyn Fn() -> bool>>,
    /// Whether a prompt prediction is currently shown in the blank composer.
    pub has_prediction: Memo<bool>,
    /// Incremented when a desktop double-click on the blank composer accepts the prediction.
    pub accepted_prediction: Signal<u64>,
}

#[derive(Clone, Copy)]
pub struct LineField {
    /// What tells this Line's field and buttons from another's on the same screen.
    pub(super) id: &'static str,
    /// The locale key of what a screen reader calls the field.
    pub(super) name: &'static str,
    editor: ComponentRef<RichEditor>,
    session: Stored<Option<EditorSession>>,
    sync_draft: Stored<Option<Rc<dyn Fn()>>>,
    asked: Signal<Option<Asked>>,
    focused: Signal<bool>,
    composing: Signal<bool>,
    returns: Signal<bool>,
    mounted: Signal<bool>,
    wants_focus: Signal<bool>,
    /// How many lists of offers (`@` mentions, `/` commands) show under the Line now.
    offering: Signal<u32>,
    /// Counts software keyboard returns taken to pick the chosen offer.
    soft_picked: Signal<u64>,
}

impl Default for LineField {
    fn default() -> Self {
        Self::named("line", "app.ui_line.say_what_you_want")
    }
}

impl LineField {
    /// The field of a Line beside the main one: `id` for its field and buttons, and the locale key
    /// of its `name`.
    pub fn named(id: &'static str, name: &'static str) -> Self {
        Self {
            id,
            name,
            editor: component_ref(),
            session: stored(None),
            sync_draft: stored(None),
            asked: signal(None),
            focused: signal(false),
            composing: signal(false),
            returns: signal(false),
            mounted: signal(false),
            wants_focus: signal(false),
            offering: signal(0),
            soft_picked: signal(0),
        }
    }
}

impl LineField {
    /// Flushes any pending editor document changes into the bound `draft` signal before reading it.
    pub fn sync(&self) {
        if let Some(sync) = self.sync_draft.get() {
            sync();
        }
    }

    pub fn focus(&self) {
        if self.mounted.get_untracked()
            && let Some(editor) = self.editor.api::<RichEditorApi>()
        {
            editor.focus();
        } else {
            self.wants_focus.set(true);
        }
    }

    /// Drops keyboard focus (and any pending autofocus/restore) from the Line.
    pub fn blur(&self) {
        self.wants_focus.set(false);
        self.returns.set(false);
        if let Some(editor) = self.editor.api::<RichEditorApi>().filter(|_| self.focused.get_untracked()) {
            editor.blur();
        }
    }

    /// Whether the Line has the keyboard.
    pub fn is_focused(&self) -> bool {
        self.focused.get()
    }

    /// Whether the Line currently has an active IME composition.
    pub fn is_composing(&self) -> bool {
        self.composing.get()
    }

    /// What the words immediately before the caret ask to be offered, if anything.
    pub fn asked(&self) -> Option<Asked> {
        self.asked.get()
    }

    /// Replaces the `@` query or bare `w-` id at the caret (or inserts at the caret) with a session chip.
    pub fn insert_session(&self, id: &str, on: Option<&str>) -> bool {
        let Some(session) = self.session.get() else { return false };
        let on = on.map(|on| (ON, on));
        let given: Vec<(&str, &str)> = std::iter::once((ID, id)).chain(on).collect();
        let ok = insert_chip(&session, SESSION, &given);
        if ok {
            self.focus();
        }
        ok
    }

    /// Replaces the `@` query at the caret (or inserts at the caret) with a file chip.
    pub fn insert_file(&self, name: &str, path: &str) -> bool {
        let Some(session) = self.session.get() else { return false };
        let ok = insert_chip(&session, FILE, &[(PATH, path), (NAME, name)]);
        if ok {
            self.focus();
        }
        ok
    }

    /// Replaces the `@` query at the caret (or inserts at the caret) with a `@role` chip.
    pub fn insert_role(&self, handle: &str) -> bool {
        let Some(session) = self.session.get() else { return false };
        let ok = insert_chip(&session, ROLE, &[(HANDLE, handle)]);
        if ok {
            self.focus();
        }
        ok
    }

    /// Replaces `@<partial>` at the caret with `@<prefix>:` so the person can type a query.
    pub fn insert_source_prefix(&self, prefix: &str) -> bool {
        let Some(session) = self.session.get() else { return false };
        let state = session.state();
        let Some(found) = asked_at(&state) else { return false };
        let replacement = format!("@{prefix}:");
        let text_node = state.schema().text(&replacement, Vec::new());
        let caret = found.from + utf16_len(&replacement);
        let mut tr = state.tr();
        if tr.replace_with(found.from, found.to, Fragment::from(vec![text_node])).is_err() {
            return false;
        }
        let sel = TextSelection::create(tr.doc(), caret, None);
        tr.set_selection(sel);
        let ok = session.dispatch(tr).is_ok();
        if ok {
            self.focus();
        }
        ok
    }

    /// Replaces `@<prefix>:<query>` at the caret with an inline `@<prefix>:<id>` context chip.
    pub fn insert_source(&self, prefix: &str, id: &str) -> bool {
        let Some(session) = self.session.get() else { return false };
        let ok = insert_chip(&session, SOURCE, &[(PREFIX, prefix), (ID, id)]);
        if ok {
            self.focus();
        }
        ok
    }

    /// Makes the bindings `bind` makes, keys the Line takes ahead of the view with the focus (Tab
    /// for its suggestion, the arrows and Tab in its lists), only while it has the keyboard: while
    /// the terminal has it, they are its shell's.
    pub fn bind_while_focused(&self, bind: impl Fn() + 'static) {
        let focused = self.focused;
        effect(move || {
            if focused.get() {
                untracked(&bind);
            }
        });
    }

    /// A list of offers shows under the Line for as long as the calling scope lives: while one
    /// does, a software keyboard's return picks the chosen offer instead of adding a new line.
    pub(super) fn offers_shown(&self) {
        let offering = self.offering;
        offering.update(|n| *n += 1);
        cleanup(move || {
            if let Some(n) = untracked(|| offering.try_get()) {
                let _ = offering.try_set(n.saturating_sub(1));
            }
        });
    }

    /// Counts software keyboard returns that asked to pick the chosen offer.
    pub(super) fn soft_picked(&self) -> u64 {
        self.soft_picked.get()
    }

    /// The keyboard went to another view (the terminal) while something covered the Line: it
    /// stays there when the cover goes, rather than coming back to the Line.
    pub fn let_go(&self) {
        self.returns.set(false);
    }

    pub fn covered(&self, covered: bool) {
        if !covered {
            if self.returns.get_untracked() {
                self.focus();
            }
            return;
        }
        let had = self.focused.get_untracked();
        self.returns.set(had);
        if let Some(editor) = self.editor.api::<RichEditorApi>().filter(|_| had) {
            editor.blur();
        }
    }
}

fn counts(times: Signal<u64>) -> BoxCommand {
    Arc::new(move |_: &EditorState, dispatch| {
        if dispatch.is_some() {
            times.update(|times| *times += 1);
        }
        true
    })
}

fn as_typed() -> &'static ExtensionManager {
    static KIT: OnceLock<ExtensionManager> = OnceLock::new();
    KIT.get_or_init(|| {
        let kit = kit::starter_kit_extensions().into_iter().filter(|(name, _)| *name != "typography");
        let named = [
            named_node(SESSION, &[ID, ON]),
            named_node(FILE, &[PATH, NAME]),
            named_node(ROLE, &[HANDLE]),
            named_node(SOURCE, &[PREFIX, ID]),
        ];
        ExtensionManager::with_core(kit.map(|(_, extension)| extension).chain(named).collect())
            .expect("the starter kit makes an editor")
    })
}

/// A node of what is written that names a session or a file, with attributes `keys`: one inline
/// atom, drawn as its chip ([`Chip`]) and written as words name it.
fn named_node(name: &'static str, keys: &'static [&'static str]) -> Extension {
    Extension::node(name, move |_| {
        let given = |key: &&str| {
            let mut given = AttrSpec::default();
            given.default = Some(Value::Null);
            ((*key).to_owned(), given)
        };
        let mut spec = NodeSpec::default();
        spec.group = Some("inline".into());
        spec.inline = true;
        spec.atom = true;
        spec.attrs = keys.iter().map(given).collect();
        spec.render_text = Some(TextRender::new(|node| written(node).unwrap_or_default()));
        spec
    })
}

/// How words name what `node` holds, a session or a file; `None` for any other node.
fn written(node: &Node) -> Option<String> {
    let given = |key: &str| node.attrs().get(key).and_then(Value::as_str);
    match node.ty().name() {
        SESSION => Some(names::session_written(given(ID)?, given(ON))),
        FILE => Some(names::file_written(given(NAME)?, given(PATH)?)),
        ROLE => Some(names::role_written(given(HANDLE)?)),
        SOURCE => Some(names::source_written(given(PREFIX)?, given(ID)?)),
        _ => None,
    }
}

/// A session or a file named in the Line, drawn as its chip: still, a part of the words.
struct Chip;

impl NodeView for Chip {
    fn create(&self, _: &NodeViewCx, node: &Node) -> AnyElement {
        let given = |key: &str| node.attrs().get(key).and_then(Value::as_str).map(str::to_owned);
        match (node.ty().name(), use_context::<Naming>()) {
            (SESSION, Some(naming)) => {
                let id = given(ID).unwrap_or_default();
                session_chip(&id, given(ON).as_deref(), true, Fill::Page, &naming, false).into_element()
            }
            (FILE, _) => {
                let (name, path) = (given(NAME).unwrap_or_default(), given(PATH).unwrap_or_default());
                file_chip(&name, &path, Fill::Page, None).into_element()
            }
            (ROLE, _) => {
                let handle = given(HANDLE).unwrap_or_default();
                role_chip(&handle, Fill::Page).into_element()
            }
            (SOURCE, _) => {
                let (prefix, id) = (given(PREFIX).unwrap_or_default(), given(ID).unwrap_or_default());
                source_chip(&prefix, &id, Fill::Page).into_element()
            }
            _ => text(written(node).unwrap_or_default()).into_element(),
        }
    }
}

/// `blocks` with what their words name as chips: a link whose words name a file
/// (`[@moon.rs](src/moon.rs)`), and a session `naming` knows by its id (`w4`, `w7 on The studio PC`).
fn chipped(schema: &Schema, blocks: &Fragment, naming: Option<&Naming>) -> Fragment {
    let computers = naming.map(|naming| naming.computers()).unwrap_or_default();
    let known = |id: &str, on: Option<&str>| naming.and_then(|naming| naming.named(id, on));
    let reading = Chipping { schema, computers: &computers, known: &known, names: MarkdownNames::default() };
    Fragment::from((0..blocks.child_count()).map(|at| reading.node(blocks.child(at))).collect::<Vec<_>>())
}

struct Chipping<'a> {
    schema: &'a Schema,
    computers: &'a [SharedString],
    known: &'a dyn Fn(&str, Option<&str>) -> Option<super::mention::Named>,
    names: MarkdownNames,
}

impl Chipping<'_> {
    fn node(&self, node: &Node) -> Node {
        if node.is_leaf() {
            return node.clone();
        }
        let children = (0..node.child_count()).map(|at| node.child(at));
        let content: Vec<Node> = match node.is_textblock() && !node.ty().spec().code {
            true => children.flat_map(|child| self.inline(child)).collect(),
            false => children.map(|child| self.node(child)).collect(),
        };
        node.copy(Fragment::from(content))
    }

    /// Inline `child` as chips and words: a file's link whole, each session its words name apart.
    fn inline(&self, child: &Node) -> Vec<Node> {
        let Some(words) = child.text() else { return vec![child.clone()] };
        let marked = |name: &str| child.marks().iter().find(|mark| mark.ty.name() == name);
        if let Some(link) = marked(&self.names.link) {
            let goes = link.attrs.get("href").and_then(Value::as_str).unwrap_or_default();
            let kept = || child.marks().iter().filter(|mark| mark.ty.name() != self.names.link).cloned().collect();
            if let Some((prefix, id)) = names::source_linked(words, goes)
                && let Some(src) = self.atom(SOURCE, &[(PREFIX, &prefix), (ID, &id)], kept())
            {
                return vec![src];
            }
            let file = names::file_linked(words, goes)
                .and_then(|(name, path)| self.atom(FILE, &[(PATH, &path), (NAME, &name)], kept()));
            return vec![file.unwrap_or_else(|| child.clone())];
        }
        if marked(&self.names.code).is_some() {
            return vec![child.clone()];
        }
        let marks = child.marks().to_vec();
        let mut read = Vec::new();
        let mut from = 0;
        for name in names::names_in(words, self.computers) {
            let Some(chip) = (self.known)(&name.id, name.on.as_deref()).and_then(|named| {
                let on = name.on.as_deref().or(named.on.as_deref()).map(|on| (ON, on));
                let given: Vec<(&str, &str)> = std::iter::once((ID, name.id.as_str())).chain(on).collect();
                self.atom(SESSION, &given, marks.clone())
            }) else {
                continue;
            };
            if name.at.start > from {
                read.push(self.schema.text(&words[from..name.at.start], marks.clone()));
            }
            read.push(chip);
            from = name.at.end;
        }
        if from == 0 {
            return vec![child.clone()];
        }
        if from < words.len() {
            read.push(self.schema.text(&words[from..], marks));
        }
        read
    }

    fn atom(&self, name: &str, given: &[(&str, &str)], marks: Vec<Mark>) -> Option<Node> {
        atom(self.schema, name, given, marks)
    }
}

fn atom(schema: &Schema, name: &str, given: &[(&str, &str)], marks: Vec<Mark>) -> Option<Node> {
    let attrs: Attrs = given.iter().map(|(key, value)| ((*key).to_owned(), Value::from(*value))).collect();
    schema.node(name, Some(attrs), Fragment::empty(), marks).ok()
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

fn utf16_to_byte(text: &str, units: usize) -> usize {
    let mut seen = 0;
    for (i, c) in text.char_indices() {
        if seen >= units {
            return i;
        }
        seen += c.len_utf16();
    }
    text.len()
}

/// What the words just before the caret ask the Line to offer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// `@<query>`: anything that can be named (providers, plugin sources, files, sessions).
    Mention(String),
    /// A bare session id being typed (`w-`, `w-4k`, as written): sessions only, by id.
    Session(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MentionAt {
    from: usize,
    to: usize,
    asked: Asked,
}

/// Whether `c` may stand right before a bare `w-` session id that is being typed.
fn opens_word(c: char) -> bool {
    c.is_whitespace() || matches!(c, '(' | '[' | '"' | '\'' | '\u{201c}' | '\u{2018}' | '\u{fffc}')
}

/// The byte offset in `before` where a bare session id being typed (`w-` then up to six id
/// characters, at the start of a word) begins, if `before` ends in one. A capital `W` counts too,
/// since phones capitalise the first letter of a sentence.
fn bare_session_at(before: &str) -> Option<usize> {
    let start = before.char_indices().rev().find(|(_, c)| opens_word(*c)).map_or(0, |(at, c)| at + c.len_utf8());
    let code = before[start..].strip_prefix(['w', 'W'])?.strip_prefix('-')?;
    let fits = code.len() <= icebow_proto::SESSION_ID_RANDOM_LEN
        && code.bytes().all(|b| icebow_proto::is_session_id_char(b.to_ascii_lowercase()));
    fits.then_some(start)
}

fn text_before_caret(block: &Node, offset: usize, hard_break: &str) -> String {
    let mut out = String::new();
    let mut seen = 0;
    for at in 0..block.child_count() {
        if seen >= offset {
            break;
        }
        let child = block.child(at);
        match child.text() {
            Some(words) => {
                let cut = utf16_to_byte(words, offset - seen);
                out.push_str(&words[..cut]);
                seen += utf16_len(&words[..cut]);
            }
            None => {
                out.push(if child.ty().name() == hard_break { '\n' } else { '\u{fffc}' });
                seen += child.node_size();
            }
        }
    }
    out
}

fn char_after_caret(block: &Node, offset: usize, hard_break: &str) -> Option<char> {
    let mut seen = 0;
    for at in 0..block.child_count() {
        let child = block.child(at);
        let size = child.node_size();
        if seen + size <= offset {
            seen += size;
            continue;
        }
        return match child.text() {
            Some(words) => words[utf16_to_byte(words, offset - seen)..].chars().next(),
            None => Some(if child.ty().name() == hard_break { '\n' } else { '\u{fffc}' }),
        };
    }
    None
}

/// The `@` query immediately before the caret in `state`, with its document range.
fn asked_at(state: &EditorState) -> Option<MentionAt> {
    let selection = state.selection();
    if !selection.empty() {
        return None;
    }
    let rp = selection.resolved_head();
    let parent = rp.parent();
    if !parent.is_textblock() || parent.ty().spec().code {
        return None;
    }
    let names = MarkdownNames::default();
    let in_code = state
        .stored_marks()
        .map(|marks| marks.iter().any(|mark| mark.ty.name() == names.code))
        .unwrap_or_else(|| rp.marks().iter().any(|mark| mark.ty.name() == names.code));
    if in_code {
        return None;
    }
    let start = rp.start(rp.depth);
    let offset = selection.head().saturating_sub(start);
    let before = text_before_caret(parent, offset, &names.hard_break);
    let to = selection.head();
    if let Some(at) = before.rfind('@') {
        let (prefix, query) = (&before[..at], &before[at + 1..]);
        let begins = prefix.chars().next_back().is_none_or(char::is_whitespace);
        if begins && !query.contains(char::is_whitespace) {
            let from = start + utf16_len(prefix);
            return Some(MentionAt { from, to, asked: Asked::Mention(query.to_owned()) });
        }
    }
    let at = bare_session_at(&before)?;
    let from = start + utf16_len(&before[..at]);
    Some(MentionAt { from, to, asked: Asked::Session(before[at..].to_owned()) })
}

/// Replaces the `@` query at the caret (or inserts at the selection) with a chip node and leaves
/// a space after it with the caret right after that space.
fn insert_chip(session: &EditorSession, name: &str, given: &[(&str, &str)]) -> bool {
    let state = session.state();
    let schema = state.schema();
    let Some(chip) = atom(schema, name, given, Vec::new()) else { return false };
    let names = MarkdownNames::default();
    let (from, to, leading_space) = match asked_at(&state) {
        Some(found) => (found.from, found.to, false),
        None => {
            let sel = state.selection();
            let rp = sel.resolved_from();
            let before =
                text_before_caret(rp.parent(), sel.from().saturating_sub(rp.start(rp.depth)), &names.hard_break);
            let space = before.chars().next_back().is_some_and(|c| !c.is_whitespace());
            (sel.from(), sel.to(), space)
        }
    };
    let trailing_space = state.doc().resolve(to).ok().is_some_and(|rp| {
        char_after_caret(rp.parent(), to.saturating_sub(rp.start(rp.depth)), &names.hard_break) == Some(' ')
    });
    let mut nodes = Vec::with_capacity(3);
    if leading_space {
        nodes.push(schema.text(" ", Vec::new()));
    }
    nodes.push(chip);
    if !trailing_space {
        nodes.push(schema.text(" ", Vec::new()));
    }
    let caret = from + usize::from(leading_space) + 2;
    let mut tr = state.tr();
    if tr.replace_with(from, to, Fragment::from(nodes)).is_err() {
        return false;
    }
    let sel = TextSelection::create(tr.doc(), caret, None);
    tr.set_selection(sel);
    session.dispatch(tr).is_ok()
}

/// Turns any known session IDs and file links in plain text nodes of `session` into chips,
/// preserving the selection via ProseMirror's position mapping.
fn chip_doc(session: &EditorSession, naming: Option<&Naming>) -> bool {
    let Some(naming) = naming else { return false };
    let state = session.state();
    let doc = state.doc();
    let schema = state.schema();
    let computers = naming.computers();
    let names = MarkdownNames::default();
    let mut replacements: Vec<(usize, usize, Node)> = Vec::new();
    doc.descendants(&mut |node, pos, _, _| {
        if !node.is_textblock() {
            return true;
        }
        if node.ty().spec().code {
            return false;
        }
        let mut at = pos + 1;
        for i in 0..node.child_count() {
            let child = node.child(i);
            let size = child.node_size();
            if let Some(words) = child.text() {
                let marked = |name: &str| child.marks().iter().find(|mark| mark.ty.name() == name);
                if let Some(link) = marked(&names.link) {
                    let goes = link.attrs.get("href").and_then(Value::as_str).unwrap_or_default();
                    let kept = || -> Vec<Mark> {
                        child.marks().iter().filter(|mark| mark.ty.name() != names.link).cloned().collect()
                    };
                    if let Some((prefix, id)) = names::source_linked(words, goes) {
                        if let Some(chip) = atom(schema, SOURCE, &[(PREFIX, &prefix), (ID, &id)], kept()) {
                            replacements.push((at, at + size, chip));
                        }
                    } else if let Some((name, path)) = names::file_linked(words, goes)
                        && let Some(chip) = atom(schema, FILE, &[(PATH, &path), (NAME, &name)], kept())
                    {
                        replacements.push((at, at + size, chip));
                    }
                } else if marked(&names.code).is_none() {
                    let marks = child.marks().to_vec();
                    for found in names::names_in(words, &computers) {
                        if let Some(named) = naming.named(&found.id, found.on.as_deref()) {
                            let on = found.on.as_deref().or(named.on.as_deref()).map(|on| (ON, on));
                            let given: Vec<(&str, &str)> = std::iter::once((ID, found.id.as_str())).chain(on).collect();
                            if let Some(chip) = atom(schema, SESSION, &given, marks.clone()) {
                                let from = at + utf16_len(&words[..found.at.start]);
                                let to = at + utf16_len(&words[..found.at.end]);
                                replacements.push((from, to, chip));
                            }
                        }
                    }
                }
            }
            at += size;
        }
        false
    });
    if replacements.is_empty() {
        return false;
    }
    replacements.sort_by_key(|(from, _, _)| std::cmp::Reverse(*from));
    let mut tr = state.tr();
    for (from, to, chip) in replacements {
        if tr.replace_with(from, to, Fragment::from(vec![chip])).is_err() {
            return false;
        }
    }
    session.dispatch(tr).is_ok()
}

fn is_trailing_mention_punct(c: char) -> bool {
    matches!(c, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '"' | '\u{201d}' | '\u{2019}')
}

/// If the caret sits right after a space following a known session reference (e.g. `w1275 ` or
/// `w191, `), replaces that reference in place with a session chip while keeping the trailing
/// punctuation, space, and caret position intact.
fn chip_before_space(session: &EditorSession, naming: Option<&Naming>) -> bool {
    if session.composing() {
        return false;
    }
    let Some(naming) = naming else { return false };
    let state = session.state();
    let sel = state.selection();
    if !sel.empty() {
        return false;
    }
    let rp = sel.resolved_head();
    let parent = rp.parent();
    if !parent.is_textblock() || parent.ty().spec().code {
        return false;
    }
    let parent_start = rp.start(rp.depth);
    let offset = sel.head().saturating_sub(parent_start);
    if offset == 0 {
        return false;
    }
    let names = MarkdownNames::default();
    let mut child_offset = 0;
    for i in 0..parent.child_count() {
        let child = parent.child(i);
        let size = child.node_size();
        let child_end = child_offset + size;
        if offset > child_offset && offset <= child_end {
            let Some(words) = child.text() else { return false };
            if child.marks().iter().any(|mark| mark.ty.name() == names.code || mark.ty.name() == names.link) {
                return false;
            }
            let cut = utf16_to_byte(words, offset - child_offset);
            let before = &words[..cut];
            let Some(trimmed) = before.strip_suffix(' ').or_else(|| before.strip_suffix('\u{00a0}')) else {
                return false;
            };
            let computers = naming.computers();
            let Some(found) = names::names_in(trimmed, &computers).into_iter().last() else {
                return false;
            };
            if trimmed[..found.at.start].ends_with('@') {
                return false;
            }
            if !trimmed[found.at.end..].chars().all(is_trailing_mention_punct) {
                return false;
            }
            let Some(named) = naming.named(&found.id, found.on.as_deref()) else {
                return false;
            };
            let on = found.on.as_deref().or(named.on.as_deref()).map(|on| (ON, on));
            let given: Vec<(&str, &str)> = std::iter::once((ID, found.id.as_str())).chain(on).collect();
            let Some(chip) = atom(state.schema(), SESSION, &given, child.marks().to_vec()) else {
                return false;
            };
            let child_doc_pos = parent_start + child_offset;
            let from = child_doc_pos + utf16_len(&words[..found.at.start]);
            let to = child_doc_pos + utf16_len(&words[..found.at.end]);
            let mut tr = state.tr();
            if tr.replace_with(from, to, Fragment::from(vec![chip])).is_err() {
                return false;
            }
            return session.dispatch(tr).is_ok();
        }
        child_offset = child_end;
    }
    false
}

/// Detects when a user transaction just inserted a trailing space at a collapsed caret (e.g.
/// pressing Space, or iOS double-space inserting `. `), while ignoring deletions, chip undos (even
/// for 2-char IDs like `w1`), and programmatic document replacements.
fn inserted_space_at_caret(tr: &Transaction, old: &EditorState, new: &EditorState) -> bool {
    if !tr.doc_changed() {
        return false;
    }
    let (old_sel, new_sel) = (old.selection(), new.selection());
    if !old_sel.empty() || !new_sel.empty() {
        return false;
    }
    let (old_head, new_head) = (old_sel.head(), new_sel.head());
    let delta = new_head.saturating_sub(old_head);
    if !(1..=2).contains(&delta) {
        return false;
    }
    if new.doc().content().size() != old.doc().content().size() + delta {
        return false;
    }
    let old_rp = old_sel.resolved_head();
    let new_rp = new_sel.resolved_head();
    let (old_parent, new_parent) = (old_rp.parent(), new_rp.parent());
    if !new_parent.is_textblock() || new_parent.ty().spec().code {
        return false;
    }
    let hard_break = MarkdownNames::default().hard_break;
    let old_before = text_before_caret(old_parent, old_head.saturating_sub(old_rp.start(old_rp.depth)), &hard_break);
    let new_before = text_before_caret(new_parent, new_head.saturating_sub(new_rp.start(new_rp.depth)), &hard_break);
    matches!(new_before.strip_prefix(&old_before), Some(" " | "\u{00a0}" | ". "))
}

struct WatchTypedSpace {
    flag: Arc<AtomicBool>,
}

impl PluginSpec for WatchTypedSpace {
    fn key(&self) -> PluginKey {
        PluginKey::new("composer-typed-space")
    }

    fn init_state(
        &self,
        _config: &EditorStateConfig,
        _state: &EditorState,
    ) -> Option<nsh_base::rich_editor::state::PluginState> {
        Some(Arc::new(()))
    }

    fn apply_state(
        &self,
        tr: &Transaction,
        value: &nsh_base::rich_editor::state::PluginState,
        old: &EditorState,
        new: &EditorState,
    ) -> nsh_base::rich_editor::state::PluginState {
        if inserted_space_at_caret(tr, old, new) {
            self.flag.store(true, Ordering::Relaxed);
        }
        value.clone()
    }
}

struct SubmitOnEnter {
    returned: Signal<u64>,
    /// Lists of offers showing: a software return picks from them rather than adding a line.
    offering: Signal<u32>,
    soft_picked: Signal<u64>,
    spell_menu: Signal<Option<SpellMenu>>,
}

impl PluginSpec for SubmitOnEnter {
    fn key(&self) -> PluginKey {
        PluginKey::new("composer-submit")
    }

    fn handle_key_down(&self, _state: &EditorState, event: &KeyEvent, _dispatch: &mut dyn FnMut(Transaction)) -> bool {
        let plain = !(event.mod_key || event.ctrl || event.alt || event.meta || event.shift);
        if event.key == "Escape" && plain && self.spell_menu.with_untracked(Option::is_some) {
            self.spell_menu.set(None);
            return true;
        }
        if event.key != "Enter" || !plain {
            return false;
        }
        if self.spell_menu.with_untracked(Option::is_some) {
            self.spell_menu.set(None);
        }
        if !event.soft {
            self.returned.update(|times| *times += 1);
            return true;
        }
        // A software keyboard's return adds a new line, unless an offer list is up: then it
        // picks the chosen offer, as Enter does on a hardware keyboard.
        if self.offering.get_untracked() > 0 {
            self.soft_picked.update(|times| *times += 1);
            return true;
        }
        false
    }
}

struct AcceptOnDoubleClick {
    has_prediction: Memo<bool>,
    accepted: Signal<u64>,
}

impl PluginSpec for AcceptOnDoubleClick {
    fn key(&self) -> PluginKey {
        PluginKey::new("composer-accept-prediction")
    }

    fn handle_double_click(
        &self,
        state: &EditorState,
        _pos: usize,
        event: &ClickEvent,
        _dispatch: &mut dyn FnMut(Transaction),
    ) -> bool {
        let plain = !(event.mod_key || event.ctrl || event.alt || event.meta || event.shift);
        if event.button == 0 && plain && untouched(state.doc()) && self.has_prediction.get_untracked() {
            self.accepted.update(|times| *times += 1);
            return true;
        }
        false
    }
}

fn session(
    returned: Signal<u64>,
    offers: (Signal<u32>, Signal<u64>),
    chose_files: Signal<u64>,
    accept_on_double_click: Option<(Memo<bool>, Signal<u64>)>,
    typed_space: Arc<AtomicBool>,
    spell_menu: Signal<Option<SpellMenu>>,
) -> EditorSession {
    let kit = as_typed();
    let schema = kit.schema().clone();
    let enters: Vec<BoxCommand> =
        kit.keymap().into_iter().filter(|(key, _)| key == "Enter").map(|(_, command)| command).collect();
    let bindings = vec![("Mod-u".to_owned(), counts(chose_files)), ("Shift-Enter".to_owned(), chain_commands(enters))];
    let mut plugins: Vec<Plugin> = vec![
        Arc::new(SubmitOnEnter { returned, offering: offers.0, soft_picked: offers.1, spell_menu }),
        Arc::new(WatchTypedSpace { flag: typed_space }),
        keymap(bindings),
        spell::plugin(),
    ];
    if let Some((has_prediction, accepted)) = accept_on_double_click {
        plugins.push(Arc::new(AcceptOnDoubleClick { has_prediction, accepted }));
    }
    plugins.extend(markdown(MarkdownOptions::default()));
    plugins.extend(kit.plugins());
    let state = EditorState::create(EditorStateConfig::new(schema).plugins(plugins))
        .expect("the starter schema makes an editor");
    let chips = NodeViews::new()
        .with(SESSION, Arc::new(Chip))
        .with(FILE, Arc::new(Chip))
        .with(ROLE, Arc::new(Chip))
        .with(SOURCE, Arc::new(Chip));
    EditorSession::new(state, chips)
}

fn untouched(doc: &Node) -> bool {
    let line = doc.first_child().filter(|_| doc.child_count() == 1);
    line.is_some_and(|line| line.ty().name() == MarkdownNames::default().paragraph && line.content().size() == 0)
}

fn blocks_of(schema: &Schema, text: &str) -> Option<Fragment> {
    let names = MarkdownNames::default();
    let parsed = MarkdownFormat::new(MarkdownNames::default()).parse(schema, text).ok()?;
    let mut formatted = false;
    parsed.content().descendants(&mut |node, _, _, _| {
        formatted |= !node.marks().is_empty() || (!node.is_text() && node.ty().name() != names.paragraph);
        !formatted
    });
    if formatted {
        return Some(spaced(schema, parsed.content(), text));
    }
    let paragraph = |line: &str| {
        let words =
            if line.is_empty() { Fragment::empty() } else { Fragment::from(vec![schema.text(line, Vec::new())]) };
        schema.node(&names.paragraph, None, words, Vec::new())
    };
    text.split('\n').map(paragraph).collect::<Result<Vec<_>, _>>().ok().map(Fragment::from)
}

/// `blocks` read as Markdown from `text`, with the spaces `text` ends with, which Markdown drops,
/// at the end of its last line: a chip the Line has just written leaves a space to go on from.
fn spaced(schema: &Schema, blocks: &Fragment, text: &str) -> Fragment {
    let spaces = text.len() - text.trim_end_matches(' ').len();
    let mut all: Vec<Node> = (0..blocks.child_count()).map(|at| blocks.child(at).clone()).collect();
    let Some(last) = all.pop() else { return blocks.clone() };
    if spaces == 0 || !last.is_textblock() {
        all.push(last);
        return Fragment::from(all);
    }
    let mut words: Vec<Node> = (0..last.child_count()).map(|at| last.child(at).clone()).collect();
    match words.last().and_then(|plain| plain.text().filter(|_| plain.marks().is_empty())) {
        Some(plain) => {
            let joined = format!("{plain}{}", " ".repeat(spaces));
            words.pop();
            words.push(schema.text(&joined, Vec::new()));
        }
        None => words.push(schema.text(&" ".repeat(spaces), Vec::new())),
    }
    all.push(last.copy(Fragment::from(words)));
    Fragment::from(all)
}

fn put(session: &EditorSession, field: LineField, text: &str, naming: Option<&Naming>) {
    let state = session.state();
    let Some(blocks) = blocks_of(state.schema(), text) else { return };
    let blocks = chipped(state.schema(), &blocks, naming);
    let Ok(doc) = state.schema().node("doc", None, blocks, Vec::new()) else { return };
    let end = Selection::at_end(&doc).head() as u32;
    match field.editor.api::<RichEditorApi>() {
        Some(editor) => {
            if editor.set_doc_json(doc.to_json()).is_ok() {
                editor.set_selection(end, end);
            }
        }
        None => {
            let mut tr = state.tr();
            if tr.replace_with(0, state.doc().content().size(), doc.content().clone()).is_ok() {
                let _ = session.dispatch(tr);
            }
        }
    }
}

fn as_pasted(paste: &RichEditorPastedFiles) -> PasteEvent {
    let mut event = PasteEvent::new(&paste.text);
    let (files, too_large) = paste
        .files
        .iter()
        .map(|file| PastedFile::new(&file.name, &file.mime, file.data.clone()))
        .partition(|file| file.data.len() as u64 <= PASTED_MOST);
    event.files = files;
    event.too_large = too_large;
    event.uris = paste.uris.clone();
    event
}

#[derive(Clone, PartialEq)]
struct SpellMenu {
    at: Point<Points>,
    issue: spell::Issue,
    suggestions: Vec<String>,
}

const SPELL_BOUNDARY_DEBOUNCE: Duration = Duration::from_millis(200);
const FULL_CHECK_DEBOUNCE: Duration = Duration::from_millis(1000);

impl Composer {
    pub fn build(
        self,
        placeholder: impl Fn() -> String + 'static,
        size: f32,
        line: f32,
        least: f32,
        capsule: bool,
    ) -> impl IntoElement {
        let Self {
            draft,
            returned,
            chose_files,
            blank,
            handle,
            on_files,
            naming,
            spell_check,
            has_prediction,
            accepted_prediction,
        } = self;
        let chip_layout = ChipSurface::provide();
        let accept_on_double_click = is_desktop().then_some((has_prediction, accepted_prediction));
        let typed_space = Arc::new(AtomicBool::new(false));
        let spell_menu = signal(None::<SpellMenu>);
        let session = session(
            returned,
            (handle.offering, handle.soft_picked),
            chose_files,
            accept_on_double_click,
            typed_space.clone(),
            spell_menu,
        );
        let checker = Rc::new(spell::Checker::new());
        let alive = Rc::new(Cell::new(true));
        let spell_gen = Rc::new(Cell::new(0u64));
        let full_gen = Rc::new(Cell::new(0u64));

        let spell_enabled = {
            let checker = checker.clone();
            Rc::new(move || checker.is_enabled() && spell_check.as_ref().is_none_or(|on| on()))
        };

        let run_spell_now = {
            let session = session.clone();
            let checker = checker.clone();
            let alive = alive.clone();
            let spell_enabled = spell_enabled.clone();
            let owner = Owner::current();
            Rc::new(move |mode: spell::CheckMode| {
                if !alive.get() || !untracked(|| spell_enabled()) || session.composing() {
                    return;
                }
                let doc = session.state().doc().clone();
                let check = spell::check_doc(&doc, &checker, mode);
                let (session, alive, enabled) = (session.clone(), alive.clone(), spell_enabled.clone());
                owner.run(|| {
                    drop(spawn(async move {
                        let issues = check.issues().await;
                        // Issues found in words since changed would land on the wrong letters.
                        let stale = session.composing() || !session.state().doc().ptr_eq(&doc);
                        if !alive.get() || stale || !untracked(|| enabled()) {
                            return;
                        }
                        match mode {
                            spell::CheckMode::SpellingOnly => spell::apply_spelling_issues(&session, issues),
                            spell::CheckMode::Full => spell::apply_issues(&session, issues),
                        }
                    }))
                });
            })
        };
        let cancel_spell = {
            let spell_gen = spell_gen.clone();
            let full_gen = full_gen.clone();
            Rc::new(move || {
                spell_gen.set(spell_gen.get().wrapping_add(1));
                full_gen.set(full_gen.get().wrapping_add(1));
            })
        };
        let schedule_spell = {
            let session = session.clone();
            let run = run_spell_now.clone();
            let alive = alive.clone();
            let spell_gen = spell_gen.clone();
            let full_gen = full_gen.clone();
            let spell_enabled = spell_enabled.clone();
            Rc::new(move |at_boundary: bool| {
                if !untracked(|| spell_enabled()) {
                    return;
                }
                let next_spell = spell_gen.get().wrapping_add(1);
                spell_gen.set(next_spell);
                let next_full = full_gen.get().wrapping_add(1);
                full_gen.set(next_full);
                if session.composing() {
                    return;
                }
                if at_boundary {
                    let run = run.clone();
                    let alive = alive.clone();
                    let spell_gen = spell_gen.clone();
                    set_timeout(SPELL_BOUNDARY_DEBOUNCE, move || {
                        if alive.get() && spell_gen.get() == next_spell {
                            run(spell::CheckMode::SpellingOnly);
                        }
                    });
                }
                let run = run.clone();
                let alive = alive.clone();
                let full_gen = full_gen.clone();
                set_timeout(FULL_CHECK_DEBOUNCE, move || {
                    if alive.get() && full_gen.get() == next_full {
                        run(spell::CheckMode::Full);
                    }
                });
            })
        };
        {
            let spell_enabled = spell_enabled.clone();
            let session = session.clone();
            let run = run_spell_now.clone();
            let cancel = cancel_spell.clone();
            effect(move || {
                if spell_enabled() {
                    untracked(|| run(spell::CheckMode::Full));
                } else {
                    cancel();
                    spell_menu.set(None);
                    untracked(|| spell::apply_issues(&session, Vec::new()));
                }
            });
        }

        handle.session.with(|slot| *slot = Some(session.clone()));
        handle.mounted.set(true);
        let auto_focus = handle.wants_focus.get_untracked();
        if auto_focus {
            handle.wants_focus.set(false);
        }
        let alive_cleanup = alive.clone();
        cleanup(move || {
            alive_cleanup.set(false);
            let _ = handle.mounted.try_set(false);
            let _ = handle.focused.try_set(false);
            let _ = handle.session.try_with(|slot| *slot = None);
            let _ = handle.sync_draft.try_with(|slot| *slot = None);
        });
        let pasted_doc = Arc::new(AtomicBool::new(false));
        let saw_paste = pasted_doc.clone();
        let _paste_sub = session.on(
            SessionEventKind::Transaction,
            Arc::new(move |event| {
                let is_paste = event.payload.get("origin").and_then(Value::as_str) == Some("paste");
                let doc_changed = event.payload.get("docChanged").and_then(Value::as_bool) == Some(true);
                if is_paste && doc_changed {
                    saw_paste.store(true, Ordering::Relaxed);
                }
            }),
        );
        let session_of = session.clone();
        let looked = session.clone();
        let look = move || blank.set(untouched(looked.state().doc()) && !looked.composing());
        let asked_from = session.clone();
        let sync_asked = move || {
            let next = asked_at(&asked_from.state()).map(|found| found.asked);
            if handle.asked.get_untracked() != next {
                handle.asked.set(next);
            }
        };
        let written = Rc::new(RefCell::new(String::new()));
        let wanted = written.clone();
        let into = session.clone();
        let after_put = look.clone();
        let asked_after_put = sync_asked.clone();
        let naming_put = naming.clone();
        let spell_after_put = schedule_spell.clone();
        effect(move || {
            // What the Line wrote itself comes back here with every letter: compare it in place.
            let Some(text) = draft.with(|text| (*wanted.borrow() != *text).then(|| text.clone())) else { return };
            *wanted.borrow_mut() = text.clone();
            untracked(|| {
                if spell_menu.with_untracked(Option::is_some) {
                    spell_menu.set(None);
                }
                put(&into, handle, &text, naming_put.as_ref());
                asked_after_put();
                after_put();
                spell_after_put(false);
            });
        });
        let sync_from_session: Rc<dyn Fn()> = {
            let from = session.clone();
            let written = written.clone();
            let after_change = look.clone();
            let asked_after_change = sync_asked.clone();
            let naming = naming.clone();
            let pasted_doc = pasted_doc.clone();
            let typed_space = typed_space.clone();
            Rc::new(move || {
                if pasted_doc.swap(false, Ordering::Relaxed) {
                    let _ = chip_doc(&from, naming.as_ref());
                    typed_space.store(false, Ordering::Relaxed);
                } else if typed_space.swap(false, Ordering::Relaxed) {
                    let _ = chip_before_space(&from, naming.as_ref());
                }
                let text = markdown_of(from.state().doc());
                if *written.borrow() != text || draft.get_untracked() != text {
                    *written.borrow_mut() = text.clone();
                    batch(|| {
                        if draft.get_untracked() != text {
                            draft.set(text);
                        }
                        asked_after_change();
                        after_change();
                    });
                }
            })
        };
        handle.sync_draft.with(|slot| *slot = Some(sync_from_session));
        let from = session.clone();
        let after_change = look.clone();
        let asked_after_change = sync_asked.clone();
        let spell_after_change = schedule_spell.clone();
        let changed = move |_: &_| {
            if pasted_doc.swap(false, Ordering::Relaxed) && chip_doc(&from, naming.as_ref()) {
                typed_space.store(false, Ordering::Relaxed);
                return;
            }
            if typed_space.swap(false, Ordering::Relaxed) && chip_before_space(&from, naming.as_ref()) {
                return;
            }
            if spell_menu.with_untracked(Option::is_some) {
                spell_menu.set(None);
            }
            let text = markdown_of(from.state().doc());
            *written.borrow_mut() = text.clone();
            batch(|| {
                if draft.get_untracked() != text {
                    draft.set(text);
                }
                asked_after_change();
                after_change();
            });
            spell_after_change(spell::caret_after_boundary(&from.state()));
        };
        let classes = move || {
            let mut classes = RichEditorClasses::default();
            let pad_x = if capsule { "pl-1.5 pr-1" } else { "px-3" };
            classes.content = Some(format!("{pad_x} py-[{}px]", (least - line) / 2.0).into());
            classes.placeholder = Some("text-muted-foreground".into());
            let text = format!("text-[{size}px] leading-[{line}px]");
            let code = format!("{text} font-mono bg-muted rounded-md px-2 py-1 my-1");
            classes.nodes = Some(BTreeMap::from([
                ("paragraph".to_owned(), text.clone()),
                ("listItem".to_owned(), text.clone()),
                ("blockquote".to_owned(), format!("{text} border-l-2 border-border pl-3")),
                ("codeBlock".to_owned(), code),
                ("heading".to_owned(), format!("{text} font-semibold")),
                ("bulletList".to_owned(), "pl-5".to_owned()),
                ("orderedList".to_owned(), "pl-6".to_owned()),
            ]));
            classes.marks = Some(BTreeMap::from([
                ("bold".to_owned(), "font-bold".to_owned()),
                ("italic".to_owned(), "italic".to_owned()),
                ("strike".to_owned(), "line-through".to_owned()),
                ("link".to_owned(), "underline".to_owned()),
                ("code".to_owned(), "font-mono bg-muted rounded-[4px]".to_owned()),
            ]));
            classes
        };
        let spell_cancel_compose = cancel_spell;
        let spell_after_compose = schedule_spell;
        let editor = rich_editor()
            .editor(session)
            .component_ref(&handle.editor)
            .auto_focus(auto_focus)
            .auto_correct(!is_desktop())
            .auto_capitalize(if is_desktop() { AutoCapitalize::None } else { AutoCapitalize::Sentences })
            .scroll_margin(EdgeInsets::all(px(6.0)))
            .on_focus(move || handle.focused.set(true))
            .on_blur(move || handle.focused.set(false))
            .on_composition_change(move |composing: &bool| {
                handle.composing.set(*composing);
                look();
                if *composing {
                    spell_cancel_compose();
                } else {
                    spell_after_compose(false);
                }
            })
            .placeholder(move || blank.get().then(|| SharedString::from(placeholder())))
            .accessibility_label(tr(handle.name))
            .input_test_id(handle.id)
            .classes(classes)
            .on_change(changed)
            .on_selection_change(move |_: &_| sync_asked())
            .min_w(px(0.0))
            .min_h(px(least))
            .max_h(px(least + line * 4.0));
        let into = session_of.clone();
        let editor = editor.on_paste_files(move |paste: &RichEditorPastedFiles| {
            let (words, given) = pasted(&as_pasted(paste));
            if let Some(words) = words {
                into.paste_text(&words);
            }
            if let Some(on_files) = on_files.as_ref().filter(|_| !given.is_empty()) {
                on_files(given);
            }
        });

        let menu_session = session_of.clone();
        let menu_checker = checker.clone();
        let menu_enabled = spell_enabled;
        let on_context_menu = move |event: &ContextMenuEvent| {
            if !untracked(|| menu_enabled()) {
                return;
            }
            let Some(pos) = menu_session.pos_at_page_coords(event.page_position) else {
                spell_menu.set(None);
                return;
            };
            let Some(issue) = spell::issue_at(&menu_session.state(), pos) else {
                spell_menu.set(None);
                return;
            };
            let suggestions = match issue.kind {
                IssueKind::Spelling => menu_checker.guesses(&issue.block_text, issue.block_start, issue.block_len),
                IssueKind::Grammar => issue.suggestions.clone(),
            };
            spell_menu.set(Some(SpellMenu { at: event.page_position, issue, suggestions }));
        };

        let popup_session = session_of;
        let popup_checker = checker;
        let popup_recheck = run_spell_now;
        let spell_popup = each(
            move || spell_menu.get().into_iter().collect::<Vec<_>>(),
            |m: &SpellMenu| (m.issue.from, m.issue.to, m.at.x.0.to_bits(), m.at.y.0.to_bits()),
            move |current, _| {
                let current = current.get_untracked();
                let mut rows: Vec<AnyElement> = Vec::new();
                if let Some(detail) = &current.issue.detail {
                    rows.push(
                        label(detail.clone(), Type::Micro)
                            .text_pretty()
                            .px_2()
                            .py_1()
                            .text_color(|| theme().muted_foreground)
                            .into_element(),
                    );
                }
                if current.suggestions.is_empty() {
                    rows.push(
                        label(Tr("app.line_composer.no_guesses_found"), Type::Step)
                            .px_2()
                            .py_1p5()
                            .text_color(|| theme().muted_foreground)
                            .into_element(),
                    );
                } else {
                    for suggestion in &current.suggestions {
                        let replacement = suggestion.clone();
                        let issue = current.issue.clone();
                        let session = popup_session.clone();
                        let recheck = popup_recheck.clone();
                        rows.push(
                            menu::row()
                                .on_press(move || {
                                    spell_menu.set(None);
                                    if spell::replace_issue(&session, &issue, &replacement) {
                                        recheck(spell::CheckMode::Full);
                                    }
                                    handle.focus();
                                })
                                .child(label(suggestion.clone(), Type::Step).font_weight(STRONG))
                                .into_element(),
                        );
                    }
                }
                if current.issue.kind == IssueKind::Spelling {
                    rows.push(view().h(px(1.0)).my_1().bg(|| theme().border).into_element());
                    let ignore_word = current.issue.word.clone();
                    let ignore_checker = popup_checker.clone();
                    let ignore_recheck = popup_recheck.clone();
                    rows.push(
                        menu::row()
                            .on_press(move || {
                                spell_menu.set(None);
                                ignore_checker.ignore_word(&ignore_word);
                                ignore_recheck(spell::CheckMode::Full);
                                handle.focus();
                            })
                            .child(label(Tr("app.line_composer.ignore_spelling"), Type::Step))
                            .into_element(),
                    );
                    let learn_word = current.issue.word.clone();
                    let learn_checker = popup_checker.clone();
                    let learn_recheck = popup_recheck.clone();
                    rows.push(
                        menu::row()
                            .on_press(move || {
                                spell_menu.set(None);
                                learn_checker.learn_word(&learn_word);
                                learn_recheck(spell::CheckMode::Full);
                                handle.focus();
                            })
                            .child(label(Tr("app.line_composer.learn_spelling"), Type::Step))
                            .into_element(),
                    );
                }
                let at = current.at;
                overlay()
                    .anchor_to(move || OverlayAnchor::Point(at))
                    .placement(Placement::Bottom)
                    .align(Align::Start)
                    .offset(px(4.0))
                    .margin(px(8.0))
                    .role(AccessibilityRole::Menu)
                    .on_press_outside(move |_: &Point<Points>| spell_menu.set(None))
                    .on_cancel(move || {
                        spell_menu.set(None);
                        handle.focus();
                    })
                    .child(menu::card(220.0).children(rows))
                    .into_element()
            },
        );

        view().min_w(px(0.0)).on_layout(chip_layout).on_context_menu(on_context_menu).child(editor).child(spell_popup)
    }
}

pub(super) fn markdown_of(doc: &Node) -> String {
    let names = MarkdownNames::default();
    Writer { names: &names }.top(doc.content()).trim_end_matches('\n').to_owned()
}

struct Writer<'a> {
    names: &'a MarkdownNames,
}

impl Writer<'_> {
    fn top(&self, blocks: &Fragment) -> String {
        let mut out = String::new();
        for at in 0..blocks.child_count() {
            let block = blocks.child(at);
            if at > 0 {
                let plain = |node: &Node| node.ty().name() == self.names.paragraph;
                let joined = plain(block) && plain(blocks.child(at - 1));
                out.push_str(if joined { "\n" } else { "\n\n" });
            }
            out.push_str(&self.block(block));
        }
        out
    }

    fn blocks(&self, node: &Node) -> String {
        let content = node.content();
        if content.child_count() > 0 && content.child(0).is_inline() {
            return self.inline(content);
        }
        (0..content.child_count()).map(|at| self.block(content.child(at))).collect::<Vec<_>>().join("\n\n")
    }

    fn block(&self, node: &Node) -> String {
        let n = self.names;
        let name = node.ty().name();
        if name == n.heading {
            let level = node.attrs().get(&n.heading_level).and_then(|value| value.as_u64()).unwrap_or(1).clamp(1, 6);
            format!("{} {}", "#".repeat(level as usize), self.inline(node.content()))
        } else if name == n.blockquote {
            let inner = self.blocks(node);
            inner
                .split('\n')
                .map(|line| if line.is_empty() { ">".to_owned() } else { format!("> {line}") })
                .collect::<Vec<_>>()
                .join("\n")
        } else if name == n.code_block {
            let text = node.text_content();
            let fence = "`".repeat(longest_run(&text, '`').max(2) + 1);
            let language = node.attrs().get(&n.code_language).and_then(|value| value.as_str()).unwrap_or("");
            format!("{fence}{language}\n{text}\n{fence}")
        } else if name == n.horizontal_rule {
            "---".to_owned()
        } else if name == n.bullet_list || name == n.ordered_list || name == n.task_list {
            self.list(node, name == n.ordered_list)
        } else if node.is_textblock() {
            self.inline(node.content())
        } else if node.is_leaf() {
            String::new()
        } else {
            self.blocks(node)
        }
    }

    fn list(&self, node: &Node, ordered: bool) -> String {
        let start = node.attrs().get(&self.names.list_start).and_then(|value| value.as_u64()).unwrap_or(1);
        let tight = (0..node.child_count()).all(|at| node.child(at).child_count() <= 1);
        let items: Vec<String> = (0..node.child_count())
            .map(|at| {
                let marker = if ordered { format!("{}. ", start + at as u64) } else { "- ".to_owned() };
                let indent = " ".repeat(marker.len());
                let body = self.blocks(node.child(at));
                let mut item = String::new();
                for (line, words) in body.split('\n').enumerate() {
                    if line == 0 {
                        item.push_str(&marker);
                    } else {
                        item.push('\n');
                        if !words.is_empty() {
                            item.push_str(&indent);
                        }
                    }
                    item.push_str(words);
                }
                item
            })
            .collect();
        items.join(if tight { "\n" } else { "\n\n" })
    }

    fn inline(&self, block: &Fragment) -> String {
        let n = self.names;
        let mut out = String::new();
        let mut open: Vec<Mark> = Vec::new();
        for at in 0..block.child_count() {
            let child = block.child(at);
            let mut marks: Vec<Mark> = child
                .marks()
                .iter()
                .filter(|mark| {
                    let name = mark.ty.name();
                    name == n.strong || name == n.emphasis || name == n.strike || name == n.link
                })
                .cloned()
                .collect();
            let code = child.marks().iter().any(|mark| mark.ty.name() == n.code);
            let keep = open.iter().take_while(|mark| marks.iter().any(|other| other.eq(mark))).count();
            marks.retain(|mark| !open[..keep].iter().any(|other| other.eq(mark)));
            marks.splice(0..0, open[..keep].iter().cloned());
            if keep < open.len() {
                let trimmed = out.trim_end_matches([' ', '\t']).len();
                let space = out.split_off(trimmed);
                for mark in open.drain(keep..).rev() {
                    out.push_str(&self.close(&mark));
                }
                out.push_str(&space);
            }
            let content = match child.text() {
                Some(text) if code => code_span(text),
                Some(text) => text.to_owned(),
                None if child.ty().name() == n.hard_break => "\n".to_owned(),
                None => written(child).unwrap_or_default(),
            };
            if keep < marks.len() {
                let trimmed = content.trim_start_matches([' ', '\t']);
                out.push_str(&content[..content.len() - trimmed.len()]);
                for mark in &marks[keep..] {
                    out.push_str(&self.open(mark));
                }
                open.extend_from_slice(&marks[keep..]);
                out.push_str(trimmed);
            } else {
                out.push_str(&content);
            }
        }
        let trimmed = out.trim_end_matches([' ', '\t']).len();
        let space = out.split_off(trimmed);
        for mark in open.drain(..).rev() {
            out.push_str(&self.close(&mark));
        }
        out.push_str(&space);
        out
    }

    fn open(&self, mark: &Mark) -> String {
        let n = self.names;
        let name = mark.ty.name();
        if name == n.strong {
            "**".to_owned()
        } else if name == n.emphasis {
            "*".to_owned()
        } else if name == n.strike {
            "~~".to_owned()
        } else if name == n.link {
            "[".to_owned()
        } else {
            String::new()
        }
    }

    fn close(&self, mark: &Mark) -> String {
        if mark.ty.name() == self.names.link {
            let href = mark.attrs.get("href").and_then(|value| value.as_str()).unwrap_or("");
            format!("]({href})")
        } else {
            self.open(mark)
        }
    }
}

fn longest_run(text: &str, of: char) -> usize {
    let (mut most, mut run) = (0, 0);
    for letter in text.chars() {
        run = if letter == of { run + 1 } else { 0 };
        most = most.max(run);
    }
    most
}

fn code_span(text: &str) -> String {
    let fence = "`".repeat(longest_run(text, '`') + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') { " " } else { "" };
    format!("{fence}{pad}{text}{pad}{fence}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(text: &str) -> String {
        let schema = as_typed().schema().clone();
        let doc = MarkdownFormat::new(MarkdownNames::default()).parse(&schema, text).unwrap();
        markdown_of(&doc)
    }

    #[test]
    fn what_is_typed_is_sent_as_typed_with_no_escapes() {
        for typed in [
            r"Rename snake_case_name in C:\Users\Rocky\notes.md",
            "a <div> and a | pipe and [1]",
            "**Bold**, *slanted*, `code` and ~~gone~~",
            "First line\nSecond line",
        ] {
            assert_eq!(round(typed), typed);
        }
    }

    #[test]
    fn what_the_app_puts_in_keeps_its_spaces_and_its_formatting() {
        let schema = as_typed().schema().clone();
        let back = |text: &str| {
            let blocks = blocks_of(&schema, text).unwrap();
            let doc = schema.node("doc", None, blocks, Vec::new()).unwrap();
            markdown_of(&doc)
        };
        assert_eq!(back("/review "), "/review ");
        assert_eq!(back("Read @src/moon.rs "), "Read @src/moon.rs ");
        assert_eq!(back("Two lines\nhere"), "Two lines\nhere");
        assert_eq!(back("**Bold** then\n- a list"), "**Bold** then\n\n- a list");
    }

    struct Knows(&'static [(&'static str, Option<&'static str>)]);

    impl crate::ui::Mentions for Knows {
        fn computers(&self) -> Vec<SharedString> {
            vec!["The studio PC".into()]
        }

        fn named(&self, id: &str, on: Option<&str>) -> Option<crate::ui::Named> {
            let known = self.0.iter().any(|(known, there)| *known == id && *there == on);
            known.then(|| crate::ui::Named {
                title: "Stable project sort order".into(),
                folders: Vec::new(),
                state: icebow_proto::SessionState::Done,
                on: None,
            })
        }

        fn open(&self, _: &str, _: Option<&str>) {}

        fn opens_files(&self) -> bool {
            false
        }

        fn open_file(&self, _: &str) {}
    }

    /// `text` put in the Line, as its chips (`session w12`, `file src/moon.rs`) and words, and as it
    /// is written back.
    fn put_in(text: &str) -> (Vec<String>, String) {
        let schema = as_typed().schema().clone();
        let naming: Naming = Rc::new(Knows(&[("w12", None), ("w7", Some("The studio PC"))]));
        let blocks = chipped(&schema, &blocks_of(&schema, text).unwrap(), Some(&naming));
        let doc = schema.node("doc", None, blocks, Vec::new()).unwrap();
        let mut chips = Vec::new();
        doc.descendants(&mut |node, _, _, _| {
            let given = |key: &str| node.attrs().get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
            match node.ty().name() {
                SESSION => chips.push(format!("session {}{}", given(ID), given(ON))),
                FILE => chips.push(format!("file {}", given(PATH))),
                _ => {}
            }
            true
        });
        (chips, markdown_of(&doc))
    }

    #[test]
    fn what_names_a_session_or_a_file_is_a_chip_written_back_as_it_was() {
        let text = "Check w12 and [@moon.rs](src/moon.rs), then w7 on The studio PC";
        let (chips, written) = put_in(text);
        assert_eq!(chips, ["session w12", "file src/moon.rs", "session w7The studio PC"]);
        assert_eq!(written, text);
        let (chips, written) = put_in("Read [@my notes.md](<notes/my notes.md>) **like w12**");
        assert_eq!(chips, ["file notes/my notes.md", "session w12"]);
        assert_eq!(written, "Read [@my notes.md](<notes/my notes.md>) **like w12**");
    }

    #[test]
    fn a_chip_just_picked_leaves_its_space_to_go_on_from() {
        assert_eq!(put_in("Check [@tides.csv](tides.csv) ").1, "Check [@tides.csv](tides.csv) ");
        assert_eq!(put_in("**Check** w12 ").1, "**Check** w12 ");
        assert_eq!(put_in("Check w12 ").1, "Check w12 ");
    }

    #[test]
    fn an_unknown_id_code_and_a_link_to_a_page_stay_words() {
        for text in ["w9 is gone", "Merged `icebow/w12` and `w12`", "See [@docs](https://example.com)", "icebow/w12"] {
            let (chips, written) = put_in(text);
            assert!(chips.is_empty(), "{text}: {chips:?}");
            assert_eq!(written, text);
        }
    }

    #[test]
    fn blocks_are_written_as_markdown() {
        assert_eq!(round("- one\n- two"), "- one\n- two");
        assert_eq!(round("1. one\n2. two"), "1. one\n2. two");
        assert_eq!(round("# Plan\n\nThen this"), "# Plan\n\nThen this");
        assert_eq!(round("```rust\nfn main() {}\n```"), "```rust\nfn main() {}\n```");
        assert_eq!(round("> quoted"), "> quoted");
    }

    fn editor_with(text: &str) -> EditorSession {
        let schema = as_typed().schema().clone();
        let blocks = blocks_of(&schema, text).unwrap();
        let doc = schema.node("doc", None, blocks, Vec::new()).unwrap();
        let state = EditorState::create(EditorStateConfig::new(schema).doc(doc)).unwrap();
        EditorSession::new(state, NodeViews::new())
    }

    fn move_caret(session: &EditorSession, pos: usize) {
        let state = session.state();
        let mut tr = state.tr();
        let sel = TextSelection::create(tr.doc(), pos, None);
        tr.set_selection(sel);
        session.dispatch(tr).unwrap();
    }

    #[test]
    fn an_at_before_the_caret_in_a_multiline_message_asks_for_a_mention() {
        let text = "Line one\nTake care of the issue in @\nBefore starting, cleanup stale worktrees";
        let session = editor_with(text);
        // Paragraph 1: pos 0..10 ("Line one" is 1..9), Paragraph 2: starts at 10, content at 11.
        // "Take care of the issue in @" is 27 UTF-16 units, so caret right after '@' is 11 + 27 = 38.
        move_caret(&session, 38);
        assert_eq!(
            asked_at(&session.state()),
            Some(MentionAt { from: 37, to: 38, asked: Asked::Mention(String::new()) })
        );

        // Moving the caret onto line 3 clears the mention query.
        move_caret(&session, 45);
        assert_eq!(asked_at(&session.state()), None);

        // Query with characters in the middle of a line.
        let mid = editor_with("Check @w2 and then continue");
        move_caret(&mid, 1 + 9); // right after "@w2"
        assert_eq!(
            asked_at(&mid.state()),
            Some(MentionAt { from: 1 + 6, to: 1 + 9, asked: Asked::Mention("w2".into()) })
        );

        // Email address does not trigger.
        let mail = editor_with("mail ada@example.com");
        move_caret(&mail, 1 + 9); // right after '@'
        assert_eq!(asked_at(&mail.state()), None);
    }

    #[test]
    fn a_bare_session_id_being_typed_asks_for_sessions_only() {
        let at_end = |text: &str| {
            let session = editor_with(text);
            move_caret(&session, 1 + text.encode_utf16().count());
            asked_at(&session.state())
        };
        assert_eq!(at_end("w-"), Some(MentionAt { from: 1, to: 3, asked: Asked::Session("w-".into()) }));
        assert_eq!(
            at_end("ask w-4k9"),
            Some(MentionAt { from: 1 + 4, to: 1 + 9, asked: Asked::Session("w-4k9".into()) })
        );
        // Phones capitalise a sentence's first letter.
        assert_eq!(at_end("W-4k").map(|found| found.asked), Some(Asked::Session("W-4k".into())));
        assert_eq!(at_end("see (w-4").map(|found| found.asked), Some(Asked::Session("w-4".into())));
        // An `@` mention still wins.
        assert_eq!(at_end("@w-4k").map(|found| found.asked), Some(Asked::Mention("w-4k".into())));
        // Not inside a word, past six id characters, with letters ids never use, or without the dash.
        assert_eq!(at_end("new-w-"), None);
        assert_eq!(at_end("a/w-4k"), None);
        assert_eq!(at_end("w-4k9m2xy"), None);
        assert_eq!(at_end("w-ill"), None);
        assert_eq!(at_end("w"), None);
        assert_eq!(at_end("w-4k "), None);

        // Picking replaces what was typed with the chip.
        let session = editor_with("ask w-4k please");
        move_caret(&session, 1 + 8);
        assert!(insert_chip(&session, SESSION, &[(ID, "w-4k9m2x")]));
        assert_eq!(markdown_of(session.state().doc()), "ask w-4k9m2x please");
    }

    #[test]
    fn inserting_a_chip_at_the_caret_keeps_following_lines_and_caret_position() {
        let text = "Line one\nTake care of the issue in @w\nBefore starting, cleanup stale worktrees";
        let session = editor_with(text);
        // Paragraph 2 content starts at 11; "Take care of the issue in @w" is 28 chars -> caret at 39.
        move_caret(&session, 39);
        assert!(insert_chip(&session, SESSION, &[(ID, "w12")]));
        let expected = "Line one\nTake care of the issue in w12 \nBefore starting, cleanup stale worktrees";
        assert_eq!(markdown_of(session.state().doc()), expected);
        // Caret sits right after the inserted chip (1) + space (1): 11 + 26 + 2 = 39.
        assert_eq!(session.state().selection().head(), 39);
        assert_eq!(asked_at(&session.state()), None);

        // When a space already follows the '@', no duplicate space is added.
        let mid = editor_with("Check @ and go");
        move_caret(&mid, 1 + 7); // right after '@'
        assert!(insert_chip(&mid, SESSION, &[(ID, "w12")]));
        assert_eq!(markdown_of(mid.state().doc()), "Check w12 and go");
        assert_eq!(mid.state().selection().head(), 1 + 6 + 2);
    }

    #[test]
    fn pasting_a_copied_message_chips_known_sessions_and_preserves_selection() {
        let naming: Naming = Rc::new(Knows(&[("w12", None), ("w7", Some("The studio PC"))]));
        let session = editor_with("");
        let pasted = "https://github.com/longbridge/nsh/releases/tag/v0.8.0\nTake care of the issue in w12\nBefore starting, cleanup stale worktrees";
        assert!(session.paste_text(pasted));
        assert!(chip_doc(&session, Some(&naming)));
        let doc = session.state().doc().clone();
        let mut chips = Vec::new();
        doc.descendants(&mut |node, _, _, _| {
            if node.ty().name() == SESSION {
                chips.push(node.attrs().get(ID).and_then(Value::as_str).unwrap_or_default().to_owned());
            }
            true
        });
        assert_eq!(chips, ["w12"]);
        assert_eq!(markdown_of(&doc), pasted);
        assert_eq!(session.state().selection().head(), Selection::at_end(&doc).head());
    }

    #[test]
    fn pasting_a_bare_cross_machine_session_qualifies_the_chip() {
        struct RemoteBare;
        impl crate::ui::Mentions for RemoteBare {
            fn computers(&self) -> Vec<SharedString> {
                vec!["ROCKYPC".into()]
            }
            fn named(&self, id: &str, on: Option<&str>) -> Option<crate::ui::Named> {
                (id == "w191" && on.is_none()).then(|| crate::ui::Named {
                    title: "Debating Subagent Roles and Models".into(),
                    folders: vec!["Icebow".into()],
                    state: icebow_proto::SessionState::Running,
                    on: Some("ROCKYPC".into()),
                })
            }
            fn open(&self, _: &str, _: Option<&str>) {}
            fn opens_files(&self) -> bool {
                false
            }
            fn open_file(&self, _: &str) {}
        }
        let naming: Naming = Rc::new(RemoteBare);
        let session = editor_with("");
        assert!(session.paste_text("Changed in w191 now"));
        assert!(chip_doc(&session, Some(&naming)));
        assert_eq!(markdown_of(session.state().doc()), "Changed in w191 on ROCKYPC now");
    }

    #[test]
    fn typing_space_after_session_id_auto_chips_local_and_remote_references() {
        struct MixedNaming;
        impl crate::ui::Mentions for MixedNaming {
            fn computers(&self) -> Vec<SharedString> {
                vec!["ROCKYPC".into()]
            }
            fn named(&self, id: &str, on: Option<&str>) -> Option<crate::ui::Named> {
                match (id, on) {
                    ("w1275", None) => Some(crate::ui::Named {
                        title: "Connecting Icebow And Rex Via Tailscale".into(),
                        folders: vec!["Icebow".into()],
                        state: icebow_proto::SessionState::Running,
                        on: None,
                    }),
                    ("w191", None) => Some(crate::ui::Named {
                        title: "Debating Subagent Roles and Models".into(),
                        folders: vec!["Icebow".into()],
                        state: icebow_proto::SessionState::Running,
                        on: Some("ROCKYPC".into()),
                    }),
                    ("w1", None) => Some(crate::ui::Named {
                        title: "First".into(),
                        folders: Vec::new(),
                        state: icebow_proto::SessionState::Done,
                        on: None,
                    }),
                    _ => None,
                }
            }
            fn open(&self, _: &str, _: Option<&str>) {}
            fn opens_files(&self) -> bool {
                false
            }
            fn open_file(&self, _: &str) {}
        }

        let naming: Naming = Rc::new(MixedNaming);
        let session_chips = |doc: &Node| -> Vec<(String, Option<String>)> {
            let mut out = Vec::new();
            doc.descendants(&mut |node, _, _, _| {
                if node.ty().name() == SESSION {
                    let id = node.attrs().get(ID).and_then(Value::as_str).unwrap_or_default().to_owned();
                    let on = node.attrs().get(ON).and_then(Value::as_str).map(str::to_owned);
                    out.push((id, on));
                }
                true
            });
            out
        };

        // Typing a space right after `w1275` chips it and leaves the caret right after the space.
        let typed_space = Arc::new(AtomicBool::new(false));
        let schema = as_typed().schema().clone();
        let blocks = blocks_of(&schema, "Fix the wrong reference, tell w1275").unwrap();
        let doc = schema.node("doc", None, blocks, Vec::new()).unwrap();
        let state = EditorState::create(
            EditorStateConfig::new(schema.clone())
                .doc(doc)
                .plugins(vec![Arc::new(WatchTypedSpace { flag: typed_space.clone() })]),
        )
        .unwrap();
        let editor = EditorSession::new(state, NodeViews::new());
        let end = Selection::at_end(editor.state().doc()).head();
        move_caret(&editor, end);
        let mut tr = editor.state().tr();
        tr.insert_text(" ", Some(end), Some(end));
        editor.dispatch(tr).unwrap();
        assert!(typed_space.swap(false, Ordering::Relaxed));
        assert!(chip_before_space(&editor, Some(&naming)));
        assert_eq!(session_chips(editor.state().doc()), vec![("w1275".to_owned(), None)]);
        assert_eq!(markdown_of(editor.state().doc()), "Fix the wrong reference, tell w1275 ");
        assert_eq!(editor.state().selection().head(), Selection::at_end(editor.state().doc()).head());

        // Cross-machine `w191` followed by punctuation + space chips as `w191 on ROCKYPC` and keeps `, `.
        let editor = editor_with("Changed in w191, ");
        let end = Selection::at_end(editor.state().doc()).head();
        move_caret(&editor, end);
        assert!(chip_before_space(&editor, Some(&naming)));
        assert_eq!(session_chips(editor.state().doc()), vec![("w191".to_owned(), Some("ROCKYPC".to_owned()))]);
        assert_eq!(markdown_of(editor.state().doc()), "Changed in w191 on ROCKYPC, ");

        // Typing `@w1275 ` must NOT chip `w1275` leaving a stray `@`.
        let at_editor = editor_with("Check @w1275 ");
        move_caret(&at_editor, Selection::at_end(at_editor.state().doc()).head());
        assert!(!chip_before_space(&at_editor, Some(&naming)));
        assert!(session_chips(at_editor.state().doc()).is_empty());

        // Joined paths (`icebow/w1275 `) and unknown IDs (`w9999 `) stay plain text.
        for plain in ["Branch icebow/w1275 ", "Unknown w9999 "] {
            let e = editor_with(plain);
            move_caret(&e, Selection::at_end(e.state().doc()).head());
            assert!(!chip_before_space(&e, Some(&naming)), "{plain}");
            assert!(session_chips(e.state().doc()).is_empty());
        }

        // Reverting a 2-char `[w1] ` chip back to plain `w1 ` does NOT falsely trigger `WatchTypedSpace`.
        let flag = Arc::new(AtomicBool::new(false));
        let chip = atom(&schema, SESSION, &[(ID, "w1")], Vec::new()).unwrap();
        let para = schema
            .node(
                &MarkdownNames::default().paragraph,
                None,
                Fragment::from(vec![chip, schema.text(" ", Vec::new())]),
                Vec::new(),
            )
            .unwrap();
        let doc = schema.node("doc", None, Fragment::from(vec![para]), Vec::new()).unwrap();
        let state = EditorState::create(
            EditorStateConfig::new(schema.clone())
                .doc(doc)
                .plugins(vec![Arc::new(WatchTypedSpace { flag: flag.clone() })]),
        )
        .unwrap();
        let undo_editor = EditorSession::new(state, NodeViews::new());
        move_caret(&undo_editor, Selection::at_end(undo_editor.state().doc()).head());
        let mut undo_tr = undo_editor.state().tr();
        undo_tr.replace_with(1, 2, Fragment::from(vec![schema.text("w1", Vec::new())])).unwrap();
        undo_editor.dispatch(undo_tr).unwrap();
        assert!(!flag.load(Ordering::Relaxed));
    }
}
