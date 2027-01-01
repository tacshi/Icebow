//! How the words of a conversation are read. Words that name nothing and show no picture are read
//! by the text view itself, a little more each time a reply grows; words that may name a session
//! or a file, or show a picture, are parsed incrementally via [`MarkdownStream`] so that what they
//! name shows as chips ([`mention`]) and their pictures are set apart from them ([`pictures`]).

mod board_mentions;
mod mention;
mod pictures;

use std::{cell::RefCell, collections::HashSet};

use nsh_base::{
    TextViewElement,
    text_view::{Block, Document, Inline, MarkdownExtension, MarkdownOptions, MarkdownPlugins, MarkdownStream, Parser},
};
use nsh_core::prelude::*;

pub use board_mentions::{BUILTIN_HANDLES, known_board_handles};
pub(super) use pictures::shown_in as pictures_in;

use super::Finding;
use crate::ui::line::{Fill, Naming};

/// How the views below read their words, as [`provide`] gives it: what they may name, if anything.
/// Their pictures are set apart; when `http_images_only` is set (untrusted GitHub Markdown), any
/// parsed non-HTTP(S) image node is stripped from the AST before rendering.
#[derive(Clone)]
struct Reader {
    naming: Option<Naming>,
    http_images_only: bool,
}

/// Has the views below read their words with chips for what `naming` knows, if given, and their
/// pictures set apart, each opened by `look` when pressed.
pub(super) fn provide(naming: Option<Naming>, look: pictures::Look) {
    provide_inner(naming, look, false);
}

/// Like [`provide`], restricting parsed Markdown/HTML image nodes to HTTP(S) URLs only.
pub(super) fn provide_http_images_only(look: pictures::Look) {
    provide_inner(None, look, true);
}

fn provide_inner(naming: Option<Naming>, look: pictures::Look, http_images_only: bool) {
    let plugins = use_context::<MarkdownPlugins>()
        .unwrap_or_default()
        .with(pictures::Shown(look))
        .with(board_mentions::BoardMentionPlugin);
    let plugins = match &naming {
        Some(naming) => plugins.with(mention::Chipped(naming.clone())),
        None => plugins,
    };
    provide_context(plugins);
    if let Some(naming) = &naming {
        provide_context(naming.clone());
    }
    provide_context(Reader { naming, http_images_only });
}

/// `shown` showing literal plain text `words` (never parsed as Markdown) while keeping Find
/// highlights intact.
pub(super) fn literal(shown: TextViewElement, words: impl Fn() -> SharedString + 'static) -> TextViewElement {
    let doc = computed(move || literal_document(&words()));
    let shown = shown.document(move || Some(doc.get()));
    match use_context::<Finding>() {
        Some(finding) => finding.mark(shown, move || doc.get()),
        None => shown,
    }
}

fn literal_document(raw: &str) -> Document {
    let mut content = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        if idx > 0 {
            content.push(Inline::Break);
        }
        content.push(Inline::text(line));
    }
    Document::new(vec![Block::Paragraph { content, align: Default::default() }])
}

/// `shown` showing Markdown `words`, read with `options` and `extensions`: as the views above it
/// had [`provide`] read them, the chips of what they name standing on `fill`; else as written.
pub(super) fn reading(
    shown: TextViewElement,
    words: impl Fn() -> SharedString + 'static,
    options: MarkdownOptions,
    extensions: Vec<MarkdownExtension>,
    fill: Fill,
) -> TextViewElement {
    reading_inner(shown, words, options, extensions, fill, None::<fn() -> Vec<String>>)
}

/// Like [`reading`], also turning known Team Board `@mentions` (`@all`, `@root`, `@parent`, and
/// member IDs returned by `board_handles`) into inline chips while keeping session/file chips,
/// inline pictures, and Find highlights intact.
pub(super) fn reading_with_board_mentions(
    shown: TextViewElement,
    words: impl Fn() -> SharedString + 'static,
    options: MarkdownOptions,
    extensions: Vec<MarkdownExtension>,
    fill: Fill,
    board_handles: impl Fn() -> Vec<String> + 'static,
) -> TextViewElement {
    let plugins = use_context::<MarkdownPlugins>().unwrap_or_default().with(board_mentions::BoardMentionPlugin);
    provide_context(plugins);
    reading_inner(shown, words, options, extensions, fill, Some(board_handles))
}

fn reading_inner(
    shown: TextViewElement,
    words: impl Fn() -> SharedString + 'static,
    options: MarkdownOptions,
    extensions: Vec<MarkdownExtension>,
    fill: Fill,
    board_handles: Option<impl Fn() -> Vec<String> + 'static>,
) -> TextViewElement {
    let shown = shown.options(options).extensions(extensions.clone());
    let words = computed(words);
    let finding = use_context::<Finding>();
    let parser = Parser::new().options(options).extensions(extensions.clone());
    let as_written = move || parser.markdown(&words.get());
    let reader = use_context::<Reader>();
    if reader.is_none() && board_handles.is_none() {
        let shown = shown.markdown(move || Some(words.get()));
        return match finding {
            Some(finding) => finding.mark(shown, as_written),
            None => shown,
        };
    }
    let has_reader = reader.is_some();
    let http_images_only = reader.as_ref().is_some_and(|r| r.http_images_only);
    let naming = reader.and_then(|r| r.naming);
    let has_naming = naming.is_some();
    let has_board = board_handles.is_some();
    let whole = move |words: &str| {
        http_images_only
            || (has_board && board_mentions::may_mention(words))
            || (has_naming && mention::may_name(words))
            || (has_reader && pictures::may_show(words))
    };
    let plain = move || words.with(|words| (!whole(words)).then(|| words.clone()));
    let stream = RefCell::new(None::<(Vec<SharedString>, MarkdownStream)>);
    let read = computed(move || {
        let words = words.get();
        whole(&words).then(|| {
            let computers = naming.as_ref().map(|naming| naming.computers()).unwrap_or_default();
            let mut slot = stream.borrow_mut();
            if slot.as_ref().is_none_or(|(prev, _)| prev != &computers) {
                let mut all = extensions.clone();
                // Board `@handle` extension runs before bare session IDs so `@w-xxxx` stays one
                // board chip while bare `w-xxxx` still chips as a clickable session reference.
                if has_board {
                    all.push(board_mentions::extension());
                }
                if has_naming {
                    all.push(mention::extension_for(&computers));
                }
                *slot = Some((computers, MarkdownStream::new(Parser::new().options(options).extensions(all))));
            }
            let mut document = slot.as_mut().expect("stream initialized").1.update(words);
            if http_images_only {
                pictures::strip_non_http_images(&mut document);
            }
            if let Some(handles_fn) = &board_handles {
                let known: HashSet<String> = handles_fn().into_iter().map(|h| h.to_ascii_lowercase()).collect();
                board_mentions::chips(&mut document, &known);
            }
            if let Some(naming) = &naming {
                mention::chips(&mut document, &|id: &str, on: Option<&str>| naming.exists(id, on), fill);
            }
            if has_reader {
                pictures::set_apart(&mut document);
            }
            document
        })
    });
    let shown = shown.markdown(plain).document(move || read.get());
    match finding {
        Some(finding) => finding.mark(shown, move || read.get().unwrap_or_else(&as_written)),
        None => shown,
    }
}
