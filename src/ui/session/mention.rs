//! The sessions an agent names in its words, by their ids: `w4` for one on the computer it works
//! on, `w7 on The studio PC` for one on another. Each shows as a chip with its project's mark, its
//! state and its id, and opens the session when pressed; the first time a message names a
//! session, its chip has the session's title too. An id no session has stays as it was written,
//! and so does one inside another name: a branch or a path (`gannet/w4`), a web address (`w3.org`).

use std::{collections::HashSet, rc::Rc};

use gannet_proto::SessionState;
use nsh_base::{
    TextView, TextViewElement,
    text_view::{Block, CustomNode, Document, Inline, MarkdownExtension, MarkdownPlugin, MarkdownPlugins},
    theme,
};
use nsh_core::prelude::*;

use crate::ui::{
    status::session_mark,
    text::{STRONG, Type, label},
    tokens::{self, Corner},
};

/// The custom nodes the sessions named are read as.
const SESSION: &str = "session";
const ID: &str = "id";
const ON: &str = "on";
/// What joins an id to the name around it: a slash before it, a slash or a web address's dot after.
const BEFORE: &str = "before";
const AFTER: &str = "after";
const FIRST: &str = "first";
const CHIP: f32 = 20.0;
const MARK: f32 = 14.0;
const TITLE: f32 = 220.0;

/// A session as a chip shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct Named {
    pub title: SharedString,
    pub folders: Vec<SharedString>,
    pub state: SessionState,
}

/// The sessions the words of one session can name, as the app knows them.
pub trait Sessions {
    /// The names of the computers sessions run on.
    fn computers(&self) -> Vec<SharedString>;
    /// Session `id` on computer `on`, or on the words' own computer when `None`, as it is now.
    fn named(&self, id: &str, on: Option<&str>) -> Option<Named>;
    /// Opens session `id` on computer `on`.
    fn open(&self, id: &str, on: Option<&str>);
}

/// What the history below gives the words it shows, to find the sessions they name.
pub type Naming = Rc<dyn Sessions>;

/// `shown` showing Markdown `words`, read with `extensions`; with `sessions`, each session the
/// words name is a [`SESSION`] node for [`chip`].
pub(super) fn reading(
    shown: TextViewElement,
    words: impl Fn() -> SharedString + 'static,
    extensions: Vec<MarkdownExtension>,
    sessions: Option<Naming>,
) -> TextViewElement {
    let shown = shown.extensions(extensions.clone());
    let Some(sessions) = sessions else {
        return shown.markdown(move || Some(words()));
    };
    let words = computed(words);
    // Words that name no session are read as the view reads them, a little more each time a reply
    // grows; those that may name one are read whole here, to know which time is the first.
    let plain = move || words.with(|words| (!may_name(words)).then(|| words.clone()));
    let chipped = computed(move || {
        let words = words.get();
        may_name(&words).then(|| {
            let mut all = extensions.clone();
            all.push(MarkdownExtension::pattern(SESSION, pattern(&sessions.computers())));
            let mut document = TextView::parse(words.to_string(), None, Some(all));
            chips(&mut document, &|id: &str, on: Option<&str>| sessions.named(id, on).is_some());
            document
        })
    });
    shown.markdown(plain).document(move || chipped.get())
}

/// Whether `words` may name a session: a `w` that starts a word, a digit after it.
fn may_name(words: &str) -> bool {
    let mut before = None;
    let mut letters = words.chars().peekable();
    while let Some(letter) = letters.next() {
        let starts = !before.is_some_and(|before: char| before.is_alphanumeric() || before == '_');
        if letter == 'w' && starts && letters.peek().is_some_and(char::is_ascii_digit) {
            return true;
        }
        before = Some(letter);
    }
    false
}

/// How words name a session: `w4`, and `w7 on The studio PC` for one on computer The studio PC,
/// one of `computers`. An id joined to the name around it (`gannet/w4`, `w4/src`, `w3.org`) is not
/// a name of a session; the pattern matches it with what joins it, to be read as words.
fn pattern(computers: &[SharedString]) -> String {
    let id = format!(r"(?P<{BEFORE}>[/\\])?\bw(?P<{ID}>[1-9][0-9]*)\b(?P<{AFTER}>[/\\]|\.\w)?");
    if computers.is_empty() {
        return id;
    }
    let mut ordered: Vec<&str> = computers.iter().map(SharedString::as_str).collect();
    ordered.sort_by_key(|name| std::cmp::Reverse(name.len()));
    let names: Vec<String> = ordered
        .into_iter()
        .map(|name| {
            let suffix = if name.chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_') { r"\b" } else { "" };
            format!("{}{suffix}", escaped(name))
        })
        .collect();
    format!(r"{id}(?: on (?P<{ON}>(?i:{})))?", names.join("|"))
}

/// `name` matched as it is, in a regular expression.
fn escaped(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for letter in name.chars() {
        if r"\.+*?()|[]{}^$#&-~".contains(letter) {
            out.push('\\');
        }
        out.push(letter);
    }
    out
}

/// `document` with the sessions it names that `known` knows as chips, the first one for each
/// session marked; a name of a session `known` does not know is words again.
fn chips(document: &mut Document, known: &dyn Fn(&str, Option<&str>) -> bool) {
    let mut reading = Chips { known, seen: HashSet::new() };
    reading.blocks(&mut document.blocks);
    for footnote in &mut document.footnotes {
        reading.blocks(&mut footnote.children);
    }
}

struct Chips<'a> {
    known: &'a dyn Fn(&str, Option<&str>) -> bool,
    /// The sessions named so far, by computer (empty for the words' own) and id.
    seen: HashSet<(String, String)>,
}

impl Chips<'_> {
    fn blocks(&mut self, blocks: &mut [Block]) {
        for block in blocks {
            match block {
                Block::Paragraph { content } | Block::Heading { content, .. } => self.inlines(content),
                Block::Blockquote { children, .. } => self.blocks(children),
                Block::List { items, .. } => {
                    for item in items {
                        self.blocks(&mut item.children);
                    }
                }
                Block::Table(table) => {
                    for cell in table.head.iter_mut().chain(table.rows.iter_mut().flatten()) {
                        self.inlines(&mut cell.content);
                    }
                }
                Block::Details { summary, children, .. } => {
                    self.inlines(summary);
                    self.blocks(children);
                }
                _ => {}
            }
        }
    }

    fn inlines(&mut self, content: &mut Vec<Inline>) {
        let mut read = Vec::with_capacity(content.len());
        for mut inline in std::mem::take(content) {
            match inline {
                Inline::Custom(node) if node.name == SESSION => self.named(node, &mut read),
                Inline::Strong { content: ref mut within }
                | Inline::Emphasis { content: ref mut within }
                | Inline::Strikethrough { content: ref mut within }
                | Inline::Underline { content: ref mut within }
                | Inline::Highlight { content: ref mut within, .. }
                | Inline::TextStyle { content: ref mut within, .. }
                | Inline::Superscript { content: ref mut within }
                | Inline::Small { content: ref mut within }
                | Inline::Subscript { content: ref mut within } => {
                    self.inlines(within);
                    read.push(inline);
                }
                _ => read.push(inline),
            }
        }
        *content = read;
    }

    /// The name of a session `node` as a chip, and the words after its id (` on The studio PC`).
    fn named(&mut self, node: CustomNode, read: &mut Vec<Inline>) {
        let id = node.attributes.get(ID).map(|digits| format!("w{digits}")).unwrap_or_default();
        let on = node.attributes.get(ON).filter(|on| !on.is_empty()).cloned();
        let joined = [BEFORE, AFTER].iter().any(|side| node.attributes.get(*side).is_some_and(|by| !by.is_empty()));
        if id.is_empty() || joined || !(self.known)(&id, on.as_deref()) {
            read.push(Inline::text(node.text));
            return;
        }
        let after = node.text.get(id.len()..).unwrap_or_default().to_owned();
        let first = self.seen.insert((on.as_deref().unwrap_or_default().to_lowercase(), id.clone()));
        let mut chip = CustomNode::new(SESSION).with_text(id.clone()).with_attribute(ID, id);
        if let Some(on) = on {
            chip = chip.with_attribute(ON, on);
        }
        if first {
            chip = chip.with_attribute(FIRST, "1");
        }
        read.push(Inline::Custom(chip));
        if !after.is_empty() {
            read.push(Inline::text(after));
        }
    }
}

/// The plugin the views below read with to show the sessions their words name: each chip is then
/// the words' own inline view, which sits in its line and copies as its id. (`renderCustom` would
/// set it in a holder of the text view's, which keeps neither.)
pub(super) fn shown_as_chips(sessions: Naming) -> MarkdownPlugins {
    use_context::<MarkdownPlugins>().unwrap_or_default().with(Chipped(sessions))
}

struct Chipped(Naming);

impl MarkdownPlugin for Chipped {
    fn name(&self) -> &str {
        SESSION
    }

    fn render(&self, node: &CustomNode) -> Option<AnyElement> {
        (node.name == SESSION).then(|| chip(node, &self.0))
    }
}

/// A [`SESSION`] node as a chip that opens the session: its mark, its id, and its title the first
/// time the words name it. It stands on its line's baseline by its id's, as the words around it do.
fn chip(node: &CustomNode, sessions: &Naming) -> AnyElement {
    let written = SharedString::from(node.text.clone());
    let sessions = sessions.clone();
    let id = SharedString::from(node.attributes.get(ID).cloned().unwrap_or_else(|| node.text.clone()));
    let on = node.attributes.get(ON).cloned();
    let first = node.attributes.contains_key(FIRST);
    let named = {
        let (sessions, id, on) = (sessions.clone(), id.clone(), on.clone());
        computed(move || sessions.named(&id, on.as_deref()))
    };
    let title = move || named.with(|named| named.as_ref().map(|named| named.title.clone()).unwrap_or_default());
    let folders = move || named.with(|named| named.as_ref().map(|named| named.folders.clone()).unwrap_or_default());
    let state = move || named.with(|named| named.as_ref().map_or(SessionState::Done, |named| named.state));
    let spoken = {
        let id = id.clone();
        move || SharedString::from(format!("Session {id}: {}", title()))
    };
    let titled = first.then(|| {
        label(title, Type::Step)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .max_w(px(TITLE))
            .number_of_lines(1_u32)
            .text_color(|| theme().muted_foreground)
    });
    let open = move || sessions.open(&id, on.as_deref());
    view()
        .flex_row()
        .items_center()
        .gap_1()
        .h(px(CHIP))
        .px_1p5()
        .rounded(|| tokens::corner(Corner::Small))
        .bg(|| theme().muted)
        .hover(|s| s.bg(|| theme().border))
        .role(AccessibilityRole::Button)
        .label(spoken)
        .copy_text(written.clone())
        .on_press(open)
        .child(session_mark(folders, state, MARK))
        .child(label(written, Type::Step).font_weight(STRONG).text_color(|| theme().foreground))
        .child(titled)
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(words: &str, computers: &[&str], known: &[(&str, Option<&str>)]) -> Document {
        let computers: Vec<SharedString> = computers.iter().map(|name| SharedString::from(name.to_string())).collect();
        let extensions = vec![MarkdownExtension::pattern(SESSION, pattern(&computers))];
        let mut document = TextView::parse(words.to_owned(), None, Some(extensions));
        let known = |id: &str, on: Option<&str>| known.iter().any(|(known, there)| *known == id && *there == on);
        chips(&mut document, &known);
        document
    }

    /// The paragraph's inlines, a chip as `[w4]`, or `[w4*]` the first time.
    fn shown(document: &Document) -> Vec<String> {
        fn line(content: &[Inline], out: &mut String) {
            for inline in content {
                match inline {
                    Inline::Custom(node) if node.name == SESSION => {
                        let first = if node.attributes.contains_key(FIRST) { "*" } else { "" };
                        let on = node.attributes.get(ON).map(|on| format!(" @{on}")).unwrap_or_default();
                        out.push_str(&format!("[{}{first}{on}]", node.text));
                    }
                    Inline::Strong { content } => line(content, out),
                    other => out.push_str(&other.plain_text()),
                }
            }
        }
        document
            .blocks
            .iter()
            .map(|block| {
                let mut out = String::new();
                match block {
                    Block::Paragraph { content } => line(content, &mut out),
                    other => out.push_str(&other.plain_text()),
                }
                out
            })
            .collect()
    }

    #[test]
    fn a_session_named_again_is_a_chip_without_its_title() {
        let document =
            read("**w4 went beyond what I asked.**\n\nw3 has it. w4 also asks.", &[], &[("w3", None), ("w4", None)]);
        assert_eq!(shown(&document), ["[w4*] went beyond what I asked.", "[w3*] has it. [w4] also asks."]);
    }

    #[test]
    fn an_id_no_session_has_stays_words() {
        let document = read("w9 is gone, w4 is not.", &[], &[("w4", None)]);
        assert_eq!(shown(&document), ["w9 is gone, [w4*] is not."]);
    }

    #[test]
    fn code_links_and_addresses_keep_their_words() {
        let words = "Merged `gannet/w4`, see [w4](https://example.com) and w4.org; w4 is done.";
        let document = read(words, &[], &[("w4", None)]);
        assert_eq!(shown(&document), ["Merged gannet/w4, see w4 and w4.org; [w4*] is done."]);
    }

    #[test]
    fn an_id_in_a_branch_or_a_path_keeps_its_words() {
        let words = r"Rebased gannet/w4 in worktrees/w4/src and C:\work\w4, so w4 is done.";
        let document = read(words, &[], &[("w4", None)]);
        assert_eq!(shown(&document), [r"Rebased gannet/w4 in worktrees/w4/src and C:\work\w4, so [w4*] is done."]);
    }

    #[test]
    fn a_session_on_another_computer_is_named_with_it() {
        let words = "w7 on The studio PC builds it while w7 here waits.";
        let document = read(words, &["The studio PC"], &[("w7", Some("The studio PC")), ("w7", None)]);
        assert_eq!(shown(&document), ["[w7* @The studio PC] on The studio PC builds it while [w7*] here waits."]);
    }

    #[test]
    fn words_that_may_name_a_session_have_a_w_and_a_digit_starting_a_word() {
        assert!(may_name("w4 is done"));
        assert!(may_name("ask (w12)"));
        assert!(!may_name("new4 and sw3"));
        assert!(!may_name("no session here"));
    }

    #[test]
    fn a_computer_is_named_as_it_is_written() {
        assert_eq!(escaped("Rocky's Mac (2)"), r"Rocky's Mac \(2\)");
        assert!(pattern(&["A.B".into()]).ends_with(r"(?: on (?P<on>(?i:A\.B\b)))?"));
        let document = read(
            "w7 on Rocky's Mac (2) is done, and w8 on Mac Studio too.",
            &["Mac", "Mac Studio", "Rocky's Mac (2)"],
            &[("w7", Some("Rocky's Mac (2)")), ("w8", Some("Mac Studio"))],
        );
        assert_eq!(
            shown(&document),
            ["[w7* @Rocky's Mac (2)] on Rocky's Mac (2) is done, and [w8* @Mac Studio] on Mac Studio too."]
        );
    }
}
