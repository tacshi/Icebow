//! The pictures the words of a conversation show. In a line of words a picture is no taller than
//! the words, too small to make out, so each run of them is set apart under the words before it:
//! side by side while the column has room, each as large as it can be read at. A picture pressed
//! opens to be looked at, with the conversation's others to turn to.

use crate::i18n::tr_args;
use std::rc::Rc;

use nsh_base::{
    ButtonElement, TextView,
    text_view::{Block, CustomNode, Document, Inline, MarkdownPlugin},
};
use nsh_core::{ResizeMode, element::ImageSrc, prelude::*};

use super::super::drawing::WIDE;
use crate::ui::{
    button::{NavFocusable, focus_ring},
    status::muted_ring,
    text::{Type, label},
};

/// A run of pictures set apart: a block of its own, holding them as a paragraph, which is what a
/// copy of the words writes.
const PICTURES: &str = "pictures";
/// How tall a picture is at most: a phone's screenshot is read at this height. One wider than the
/// column is narrowed to it, its height following.
const TALL: f32 = 320.0;
/// What a picture with no words of its own is called.
const UNNAMED: &str = "app.turn_words.picture";

/// What a picture pressed opens: the pictures of its run, by name and address, and which of them.
pub(super) type Look = Rc<dyn Fn(Vec<(SharedString, SharedString)>, usize)>;

/// Whether `words` may show a picture, written in Markdown or in HTML.
pub(super) fn may_show(words: &str) -> bool {
    words.contains("![") || words.as_bytes().windows(4).any(|four| four.eq_ignore_ascii_case(b"<img"))
}

/// Replaces every non-HTTP(S) `Inline::Image` anywhere in `document` (including blockquotes,
/// lists, tables, details, footnotes, links, and nested formatting/custom nodes) with a plain
/// `[Image]` / `[Image: alt]` text placeholder before rendering or picture extraction.
pub(super) fn strip_non_http_images(document: &mut Document) {
    strip_non_http_in_blocks(&mut document.blocks);
    for footnote in &mut document.footnotes {
        strip_non_http_in_blocks(&mut footnote.children);
    }
}

fn strip_non_http_in_blocks(blocks: &mut [Block]) {
    for block in blocks {
        match block {
            Block::Paragraph { content, .. } | Block::Heading { content, .. } => {
                strip_non_http_in_inlines(content);
            }
            Block::Blockquote { children, .. } => strip_non_http_in_blocks(children),
            Block::List { items, .. } => {
                for item in items {
                    strip_non_http_in_blocks(&mut item.children);
                }
            }
            Block::CodeBlock(code) => strip_non_http_in_inlines(&mut code.content),
            Block::Table(table) => {
                for cell in &mut table.head {
                    strip_non_http_in_inlines(&mut cell.content);
                }
                for row in &mut table.rows {
                    for cell in row {
                        strip_non_http_in_inlines(&mut cell.content);
                    }
                }
            }
            Block::Details { summary, children, .. } => {
                strip_non_http_in_inlines(summary);
                strip_non_http_in_blocks(children);
            }
            Block::Custom(node) => {
                strip_non_http_in_inlines(&mut node.content);
                strip_non_http_in_blocks(&mut node.children);
            }
            Block::Math { .. } | Block::Rule | _ => {}
        }
    }
}

fn strip_non_http_in_inlines(inlines: &mut [Inline]) {
    for inline in inlines {
        match inline {
            Inline::Image(img) => {
                if !crate::ui::is_safe_http_url(&img.src) {
                    let alt = img.alt.trim();
                    let text = if alt.is_empty() { "[Image]".to_owned() } else { format!("[Image: {alt}]") };
                    *inline = Inline::Text { text };
                }
            }
            Inline::Strong { content }
            | Inline::Emphasis { content }
            | Inline::Strikethrough { content }
            | Inline::Underline { content }
            | Inline::Highlight { content, .. }
            | Inline::SearchMatch { content, .. }
            | Inline::TextStyle { content, .. }
            | Inline::Superscript { content }
            | Inline::Small { content }
            | Inline::Subscript { content }
            | Inline::Link { content, .. } => strip_non_http_in_inlines(content),
            Inline::Custom(node) => {
                strip_non_http_in_inlines(&mut node.content);
                strip_non_http_in_blocks(&mut node.children);
            }
            Inline::Text { .. }
            | Inline::Code { .. }
            | Inline::Keyboard { .. }
            | Inline::Math { .. }
            | Inline::Break
            | Inline::FootnoteReference { .. }
            | _ => {}
        }
    }
}

/// `document` with the pictures its paragraphs show set apart: each run of them a [`PICTURES`]
/// block, between the words before it and those after it.
pub(super) fn set_apart(document: &mut Document) {
    apart(&mut document.blocks);
    for footnote in &mut document.footnotes {
        apart(&mut footnote.children);
    }
}

fn apart(blocks: &mut Vec<Block>) {
    let mut read = Vec::with_capacity(blocks.len());
    for mut block in std::mem::take(blocks) {
        match &mut block {
            Block::Paragraph { content, .. } if content.iter().any(is_picture) => {
                read.extend(split(std::mem::take(content)));
                continue;
            }
            Block::Blockquote { children, .. } | Block::Details { children, .. } => apart(children),
            Block::List { items, .. } => items.iter_mut().for_each(|item| apart(&mut item.children)),
            _ => {}
        }
        read.push(block);
    }
    *blocks = read;
}

/// Paragraph `content` as the blocks it is with its pictures set apart: words and runs of pictures
/// in turn, as they come. What is blank between two pictures goes, and so does what is blank at
/// either end of words.
fn split(content: Vec<Inline>) -> Vec<Block> {
    let mut parts: Vec<(bool, Vec<Inline>)> = Vec::new();
    for inline in content {
        let picture = is_picture(&inline);
        if picture
            && let [.., (true, _), (false, between)] = parts.as_slice()
            && between.iter().all(is_blank)
        {
            parts.pop();
        }
        match parts.last_mut() {
            Some((pictures, run)) if *pictures == picture => run.push(inline),
            _ => parts.push((picture, vec![inline])),
        }
    }
    let block = |(pictures, run): (bool, Vec<Inline>)| {
        if pictures {
            Some(Block::Custom(CustomNode::new(PICTURES).with_children(vec![Block::paragraph(run)])))
        } else {
            worded(run)
        }
    };
    parts.into_iter().filter_map(block).collect()
}

/// Words `run` as a paragraph, without what is blank at either end; `None` when that is all.
fn worded(mut run: Vec<Inline>) -> Option<Block> {
    while run.last().is_some_and(is_blank) {
        run.pop();
    }
    let first = run.iter().position(|inline| !is_blank(inline))?;
    run.drain(..first);
    if let Some(Inline::Text { text }) = run.first_mut() {
        *text = text.trim_start().to_owned();
    }
    if let Some(Inline::Text { text }) = run.last_mut() {
        *text = text.trim_end().to_owned();
    }
    Some(Block::paragraph(run))
}

fn is_picture(inline: &Inline) -> bool {
    matches!(inline, Inline::Image(_))
}

fn is_blank(inline: &Inline) -> bool {
    match inline {
        Inline::Text { text } => text.trim().is_empty(),
        Inline::Break => true,
        _ => false,
    }
}

/// The pictures `words` show, as [`set_apart`] sets them apart and in their order: by what they
/// show, and where they load from.
pub(in crate::ui::session) fn shown_in(words: &str) -> Vec<(SharedString, SharedString)> {
    let mut shown = Vec::new();
    if may_show(words) {
        let document = TextView::parse(words.to_owned(), None, None);
        let notes = document.footnotes.iter().map(|footnote| &footnote.children);
        for blocks in std::iter::once(&document.blocks).chain(notes) {
            pictures_in(blocks, &mut shown);
        }
    }
    shown
}

fn pictures_in(blocks: &[Block], shown: &mut Vec<(SharedString, SharedString)>) {
    for block in blocks {
        match block {
            Block::Paragraph { content, .. } => shown.extend(content.iter().filter_map(named)),
            Block::Blockquote { children, .. } | Block::Details { children, .. } => pictures_in(children, shown),
            Block::List { items, .. } => items.iter().for_each(|item| pictures_in(&item.children, shown)),
            _ => {}
        }
    }
}

/// Picture `inline` by what it shows, and where it loads from.
fn named(inline: &Inline) -> Option<(SharedString, SharedString)> {
    let Inline::Image(image) = inline else { return None };
    let unnamed = crate::i18n::tr_string(UNNAMED);
    let name = match image.alt.trim() {
        "" => &unnamed,
        alt => alt,
    };
    Some((name.to_owned().into(), image.src.clone().into()))
}

/// The plugin the views below read with to show the pictures set apart in their words, each opened
/// by its [`Look`] when pressed.
pub(super) struct Shown(pub(super) Look);

impl MarkdownPlugin for Shown {
    fn name(&self) -> &str {
        PICTURES
    }

    fn render(&self, node: &CustomNode) -> Option<AnyElement> {
        (node.name == PICTURES).then(|| run(held(node), self.0.clone()).into_element())
    }
}

/// The pictures set apart in `node`.
fn held(node: &CustomNode) -> Vec<(SharedString, SharedString)> {
    let mut held = Vec::new();
    pictures_in(&node.children, &mut held);
    held
}

/// Pictures `all` side by side, on as many rows as the column needs.
fn run(all: Vec<(SharedString, SharedString)>, look: Look) -> View {
    let all = Rc::new(all);
    let pictures = all.iter().enumerate().map(|(at, (name, address))| {
        let (all, look) = (all.clone(), look.clone());
        picture(name.clone(), address.clone(), move || look(all.to_vec(), at))
    });
    view().flex_row().flex_wrap().items_start().gap_2().children(pictures)
}

fn is_unresolved_kept_picture(address: &str) -> bool {
    address.starts_with("icebow:")
}

/// Picture `name` at `address`, pressed to `look` at it: as wide as its shape is at [`TALL`], but
/// never wider than its pixels, a point to each, nor than the column; its height follows its
/// width. Until it loads it has a screen's shape; one that cannot load is its name.
fn picture(name: SharedString, address: SharedString, look: impl Fn() + 'static) -> ButtonElement {
    let unresolved = is_unresolved_kept_picture(&address);
    let natural = signal(None::<(f32, f32)>);
    let loaded_ok = signal(false);
    let failed = signal(false);
    let ratio = move || natural.get().map_or(WIDE, |(wide, high)| wide / high);
    let wide = move || natural.get().map_or(TALL * WIDE, |(wide, high)| wide.min(TALL * wide / high));
    let seen = move || {
        let frame = if unresolved {
            view().w_full().aspect_ratio(WIDE).into_element()
        } else {
            let loaded = move |size: &Size<DevicePixels>| {
                loaded_ok.set(true);
                let (wide, high) = (size.width.0 as f32, size.height.0 as f32);
                if wide > 0.0 && high > 0.0 {
                    natural.set(Some((wide, high)));
                }
            };
            image(ImageSrc::from(address.clone()))
                .test_id("markdown-picture-image")
                .w_full()
                .aspect_ratio(ratio)
                .object_fit(ResizeMode::Contain)
                .fade_duration(if reduce_motion() { 0.0 } else { 180.0 })
                .on_load(loaded)
                .on_error(move |_: &str| failed.set(true))
                .into_element()
        };
        let loading = when(
            move || unresolved || (!loaded_ok.get() && !failed.get()),
            || {
                view()
                    .absolute()
                    .inset(px(0.0))
                    .items_center()
                    .justify_center()
                    .pointer_events(PointerEvents::None)
                    .child(muted_ring(16.0))
            },
        );
        view().w_full().relative().child(frame).child(loading)
    };
    let spoken = tr_args("app.line_file_browser.look_at_name", &[("name", &name)]);
    let unseen = move || label(name.clone(), Type::Meta).number_of_lines(1).text_color(crate::ui::paint::MUTED_FG);
    let look = Rc::new(look);
    let look_nav = Rc::clone(&look);
    let interactive = move || !unresolved && !failed.get();
    nsh_base::button()
        .style_with(move |s| if failed.get() { s.px_2().py_1() } else { s.w(px(wide())).max_w(relative(1.0)) })
        .rounded(crate::ui::paint::CORNER_MD)
        .overflow_hidden()
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .bg(crate::ui::paint::MUTED)
        .focus_visible(focus_ring)
        .disabled(move || !interactive())
        .accessibility_label(move || Some(spoken.clone()))
        .on_press(move || look())
        .nav_focus_in_scope_when(10, 35, false, interactive, move || {
            look_nav();
            true
        })
        .child(when(move || !failed.get(), seen))
        .child(when(move || failed.get(), unseen))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(words: &str) -> Document {
        let mut document = TextView::parse(words.to_owned(), None, None);
        set_apart(&mut document);
        document
    }

    /// The blocks of `blocks` in short: a paragraph as its words, a run of pictures as their
    /// addresses in brackets, a list as its items' blocks.
    fn shown(blocks: &[Block]) -> Vec<String> {
        blocks
            .iter()
            .flat_map(|block| match block {
                Block::Custom(node) if node.name == PICTURES => {
                    let addresses: Vec<String> =
                        held(node).into_iter().map(|(_, address)| address.to_string()).collect();
                    vec![format!("[{}]", addresses.join(" "))]
                }
                Block::List { items, .. } => items.iter().flat_map(|item| shown(&item.children)).collect(),
                other => vec![other.plain_text()],
            })
            .collect()
    }

    #[test]
    fn a_picture_in_a_line_of_words_goes_under_them() {
        let document = read("Before, the page jumps to the top: ![Jumps](before.png)\n\nAfter, it stays.");
        assert_eq!(shown(&document.blocks), ["Before, the page jumps to the top:", "[before.png]", "After, it stays."]);
    }

    #[test]
    fn pictures_one_after_another_are_one_run_and_words_between_part_them() {
        let document = read("Both: ![A](a.png) ![B](b.png)\n![C](c.png) and then ![D](d.png) to end.");
        assert_eq!(shown(&document.blocks), ["Both:", "[a.png b.png c.png]", "and then", "[d.png]", "to end."]);
    }

    #[test]
    fn a_paragraph_of_pictures_alone_is_a_run_and_one_without_stays_as_written() {
        let document = read("![A](a.png)\n\nNo pictures, but **bold** and `code`.");
        assert_eq!(shown(&document.blocks), ["[a.png]", "No pictures, but bold and code."]);
        assert!(matches!(&document.blocks[1], Block::Paragraph { content, .. } if content.len() == 5));
    }

    #[test]
    fn pictures_in_a_list_or_a_quote_are_set_apart_there() {
        let document = read("- Phone: ![Phone](phone.png)\n- Mac\n\n> Seen ![Seen](seen.png)");
        assert_eq!(shown(&document.blocks[..1]), ["Phone:", "[phone.png]", "Mac"]);
        let Block::Blockquote { children, .. } = &document.blocks[1] else { panic!("a quote") };
        assert_eq!(shown(children), ["Seen", "[seen.png]"]);
    }

    #[test]
    fn a_picture_in_a_link_or_in_code_stays_as_written() {
        let words = "See [![Badge](badge.svg)](https://ci.example) and `![not](shown.png)`.";
        let document = read(words);
        assert_eq!(document.blocks.len(), 1);
        assert!(shown_in(words).is_empty());
    }

    #[test]
    fn the_pictures_words_show_are_named_by_what_they_show_in_their_order() {
        let words = "First ![The chart](chart.png)\n\n1. ![](list.png)\n\n<img src=\"page.png\" alt=\"The page\">";
        let names: Vec<(String, String)> =
            shown_in(words).into_iter().map(|(name, address)| (name.to_string(), address.to_string())).collect();
        let named = |name: &str, address: &str| (name.to_owned(), address.to_owned());
        assert_eq!(
            names,
            [
                named("The chart", "chart.png"),
                named(&crate::i18n::tr_string(UNNAMED), "list.png"),
                named("The page", "page.png")
            ]
        );
        assert!(!may_show("Nothing to see here."));
        assert!(may_show("An <IMG src=\"a.png\"> tag"));
    }

    #[test]
    fn unresolved_kept_picture_waits_without_loading_icebow_scheme() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn UnresolvedBench() -> impl IntoElement {
            view().w_full().h_full().child(picture(
                "widgets-dark.png".into(),
                "icebow:shown/widgets-dark.png".into(),
                || {},
            ))
        }

        #[component]
        fn ResolvedBench() -> impl IntoElement {
            view().w_full().h_full().child(picture(
                "widgets-dark.png".into(),
                "http://127.0.0.1:41234/get/abc/shown%2Fwidgets-dark.png".into(),
                || {},
            ))
        }

        let mut unresolved_cfg = EngineConfig::new(Root::of::<UnresolvedBench>());
        unresolved_cfg.environment.os = Os::Ios;
        unresolved_cfg.environment.reduce_motion = true;
        unresolved_cfg.viewport = Size::new(Points(393.0), Points(852.0));
        let mut unresolved_app = Headless::start(unresolved_cfg).map_err(|e| e.to_string())?;
        unresolved_app.wait_for("label:Look at widgets-dark.png")?;
        assert!(
            unresolved_app.screen().layout("id:markdown-picture-image")?.is_none(),
            "unresolved icebow: URI must not mount an Image element"
        );

        let mut resolved_cfg = EngineConfig::new(Root::of::<ResolvedBench>());
        resolved_cfg.environment.os = Os::Ios;
        resolved_cfg.environment.reduce_motion = true;
        resolved_cfg.viewport = Size::new(Points(393.0), Points(852.0));
        let mut resolved_app = Headless::start(resolved_cfg).map_err(|e| e.to_string())?;
        resolved_app.wait_for("id:markdown-picture-image")?;
        let bounds =
            resolved_app.screen().layout("id:markdown-picture-image")?.ok_or("markdown-picture-image missing")?.bounds;
        assert!(bounds.size.width.0 > 0.0 && bounds.size.height.0 > 0.0, "expected non-zero image bounds: {bounds:?}");
        Ok(())
    }

    fn collect_image_srcs(blocks: &[Block], out: &mut Vec<String>) {
        fn walk_inlines(inlines: &[Inline], out: &mut Vec<String>) {
            for inline in inlines {
                match inline {
                    Inline::Image(img) => out.push(img.src.clone()),
                    Inline::Strong { content }
                    | Inline::Emphasis { content }
                    | Inline::Strikethrough { content }
                    | Inline::Underline { content }
                    | Inline::Highlight { content, .. }
                    | Inline::SearchMatch { content, .. }
                    | Inline::TextStyle { content, .. }
                    | Inline::Superscript { content }
                    | Inline::Small { content }
                    | Inline::Subscript { content }
                    | Inline::Link { content, .. } => walk_inlines(content, out),
                    Inline::Custom(node) => {
                        walk_inlines(&node.content, out);
                        collect_image_srcs(&node.children, out);
                    }
                    _ => {}
                }
            }
        }
        for block in blocks {
            match block {
                Block::Paragraph { content, .. } | Block::Heading { content, .. } => walk_inlines(content, out),
                Block::Blockquote { children, .. } => collect_image_srcs(children, out),
                Block::List { items, .. } => items.iter().for_each(|i| collect_image_srcs(&i.children, out)),
                Block::Table(table) => {
                    table.head.iter().for_each(|c| walk_inlines(&c.content, out));
                    table.rows.iter().flat_map(|r| r.iter()).for_each(|c| walk_inlines(&c.content, out));
                }
                Block::Details { summary, children, .. } => {
                    walk_inlines(summary, out);
                    collect_image_srcs(children, out);
                }
                Block::Custom(node) => {
                    walk_inlines(&node.content, out);
                    collect_image_srcs(&node.children, out);
                }
                _ => {}
            }
        }
    }

    #[test]
    fn strip_non_http_images_removes_unsafe_images_in_containers_refs_tables_and_html() {
        let md = "\
> ![secret][x]
>
> [x]: file:///etc/passwd

| col |
| --- |
| ![local](/tmp/leak.png) |

<details><summary>![sum](file:///sum.png)</summary>

<img src=\"file:///html.png\" alt=\"h\">

</details>

Safe: ![ok](https://example.com/ok.png) and [![badge](file:///badge.png)](https://example.com)";
        let mut doc = TextView::parse(md.to_owned(), None, None);
        strip_non_http_images(&mut doc);
        set_apart(&mut doc);
        let mut srcs = Vec::new();
        collect_image_srcs(&doc.blocks, &mut srcs);
        for f in &doc.footnotes {
            collect_image_srcs(&f.children, &mut srcs);
        }
        assert_eq!(srcs, vec!["https://example.com/ok.png"]);
    }
}
