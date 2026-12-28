//! How the words of a conversation are read. Words that name nothing and show no picture are read
//! by the text view itself, a little more each time a reply grows; words that may name a session
//! or a file, or show a picture, are parsed incrementally via [`MarkdownStream`] so that what they
//! name shows as chips ([`mention`]) and their pictures are set apart from them ([`pictures`]).

mod mention;
mod pictures;

use std::cell::RefCell;

use nsh_base::{
    TextViewElement,
    text_view::{MarkdownExtension, MarkdownOptions, MarkdownPlugins, MarkdownStream, Parser},
};
use nsh_core::prelude::*;

pub(super) use pictures::shown_in as pictures_in;

use super::Finding;
use crate::ui::line::{Fill, Naming};

/// How the views below read their words, as [`provide`] gives it: what they may name, if anything.
/// Their pictures are set apart.
#[derive(Clone)]
struct Reader {
    naming: Option<Naming>,
}

/// Has the views below read their words with chips for what `naming` knows, if given, and their
/// pictures set apart, each opened by `look` when pressed.
pub(super) fn provide(naming: Option<Naming>, look: pictures::Look) {
    let plugins = use_context::<MarkdownPlugins>().unwrap_or_default().with(pictures::Shown(look));
    let plugins = match &naming {
        Some(naming) => plugins.with(mention::Chipped(naming.clone())),
        None => plugins,
    };
    provide_context(plugins);
    if let Some(naming) = &naming {
        provide_context(naming.clone());
    }
    provide_context(Reader { naming });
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
    let shown = shown.options(options).extensions(extensions.clone());
    let words = computed(words);
    let finding = use_context::<Finding>();
    let parser = Parser::new().options(options).extensions(extensions.clone());
    let as_written = move || parser.markdown(&words.get());
    let Some(Reader { naming }) = use_context::<Reader>() else {
        let shown = shown.markdown(move || Some(words.get()));
        return match finding {
            Some(finding) => finding.mark(shown, as_written),
            None => shown,
        };
    };
    let names = naming.is_some();
    let whole = move |words: &str| (names && mention::may_name(words)) || pictures::may_show(words);
    let plain = move || words.with(|words| (!whole(words)).then(|| words.clone()));
    let stream = RefCell::new(None::<(Vec<SharedString>, MarkdownStream)>);
    let read = computed(move || {
        let words = words.get();
        whole(&words).then(|| {
            let computers = naming.as_ref().map(|naming| naming.computers()).unwrap_or_default();
            let mut slot = stream.borrow_mut();
            if slot.as_ref().is_none_or(|(prev, _)| prev != &computers) {
                let mut all = extensions.clone();
                if naming.is_some() {
                    all.push(mention::extension_for(&computers));
                }
                *slot = Some((computers, MarkdownStream::new(Parser::new().options(options).extensions(all))));
            }
            let mut document = slot.as_mut().expect("stream initialized").1.update(words);
            if let Some(naming) = &naming {
                mention::chips(&mut document, &|id: &str, on: Option<&str>| naming.exists(id, on), fill);
            }
            pictures::set_apart(&mut document);
            document
        })
    });
    let shown = shown.markdown(plain).document(move || read.get());
    match finding {
        Some(finding) => finding.mark(shown, move || read.get().unwrap_or_else(&as_written)),
        None => shown,
    }
}
