use std::{
    cell::RefCell,
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, OnceLock},
};

use nsh_base::rich_editor::{
    commands::{BoxCommand, chain_commands},
    extensions::{
        Extension, ExtensionManager,
        keymap::keymap,
        kit,
        markdown::{MarkdownOptions, markdown},
    },
    formats::{DocFormat, MarkdownFormat, MarkdownNames},
    model::{AttrSpec, Attrs, Fragment, Mark, Node, NodeSpec, Schema, TextRender},
    state::{EditorState, EditorStateConfig, Selection},
    view::{
        EditorSession, NodeView, NodeViewCx, NodeViews, RichEditor, RichEditorApi, RichEditorClasses,
        RichEditorPastedFiles, rich_editor,
    },
};
use nsh_core::prelude::*;
use serde_json::Value;

use super::{
    Given, PASTED_MOST,
    mention::{Fill, Naming, file_chip, session_chip},
    pasted,
};
use crate::timeline::naming::{self as names, FILE, ID, NAME, ON, PATH, SESSION};

pub(super) struct Composer {
    pub draft: Signal<String>,
    pub returned: Signal<u64>,
    pub chose_files: Signal<u64>,
    pub blank: Signal<bool>,
    pub handle: LineField,
    pub label: &'static str,
    pub on_files: Option<Rc<dyn Fn(Given)>>,
    /// What the words can name, to show the sessions they name as chips.
    pub naming: Option<Naming>,
}

#[derive(Clone, Copy)]
pub struct LineField {
    editor: ComponentRef<RichEditor>,
    focused: Signal<bool>,
    returns: Signal<bool>,
}

impl Default for LineField {
    fn default() -> Self {
        Self { editor: component_ref(), focused: signal(false), returns: signal(false) }
    }
}

impl LineField {
    pub fn focus(&self) {
        if let Some(editor) = self.editor.api::<RichEditorApi>() {
            editor.focus();
        }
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
        let named = [named_node(SESSION, &[ID, ON]), named_node(FILE, &[PATH, NAME])];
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
            _ => text(written(node).unwrap_or_default()).into_element(),
        }
    }
}

/// `blocks` with what their words name as chips: a link whose words name a file
/// (`[@moon.rs](src/moon.rs)`), and a session `naming` knows by its id (`w4`, `w7 on The studio PC`).
fn chipped(schema: &Schema, blocks: &Fragment, naming: Option<&Naming>) -> Fragment {
    let computers = naming.map(|naming| naming.computers()).unwrap_or_default();
    let known = |id: &str, on: Option<&str>| naming.is_some_and(|naming| naming.named(id, on).is_some());
    let reading = Chipping { schema, computers: &computers, known: &known, names: MarkdownNames::default() };
    Fragment::from((0..blocks.child_count()).map(|at| reading.node(blocks.child(at))).collect::<Vec<_>>())
}

struct Chipping<'a> {
    schema: &'a Schema,
    computers: &'a [SharedString],
    known: &'a dyn Fn(&str, Option<&str>) -> bool,
    names: MarkdownNames,
}

impl Chipping<'_> {
    fn node(&self, node: &Node) -> Node {
        if node.is_leaf() {
            return node.clone();
        }
        let children = (0..node.child_count()).map(|at| node.child(at));
        let content: Vec<Node> = match node.is_textblock() {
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
            let Some(chip) = (self.known)(&name.id, name.on.as_deref())
                .then(|| {
                    let on = name.on.as_deref().map(|on| (ON, on));
                    let given: Vec<(&str, &str)> = std::iter::once((ID, name.id.as_str())).chain(on).collect();
                    self.atom(SESSION, &given, marks.clone())
                })
                .flatten()
            else {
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
        let attrs: Attrs = given.iter().map(|(key, value)| ((*key).to_owned(), Value::from(*value))).collect();
        self.schema.node(name, Some(attrs), Fragment::empty(), marks).ok()
    }
}

fn session(returned: Signal<u64>, chose_files: Signal<u64>) -> EditorSession {
    let kit = as_typed();
    let schema = kit.schema().clone();
    let enters: Vec<BoxCommand> =
        kit.keymap().into_iter().filter(|(key, _)| key == "Enter").map(|(_, command)| command).collect();
    let mut plugins = vec![keymap(vec![
        ("Enter".to_owned(), counts(returned)),
        ("Shift-Enter".to_owned(), chain_commands(enters)),
        ("Mod-u".to_owned(), counts(chose_files)),
    ])];
    plugins.extend(markdown(MarkdownOptions::default()));
    plugins.extend(kit.plugins());
    let state = EditorState::create(EditorStateConfig::new(schema).plugins(plugins))
        .expect("the starter schema makes an editor");
    let chips = NodeViews::new().with(SESSION, Arc::new(Chip)).with(FILE, Arc::new(Chip));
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

impl Composer {
    pub fn build(
        self,
        placeholder: impl Fn() -> String + 'static,
        size: f32,
        line: f32,
        least: f32,
    ) -> impl IntoElement {
        let Self { draft, returned, chose_files, blank, handle, label, on_files, naming } = self;
        let session = session(returned, chose_files);
        let session_of = session.clone();
        let looked = session.clone();
        let look = move || blank.set(untouched(looked.state().doc()) && !looked.composing());
        let written = Rc::new(RefCell::new(String::new()));
        let wanted = written.clone();
        let into = session.clone();
        let after_put = look.clone();
        effect(move || {
            let text = draft.get();
            if *wanted.borrow() != text {
                *wanted.borrow_mut() = text.clone();
                untracked(|| {
                    put(&into, handle, &text, naming.as_ref());
                    after_put();
                });
            }
        });
        let from = session.clone();
        let after_change = look.clone();
        let changed = move |_: &_| {
            let text = markdown_of(from.state().doc());
            *written.borrow_mut() = text.clone();
            if draft.get_untracked() != text {
                draft.set(text);
            }
            after_change();
        };
        let classes = move || {
            let mut classes = RichEditorClasses::default();
            classes.content = Some(format!("px-3 py-[{}px]", (least - line) / 2.0).into());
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
                ("code".to_owned(), "font-mono bg-muted rounded-sm".to_owned()),
            ]));
            classes
        };
        let editor = rich_editor()
            .editor(session)
            .component_ref(&handle.editor)
            .on_focus(move || handle.focused.set(true))
            .on_blur(move || handle.focused.set(false))
            .on_composition_change(move |_: &_| look())
            .placeholder(move || blank.get().then(|| SharedString::from(placeholder())))
            .accessibility_label(label)
            .input_test_id("line")
            .classes(classes)
            .on_change(changed)
            .min_w(px(0.0))
            .min_h(px(least))
            .max_h(px(least + line * 4.0));
        let into = session_of.clone();
        editor.on_paste_files(move |paste: &RichEditorPastedFiles| {
            let (words, given) = pasted(&as_pasted(paste));
            if let Some(words) = words {
                into.paste_text(&words);
            }
            if let Some(on_files) = on_files.as_ref().filter(|_| !given.is_empty()) {
                on_files(given);
            }
        })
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
                state: gannet_proto::SessionState::Done,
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
        for text in ["w9 is gone", "Merged `gannet/w12` and `w12`", "See [@docs](https://example.com)", "gannet/w12"] {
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
}
