//! The sessions and files the words of a conversation name, read out of their Markdown as chips
//! (see [`crate::timeline::naming`]). The first time a message names a session, its chip has the
//! session's title too. A name of a session the app does not know stays as it was written, and so
//! does one inside another name: a branch or a path (`gannet/w4`), a web address (`w3.org`).

use std::{collections::HashSet, rc::Rc};

use nsh_base::{
    TextView, TextViewElement,
    text_view::{Block, CustomNode, Document, Inline, MarkdownExtension, MarkdownPlugin, MarkdownPlugins},
};
use nsh_core::prelude::*;

use crate::{
    timeline::naming::{self as names, AFTER, BEFORE, FILE, ID, NAME, ON, PATH, SESSION},
    ui::line::{Fill, Naming, file_chip, session_chip},
};

const FIRST: &str = "first";
/// Marks the chips of what the person said, which stand on its bubble.
const BUBBLE: &str = "bubble";

/// `shown` showing Markdown `words`, read with `extensions`; with `naming`, each session and file
/// the words name is a [`SESSION`] or [`FILE`] node for [`Chipped`], its chip standing on `fill`.
pub(super) fn reading(
    shown: TextViewElement,
    words: impl Fn() -> SharedString + 'static,
    extensions: Vec<MarkdownExtension>,
    naming: Option<Naming>,
    fill: Fill,
) -> TextViewElement {
    let shown = shown.extensions(extensions.clone());
    let Some(naming) = naming else {
        return shown.markdown(move || Some(words()));
    };
    let words = computed(words);
    // Words that name nothing are read as the view reads them, a little more each time a reply
    // grows; those that may name something are read whole here, to know which time is the first.
    let may_name = |words: &str| names::may_name(words) || names::may_link(words);
    let plain = move || words.with(|words| (!may_name(words)).then(|| words.clone()));
    let chipped = computed(move || {
        let words = words.get();
        may_name(&words).then(|| {
            let mut all = extensions.clone();
            all.push(MarkdownExtension::pattern(SESSION, names::pattern(&naming.computers())));
            let mut document = TextView::parse(words.to_string(), None, Some(all));
            chips(&mut document, &|id: &str, on: Option<&str>| naming.named(id, on).is_some(), fill);
            document
        })
    });
    shown.markdown(plain).document(move || chipped.get())
}

/// `document` with the sessions it names that `known` knows, and the files its links name, as
/// chips standing on `fill`, the first one for each session marked; a name of a session `known`
/// does not know is words again.
fn chips(document: &mut Document, known: &dyn Fn(&str, Option<&str>) -> bool, fill: Fill) {
    let mut reading = Chips { known, fill, seen: HashSet::new() };
    reading.blocks(&mut document.blocks);
    for footnote in &mut document.footnotes {
        reading.blocks(&mut footnote.children);
    }
}

struct Chips<'a> {
    known: &'a dyn Fn(&str, Option<&str>) -> bool,
    fill: Fill,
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
                Inline::Link { ref url, content: ref within, .. } => {
                    let words: String = within.iter().map(Inline::plain_text).collect();
                    match names::file_linked(&words, url) {
                        Some((name, path)) => read.push(Inline::Custom(self.file(&name, &path))),
                        None => read.push(inline),
                    }
                }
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

    /// `chip` standing on this reading's fill.
    fn on_fill(&self, chip: CustomNode) -> CustomNode {
        if self.fill == Fill::Bubble { chip.with_attribute(BUBBLE, "1") } else { chip }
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
        read.push(Inline::Custom(self.on_fill(chip)));
        if !after.is_empty() {
            read.push(Inline::text(after));
        }
    }

    /// File `path`, called `name`, as a chip.
    fn file(&self, name: &str, path: &str) -> CustomNode {
        let chip =
            CustomNode::new(FILE).with_text(format!("@{path}")).with_attribute(PATH, path).with_attribute(NAME, name);
        self.on_fill(chip)
    }
}

/// The plugin the views below read with to show the sessions and files their words name: each
/// chip is then the words' own inline view, which sits in its line and copies as its name.
/// (`renderCustom` would set it in a holder of the text view's, which keeps neither.)
pub(super) fn shown_as_chips(naming: Naming) -> MarkdownPlugins {
    use_context::<MarkdownPlugins>().unwrap_or_default().with(Chipped(naming))
}

struct Chipped(Naming);

impl MarkdownPlugin for Chipped {
    fn name(&self) -> &str {
        "mentions"
    }

    fn render(&self, node: &CustomNode) -> Option<AnyElement> {
        let fill = if node.attributes.contains_key(BUBBLE) { Fill::Bubble } else { Fill::Page };
        let given = |key: &str| node.attributes.get(key).cloned();
        match node.name.as_str() {
            SESSION => {
                let id = given(ID).unwrap_or_else(|| node.text.clone());
                let first = node.attributes.contains_key(FIRST);
                Some(session_chip(&id, given(ON).as_deref(), first, fill, &self.0, true).into_element())
            }
            FILE => {
                let path = given(PATH)?;
                let name = given(NAME).unwrap_or_else(|| path.clone());
                let open = self.0.opens_files().then(|| {
                    let (naming, path) = (self.0.clone(), path.clone());
                    Rc::new(move || naming.open_file(&path)) as Rc<dyn Fn()>
                });
                Some(file_chip(&name, &path, fill, open).into_element())
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use nsh_core::prelude::SharedString;

    use super::*;

    fn read(words: &str, computers: &[&str], known: &[(&str, Option<&str>)]) -> Document {
        let computers: Vec<SharedString> = computers.iter().map(|name| SharedString::from(name.to_string())).collect();
        let extensions = vec![MarkdownExtension::pattern(SESSION, names::pattern(&computers))];
        let mut document = TextView::parse(words.to_owned(), None, Some(extensions));
        let known = |id: &str, on: Option<&str>| known.iter().any(|(known, there)| *known == id && *there == on);
        chips(&mut document, &known, Fill::Page);
        document
    }

    /// The paragraph's inlines, a session's chip as `[w4]`, or `[w4*]` the first time, and a file's
    /// as `[file path]`.
    fn shown(document: &Document) -> Vec<String> {
        fn line(content: &[Inline], out: &mut String) {
            for inline in content {
                match inline {
                    Inline::Custom(node) if node.name == SESSION => {
                        let first = if node.attributes.contains_key(FIRST) { "*" } else { "" };
                        let on = node.attributes.get(ON).map(|on| format!(" @{on}")).unwrap_or_default();
                        out.push_str(&format!("[{}{first}{on}]", node.text));
                    }
                    Inline::Custom(node) if node.name == FILE => {
                        out.push_str(&format!("[file {}]", node.attributes.get(PATH).cloned().unwrap_or_default()));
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
    fn a_computer_is_named_as_it_is_written() {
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

    #[test]
    fn a_link_to_a_file_is_its_chip_and_a_link_to_a_page_stays_a_link() {
        let words = "Check [@moon.rs](src/moon.rs), [@my notes.md](<notes/my notes.md>) and [@docs](https://x.org).";
        let document = read(words, &[], &[]);
        assert_eq!(shown(&document), ["Check [file src/moon.rs], [file notes/my notes.md] and @docs."]);
    }
}
