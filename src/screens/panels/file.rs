//! A linked file (such as an Antigravity artifact like `walkthrough.md`, or a file from a
//! session's folders) displayed whole on a page of its own, readable on any device.

use std::time::Duration;

use alton_proto::{HandedFile, Quote, ShownFile};
use nsh_base::{
    Editor, EditorApi, EditorDecoration, EditorPosition, EditorRange, EditorScrollBeyond, EditorStyles, editor, theme,
};
use nsh_core::{
    element::{Style, StyleRefinement},
    prelude::*,
};

use crate::{
    desk::Desk,
    host::Host,
    ui::{
        Corner, Icon, Ink, corner, ink, is_shell_language, note, reading_document, reply_card, result_frame,
        small_icon_button, small_icon_button_of, waiting,
    },
};

const READING: f32 = 720.0;
const CODE: f32 = 920.0;
const CODE_FONT_SIZE: f32 = 13.0;
const CODE_LINE_HEIGHT: f32 = 20.0;
const COPIED: Duration = Duration::from_millis(1500);

/// Whether a Markdown link target points at a local/host file rather than a web address or anchor.
pub(in crate::screens) fn is_file_link(url: &str) -> bool {
    let url = url.trim();
    if url.is_empty() || url.starts_with('#') || url.starts_with("//") {
        return false;
    }
    if url.starts_with("file://") {
        return true;
    }
    if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") {
        return false;
    }
    // Windows drive path such as `C:/path` or `C:\path`.
    if url.as_bytes().get(1) == Some(&b':') && url.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return true;
    }
    // Reject any other URI scheme (`scheme:...`) before the first path separator.
    let head = url.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    if let Some((scheme, _)) = head.split_once(':')
        && !scheme.is_empty()
        && scheme.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
    {
        return false;
    }
    true
}

fn format_lines(lines: (u32, u32)) -> String {
    if lines.0 == lines.1 { format!("L{}", lines.0) } else { format!("L{}\u{2013}L{}", lines.0, lines.1) }
}

fn resolved_markdown(file: &ShownFile, from: Option<&str>) -> String {
    let Some(from) = from else {
        return file.text.clone();
    };
    alton_proto::change_pictures(&file.text, |address| {
        HandedFile::from_words(address).map(|kept| alton_client::address(from, &kept))
    })
}

fn code_language(file: &ShownFile) -> Option<SharedString> {
    if !file.language.is_empty() {
        Some(file.language.clone().into())
    } else if !file.name.is_empty() {
        Some(file.name.clone().into())
    } else {
        None
    }
}

fn line_highlight_range(lines: (u32, u32)) -> EditorRange {
    let first = lines.0.saturating_sub(1);
    let last = lines.1.max(lines.0).saturating_sub(1);
    EditorRange::new(EditorPosition::new(first, 0), EditorPosition::new(last, 0))
}

fn line_decorations(lines: Option<(u32, u32)>) -> Vec<EditorDecoration> {
    let Some(lines) = lines else { return Vec::new() };
    let mut decoration = EditorDecoration::default();
    decoration.range = line_highlight_range(lines);
    decoration.line_style = Some(Style::from(StyleRefinement::default().bg(ink(Ink::AttentionWash))));
    vec![decoration]
}

fn code_editor_styles() -> EditorStyles {
    let mut styles = EditorStyles::default();
    styles.gutter = Some(Style::from(StyleRefinement::default().pl(px(14.0)).pr(px(12.0))).into());
    styles.content = Some(Style::from(StyleRefinement::default().pl(px(12.0)).pr(px(16.0)).py(px(12.0))).into());
    styles
}

/// The open file's page: Markdown artifacts rendered as prose with embedded pictures and quoting;
/// code and plain text rendered with syntax highlighting and line numbers.
pub(in crate::screens) fn screen(desk: Desk, host: Host) -> impl IntoElement {
    when(
        move || host.opened_file().is_some(),
        move || {
            let open = move || host.opened_file();
            let name = move || open().map(|open| open.name).unwrap_or_default();
            let of = move || -> SharedString {
                let Some(open) = open() else { return SharedString::default() };
                let Some(loaded) = open.loaded else { return "Opening\u{2026}".into() };
                let place = host.written(&loaded.path);
                match loaded.lines {
                    Some(lines) => format!("{place} \u{b7} {}", format_lines(lines)).into(),
                    None => place,
                }
            };
            let copied = signal(false);
            let last_path = stored(String::new());
            effect(move || {
                let now = open().map(|open| open.path).unwrap_or_default();
                if last_path.replace(now.clone()) != now {
                    copied.set(false);
                }
            });
            let copy_btn = when(
                move || open().is_some_and(|open| open.loaded.is_some()),
                move || {
                    small_icon_button_of(
                        move || if copied.get() { Icon::Check } else { Icon::Copy },
                        move || if copied.get() { "Copied".into() } else { "Copy".into() },
                    )
                    .on_press(move || {
                        let Some(text) = untracked(open).and_then(|open| open.loaded.map(|loaded| loaded.text)) else {
                            return;
                        };
                        drop(set_clipboard(text));
                        copied.set(true);
                        spawn(async move {
                            timer(COPIED).await;
                            let _ = copied.try_set(false);
                        });
                    })
                },
            );
            let open_editor = when(
                move || {
                    open()
                        .and_then(|open| open.loaded)
                        .is_some_and(|loaded| loaded.can_open || (host.elsewhere() && is_desktop()))
                },
                move || {
                    small_icon_button(Icon::External, move || desk.remote_open_label(host)).on_press(move || {
                        if let Some(open) = untracked(open) {
                            let (target, line, text) = match open.loaded {
                                Some(loaded) => {
                                    let line = loaded.lines.map(|(start, _)| start);
                                    let target = match line {
                                        Some(start) => format!("{}#L{start}", loaded.path),
                                        None => loaded.path,
                                    };
                                    (target, line, Some(loaded.text))
                                }
                                None => (open.path, None, None),
                            };
                            if host.elsewhere() && is_desktop() {
                                desk.open_remote_path(host, &open.session, &target, line, text.as_deref());
                            } else {
                                host.open_file(&open.session, &target);
                            }
                        }
                    })
                },
            );
            let run = when(
                move || {
                    open()
                        .and_then(|open| open.loaded)
                        .is_some_and(|file| !file.markdown && !file.cut && is_shell_language(Some(&file.language)))
                },
                move || {
                    small_icon_button(Icon::Run, || "Run".into()).on_press(move || {
                        if let Some(open) = untracked(open)
                            && let Some(file) = open.loaded
                        {
                            host.run(&open.session, file.text.into());
                        }
                    })
                },
            );
            let tools = view().flex_row().items_center().gap_1().child(run).child(copy_btn).child(open_editor);
            let waits = when(move || open().is_some_and(|open| open.loaded.is_none()), || waiting("Opening\u{2026}"));
            let content = when(
                move || open().is_some_and(|open| open.loaded.is_some()),
                move || {
                    let is_markdown = move || open().and_then(|open| open.loaded).is_some_and(|loaded| loaded.markdown);
                    let cut = move || {
                        when(
                            move || open().and_then(|open| open.loaded).is_some_and(|loaded| loaded.cut),
                            || note("Only the start of this file shows here: the rest is too long to show at once."),
                        )
                    };
                    when(is_markdown, move || {
                        let words = move || -> SharedString {
                            let Some(open) = open() else { return SharedString::default() };
                            let Some(loaded) = open.loaded else { return SharedString::default() };
                            let from = host.attached_from(&open.session);
                            resolved_markdown(&loaded, from.as_deref()).into()
                        };
                        let prose = reading_document(
                            words,
                            move |quote| {
                                if let Some(open) = untracked(open) {
                                    host.ask_about(&open.session, quote);
                                }
                            },
                            move |command| {
                                if let Some(open) = untracked(open) {
                                    host.run(&open.session, command);
                                }
                            },
                            move |all, first| host.show_pictures(all, first, None),
                        );
                        scroll().flex_1().min_h(px(0.0)).child(
                            view()
                                .w_full()
                                .max_w(px(READING))
                                .self_center()
                                .px_5()
                                .py_5()
                                .gap_4()
                                .test_id("file-view")
                                .child(cut())
                                .child(prose),
                        )
                    })
                    .otherwise(move || {
                        let code_ref = component_ref::<Editor>();
                        let scrolled_to = stored(None::<(String, (u32, u32))>);
                        let reveal = move |_: &Bounds<Points>| {
                            let Some(loaded) = open().and_then(|open| open.loaded) else {
                                return;
                            };
                            let Some(lines) = loaded.lines else {
                                scrolled_to.replace(None);
                                return;
                            };
                            let key = (loaded.path, lines);
                            if scrolled_to.with(|last| last.as_ref() == Some(&key)) {
                                return;
                            }
                            scrolled_to.replace(Some(key));
                            spawn(async move {
                                next_frame().await;
                                if let Some(api) = code_ref.api::<EditorApi>() {
                                    api.scroll_to_line(lines.0.saturating_sub(1));
                                }
                            });
                        };
                        let selection = signal(SharedString::default());
                        let replying = signal(None::<SharedString>);
                        let typed = signal(String::new());
                        let close = move || {
                            replying.set(None);
                            typed.set(String::new());
                        };
                        let quote = when(
                            move || selection.with(|words| !words.is_empty()) && replying.with(Option::is_none),
                            move || {
                                small_icon_button(Icon::Quote, || "Quote this and say something about it".into())
                                    .on_press(move || replying.set(Some(selection.get_untracked())))
                            },
                        );
                        let reply = when(
                            move || replying.with(Option::is_some),
                            move || {
                                reply_card(
                                    move || replying.get().unwrap_or_default(),
                                    typed,
                                    move || {
                                        if let Some(open) = untracked(open)
                                            && let Some(words) = replying.get_untracked()
                                        {
                                            host.ask_about(
                                                &open.session,
                                                Quote {
                                                    words: words.to_string(),
                                                    reply: typed.get_untracked().trim().to_owned(),
                                                },
                                            );
                                            host.close_file();
                                        }
                                    },
                                    close,
                                )
                            },
                        );
                        let code = editor()
                            .component_ref(&code_ref)
                            .value(move || {
                                open().and_then(|open| open.loaded).map(|loaded| SharedString::from(loaded.text))
                            })
                            .language(move || {
                                open().and_then(|open| open.loaded).and_then(|loaded| code_language(&loaded))
                            })
                            .on_selection_change(move |_: &_| {
                                if let Some(api) = code_ref.api::<EditorApi>() {
                                    selection.set(api.selected_text().into());
                                }
                            })
                            .read_only(true)
                            .line_numbers(true)
                            .folding(false)
                            .active_line(false)
                            .indent_guides(false)
                            .scroll_beyond_last_line(EditorScrollBeyond::None)
                            .font_size(px(CODE_FONT_SIZE))
                            .line_height(px(CODE_LINE_HEIGHT))
                            .decorations(move || {
                                line_decorations(open().and_then(|open| open.loaded).and_then(|loaded| loaded.lines))
                            })
                            .styles(code_editor_styles)
                            .accessibility_label(move || open().map(|open| open.name))
                            .flex_1()
                            .min_h(px(0.0));
                        let card = view()
                            .flex_1()
                            .min_h(px(0.0))
                            .rounded(|| corner(Corner::Medium))
                            .border_1()
                            .border_color(|| theme().border)
                            .bg(|| theme().muted)
                            .overflow_hidden()
                            .on_layout(reveal)
                            .child(code);
                        view()
                            .flex_1()
                            .min_h(px(0.0))
                            .w_full()
                            .max_w(px(CODE))
                            .self_center()
                            .px_5()
                            .py_5()
                            .gap_4()
                            .test_id("file-view")
                            .child(cut())
                            .child(card)
                            .child(quote)
                            .child(reply)
                    })
                },
            );
            let body = view().flex_1().min_h(px(0.0)).child(waits).child(content);
            result_frame(Icon::File, name, of, move || host.close_file(), tools, body)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_links_are_distinguished_from_web_urls_and_anchors() {
        assert!(is_file_link("file:///Users/ada/.gemini/antigravity-cli/brain/id/walkthrough.md"));
        assert!(is_file_link("file:///C:/Users/ada/walkthrough.md#L10-L20"));
        assert!(is_file_link("/Users/ada/notes.md"));
        assert!(is_file_link("~/notes.md"));
        assert!(is_file_link("src/host.rs#L12"));
        assert!(is_file_link(r"C:\Users\ada\notes.md"));
        assert!(!is_file_link("https://github.com/tacshi/Alton/pull/53"));
        assert!(!is_file_link("http://127.0.0.1:8080"));
        assert!(!is_file_link("mailto:ada@example.com"));
        assert!(!is_file_link("#section"));
        assert!(!is_file_link(""));
    }

    #[test]
    fn line_ranges_format_single_and_multi_line_targets() {
        assert_eq!(format_lines((10, 10)), "L10");
        assert_eq!(format_lines((10, 20)), "L10\u{2013}L20");
    }

    #[test]
    fn line_highlight_range_maps_one_based_inclusive_lines() {
        assert_eq!(
            line_highlight_range((10, 10)),
            EditorRange::new(EditorPosition::new(9, 0), EditorPosition::new(9, 0))
        );
        assert_eq!(
            line_highlight_range((10, 20)),
            EditorRange::new(EditorPosition::new(9, 0), EditorPosition::new(19, 0))
        );
        assert_eq!(
            line_highlight_range((0, 0)),
            EditorRange::new(EditorPosition::new(0, 0), EditorPosition::new(0, 0))
        );
    }

    #[test]
    fn code_language_falls_back_to_file_name() {
        let mut file = ShownFile {
            name: "Dockerfile".into(),
            path: "Dockerfile".into(),
            text: "FROM rust\n".into(),
            markdown: false,
            language: String::new(),
            cut: false,
            lines: None,
            can_open: false,
        };
        assert_eq!(code_language(&file).as_deref(), Some("Dockerfile"));
        file.language = "rust".into();
        assert_eq!(code_language(&file).as_deref(), Some("rust"));
    }
}
