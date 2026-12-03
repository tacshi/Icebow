//! A linked file (such as an Antigravity artifact like `walkthrough.md`, or a file from a
//! session's folders) displayed whole on a page of its own, readable on any device.

use std::time::Duration;

use gannet_proto::{HandedFile, ShownFile};
use nsh_core::prelude::*;

use crate::{
    desk::Desk,
    host::Host,
    ui::{Icon, note, reading_document, result_frame, small_icon_button, small_icon_button_of, waiting},
};

const READING: f32 = 720.0;
const CODE: f32 = 920.0;
const COPIED: Duration = Duration::from_millis(1500);

/// Whether a Markdown link target points at a local/host file rather than a web address or anchor.
pub(super) fn is_file_link(url: &str) -> bool {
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

/// Wraps non-Markdown file text in a fenced code block whose fence is longer than any run of
/// backticks in `text`, so it renders cleanly with syntax highlighting and a Copy action.
fn fenced_code(language: &str, text: &str) -> String {
    let mut longest = 0_usize;
    let mut run = 0_usize;
    for byte in text.bytes() {
        if byte == b'`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    if text.ends_with('\n') {
        format!("{fence}{language}\n{text}{fence}")
    } else {
        format!("{fence}{language}\n{text}\n{fence}")
    }
}

fn resolved_markdown(file: &ShownFile, from: Option<&str>) -> String {
    if !file.markdown {
        return fenced_code(&file.language, &file.text);
    }
    let Some(from) = from else {
        return file.text.clone();
    };
    gannet_proto::change_pictures(&file.text, |address| {
        HandedFile::from_words(address).map(|kept| gannet_client::address(from, &kept))
    })
}

/// The open file's page: Markdown artifacts rendered as prose with embedded pictures and quoting;
/// code and plain text rendered with syntax highlighting.
pub(super) fn screen(desk: Desk, host: Host) -> impl IntoElement {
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
            let tools = view().flex_row().items_center().gap_1().child(copy_btn).child(open_editor);
            let waits = when(move || open().is_some_and(|open| open.loaded.is_none()), || waiting("Opening\u{2026}"));
            let content = when(
                move || open().is_some_and(|open| open.loaded.is_some()),
                move || {
                    let words = move || -> SharedString {
                        let Some(open) = open() else { return SharedString::default() };
                        let Some(loaded) = open.loaded else { return SharedString::default() };
                        let from = host.attached_from(&open.session);
                        resolved_markdown(&loaded, from.as_deref()).into()
                    };
                    let wide = move || {
                        if open().and_then(|open| open.loaded).is_some_and(|loaded| loaded.markdown) {
                            READING
                        } else {
                            CODE
                        }
                    };
                    let cut = when(
                        move || open().and_then(|open| open.loaded).is_some_and(|loaded| loaded.cut),
                        || note("Only the start of this file shows here: the rest is too long to show at once."),
                    );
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
                            .style_with(move |s| s.max_w(px(wide())))
                            .self_center()
                            .px_5()
                            .py_5()
                            .gap_4()
                            .test_id("file-view")
                            .child(cut)
                            .child(prose),
                    )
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
        assert!(!is_file_link("https://github.com/tacshi/Gannet/pull/53"));
        assert!(!is_file_link("http://127.0.0.1:8080"));
        assert!(!is_file_link("mailto:ada@example.com"));
        assert!(!is_file_link("#section"));
        assert!(!is_file_link(""));
    }

    #[test]
    fn fenced_code_picks_a_fence_longer_than_contained_backticks() {
        assert_eq!(fenced_code("rust", "fn a() {}\n"), "```rust\nfn a() {}\n```");
        assert_eq!(fenced_code("md", "```\nhi\n```"), "````md\n```\nhi\n```\n````");
    }

    #[test]
    fn line_ranges_format_single_and_multi_line_targets() {
        assert_eq!(format_lines((10, 10)), "L10");
        assert_eq!(format_lines((10, 20)), "L10\u{2013}L20");
    }
}
