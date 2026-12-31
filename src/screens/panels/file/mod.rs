//! A linked file (such as an Antigravity artifact like `walkthrough.md`, or a file from a
//! session's folders) hosted as a Right Stage [`Surface`], docking beside the conversation on
//! desktop, expanding to full window on demand, and presenting as a sheet on phones.

use crate::i18n::{tr, tr_args, tr_args_string, tr_string};
use std::{path::Path, rc::Rc, time::Duration};

use icebow_ground::IN_BROWSER;
use icebow_proto::{HandedFile, Quote, ShownFile};
use nsh_base::{
    Editor, EditorApi, EditorDecoration, EditorPosition, EditorRange, EditorScrollBeyond, EditorStyles, editor,
};
use nsh_core::{
    ResizeMode,
    element::{ImageSrc, Style, StyleRefinement},
    prelude::*,
};

use crate::{
    desk::Desk,
    host::{Host, MAX_AUTO_IMAGE_PREVIEW, OpenedFile, Saved, is_image_name, is_safe_os_open},
    keybindings::NavZone,
    prefs::{Prefs, RemoteEditor},
    stage::{Presentation, Surface, SurfaceContext, SurfaceId, SurfaceScope, SurfaceSpec},
    ui::{
        GIVES_WAY, Icon, Ink, NavFocusable, STRONG, Size, Type, Variant, file_size, icon_of, icon_text_button, ink,
        is_shell_language, label, mono, note, on_a_computer, reading_document, reply_card, small_icon_button,
        small_icon_button_of, stage_scroll, waiting,
    },
};

mod edit;

const READING: f32 = 720.0;
const BINARY_CARD: f32 = 440.0;
const CODE_FONT_SIZE: f32 = 13.0;
const CODE_LINE_HEIGHT: f32 = 20.0;
const COPIED: Duration = Duration::from_millis(1500);
/// Largest PDF auto-loaded into the inline viewer without an explicit user tap.
const MAX_AUTO_PDF_PREVIEW: u64 = 25 * 1024 * 1024;

/// Whether what opens files here can open the one at `path`: the programs of this computer, or the
/// browser, which shows it in another tab.
fn opens(path: &Path) -> bool {
    let shown = |name: std::borrow::Cow<'_, str>| is_image_name(&name) || is_pdf_name(&name);
    if IN_BROWSER { path.file_name().is_some_and(|name| shown(name.to_string_lossy())) } else { is_safe_os_open(path) }
}

const fn supports_inline_pdf_preview() -> bool {
    cfg!(any(target_os = "macos", target_os = "ios", target_os = "windows"))
}

fn is_non_text_file(loaded: &ShownFile) -> bool {
    loaded.binary || is_image_name(&loaded.name)
}

fn image_preview_url(host: &Host, open: &OpenedFile) -> Option<String> {
    host.image_preview_url(open)
}

fn url_with_retry(url: String, retry_gen: u32) -> String {
    if retry_gen == 0 {
        url
    } else if url.contains('?') {
        format!("{url}&retry={retry_gen}")
    } else {
        format!("{url}?retry={retry_gen}")
    }
}

fn is_pdf_name(name: &str) -> bool {
    Path::new(name).extension().and_then(|ext| ext.to_str()).is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

fn pdf_preview_url(open: &OpenedFile) -> Option<String> {
    let loaded = open.loaded.as_ref()?;
    if !loaded.binary || !is_pdf_name(&loaded.name) {
        return None;
    }
    let from = open.from.as_deref()?;
    icebow_client::file_url(from, &loaded.download)
}

fn allowed_pdf_navigation(nav_url: &str, expected_url: &str) -> bool {
    if nav_url.is_empty() || nav_url == "about:blank" {
        return true;
    }
    nav_url.split('#').next() == expected_url.split('#').next()
}

fn is_ignorable_pdf_error(msg: &str, loaded_ok: bool) -> bool {
    if loaded_ok {
        return true;
    }
    let lower = msg.to_ascii_lowercase();
    lower.contains("cancelled") || lower.contains("canceled")
}

/// Linked file viewer registered as a built-in [`Surface`] inside the Right Stage.
pub(in crate::screens) struct FileSurface {
    desk: Desk,
}

impl FileSurface {
    pub(in crate::screens) fn new(desk: Desk) -> Self {
        Self { desk }
    }
}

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

fn header_subtitle(name: &str, place: &str, lines: Option<(u32, u32)>, size: Option<u64>) -> SharedString {
    let same = place.is_empty() || place == name;
    let tail = lines.map(format_lines).or_else(|| size.filter(|&bytes| bytes > 0).map(file_size));
    match (same, tail) {
        (true, Some(tail)) => tail.into(),
        (true, None) => SharedString::default(),
        (false, Some(tail)) => format!("{place} \u{b7} {tail}").into(),
        (false, None) => SharedString::from(place.to_owned()),
    }
}

fn file_kind_label(name: &str) -> SharedString {
    let Some(ext) = Path::new(name).extension().and_then(|ext| ext.to_str()).filter(|ext| !ext.is_empty()) else {
        return tr("app.panels_file.binary_file");
    };
    let lower = ext.to_ascii_lowercase();
    let upper = ext.to_ascii_uppercase();
    let label = match lower.as_str() {
        "m4a" | "mp3" | "wav" | "flac" | "aac" | "ogg" | "opus" | "aiff" | "aif" | "wma" | "mid" | "midi" => {
            format!("{upper} audio")
        }
        "mp4" | "mov" | "mkv" | "webm" | "avi" | "m4v" | "wmv" | "flv" => format!("{upper} video"),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic" | "heif" | "bmp" | "tiff" | "tif" | "avif" | "psd" | "raw"
        | "dng" => format!("{upper} image"),
        "pdf" | "doc" | "docx" | "pages" | "rtf" | "odt" | "epub" => format!("{upper} document"),
        "xls" | "xlsx" | "numbers" | "ods" => format!("{upper} spreadsheet"),
        "ppt" | "pptx" | "key" | "odp" => format!("{upper} presentation"),
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => format!("{upper} archive"),
        "dmg" | "iso" => tr_args_string("app.panels_file.upper_disk_image", &[("upper", &upper)]),
        "ttf" | "otf" | "woff" | "woff2" => format!("{upper} font"),
        "sqlite" | "db" | "parquet" => format!("{upper} database"),
        _ if ext.len() <= 8 && ext.bytes().all(|b| b.is_ascii_alphanumeric()) => format!("{upper} file"),
        _ => tr_string("app.panels_file.binary_file"),
    };
    label.into()
}

fn binary_meta_line(name: &str, bytes: u64) -> SharedString {
    let kind = file_kind_label(name);
    if bytes > 0 { format!("{kind} \u{b7} {}", file_size(bytes)).into() } else { kind }
}

fn saved_status_note(name: &str, saved: Option<&Saved>) -> Option<SharedString> {
    match saved {
        Some(Saved::Saving) => Some(tr("app.panels_file.downloading")),
        Some(Saved::At(place)) => {
            let folder = place
                .parent()
                .and_then(|dir| dir.file_name())
                .map_or_else(|| tr_string("app.panels_file.this_device"), |dir| dir.to_string_lossy().into_owned());
            let saved_name = place.file_name().map(|n| n.to_string_lossy().into_owned());
            Some(match saved_name.filter(|saved| saved != name) {
                Some(saved) => {
                    tr_args("app.panels_file.saved_to_folder_as_saved", &[("folder", &folder), ("saved", &saved)])
                }
                None => tr_args("app.panels_file.saved_to_folder", &[("folder", &folder)]),
            })
        }
        Some(Saved::Failed) => Some(tr("app.panels_file.could_not_download_this_file_try_again")),
        None => None,
    }
}

fn resolved_markdown(file: &ShownFile, from: Option<&str>) -> String {
    let Some(from) = from else {
        return file.text.clone();
    };
    icebow_proto::change_pictures(&file.text, |address| {
        HandedFile::from_words(address).map(|kept| icebow_client::address(from, &kept))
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

fn code_editor_styles(full: bool) -> EditorStyles {
    let mut styles = EditorStyles::default();
    if full {
        styles.gutter = Some(Style::from(StyleRefinement::default().pl(px(14.0)).pr(px(12.0))).into());
        styles.content = Some(Style::from(StyleRefinement::default().pl(px(12.0)).pr(px(16.0)).py(px(12.0))).into());
    } else {
        styles.gutter = Some(Style::from(StyleRefinement::default().pl(px(10.0)).pr(px(8.0))).into());
        styles.content = Some(Style::from(StyleRefinement::default().pl(px(8.0)).pr(px(12.0)).py(px(10.0))).into());
    }
    styles
}

fn file_key(open: &Option<(crate::host::Host, OpenedFile)>) -> String {
    let Some((host, open)) = open else { return String::new() };
    format!("{}:{}:{}", host.place().home().display(), open.session.0, open.path)
}

fn after_quote(ctx: SurfaceContext) {
    match ctx.presentation.get_untracked() {
        Presentation::Sheet => {
            if let Some(shown) = ctx.stage.primary() {
                ctx.stage.close_surface(&shown);
            }
        }
        Presentation::Full => {
            ctx.stage.exit_full();
            if is_desktop() {
                ctx.field.focus();
            }
        }
        Presentation::Docked | Presentation::SplitTop | Presentation::SplitBottom => {
            if is_desktop() {
                ctx.field.focus();
            }
        }
    }
}

/// Tooltip/label describing how a file on `host` will open on this desktop.
fn remote_open_label(prefs: Prefs, host: Host) -> SharedString {
    if !host.elsewhere() || !is_desktop() {
        return tr("app.panels_file.open_in_editor");
    }
    let has_ssh = host.host_id().and_then(|id| prefs.ssh_host(&id.0)).is_some();
    let can_ssh = has_ssh
        && match prefs.remote_editor() {
            None => false,
            Some(RemoteEditor::Custom) => !prefs.custom_editor_uri().trim().is_empty(),
            Some(_) => true,
        };
    if can_ssh {
        tr_args("app.panels_file.open_in_editor_ssh", &[("editor", &prefs.remote_editor_name())])
    } else {
        tr("app.panels_file.open_local_copy")
    }
}

fn image_preview_stage(
    current_url: impl Fn() -> String + Copy + 'static,
    name: impl Fn() -> SharedString + Copy + 'static,
    on_zoom: impl Fn() + Copy + 'static,
    on_failed: impl Fn(SharedString) + Copy + 'static,
) -> impl IntoElement {
    let loading = signal(true);
    let last_url = stored(String::new());
    effect(move || {
        let next = current_url();
        if last_url.replace(next.clone()) != next && !next.is_empty() {
            loading.set(true);
        }
    });
    let picture = image(move || ImageSrc::from(current_url()))
        .test_id("image-preview-picture")
        .flex_1()
        .w_full()
        .h_full()
        .object_fit(ResizeMode::Contain)
        .fade_duration(if reduce_motion() { 0.0 } else { 180.0 })
        .on_load(move |_: &nsh_core::Size<DevicePixels>| {
            loading.set(false);
        })
        .on_error(move |_: &str| {
            if untracked(current_url).is_empty() {
                return;
            }
            loading.set(false);
            on_failed(tr("app.panels_file.could_not_preview_this_image_here_try_ag"));
        });
    let canvas = nsh_base::button()
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .p_4()
        .items_center()
        .justify_center()
        .disabled(move || loading.get())
        .accessibility_label(move || Some(tr_args("app.panels_file.zoom_name", &[("name", &name())])))
        .on_press(on_zoom)
        .nav_focus_ring_scoped_when(
            NavZone::Stage,
            1,
            10,
            true,
            move || !loading.get(),
            move || {
                on_zoom();
                true
            },
        )
        .child(picture);
    let spinner = when(move || loading.get(), || waiting(tr("app.panels_file.loading_image")));
    view().flex_1().min_h(px(0.0)).w_full().relative().test_id("image-preview").child(canvas).child(spinner)
}

fn image_preview_view(
    open: impl Fn() -> Option<(Host, OpenedFile)> + Copy + 'static,
    retry_gen: Signal<u32>,
    on_failed: impl Fn(SharedString) + Copy + 'static,
) -> impl IntoElement {
    let current_url = move || {
        let retry = retry_gen.get();
        open()
            .and_then(|(host, open)| image_preview_url(&host, &open))
            .map(|url| url_with_retry(url, retry))
            .unwrap_or_default()
    };
    let name = move || open().map(|(_, open)| open.name).unwrap_or_else(|| tr("app.panels_file.image"));
    let on_zoom = move || {
        if let Some((host, open)) = untracked(open)
            && let Some(url) = image_preview_url(&host, &open)
        {
            host.show_pictures(vec![(open.name, SharedString::from(url))], 0, Some(open.session));
        }
    };
    image_preview_stage(current_url, name, on_zoom, on_failed)
}

fn pdf_preview_view(
    open: impl Fn() -> Option<(Host, OpenedFile)> + Copy + 'static,
    on_failed: impl Fn(SharedString) + Copy + 'static,
) -> impl IntoElement {
    let web_ref = element_ref();
    let loading = signal(true);
    let loaded_ok = signal(false);
    let current_url = move || open().and_then(|(_, open)| pdf_preview_url(&open)).unwrap_or_default();
    let last_url = stored(String::new());
    effect(move || {
        let next = current_url();
        if last_url.replace(next.clone()) != next && !next.is_empty() {
            loading.set(true);
            loaded_ok.set(false);
        }
    });
    let web = web_view(current_url)
        .element_ref(&web_ref)
        .flex_1()
        .w_full()
        .h_full()
        .incognito(true)
        .allow_navigation(["127.0.0.1", "::1"])
        .on_load_start(move |nav: &WebNavigation| {
            let expected = untracked(current_url);
            if !allowed_pdf_navigation(&nav.url, &expected) {
                web_ref.stop_loading();
                return;
            }
            loading.set(true);
        })
        .on_load(move |_: &WebNavigation| {
            loading.set(false);
            loaded_ok.set(true);
        })
        .on_navigation_state_change(move |nav: &WebNavigation| {
            if !nav.loading
                && !nav.url.is_empty()
                && nav.url != "about:blank"
                && allowed_pdf_navigation(&nav.url, &untracked(current_url))
            {
                loading.set(false);
                loaded_ok.set(true);
            }
        })
        .on_error(move |msg: &str| {
            if is_ignorable_pdf_error(msg, loaded_ok.get_untracked()) {
                return;
            }
            loading.set(false);
            on_failed(tr("app.panels_file.could_not_preview_this_pdf_here_download"));
        })
        .on_unavailable(move |_: &str| {
            loading.set(false);
            on_failed(tr("app.panels_file.pdf_preview_is_unavailable_on_this_devic"));
        })
        .on_process_terminated(move |_: &str| {
            loading.set(false);
            on_failed(tr("app.panels_file.pdf_preview_stopped_unexpectedly_try_aga"));
        });
    let spinner = when(move || loading.get(), || waiting(tr("app.panels_file.loading_pdf")));
    view().flex_1().min_h(px(0.0)).w_full().relative().test_id("pdf-preview").child(web).child(spinner)
}

fn binary_file_view(
    open: impl Fn() -> Option<(Host, OpenedFile)> + Copy + 'static,
    pdf_opt_in: impl Fn() -> Option<(SharedString, Icon)> + Copy + 'static,
    pdf_note: impl Fn() -> Option<SharedString> + Copy + 'static,
    on_preview: impl Fn() + Copy + 'static,
) -> impl IntoElement {
    let name = move || open().map(|(_, open)| open.name).unwrap_or_else(|| tr("app.files_changes.file"));
    let meta = move || -> SharedString {
        open()
            .and_then(|(_, open)| open.loaded.map(|loaded| binary_meta_line(&loaded.name, loaded.bytes)))
            .unwrap_or_default()
    };
    let place = move || -> SharedString {
        open().and_then(|(host, open)| open.loaded.map(|loaded| host.written(&loaded.path))).unwrap_or_default()
    };
    let saved = move || {
        let (host, open) = open()?;
        let loaded = open.loaded?;
        host.saved_linked(&open.session, &loaded.path)
    };
    let safe_open =
        move || open().and_then(|(_, open)| open.loaded).is_some_and(|loaded| opens(Path::new(&loaded.path)));
    let can_download = move || {
        open().is_some_and(|(_, open)| open.from.is_some() && open.loaded.is_some_and(|l| !l.download.is_empty()))
    };
    let is_local = move || open().is_some_and(|(host, _)| !host.elsewhere());
    let status = move || -> Option<SharedString> {
        let current = saved();
        if let Some(note_text) = saved_status_note(&name(), current.as_ref()) {
            return Some(note_text);
        }
        if let Some(note_text) = pdf_note() {
            return Some(note_text);
        }
        if on_a_computer() && !safe_open() {
            return Some(tr("app.panels_file.executable_files_are_not_opened_directly"));
        }
        None
    };
    let icon_tile = view()
        .size(px(56.0))
        .items_center()
        .justify_center()
        .rounded(crate::ui::paint::CORNER_LG)
        .bg(crate::ui::paint::MUTED)
        .border_1()
        .border_color(crate::ui::paint::BORDER)
        .child(icon_of(move || Icon::of_file(&name()), 28.0));
    let actions = dynamic(move || {
        let state = saved();
        let local = is_local();
        let safe = safe_open();
        let downloadable = can_download();
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let saving = matches!(state, Some(Saved::Saving));
        let has_saved = matches!(state, Some(Saved::At(_)));
        let failed = matches!(state, Some(Saved::Failed));
        let preview_action = pdf_opt_in();
        untracked(move || {
            let mut row = view().flex_row().flex_wrap().items_center().justify_center().gap_2().pt_2();
            if let Some((says, glyph)) = preview_action {
                row = row.child(
                    icon_text_button(Variant::Soft, Size::Md, glyph, says).on_press(on_preview).nav_focus_scoped(
                        NavZone::Stage,
                        1,
                        10,
                        false,
                        move || {
                            on_preview();
                            true
                        },
                    ),
                );
            }
            if phone {
                if saving {
                    row = row.child(
                        icon_text_button(Variant::Soft, Size::Md, Icon::Download, tr("app.panels_file.downloading"))
                            .disabled(true),
                    );
                } else if has_saved {
                    row = row.child(
                        icon_text_button(Variant::Primary, Size::Md, Icon::Share, tr("app.files_handed.share"))
                            .on_press(move || {
                                if let Some((host, _)) = untracked(open) {
                                    host.save_opened_file(false);
                                }
                            }),
                    );
                } else if downloadable {
                    let says = if failed { tr("common.try_again") } else { tr("app.panels_file.download") };
                    row = row.child(icon_text_button(Variant::Primary, Size::Md, Icon::Download, says).on_press(
                        move || {
                            if let Some((host, _)) = untracked(open) {
                                host.save_opened_file(false);
                            }
                        },
                    ));
                }
                return row.into_element();
            }
            if local {
                if safe {
                    row = row.child(
                        icon_text_button(Variant::Primary, Size::Md, Icon::External, tr("common.open"))
                            .on_press(move || {
                                if let Some((host, _)) = untracked(open) {
                                    host.open_opened_file();
                                }
                            })
                            .nav_focus_scoped(NavZone::Stage, 1, 20, true, move || {
                                if let Some((host, _)) = untracked(open) {
                                    host.open_opened_file();
                                }
                                true
                            }),
                    );
                }
                if downloadable {
                    let (glyph, says) = if saving {
                        (Icon::Download, tr("app.panels_file.downloading"))
                    } else if has_saved {
                        (Icon::Check, tr("app.panels_file.show_saved"))
                    } else if failed {
                        (Icon::Download, tr("common.try_again"))
                    } else {
                        (Icon::Download, tr("app.panels_file.download"))
                    };
                    row = row.child(
                        icon_text_button(Variant::Soft, Size::Md, glyph, says)
                            .disabled(saving)
                            .on_press(move || {
                                if let Some((host, _)) = untracked(open) {
                                    host.save_opened_file(false);
                                }
                            })
                            .nav_focus_scoped_when(
                                NavZone::Stage,
                                1,
                                30,
                                false,
                                move || !saving,
                                move || {
                                    if let Some((host, _)) = untracked(open) {
                                        host.save_opened_file(false);
                                    }
                                    true
                                },
                            ),
                    );
                }
                let reveal_variant = if safe { Variant::Soft } else { Variant::Primary };
                row = row.child(
                    icon_text_button(reveal_variant, Size::Md, Icon::Folder, tr("app.files_handed.show_in_folder"))
                        .on_press(move || {
                            if let Some((host, _)) = untracked(open) {
                                host.reveal_opened_file();
                            }
                        })
                        .nav_focus_scoped(NavZone::Stage, 1, 40, !safe, move || {
                            if let Some((host, _)) = untracked(open) {
                                host.reveal_opened_file();
                            }
                            true
                        }),
                );
            } else if saving {
                row = row.child(
                    icon_text_button(Variant::Soft, Size::Md, Icon::Download, tr("app.panels_file.downloading"))
                        .disabled(true),
                );
            } else if has_saved {
                if safe {
                    row = row.child(
                        icon_text_button(Variant::Primary, Size::Md, Icon::External, tr("common.open"))
                            .on_press(move || {
                                if let Some((host, _)) = untracked(open) {
                                    host.open_opened_file();
                                }
                            })
                            .nav_focus_scoped(NavZone::Stage, 1, 20, true, move || {
                                if let Some((host, _)) = untracked(open) {
                                    host.open_opened_file();
                                }
                                true
                            }),
                    );
                }
                let reveal_variant = if safe { Variant::Soft } else { Variant::Primary };
                row = row.child(
                    icon_text_button(reveal_variant, Size::Md, Icon::Folder, tr("app.files_handed.show_in_folder"))
                        .on_press(move || {
                            if let Some((host, _)) = untracked(open) {
                                host.reveal_opened_file();
                            }
                        })
                        .nav_focus_scoped(NavZone::Stage, 1, 40, !safe, move || {
                            if let Some((host, _)) = untracked(open) {
                                host.reveal_opened_file();
                            }
                            true
                        }),
                );
            } else if downloadable {
                if safe {
                    row = row.child(
                        icon_text_button(Variant::Primary, Size::Md, Icon::External, tr("common.open"))
                            .on_press(move || {
                                if let Some((host, _)) = untracked(open) {
                                    host.open_opened_file();
                                }
                            })
                            .nav_focus_scoped(NavZone::Stage, 1, 20, true, move || {
                                if let Some((host, _)) = untracked(open) {
                                    host.open_opened_file();
                                }
                                true
                            }),
                    );
                }
                let dl_variant = if safe { Variant::Soft } else { Variant::Primary };
                let says = if failed { tr("common.try_again") } else { tr("app.panels_file.download") };
                row = row.child(
                    icon_text_button(dl_variant, Size::Md, Icon::Download, says)
                        .on_press(move || {
                            if let Some((host, _)) = untracked(open) {
                                host.save_opened_file(false);
                            }
                        })
                        .nav_focus_scoped(NavZone::Stage, 1, 30, !safe, move || {
                            if let Some((host, _)) = untracked(open) {
                                host.save_opened_file(false);
                            }
                            true
                        }),
                );
            }
            row.into_element()
        })
    });
    let card = view()
        .w_full()
        .max_w(px(BINARY_CARD))
        .items_center()
        .gap_3()
        .px_6()
        .py_8()
        .child(icon_tile)
        .child(
            view()
                .w_full()
                .items_center()
                .gap_1()
                .child(label(name, Type::Title).text_center().selectable(true))
                .child(when(
                    move || !meta().is_empty(),
                    move || label(meta, Type::Meta).tabular_nums().text_center().text_color(crate::ui::paint::MUTED_FG),
                )),
        )
        .child(when(
            move || !place().is_empty(),
            move || mono(place, Type::Micro).text_center().selectable(true).text_color(crate::ui::paint::MUTED_FG),
        ))
        .child(actions)
        .child(when(move || status().is_some(), move || note(move || status().unwrap_or_default()).text_center()));
    stage_scroll()
        .child(view().w_full().min_h(relative(1.0)).items_center().justify_center().test_id("file-view").child(card))
}

fn non_text_file_view(open: impl Fn() -> Option<(Host, OpenedFile)> + Copy + 'static) -> impl IntoElement {
    let allow_large = signal(false);
    let preview_error = signal(None::<SharedString>);
    let retry_gen = signal(0_u32);
    let last_key = stored(String::new());
    effect(move || {
        let next_key = file_key(&open());
        if last_key.replace(next_key.clone()) != next_key {
            allow_large.set(false);
            preview_error.set(None);
            retry_gen.set(0);
        }
    });
    let should_show_image = move || {
        if preview_error.with(Option::is_some) {
            return false;
        }
        let Some((host, open)) = open() else { return false };
        if image_preview_url(&host, &open).is_none() {
            return false;
        }
        let bytes = open.loaded.as_ref().map_or(0, |loaded| loaded.bytes);
        bytes <= MAX_AUTO_IMAGE_PREVIEW || allow_large.get()
    };
    let should_show_pdf = move || {
        if !supports_inline_pdf_preview() || preview_error.with(Option::is_some) {
            return false;
        }
        let Some((_, open)) = open() else { return false };
        if pdf_preview_url(&open).is_none() {
            return false;
        }
        let bytes = open.loaded.as_ref().map_or(0, |loaded| loaded.bytes);
        bytes <= MAX_AUTO_PDF_PREVIEW || allow_large.get()
    };
    let preview_opt_in = move || -> Option<(SharedString, Icon)> {
        let (host, open) = open()?;
        let bytes = open.loaded.as_ref().map_or(0, |loaded| loaded.bytes);
        let max_auto = if image_preview_url(&host, &open).is_some() {
            MAX_AUTO_IMAGE_PREVIEW
        } else if supports_inline_pdf_preview() && pdf_preview_url(&open).is_some() {
            MAX_AUTO_PDF_PREVIEW
        } else {
            return None;
        };
        if preview_error.with(Option::is_some) {
            return Some((tr("app.panels_file.try_preview_again"), Icon::Refresh));
        }
        (bytes > max_auto).then_some((tr("common.preview"), Icon::Eye))
    };
    let preview_note = move || -> Option<SharedString> {
        if let Some(err) = preview_error.get() {
            return Some(err);
        }
        let (host, open) = open()?;
        let bytes = open.loaded.as_ref().map_or(0, |loaded| loaded.bytes);
        if image_preview_url(&host, &open).is_some() {
            return (bytes > MAX_AUTO_IMAGE_PREVIEW)
                .then(|| tr("app.panels_file.large_images_are_not_loaded_automaticall"));
        }
        if supports_inline_pdf_preview() && pdf_preview_url(&open).is_some() {
            return (bytes > MAX_AUTO_PDF_PREVIEW)
                .then(|| tr("app.panels_file.large_pdfs_are_not_loaded_automatically"));
        }
        None
    };
    when(should_show_image, move || {
        image_preview_view(open, retry_gen, move |err| {
            preview_error.set(Some(err));
        })
    })
    .otherwise(move || {
        when(should_show_pdf, move || {
            pdf_preview_view(open, move |err| {
                preview_error.set(Some(err));
            })
        })
        .otherwise(move || {
            binary_file_view(open, preview_opt_in, preview_note, move || {
                preview_error.set(None);
                allow_large.set(true);
                retry_gen.update(|n| *n = n.saturating_add(1));
            })
        })
    })
}

impl Surface for FileSurface {
    fn spec(&self) -> SurfaceSpec {
        let stage = self.desk.stage();
        SurfaceSpec {
            id: SurfaceId::file(),
            scope: SurfaceScope::Host,
            title: computed(move || {
                stage.opened_file().map(|(_, open)| open.name).unwrap_or_else(|| tr("app.files_changes.file"))
            }),
            close_label: computed(|| tr("app.sessions_files.close_file")),
            icon: Icon::File,
            symbol: "doc.text",
            min_width: 380.0,
            can_split_bottom: false,
            keep_alive: false,
            available: computed(move || stage.opened_file().is_some()),
            badge: computed(|| None),
        }
    }

    fn header_leading(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let stage = self.desk.stage();
        let open = move || stage.opened_file();
        let name = move || open().map(|(_, open)| open.name).unwrap_or_else(|| tr("app.files_changes.file"));
        let subtitle = move || -> SharedString {
            let Some((host, open)) = open() else { return SharedString::default() };
            let Some(loaded) = open.loaded else { return tr("app.sessions_feed.opening") };
            let place = host.written(&loaded.path);
            let size = is_non_text_file(&loaded).then_some(loaded.bytes).filter(|&bytes| bytes > 0);
            header_subtitle(&open.name, &place, loaded.lines, size)
        };
        Some(
            view()
                .flex_row()
                .flex_1()
                .min_w(px(0.0))
                .items_center()
                .gap_1p5()
                .pl_1p5()
                .child(
                    view()
                        .flex_shrink_0()
                        .text_color(crate::ui::paint::MUTED_FG)
                        .child(icon_of(move || Icon::of_file(&name()), 13.0)),
                )
                .child(
                    label(name, Type::Meta).font_weight(STRONG).number_of_lines(1_u32).flex_shrink(1.0).min_w(px(56.0)),
                )
                .child(when(
                    move || !subtitle().is_empty(),
                    move || {
                        label(subtitle, Type::Micro)
                            .number_of_lines(1_u32)
                            .flex_shrink(GIVES_WAY)
                            .min_w(px(0.0))
                            .tabular_nums()
                            .text_color(crate::ui::paint::MUTED_FG)
                    },
                ))
                .into_element(),
        )
    }

    fn header_tools_visible(&self, _ctx: SurfaceContext) -> bool {
        let stage = self.desk.stage();
        let Some((host, open)) = stage.opened_file() else {
            return false;
        };
        let Some(loaded) = open.loaded.as_ref() else {
            return false;
        };
        let saved = host.saved_linked(&open.session, &loaded.path);
        let can_run =
            !is_non_text_file(loaded) && !loaded.markdown && !loaded.cut && is_shell_language(Some(&loaded.language));
        let can_copy = if is_image_name(&loaded.name) {
            !cfg!(target_os = "android") && image_preview_url(&host, &open).is_some()
        } else {
            !loaded.binary && !loaded.text.is_empty()
        };
        let can_download = open.from.is_some() && !loaded.download.is_empty();
        let can_reveal =
            is_desktop() && is_non_text_file(loaded) && (!host.elsewhere() || matches!(saved, Some(Saved::At(_))));
        let can_open_editor = if is_non_text_file(loaded) {
            is_desktop()
                && opens(Path::new(&loaded.path))
                && (!host.elsewhere() || (open.from.is_some() && !loaded.download.is_empty()))
        } else {
            loaded.can_open || (host.elsewhere() && on_a_computer())
        };
        let has_plugin_actions = host.has_plugin_actions(icebow_proto::PluginActionTarget::File);
        can_run || can_copy || can_download || can_reveal || can_open_editor || loaded.can_edit || has_plugin_actions
    }

    fn header_tools(&self, _ctx: SurfaceContext) -> Option<AnyElement> {
        let desk = self.desk;
        let stage = desk.stage();
        let open = move || stage.opened_file();
        let copied = signal(false);
        let last_key = stored(String::new());
        effect(move || {
            let now = file_key(&open());
            if last_key.replace(now.clone()) != now {
                copied.set(false);
            }
        });
        let run = when(
            move || {
                open().and_then(|(_, open)| open.loaded).is_some_and(|file| {
                    !is_non_text_file(&file) && !file.markdown && !file.cut && is_shell_language(Some(&file.language))
                })
            },
            move || {
                let do_run = move || {
                    if let Some((host, open)) = untracked(open) {
                        host.run(&open.session, host.text_shown(&open));
                    }
                };
                small_icon_button(Icon::Run, || tr("app.panels_file.run")).on_press(do_run).nav_focus_scoped(
                    NavZone::Stage,
                    0,
                    400,
                    false,
                    move || {
                        do_run();
                        true
                    },
                )
            },
        );
        let flash_copied = move || {
            let _ = copied.try_set(true);
            spawn(async move {
                timer(COPIED).await;
                let _ = copied.try_set(false);
            });
        };
        let copy_btn = when(
            move || {
                open().is_some_and(|(host, open)| {
                    open.loaded.as_ref().is_some_and(|loaded| {
                        if is_image_name(&loaded.name) {
                            !cfg!(target_os = "android") && image_preview_url(&host, &open).is_some()
                        } else {
                            !loaded.binary && !loaded.text.is_empty()
                        }
                    })
                })
            },
            move || {
                let do_copy = move || {
                    let Some((host, open)) = untracked(open) else { return };
                    let Some(loaded) = open.loaded.as_ref() else { return };
                    if is_image_name(&loaded.name) {
                        if let Some(url) = image_preview_url(&host, &open) {
                            host.copy_picture(url.into(), Rc::new(flash_copied));
                        }
                        return;
                    }
                    drop(set_clipboard_text(host.text_shown(&open).to_string()));
                    flash_copied();
                };
                small_icon_button_of(
                    move || if copied.get() { Icon::Check } else { Icon::Copy },
                    move || if copied.get() { tr("common.copied") } else { tr("common.copy") },
                )
                .on_press(do_copy)
                .nav_focus_scoped(NavZone::Stage, 0, 420, false, move || {
                    do_copy();
                    true
                })
            },
        );
        let saved_state = move || {
            let (host, open) = open()?;
            let loaded = open.loaded?;
            host.saved_linked(&open.session, &loaded.path)
        };
        let phone = cfg!(any(target_os = "ios", target_os = "android"));
        let download_btn = when(
            move || {
                open().is_some_and(|(_, open)| {
                    open.from.is_some() && open.loaded.is_some_and(|loaded| !loaded.download.is_empty())
                })
            },
            move || {
                let do_download = move || {
                    if let Some((host, _)) = untracked(open) {
                        host.save_opened_file(false);
                    }
                };
                small_icon_button_of(
                    move || match saved_state() {
                        Some(Saved::At(_)) => Icon::Check,
                        _ => Icon::Download,
                    },
                    move || match saved_state() {
                        Some(Saved::Saving) => tr("app.panels_file.downloading"),
                        Some(Saved::At(_)) if phone => tr("app.files_handed.share"),
                        Some(Saved::At(_)) => tr("app.panels_file.show_saved_file"),
                        Some(Saved::Failed) => tr("app.panels_file.download_failed_try_again"),
                        None => tr("app.panels_file.download"),
                    },
                )
                .disabled(move || matches!(saved_state(), Some(Saved::Saving)))
                .on_press(do_download)
                .nav_focus_scoped_when(
                    NavZone::Stage,
                    0,
                    440,
                    false,
                    move || !matches!(saved_state(), Some(Saved::Saving)),
                    move || {
                        do_download();
                        true
                    },
                )
            },
        );
        let reveal_btn = when(
            move || {
                is_desktop()
                    && open().is_some_and(|(host, open)| {
                        open.loaded.is_some_and(|loaded| is_non_text_file(&loaded))
                            && (!host.elsewhere() || matches!(saved_state(), Some(Saved::At(_))))
                    })
            },
            move || {
                let do_reveal = move || {
                    if let Some((host, _)) = untracked(open) {
                        host.reveal_opened_file();
                    }
                };
                small_icon_button(Icon::Folder, || tr("app.files_handed.show_in_folder"))
                    .on_press(do_reveal)
                    .nav_focus_scoped(NavZone::Stage, 0, 460, false, move || {
                        do_reveal();
                        true
                    })
            },
        );
        let open_editor = when(
            move || {
                open().is_some_and(|(host, open)| {
                    open.loaded.is_some_and(|loaded| {
                        if is_non_text_file(&loaded) {
                            is_desktop()
                                && opens(Path::new(&loaded.path))
                                && (!host.elsewhere() || (open.from.is_some() && !loaded.download.is_empty()))
                        } else {
                            loaded.can_open || (host.elsewhere() && on_a_computer())
                        }
                    })
                })
            },
            move || {
                let open_disabled = move || {
                    open().is_some_and(|(host, open)| {
                        host.elsewhere()
                            && open.loaded.is_some_and(|loaded| is_non_text_file(&loaded))
                            && matches!(saved_state(), Some(Saved::Saving))
                    })
                };
                let do_open = move || {
                    if let Some((host, open)) = untracked(open) {
                        if open.loaded.as_ref().is_some_and(is_non_text_file) {
                            host.open_opened_file();
                            return;
                        }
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
                };
                small_icon_button(Icon::External, move || {
                    let Some((host, open)) = open() else {
                        return tr("app.panels_file.open_in_editor");
                    };
                    if open.loaded.is_some_and(|loaded| is_non_text_file(&loaded)) {
                        if IN_BROWSER || !host.elsewhere() || matches!(saved_state(), Some(Saved::At(_))) {
                            tr("common.open")
                        } else {
                            tr("app.panels_file.download_and_open")
                        }
                    } else {
                        remote_open_label(desk.prefs(), host)
                    }
                })
                .disabled(open_disabled)
                .on_press(do_open)
                .nav_focus_scoped_when(
                    NavZone::Stage,
                    0,
                    480,
                    false,
                    move || !open_disabled(),
                    move || {
                        do_open();
                        true
                    },
                )
            },
        );
        let file_actions = {
            let pick: crate::ui::RunPluginActionFn = Rc::new(move |key, on_done| {
                let Some((host, open)) = untracked(open) else {
                    on_done(crate::ui::PluginActionOutcome::Failed);
                    return;
                };
                let path = open.loaded.map(|loaded| loaded.path).unwrap_or(open.path);
                crate::desk::plugins::actions::run_by_key(
                    desk,
                    host,
                    icebow_proto::PluginActionTarget::File,
                    key,
                    icebow_proto::PluginActionItem::File { session: open.session, path },
                    Some(on_done),
                );
            });
            crate::ui::plugin_actions_button(
                crate::ui::PluginActionsStyle::Toolbar,
                move || {
                    let Some((host, open)) = open() else {
                        return Vec::new();
                    };
                    if open.loaded.is_none() {
                        return Vec::new();
                    }
                    crate::desk::plugins::actions::choices_for(host, icebow_proto::PluginActionTarget::File)
                },
                pick,
                || Placement::Bottom,
                Align::End,
                None,
                "file-plugin-actions",
            )
        };
        Some(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .child(edit::tools(open))
                .child(run)
                .child(copy_btn)
                .child(download_btn)
                .child(reveal_btn)
                .child(open_editor)
                .child(file_actions)
                .into_element(),
        )
    }

    fn body(&self, ctx: SurfaceContext) -> AnyElement {
        let desk = self.desk;
        let stage = desk.stage();
        let open = move || stage.opened_file();
        let is_full = move || ctx.presentation.get() == Presentation::Full;
        let waits = when(
            move || open().is_some_and(|(_, open)| open.loaded.is_none()),
            || waiting(tr("app.sessions_feed.opening")),
        );
        let content = when(
            move || open().is_some_and(|(_, open)| open.loaded.is_some()),
            move || {
                let is_non_text =
                    move || open().and_then(|(_, open)| open.loaded).is_some_and(|loaded| is_non_text_file(&loaded));
                let is_markdown =
                    move || open().and_then(|(_, open)| open.loaded).is_some_and(|loaded| loaded.markdown);
                let cut = move || {
                    when(
                        move || open().and_then(|(_, open)| open.loaded).is_some_and(|loaded| loaded.cut),
                        || note(tr("app.panels_file.only_the_start_of_this_file_shows_here_t")),
                    )
                };
                let is_drafted = move || edit::drafted(open()).is_some();
                when(is_non_text, move || non_text_file_view(open)).otherwise(move || {
                    when(is_drafted, move || edit::editing(open, is_full)).otherwise(move || {
                        when(is_markdown, move || {
                            provide_context(crate::ui::SelectionPluginActions {
                                items: Rc::new(move || {
                                    let Some((host, _)) = open() else {
                                        return Vec::new();
                                    };
                                    crate::desk::plugins::actions::choices_for(
                                        host,
                                        icebow_proto::PluginActionTarget::Selection,
                                    )
                                }),
                                run: Rc::new(move |key, text, on_done| {
                                    let Some((host, open)) = untracked(open) else {
                                        if let Some(done) = on_done {
                                            done(crate::ui::PluginActionOutcome::Failed);
                                        }
                                        return;
                                    };
                                    let path = open.loaded.map(|loaded| loaded.path).unwrap_or(open.path);
                                    crate::desk::plugins::actions::run_by_key(
                                        desk,
                                        host,
                                        icebow_proto::PluginActionTarget::Selection,
                                        key,
                                        icebow_proto::PluginActionItem::Selection {
                                            session: open.session,
                                            text: text.to_string(),
                                            path: Some(path),
                                        },
                                        on_done,
                                    );
                                }),
                            });
                            let words = move || -> SharedString {
                                let Some((host, open)) = open() else { return SharedString::default() };
                                let Some(loaded) = open.loaded else { return SharedString::default() };
                                let from = open.from.or_else(|| host.attached_from(&open.session));
                                resolved_markdown(&loaded, from.as_deref()).into()
                            };
                            let prose = reading_document(
                                words,
                                move |quote| {
                                    if let Some((host, open)) = untracked(open) {
                                        desk.ask_about(&host, &open.session, quote);
                                        after_quote(ctx);
                                    }
                                },
                                move |command| {
                                    if let Some((host, open)) = untracked(open) {
                                        host.run(&open.session, command);
                                    }
                                },
                                move |all, first| {
                                    if let Some((host, _)) = untracked(open) {
                                        host.show_pictures(all, first, None);
                                    }
                                },
                            );
                            stage_scroll().child(
                                view()
                                    .w_full()
                                    .style_when(is_full, |s| s.max_w(px(READING)).self_center().px_6().py_5().gap_4())
                                    .style_when(move || !is_full(), |s| s.px_4().py_4().gap_3())
                                    .test_id("file-view")
                                    .child(cut())
                                    .child(prose),
                            )
                        })
                        .otherwise(move || {
                            let code_ref = component_ref::<Editor>();
                            let scrolled_to = stored(None::<(String, (u32, u32))>);
                            let scroll_to_target = move || {
                                let Some((_, open)) = untracked(open) else { return };
                                let Some(loaded) = open.loaded else { return };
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
                            let reveal = move |_: &Bounds<Points>| scroll_to_target();
                            let selection = signal(SharedString::default());
                            let replying = signal(None::<SharedString>);
                            let typed = signal(String::new());
                            let last_code_key = stored(String::new());
                            effect(move || {
                                let current = open();
                                let next_key = file_key(&current);
                                if last_code_key.replace(next_key.clone()) != next_key {
                                    selection.set(SharedString::default());
                                    replying.set(None);
                                    typed.set(String::new());
                                }
                                if current
                                    .as_ref()
                                    .and_then(|(_, open)| open.loaded.as_ref())
                                    .and_then(|l| l.lines)
                                    .is_some()
                                {
                                    scroll_to_target();
                                }
                            });
                            let sel_menu_open = signal(false);
                            let sel_pinned = signal(false);
                            let last_selection = stored(SharedString::default());
                            effect(move || {
                                let words = selection.get();
                                if !words.is_empty() {
                                    last_selection.replace(words);
                                }
                            });
                            let was_sel_menu_open = std::cell::Cell::new(false);
                            effect(move || {
                                let now = sel_menu_open.get();
                                if was_sel_menu_open.replace(now) && !now {
                                    sel_pinned.set(false);
                                }
                            });
                            let close = move || {
                                replying.set(None);
                                typed.set(String::new());
                            };
                            let keep_sel_bar = move || {
                                selection.with(|words| !words.is_empty()) || sel_menu_open.get() || sel_pinned.get()
                            };
                            let has_quote_bar = move || keep_sel_bar() || replying.with(Option::is_some);
                            let quote_bar = when(has_quote_bar, move || {
                                let quote = when(
                                    move || keep_sel_bar() && replying.with(Option::is_none),
                                    move || {
                                        let pick_sel: crate::ui::RunPluginActionFn = Rc::new(move |key, on_done| {
                                            sel_pinned.set(false);
                                            let current = selection.get_untracked();
                                            let text =
                                                if current.trim().is_empty() { last_selection.get() } else { current };
                                            let Some((host, open)) = untracked(open) else {
                                                on_done(crate::ui::PluginActionOutcome::Failed);
                                                return;
                                            };
                                            if text.trim().is_empty() {
                                                on_done(crate::ui::PluginActionOutcome::Failed);
                                                return;
                                            }
                                            let path = open.loaded.map(|loaded| loaded.path).unwrap_or(open.path);
                                            crate::desk::plugins::actions::run_by_key(
                                                desk,
                                                host,
                                                icebow_proto::PluginActionTarget::Selection,
                                                key,
                                                icebow_proto::PluginActionItem::Selection {
                                                    session: open.session,
                                                    text: text.to_string(),
                                                    path: Some(path),
                                                },
                                                Some(on_done),
                                            );
                                        });
                                        let sel_actions = view()
                                            .on_mouse_enter(move |_: &MouseEvent| sel_pinned.set(true))
                                            .on_mouse_leave(move |_: &MouseEvent| {
                                                if !sel_menu_open.get_untracked() {
                                                    sel_pinned.set(false);
                                                }
                                            })
                                            .child(crate::ui::plugin_actions_button(
                                                crate::ui::PluginActionsStyle::Toolbar,
                                                move || {
                                                    let Some((host, _)) = open() else {
                                                        return Vec::new();
                                                    };
                                                    crate::desk::plugins::actions::choices_for(
                                                        host,
                                                        icebow_proto::PluginActionTarget::Selection,
                                                    )
                                                },
                                                pick_sel,
                                                || Placement::Top,
                                                Align::Start,
                                                Some(sel_menu_open),
                                                "file-selection-plugin-actions",
                                            ));
                                        let quote_btn = small_icon_button(Icon::Quote, || {
                                            tr("app.panels_file.quote_this_and_say_something_about_it")
                                        })
                                        .on_press(move || replying.set(Some(selection.get_untracked())))
                                        .nav_focus_scoped(
                                            NavZone::Stage,
                                            3,
                                            10,
                                            false,
                                            move || {
                                                replying.set(Some(selection.get_untracked()));
                                                true
                                            },
                                        );
                                        view().flex_row().items_center().gap_1().child(quote_btn).child(sel_actions)
                                    },
                                );
                                let reply = when(
                                    move || replying.with(Option::is_some),
                                    move || {
                                        reply_card(
                                            move || replying.get().unwrap_or_default(),
                                            typed,
                                            move || {
                                                if let Some((host, open)) = untracked(open)
                                                    && let Some(words) = replying.get_untracked()
                                                {
                                                    desk.ask_about(
                                                        &host,
                                                        &open.session,
                                                        Quote {
                                                            words: words.to_string(),
                                                            reply: typed.get_untracked().trim().to_owned(),
                                                        },
                                                    );
                                                    close();
                                                    after_quote(ctx);
                                                }
                                            },
                                            close,
                                        )
                                    },
                                );
                                view()
                                    .gap_2()
                                    .px_3()
                                    .py_2()
                                    .border_t(px(1.0))
                                    .border_color(crate::ui::paint::BORDER)
                                    .child(quote)
                                    .child(reply)
                            });
                            if let Some(kb) = crate::keybindings::current_keybindings() {
                                kb.set_stage_scroll(move |delta: f32| {
                                    if let Some(api) = code_ref.api::<EditorApi>() {
                                        let at = api.scroll_offset();
                                        api.set_scroll_offset(Point::new(at.x, px((at.y.0 + delta).max(0.0))));
                                    }
                                });
                            }
                            let code = editor()
                                .component_ref(&code_ref)
                                .value(move || {
                                    open()
                                        .and_then(|(_, open)| open.loaded)
                                        .map(|loaded| SharedString::from(loaded.text))
                                })
                                .language(move || {
                                    open().and_then(|(_, open)| open.loaded).and_then(|loaded| code_language(&loaded))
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
                                    line_decorations(
                                        open().and_then(|(_, open)| open.loaded).and_then(|loaded| loaded.lines),
                                    )
                                })
                                .styles(move || code_editor_styles(is_full()))
                                .accessibility_label(move || open().map(|(_, open)| open.name))
                                .flex_1()
                                .min_h(px(0.0));
                            let cut_bar = when(
                                move || open().and_then(|(_, open)| open.loaded).is_some_and(|loaded| loaded.cut),
                                move || {
                                    view()
                                        .px_3()
                                        .py_2()
                                        .border_b(px(1.0))
                                        .border_color(crate::ui::paint::BORDER)
                                        .child(cut())
                                },
                            );
                            let editor_frame =
                                view().flex_1().min_h(px(0.0)).overflow_hidden().on_layout(reveal).child(code);
                            view()
                                .flex_1()
                                .min_h(px(0.0))
                                .w_full()
                                .test_id("file-view")
                                .child(cut_bar)
                                .child(editor_frame)
                                .child(quote_bar)
                        })
                    })
                })
            },
        );
        view().flex_1().min_h(px(0.0)).relative().child(waits).child(content).into_element()
    }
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
        assert!(is_file_link("./gptvoice-0.1.0-arm64.dmg"));
        assert!(is_file_link("gptvoice-0.1.0-arm64.dmg"));
        assert!(is_file_link(r"C:\Users\ada\notes.md"));
        assert!(!is_file_link("https://github.com/tacshi/Icebow/pull/53"));
        assert!(!is_file_link("http://127.0.0.1:8080"));
        assert!(!is_file_link("mailto:ada@example.com"));
        assert!(!is_file_link("#section"));
        assert!(!is_file_link(""));
    }

    #[test]
    fn header_subtitle_avoids_repeating_bare_filename() {
        assert_eq!(header_subtitle("notes.md", "notes.md", None, None).as_ref(), "");
        assert_eq!(header_subtitle("notes.md", "notes.md", Some((10, 20)), None).as_ref(), "L10\u{2013}L20");
        assert_eq!(header_subtitle("scope.rs", "src/scope.rs", None, None).as_ref(), "src/scope.rs");
        assert_eq!(
            header_subtitle("scope.rs", "src/scope.rs", Some((42, 42)), None).as_ref(),
            "src/scope.rs \u{b7} L42"
        );
        assert_eq!(
            header_subtitle("1796651007-降噪.m4a", "1796651007-降噪.m4a", None, Some(46_000_000)).as_ref(),
            "46.0 MB"
        );
        assert_eq!(
            header_subtitle("1796651007-降噪.m4a", "~/.icebow/handed/w1322/1796651007-降噪.m4a", None, Some(1000))
                .as_ref(),
            "~/.icebow/handed/w1322/1796651007-降噪.m4a \u{b7} 1.0 KB"
        );
    }

    #[test]
    fn binary_file_labels_and_saved_notes_describe_common_formats() {
        assert_eq!(file_kind_label("1796651007-降噪.m4a").as_ref(), "M4A audio");
        assert_eq!(file_kind_label("demo.MP4").as_ref(), "MP4 video");
        assert_eq!(file_kind_label("report.pdf").as_ref(), "PDF document");
        assert_eq!(file_kind_label("archive.zip").as_ref(), "ZIP archive");
        assert_eq!(file_kind_label("gptvoice-0.1.0-arm64.dmg").as_ref(), "DMG disk image");
        assert_eq!(file_kind_label("README").as_ref(), "Binary file");
        assert_eq!(binary_meta_line("1796651007-降噪.m4a", 46_000_000).as_ref(), "M4A audio \u{b7} 46.0 MB");
        assert_eq!(saved_status_note("a.m4a", Some(&Saved::Saving)).as_deref(), Some("Downloading\u{2026}"));
        assert_eq!(
            saved_status_note("a.m4a", Some(&Saved::At(std::path::PathBuf::from("/Users/ada/Downloads/a.m4a"))))
                .as_deref(),
            Some("Saved to Downloads.")
        );
        assert_eq!(
            saved_status_note("a.m4a", Some(&Saved::At(std::path::PathBuf::from("/Users/ada/Downloads/a (2).m4a"))))
                .as_deref(),
            Some("Saved to Downloads as a (2).m4a.")
        );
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
    fn pdf_preview_url_and_navigation_guards_stay_scoped_to_loopback_pdf() {
        assert!(is_pdf_name("Soflover-A5.pdf"));
        assert!(is_pdf_name("INVOICE.PDF"));
        assert!(!is_pdf_name("notes.md"));
        assert!(!is_pdf_name("pdf"));

        let opened = OpenedFile {
            session: icebow_proto::SessionId("w1328".into()),
            path: "/Users/ada/.icebow/handed/w1328/Soflover A5.pdf".into(),
            name: "Soflover A5.pdf".into(),
            from: Some("http://127.0.0.1:41234/get/0123456789abcdef/".into()),
            loaded: Some(ShownFile {
                name: "Soflover A5.pdf".into(),
                path: "/Users/ada/.icebow/handed/w1328/Soflover A5.pdf".into(),
                text: String::new(),
                markdown: false,
                language: String::new(),
                cut: false,
                lines: None,
                can_open: true,
                can_edit: false,
                bytes: 120_000,
                binary: true,
                download: "linked/0123456789abcdef0123456789abcdef/Soflover A5.pdf".into(),
            }),
        };
        let url = pdf_preview_url(&opened).expect("binary pdf with loopback download should produce preview url");
        assert_eq!(
            url,
            "http://127.0.0.1:41234/get/0123456789abcdef/linked/0123456789abcdef0123456789abcdef/Soflover%20A5.pdf"
        );
        assert!(allowed_pdf_navigation(&url, &url));
        assert!(allowed_pdf_navigation(&format!("{url}#page=2"), &url));
        assert!(allowed_pdf_navigation("about:blank", &url));
        assert!(!allowed_pdf_navigation("http://127.0.0.1:3000/", &url));
        assert!(!allowed_pdf_navigation("https://soflover.co.nz", &url));

        assert!(is_ignorable_pdf_error("navigation to https://soflover.co.nz is not granted", true));
        assert!(!is_ignorable_pdf_error("navigation to https://soflover.co.nz is not granted", false));
        assert!(is_ignorable_pdf_error(
            "The operation couldn't be completed. (NSURLErrorDomain error -999 cancelled)",
            false
        ));
        assert!(!is_ignorable_pdf_error("Could not connect to the server.", false));
    }

    #[test]
    fn image_preview_url_prefers_files_door_and_falls_back_to_legacy_shown_markdown() {
        assert!(is_image_name("widgets-dark.png"));
        assert!(is_image_name("PHOTO.JPEG"));
        assert!(is_image_name("clip.webp"));
        assert_eq!(is_image_name("photo.HEIC"), cfg!(any(target_os = "macos", target_os = "ios")));
        assert!(!is_image_name("walkthrough.md"));
        assert!(!is_image_name("diagram.svg"));
        assert!(!is_image_name("png"));

        let opened = OpenedFile {
            session: icebow_proto::SessionId("w-yx00ym".into()),
            path: "/Users/ada/.gemini/antigravity-cli/brain/id/widgets-dark.png".into(),
            name: "widgets-dark.png".into(),
            from: Some("http://127.0.0.1:41234/get/0123456789abcdef/".into()),
            loaded: Some(ShownFile {
                name: "widgets-dark.png".into(),
                path: "/Users/ada/.gemini/antigravity-cli/brain/id/widgets-dark.png".into(),
                text: "![widgets-dark.png](icebow:shown/widgets-dark.png)".into(),
                markdown: true,
                language: String::new(),
                cut: false,
                lines: None,
                can_open: true,
                can_edit: false,
                bytes: 245_000,
                binary: false,
                download: "linked/0123456789abcdef0123456789abcdef/widgets-dark.png".into(),
            }),
        };
        let url = crate::host::image_preview_url_with(&opened, || {
            panic!("attached_from should not be queried when open.from works")
        })
        .expect("image with files_door download should produce preview url");
        assert_eq!(
            url,
            "http://127.0.0.1:41234/get/0123456789abcdef/linked/0123456789abcdef0123456789abcdef/widgets-dark.png"
        );
        assert_eq!(url_with_retry(url.clone(), 0), url);
        assert_eq!(url_with_retry(url.clone(), 2), format!("{url}?retry=2"));

        // Large binary images also resolve through the files door.
        let mut large_binary = opened.clone();
        large_binary.loaded.as_mut().unwrap().binary = true;
        large_binary.loaded.as_mut().unwrap().markdown = false;
        large_binary.loaded.as_mut().unwrap().text.clear();
        assert_eq!(crate::host::image_preview_url_with(&large_binary, || None).as_deref(), Some(url.as_str()));

        // Legacy daemon without `download` falls back to the kept markdown URL.
        let mut legacy = opened.clone();
        legacy.from = None;
        legacy.loaded.as_mut().unwrap().download.clear();
        let legacy_url =
            crate::host::image_preview_url_with(&legacy, || Some("http://127.0.0.1:41234/get/legacy/".into()))
                .expect("legacy kept markdown image should resolve via attached_from");
        assert_eq!(legacy_url, "http://127.0.0.1:41234/get/legacy/shown%2Fwidgets-dark.png");

        // Markdown documents with embedded pictures are not hijacked by the standalone image viewer.
        let mut markdown_doc = opened;
        markdown_doc.name = "walkthrough.md".into();
        markdown_doc.loaded.as_mut().unwrap().name = "walkthrough.md".into();
        assert!(crate::host::image_preview_url_with(&markdown_doc, || None).is_none());
    }

    #[test]
    fn image_preview_stage_fills_pane_and_shows_loading_indicator() -> Result<(), String> {
        use nsh_core::platform::Os;
        use nsh_engine::{EngineConfig, Root};
        use nsh_testing::Headless;

        #[component]
        fn PreviewBench() -> impl IntoElement {
            let url = "http://127.0.0.1:41234/get/0123456789abcdef/linked/token/widgets-dark.png";
            view().w_full().h_full().child(image_preview_stage(
                move || url.to_owned(),
                || SharedString::from("widgets-dark.png"),
                || {},
                |_| {},
            ))
        }

        let mut cfg = EngineConfig::new(Root::of::<PreviewBench>());
        cfg.environment.os = Os::Ios;
        cfg.environment.reduce_motion = true;
        cfg.viewport = nsh_core::Size::new(Points(393.0), Points(852.0));
        let mut app = Headless::start(cfg).map_err(|e| e.to_string())?;
        app.wait_for("id:image-preview")?;
        app.wait_for("text:Loading image\u{2026}")?;
        let picture = app.screen().layout("id:image-preview-picture")?.ok_or("image-preview-picture missing")?.bounds;
        assert!(
            picture.size.width.0 > 300.0 && picture.size.height.0 > 700.0,
            "expected full-pane image preview bounds, got {picture:?}"
        );
        Ok(())
    }
}
