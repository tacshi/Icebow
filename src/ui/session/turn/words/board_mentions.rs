//! Inline `@mention` chips (`@all`, `@root`, `@parent`, and team member session IDs) for Team
//! Board posts and standalone Team Board update cards, rendered through the shared [`super`]
//! Markdown reader pipeline.

use std::collections::HashSet;

use icebow_proto::TeamSnapshot;
use nsh_base::text_view::{Block, CustomNode, Document, Inline, MarkdownExtension, MarkdownPlugin};
use nsh_core::prelude::*;

use crate::ui::line::board_mention_chip;

pub(super) const BOARD_MENTION: &str = "board_mention";
const BEFORE: &str = "before";
pub(super) const HANDLE: &str = "handle";
const PATTERN: &str = r"(?P<before>[A-Za-z0-9_.\-])?@(?P<handle>[A-Za-z0-9][A-Za-z0-9_-]{0,31})";

/// Built-in Team Board mention aliases shared by every team.
pub const BUILTIN_HANDLES: [&str; 3] = ["all", "root", "parent"];

/// All valid lowercase mention handles for `snap`: built-in aliases, the root session ID, and
/// every member session ID.
pub fn known_board_handles(snap: &TeamSnapshot) -> Vec<String> {
    let mut handles = Vec::with_capacity(snap.members.len() + BUILTIN_HANDLES.len() + 1);
    handles.extend(BUILTIN_HANDLES.iter().map(|s| (*s).to_owned()));
    handles.push(snap.root.0.to_ascii_lowercase());
    handles.extend(snap.members.iter().map(|m| m.session.0.to_ascii_lowercase()));
    handles
}

/// Whether `words` contains an `@` that could start a board mention.
pub(super) fn may_mention(words: &str) -> bool {
    words.contains('@')
}

/// Markdown inline pattern extension matching candidate `@handle` tokens outside code spans.
pub(super) fn extension() -> MarkdownExtension {
    MarkdownExtension::pattern(BOARD_MENTION, PATTERN)
}

/// Replaces valid known `@handle` nodes in `document` with clean [`BOARD_MENTION`] custom nodes
/// and restores unknown handles or email-preceded tokens (`user@root.com`) back to plain text.
pub(super) fn chips(document: &mut Document, known: &HashSet<String>) {
    fn walk_blocks(blocks: &mut [Block], known: &HashSet<String>) {
        for block in blocks {
            match block {
                Block::Paragraph { content, .. } | Block::Heading { content, .. } => walk_inlines(content, known),
                Block::Blockquote { children, .. } => walk_blocks(children, known),
                Block::List { items, .. } => {
                    for item in items {
                        walk_blocks(&mut item.children, known);
                    }
                }
                Block::Table(table) => {
                    for cell in table.head.iter_mut().chain(table.rows.iter_mut().flatten()) {
                        walk_inlines(&mut cell.content, known);
                    }
                }
                Block::Details { summary, children, .. } => {
                    walk_inlines(summary, known);
                    walk_blocks(children, known);
                }
                _ => {}
            }
        }
    }

    fn walk_inlines(content: &mut Vec<Inline>, known: &HashSet<String>) {
        let mut out = Vec::with_capacity(content.len());
        for mut inline in std::mem::take(content) {
            match inline {
                Inline::Custom(node) if node.name == BOARD_MENTION => {
                    let has_before = node.attributes.get(BEFORE).is_some_and(|b| !b.is_empty());
                    let handle = node.attributes.get(HANDLE).cloned().unwrap_or_default();
                    let lower = handle.to_ascii_lowercase();
                    if !has_before && !handle.is_empty() && known.contains(&lower) {
                        let chip = CustomNode::new(BOARD_MENTION)
                            .with_text(format!("@{handle}"))
                            .with_attribute(HANDLE, handle);
                        out.push(Inline::Custom(chip));
                    } else {
                        out.push(Inline::text(node.text));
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
                    walk_inlines(within, known);
                    out.push(inline);
                }
                _ => out.push(inline),
            }
        }
        *content = out;
    }

    walk_blocks(&mut document.blocks, known);
    for footnote in &mut document.footnotes {
        walk_blocks(&mut footnote.children, known);
    }
}

/// Plugin rendering [`BOARD_MENTION`] custom nodes as shared [`board_mention_chip`] inline views.
pub(super) struct BoardMentionPlugin;

impl MarkdownPlugin for BoardMentionPlugin {
    fn name(&self) -> &str {
        "board_mentions"
    }

    fn render(&self, node: &CustomNode) -> Option<AnyElement> {
        if node.name != BOARD_MENTION {
            return None;
        }
        let handle = node.attributes.get(HANDLE)?;
        Some(board_mention_chip(handle).into_element())
    }
}

#[cfg(test)]
mod tests {
    use nsh_base::text_view::{MarkdownOptions, Parser};

    use super::*;
    use crate::ui::{line::Fill, session::turn::words::mention};

    #[test]
    fn resolves_known_board_mentions_beside_bare_session_chips_without_touching_emails_or_code() {
        let extensions = vec![extension(), mention::extension_for(&[])];
        let parser = Parser::new()
            .options(MarkdownOptions { preserve_line_breaks: true, ..MarkdownOptions::default() })
            .extensions(extensions);
        let mut doc = parser
            .markdown("Ask @root and @w-b0ngq2 about w-1g32z3, ignore @unknown, user@root.com, and `@root` in code.");
        let known_board: HashSet<String> = ["all", "root", "w-b0ngq2"].into_iter().map(str::to_owned).collect();
        chips(&mut doc, &known_board);
        mention::chips(&mut doc, &|id: &str, _| id == "w-1g32z3", Fill::Page);

        let mut board_hits = Vec::new();
        let mut session_hits = Vec::new();
        for block in &doc.blocks {
            if let Block::Paragraph { content, .. } = block {
                for inline in content {
                    if let Inline::Custom(node) = inline {
                        if node.name == BOARD_MENTION {
                            board_hits.push(node.attributes.get(HANDLE).cloned().unwrap_or_default());
                        } else if node.name == crate::timeline::naming::SESSION {
                            session_hits
                                .push(node.attributes.get(crate::timeline::naming::ID).cloned().unwrap_or_default());
                        }
                    }
                }
            }
        }
        assert_eq!(board_hits, vec!["root", "w-b0ngq2"]);
        assert_eq!(session_hits, vec!["w-1g32z3"]);
    }
}
