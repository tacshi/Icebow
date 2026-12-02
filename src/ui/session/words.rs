//! How the words of a conversation are read. Words that name nothing and show no picture are read
//! by the text view itself, a little more each time a reply grows; words that may name a session
//! or a file, or show a picture, are read whole here, so that what they name shows as chips
//! ([`mention`]) and their pictures are set apart from them ([`pictures`]).

use nsh_base::{
    TextView, TextViewElement,
    text_view::{MarkdownExtension, MarkdownPlugins},
};
use nsh_core::prelude::*;

use super::{mention, pictures};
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

/// `shown` showing Markdown `words`, read with `extensions`: as the views above it had [`provide`]
/// read them, the chips of what they name standing on `fill`; else as written.
pub(super) fn reading(
    shown: TextViewElement,
    words: impl Fn() -> SharedString + 'static,
    extensions: Vec<MarkdownExtension>,
    fill: Fill,
) -> TextViewElement {
    let shown = shown.extensions(extensions.clone());
    let Some(Reader { naming }) = use_context::<Reader>() else {
        return shown.markdown(move || Some(words()));
    };
    let words = computed(words);
    let names = naming.is_some();
    let whole = move |words: &str| (names && mention::may_name(words)) || pictures::may_show(words);
    let plain = move || words.with(|words| (!whole(words)).then(|| words.clone()));
    let read = computed(move || {
        let words = words.get();
        whole(&words).then(|| {
            let mut all = extensions.clone();
            all.extend(naming.as_ref().map(mention::extension));
            let mut document = TextView::parse(words.to_string(), None, Some(all));
            if let Some(naming) = &naming {
                mention::chips(&mut document, &|id: &str, on: Option<&str>| naming.named(id, on).is_some(), fill);
            }
            pictures::set_apart(&mut document);
            document
        })
    });
    shown.markdown(plain).document(move || read.get())
}
